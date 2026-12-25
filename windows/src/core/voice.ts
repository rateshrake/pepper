// Pure voice state reducer + Tauri event subscriber for the Island.
// Captions-only mode: transcripts are shown live over the Island and logged
// (last 50 finals) without sending anything to the assistant.
// Also drives the Island's fluid listening border/background choreography:
//   - wake -> "expanding" (540 ms fluid bloom while opening)
//   - speaking/listening -> "listening" (continuous flowing border + voice energy)
//   - processing/transcribing -> "transcribing" (flow stops immediately)
//   - armed/off -> "off" (0% idle GPU/CPU)

import {
  Bridge,
  onEvent,
  type ParsedToolCall,
  type VoiceCaptionEvent,
  type VoiceFlowVisual,
  type VoiceLevelEvent,
  type VoiceProfileStatus,
  type VoiceSlmEvent,
  type VoiceStateEvent,
} from "./bridge";
import { requestSlmToolApproval } from "./assistant";
import {
  DEFAULT_VOICE_SLM,
  State,
  type VoiceLogEntry,
  type VoiceSlmState,
  type VoiceViewState,
} from "./state";
import type { Island } from "../island/island";

export const MAX_VOICE_LOG = 50;
export const VOICE_HOLD_MS = 6_000;
export const VOICE_SLM_HOLD_MS = 10_000;
export const VOICE_EXPAND_BLOOM_MS = 540;

export function flowForPhase(
  phase: VoiceViewState["phase"],
  enteringListening: boolean,
): VoiceFlowVisual {
  if (phase === "listening") return enteringListening ? "expanding" : "listening";
  if (phase === "transcribing") return "transcribing";
  return "off";
}

export function smoothVoiceEnergy(prev: number, rms: number): number {
  // Normalize typical speech RMS (0.01..0.22) cleanly into [0, 1].
  const target = Math.max(0, Math.min(1, (rms - 0.008) / 0.16));
  const alpha = target > prev ? 0.45 : 0.25;
  const next = prev + (target - prev) * alpha;
  return next < 0.005 ? 0 : Number(next.toFixed(3));
}

export function reduceVoiceState(
  prev: VoiceViewState,
  event: VoiceStateEvent,
): VoiceViewState {
  const enteringListening = event.state === "listening" && prev.phase !== "listening";
  const nextFlow: VoiceFlowVisual =
    event.state === "listening"
      ? enteringListening
        ? "expanding"
        : prev.flow === "expanding"
          ? "expanding"
          : "listening"
      : flowForPhase(event.state, false);

  const next: VoiceViewState = {
    ...prev,
    phase: event.state,
    flow: nextFlow,
    energy: event.state === "listening" ? prev.energy : 0,
    model: event.model || prev.model,
    modelLoaded: event.loaded,
    reason: event.reason ?? null,
  };
  if (enteringListening) {
    next.caption = "";
    next.final = false;
    next.audioMs = 0;
    next.decodeMs = 0;
    next.slm = { ...DEFAULT_VOICE_SLM };
  }
  return next;
}

export function formatSlmCallChip(call: { name: string; arguments: Record<string, unknown> }): string {
  const pairs = Object.entries(call.arguments ?? {})
    .filter(([, v]) => v !== "" && v !== null && v !== undefined)
    .map(([k, v]) => `${k}=${typeof v === "string" ? `"${v}"` : JSON.stringify(v)}`);
  return `${call.name}(${pairs.join(", ")})`;
}

export function summarizeSlmEvent(ev: VoiceSlmEvent): string {
  if (ev.phase === "error") return `Error: ${ev.error ?? "SLM failed"}`;
  if (ev.toolCalls.length > 0) return ev.toolCalls.map(formatSlmCallChip).join(" · ");
  if (ev.assistantReply) return ev.assistantReply;
  return "(no output)";
}

export function reduceVoiceSlm(
  prev: VoiceViewState,
  log: VoiceLogEntry[],
  event: VoiceSlmEvent,
): { voice: VoiceViewState; log: VoiceLogEntry[] } {
  const slm: VoiceSlmState = {
    captionId: event.captionId,
    phase: event.phase,
    activeWindow: event.activeWindow || "Desktop",
    backend: event.backend || "",
    rawOutput: event.rawOutput || "",
    toolCalls: event.toolCalls ?? [],
    assistantReply: event.assistantReply ?? null,
    latencyMs: event.latencyMs ?? 0,
    autoExecuted: Boolean(event.autoExecuted),
    execResults: event.execResults ?? [],
    error: event.error ?? null,
  };
  const voice: VoiceViewState = { ...prev, slm };

  if (event.phase === "thinking" || event.captionId <= 0) {
    return { voice, log };
  }
  const summary = summarizeSlmEvent(event);
  const nextLog = log.map((entry) =>
    entry.id === event.captionId
      ? { ...entry, slmSummary: summary, slmLatencyMs: event.latencyMs }
      : entry,
  );
  return { voice, log: nextLog };
}

