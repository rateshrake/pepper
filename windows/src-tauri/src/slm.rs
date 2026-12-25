// Local FunctionGemma-270M SLM orchestrator for Pepper.
//
// Runtime priority on 127.0.0.1:8788:
//   1. `llama-server.exe` + `functiongemma-desktop-q8_0.gguf` (sub-second CPU inference
//      with KV prompt-prefix caching of the static DESKTOP_TOOLS developer turn)
//   2. `slm_service/server.py` (Python FastAPI + transformers safetensors fallback)
//
// Emits Tauri event `voice-slm` so the Island notch displays the parsed function calls
// or direct assistant reply right below the Whisper voice caption.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::mcp_tools::{
    execute_browser_mcp, execute_desktop_gui_mcp, execute_script_runner, find_workspace_root,
    mcp_status, start_mcps, stop_mcps, UniversalMcpStatus,
};
use crate::os_launcher::{self, ToolExecResult};
use crate::platform;
use crate::voice::models::model_roots;
use crate::Shared;

const SLM_HOST: &str = "127.0.0.1";
const SLM_PORT: u16 = 8788;
const DEVELOPER_PROMPT: &str =
    "You are a model that can do function calling with the following functions";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct ParsedToolCall {
    pub name: String,
    pub arguments: Map<String, Value>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlmPendingApproval {
    pub call: ParsedToolCall,
    pub summary: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceSlmEvent {
    pub caption_id: u64,
    pub phase: String, // "thinking" | "done" | "error"
    pub active_window: String,
    pub backend: String,
    pub raw_output: String,
    pub tool_calls: Vec<ParsedToolCall>,
    pub assistant_reply: Option<String>,
    pub latency_ms: u64,
    pub auto_executed: bool,
    pub exec_results: Vec<ToolExecResult>,
    pub pending_approvals: Vec<SlmPendingApproval>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SlmStatus {
    pub running: bool,
    pub backend: String,
    pub gguf_ready: bool,
    pub safetensors_ready: bool,
    pub llama_server_ready: bool,
    pub endpoint: String,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ActiveBackend {
    None,
    LlamaCpp,
    PythonTransformers,
}

impl ActiveBackend {
    fn as_str(self) -> &'static str {
        match self {
            ActiveBackend::None => "stopped",
            ActiveBackend::LlamaCpp => "llama-cpp-q8_0",
            ActiveBackend::PythonTransformers => "transformers",
        }
    }
}

#[derive(Default)]
struct SlmInner {
    pid: Option<u32>,
    backend: Option<ActiveBackend>,
}

#[derive(Default)]
pub struct SlmManager {
    inner: Mutex<SlmInner>,
}

impl SlmManager {
    pub fn shutdown(&self) {
        let pid = {
            let mut g = self.inner.lock().unwrap();
            g.backend = None;
            g.pid.take()
        };
        if let Some(pid) = pid {
            kill_pid(pid);
        }
    }
}

fn kill_pid(pid: u32) {
    #[cfg(windows)]
    {
        let mut cmd = Command::new("taskkill");
        cmd.args(["/PID", &pid.to_string(), "/T", "/F"]);
        platform::no_console(&mut cmd);
        let _ = cmd.output();
    }
    #[cfg(not(windows))]
    {
        let _ = Command::new("kill").args(["-TERM", &pid.to_string()]).output();
    }
}

fn slm_roots(app: &AppHandle) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for (root, _) in model_roots(app) {
        out.push(root.join("slm"));
    }
    if let Some(ws) = find_workspace_root() {
        out.push(ws.join("pepper").join("windows").join("src-tauri").join("models").join("slm"));
    }
    out
}

fn find_gguf(app: &AppHandle) -> Option<PathBuf> {
    for dir in slm_roots(app) {
        let p = dir.join("functiongemma-desktop-q8_0.gguf");
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn find_llama_server(app: &AppHandle) -> Option<PathBuf> {
    #[cfg(windows)]
    let name = "llama-server.exe";
    #[cfg(not(windows))]
    let name = "llama-server";

    for dir in slm_roots(app) {
        let p = dir.join("llama").join(name);
        if p.is_file() {
            return Some(p);
        }
    }
    platform::find_on_path("llama-server")
}

fn find_merged_safetensors(app: &AppHandle) -> Option<PathBuf> {
    for dir in slm_roots(app) {
        let p = dir.join("functiongemma-desktop-merged");
        if p.join("model.safetensors").is_file() {
            return Some(p);
        }
    }
    let dl = platform::home_dir()
        .join("Downloads")
        .join("functiongemma_merged_model")
        .join("outputs")
        .join("functiongemma-desktop-merged");
    if dl.join("model.safetensors").is_file() {
        return Some(dl);
    }
    None
}

fn find_python_slm_script() -> Option<PathBuf> {
    let ws = find_workspace_root()?;
    let script = ws.join("slm_service").join("server.py");
    script.is_file().then_some(script)
}

fn slm_base_url() -> String {
    format!("http://{SLM_HOST}:{SLM_PORT}")
}

fn http_client(timeout_secs: u64) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(timeout_secs))
        .build()
        .map_err(|e| e.to_string())
}

async fn probe_backend() -> ActiveBackend {
    let Ok(client) = http_client(2) else {
        return ActiveBackend::None;
    };
    let Ok(resp) = client.get(format!("{}/health", slm_base_url())).send().await else {
        return ActiveBackend::None;
    };
    if !resp.status().is_success() {
        return ActiveBackend::None;
    }
    let body = resp.text().await.unwrap_or_default();
    if let Ok(v) = serde_json::from_str::<Value>(&body) {
        if v.get("backend").and_then(Value::as_str) == Some("transformers") {
            return ActiveBackend::PythonTransformers;
        }
        if v.get("status").and_then(Value::as_str) == Some("ok") {
            return ActiveBackend::LlamaCpp;
        }
    }
    ActiveBackend::LlamaCpp
}

async fn ensure_slm_running(app: &AppHandle, preferred: &str) -> Result<ActiveBackend, String> {
    let current = probe_backend().await;
    if current != ActiveBackend::None {
        let mgr = app.state::<SlmManager>();
        mgr.inner.lock().unwrap().backend = Some(current);
        return Ok(current);
    }

    let prefer_py = preferred.eq_ignore_ascii_case("transformers") || preferred.eq_ignore_ascii_case("python");

    if !prefer_py {
        if let (Some(exe), Some(gguf)) = (find_llama_server(app), find_gguf(app)) {
            let threads = std::thread::available_parallelism()
                .map(|n| (n.get() / 2).clamp(2, 6))
                .unwrap_or(4);
            let mut cmd = Command::new(&exe);
            cmd.args([
                "--model",
                &gguf.to_string_lossy(),
                "--host",
                SLM_HOST,
                "--port",
                &SLM_PORT.to_string(),
                "--ctx-size",
                "2048",
                "--threads",
                &threads.to_string(),
                "--cache-reuse",
                "256",
                "--no-webui",
                "--log-disable",
            ]);
            platform::no_console(&mut cmd);
            let child = cmd
                .spawn()
                .map_err(|e| format!("Failed starting llama-server: {e}"))?;
            {
                let mgr = app.state::<SlmManager>();
                let mut g = mgr.inner.lock().unwrap();
                g.pid = Some(child.id());
                g.backend = Some(ActiveBackend::LlamaCpp);
            }
            for _ in 0..40 {
                tokio::time::sleep(Duration::from_millis(250)).await;
                if probe_backend().await == ActiveBackend::LlamaCpp {
                    crate::log::line("slm llama-server ready (GGUF Q8_0)");
                    return Ok(ActiveBackend::LlamaCpp);
                }
            }
            return Err("llama-server started but did not become ready within 10s".into());
        }
    }

    // Fallback: Python FastAPI transformers service (`slm_service/server.py`).
    let Some(script) = find_python_slm_script() else {
        return Err("No GGUF model or slm_service/server.py found. Run `node scripts/setup-slm.mjs --gguf`.".into());
    };
    let Some(model_dir) = find_merged_safetensors(app) else {
        return Err("FunctionGemma safetensors checkpoint not found. Run `node scripts/setup-slm.mjs`.".into());
    };
    let py_bin = platform::find_on_path("python").unwrap_or_else(|| PathBuf::from("python"));
    let mut cmd = Command::new(py_bin);
    cmd.args([
        &script.to_string_lossy(),
        "--host",
        SLM_HOST,
        "--port",
        &SLM_PORT.to_string(),
        "--model-dir",
        &model_dir.to_string_lossy(),
    ])
    .env("USE_TF", "0")
    .env("TRANSFORMERS_NO_TF", "1");
    platform::no_console(&mut cmd);
    let child = cmd
        .spawn()
        .map_err(|e| format!("Failed starting Python SLM service: {e}"))?;
    {
        let mgr = app.state::<SlmManager>();
        let mut g = mgr.inner.lock().unwrap();
        g.pid = Some(child.id());
        g.backend = Some(ActiveBackend::PythonTransformers);
    }
    for _ in 0..80 {
        tokio::time::sleep(Duration::from_millis(300)).await;
        if probe_backend().await == ActiveBackend::PythonTransformers {
            crate::log::line("slm Python transformers service ready");
            return Ok(ActiveBackend::PythonTransformers);
        }
    }
    Err("Python SLM service started but did not become ready within 24s".into())
}

// ── Exact FunctionGemma Chat Template Formatter & Output Parser ───────────────

pub fn default_desktop_tools_json() -> Value {
    json!([
        {
            "type": "function",
            "function": {
                "name": "os_launcher",
                "description": "Launch installed apps, open URLs or local files, focus windows, or change OS settings.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {
                            "type": "string",
                            "description": "One of 'launch_app', 'open_url', 'open_file', 'focus_window', 'set_volume', 'set_brightness'."
                        },
                        "target": {
                            "type": "string",
                            "description": "App name (e.g., 'chrome', 'vscode', 'spotify'), URL, file path, or window title."
                        },
                        "value": {
                            "type": "string",
                            "description": "Optional value for settings (e.g., '50', 'mute', 'up')."
                        }
                    },
                    "required": ["action", "target"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "browser_mcp",
                "description": "Control the active web browser via Chrome DevTools Protocol (DOM & Accessibility Tree).",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {
                            "type": "string",
                            "description": "One of 'navigate', 'search', 'click', 'type', 'play_media', 'read_page'."
                        },
                        "query_or_url": {
                            "type": "string",
                            "description": "URL to navigate to, search query, or text to type."
                        },
                        "element_text": {
                            "type": "string",
                            "description": "Visible text or label of the button/link/input to interact with."
                        }
                    },
                    "required": ["action"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "desktop_gui_mcp",
                "description": "Fallback GUI controller for native desktop apps using Windows UI Automation and Vision.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "action": {
                            "type": "string",
                            "description": "One of 'inspect_ui', 'click_element', 'type_text', 'press_shortcut'."
                        },
                        "app_name": {
                            "type": "string",
                            "description": "Target desktop application window name."
                        },
                        "element_name": {
                            "type": "string",
                            "description": "Name of the UI button, menu item, or input field."
                        },
                        "text": {
                            "type": "string",
                            "description": "Text to type or keyboard shortcut (e.g., 'ctrl+s')."
                        }
                    },
                    "required": ["action", "app_name"]
                }
            }
        },
        {
            "type": "function",
            "function": {
                "name": "script_runner",
                "description": "Run a sandboxed one-off Python or PowerShell script for file management, batch ops, or data tasks.",
                "parameters": {
                    "type": "object",
                    "properties": {
                        "language": {
                            "type": "string",
                            "description": "Script runtime, either 'python' or 'powershell'."
                        },
                        "code": {
                            "type": "string",
                            "description": "Short self-contained script to execute."
                        },
                        "working_dir": {
                            "type": "string",
                            "description": "Target folder relative to user home (e.g., 'Desktop', 'Downloads')."
                        }
                    },
                    "required": ["language", "code"]
                }
            }
        }
    ])
}

