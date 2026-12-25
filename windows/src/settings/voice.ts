// Settings -> Voice page:
// - Enable "Pepper" / "Hey Pep" / "Pep" wake word listening (off by default)
// - Personalize wake word (guided 3–5 sample voice training with animated fluid orb)
// - Live captions toggle
// - Model picker (bundled tiny.en / base.en / small.en + user-dropped models)
// - Wake sensitivity slider & idle unload minutes
// - Live mic level meter (only active while this page is mounted)
// - Transcript log table for accuracy testing (with Copy-all & Clear)

import {
  Bridge,
  onEvent,
  type SlmStatus,
  type UniversalMcpStatus,
  type VoiceCaptionEvent,
  type VoiceEnrollEvent,
  type VoiceLevelEvent,
  type VoiceModelInfo,
  type VoiceProfileStatus,
  type VoiceSlmEvent,
  type VoiceStateEvent,
  type VoiceStatus,
} from "../core/bridge";
import { summarizeSlmEvent } from "../core/voice";
import { DEFAULT_VOICE_PREF, type Settings, type VoiceLogEntry, type VoicePref } from "../core/state";
import { clear, h } from "../views/dom";
import { t } from "../i18n/i18n";

export interface VoiceSettingsDeps {
  getSettings: () => Settings;
  save: () => Promise<void>;
  getLog: () => VoiceLogEntry[];
  onLogChange: (entries: VoiceLogEntry[]) => void;
}

export interface VoiceSettingsHandle {
  el: HTMLElement;
  syncFromSettings: () => void;
  dispose: () => void;
}

const ENROLL_STEPS = [
  { call: "Pepper", hint: "Say “Pepper” naturally" },
  { call: "Hey Pep", hint: "Say “Hey Pep” naturally" },
  { call: "Pep", hint: "Say “Pep” clearly (short alias)" },
  { call: "Pepper", hint: "Say “Pepper” as if starting a command" },
  { call: "Hey Pep", hint: "One last time — say “Hey Pep” naturally" },
] as const;

function makeSwitch(on: boolean, onChange: (v: boolean) => void): HTMLButtonElement {
  const el = h("button", { class: on ? "switch on" : "switch", "aria-pressed": on }) as HTMLButtonElement;
  el.addEventListener("click", () => {
    const next = !el.classList.contains("on");
    el.classList.toggle("on", next);
    el.setAttribute("aria-pressed", String(next));
    onChange(next);
  });
  return el;
}

function setSwitch(el: HTMLElement, on: boolean) {
  el.classList.toggle("on", on);
  el.setAttribute("aria-pressed", String(on));
}

function fmtTime(ts: number): string {
  const d = new Date(ts);
  return d.toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" });
}

function phaseLabel(state: string, reason: string | null, loaded: boolean): string {
  switch (state) {
    case "armed":
      return loaded ? t("Armed · Whisper loaded") : t("Armed · Whisper idle (unloaded)");
    case "listening":
      return t("Listening…");
    case "transcribing":
      return t("Processing…");
    case "error":
      return reason ? t("Error: {reason}", { reason }) : t("Error");
    default:
      return t("Off");
  }
}