export function reduceVoiceCaption(
  prev: VoiceViewState,
  log: VoiceLogEntry[],
  event: VoiceCaptionEvent,
  now = Date.now(),
): { voice: VoiceViewState; log: VoiceLogEntry[] } {
  const voice: VoiceViewState = {
    ...prev,
    captionId: event.id,
    caption: event.text,
    final: event.final,
    audioMs: event.audioMs,
    decodeMs: event.decodeMs,
    model: event.model || prev.model,
  };

  if (!event.final || !event.text.trim()) {
    return { voice, log };
  }

  const entry: VoiceLogEntry = {
    id: event.id,
    timestamp: now,
    model: voice.model,
    audioMs: event.audioMs,
    decodeMs: event.decodeMs,
    text: event.text.trim(),
  };
  const nextLog = [entry, ...log].slice(0, MAX_VOICE_LOG);
  return { voice, log: nextLog };
}

/** Approval cards always win over voice caption expansion. */
export function shouldExpandForVoice(
  pendingApproval: unknown,
  currentView: string,
): boolean {
  return !pendingApproval && currentView !== "approval" && currentView !== "question";
}

let collapseTimer: number | null = null;
let expandBloomTimer: number | null = null;

function clearCollapseTimer() {
  if (collapseTimer !== null) {
    window.clearTimeout(collapseTimer);
    collapseTimer = null;
  }
}

function clearExpandBloomTimer() {
  if (expandBloomTimer !== null) {
    window.clearTimeout(expandBloomTimer);
    expandBloomTimer = null;
  }
}

let activeIsland: Island | null = null;

function scheduleVoiceCollapse(island: Island, holdMs: number) {
  clearCollapseTimer();
  collapseTimer = window.setTimeout(() => {
    collapseTimer = null;
    if (
      State.view === "voice" &&
      State.voice.phase === "armed" &&
      State.voice.slm.phase !== "thinking" &&
      !State.pendingApproval
    ) {
      island.collapse();
    }
  }, holdMs);
}

/** Executes parsed SLM tool calls on demand (e.g., clicking Run on a dry-run voice card). */
export async function executeVoiceSlmCalls(calls: ParsedToolCall[]): Promise<void> {
  if (calls.length === 0) return;
  clearCollapseTimer();
  activeIsland?.setVoiceHold(true);
  try {
    const initial = await Bridge.slmExecuteCalls(calls, false);
    const finalResults = [...initial];
    for (let i = 0; i < initial.length; i++) {
      if (initial[i].requiresApproval) {
        const approved = await requestSlmToolApproval(calls[i], initial[i].summary);
        if (approved) {
          const ran = await Bridge.slmExecuteCalls([calls[i]], true);
          if (ran[0]) finalResults[i] = ran[0];
        } else {
          finalResults[i] = {
            tool: calls[i].name,
            ok: false,
            summary: "Denied by user",
            requiresApproval: false,
          };
        }
      }
    }
    State.voice = {
      ...State.voice,
      slm: {
        ...State.voice.slm,
        autoExecuted: true,
        execResults: finalResults,
      },
    };
    State.notify();
  } catch (err) {
    State.voice = {
      ...State.voice,
      slm: {
        ...State.voice.slm,
        error: String(err).replace(/^Error:\s*/, ""),
      },
    };
    State.notify();
  } finally {
    activeIsland?.setVoiceHold(false);
    if (activeIsland) scheduleVoiceCollapse(activeIsland, VOICE_SLM_HOLD_MS);
  }
}

