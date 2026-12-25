import { test } from "node:test";
import assert from "node:assert/strict";
import { searchSettings } from "../src/hub/search.ts";

const pageTitle = (id) => ({ agents: "Agents & Hooks", pills: "Active pills", general: "General", shortcuts: "Shortcuts" }[id] ?? id);

test("searchSettings finds entries across the 4 clean tabs", () => {
  assert.ok(searchSettings("antigravity", pageTitle).some((h) => h.entry.page === "agents"));
  assert.ok(searchSettings("codex", pageTitle).some((h) => h.entry.page === "agents"));
  assert.ok(searchSettings("sound", pageTitle).some((h) => h.entry.page === "general"));
  assert.ok(searchSettings("hotkey", pageTitle).some((h) => h.entry.page === "shortcuts"));
  assert.equal(searchSettings("whatsapp", pageTitle).length, 0);
  assert.equal(searchSettings("spotify", pageTitle).length, 0);
});
