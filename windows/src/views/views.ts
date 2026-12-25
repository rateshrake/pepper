// Island views — live coding-agent session Ticker, clickable FileDiff viewer,
// Allow/Deny & Question cards, Active Agent Pills, Chat UI shell, Wardrobe, and quick Settings.

import { h, svg, clear, dot } from "./dom";
import { ICONS } from "./icons";
import { Bridge } from "../core/bridge";
import { State, type AgentTask } from "../core/state";
import { pillDefinition } from "../core/pills";
import {
  WHATSAPP_GREEN,
  WHATSAPP_PILL_ID,
  WhatsAppDb,
  categoryColor,
  effectiveWaThreshold,
  effectiveWaVisibleCategories,
  isUnreadOrToday,
  needsManualReview,
  shortAge,
  type ClassifiedMessage,
  type WaCategory,
  type WaChatThreadItem,
} from "../core/whatsapp-db";
import { refreshWhatsAppDb } from "../island/integrations";
import { washRGBA, type IslandViewName, type Wash } from "../core/layout";
import { Ticker } from "./ticker";
import { buildDiffCard } from "./diff";
import { buildPrompt } from "./chat";
import { buildVoice } from "./voice";
import { lastTextStep } from "../core/diff";
import { createMiniBot, pruneMiniBots } from "../mochi/minibots";
import { buildWardrobe } from "./wardrobe";
import type { Outfit, OutfitSelection } from "../mochi/wardrobe";
import { t, tl, type Msg } from "../i18n/i18n";
import type { ViewCommand } from "../island/shortcuts";

export interface ViewActions {
  setView(v: IslandViewName): void;
  collapse(): void;
  foldApproval(): void;
  setFocus(id: string): void;
  openTerminal(): void;
  openTarget(): void;
  openUrl(url: string): void;
  decide(d: "allow" | "deny"): void;
  answer(answers: Record<string, string | string[]>): void;
  answerInTerminal(): void;
  toggleSound(): void;
  setVolume(v: number): void;
  setAutoClose(seconds: number): void;
  openSettingsWindow(page?: string): void;
  openMusicPlayer(): void;
  blip(): void;
  chooseOutfit(selection: OutfitSelection): void;
  previewOutfit(outfit: Outfit | null): void;
  keyboard(on: boolean): void;
  holdOpen(on: boolean): void;
}

export interface ViewHost {
  el: HTMLElement;
  sync(): void;
  focus?(): void;
  tick?(nowMs: number): boolean | void;
  command?(command: ViewCommand): void;
}

function card(wash: Wash, ...children: (Node | string)[]): HTMLElement {
  const el = h("div", { class: wash ? "card wash" : "card" }, ...children);
  if (wash) el.style.setProperty("--wash", washRGBA(wash));
  return el;
}

function btn(
  label: string | Msg,
  kind: "primary" | "secondary",
  onClick: () => void,
  kbd?: string,
): HTMLElement {
  return h(
    "button",
    { class: `btn ${kind}`, onclick: onClick },
    h("span", { text: label }),
    kbd ? h("span", { class: "kbd", text: kbd }) : null,
  );
}

function agentWho(task: AgentTask | null, label: string): HTMLElement {
  const row = h("div", { class: "who-row" });
  if (task) row.append(dot(task.color, 8), h("span", { class: "n", text: task.name }));
  row.append(h("span", { text: label }));
  return row;
}

function stack(padLeft: number, padRight: number, ...children: Node[]): HTMLElement {
  const el = h("div", { class: "stack" }, ...children);
  el.style.padding = `4px ${padRight}px 4px ${padLeft}px`;
  return el;
}

function sessionSubtitle(id: string): string {
  const def = pillDefinition(id);
  return def ? def.subtitle : "Agent";
}

// ── Header ────────────────────────────────────────────────────────────────────

export function buildHeader(actions: ViewActions): ViewHost {
  const tabHome = h("button", { class: "tab tab-home", title: tl("Overview"), onclick: () => go("overview") }, svg(ICONS.house, 16));
  const tabChat = h("button", { class: "tab tab-chat", title: tl("Ask"), onclick: () => go("prompt") }, svg(ICONS.bubbleRound, 18));
  const tabMusic = h(
    "button",
    {
      class: "tab tab-music",
      title: tl("Music"),
      onclick: () => {
        actions.blip();
        actions.openMusicPlayer();
      },
    },
    svg(ICONS.musicNote, 16),
  );

  const gearBtn = h("button", { title: tl("Settings"), onclick: () => go("settings") }, svg(ICONS.gearLine, 18, { stroke: 1.6 }));
  const soundBtn = h("button", { title: tl("Mute"), onclick: () => actions.toggleSound() }, svg(ICONS.speakerLine, 18, { stroke: 1.6 }));
  const closeBtn = h("button", { class: "close", title: tl("Close"), onclick: () => actions.collapse() }, svg(ICONS.xmark, 17));
  const micDot = h("button", {
    class: "header-mic-dot",
    title: tl("Voice listening — click to toggle"),
    onclick: () => {
      const next = !(State.voice.phase !== "off");
      void Bridge.voiceSetEnabled(next);
    },
  }, dot("#22C55E", 7));

  function go(v: IslandViewName) {
    actions.blip();
    actions.setView(v);
  }

  const el = h(
    "div",
    { id: "header" },
    h("div", { class: "tabs" }, tabHome, tabChat, tabMusic),
    h("div", { class: "header-actions" }, micDot, gearBtn, soundBtn, closeBtn),
  );

  return {
    el,
    sync() {
      const v = State.view;
      tabHome.classList.toggle("on", v === "overview" || v === "empty");
      tabChat.classList.toggle("on", v === "prompt");
      gearBtn.classList.toggle("on", v === "settings");
      clear(gearBtn);
      gearBtn.append(v === "settings" ? svg(ICONS.gearFill, 18) : svg(ICONS.gearLine, 18, { stroke: 1.6 }));
      clear(soundBtn);
      soundBtn.append(svg(State.settings.soundEnabled ? ICONS.speakerLine : ICONS.speakerSlashLine, 18, { stroke: 1.6 }));
      closeBtn.style.display = State.pendingApproval ? "none" : "";
      const voicePhase = State.voice.phase;
      micDot.style.display = voicePhase === "off" ? "none" : "inline-flex";
      micDot.classList.toggle("is-listening", voicePhase === "listening");
      micDot.classList.toggle("is-error", voicePhase === "error");
      el.style.opacity = v === "confused" ? "0" : "1";
    },
  };
}