/// Formats `DESKTOP_TOOLS` + `[Active Window: ...]\n<user_prompt>` identically to FunctionGemma's
/// `chat_template.jinja` so `llama-server` sees the exact byte-for-byte fine-tuning prompt
/// (and caches the static developer prefix across turns via `cache_prompt: true`).
pub fn render_functiongemma_prompt(user_prompt: &str, active_window: &str) -> String {
    let mut out = String::with_capacity(2048);
    out.push_str("<start_of_turn>developer\n");
    out.push_str(DEVELOPER_PROMPT);
    if let Some(arr) = default_desktop_tools_json().as_array() {
        for tool in arr {
            let Some(func) = tool.get("function") else { continue };
            let name = func.get("name").and_then(Value::as_str).unwrap_or("");
            let desc = func.get("description").and_then(Value::as_str).unwrap_or("");
            out.push_str("<start_function_declaration>declaration:");
            out.push_str(name);
            out.push_str("{description:<escape>");
            out.push_str(desc);
            out.push_str("<escape>");
            if let Some(params) = func.get("parameters") {
                out.push_str(",parameters:{");
                if let Some(props) = params.get("properties").and_then(Value::as_object) {
                    out.push_str("properties:{");
                    let sorted: BTreeMap<&String, &Value> = props.iter().collect();
                    for (idx, (k, v)) in sorted.into_iter().enumerate() {
                        if idx > 0 {
                            out.push(',');
                        }
                        let pdesc = v.get("description").and_then(Value::as_str).unwrap_or("");
                        let ptype = v
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or("string")
                            .to_ascii_uppercase();
                        out.push_str(k);
                        out.push_str(":{description:<escape>");
                        out.push_str(pdesc);
                        out.push_str("<escape>,type:<escape>");
                        out.push_str(&ptype);
                        out.push_str("<escape>}");
                    }
                    out.push_str("},");
                }
                if let Some(req) = params.get("required").and_then(Value::as_array) {
                    out.push_str("required:[");
                    for (idx, item) in req.iter().enumerate() {
                        if idx > 0 {
                            out.push(',');
                        }
                        out.push_str("<escape>");
                        out.push_str(item.as_str().unwrap_or(""));
                        out.push_str("<escape>");
                    }
                    out.push_str("],");
                }
                let root_type = params
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("object")
                    .to_ascii_uppercase();
                out.push_str("type:<escape>");
                out.push_str(&root_type);
                out.push_str("<escape>}");
            }
            out.push_str("}<end_function_declaration>");
        }
    }
    out.push_str("<end_of_turn>\n<start_of_turn>user\n");
    let trimmed = user_prompt.trim();
    if !active_window.trim().is_empty() && !trimmed.starts_with("[Active Window:") {
        out.push_str("[Active Window: ");
        out.push_str(active_window.trim());
        out.push_str("]\n");
    }
    out.push_str(trimmed);
    out.push_str("<end_of_turn>\n<start_of_turn>model\n");
    out
}

