// Built-in Pepper assistant & live hook observer seam.
// - Reads classified WhatsApp messages directly from SQLite via Bridge.wahaDbDashboard.
// - Any AI-initiated WhatsApp send ALWAYS goes through the Island's Allow/Deny approval card.
// - Hook events from Antigravity, Claude Code, Codex, etc. can be observed via `onHookObserved`.

import { Bridge, type ParsedToolCall } from "./bridge";
import { State, type ApprovalInfo } from "./state";
import { WHATSAPP_PILL_ID } from "./whatsapp-db";

export interface HookObservation {
  agentId: string;
  event: string;
  toolName?: string;
  summary: string;
  timestamp: number;
}

type HookObserver = (obs: HookObservation) => void;
const observers = new Set<HookObserver>();

/** Subscribe to normalized live hook events as they arrive in the UI. */
export function onHookObserved(listener: HookObserver): () => void {
  observers.add(listener);
  return () => observers.delete(listener);
}

/** Called by island/hooks.ts whenever an agent hook event is processed. */
export function notifyHookObservers(obs: HookObservation): void {
  for (const fn of observers) fn(obs);
}

// ── WhatsApp AI Send Approval Gate (Allow / Deny) ────────────────────────────

const pendingWaSends = new Map<string, (decision: "allow" | "deny") => void>();
let waReqSeq = 0;

export function isLocalApproval(requestId: string): boolean {
  return requestId.startsWith("wa-send-") || requestId.startsWith("slm-exec-");
}

export function resolveLocalApproval(requestId: string, decision: "allow" | "deny"): boolean {
  const resolver = pendingWaSends.get(requestId);
  if (!resolver) return false;
  pendingWaSends.delete(requestId);
  resolver(decision);
  return true;
}

export function requestSlmToolApproval(call: ParsedToolCall, summary: string): Promise<boolean> {
  const requestId = `slm-exec-${Date.now()}-${++waReqSeq}`;
  const argsPreview = JSON.stringify(call.arguments);
  const command =
    call.name === "script_runner"
      ? `[${String(call.arguments.language ?? "script")} in ${String(call.arguments.working_dir ?? "Desktop")}] ${String(call.arguments.code ?? "")}`
      : `${call.name}(${argsPreview}) — ${summary}`;
  const info: ApprovalInfo = {
    requestId,
    sessionId: "slm",
    pillId: State.mainPillId,
    tool: `SLM · ${call.name}`,
    command,
  };
  return new Promise<boolean>((resolve) => {
    pendingWaSends.set(requestId, (d) => resolve(d === "allow"));
    if (State.pendingApproval) {
      State.approvalQueue.push(info);
    } else {
      State.beginApproval(info);
    }
    State.view = "approval";
    State.notify();
  });
}

export interface WaSendRequest {
  recipient: string;
  text: string;
  chatId?: string;
  messageId?: number;
}

export function requestWhatsAppSendApproval(req: WaSendRequest): Promise<boolean> {
  const requestId = `wa-send-${Date.now()}-${++waReqSeq}`;
  const info: ApprovalInfo = {
    requestId,
    sessionId: "whatsapp",
    pillId: WHATSAPP_PILL_ID,
    tool: "WhatsApp send",
    command: `To ${req.recipient}: ${req.text}`,
  };
  return new Promise<boolean>((resolve) => {
    pendingWaSends.set(requestId, (d) => resolve(d === "allow"));
    if (State.pendingApproval) {
      State.approvalQueue.push(info);
    } else {
      State.beginApproval(info);
      State.updateTask(WHATSAPP_PILL_ID, "approval");
    }
    State.view = "approval";
    State.notify();
  });
}

// ── Built-in Assistant Prompt Handler ────────────────────────────────────────

export async function sendAssistantPrompt(query: string): Promise<string> {
  const q = query.trim();
  const lower = q.toLowerCase();

  // Reply / send flow with mandatory Allow / Deny card
  const sendMatch = q.match(/^(?:reply|send(?:\s+whatsapp)?)(?:\s+to)?\s+([^:]+):\s*(.+)$/i);
  if (sendMatch) {
    const targetName = sendMatch[1].trim();
    const messageText = sendMatch[2].trim();
    const snap = await Bridge.wahaDbDashboard("all", false, targetName, 5);
    const match = snap?.messages[0];
    const recipient = match ? (match.displayName || match.chatName || targetName) : targetName;
    const approved = await requestWhatsAppSendApproval({
      recipient,
      text: messageText,
      chatId: match?.waChatId,
      messageId: match?.id,
    });
    if (!approved) {
      return `Cancelled — you denied sending the WhatsApp message to **${recipient}**.`;
    }
    try {
      if (match) {
        const res = await Bridge.wahaDbReply(match.id, messageText, "agent");
        return res?.ok
          ? `Sent WhatsApp reply to **${recipient}**.`
          : `Could not send reply to **${recipient}** (${res?.error ?? "check Settings → WhatsApp"}).`;
      }
      await Bridge.wahaSendMessage(targetName, messageText);
      return `Sent WhatsApp message to **${recipient}**.`;
    } catch (err) {
      return `Failed to send WhatsApp message: ${String(err).replace(/^Error:\s*/, "")}`;
    }
  }

  // Read / summarize classified WhatsApp messages
  if (lower.includes("whatsapp") || lower.includes("unread") || lower.includes("message") || lower.includes("summary")) {
    const snap = await Bridge.wahaDbDashboard("all", false, undefined, 10);
    if (!snap || !snap.dbExists) {
      return "WhatsApp database (`whatsapp.db`) is not available yet. Open **Settings → WhatsApp** to start WAHA and the classifier webhook.";
    }
    const { stats, messages } = snap;
    const header = `**WhatsApp Summary:** ${stats.unreadMessages} unread (${stats.attentionUnread} work · ${stats.freeUnread} friends · ${stats.spamUnread} spam) out of ${stats.totalMessages} total.`;
    if (messages.length === 0) return `${header}\n\nNo classified messages found.`;
    const lines = messages.slice(0, 5).map((m) => {
      const who = m.displayName || m.chatName || m.whatsappSenderId.split("@")[0];
      const tag = m.isRead ? "" : " *(unread)*";
      return `- **${who}** [${m.predictedLabel}]${tag}: ${m.messageText}`;
    });
    return `${header}\n\n${lines.join("\n")}\n\nTip: try \`reply to <name>: <message>\` — Pepper will ask for Allow/Deny approval before sending.`;
  }

  return [
    `I'm wired to **WhatsApp** right now. Try:`,
    `- \`whatsapp summary\` — read classified unread messages`,
    `- \`reply to <name>: <message>\` — draft a reply with Allow/Deny approval`,
    ``,
    `You asked: **${q.replace(/\*/g, "\\*")}**`,
  ].join("\n");
}