// ── Idle Agent Card ───────────────────────────────────────────────────────────

interface WhatsAppOverviewHandlers {
  activeRightMsgId: number | null;
  activeRightKind: "reply" | "classify" | null;
  threshold: number;
  visibleCategories: WaCategory[];
  onSelectMsg: (msg: ClassifiedMessage) => void;
  onClassify: (msg: ClassifiedMessage) => void;
}

function buildWhatsAppOverviewCard(
  task: AgentTask,
  actions: ViewActions,
  wa: WhatsAppOverviewHandlers,
): HTMLElement {
  const snap = WhatsAppDb.snapshot;
  const stats = snap?.stats;
  const activeCat = WhatsAppDb.filter;

  const setCat = (cat: WaCategory) => {
    actions.blip();
    WhatsAppDb.filter = cat;
    void refreshWhatsAppDb();
  };

  const tab = (id: WaCategory, label: string, count?: number, color?: string) => {
    const cls = id === activeCat ? "wa-ov-tab on" : "wa-ov-tab";
    const el = h("button", { class: cls, onclick: () => setCat(id) },
      color ? dot(color, 5) : null,
      h("span", { text: label }),
      count != null && count > 0 ? h("span", { class: "wa-ov-cnt", text: String(count) }) : null,
    );
    return el;
  };

  const unreadTag = stats && stats.unreadMessages > 0
    ? h("span", { class: "wa-ov-unread", text: `${stats.unreadMessages} unread` })
    : h("span", { class: "wa-ov-sub", text: snap?.dbExists ? `${stats?.totalMessages ?? 0} msgs` : t("DB missing") });

  const refreshBtn = h("button", {
    class: "link-btn",
    style: "color:#8e939c;margin-left:auto;font-size:10px",
    text: t("Refresh"),
    onclick: () => { actions.blip(); void refreshWhatsAppDb(); },
  });
  const settingsBtn = h("button", {
    class: "link-btn",
    style: "color:#8e939c;font-size:10px",
    text: t("Setup"),
    onclick: () => { actions.blip(); actions.openSettingsWindow("whatsapp"); },
  });

  const head = h("div", { class: "int-head" }, dot(task.color || WHATSAPP_GREEN, 7), h("b", { text: "WhatsApp" }), unreadTag, refreshBtn, settingsBtn);

  const tabDefs: Record<WaCategory, () => HTMLElement> = {
    all: () => tab("all", "All", stats?.unreadMessages),
    attention: () => tab("attention", "Work", stats?.attentionUnread, "#F5A524"),
    free: () => tab("free", "Friends", stats?.freeUnread, "#25D366"),
    spam: () => tab("spam", "Spam", stats?.spamUnread, "#F4505E"),
  };
  const tabs = h(
    "div",
    { class: "wa-ov-tabs" },
    ...wa.visibleCategories.map((id) => tabDefs[id]()),
  );

  const visibleMessages = snap ? snap.messages.filter(isUnreadOrToday) : [];
  const list = h("div", { class: "wa-ov-list" });
  if (!snap) {
    list.append(h("div", { class: "wa-ov-empty", text: t("Loading classified messages…") }));
  } else if (!snap.dbExists) {
    list.append(h("div", { class: "wa-ov-empty", text: t("whatsapp.db not found. Start the webhook server to classify messages.") }));
  } else if (visibleMessages.length === 0) {
    list.append(h("div", { class: "wa-ov-empty", text: t("No messages in this category.") }));
  } else {
    for (const msg of visibleMessages.slice(0, 12)) {
      const sender = msg.displayName || msg.chatName || msg.whatsappSenderId.split("@")[0] || "WhatsApp";
      const isReplying = wa.activeRightMsgId === msg.id && wa.activeRightKind === "reply";
      const isClassifying = wa.activeRightMsgId === msg.id && wa.activeRightKind === "classify";
      const lowConf = needsManualReview(msg, wa.threshold);

      const rowCls = [
        "wa-ov-row",
        msg.isRead ? "read" : "",
        isReplying ? "replying" : "",
        isClassifying ? "classifying" : "",
      ].filter(Boolean).join(" ");

      const reviewBadge = lowConf
        ? h("span", {
            class: "wa-ov-review-badge",
            role: "button",
            title: t("Low confidence ({pct}%) — click to classify & train", {
              pct: msg.confidence != null ? Math.round(msg.confidence * 100) : "?",
            }),
            text: msg.confidence != null ? `? ${Math.round(msg.confidence * 100)}%` : "?",
            onclick: (e: Event) => {
              e.stopPropagation();
              actions.blip();
              wa.onClassify(msg);
            },
          })
        : null;

      const row = h("button", {
        class: rowCls,
        title: `${sender} · ${msg.predictedLabel}${msg.confidence != null ? ` (${Math.round(msg.confidence * 100)}%)` : ""}`,
        onclick: () => {
          actions.blip();
          wa.onSelectMsg(msg);
        },
      },
      dot(categoryColor(msg.uiCategory), 6),
      h("span", { class: "wa-ov-sender", text: sender }),
      h("span", { class: "wa-ov-msg", text: msg.messageText || "…" }),
      h(
        "span",
        { class: "wa-ov-meta" },
        reviewBadge,
        msg.replyCount > 0 ? h("span", { class: "wa-ov-replied", text: "✓", title: t("Replied") }) : null,
        h("span", { class: "wa-ov-age", text: shortAge(msg.createdAt) }),
      ),
      );
      list.append(row);
    }
  }

  return h("div", { class: "int-card wa-ov-card" }, head, tabs, list);
}