fn parse_gemma_value(raw: &str) -> Value {
    let s = raw.trim();
    if let Some(inner) = s.strip_prefix("<escape>").and_then(|x| x.strip_suffix("<escape>")) {
        return Value::String(inner.to_string());
    }
    if s == "true" {
        return Value::Bool(true);
    }
    if s == "false" {
        return Value::Bool(false);
    }
    if s == "null" {
        return Value::Null;
    }
    if let Ok(i) = s.parse::<i64>() {
        return Value::Number(i.into());
    }
    if let Ok(f) = s.parse::<f64>() {
        if let Some(n) = serde_json::Number::from_f64(f) {
            return Value::Number(n);
        }
    }
    if (s.starts_with('{') && s.ends_with('}')) || (s.starts_with('[') && s.ends_with(']')) {
        if let Ok(v) = serde_json::from_str::<Value>(s) {
            return v;
        }
    }
    Value::String(s.to_string())
}

fn parse_gemma_args(body: &str) -> Map<String, Value> {
    let mut map = Map::new();
    let bytes = body.as_bytes();
    let n = bytes.len();
    let mut i = 0usize;

    while i < n {
        while i < n && matches!(bytes[i], b' ' | b',' | b'\n' | b'\r' | b'\t') {
            i += 1;
        }
        if i >= n {
            break;
        }
        let Some(rel_colon) = body[i..].find(':') else {
            break;
        };
        let key = body[i..i + rel_colon].trim().to_string();
        i += rel_colon + 1;
        while i < n && bytes[i] == b' ' {
            i += 1;
        }
        let val_slice = if body[i..].starts_with("<escape>") {
            let after_open = i + "<escape>".len();
            if let Some(rel_close) = body[after_open..].find("<escape>") {
                let end = after_open + rel_close + "<escape>".len();
                let s = &body[i..end];
                i = end;
                s
            } else {
                let s = &body[i..];
                i = n;
                s
            }
        } else {
            let start = i;
            let mut depth = 0i32;
            while i < n {
                match bytes[i] {
                    b'{' | b'[' => depth += 1,
                    b'}' | b']' => depth -= 1,
                    b',' if depth == 0 => break,
                    _ => {}
                }
                i += 1;
            }
            &body[start..i]
        };
        if !key.is_empty() {
            map.insert(key, parse_gemma_value(val_slice));
        }
    }
    map
}

