// Stages the fine-tuned FunctionGemma merged checkpoint into
// `src-tauri/models/slm/functiongemma-desktop-merged/` (and patches `use_cache: true`
// in config.json for fast KV-cached generation).
//
// Optional `--gguf`: fetches prebuilt Windows x64 llama-server.exe from ggml-org/llama.cpp
// and converts the staged checkpoint to `functiongemma-desktop-q8_0.gguf` (~285 MB)
// for ~400 ms CPU inference with prompt prefix caching.

import fs from "node:fs";
import path from "node:path";
import os from "node:os";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const WINDOWS_DIR = path.resolve(__dirname, "..");
const SLM_ROOT = path.join(WINDOWS_DIR, "src-tauri", "models", "slm");
const MERGED_DST = path.join(SLM_ROOT, "functiongemma-desktop-merged");
const LLAMA_DIR = path.join(SLM_ROOT, "llama");
const GGUF_OUT = path.join(SLM_ROOT, "functiongemma-desktop-q8_0.gguf");

const DEFAULT_SOURCES = [
  process.env.PEPPER_SLM_SOURCE,
  path.join(os.homedir(), "Downloads", "functiongemma_merged_model", "outputs", "functiongemma-desktop-merged"),
  path.join(os.homedir(), "Downloads", "functiongemma_merged_model", "functiongemma-desktop-merged"),
  path.join(WINDOWS_DIR, "..", "..", "functiongemma_merged_model", "outputs", "functiongemma-desktop-merged"),
].filter(Boolean);

function findSourceDir() {
  for (const dir of DEFAULT_SOURCES) {
    if (fs.existsSync(path.join(dir, "model.safetensors")) && fs.existsSync(path.join(dir, "config.json"))) {
      return dir;
    }
  }
  return null;
}

function stageMergedModel() {
  fs.mkdirSync(MERGED_DST, { recursive: true });
  const src = findSourceDir();
  if (!src) {
    if (fs.existsSync(path.join(MERGED_DST, "model.safetensors"))) {
      console.log(`[setup-slm] Staged checkpoint already present at ${MERGED_DST}`);
    } else {
      console.error("[setup-slm] Could not find functiongemma-desktop-merged checkpoint. Set PEPPER_SLM_SOURCE.");
      process.exit(1);
    }
  } else {
    const files = fs.readdirSync(src);
    for (const file of files) {
      const from = path.join(src, file);
      const to = path.join(MERGED_DST, file);
      const st = fs.statSync(from);
      if (!st.isFile()) continue;
      if (fs.existsSync(to) && fs.statSync(to).size === st.size) continue;
      console.log(`[setup-slm] Copying ${file} (${(st.size / 1024 / 1024).toFixed(1)} MB)...`);
      fs.copyFileSync(from, to);
    }
  }

  // Patch config.json so KV caching is enabled at inference time (SFTTrainer writes false).
  const cfgPath = path.join(MERGED_DST, "config.json");
  if (fs.existsSync(cfgPath)) {
    const cfg = JSON.parse(fs.readFileSync(cfgPath, "utf8"));
    if (cfg.use_cache !== true) {
      cfg.use_cache = true;
      fs.writeFileSync(cfgPath, JSON.stringify(cfg, null, 2) + "\n", "utf8");
      console.log("[setup-slm] Patched config.json: use_cache = true");
    }
  }
  console.log(`[setup-slm] FunctionGemma checkpoint ready at ${MERGED_DST}`);
}

async function fetchLlamaServerWindows() {
  const exePath = path.join(LLAMA_DIR, "llama-server.exe");
  if (fs.existsSync(exePath)) {
    console.log(`[setup-slm] llama-server.exe already present at ${exePath}`);
    return exePath;
  }
  fs.mkdirSync(LLAMA_DIR, { recursive: true });
  console.log("[setup-slm] Querying latest ggml-org/llama.cpp Windows x64 CPU release...");
  const resp = await fetch("https://api.github.com/repos/ggml-org/llama.cpp/releases?per_page=10", {
    headers: { "User-Agent": "pepper-slm-setup" },
  });
  if (!resp.ok) throw new Error(`GitHub API error: ${resp.status}`);
  const releases = await resp.json();
  let rel = null;
  let asset = null;
  for (const r of releases) {
    const hit = (r.assets || []).find(
      (a) => /^llama-.*-bin-win-cpu-x64\.zip$/i.test(a.name) || /^llama-.*-bin-win-avx2-x64\.zip$/i.test(a.name),
    );
    if (hit) {
      rel = r;
      asset = hit;
      break;
    }
  }
  if (!asset || !rel) {
    throw new Error("Could not find Windows CPU x64 zip asset in recent llama.cpp releases");
  }
  const zipPath = path.join(LLAMA_DIR, asset.name);
  console.log(`[setup-slm] Downloading ${asset.name} (${(asset.size / 1024 / 1024).toFixed(1)} MB)...`);
  const dl = await fetch(asset.browser_download_url, { headers: { "User-Agent": "pepper-slm-setup" } });
  if (!dl.ok) throw new Error(`Download failed: ${dl.status}`);
  const buf = Buffer.from(await dl.arrayBuffer());
  fs.writeFileSync(zipPath, buf);
  execFileSync("powershell", [
    "-NoProfile",
    "-Command",
    `Expand-Archive -Path '${zipPath.replace(/'/g, "''")}' -DestinationPath '${LLAMA_DIR.replace(/'/g, "''")}' -Force`,
  ], { stdio: "inherit" });
  fs.unlinkSync(zipPath);
  if (!fs.existsSync(exePath)) {
    throw new Error(`llama-server.exe not found after extracting ${asset.name}`);
  }
  console.log(`[setup-slm] Installed llama-server.exe (${rel.tag_name})`);
  return exePath;
}