export function voiceSection(deps: VoiceSettingsDeps): VoiceSettingsHandle {
  const ensurePref = (): VoicePref => {
    const s = deps.getSettings();
    if (!s.voice) s.voice = { ...DEFAULT_VOICE_PREF };
    return s.voice;
  };

  let status: VoiceStatus = {
    enabled: ensurePref().enabled,
    state: "off",
    model: ensurePref().model,
    modelLoaded: false,
    reason: null,
    modelsReady: false,
    personalized: false,
  };
  let profile: VoiceProfileStatus = {
    personalized: false,
    wakeCalls: ["Pepper", "Hey Pep", "Pep"],
    sampleCount: 0,
    consistency: 0,
    updatedAtMs: 0,
    learnedBpeCount: 0,
  };
  let models: VoiceModelInfo[] = [];
  let enrolling = false;
  let enrollState: VoiceEnrollEvent | null = null;
  let enrollCloseTimer: number | null = null;

  const statusLine = h("div", { class: "voice-settings-status" });
  const statusDot = h("span", { class: "voice-settings-dot" });
  const statusText = h("span", { text: phaseLabel(status.state, status.reason, status.modelLoaded) });
  statusLine.append(statusDot, statusText);

  const enableSwitch = makeSwitch(ensurePref().enabled, (on) => {
    ensurePref().enabled = on;
    void Bridge.voiceSetEnabled(on);
  });

  const partialsSwitch = makeSwitch(ensurePref().livePartials, (on) => {
    ensurePref().livePartials = on;
    void deps.save();
  });

  const modelSelect = h("select", { class: "hub-select" }) as HTMLSelectElement;
  modelSelect.addEventListener("change", () => {
    const next = modelSelect.value;
    ensurePref().model = next;
    void Bridge.voiceSetModel(next);
  });

  const sensValue = h("span", {
    class: "voice-slider-val",
    text: `${Math.round(ensurePref().wakeSensitivity * 100)}%`,
  });
  const sensSlider = h("input", {
    type: "range",
    min: "0",
    max: "100",
    step: "5",
    value: String(Math.round(ensurePref().wakeSensitivity * 100)),
  }) as HTMLInputElement;
  sensSlider.addEventListener("input", () => {
    sensValue.textContent = `${sensSlider.value}%`;
  });
  sensSlider.addEventListener("change", () => {
    ensurePref().wakeSensitivity = Number(sensSlider.value) / 100;
    void deps.save();
  });

  const unloadSelect = h("select", { class: "hub-select" }) as HTMLSelectElement;
  for (const [val, label] of [
    ["1", t("1 min")],
    ["2", t("2 min")],
    ["5", t("5 min")],
    ["10", t("10 min")],
    ["0", t("Never")],
  ]) {
    unloadSelect.append(h("option", { value: val, text: label }));
  }
  unloadSelect.value = String(ensurePref().idleUnloadMins);
  unloadSelect.addEventListener("change", () => {
    ensurePref().idleUnloadMins = Number(unloadSelect.value);
    void deps.save();
  });

  // ── Personalization summary row & inline 3–5 sample training panel ──────────
  const profileBadge = h("span", { class: "voice-profile-badge" });
  const profileSub = h("div", { class: "voice-row-sub" });
  const personalizeBtn = h("button", {
    class: "hub-btn primary small",
    text: t("Personalize"),
  }) as HTMLButtonElement;
  const resetProfileBtn = h("button", {
    class: "hub-btn small",
    text: t("Reset"),
  }) as HTMLButtonElement;
  const profileActions = h("div", { class: "voice-profile-actions" }, personalizeBtn, resetProfileBtn);

  // Training card elements
  const enrollOrbWrap = h("div", { class: "voice-enroll-orb-wrap", "data-state": "waiting" });
  const enrollOrbRipple = h("div", { class: "voice-enroll-ripple" });
  const enrollOrb = h("div", { class: "voice-enroll-orb" });
  const enrollOrbCore = h("div", { class: "voice-enroll-core" });
  const enrollOrbCount = h("span", { class: "voice-enroll-count", text: "0 / 5" });
  enrollOrbCore.append(enrollOrbCount);
  enrollOrbWrap.append(enrollOrbRipple, enrollOrb, enrollOrbCore);

  const enrollStepTag = h("div", { class: "voice-enroll-step-tag" });
  const enrollPrompt = h("div", { class: "voice-enroll-prompt" });
  const enrollFeedback = h("div", { class: "voice-enroll-feedback" });
  const enrollStepsRow = h("div", { class: "voice-enroll-steps" });

  const enrollSaveBtn = h("button", {
    class: "hub-btn primary small",
    text: t("Save profile"),
  }) as HTMLButtonElement;
  const enrollCancelBtn = h("button", {
    class: "hub-btn small",
    text: t("Cancel"),
  }) as HTMLButtonElement;

  const enrollCard = h(
    "div",
    { class: "voice-enroll-card", style: "display:none" },
    h(
      "div",
      { class: "voice-enroll-top" },
      h("div", { class: "voice-enroll-title" },
        h("strong", { text: t("Train Pepper on your voice") }),
        h("span", { class: "voice-enroll-aliases", text: t("Pepper · Hey Pep · Pep") }),
      ),
      h("div", { class: "voice-enroll-hint", text: t("Speak 3 to 5 times naturally. Save unlocks after 3 samples and auto-completes at 5.") }),
    ),
    h(
      "div",
      { class: "voice-enroll-stage" },
      enrollOrbWrap,
      h("div", { class: "voice-enroll-copy" }, enrollStepTag, enrollPrompt, enrollFeedback),
    ),
    enrollStepsRow,
    h("div", { class: "voice-enroll-foot" }, enrollSaveBtn, enrollCancelBtn),
  );

  function clearEnrollCloseTimer() {
    if (enrollCloseTimer !== null) {
      window.clearTimeout(enrollCloseTimer);
      enrollCloseTimer = null;
    }
  }

  function drawProfileSummary() {
    if (profile.personalized) {
      const pct = Math.round(profile.consistency * 100);
      profileBadge.textContent = t("Personalized · {n} samples", { n: String(profile.sampleCount) });
      profileBadge.className = "voice-profile-badge is-active";
      profileSub.textContent = pct > 0
        ? t("Trained for “Pepper”, “Hey Pep”, and “Pep” ({pct}% consistency).", { pct: String(pct) })
        : t("Trained for “Pepper”, “Hey Pep”, and “Pep”.");
      personalizeBtn.textContent = t("Re-train");
      personalizeBtn.className = "hub-btn small";
      resetProfileBtn.style.display = "";
    } else {
      profileBadge.textContent = t("Default");
      profileBadge.className = "voice-profile-badge";
      profileSub.textContent = t("Record 3–5 calls of “Pepper”, “Hey Pep”, and “Pep” so Pepper learns your voice & pronunciation.");
      personalizeBtn.textContent = t("Personalize");
      personalizeBtn.className = "hub-btn primary small";
      resetProfileBtn.style.display = "none";
    }
    personalizeBtn.disabled = enrolling;
    resetProfileBtn.disabled = enrolling;
  }

  function drawEnrollment() {
    enrollCard.style.display = enrolling ? "flex" : "none";
    if (!enrolling || !enrollState) return;

    const ev = enrollState;
    const visualState =
      ev.status === "capturing"
        ? "capturing"
        : ev.status === "analyzing"
          ? "analyzing"
          : ev.status === "accepted" || ev.status === "saved"
            ? "accepted"
            : ev.status === "rejected" || ev.status === "error"
              ? "rejected"
              : "waiting";
    enrollOrbWrap.dataset.state = visualState;
    enrollOrbCount.textContent = `${ev.accepted} / ${ev.targetSamples}`;

    if (ev.status === "saved") {
      enrollStepTag.textContent = t("Profile ready");
      enrollPrompt.textContent = t("Pepper is now personalized to your voice");
    } else {
      enrollStepTag.textContent = t("Step {step} of {total} · Call “{call}”", {
        step: String(ev.step),
        total: String(ev.targetSamples),
        call: ev.callLabel,
      });
      enrollPrompt.textContent = ev.prompt;
    }

    const heardPart = ev.detectedText ? ` · ${t("Heard")}: “${ev.detectedText}”` : "";
    enrollFeedback.textContent = (ev.message ?? "") + heardPart;
    enrollFeedback.className = `voice-enroll-feedback is-${visualState}`;

    clear(enrollStepsRow);
    ENROLL_STEPS.forEach((item, idx) => {
      const done = idx < ev.accepted;
      const active = idx === ev.accepted && ev.status !== "saved";
      const chip = h(
        "div",
        { class: `voice-step-chip${done ? " is-done" : ""}${active ? " is-active" : ""}` },
        h("span", { class: "voice-step-num", text: done ? "✓" : String(idx + 1) }),
        h("span", { class: "voice-step-call", text: item.call }),
      );
      enrollStepsRow.append(chip);
    });

    enrollSaveBtn.disabled = !ev.canFinish || ev.status === "saved";
    enrollSaveBtn.textContent = ev.canFinish
      ? t("Save profile ({n}/{total})", { n: String(ev.accepted), total: String(ev.targetSamples) })
      : t("Need {min} samples to save", { min: String(ev.minSamples) });
    enrollCancelBtn.disabled = ev.status === "saved";
  }

  personalizeBtn.addEventListener("click", () => {
    if (enrolling) return;
    clearEnrollCloseTimer();
    enrolling = true;
    enrollState = {
      status: "waiting",
      step: 1,
      accepted: 0,
      minSamples: 3,
      targetSamples: 5,
      callLabel: "Pepper",
      prompt: ENROLL_STEPS[0].hint,
      message: t("Opening microphone…"),
      detectedText: null,
      canFinish: false,
      consistency: 0,
    };
    drawProfileSummary();
    drawEnrollment();
    void Bridge.voiceEnrollStart()
      .then((initial) => {
        if (disposed || !enrolling) return;
        enrollState = initial;
        drawEnrollment();
      })
      .catch((err) => {
        if (disposed) return;
        enrollState = {
          ...(enrollState!),
          status: "error",
          message: String(err).replace(/^Error:\s*/, ""),
        };
        drawEnrollment();
      });
  });

  enrollSaveBtn.addEventListener("click", () => {
    if (!enrolling || !enrollState?.canFinish) return;
    enrollSaveBtn.disabled = true;
    void Bridge.voiceEnrollFinish();
  });

  enrollCancelBtn.addEventListener("click", () => {
    if (!enrolling) return;
    clearEnrollCloseTimer();
    enrolling = false;
    enrollState = null;
    enrollOrbWrap.style.setProperty("--enroll-energy", "0");
    void Bridge.voiceEnrollCancel();
    drawProfileSummary();
    drawEnrollment();
  });

  resetProfileBtn.addEventListener("click", () => {
    void Bridge.voiceProfileReset().then((res) => {
      if (disposed || !res) return;
      profile = res;
      drawProfileSummary();
    });
  });

  // Mic meter bar (only runs while this page is mounted).
  const meterFill = h("div", { class: "voice-meter-fill" });
  const meterHint = h("span", { class: "voice-meter-hint", text: t("Turn on listening to see mic input") });
  const meterBar = h("div", { class: "voice-meter" }, meterFill);

  // Transcript log table.
  const logBody = h("tbody", {});
  const copyFeedback = h("span", { class: "voice-copy-feedback" });
  const copyBtn = h("button", {
    class: "hub-btn small",
    text: t("Copy all"),
    onclick: () => {
      const entries = deps.getLog();
      if (entries.length === 0) return;
      const lines = entries.map(
        (e) => `[${fmtTime(e.timestamp)}] (${e.model}, ${(e.audioMs / 1000).toFixed(1)}s/${e.decodeMs}ms) ${e.text}`,
      );
      void navigator.clipboard?.writeText(lines.join("\n"));
      copyFeedback.textContent = t("Copied");
      window.setTimeout(() => { copyFeedback.textContent = ""; }, 1800);
    },
  });
  const clearBtn = h("button", {
    class: "hub-btn small",
    text: t("Clear"),
    onclick: () => {
      deps.onLogChange([]);
      drawLog();
    },
  });

  const table = h(
    "table",
    { class: "voice-log-table" },
    h(
      "thead",
      {},
      h(
        "tr",
        {},
        h("th", { text: t("Time") }),
        h("th", { text: t("Model") }),
        h("th", { text: t("Audio") }),
        h("th", { text: t("Decode") }),
        h("th", { text: t("Transcript") }),
        h("th", { text: t("SLM Output") }),
      ),
    ),
    logBody,
  );

  // ── FunctionGemma SLM & Universal Tools / MCPs section ──────────────────────
  let slmStatus: SlmStatus = {
    running: false,
    backend: "stopped",
    ggufReady: false,
    safetensorsReady: false,
    llamaServerReady: false,
    endpoint: "http://127.0.0.1:8788",
    detail: t("Checking SLM status…"),
  };
  let mcpStatus: UniversalMcpStatus = {
    browserCdpOpen: false,
    browserMcpReachable: false,
    browserMcpUrl: "http://127.0.0.1:8789/mcp",
    desktopGuiMcpReachable: false,
    desktopGuiMcpUrl: "http://127.0.0.1:8790/mcp",
    workspaceRoot: null,
  };

  const slmStatusDot = h("span", { class: "voice-settings-dot state-off" });
  const slmStatusText = h("span", { text: slmStatus.detail });
  const slmStatusLine = h("div", { class: "voice-settings-status" }, slmStatusDot, slmStatusText);

  const slmEnabledSwitch = makeSwitch(ensurePref().slmEnabled !== false, (on) => {
    ensurePref().slmEnabled = on;
    void deps.save();
  });

  const slmAutoExecSwitch = makeSwitch(Boolean(ensurePref().slmAutoExecute), (on) => {
    ensurePref().slmAutoExecute = on;
    void deps.save();
  });

  const browserSelect = h("select", { class: "hub-select" }) as HTMLSelectElement;
  for (const [val, label] of [
    ["auto", t("Auto (Chrome / Edge / Brave)")],
    ["chrome", "Google Chrome"],
    ["edge", "Microsoft Edge"],
    ["brave", "Brave"],
  ]) {
    browserSelect.append(h("option", { value: val, text: label }));
  }
  browserSelect.value = ensurePref().slmBrowser ?? "auto";
  browserSelect.addEventListener("change", () => {
    ensurePref().slmBrowser = browserSelect.value;
    void deps.save();
  });

  const slmStartBtn = h("button", { class: "hub-btn small", text: t("Start SLM") }) as HTMLButtonElement;
  const slmStopBtn = h("button", { class: "hub-btn small", text: t("Stop SLM") }) as HTMLButtonElement;
  const mcpStartBtn = h("button", { class: "hub-btn small", text: t("Start Browser & GUI MCPs") }) as HTMLButtonElement;
  const mcpStopBtn = h("button", { class: "hub-btn small", text: t("Stop MCPs") }) as HTMLButtonElement;
  const mcpBadgeLine = h("div", { class: "voice-slm-mcp-badges" });
  const slmActionMsg = h("div", { class: "voice-slm-test-out" });

  function drawSlmAndMcps() {
    slmStatusDot.className = `voice-settings-dot ${slmStatus.running ? "state-armed" : "state-off"}`;
    slmStatusText.textContent = slmStatus.detail;
    slmStartBtn.disabled = slmStatus.running;
    slmStopBtn.disabled = !slmStatus.running;

    clear(mcpBadgeLine);
    const pill = (label: string, on: boolean) =>
      h("span", { class: `slm-mcp-pill ${on ? "is-on" : "is-off"}`, text: `${on ? "●" : "○"} ${label}` });
    mcpBadgeLine.append(
      pill("os_launcher (native)", true),
      pill("script_runner (sandboxed)", true),
      pill(`Browser CDP :9222`, mcpStatus.browserCdpOpen),
      pill(`browser_mcp :8789`, mcpStatus.browserMcpReachable),
      pill(`desktop_gui_mcp :8790`, mcpStatus.desktopGuiMcpReachable),
    );
  }

  slmStartBtn.addEventListener("click", async () => {
    slmStartBtn.disabled = true;
    slmActionMsg.textContent = t("Starting FunctionGemma SLM…");
    try {
      slmStatus = await Bridge.slmStart();
      slmActionMsg.textContent = slmStatus.detail;
    } catch (err) {
      slmActionMsg.textContent = String(err).replace(/^Error:\s*/, "");
    }
    drawSlmAndMcps();
  });

  slmStopBtn.addEventListener("click", async () => {
    try {
      slmStatus = await Bridge.slmStop();
      slmActionMsg.textContent = slmStatus.detail;
    } catch (err) {
      slmActionMsg.textContent = String(err).replace(/^Error:\s*/, "");
    }
    drawSlmAndMcps();
  });

  mcpStartBtn.addEventListener("click", async () => {
    mcpStartBtn.disabled = true;
    slmActionMsg.textContent = t("Starting Playwright Browser MCP (:8789) and Desktop GUI MCP (:8790)…");
    try {
      mcpStatus = await Bridge.slmStartMcps(browserSelect.value);
      slmActionMsg.textContent = t("MCP status refreshed.");
    } catch (err) {
      slmActionMsg.textContent = String(err).replace(/^Error:\s*/, "");
    } finally {
      mcpStartBtn.disabled = false;
      drawSlmAndMcps();
    }
  });

  mcpStopBtn.addEventListener("click", async () => {
    const res = await Bridge.slmStopMcps();
    if (res) mcpStatus = res;
    drawSlmAndMcps();
  });

  // Interactive prompt tester so the user can inspect FunctionGemma tool calls without speaking.
  const testInput = h("input", {
    class: "voice-slm-test-input",
    type: "text",
    placeholder: t("Test prompt, e.g. Open VLC and mute the volume"),
  }) as HTMLInputElement;
  const testDryBtn = h("button", { class: "hub-btn small", text: t("Test (Dry-Run)") }) as HTMLButtonElement;
  const testExecBtn = h("button", { class: "hub-btn small", text: t("Test & Execute") }) as HTMLButtonElement;

  async function runTestPrompt(exec: boolean) {
    const q = testInput.value.trim();
    if (!q) return;
    testDryBtn.disabled = true;
    testExecBtn.disabled = true;
    slmActionMsg.textContent = t("Running FunctionGemma…");
    try {
      const ev = await Bridge.slmRunPrompt(q, "Desktop", exec);
      const summary = summarizeSlmEvent(ev);
      const execTxt =
        ev.execResults.length > 0
          ? " | " + ev.execResults.map((r) => `${r.ok ? "✓" : "⚠"} ${r.summary}`).join("; ")
          : "";
      slmActionMsg.textContent = `[${ev.backend} · ${ev.latencyMs} ms] ${summary}${execTxt}`;
      const st = await Bridge.slmStatus();
      if (st) {
        slmStatus = st;
        drawSlmAndMcps();
      }
    } catch (err) {
      slmActionMsg.textContent = String(err).replace(/^Error:\s*/, "");
    } finally {
      testDryBtn.disabled = false;
      testExecBtn.disabled = false;
    }
  }
  testDryBtn.addEventListener("click", () => void runTestPrompt(false));
  testExecBtn.addEventListener("click", () => void runTestPrompt(true));
  testInput.addEventListener("keydown", (e) => {
    if (e.key === "Enter") void runTestPrompt(false);
  });

  function drawStatus() {
    statusDot.className = `voice-settings-dot state-${status.state}`;
    statusText.textContent = phaseLabel(status.state, status.reason, status.modelLoaded);
    meterHint.textContent = status.enabled || enrolling
      ? t("Live input level")
      : t("Turn on listening to see mic input");
    if (!status.enabled && !enrolling) meterFill.style.width = "0%";
  }

  function drawModels() {
    clear(modelSelect);
    const current = ensurePref().model;
    if (models.length === 0) {
      modelSelect.append(h("option", { value: current, text: t("{id} (models not fetched yet)", { id: current }) }));
      return;
    }
    for (const m of models) {
      const tag = m.bundled ? t("bundled") : t("custom");
      modelSelect.append(h("option", { value: m.id, text: `${m.label} · ${m.sizeMb} MB (${tag})` }));
    }
    modelSelect.value = models.some((m) => m.id === current) ? current : models[0].id;
  }

  function drawLog() {
    clear(logBody);
    const entries = deps.getLog();
    if (entries.length === 0) {
      logBody.append(
        h(
          "tr",
          {},
          h("td", {
            colspan: "6",
            class: "voice-log-empty",
            text: t("Say “Pepper”, “Hey Pep”, or “Pep” followed by a sentence to test accuracy."),
          }),
        ),
      );
      return;
    }
    for (const e of entries) {
      logBody.append(
        h(
          "tr",
          {},
          h("td", { class: "mono", text: fmtTime(e.timestamp) }),
          h("td", { class: "mono", text: e.model }),
          h("td", { class: "mono", text: `${(e.audioMs / 1000).toFixed(1)} s` }),
          h("td", { class: "mono", text: `${e.decodeMs} ms` }),
          h("td", { class: "voice-log-text", text: e.text }),
          h("td", {
            class: "mono voice-log-slm",
            text: e.slmSummary ? `${e.slmSummary}${e.slmLatencyMs ? ` (${e.slmLatencyMs}ms)` : ""}` : "—",
          }),
        ),
      );
    }
  }

  function syncFromSettings() {
    const p = ensurePref();
    setSwitch(enableSwitch, p.enabled);
    setSwitch(partialsSwitch, p.livePartials);
    setSwitch(slmEnabledSwitch, p.slmEnabled !== false);
    setSwitch(slmAutoExecSwitch, Boolean(p.slmAutoExecute));
    browserSelect.value = p.slmBrowser ?? "auto";
    if (models.some((m) => m.id === p.model)) modelSelect.value = p.model;
    sensSlider.value = String(Math.round(p.wakeSensitivity * 100));
    sensValue.textContent = `${sensSlider.value}%`;
    unloadSelect.value = String(p.idleUnloadMins);
  }

  // Subscribe to live events only while mounted.
  const unlisteners: (() => void)[] = [];
  let disposed = false;

  void Bridge.voiceSetLevelMeter(true);
  void Promise.all([
    Bridge.voiceStatus(),
    Bridge.voiceListModels(),
    Bridge.voiceProfileStatus(),
    Bridge.slmStatus(),
    Bridge.slmMcpStatus(),
  ]).then(([st, list, prof, slmSt, mcpSt]) => {
    if (disposed) return;
    if (st) status = st;
    if (list) models = list;
    if (prof) profile = prof;
    if (slmSt) slmStatus = slmSt;
    if (mcpSt) mcpStatus = mcpSt;
    drawStatus();
    drawModels();
    drawProfileSummary();
    drawSlmAndMcps();
  });

  void onEvent<VoiceStateEvent>("voice-state", (ev) => {
    if (disposed) return;
    status = {
      ...status,
      enabled: ev.state !== "off",
      state: ev.state,
      model: ev.model,
      modelLoaded: ev.loaded,
      reason: ev.reason,
    };
    drawStatus();
  }).then((fn) => { if (disposed) fn(); else unlisteners.push(fn); });

  void onEvent<VoiceProfileStatus>("voice-profile-changed", (prof) => {
    if (disposed) return;
    profile = prof;
    drawProfileSummary();
  }).then((fn) => { if (disposed) fn(); else unlisteners.push(fn); });

  void onEvent<VoiceEnrollEvent>("voice-enroll", (ev) => {
    if (disposed) return;
    if (ev.status === "cancelled") {
      enrolling = false;
      enrollState = null;
      drawProfileSummary();
      drawEnrollment();
      drawStatus();
      return;
    }
    enrolling = true;
    enrollState = ev;
    drawEnrollment();
    drawStatus();
    if (ev.status === "saved") {
      clearEnrollCloseTimer();
      enrollCloseTimer = window.setTimeout(() => {
        enrollCloseTimer = null;
        if (disposed) return;
        enrolling = false;
        enrollState = null;
        drawProfileSummary();
        drawEnrollment();
        drawStatus();
      }, 1500);
    }
  }).then((fn) => { if (disposed) fn(); else unlisteners.push(fn); });

  void onEvent<VoiceLevelEvent>("voice-level", (ev) => {
    if (disposed) return;
    const pct = Math.min(100, Math.round(ev.rms * 350));
    meterFill.style.width = `${pct}%`;
    if (enrolling) {
      const energy = Math.max(0, Math.min(1, (ev.rms - 0.008) / 0.16));
      enrollOrbWrap.style.setProperty("--enroll-energy", energy.toFixed(3));
    }
  }).then((fn) => { if (disposed) fn(); else unlisteners.push(fn); });

  void onEvent<VoiceCaptionEvent>("voice-caption", (ev) => {
    if (disposed || !ev.final || !ev.text.trim()) return;
    const next: VoiceLogEntry[] = [
      {
        id: ev.id,
        timestamp: Date.now(),
        model: ev.model,
        audioMs: ev.audioMs,
        decodeMs: ev.decodeMs,
        text: ev.text.trim(),
      },
      ...deps.getLog(),
    ].slice(0, 50);
    deps.onLogChange(next);
    drawLog();
  }).then((fn) => { if (disposed) fn(); else unlisteners.push(fn); });

  void onEvent<VoiceSlmEvent>("voice-slm", (ev) => {
    if (disposed || ev.phase === "thinking" || ev.captionId <= 0) return;
    const summary = summarizeSlmEvent(ev);
    const updated = deps.getLog().map((e) =>
      e.id === ev.captionId ? { ...e, slmSummary: summary, slmLatencyMs: ev.latencyMs } : e,
    );
    deps.onLogChange(updated);
    drawLog();
  }).then((fn) => { if (disposed) fn(); else unlisteners.push(fn); });

  drawStatus();
  drawModels();
  drawProfileSummary();
  drawSlmAndMcps();
  drawLog();

  const el = h(
    "div",
    { class: "voice-settings-wrap" },
    h(
      "section",
      { "data-anchor": "voice-wake" },
      h("h2", {}, h("span", { text: t("Wake word & Whisper") }), statusLine),
      h(
        "div",
        { class: "hint" },
        textNode(
          t("Runs locally via sherpa-onnx in 3 stages: tiny Silero VAD listens quietly, a 3.3 MB wake-word model + your personalized voice profile checks for “Pepper”, “Hey Pep”, or “Pep” only on speech, and Whisper loads lazily on demand."),
        ),
      ),
      h(
        "div",
        { class: "row voice-row" },
        h("div", { class: "voice-row-label" },
          h("div", { text: t("Enable “Pepper” / “Pep” listening") }),
          h("div", { class: "voice-row-sub", text: t("Keeps the microphone open locally — nothing leaves your PC.") }),
        ),
        enableSwitch,
      ),
      h(
        "div",
        { class: "row voice-row", "data-anchor": "voice-personalize" },
        h("div", { class: "voice-row-label" },
          h("div", { class: "voice-profile-head" },
            h("span", { text: t("Personalize wake word") }),
            profileBadge,
          ),
          profileSub,
        ),
        profileActions,
      ),
      enrollCard,
      h(
        "div",
        { class: "row voice-row" },
        h("div", { class: "voice-row-label" },
          h("div", { text: t("Live captions while speaking") }),
          h("div", { class: "voice-row-sub", text: t("Shows partial text every ~0.8 s. Turn off to decode only once at the end.") }),
        ),
        partialsSwitch,
      ),
      h(
        "div",
        { class: "row voice-row" },
        h("div", { class: "voice-row-label" },
          h("div", { text: t("Whisper model") }),
          h("div", { class: "voice-row-sub", text: t("Compare tiny.en, base.en, and small.en. Extra folders in %APPDATA%\\Coucou\\models appear here too.") }),
        ),
        modelSelect,
      ),
      h(
        "div",
        { class: "row voice-row" },
        h("div", { class: "voice-row-label" },
          h("div", { text: t("Wake sensitivity") }),
          h("div", { class: "voice-row-sub", text: t("Higher catches quieter “Pepper” / “Pep” calls; lower reduces false wakes.") }),
        ),
        h("div", { class: "voice-slider-wrap" }, sensSlider, sensValue),
      ),
      h(
        "div",
        { class: "row voice-row" },
        h("div", { class: "voice-row-label" },
          h("div", { text: t("Unload Whisper after idle") }),
          h("div", { class: "voice-row-sub", text: t("Frees ~250–600 MB RAM between voice sessions.") }),
        ),
        unloadSelect,
      ),
      h(
        "div",
        { class: "row voice-row" },
        h("div", { class: "voice-row-label" },
          h("div", { text: t("Mic level") }),
          meterHint,
        ),
        meterBar,
      ),
    ),
    h(
      "section",
      { "data-anchor": "voice-slm" },
      h("h2", {}, h("span", { text: t("FunctionGemma SLM & Universal Tools") }), slmStatusLine),
      h(
        "div",
        { class: "hint" },
        textNode(
          t("Sends final Whisper transcripts + active window context to your fine-tuned local FunctionGemma-270M model and displays the generated tool calls right below the caption on the notch."),
        ),
      ),
      h(
        "div",
        { class: "row voice-row" },
        h("div", { class: "voice-row-label" },
          h("div", { text: t("Run FunctionGemma SLM on voice commands") }),
          h("div", { class: "voice-row-sub", text: t("Shows tool calls or replies below the caption in the Island.") }),
        ),
        slmEnabledSwitch,
      ),
      h(
        "div",
        { class: "row voice-row" },
        h("div", { class: "voice-row-label" },
          h("div", { text: t("Auto-execute tool calls") }),
          h("div", { class: "voice-row-sub", text: t("Off = dry-run display with 1-click Run on notch. script_runner & power actions always ask Allow/Deny.") }),
        ),
        slmAutoExecSwitch,
      ),
      h(
        "div",
        { class: "row voice-row" },
        h("div", { class: "voice-row-label" },
          h("div", { text: t("Browser for CDP (:9222)") }),
          h("div", { class: "voice-row-sub", text: t("Used when starting @playwright/mcp for browser_mcp actions.") }),
        ),
        browserSelect,
      ),
      mcpBadgeLine,
      h("div", { class: "row" }, slmStartBtn, slmStopBtn, mcpStartBtn, mcpStopBtn),
      h("div", { class: "row voice-slm-test-row" }, testInput, testDryBtn, testExecBtn),
      slmActionMsg,
    ),
    h(
      "section",
      { "data-anchor": "voice-log" },
      h(
        "h2",
        {},
        h("span", { text: t("Transcript log") }),
        h("div", { class: "voice-log-actions" }, copyFeedback, copyBtn, clearBtn),
      ),
      h("div", { class: "voice-log-wrap" }, table),
    ),
  );

  return {
    el,
    syncFromSettings,
    dispose() {
      if (disposed) return;
      disposed = true;
      clearEnrollCloseTimer();
      if (enrolling) {
        enrolling = false;
        void Bridge.voiceEnrollCancel();
      }
      void Bridge.voiceSetLevelMeter(false);
      for (const fn of unlisteners) fn();
      unlisteners.length = 0;
    },
  };
}

function textNode(s: string): Text {
  return document.createTextNode(s);
}