function buildIdleAgentCard(task: AgentTask, actions: ViewActions): HTMLElement {
  const info = State.integrations[task.id];
  const def = pillDefinition(task.id);
  const isService = def?.category === "service";
  const configured = info?.configured ?? false;
  const label = isService
    ? t("Ready to integrate")
    : def?.connect.kind === "none"
      ? t("Ready · no setup needed")
      : configured
        ? t("Hooks installed")
        : t("Hooks not installed");
  const statusColor = isService
    ? "#F5A524"
    : def?.connect.kind === "none" || configured ? "#22C55E" : "#F4505E";

  const actionRow = h("div", { class: "int-actions" });
  if (task.id === "integration_claude") {
    actionRow.append(
      h("button", {
        class: "link-btn",
        style: `color:${task.color}cc`,
        text: t("Open Visual Studio Code"),
        onclick: () => void Bridge.openInVSCode(task.sessionCwd ?? null),
      }),
    );
  } else if (task.id === "agent_claude-desktop") {
    actionRow.append(
      h("button", {
        class: "link-btn",
        style: `color:${task.color}d9`,
        text: t("Open Claude"),
        onclick: () => void Bridge.openClaudeDesktop(),
      }),
    );
  }
  if (!configured && def?.connect.kind === "hooks") {
    actionRow.append(
      h("button", {
        class: "link-btn",
        style: "color:#8e939c",
        text: t("Configure hooks…"),
        onclick: () => actions.openSettingsWindow("agents"),
      }),
    );
  }

  const hint = isService
    ? t("Service pill enabled. Next step: connect its API / MCP backend.")
    : configured
      ? t("Waiting for hook events (PreToolUse, edits, approvals)…")
      : t("Install hooks in Settings → Agents & Hooks.");

  return h(
    "div",
    { class: "int-card" },
    h("div", { class: "int-head" }, dot(task.color, 7), h("b", { text: task.name }), h("span", { text: t(sessionSubtitle(task.id)) })),
    h("div", { class: "int-row" }, dot(statusColor, 6), h("span", { style: `color:${statusColor}`, text: label })),
    h("div", { class: "sub", style: "opacity:0.7;font-size:11px;margin-top:2px", text: hint }),
    actionRow,
  );
}

// ── Overview (Live Session Ticker + Agent Pills) ──────────────────────────────

export function hasSessionTicker(task: AgentTask): boolean {
  if (task.source === "agent" && !task.isIntegration) return true;
  const category = pillDefinition(task.id)?.category;
  const isSession = category === "workspace" || category === "agent" ||
    (category == null && task.id.startsWith("agent_"));
  return isSession && (task.state !== "idle" || task.steps.length > 0);
}

function buildPill(task: AgentTask, actions: ViewActions): HTMLElement {
  const label = task.id === "integration_claude" ? (pillDefinition(task.id)?.name ?? task.name) : task.name;
  const canvas = createMiniBot(task, 24);
  const pill = h(
    "div",
    { class: "pill", onclick: () => actions.setFocus(task.id) },
    canvas,
    h("span", { class: "lbl", text: label }),
  );
  pill.style.borderColor = `${task.color}24`;
  pill.addEventListener("mouseenter", () => {
    pill.style.background = `${task.color}2e`;
    pill.style.borderColor = `${task.color}8c`;
    pill.style.boxShadow = `0 2px 10px ${task.color}59`;
    (pill.querySelector(".lbl") as HTMLElement).style.color = lighten(task.color, 0.3);
  });
  pill.addEventListener("mouseleave", () => {
    pill.style.background = "";
    pill.style.borderColor = `${task.color}24`;
    pill.style.boxShadow = "";
    (pill.querySelector(".lbl") as HTMLElement).style.color = "";
  });

  if (task.pillBadge) {
    const colors = { approval: "#F5A524", finished: "#22C55E", error: "#F4505E" } as const;
    const icons = { approval: ICONS.bang, finished: ICONS.check, error: ICONS.xmark } as const;
    const inner = h("i", { style: `background:${colors[task.pillBadge]}` }, svg(icons[task.pillBadge], 6, { stroke: task.pillBadge === "finished" ? 3 : 0 }));
    const badge = h("div", { class: "pill-badge" }, inner);
    badge.style.boxShadow = `0 0 4px ${colors[task.pillBadge]}99`;
    pill.append(badge);
  }
  return pill;
}

function lighten(hex: string, amount: number): string {
  const v = parseInt(hex.replace("#", ""), 16);
  const c = [(v >> 16) & 255, (v >> 8) & 255, v & 255].map((x) =>
    Math.min(255, Math.round(x + amount * 255)),
  );
  return `rgb(${c[0]},${c[1]},${c[2]})`;
}