/// Normalizes minor cross-tool schema drift (e.g. FunctionGemma using `os_launcher`-style
/// `target` or `search_window` on `browser_mcp`, or omitting `action` on `desktop_gui_mcp`).
fn normalize_tool_call(mut call: ParsedToolCall) -> ParsedToolCall {
    if call.name == "browser_mcp" {
        // Fill `query_or_url` from common drifted aliases (`target`, `query`, `url`, `text`).
        let has_q = call
            .arguments
            .get("query_or_url")
            .and_then(Value::as_str)
            .is_some_and(|s| !s.trim().is_empty());
        if !has_q {
            for alias in ["target", "query", "url", "text"] {
                if let Some(val) = call.arguments.remove(alias) {
                    if !val.as_str().is_some_and(|s| s.trim().is_empty()) {
                        call.arguments.insert("query_or_url".into(), val);
                        break;
                    }
                }
            }
        }
        let act_raw = call
            .arguments
            .get("action")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let canonical = match act_raw.as_str() {
            "navigate" | "search" | "click" | "type" | "play_media" | "read_page" => act_raw.as_str(),
            "search_window" | "web_search" | "search_web" | "google_search" | "find" => "search",
            "open" | "open_url" | "launch_url" | "goto" | "go_to" | "visit" | "browse" => "navigate",
            "play" | "play_video" | "play_music" | "watch" => "play_media",
            "click_element" | "press" | "tap" => "click",
            "type_text" | "input" | "enter_text" => "type",
            "read" | "get_page" | "summarize_page" | "snapshot" => "read_page",
            "" => {
                if call.arguments.contains_key("element_text") {
                    "click"
                } else {
                    "search"
                }
            }
            _ if act_raw.contains("search") => "search",
            _ if act_raw.contains("nav") || act_raw.contains("open") => "navigate",
            _ if act_raw.contains("play") => "play_media",
            _ if act_raw.contains("click") => "click",
            _ if act_raw.contains("type") => "type",
            _ if act_raw.contains("read") => "read_page",
            _ => "search",
        };
        call.arguments.insert("action".into(), Value::String(canonical.into()));
    } else if call.name == "desktop_gui_mcp" && !call.arguments.contains_key("action") {
        let inferred = if call.arguments.contains_key("text") {
            "type_text"
        } else if call.arguments.contains_key("element_name") {
            "click_element"
        } else {
            "inspect_ui"
        };
        call.arguments.insert("action".into(), Value::String(inferred.into()));
    }
    call
}