async function convertToGguf() {
  if (fs.existsSync(GGUF_OUT)) {
    console.log(`[setup-slm] GGUF already exists at ${GGUF_OUT}`);
    return;
  }
  const convRepo = path.join(LLAMA_DIR, "converter_repo");
  const converterPath = path.join(convRepo, "convert_hf_to_gguf.py");
  if (!fs.existsSync(converterPath)) {
    console.log("[setup-slm] Sparse-cloning llama.cpp GGUF converter...");
    if (fs.existsSync(convRepo)) fs.rmSync(convRepo, { recursive: true, force: true });
    execFileSync("git", [
      "clone", "--depth", "1", "--filter=blob:none", "--sparse",
      "https://github.com/ggml-org/llama.cpp.git",
      convRepo,
    ], { stdio: "inherit" });
    execFileSync("git", [
      "-C", convRepo, "sparse-checkout", "set", "--no-cone",
      "convert_hf_to_gguf.py", "conversion/", "gguf-py/",
    ], { stdio: "inherit" });
  }
  console.log("[setup-slm] Converting FunctionGemma safetensors -> GGUF Q8_0...");
  // Trim any added_tokens whose ID >= config.vocab_size (e.g. Gemma3 multimodal placeholders
  // 262144/262145 saved by transformers 5.x) in a temporary hardlink/copy staging folder so
  // llama.cpp's converter succeeds without touching the original checkpoint.
  const tmpModelDir = path.join(LLAMA_DIR, "_convert_src");
  if (fs.existsSync(tmpModelDir)) fs.rmSync(tmpModelDir, { recursive: true, force: true });
  fs.mkdirSync(tmpModelDir, { recursive: true });
  const cfg = JSON.parse(fs.readFileSync(path.join(MERGED_DST, "config.json"), "utf8"));
  const vocabSize = Number(cfg.vocab_size || 262144);
  for (const file of fs.readdirSync(MERGED_DST)) {
    const src = path.join(MERGED_DST, file);
    const dst = path.join(tmpModelDir, file);
    if (!fs.statSync(src).isFile()) continue;
    if (file === "tokenizer.json") {
      const tok = JSON.parse(fs.readFileSync(src, "utf8"));
      if (Array.isArray(tok.added_tokens)) {
        tok.added_tokens = tok.added_tokens.filter((t) => typeof t.id !== "number" || t.id < vocabSize);
      }
      fs.writeFileSync(dst, JSON.stringify(tok), "utf8");
    } else if (file === "tokenizer_config.json") {
      const tcfg = JSON.parse(fs.readFileSync(src, "utf8"));
      delete tcfg.image_token;
      delete tcfg.boi_token;
      delete tcfg.eoi_token;
      if (tcfg.model_specific_special_tokens && typeof tcfg.model_specific_special_tokens === "object") {
        delete tcfg.model_specific_special_tokens.image_token;
        delete tcfg.model_specific_special_tokens.boi_token;
        delete tcfg.model_specific_special_tokens.eoi_token;
      }
      fs.writeFileSync(dst, JSON.stringify(tcfg, null, 2), "utf8");
    } else {
      try {
        fs.linkSync(src, dst);
      } catch {
        fs.copyFileSync(src, dst);
      }
    }
  }
  const env = { ...process.env, PYTHONPATH: [path.join(convRepo, "gguf-py"), convRepo, process.env.PYTHONPATH || ""].filter(Boolean).join(path.delimiter) };
  try {
    execFileSync("uv", [
      "run",
      "--with", "safetensors",
      "--with", "sentencepiece",
      "--with", "transformers>=4.51,<5",
      "--with", "torch",
      "--with", "numpy",
      "--with", "pyyaml",
      "--with", "tqdm",
      "python", converterPath,
      tmpModelDir,
      "--outfile", GGUF_OUT,
      "--outtype", "q8_0",
    ], { stdio: "inherit", env });
  } finally {
    fs.rmSync(tmpModelDir, { recursive: true, force: true });
  }
  console.log(`[setup-slm] Wrote ${GGUF_OUT} (${(fs.statSync(GGUF_OUT).size / 1024 / 1024).toFixed(1)} MB)`);
}

async function main() {
  stageMergedModel();
  if (process.argv.includes("--gguf")) {
    try {
      await fetchLlamaServerWindows();
      await convertToGguf();
    } catch (err) {
      console.warn(`[setup-slm] GGUF setup skipped/failed (${err.message}). Python transformers fallback remains ready.`);
    }
  }
}

void main();