function buildWhatsAppReplyPanel(
  msg: ClassifiedMessage,
  actions: ViewActions,
  threshold: number,
  onClassify: () => void,
  onClose: () => void,
): { el: HTMLElement; focus: () => void; cleanup: () => void } {
  const sender = msg.chatName || msg.displayName || msg.whatsappSenderId.split("@")[0] || "WhatsApp";
  const lowConf = needsManualReview(msg, threshold);
  let sending = false;
  let disposed = false;
  let statusTimer: number | null = null;

  const statusEl = h("div", { class: "wa-reply-status" });
  const threadEl = h("div", { class: "wa-chat-thread" });

  const renderThread = (items: WaChatThreadItem[]) => {
    clear(threadEl);
    for (const item of items) {
      const isOut = item.direction === "out";
      const isFocused = !isOut && item.messageId === msg.id;
      const bubbleCls = [
        "wa-chat-bubble",
        isOut ? "out" : "in",
        isFocused ? "focus" : "",
      ].filter(Boolean).join(" ");

      const showSender = msg.chatType === "group" && !isOut && item.senderName;
      const metaText = isOut
        ? `${shortAge(item.createdAt)}${item.sendStatus === "sent" ? " ✓" : item.sendStatus === "failed" ? " !" : ""}`
        : shortAge(item.createdAt);

      threadEl.append(
        h(
          "div",
          { class: bubbleCls },
          showSender ? h("div", { class: "wa-chat-who", text: item.senderName }) : null,
          h("div", { class: "wa-chat-text", text: item.text || "…" }),
          h("div", { class: "wa-chat-meta", text: metaText }),
        ),
      );
    }
    requestAnimationFrame(() => {
      if (!disposed) threadEl.scrollTop = threadEl.scrollHeight;
    });
  };

  renderThread([
    {
      id: `m:${msg.id}`,
      messageId: msg.id,
      direction: "in",
      senderName: sender,
      text: msg.messageText || "…",
      createdAt: msg.createdAt,
      isRead: msg.isRead,
      sendStatus: null,
    },
  ]);

  const loadThread = async () => {
    const items = await Bridge.wahaDbChatThread(msg.waChatId, 30);
    if (!disposed && Array.isArray(items) && items.length > 0) {
      renderThread(items);
    }
  };
  void loadThread();

  const input = h("input", {
    class: "wa-reply-input",
    type: "text",
    placeholder: t("Type a reply…"),
    autocomplete: "off",
    spellcheck: "false",
  }) as HTMLInputElement;

  const sendBtn = h("button", {
    class: "wa-reply-send",
    type: "submit",
    text: t("Send"),
    disabled: true,
  }) as HTMLButtonElement;

  const syncBtn = () => {
    sendBtn.disabled = sending || input.value.trim().length === 0;
  };

  input.addEventListener("input", () => {
    if (statusEl.classList.contains("err")) {
      statusEl.textContent = "";
      statusEl.className = "wa-reply-status";
    }
    syncBtn();
  });

  input.addEventListener("focus", () => actions.keyboard(true));

  const submit = async () => {
    const text = input.value.trim();
    if (!text || sending) return;
    sending = true;
    input.disabled = true;
    sendBtn.disabled = true;
    sendBtn.textContent = "…";
    statusEl.textContent = "";
    statusEl.className = "wa-reply-status";
    actions.blip();

    try {
      const res = await Bridge.wahaDbReply(msg.id, text, "user");
      if (res?.ok) {
        input.value = "";
        sending = false;
        input.disabled = false;
        sendBtn.textContent = t("Send");
        syncBtn();
        statusEl.textContent = t("Sent ✓");
        statusEl.className = "wa-reply-status ok";
        void loadThread();
        void refreshWhatsAppDb();
        if (statusTimer != null) window.clearTimeout(statusTimer);
        statusTimer = window.setTimeout(() => {
          statusTimer = null;
          if (!disposed && statusEl.classList.contains("ok")) {
            statusEl.textContent = "";
            statusEl.className = "wa-reply-status";
          }
        }, 1600);
        input.focus();
      } else {
        throw new Error(res?.error || t("Could not send reply"));
      }
    } catch (err) {
      sending = false;
      input.disabled = false;
      sendBtn.textContent = t("Send");
      syncBtn();
      statusEl.textContent = err instanceof Error ? err.message : String(err);
      statusEl.className = "wa-reply-status err";
      input.focus();
    }
  };

  const form = h(
    "form",
    {
      class: "wa-reply-form",
      onsubmit: (e: Event) => {
        e.preventDefault();
        void submit();
      },
    },
    input,
    sendBtn,
  );

  const readBtn = !msg.isRead
    ? (h("button", {
        class: "wa-head-btn",
        type: "button",
        title: t("Mark as read"),
        text: t("Mark as read"),
        onclick: () => {
          actions.blip();
          readBtn!.remove();
          void Bridge.wahaDbMarkRead(msg.id, true).then(() => refreshWhatsAppDb());
        },
      }) as HTMLButtonElement)
    : null;

  const classifyBtn = lowConf
    ? h("button", {
        class: "wa-head-btn warn",
        type: "button",
        title: t("Classify"),
        text: t("Classify"),
        onclick: () => {
          actions.blip();
          onClassify();
        },
      })
    : null;

  const closeBtn = h("button", {
    class: "wa-reply-close",
    type: "button",
    title: t("Back to tools"),
    text: "×",
    onclick: () => {
      actions.blip();
      onClose();
    },
  });

  const head = h(
    "div",
    { class: "wa-reply-head" },
    dot(categoryColor(msg.uiCategory), 6),
    h("span", { class: "wa-reply-sender", text: sender }),
    h("span", { class: "wa-reply-age", text: shortAge(msg.createdAt) }),
    classifyBtn,
    readBtn,
    closeBtn,
  );

  const el = h("div", { class: "wa-reply-panel" }, head, threadEl, statusEl, form);

  return {
    el,
    focus: () => {
      requestAnimationFrame(() => input.focus());
    },
    cleanup: () => {
      disposed = true;
      if (statusTimer != null) {
        window.clearTimeout(statusTimer);
        statusTimer = null;
      }
    },
  };
}