pub fn parse_functiongemma_output(raw: &str) -> (Vec<ParsedToolCall>, Option<String>) {
    let mut calls = Vec::new();
    let mut rest = raw;
    let open_tag = "<start_function_call>call:";
    let close_tag = "<end_function_call>";

    while let Some(start) = rest.find(open_tag) {
        let after = &rest[start + open_tag.len()..];
        let Some(brace) = after.find('{') else {
            break;
        };
        let fn_name = after[..brace].trim().to_string();
        let args_start = &after[brace + 1..];
        let Some(end_tag_pos) = args_start.find(close_tag) else {
            break;
        };
        let raw_block = &args_start[..end_tag_pos];
        let args_body = raw_block.strip_suffix('}').unwrap_or(raw_block);
        if !fn_name.is_empty() {
            calls.push(normalize_tool_call(ParsedToolCall {
                name: fn_name,
                arguments: parse_gemma_args(args_body),
            }));
        }
        rest = &args_start[end_tag_pos + close_tag.len()..];
    }

    if !calls.is_empty() {
        return (calls, None);
    }

    let cleaned = raw
        .replace("<end_of_turn>", "")
        .replace("<eos>", "")
        .replace("<start_function_response>", "")
        .replace("<pad>", "")
        .trim()
        .to_string();
    (Vec::new(), (!cleaned.is_empty()).then_some(cleaned))
}

