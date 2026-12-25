#!/usr/bin/env node
// Idempotent downloader for Pepper's bundled on-device voice models (sherpa-onnx):
//   - vad/silero_vad.onnx
//   - kws/ (zipformer gigaspeech 3.3M int8 + tokens.txt + bpe.model + keywords.txt)
//   - whisper/{tiny.en, base.en, small.en}/ (int8 encoder/decoder + tokens.txt)
//
// Archives are extracted via system bsdtar into a temp folder so ONLY the lean
// int8 ONNX files and tokens are kept in src-tauri/models/. Re-running skips any
// model whose required files already exist.

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const WINDOWS_DIR = path.resolve(__dirname, "..");
const MODELS_DIR = path.join(WINDOWS_DIR, "src-tauri", "models");
const TMP_DIR = path.join(MODELS_DIR, ".tmp");

const RELEASE_BASE = "https://github.com/k2-fsa/sherpa-onnx/releases/download";

const VAD_URL = `${RELEASE_BASE}/asr-models/silero_vad.onnx`;
const KWS_ARCHIVE = "sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01";
const KWS_URL = `${RELEASE_BASE}/kws-models/${KWS_ARCHIVE}.tar.bz2`;

const WHISPER_MODELS = ["tiny.en", "base.en", "small.en"];

function existsNonEmpty(filePath) {
  try {
    return fs.statSync(filePath).size > 0;
  } catch {
    return false;
  }
}

function downloadFile(url, dest) {
  fs.mkdirSync(path.dirname(dest), { recursive: true });
  const part = `${dest}.part`;
  console.log(`[voice-models] downloading ${path.basename(dest)}...`);
  try {
    execFileSync(
      "curl.exe",
      ["-fL", "--retry", "3", "--retry-delay", "2", "--progress-bar", "-o", part, url],
      { stdio: "inherit" },
    );
    fs.renameSync(part, dest);
  } catch (err) {
    if (fs.existsSync(part)) fs.rmSync(part, { force: true });
    throw err;
  }
}

function extractArchive(archivePath, destDir) {
  fs.mkdirSync(destDir, { recursive: true });
  console.log(`[voice-models] extracting ${path.basename(archivePath)}...`);
  const tarCmd = process.platform === "win32" ? "tar.exe" : "tar";
  execFileSync(tarCmd, ["-xf", archivePath, "-C", destDir], { stdio: "inherit" });
}

function copyMatchingFiles(srcDir, dstDir, matcher) {
  fs.mkdirSync(dstDir, { recursive: true });
  const entries = fs.readdirSync(srcDir, { withFileTypes: true });
  const copied = [];
  for (const entry of entries) {
    if (!entry.isFile()) continue;
    const targetName = matcher(entry.name);
    if (!targetName) continue;
    fs.copyFileSync(path.join(srcDir, entry.name), path.join(dstDir, targetName));
    copied.push(targetName);
  }
  return copied;
}

function ensureVad() {
  const dest = path.join(MODELS_DIR, "vad", "silero_vad.onnx");
  if (existsNonEmpty(dest)) {
    console.log("[voice-models] vad/silero_vad.onnx already present");
    return;
  }
  downloadFile(VAD_URL, dest);
}

function ensureKws() {
  const dstDir = path.join(MODELS_DIR, "kws");
  const required = ["encoder.int8.onnx", "decoder.int8.onnx", "joiner.int8.onnx", "tokens.txt"];
  if (required.every((f) => existsNonEmpty(path.join(dstDir, f)))) {
    console.log("[voice-models] kws/ already present");
    return;
  }
  const archivePath = path.join(TMP_DIR, `${KWS_ARCHIVE}.tar.bz2`);
  const extractDir = path.join(TMP_DIR, KWS_ARCHIVE);
  try {
    if (!existsNonEmpty(archivePath)) downloadFile(KWS_URL, archivePath);
    if (fs.existsSync(extractDir)) fs.rmSync(extractDir, { recursive: true, force: true });
    extractArchive(archivePath, TMP_DIR);
    copyMatchingFiles(extractDir, dstDir, (name) => {
      if (name.startsWith("encoder-") && name.endsWith(".int8.onnx")) return "encoder.int8.onnx";
      if (name.startsWith("decoder-") && name.endsWith(".int8.onnx")) return "decoder.int8.onnx";
      if (name.startsWith("joiner-") && name.endsWith(".int8.onnx")) return "joiner.int8.onnx";
      if (name === "tokens.txt") return "tokens.txt";
      if (name === "bpe.model") return "bpe.model";
      return null;
    });
    for (const f of required) {
      if (!existsNonEmpty(path.join(dstDir, f))) {
        throw new Error(`Missing extracted KWS file: ${f}`);
      }
    }
    console.log("[voice-models] kws/ ready");
  } finally {
    fs.rmSync(archivePath, { force: true });
    fs.rmSync(extractDir, { recursive: true, force: true });
  }
}

function ensureWhisper(modelId) {
  const dstDir = path.join(MODELS_DIR, "whisper", modelId);
  const enc = `${modelId}-encoder.int8.onnx`;
  const dec = `${modelId}-decoder.int8.onnx`;
  const tok = `${modelId}-tokens.txt`;
  if ([enc, dec, tok].every((f) => existsNonEmpty(path.join(dstDir, f)))) {
    console.log(`[voice-models] whisper/${modelId}/ already present`);
    return;
  }
  const archiveName = `sherpa-onnx-whisper-${modelId}`;
  const url = `${RELEASE_BASE}/asr-models/${archiveName}.tar.bz2`;
  const archivePath = path.join(TMP_DIR, `${archiveName}.tar.bz2`);
  const extractDir = path.join(TMP_DIR, archiveName);
  try {
    if (!existsNonEmpty(archivePath)) downloadFile(url, archivePath);
    if (fs.existsSync(extractDir)) fs.rmSync(extractDir, { recursive: true, force: true });
    extractArchive(archivePath, TMP_DIR);
    copyMatchingFiles(extractDir, dstDir, (name) => {
      if (name === enc || name === dec || name === tok) return name;
      return null;
    });
    for (const f of [enc, dec, tok]) {
      if (!existsNonEmpty(path.join(dstDir, f))) {
        throw new Error(`Missing extracted Whisper file: ${modelId}/${f}`);
      }
    }
    console.log(`[voice-models] whisper/${modelId}/ ready`);
  } finally {
    fs.rmSync(archivePath, { force: true });
    fs.rmSync(extractDir, { recursive: true, force: true });
  }
}

function main() {
  if (process.env.PEPPER_SKIP_VOICE_MODELS === "1") {
    console.log("[voice-models] skipped via PEPPER_SKIP_VOICE_MODELS=1");
    return;
  }
  fs.mkdirSync(MODELS_DIR, { recursive: true });
  ensureVad();
  ensureKws();
  for (const modelId of WHISPER_MODELS) {
    ensureWhisper(modelId);
  }
  fs.rmSync(TMP_DIR, { recursive: true, force: true });
  console.log("[voice-models] all models ready.");
}

main();