function buildWhatsAppClassifyPanel(
  msg: ClassifiedMessage,
  actions: ViewActions,
  onClose: () => void,
): { el: HTMLElement; focus: () => void; cleanup: () => void } {
  const sender = msg.displayName || msg.chatName || msg.whatsappSenderId.split("@")[0] || "WhatsApp";
  const pct = msg.confidence != null ? `${Math.round(msg.confidence * 100)}%` : "Review";
  let saving = false;
  let closeTimer: number | null = null;

  const statusEl = h("div", { class: "wa-reply-status" });
  const labelButtons: HTMLButtonElement[] = [];

  const choose = async (label: "work" | "friends" | "spam", display: string) => {
    if (saving) return;
    saving = true;
    for (const b of labelButtons) b.disabled = true;
    statusEl.textContent = t("Learning…");
    statusEl.className = "wa-reply-status ok";
    actions.blip();

    try {
      const ok = await Bridge.wahaDbReclassify(msg.id, label);
      if (!ok) throw new Error(t("Could not update label"));
      statusEl.textContent = t("Learned: {label} ✓", { label: display });
      statusEl.className = "wa-reply-status ok";
      void refreshWhatsAppDb();
      closeTimer = window.setTimeout(() => {
        closeTimer = null;
        onClose();
      }, 750);
    } catch (err) {
      saving = false;
      for (const b of labelButtons) b.disabled = false;
      statusEl.textContent = err instanceof Error ? err.message : String(err);
      statusEl.className = "wa-reply-status err";
    }
  };

  const makeBtn = (label: "work" | "friends" | "spam", display: string, color: string, cls: string) => {
    const btn = h(
      "button",
      {
        class: `wa-cls-btn ${cls}`,
        type: "button",
        onclick: () => void choose(label, display),
      },
      dot(color, 5),
      h("span", { text: display }),
    ) as HTMLButtonElement;
    labelButtons.push(btn);
    return btn;
  };

  const closeBtn = h("button", {
    class: "wa-reply-close",
    type: "button",
    title: t("Back to tools"),
    text: "×",
    onclick: () => {
      actions.blip();
      onClose();
    },
  });

  const head = h(
    "div",
    { class: "wa-reply-head" },
    dot("#F5A524", 6),
    h("span", { class: "wa-reply-sender", text: sender }),
    h("span", { class: "wa-cls-conf", text: pct }),
    closeBtn,
  );

  const quote = h("div", {
    class: "wa-reply-quote classify",
    text: msg.messageText || "…",
  });

  const actionsBar = h(
    "div",
    { class: "wa-cls-btns" },
    makeBtn("work", t("Work"), "#F5A524", "work"),
    makeBtn("friends", t("Friends"), "#25D366", "friends"),
    makeBtn("spam", t("Spam"), "#F4505E", "spam"),
  );

  const el = h("div", { class: "wa-reply-panel" }, head, quote, statusEl, actionsBar);

  return {
    el,
    focus: () => {},
    cleanup: () => {
      if (closeTimer != null) {
        window.clearTimeout(closeTimer);
        closeTimer = null;
      }
    },
  };
}