async fn infer_once(
    backend: ActiveBackend,
    user_prompt: &str,
    active_window: &str,
) -> Result<(String, Vec<ParsedToolCall>, Option<String>, u64), String> {
    let client = http_client(45)?;
    let t0 = Instant::now();

    match backend {
        ActiveBackend::LlamaCpp => {
            let prompt = render_functiongemma_prompt(user_prompt, active_window);
            let resp = client
                .post(format!("{}/completion", slm_base_url()))
                .json(&json!({
                    "prompt": prompt,
                    "n_predict": 140,
                    "temperature": 0.0,
                    "top_k": 1,
                    "cache_prompt": true,
                    "stop": ["<end_of_turn>", "<start_function_response>", "<eos>"]
                }))
                .send()
                .await
                .map_err(|e| format!("llama-server request failed: {e}"))?;
            if !resp.status().is_success() {
                let st = resp.status().as_u16();
                let txt = resp.text().await.unwrap_or_default();
                return Err(format!("llama-server HTTP {st}: {txt}"));
            }
            let body: Value = resp.json().await.map_err(|e| e.to_string())?;
            let raw = body
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let (calls, reply) = parse_functiongemma_output(&raw);
            Ok((raw, calls, reply, t0.elapsed().as_millis() as u64))
        }
        ActiveBackend::PythonTransformers => {
            let resp = client
                .post(format!("{}/v1/tool-call", slm_base_url()))
                .json(&json!({
                    "user_prompt": user_prompt,
                    "active_window": active_window,
                    "max_new_tokens": 128
                }))
                .send()
                .await
                .map_err(|e| format!("Python SLM request failed: {e}"))?;
            if !resp.status().is_success() {
                let st = resp.status().as_u16();
                let txt = resp.text().await.unwrap_or_default();
                return Err(format!("Python SLM HTTP {st}: {txt}"));
            }
            let body: Value = resp.json().await.map_err(|e| e.to_string())?;
            let raw = body
                .get("raw_output")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let (calls, reply) = parse_functiongemma_output(&raw);
            let ms = body
                .get("latency_ms")
                .and_then(Value::as_u64)
                .unwrap_or_else(|| t0.elapsed().as_millis() as u64);
            Ok((raw, calls, reply, ms))
        }
        ActiveBackend::None => Err("SLM backend is not running".into()),
    }
}

fn arg_str(args: &Map<String, Value>, key: &str) -> String {
    match args.get(key) {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::Bool(b)) => b.to_string(),
        _ => String::new(),
    }
}

pub async fn execute_single_call(call: &ParsedToolCall, approved: bool, browser: &str) -> ToolExecResult {
    match call.name.as_str() {
        "os_launcher" => {
            let action = arg_str(&call.arguments, "action");
            let target = arg_str(&call.arguments, "target");
            let value = arg_str(&call.arguments, "value");
            os_launcher::execute(&action, &target, &value, approved)
        }
        "browser_mcp" => {
            let action = arg_str(&call.arguments, "action");
            let query_or_url = arg_str(&call.arguments, "query_or_url");
            let element_text = arg_str(&call.arguments, "element_text");
            execute_browser_mcp(&action, &query_or_url, &element_text, browser).await
        }
        "desktop_gui_mcp" => {
            let action = arg_str(&call.arguments, "action");
            let app_name = arg_str(&call.arguments, "app_name");
            let element_name = arg_str(&call.arguments, "element_name");
            let text = arg_str(&call.arguments, "text");
            execute_desktop_gui_mcp(&action, &app_name, &element_name, &text).await
        }
        "script_runner" => {
            let language = arg_str(&call.arguments, "language");
            let code = arg_str(&call.arguments, "code");
            let working_dir = arg_str(&call.arguments, "working_dir");
            execute_script_runner(&language, &code, &working_dir, approved).await
        }
        other => ToolExecResult {
            tool: other.to_string(),
            ok: false,
            summary: format!("Unknown tool '{other}'"),
            requires_approval: false,
        },
    }
}

