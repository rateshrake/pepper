// Voice caption + FunctionGemma SLM output card — displays live partial / final
// Whisper transcripts over the Island and renders the fine-tuned FunctionGemma
// tool calls (or direct assistant reply) right below the caption.

import { clear, h, svg, dot } from "./dom";
import { ICONS } from "./icons";
import { State } from "../core/state";
import { executeVoiceSlmCalls, formatSlmCallChip } from "../core/voice";
import type { ViewHost } from "./views";
import { t } from "../i18n/i18n";

function fmtSeconds(ms: number): string {
  return `${(ms / 1000).toFixed(1)} s`;
}

export function buildVoice(): ViewHost {
  const statusDot = dot("#22C55E", 7);
  const statusText = h("span", { class: "voice-status-text" });
  const modelBadge = h("span", { class: "voice-model-badge" });
  const header = h(
    "div",
    { class: "voice-head" },
    h("div", { class: "voice-status" }, statusDot, statusText),
    modelBadge,
  );

  const captionText = h("span", { class: "voice-caption-text" });
  const caret = h("span", { class: "voice-caret" });
  const checkIcon = svg(ICONS.check, 13, { stroke: 2.2 });
  checkIcon.classList.add("voice-check");
  const captionRow = h("div", { class: "voice-caption" }, captionText, caret, checkIcon);

  // SLM output container rendered directly below the transcribed caption.
  const slmLabel = h("span", { class: "voice-slm-label" });
  const slmCtx = h("span", { class: "voice-slm-ctx" });
  const slmRunBtn = h("button", {
    class: "voice-slm-run-btn",
    text: t("Run"),
    onclick: () => {
      const calls = State.voice.slm.toolCalls;
      if (calls.length > 0) void executeVoiceSlmCalls(calls);
    },
  }) as HTMLButtonElement;
  const slmHead = h(
    "div",
    { class: "voice-slm-head" },
    h("div", { class: "voice-slm-meta" }, slmLabel, slmCtx),
    slmRunBtn,
  );
  const slmContent = h("div", { class: "voice-slm-content" });
  const slmExecLine = h("div", { class: "voice-slm-exec" });
  const slmBox = h("div", { class: "voice-slm" }, slmHead, slmContent, slmExecLine);

  const stats = h("div", { class: "voice-stats" });

  const body = h("div", { class: "voice-body" }, header, captionRow, slmBox, stats);
  const card = h("div", { class: "card wash voice-card" }, body);
  card.style.setProperty("--wash", "rgba(34,197,94,0.32)");
  const el = h("div", { class: "view" }, card);

  let lastSlmKey = "";

  return {
    el,
    sync() {
      const v = State.voice;
      const slm = v.slm;
      modelBadge.textContent = slm.backend ? `${v.model} · SLM` : v.model;

      const isListening = v.phase === "listening";
      const isTranscribing = v.phase === "transcribing";
      const isSlmThinking = slm.phase === "thinking";
      const isError = v.phase === "error" || slm.phase === "error";
      const isFinal = v.final && v.caption.trim().length > 0;

      if (isError) {
        statusDot.style.background = "#F4505E";
        statusText.textContent = v.reason ?? slm.error ?? t("Error");
        card.style.setProperty("--wash", "rgba(244,80,94,0.42)");
      } else if (isSlmThinking) {
        statusDot.style.background = "#A78BFA";
        statusText.textContent = t("FunctionGemma thinking…");
        card.style.setProperty("--wash", "rgba(167,139,250,0.38)");
      } else if (isTranscribing) {
        statusDot.style.background = "#A78BFA";
        statusText.textContent = t("Processing…");
        card.style.setProperty("--wash", "rgba(167,139,250,0.34)");
      } else if (isListening) {
        statusDot.style.background = "#22D3EE";
        statusText.textContent = t("Listening…");
        card.style.setProperty("--wash", "rgba(59,158,255,0.34)");
      } else if (isFinal) {
        statusDot.style.background = "#34D399";
        statusText.textContent =
          slm.phase === "done"
            ? slm.toolCalls.length > 0
              ? slm.autoExecuted
                ? t("SLM tool call executed")
                : t("SLM tool call (dry-run)")
              : t("SLM direct reply")
            : t("Transcript");
        card.style.setProperty("--wash", "rgba(52,211,153,0.32)");
      } else {
        statusDot.style.background = "#8E939C";
        statusText.textContent = v.phase === "armed" ? t("Say “Pepper” or “Hey Pep”…") : t("Voice off");
        card.style.setProperty("--wash", "rgba(255,255,255,0.08)");
      }

      statusDot.classList.toggle("is-pulsing", isListening || isSlmThinking);
      card.classList.toggle("is-voice-listening", isListening);
      card.classList.toggle("is-voice-processing", isTranscribing || isSlmThinking);

      if (v.caption.trim()) {
        captionText.textContent = `“${v.caption}”`;
        captionRow.classList.toggle("is-partial", !v.final);
        captionRow.classList.toggle("is-final", v.final);
      } else if (isListening) {
        captionText.textContent = v.modelLoaded ? t("Speak now…") : t("Loading {model}…", { model: v.model });
        captionRow.classList.add("is-partial");
        captionRow.classList.remove("is-final");
      } else if (isTranscribing) {
        captionText.textContent = t("Finishing transcript…");
        captionRow.classList.add("is-partial");
        captionRow.classList.remove("is-final");
      } else if (v.final) {
        captionText.textContent = t("No speech detected");
        captionRow.classList.add("is-partial");
        captionRow.classList.remove("is-final");
      } else {
        captionText.textContent = t("Waiting for “Pepper” or “Hey Pep”…");
        captionRow.classList.add("is-partial");
        captionRow.classList.remove("is-final");
      }

      caret.style.display = isListening ? "inline-block" : "none";
      checkIcon.style.display = isFinal && !isListening && !isTranscribing && !isSlmThinking ? "inline-block" : "none";

      // Render SLM output block below the caption.
      const showSlm = slm.phase !== "idle" && !isListening;
      slmBox.style.display = showSlm ? "flex" : "none";
      if (showSlm) {
        slmBox.classList.toggle("is-thinking", isSlmThinking);
        slmBox.classList.toggle("is-error", slm.phase === "error");

        const key = JSON.stringify([
          slm.phase,
          slm.activeWindow,
          slm.backend,
          slm.toolCalls,
          slm.assistantReply,
          slm.autoExecuted,
          slm.execResults,
          slm.error,
        ]);
        if (key !== lastSlmKey) {
          lastSlmKey = key;
          slmLabel.textContent =
            slm.phase === "thinking"
              ? t("SLM · FunctionGemma")
              : slm.phase === "error"
                ? t("SLM error")
                : slm.toolCalls.length > 0
                  ? t("SLM · {n} tool call(s)", { n: String(slm.toolCalls.length) })
                  : t("SLM · Reply");
          slmCtx.textContent = slm.activeWindow ? `[${slm.activeWindow}]` : "";

          const canRun = slm.phase === "done" && slm.toolCalls.length > 0 && !slm.autoExecuted;
          slmRunBtn.style.display = canRun ? "inline-flex" : "none";

          clear(slmContent);
          if (slm.phase === "thinking") {
            slmContent.append(h("div", { class: "voice-slm-thinking", text: t("Generating tool call…") }));
          } else if (slm.phase === "error") {
            slmContent.append(h("div", { class: "voice-slm-err-text", text: slm.error ?? t("SLM request failed") }));
          } else if (slm.toolCalls.length > 0) {
            const chips = h("div", { class: "voice-slm-chips" });
            for (const call of slm.toolCalls) {
              const formatted = formatSlmCallChip(call);
              chips.append(
                h(
                  "span",
                  { class: "voice-slm-chip", title: formatted },
                  h("span", { class: "voice-slm-fn", text: call.name }),
                  h("span", { class: "voice-slm-args", text: formatted.slice(call.name.length) }),
                ),
              );
            }
            slmContent.append(chips);
          } else if (slm.assistantReply) {
            slmContent.append(
              h("div", {
                class: "voice-slm-reply",
                text: slm.assistantReply,
                title: slm.assistantReply,
              }),
            );
          } else {
            slmContent.append(h("div", { class: "voice-slm-thinking", text: t("No tool call or reply returned") }));
          }

          if (slm.execResults.length > 0) {
            const allOk = slm.execResults.every((r) => r.ok);
            slmExecLine.style.display = "block";
            slmExecLine.className = `voice-slm-exec ${allOk ? "is-ok" : "is-warn"}`;
            slmExecLine.textContent = slm.execResults.map((r) => `${r.ok ? "✓" : "⚠"} ${r.summary}`).join(" · ");
          } else {
            slmExecLine.style.display = "none";
            slmExecLine.textContent = "";
          }
        }
      }

      if (v.audioMs > 0 || v.decodeMs > 0) {
        const base = t("{audio} audio · Whisper {decode} ms", {
          audio: fmtSeconds(v.audioMs),
          decode: String(v.decodeMs),
        });
        stats.textContent = slm.latencyMs > 0 ? `${base} · SLM ${slm.latencyMs} ms` : base;
      } else if (!v.modelLoaded && v.phase !== "off") {
        stats.textContent = t("Whisper + FunctionGemma load lazily on wake");
      } else {
        stats.textContent = "";
      }
    },
  };
}