function buildOverview(actions: ViewActions): ViewHost {
  let activeDiffId: number | null = null;
  let waRightPanel: { kind: "reply" | "classify"; msg: ClassifiedMessage } | null = null;
  let activeRightHost: { key: string; cleanup: () => void } | null = null;

  const closeDiff = () => {
    if (activeDiffId == null) return;
    activeDiffId = null;
    State.notify();
  };

  const closeWaRight = (notify = true) => {
    const hadPanel = waRightPanel != null || activeRightHost != null;
    if (activeRightHost) {
      activeRightHost.cleanup();
      activeRightHost = null;
    }
    waRightPanel = null;
    if (hadPanel) {
      actions.keyboard(false);
      actions.holdOpen(false);
      if (notify) State.notify();
    }
  };

  const openWaRight = (kind: "reply" | "classify", msg: ClassifiedMessage) => {
    waRightPanel = { kind, msg };
    actions.holdOpen(true);
    actions.keyboard(kind === "reply");
    State.notify();
  };

  const ticker = new Ticker((diffId) => {
    actions.blip();
    activeDiffId = diffId;
    State.notify();
  });
  const who = h("div", { class: "who" });
  const tickerBody = h("div", { class: "card-body" }, who, ticker.el);
  const leftBody = h("div", { class: "left-body" });
  const jump = h(
    "button",
    { class: "icon-btn jump", title: tl("Open"), onclick: () => actions.openTarget() },
    svg(ICONS.arrowUpRight, 12),
  );
  const left = card(null, leftBody, jump);
  const pills = h("div", { class: "pills" });
  const replySlot = h("div", { class: "wa-reply-slot" });
  replySlot.style.display = "none";
  const right = card(null, pills, replySlot);

  const el = h("div", { class: "view overview" },
    h("div", { class: "left" }, left),
    h("div", { class: "right" }, right),
  );

  let pillIds = "";
  let lastFocus: string | null = null;
  let mode: "ticker" | "card" | "diff" | null = null;
  let cardKey = "";

  State.subscribe(() => {
    if (State.view !== "overview" || State.mode !== "expanded") {
      if (activeDiffId != null) activeDiffId = null;
      if (waRightPanel != null) closeWaRight(false);
    }
  });
  window.addEventListener(
    "keydown",
    (e) => {
      if (e.key !== "Escape" || State.view !== "overview") return;
      if (activeDiffId != null) {
        e.stopImmediatePropagation();
        closeDiff();
        return;
      }
      if (waRightPanel != null) {
        e.stopImmediatePropagation();
        closeWaRight();
        return;
      }
    },
    true,
  );

  return {
    el,
    tick(nowMs: number) {
      if (mode !== "ticker") return false;
      ticker.tick(nowMs);
      return ticker.animating;
    },
    command(command) {
      if (command !== "toggleDiff") return;
      if (activeDiffId != null) {
        closeDiff();
        return;
      }
      const task = State.focusTask;
      const diffs = task ? State.sessionDiffs.get(task.id) : undefined;
      const last = diffs?.[diffs.length - 1];
      if (last?.id == null) return;
      activeDiffId = last.id;
      State.notify();
    },
    sync() {
      const task = State.focusTask;
      if (task?.id !== lastFocus) {
        lastFocus = task?.id ?? null;
        activeDiffId = null;
        closeWaRight(false);
        cardKey = "";
        mode = null;
      }

      const sessionActive = task != null && hasSessionTicker(task);
      const diff = task && activeDiffId != null ? State.findDiff(task.id, activeDiffId) : null;
      if (!diff) activeDiffId = null;

      if (task && diff) {
        const key = `diff~${task.id}~${diff.id}`;
        if (key !== cardKey) {
          cardKey = key;
          mode = "diff";
          clear(leftBody);
          leftBody.append(buildDiffCard(diff, {
            dismiss: () => {
              actions.blip();
              closeDiff();
            },
            open: (path) => void Bridge.openFileInVSCode(path),
          }));
        }
      } else if (task && sessionActive) {
        if (mode !== "ticker") {
          clear(leftBody);
          leftBody.append(tickerBody);
          mode = "ticker";
          cardKey = "";
        }
        clear(who);
        who.append(
          dot(task.color, 7),
          h("span", { class: "name", text: task.name }),
          h("span", { class: "tool", text: t(sessionSubtitle(task.id)) }),
        );
        if (task.steps.length > 1) {
          who.append(h("span", {
            class: "count",
            text: `${Math.min(task.stepIndex + 1, task.steps.length)}/${task.steps.length}`,
          }));
        }
        ticker.sync(task);
      } else if (task && task.id === WHATSAPP_PILL_ID) {
        const threshold = effectiveWaThreshold(State.settings.waConfidenceThreshold);
        const visibleCategories = effectiveWaVisibleCategories(State.settings.waVisibleCategories);
        if (!visibleCategories.includes(WhatsAppDb.filter)) {
          WhatsAppDb.filter = visibleCategories[0];
          void refreshWhatsAppDb();
        }
        const snap = WhatsAppDb.snapshot;
        const visible = snap ? snap.messages.filter(isUnreadOrToday) : [];
        const rightSig = waRightPanel ? `${waRightPanel.kind}:${waRightPanel.msg.id}` : "";
        const sig = snap
          ? `${snap.dbExists}~${WhatsAppDb.filter}~${threshold}~${visibleCategories.join(",")}~${rightSig}~${snap.stats.totalMessages}~${snap.stats.unreadMessages}~${visible.map((m) => `${m.id}:${m.isRead}:${m.replyCount}:${m.predictedLabel}:${m.confidence ?? ""}`).join(",")}`
          : `loading~${WhatsAppDb.filter}~${visibleCategories.join(",")}`;
        const key = `wa~${sig}`;
        if (key !== cardKey) {
          cardKey = key;
          mode = "card";
          clear(leftBody);
          leftBody.append(buildWhatsAppOverviewCard(task, actions, {
            activeRightMsgId: waRightPanel?.msg.id ?? null,
            activeRightKind: waRightPanel?.kind ?? null,
            threshold,
            visibleCategories,
            onSelectMsg: (msg) => {
              if (waRightPanel?.kind === "reply" && waRightPanel.msg.id === msg.id) {
                closeWaRight();
              } else {
                openWaRight("reply", msg);
              }
            },
            onClassify: (msg) => {
              openWaRight("classify", msg);
            },
          }));
        }
      } else if (task) {
        const info = State.integrations[task.id];
        const key = `idle~${task.id}~${task.color}~${info?.configured ?? false}`;
        if (key !== cardKey) {
          cardKey = key;
          mode = "card";
          clear(leftBody);
          leftBody.append(buildIdleAgentCard(task, actions));
        }
      }

      jump.style.display = mode === "diff" || task?.id === WHATSAPP_PILL_ID ? "none" : "";

      if (task?.id === WHATSAPP_PILL_ID && waRightPanel != null) {
        pills.style.display = "none";
        replySlot.style.display = "";
        const hostKey = `${waRightPanel.kind}:${waRightPanel.msg.id}`;
        if (activeRightHost?.key !== hostKey) {
          activeRightHost?.cleanup();
          clear(replySlot);
          const threshold = effectiveWaThreshold(State.settings.waConfidenceThreshold);
          const activeMsg = waRightPanel.msg;
          const panel =
            waRightPanel.kind === "reply"
              ? buildWhatsAppReplyPanel(
                  activeMsg,
                  actions,
                  threshold,
                  () => openWaRight("classify", activeMsg),
                  () => closeWaRight(),
                )
              : buildWhatsAppClassifyPanel(activeMsg, actions, () => closeWaRight());
          replySlot.append(panel.el);
          activeRightHost = { key: hostKey, cleanup: panel.cleanup };
          panel.focus();
        }
      } else {
        if (activeRightHost) {
          activeRightHost.cleanup();
          activeRightHost = null;
          clear(replySlot);
        }
        replySlot.style.display = "none";
        pills.style.display = "";

        const others = State.otherTasks;
        const pillKey = others.map((t) => `${t.id}:${t.color}:${t.pillBadge ?? ""}`).join("|");
        if (pillKey !== pillIds) {
          pillIds = pillKey;
          clear(pills);
          for (const t of others) pills.append(buildPill(t, actions));
          pruneMiniBots();
        }
      }
    },
  };
}

