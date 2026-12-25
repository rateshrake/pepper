// Settings sidebar search index — covers the 4 clean pages only.

import type { PageId } from "./shell";
import { N_, t } from "../i18n/i18n";

export interface SettingsSearchEntry {
  id: string;
  page: PageId;
  title: string;
  keywords: string[];
}

export interface SettingsSearchHit {
  entry: SettingsSearchEntry;
  label?: string;
}

const ENTRIES: SettingsSearchEntry[] = [
  { id: "claude-hooks", page: "agents", title: N_("Claude Code hooks"), keywords: ["claude", "hook", "settings.json", "relay"] },
  { id: "antigravity-hooks", page: "agents", title: N_("Antigravity hooks"), keywords: ["antigravity", "agy", "pretooluse", "approvals", "notch"] },
  { id: "codex-hooks", page: "agents", title: N_("Codex hooks"), keywords: ["codex", "openai", "hook"] },
  { id: "other-agents", page: "agents", title: N_("Gemini CLI, Cursor, Copilot CLI"), keywords: ["gemini", "cursor", "copilot", "agents", "hooks"] },
  { id: "active-pills", page: "pills", title: N_("Active pills"), keywords: ["pill", "color", "colour", "main", "agent"] },
  { id: "voice-wake", page: "voice", title: N_("Wake word & Whisper"), keywords: ["voice", "whisper", "mic", "microphone", "wake", "pepper", "pep", "hey pep", "caption", "transcript", "vad"] },
  { id: "voice-personalize", page: "voice", title: N_("Personalize wake word"), keywords: ["personalize", "train", "enroll", "accent", "pronunciation", "pepper", "pep", "hey pep", "voice profile"] },
  { id: "voice-log", page: "voice", title: N_("Transcript log"), keywords: ["transcript", "log", "accuracy", "captions"] },
  { id: "sound", page: "general", title: N_("Sound & volume"), keywords: ["sound", "audio", "mute", "volume", "wav"] },
  { id: "behavior", page: "general", title: N_("Hover, clock & auto-close"), keywords: ["hover", "clock", "auto-close", "closed", "island", "monitor", "screen", "autostart", "language"] },
  { id: "shortcuts", page: "shortcuts", title: N_("Keyboard shortcuts"), keywords: ["hotkey", "shortcut", "key", "bind", "ctrl", "alt"] },
];

export function searchSettings(query: string, pageTitle: (id: PageId) => string): SettingsSearchHit[] {
  const q = query.trim().toLowerCase();
  if (!q) return [];
  const hits: SettingsSearchHit[] = [];
  for (const entry of ENTRIES) {
    const title = t(entry.title).toLowerCase();
    const pTitle = pageTitle(entry.page).toLowerCase();
    if (title.includes(q) || pTitle.includes(q) || entry.keywords.some((k) => k.includes(q))) {
      hits.push({ entry });
    }
  }
  return hits;
}