async fn run_pipeline(
    app: &AppHandle,
    caption_id: u64,
    transcript: &str,
    active_window: &str,
    auto_execute: bool,
    preferred_backend: &str,
) -> VoiceSlmEvent {
    let backend = match ensure_slm_running(app, preferred_backend).await {
        Ok(b) => b,
        Err(err) => {
            return VoiceSlmEvent {
                caption_id,
                phase: "error".into(),
                active_window: active_window.into(),
                backend: "stopped".into(),
                raw_output: String::new(),
                tool_calls: Vec::new(),
                assistant_reply: None,
                latency_ms: 0,
                auto_executed: false,
                exec_results: Vec::new(),
                pending_approvals: Vec::new(),
                error: Some(err),
            };
        }
    };

    let browser = app
        .try_state::<Shared>()
        .map(|s| s.settings.lock().unwrap().voice.slm_browser.clone())
        .unwrap_or_else(|| "auto".into());

    match infer_once(backend, transcript, active_window).await {
        Ok((raw_output, tool_calls, assistant_reply, latency_ms)) => {
            let mut exec_results = Vec::new();
            let mut pending_approvals = Vec::new();
            if auto_execute && !tool_calls.is_empty() {
                for call in &tool_calls {
                    let res = execute_single_call(call, false, &browser).await;
                    if res.requires_approval {
                        pending_approvals.push(SlmPendingApproval {
                            call: call.clone(),
                            summary: res.summary.clone(),
                        });
                    }
                    exec_results.push(res);
                }
            }
            VoiceSlmEvent {
                caption_id,
                phase: "done".into(),
                active_window: active_window.into(),
                backend: backend.as_str().into(),
                raw_output,
                tool_calls,
                assistant_reply,
                latency_ms,
                auto_executed: auto_execute,
                exec_results,
                pending_approvals,
                error: None,
            }
        }
        Err(err) => VoiceSlmEvent {
            caption_id,
            phase: "error".into(),
            active_window: active_window.into(),
            backend: backend.as_str().into(),
            raw_output: String::new(),
            tool_calls: Vec::new(),
            assistant_reply: None,
            latency_ms: 0,
            auto_executed: false,
            exec_results: Vec::new(),
            pending_approvals: Vec::new(),
            error: Some(err),
        },
    }
}

/// Called by the voice worker right after emitting a final Whisper transcript.
pub fn dispatch_voice_transcript(
    app: AppHandle,
    caption_id: u64,
    transcript: String,
    active_window: String,
    auto_execute: bool,
    preferred_backend: String,
) {
    let _ = app.emit(
        "voice-slm",
        VoiceSlmEvent {
            caption_id,
            phase: "thinking".into(),
            active_window: active_window.clone(),
            backend: "starting".into(),
            raw_output: String::new(),
            tool_calls: Vec::new(),
            assistant_reply: None,
            latency_ms: 0,
            auto_executed: false,
            exec_results: Vec::new(),
            pending_approvals: Vec::new(),
            error: None,
        },
    );

    tauri::async_runtime::spawn(async move {
        let ev = run_pipeline(
            &app,
            caption_id,
            &transcript,
            &active_window,
            auto_execute,
            &preferred_backend,
        )
        .await;
        crate::log::line(format!(
            "slm caption={caption_id} backend={} latency={}ms calls={} reply={}",
            ev.backend,
            ev.latency_ms,
            ev.tool_calls.len(),
            ev.assistant_reply.is_some()
        ));
        let _ = app.emit("voice-slm", ev);
    });
}

// ── Tauri Commands ────────────────────────────────────────────────────────────

#[tauri::command]
pub async fn slm_status(app: AppHandle) -> SlmStatus {
    let gguf_ready = find_gguf(&app).is_some();
    let safetensors_ready = find_merged_safetensors(&app).is_some();
    let llama_server_ready = find_llama_server(&app).is_some();
    let active = probe_backend().await;
    let detail = if active != ActiveBackend::None {
        format!("Running ({})", active.as_str())
    } else if gguf_ready && llama_server_ready {
        "Ready to start (GGUF Q8_0 · llama-server)".into()
    } else if safetensors_ready {
        "Ready to start (Python transformers)".into()
    } else {
        "Model not staged — run `node scripts/setup-slm.mjs --gguf`".into()
    };
    SlmStatus {
        running: active != ActiveBackend::None,
        backend: active.as_str().into(),
        gguf_ready,
        safetensors_ready,
        llama_server_ready,
        endpoint: slm_base_url(),
        detail,
    }
}

#[tauri::command]
pub async fn slm_start(app: AppHandle, shared: State<'_, Shared>) -> Result<SlmStatus, String> {
    let preferred = shared.settings.lock().unwrap().voice.slm_backend.clone();
    let _ = ensure_slm_running(&app, &preferred).await?;
    Ok(slm_status(app).await)
}

#[tauri::command]
pub async fn slm_stop(app: AppHandle, mgr: State<'_, SlmManager>) -> Result<SlmStatus, String> {
    mgr.shutdown();
    tokio::time::sleep(Duration::from_millis(250)).await;
    Ok(slm_status(app).await)
}