// ── Empty ─────────────────────────────────────────────────────────────────────

function buildEmpty(actions: ViewActions): ViewHost {
  const body = h(
    "div",
    { class: "stack", style: "padding:0 18px 0 118px;flex-direction:row;align-items:center;gap:16px" },
    h(
      "div",
      { style: "display:flex;flex-direction:column;gap:5px" },
      h("div", { class: "title", text: tl("Nothing running right now.") }),
      h("div", { class: "sub", text: tl("Waiting for agent hooks, or ask me anything.") }),
    ),
    h("div", { class: "grow" }),
    btn(tl("Ask"), "primary", () => actions.setView("prompt")),
  );
  return { el: h("div", { class: "view" }, card(null, body)), sync() {} };
}

// ── Approval ──────────────────────────────────────────────────────────────────

const CLICK_GUARD_MS = 600;

function foldButton(actions: ViewActions): HTMLElement {
  return h(
    "button",
    { class: "icon-btn fold", title: tl("Later — keep it waiting"), onclick: () => actions.foldApproval() },
    svg(ICONS.chevronUp, 8, { stroke: 2.4 }),
  );
}

function buildApproval(actions: ViewActions): ViewHost {
  const who = h("div");
  const code = h("div", { class: "code" });
  const row = h("div", { class: "actions" });
  const el = h("div", { class: "view" },
    card("amber", stack(116, 16, who, code, row), foldButton(actions)));
  let rowKey = "";
  let shownFor: string | null = null;
  let shownAt = 0;
  const guarded = (d: "allow" | "deny") => () => {
    if (performance.now() - shownAt < CLICK_GUARD_MS) return;
    actions.decide(d);
  };
  const inTerminal = () => {
    if (performance.now() - shownAt < CLICK_GUARD_MS) return;
    actions.answerInTerminal();
  };
  return {
    el,
    sync() {
      const req = State.pendingApproval?.requestId ?? null;
      if (req !== shownFor) {
        shownFor = req;
        shownAt = performance.now();
      }
      clear(who);
      who.append(agentWho(State.focusTask, t("needs permission")));
      code.textContent = State.pendingApproval?.command || State.pendingApproval?.tool || "…";
      const agy = State.pendingApproval?.pillId === "agent_antigravity";
      const key = agy ? "agy" : "built";
      if (rowKey === key) return;
      rowKey = key;
      clear(row);
      row.append(
        btn(tl("Deny"), "secondary", guarded("deny"), "N"),
        btn(tl("Allow"), "primary", guarded("allow"), "Y"),
      );
      if (agy) row.append(btn(tl("Reply in terminal"), "secondary", inTerminal));
    },
  };
}

// ── Question ──────────────────────────────────────────────────────────────────

function buildQuestion(actions: ViewActions): ViewHost {
  const who = h("div");
  const title = h("div", { class: "title question-text" });
  const row = h("div", { class: "actions options" });
  const fold = foldButton(actions);
  const el = h("div", { class: "view" }, card("cyan", stack(116, 16, who, title, row), fold));

  let requestId = "";
  let index = 0;
  let answers: Record<string, string | string[]> = {};
  let picked = new Set<string>();
  let rowKey = "";

  const next = (question: string, answer: string | string[], total: number) => {
    answers[question] = answer;
    picked = new Set();
    index += 1;
    if (index >= total) actions.answer(answers);
    else State.notify();
  };

  return {
    el,
    sync() {
      const questions = State.pendingApproval?.questions;
      clear(who);
      fold.style.display = State.pendingApproval ? "" : "none";

      if (!questions) {
        who.append(agentWho(State.focusTask, t("is asking a question")));
        const task = State.focusTask;
        title.textContent = (task && lastTextStep(task.steps)) ?? t("Claude needs an answer.");
        if (rowKey !== "terminal") {
          rowKey = "terminal";
          clear(row);
          row.append(h("div", { class: "sub", text: tl("Answer it in your terminal.") }));
        }
        return;
      }

      if (State.pendingApproval!.requestId !== requestId) {
        requestId = State.pendingApproval!.requestId;
        index = 0;
        answers = {};
        picked = new Set();
      }
      const q = questions[Math.min(index, questions.length - 1)];
      const asking = questions.length > 1
        ? t("is asking ({index} of {total})", { index: index + 1, total: questions.length })
        : t("is asking");
      who.append(agentWho(State.focusTask, asking));
      title.textContent = q.question;
      title.title = q.question;

      const key = `${requestId}:${index}:${[...picked].join("|")}`;
      if (rowKey === key) return;
      rowKey = key;
      clear(row);
      for (const option of q.options) {
        const on = picked.has(option.label);
        const button = btn(option.label, on ? "primary" : "secondary", () => {
          if (!q.multiSelect) {
            next(q.question, option.label, questions.length);
            return;
          }
          if (on) picked.delete(option.label);
          else picked.add(option.label);
          State.notify();
        });
        if (option.description) button.title = option.description;
        row.append(button);
      }
      if (q.multiSelect) {
        const done = btn(tl("Done"), "primary", () => {
          if (picked.size > 0) next(q.question, [...picked], questions.length);
        });
        if (picked.size === 0) done.classList.add("off");
        row.append(done);
      }
      row.append(
        h("button", {
          class: "link-btn",
          style: "color:#8e939c",
          text: tl("Answer in terminal"),
          onclick: () => actions.answerInTerminal(),
        }),
      );
    },
  };
}

// ── Error & Finished ──────────────────────────────────────────────────────────