export function registerVoiceHandlers(island: Island): void {
  activeIsland = island;
  // Hydrate initial voice engine & personalization status from Rust.
  void Promise.all([Bridge.voiceStatus(), Bridge.voiceProfileStatus()]).then(([status, profile]) => {
    if (status) {
      State.voice = {
        ...reduceVoiceState(State.voice, {
          state: status.state,
          model: status.model,
          reason: status.reason,
          loaded: status.modelLoaded,
        }),
        personalized: Boolean(profile?.personalized ?? status.personalized),
      };
    } else if (profile) {
      State.voice = { ...State.voice, personalized: profile.personalized };
    }
    State.notify();
  });

  void onEvent<VoiceProfileStatus>("voice-profile-changed", (prof) => {
    State.voice = { ...State.voice, personalized: prof.personalized };
    State.notify();
  });

  void onEvent<VoiceLevelEvent>("voice-level", (ev) => {
    if (State.voice.phase !== "listening") return;
    const energy = smoothVoiceEnergy(State.voice.energy, ev.rms);
    if (Math.abs(energy - State.voice.energy) < 0.015) return;
    State.voice = { ...State.voice, energy };
    island.setVoiceEnergy(energy);
  });

  void onEvent<VoiceStateEvent>("voice-state", (ev) => {
    const prevPhase = State.voice.phase;
    State.voice = reduceVoiceState(State.voice, ev);

    if (ev.state === "listening") {
      clearCollapseTimer();
      State.stateOverride = null;
      island.setVoiceHold(true);
      if (prevPhase !== "listening") {
        clearExpandBloomTimer();
        expandBloomTimer = window.setTimeout(() => {
          expandBloomTimer = null;
          if (State.voice.phase === "listening" && State.voice.flow === "expanding") {
            State.voice = { ...State.voice, flow: "listening" };
            State.notify();
          }
        }, VOICE_EXPAND_BLOOM_MS);
      }
      if (shouldExpandForVoice(State.pendingApproval, State.view)) {
        island.alert("voice");
      }
    } else if (ev.state === "transcribing") {
      clearCollapseTimer();
      clearExpandBloomTimer();
      island.setVoiceHold(true);
      island.setVoiceEnergy(0);
      State.stateOverride = "thinking";
    } else if (ev.state === "armed") {
      clearExpandBloomTimer();
      island.setVoiceHold(false);
      island.setVoiceEnergy(0);
      if (State.stateOverride === "thinking") State.stateOverride = null;
      // Returning to armed without a final caption (e.g. silence timeout): collapse right away.
      if (prevPhase === "listening" && !State.voice.final && State.view === "voice") {
        clearCollapseTimer();
        island.collapse();
      }
    } else if (ev.state === "off" || ev.state === "error") {
      clearExpandBloomTimer();
      island.setVoiceHold(false);
      island.setVoiceEnergy(0);
      if (State.stateOverride === "thinking") State.stateOverride = null;
      clearCollapseTimer();
    }

    State.notify();
  });

  void onEvent<VoiceCaptionEvent>("voice-caption", (ev) => {
    const { voice, log } = reduceVoiceCaption(State.voice, State.voiceLog, ev);
    State.voice = voice;
    State.voiceLog = log;

    if (shouldExpandForVoice(State.pendingApproval, State.view)) {
      if (State.mode !== "expanded" || State.view !== "voice") {
        island.alert("voice");
      }
    }

    if (ev.final) {
      const slmOn = State.settings.voice?.slmEnabled !== false && ev.text.trim().length > 0;
      if (slmOn) {
        // Keep the notch open while FunctionGemma generates the tool call.
        State.stateOverride = "thinking";
        island.setVoiceHold(true);
        clearCollapseTimer();
      } else {
        if (State.stateOverride === "thinking") State.stateOverride = null;
        island.setVoiceHold(false);
        scheduleVoiceCollapse(island, VOICE_HOLD_MS);
      }
    }

    State.notify();
  });

  void onEvent<VoiceSlmEvent>("voice-slm", (ev) => {
    const { voice, log } = reduceVoiceSlm(State.voice, State.voiceLog, ev);
    State.voice = voice;
    State.voiceLog = log;

    if (shouldExpandForVoice(State.pendingApproval, State.view)) {
      if (State.mode !== "expanded" || State.view !== "voice") {
        island.alert("voice");
      }
    }

    if (ev.phase === "thinking") {
      State.stateOverride = "thinking";
      island.setVoiceHold(true);
      clearCollapseTimer();
    } else {
      if (State.stateOverride === "thinking") State.stateOverride = null;
      island.setVoiceHold(false);
      scheduleVoiceCollapse(island, VOICE_SLM_HOLD_MS);

      if (ev.pendingApprovals && ev.pendingApprovals.length > 0) {
        void (async () => {
          const updated = [...(State.voice.slm.execResults ?? [])];
          for (const item of ev.pendingApprovals) {
            const approved = await requestSlmToolApproval(item.call, item.summary);
            const idx = updated.findIndex((r) => r.requiresApproval && r.tool === item.call.name);
            if (approved) {
              try {
                const ran = await Bridge.slmExecuteCalls([item.call], true);
                if (idx >= 0 && ran[0]) updated[idx] = ran[0];
              } catch (err) {
                if (idx >= 0) {
                  updated[idx] = {
                    tool: item.call.name,
                    ok: false,
                    summary: String(err),
                    requiresApproval: false,
                  };
                }
              }
            } else if (idx >= 0) {
              updated[idx] = {
                tool: item.call.name,
                ok: false,
                summary: "Denied by user",
                requiresApproval: false,
              };
            }
          }
          State.voice = {
            ...State.voice,
            slm: { ...State.voice.slm, execResults: updated },
          };
          State.notify();
        })();
      }
    }

    State.notify();
  });
}
