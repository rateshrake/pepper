import test from "node:test";
import assert from "node:assert/strict";
import {
  MAX_VOICE_LOG,
  flowForPhase,
  formatSlmCallChip,
  reduceVoiceCaption,
  reduceVoiceSlm,
  reduceVoiceState,
  shouldExpandForVoice,
  smoothVoiceEnergy,
  summarizeSlmEvent,
} from "../src/core/voice.ts";

const initialSlm = () => ({
  captionId: 0,
  phase: "idle",
  activeWindow: "Desktop",
  backend: "",
  rawOutput: "",
  toolCalls: [],
  assistantReply: null,
  latencyMs: 0,
  autoExecuted: false,
  execResults: [],
  error: null,
});

const initial = () => ({
  phase: "off",
  flow: "off",
  energy: 0,
  personalized: false,
  captionId: 0,
  caption: "",
  final: false,
  audioMs: 0,
  decodeMs: 0,
  model: "base.en",
  modelLoaded: false,
  reason: null,
  slm: initialSlm(),
});

test("reduceVoiceState drives expanding -> listening -> transcribing (stopped) -> off", () => {
  const prev = {
    ...initial(),
    phase: "armed",
    caption: "old sentence",
    final: true,
    audioMs: 2400,
    decodeMs: 380,
  };
  const woke = reduceVoiceState(prev, {
    state: "listening",
    model: "base.en",
    reason: null,
    loaded: true,
  });
  assert.equal(woke.phase, "listening");
  assert.equal(woke.flow, "expanding");
  assert.equal(woke.caption, "");
  assert.equal(woke.final, false);
  assert.equal(woke.audioMs, 0);
  assert.equal(woke.decodeMs, 0);
  assert.equal(woke.modelLoaded, true);

  // Subsequent state event while listening keeps settled listening flow once bloom ended.
  const settled = reduceVoiceState({ ...woke, flow: "listening", energy: 0.7 }, {
    state: "listening",
    model: "base.en",
    reason: null,
    loaded: true,
  });
  assert.equal(settled.flow, "listening");
  assert.equal(settled.energy, 0.7);

  // Entering transcribing stops fluid flow and zeroes live voice energy.
  const processing = reduceVoiceState(settled, {
    state: "transcribing",
    model: "base.en",
    reason: null,
    loaded: true,
  });
  assert.equal(processing.phase, "transcribing");
  assert.equal(processing.flow, "transcribing");
  assert.equal(processing.energy, 0);

  // Returning to armed detaches flow completely for 0% idle GPU/CPU.
  const armed = reduceVoiceState(processing, {
    state: "armed",
    model: "base.en",
    reason: null,
    loaded: true,
  });
  assert.equal(armed.flow, "off");
  assert.equal(armed.energy, 0);

  // Re-waking immediately enters expanding again.
  const rewoke = reduceVoiceState(armed, {
    state: "listening",
    model: "base.en",
    reason: null,
    loaded: true,
  });
  assert.equal(rewoke.flow, "expanding");
  assert.equal(flowForPhase("error", false), "off");
});

test("smoothVoiceEnergy maps speech RMS smoothly into [0, 1] and decays noise floor to 0", () => {
  assert.equal(smoothVoiceEnergy(0, 0.002), 0);
  const rising = smoothVoiceEnergy(0, 0.12);
  assert.ok(rising > 0.2 && rising < 0.8, `expected smooth rise, got ${rising}`);
  const peaked = smoothVoiceEnergy(0.9, 0.5);
  assert.ok(peaked <= 1.0 && peaked > 0.9);
  const decayed = smoothVoiceEnergy(0.004, 0.0);
  assert.equal(decayed, 0);
});

test("reduceVoiceCaption handles partial -> final and caps log at MAX_VOICE_LOG", () => {
  const state0 = { ...initial(), phase: "listening", flow: "listening" };

  const partial = reduceVoiceCaption(state0, [], {
    id: 1,
    text: "open the music",
    final: false,
    audioMs: 1200,
    decodeMs: 210,
    model: "base.en",
  }, 1000);
  assert.equal(partial.voice.caption, "open the music");
  assert.equal(partial.voice.final, false);
  assert.equal(partial.log.length, 0);

  const fin = reduceVoiceCaption(partial.voice, partial.log, {
    id: 1,
    text: "open the music player",
    final: true,
    audioMs: 2500,
    decodeMs: 410,
    model: "base.en",
  }, 2000);
  assert.equal(fin.voice.caption, "open the music player");
  assert.equal(fin.voice.final, true);
  assert.equal(fin.log.length, 1);
  assert.equal(fin.log[0].text, "open the music player");
  assert.equal(fin.log[0].timestamp, 2000);

  let log = fin.log;
  for (let i = 2; i <= MAX_VOICE_LOG + 10; i++) {
    log = reduceVoiceCaption(fin.voice, log, {
      id: i,
      text: `line ${i}`,
      final: true,
      audioMs: 1000,
      decodeMs: 150,
      model: "tiny.en",
    }, i).log;
  }
  assert.equal(log.length, MAX_VOICE_LOG);
  assert.equal(log[0].text, `line ${MAX_VOICE_LOG + 10}`);
});

test("shouldExpandForVoice yields to pending approvals and questions", () => {
  assert.equal(shouldExpandForVoice(null, "overview"), true);
  assert.equal(shouldExpandForVoice({ requestId: "1" }, "overview"), false);
  assert.equal(shouldExpandForVoice(null, "approval"), false);
  assert.equal(shouldExpandForVoice(null, "question"), false);
});

test("reduceVoiceSlm attaches FunctionGemma tool calls and updates matching transcript log entry", () => {
  const start = reduceVoiceCaption(
    { ...initial(), phase: "listening", flow: "listening" },
    [],
    {
      id: 7,
      text: "Open VLC and mute volume",
      final: true,
      audioMs: 2000,
      decodeMs: 220,
      model: "base.en",
    },
    10_000,
  );
  const slmEvent = {
    captionId: 7,
    phase: "done",
    activeWindow: "Desktop",
    backend: "llama-cpp-q8_0",
    rawOutput: "<start_function_call>call:os_launcher{action:<escape>launch_app<escape>,target:<escape>vlc<escape>}<end_function_call>",
    toolCalls: [{ name: "os_launcher", arguments: { action: "launch_app", target: "vlc" } }],
    assistantReply: null,
    latencyMs: 380,
    autoExecuted: false,
    execResults: [],
    pendingApprovals: [],
    error: null,
  };
  const next = reduceVoiceSlm(start.voice, start.log, slmEvent);
  assert.equal(next.voice.slm.phase, "done");
  assert.equal(next.voice.slm.toolCalls.length, 1);
  assert.equal(formatSlmCallChip(next.voice.slm.toolCalls[0]), 'os_launcher(action="launch_app", target="vlc")');
  assert.equal(summarizeSlmEvent(slmEvent), 'os_launcher(action="launch_app", target="vlc")');
  assert.equal(next.log[0].slmSummary, 'os_launcher(action="launch_app", target="vlc")');
  assert.equal(next.log[0].slmLatencyMs, 380);
});