function buildError(actions: ViewActions): ViewHost {
  const who = h("div");
  const title = h("div", { class: "title" });
  const detail = h("div", { class: "detail" });
  const row = h("div", { class: "actions" },
    btn(tl("Retry"), "primary", () => actions.setView(State.defaultView())),
    btn(tl("OK"), "secondary", () => actions.collapse()),
  );
  const el = h("div", { class: "view" }, card("red", stack(116, 16, who, title, detail, row)));
  return {
    el,
    sync() {
      const task = State.focusTask;
      clear(who);
      const whoLabel = task?.source === "agent" ? t("Agent") : "Claude Code";
      who.append(agentWho(task, whoLabel));
      title.textContent = t("Session stopped on an error.");
      detail.textContent = (task && lastTextStep(task.steps)) ?? t("No detail available.");
    },
  };
}

function buildFinished(actions: ViewActions): ViewHost {
  const who = h("div");
  const title = h("div", { class: "title one-line" });
  const open = btn(tl("Open terminal"), "primary", () => actions.openTerminal());
  const row = h("div", { class: "actions" },
    open,
    btn(tl("OK"), "secondary", () => actions.collapse()),
  );
  const el = h("div", { class: "view" }, card("green", stack(116, 16, who, title, row)));
  return {
    el,
    sync() {
      clear(who);
      const agent = State.focusTask?.source === "agent";
      who.append(agentWho(State.focusTask, agent ? t("finished") : t("Claude Code finished")));
      const task = State.focusTask;
      title.textContent = task?.finalLine || (task && lastTextStep(task.steps)) || t("Session finished");
      const label = task?.id === "agent_claude-desktop" ? t("Open Claude") : t("Open terminal");
      const span = open.firstElementChild as HTMLElement;
      if (span.textContent !== label) span.textContent = label;
    },
  };
}

function buildConfused(): ViewHost {
  const body = h(
    "div",
    { class: "stack", style: "padding:0 18px 0 128px" },
    h("div", { class: "title", text: tl("Too many hits at once.") }),
    h("div", { class: "sub", text: tl("Give me a sec — back to work in three seconds.") }),
  );
  return { el: h("div", { class: "view" }, card("pink", body)), sync() {} };
}

function buildNote(): ViewHost {
  const title = h("div", { class: "title" });
  const el = h("div", { class: "view" }, card(null, h("div", { class: "stack", style: "padding:0 18px 0 98px" }, title)));
  return {
    el,
    sync() {
      title.textContent = State.noteMessage ?? "";
    },
  };
}

// ── In-island quick settings ──────────────────────────────────────────────────

function buildSettings(actions: ViewActions): ViewHost {
  const soundSwitch = h("button", { class: "switch", onclick: () => actions.toggleSound() });
  const volume = h("input", {
    type: "range", min: "0", max: "0.2", step: "0.005",
    oninput: (e: Event) => actions.setVolume(Number((e.target as HTMLInputElement).value)),
  }) as HTMLInputElement;
  const autoLabel = h("span", {});
  const segButtons = [10, 15, 30].map((s) =>
    h("button", { onclick: () => actions.setAutoClose(s) }, `${s}s`),
  );
  const claudeBadge = h("span", { class: "status-badge" });
  const agyBadge = h("span", { class: "status-badge" });

  const rows = h(
    "div",
    { class: "settings-rows" },
    h("div", { class: "settings-row" }, soundSwitch, h("span", { text: tl("Sound") }), volume),
    h("div", { class: "settings-row" }, svg(ICONS.timer, 12), autoLabel, h("div", { class: "seg" }, ...segButtons)),
    h(
      "div",
      { class: "settings-row", style: "gap:14px" },
      claudeBadge,
      agyBadge,
      h("div", { class: "grow" }),
      h("button", {
        class: "link-btn",
        style: "color:#8e939c;font-size:11.5px",
        text: tl("Settings…"),
        onclick: () => actions.openSettingsWindow("agents"),
      }),
    ),
  );

  const el = h("div", { class: "view" },
    card(null, h("div", { class: "stack", style: "padding:14px 16px 14px 84px" }, rows)));

  return {
    el,
    sync() {
      const s = State.settings;
      soundSwitch.classList.toggle("on", s.soundEnabled);
      volume.value = String(s.soundVolume);
      volume.style.opacity = s.soundEnabled ? "1" : "0.4";
      autoLabel.textContent = t("Auto-close · {seconds}s", { seconds: Math.round(s.autoCloseInterval) });
      segButtons.forEach((b, i) => b.classList.toggle("on", s.autoCloseInterval === [10, 15, 30][i]));
      clear(claudeBadge);
      claudeBadge.append(dot(s.hooksInstalled ? "#22C55E" : "#F4505E", 6), h("span", { text: "Claude Code" }));
      clear(agyBadge);
      const agyOn = State.integrations["agent_antigravity"]?.configured ?? false;
      agyBadge.append(dot(agyOn ? "#22C55E" : "#F4505E", 6), h("span", { text: "Antigravity" }));
    },
  };
}

// ── Registry ──────────────────────────────────────────────────────────────────

export function buildViews(
  actions: ViewActions,
  onChatHeightChange: () => void,
): Map<IslandViewName, ViewHost> {
  const map = new Map<IslandViewName, ViewHost>();
  map.set("overview", buildOverview(actions));
  map.set("empty", buildEmpty(actions));
  map.set("approval", buildApproval(actions));
  map.set("question", buildQuestion(actions));
  map.set("error", buildError(actions));
  map.set("finished", buildFinished(actions));
  map.set("confused", buildConfused());
  map.set("note", buildNote());
  map.set("settings", buildSettings(actions));
  map.set("prompt", buildPrompt(onChatHeightChange));
  map.set("voice", buildVoice());
  map.set("wardrobe", buildWardrobe(actions));
  return map;
}
