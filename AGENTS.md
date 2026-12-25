# Pepper (`pepper/` — Clean UI + Live Hooks Shell)

This branch (`clean-ui-hooks`) strips Coucou down to **only the desktop UI shell and live coding-agent Hooks pipeline** so you can build your own Pepper features from the frontend without unrelated clutter.

> The previous WAHA/WhatsApp & custom 3-card prototype is archived on branch `archive/waha-prototype`.

## What's Inside (`windows/`)
- `windows/src/` — TypeScript frontend:
  - `island/` — Desktop island state machine, live hook handler (`hooks.ts`), agent registry (`agents.ts`), hook pill checker (`integrations.ts`), shortcuts.
  - `views/` — Live session `Ticker`, inline `FileDiff` viewer, Allow/Deny & Question cards, Chat UI shell (`chat.ts`), Wardrobe, quick Settings.
  - `core/` — `bridge.ts` (Tauri IPC), `assistant.ts` (**your custom assistant entry point**), `state.ts`, `pills.ts`, `diff.ts`, `layout.ts`, `sound.ts`, `closed.ts`.
  - `hub/` & `settings/` — Clean 4-tab Settings window (`Agents & Hooks`, `Active Pills`, `General`, `Shortcuts`).
  - `mochi/` — Mochi character renderer, outfits, minibots, desktop logic.
- `windows/src-tauri/` — Minimal Tauri v2 Rust shell (window/island/tray/settings/shortcuts/sounds/desktop-mochi + named-pipe server `pipe.rs` and hook installers `hooks.rs`, `agents.rs`, `agy_approvals.rs`).
- `windows/hook/` — `coucou-hook` relay binary (normalizes Claude Code, Antigravity, Codex, Gemini CLI, Cursor, and Copilot CLI hook events + Antigravity `edit_file`/`write_file` live diffs).
- `windows/public/sounds/` — Self-contained `.wav` UI sound effects.
- `windows/dev/` — Browser-only Live Hook Simulator (`island-preview.html`) and Settings preview (`hub-preview.html`).

## Common Commands (`windows/`)
```powershell
cd "e:\destop Assistant\pepper\windows"
npm run dev          # Fast Vite frontend preview with Live Hook Simulator
npm run build        # Type-check (tsc --noEmit) + Vite production build
npm test             # Run Node unit tests
cargo test --workspace
cargo build --release -p coucou-hook
npm run tauri dev    # Launch real desktop Island + live named-pipe hooks
```

## How to Build Your Own Features
1. **Wire your assistant backend:** Edit `windows/src/core/assistant.ts` (`sendAssistantPrompt()` for the Chat tab, `onHookObserved()` to react to live agent hooks).
2. **Add an Island view/card:** Add the layout entry in `src/core/layout.ts`, build the view in `src/views/`, and register it in `buildViews()` inside `src/views/views.ts`.
3. **Add a Settings tab:** Append a new entry to `PAGES` in `src/hub/shell.ts` and render its section in `src/settings/main.ts`.
4. **Add a Tauri command (when needed):** Add it to `src-tauri/src/lib.rs` and expose it in `src/core/bridge.ts`.

## On-Device Voice (`windows/src-tauri/src/voice/`)
- **Pipeline:** 3-stage `sherpa-onnx` 2.0 cascade on CPU (`cpal`/WASAPI → 16 kHz mono, 512-sample frames):
  1. Silero VAD (`vad/silero_vad.onnx`, 0.61 MB, always on while enabled, 1 thread)
  2. Zipformer KWS (`kws/`, 5.24 MB, voiced audio only, 1 thread, `modeling_unit = "bpe"`, wake word `"PEPPER"` from `models/kws/keywords.txt` — `▁P E P PER :1.5 #0.17 @PEPPER`)
  3. Whisper int8 (`whisper/{tiny.en,base.en,small.en}/` — 98.8 / 153.2 / 358.1 MB, default `base.en`, lazy-loaded on wake, unloaded after idle timeout, 4 threads, 0.5 s trailing silence padding on decode)
- **Measured CPU & Latency (i7-1260P, debug build):** VAD+KWS 1.70% of 1 core (continuous 10 s audio); `base.en` load 598 ms, decode 130 / 231 / 358 ms for 2 / 5 / 10 s clips (`tiny.en`: 90 / 140 / 254 ms; `small.en`: 661 / 490 / 674 ms).
- **Models & Packaging:** Bundled as Tauri resources (`src-tauri/models/` → `models/`) and copied alongside `windows/bin/coucou.exe` for `run_app.bat`. Run `node scripts/fetch-voice-models.mjs` once (also wired into `predev`/`prebuild`; set `PEPPER_SKIP_VOICE_MODELS=1` to bypass). Binary model files are gitignored; `src-tauri/models/kws/keywords.txt` is committed.
- **Commands:** `voice_status`, `voice_list_models`, `voice_set_enabled`, `voice_set_model`, `voice_set_level_meter`.
- **Events:** `voice-state`, `voice-caption`, `voice-level` (captions-only mode in `src/core/voice.ts` + `src/views/voice.ts` + Settings → Voice `src/settings/voice.ts`; off by default, yields to approval/question cards).
