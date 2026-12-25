// Generates pepper/windows/music.html from musicplayer/musicplayer/src/index.html
// so musicplayer/ stays the single source of truth for Aura Music Player's UI.

import { readFileSync, writeFileSync, existsSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const root = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const srcDir = resolve(root, "..", "..", "musicplayer", "musicplayer", "src");
const srcHtml = resolve(srcDir, "index.html");
const outHtml = resolve(root, "music.html");

if (!existsSync(srcHtml)) {
  console.error(`[sync-music-html] Source not found: ${srcHtml}`);
  process.exit(1);
}

const raw = readFileSync(srcHtml, "utf8");
const rewritten =
  "<!-- AUTO-GENERATED from musicplayer/musicplayer/src/index.html by scripts/sync-music-html.mjs -->\n" +
  raw
    .replace(
      'href="./styles/app.css"',
      'href="../../musicplayer/musicplayer/src/styles/app.css"',
    )
    .replace(
      'src="./scripts/app.js"',
      'src="../../musicplayer/musicplayer/src/scripts/app.js"',
    );

if (!existsSync(outHtml) || readFileSync(outHtml, "utf8") !== rewritten) {
  writeFileSync(outHtml, rewritten, "utf8");
  console.log(`[sync-music-html] Wrote ${outHtml}`);
}