#[tauri::command]
pub async fn slm_run_prompt(
    app: AppHandle,
    shared: State<'_, Shared>,
    prompt: String,
    active_window: Option<String>,
    execute: Option<bool>,
) -> Result<VoiceSlmEvent, String> {
    let pref = shared.settings.lock().unwrap().voice.clone();
    let win = active_window
        .filter(|s| !s.trim().is_empty())
        .or_else(|| platform::active_external_window().map(|(a, _)| a))
        .unwrap_or_else(|| "Desktop".into());
    let do_exec = execute.unwrap_or(pref.slm_auto_execute);
    let ev = run_pipeline(&app, 0, &prompt, &win, do_exec, &pref.slm_backend).await;
    Ok(ev)
}

#[tauri::command]
pub async fn slm_execute_calls(
    shared: State<'_, Shared>,
    calls: Vec<ParsedToolCall>,
    approved: bool,
) -> Result<Vec<ToolExecResult>, String> {
    let browser = shared.settings.lock().unwrap().voice.slm_browser.clone();
    let mut results = Vec::with_capacity(calls.len());
    for call in &calls {
        let norm = normalize_tool_call(call.clone());
        results.push(execute_single_call(&norm, approved, &browser).await);
    }
    Ok(results)
}

#[tauri::command]
pub async fn slm_mcp_status() -> UniversalMcpStatus {
    mcp_status()
}

#[tauri::command]
pub async fn slm_start_mcps(browser: Option<String>) -> Result<UniversalMcpStatus, String> {
    start_mcps(browser.as_deref().unwrap_or("auto")).await
}

#[tauri::command]
pub async fn slm_stop_mcps() -> UniversalMcpStatus {
    stop_mcps()
}

#[cfg(test)]
mod tests {
    use super::{parse_functiongemma_output, render_functiongemma_prompt};

    #[test]
    fn parses_parallel_functiongemma_calls() {
        let raw = "<start_function_call>call:os_launcher{action:<escape>launch_app<escape>,target:<escape>vlc<escape>}<end_function_call><start_function_call>call:os_launcher{action:<escape>set_volume<escape>,target:<escape>system<escape>,value:<escape>mute<escape>}<end_function_call><start_function_response>";
        let (calls, reply) = parse_functiongemma_output(raw);
        assert!(reply.is_none());
        assert_eq!(calls.len(), 2);
        assert_eq!(calls[0].name, "os_launcher");
        assert_eq!(calls[0].arguments.get("action").and_then(|v| v.as_str()), Some("launch_app"));
        assert_eq!(calls[0].arguments.get("target").and_then(|v| v.as_str()), Some("vlc"));
        assert_eq!(calls[1].arguments.get("value").and_then(|v| v.as_str()), Some("mute"));
    }

    #[test]
    fn parses_direct_text_reply_without_tools() {
        let raw = "A distributed lock coordinates access across nodes.<end_of_turn>";
        let (calls, reply) = parse_functiongemma_output(raw);
        assert!(calls.is_empty());
        assert_eq!(reply.as_deref(), Some("A distributed lock coordinates access across nodes."));
    }

    #[test]
    fn normalizes_drifted_browser_mcp_action_and_target() {
        let raw = "<start_function_call>call:browser_mcp{action:<escape>search_window<escape>,target:<escape>YouTube<escape>}<end_function_call>";
        let (calls, _) = parse_functiongemma_output(raw);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].arguments.get("action").and_then(|v| v.as_str()), Some("search"));
        assert_eq!(calls[0].arguments.get("query_or_url").and_then(|v| v.as_str()), Some("YouTube"));
        assert!(calls[0].arguments.get("target").is_none());
    }

    #[test]
    fn normalizes_missing_desktop_gui_action() {
        let raw = "<start_function_call>call:desktop_gui_mcp{app_name:<escape>Notepad<escape>,text:<escape>hello<escape>}<end_function_call>";
        let (calls, _) = parse_functiongemma_output(raw);
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].arguments.get("action").and_then(|v| v.as_str()), Some("type_text"));
    }

    #[test]
    fn renders_prompt_with_all_four_tools_and_active_window() {
        let prompt = render_functiongemma_prompt("Open VLC", "Chrome");
        assert!(prompt.starts_with("<start_of_turn>developer\n"));
        assert!(prompt.contains("declaration:os_launcher{"));
        assert!(prompt.contains("declaration:browser_mcp{"));
        assert!(prompt.contains("declaration:desktop_gui_mcp{"));
        assert!(prompt.contains("declaration:script_runner{"));
        assert!(prompt.contains("[Active Window: Chrome]\nOpen VLC<end_of_turn>\n<start_of_turn>model\n"));
    }
}
