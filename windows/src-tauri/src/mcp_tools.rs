// Universal MCP Tool Bridge & Sandboxed Script Runner:
//   - Browser MCP (`browser_mcp`): Streamable HTTP client for `@playwright/mcp` (127.0.0.1:8789/mcp)
//   - Desktop GUI MCP (`desktop_gui_mcp`): Streamable HTTP client for `desktop_gui_mcp` (127.0.0.1:8790/mcp)
//   - Sandboxed Script Runner (`script_runner`): Restricted Python/PowerShell runner gated by Allow/Deny.

use std::path::{Component, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;
use serde_json::{json, Value};

use crate::os_launcher::{url_encode, ToolExecResult};
use crate::platform;
use crate::waha_mcp::parse_sse_or_json;

pub const BROWSER_MCP_URL: &str = "http://127.0.0.1:8789/mcp";
pub const DESKTOP_GUI_MCP_URL: &str = "http://127.0.0.1:8790/mcp";
const CDP_PORT: u16 = 9222;
const BROWSER_MCP_PORT: u16 = 8789;
const DESKTOP_GUI_MCP_PORT: u16 = 8790;
const SCRIPT_TIMEOUT_SECS: u64 = 15;
const MAX_SCRIPT_OUTPUT_BYTES: usize = 4096;

static BROWSER_MCP_PID: Mutex<Option<u32>> = Mutex::new(None);
static DESKTOP_GUI_MCP_PID: Mutex<Option<u32>> = Mutex::new(None);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UniversalMcpStatus {
    pub browser_cdp_open: bool,
    pub browser_mcp_reachable: bool,
    pub browser_mcp_url: String,
    pub desktop_gui_mcp_reachable: bool,
    pub desktop_gui_mcp_url: String,
    pub workspace_root: Option<String>,
}

fn port_open(port: u16) -> bool {
    std::net::TcpStream::connect_timeout(
        &std::net::SocketAddr::from(([127, 0, 0, 1], port)),
        Duration::from_millis(250),
    )
    .is_ok()
}

pub fn find_workspace_root() -> Option<PathBuf> {
    let mut candidates = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.clone());
        for anc in cwd.ancestors().take(5) {
            candidates.push(anc.to_path_buf());
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().take(7) {
            candidates.push(anc.to_path_buf());
        }
    }
    for dir in candidates {
        if dir.join("desktop_gui_mcp").is_dir() {
            return Some(dir);
        }
    }
    None
}

pub fn mcp_status() -> UniversalMcpStatus {
    UniversalMcpStatus {
        browser_cdp_open: port_open(CDP_PORT),
        browser_mcp_reachable: port_open(BROWSER_MCP_PORT),
        browser_mcp_url: BROWSER_MCP_URL.into(),
        desktop_gui_mcp_reachable: port_open(DESKTOP_GUI_MCP_PORT),
        desktop_gui_mcp_url: DESKTOP_GUI_MCP_URL.into(),
        workspace_root: find_workspace_root().map(|p| p.to_string_lossy().to_string()),
    }
}

pub async fn ensure_desktop_gui_mcp_running() -> Result<(), String> {
    if port_open(DESKTOP_GUI_MCP_PORT) {
        return Ok(());
    }
    let root = find_workspace_root()
        .ok_or_else(|| "Could not locate workspace root containing desktop_gui_mcp/".to_string())?;
    let gui_dir = root.join("desktop_gui_mcp");
    let uv_bin = platform::find_on_path("uv").unwrap_or_else(|| PathBuf::from("uv"));
    let mut cmd = Command::new(uv_bin);
    cmd.args(["run", "python", "-m", "desktop_gui_mcp.server", "--port", "8790"])
        .current_dir(&gui_dir);
    platform::no_console(&mut cmd);
    let child = cmd
        .spawn()
        .map_err(|e| format!("Failed starting desktop_gui_mcp: {e}"))?;
    *DESKTOP_GUI_MCP_PID.lock().unwrap() = Some(child.id());

    for _ in 0..32 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        if port_open(DESKTOP_GUI_MCP_PORT) {
            crate::log::line("mcp desktop_gui_mcp ready on :8790");
            return Ok(());
        }
    }
    Err("desktop_gui_mcp started but port 8790 did not open within 8s".into())
}

pub async fn ensure_browser_mcp_running(browser: &str) -> Result<(), String> {
    if port_open(BROWSER_MCP_PORT) {
        return Ok(());
    }
    let root = find_workspace_root()
        .ok_or_else(|| "Could not locate workspace root containing desktop_gui_mcp/".to_string())?;
    let script = root.join("desktop_gui_mcp").join("scripts").join("browser_cdp.ps1");
    if !script.is_file() {
        return Err(format!("browser_cdp.ps1 not found at {}", script.display()));
    }
    let browser_arg = match browser.trim().to_ascii_lowercase().as_str() {
        "chrome" | "edge" | "brave" => browser.trim().to_ascii_lowercase(),
        _ => "auto".into(),
    };
    let mut cmd = Command::new("powershell");
    cmd.args([
        "-NoProfile",
        "-ExecutionPolicy",
        "Bypass",
        "-File",
        &script.to_string_lossy(),
        "-Browser",
        &browser_arg,
    ])
    .current_dir(&root);
    platform::no_console(&mut cmd);
    let child = cmd
        .spawn()
        .map_err(|e| format!("Failed starting Playwright browser MCP: {e}"))?;
    *BROWSER_MCP_PID.lock().unwrap() = Some(child.id());

    for _ in 0..48 {
        tokio::time::sleep(Duration::from_millis(250)).await;
        if port_open(BROWSER_MCP_PORT) {
            crate::log::line("mcp @playwright/mcp ready on :8789");
            return Ok(());
        }
    }
    Err("Playwright browser MCP started but port 8789 did not open within 12s".into())
}

pub async fn start_mcps(browser: &str) -> Result<UniversalMcpStatus, String> {
    let gui_res = ensure_desktop_gui_mcp_running().await;
    let browser_res = ensure_browser_mcp_running(browser).await;
    if let Err(err) = gui_res {
        crate::log::line(format!("mcp start warning (desktop_gui_mcp): {err}"));
    }
    if let Err(err) = browser_res {
        crate::log::line(format!("mcp start warning (browser_mcp): {err}"));
    }
    Ok(mcp_status())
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

pub fn stop_mcps() -> UniversalMcpStatus {
    if let Some(pid) = BROWSER_MCP_PID.lock().unwrap().take() {
        kill_pid(pid);
    }
    if let Some(pid) = DESKTOP_GUI_MCP_PID.lock().unwrap().take() {
        kill_pid(pid);
    }
    mcp_status()
}

// ── Lightweight Streamable HTTP MCP Client ────────────────────────────────────

struct LocalMcpClient {
    http: reqwest::Client,
    url: String,
    session_id: Option<String>,
    next_id: u64,
}

impl LocalMcpClient {
    fn new(url: &str, timeout: Duration) -> Result<Self, String> {
        let http = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .map_err(|e| e.to_string())?;
        Ok(Self {
            http,
            url: url.to_string(),
            session_id: None,
            next_id: 1,
        })
    }

    async fn post_rpc(&mut self, body: Value) -> Result<Value, String> {
        let mut req = self
            .http
            .post(&self.url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream");
        if let Some(sid) = &self.session_id {
            req = req.header("mcp-session-id", sid);
        }
        let resp = req
            .json(&body)
            .send()
            .await
            .map_err(|e| format!("MCP server at {} unreachable: {e}", self.url))?;
        if let Some(sid) = resp.headers().get("mcp-session-id").and_then(|v| v.to_str().ok()) {
            self.session_id = Some(sid.to_string());
        }
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(format!("MCP HTTP {}: {}", status.as_u16(), text.trim()));
        }
        if text.trim().is_empty() {
            return Ok(json!({}));
        }
        parse_sse_or_json(&text)
    }

    async fn initialize(&mut self) -> Result<(), String> {
        let id = self.next_id;
        self.next_id += 1;
        let _ = self
            .post_rpc(json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "initialize",
                "params": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": {},
                    "clientInfo": { "name": "pepper", "version": env!("CARGO_PKG_VERSION") }
                }
            }))
            .await?;
        let _ = self
            .post_rpc(json!({
                "jsonrpc": "2.0",
                "method": "notifications/initialized"
            }))
            .await;
        Ok(())
    }

    async fn call_tool(&mut self, name: &str, arguments: Value) -> Result<String, String> {
        let id = self.next_id;
        self.next_id += 1;
        let rpc = self
            .post_rpc(json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": {
                    "name": name,
                    "arguments": arguments
                }
            }))
            .await?;
        if let Some(err) = rpc.get("error") {
            let msg = err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("MCP tool call error");
            return Err(msg.to_string());
        }
        let result = rpc.get("result").cloned().unwrap_or(Value::Null);
        let text = result
            .get("content")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| item.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_else(|| result.to_string());
        if result.get("isError").and_then(Value::as_bool) == Some(true) {
            return Err(text);
        }
        Ok(text)
    }
}

/// Finds the first `[ref=eXX]` in a Playwright Accessibility Tree YAML snapshot matching `needle`
/// (or matching any of `fallback_roles` when `needle` is empty).
pub fn find_snapshot_ref(snapshot: &str, needle: &str, fallback_roles: &[&str]) -> Option<(String, String)> {
    let q = needle.trim().to_ascii_lowercase();
    let mut best_fallback: Option<(String, String)> = None;
    for line in snapshot.lines() {
        let Some(ref_pos) = line.find("[ref=") else { continue };
        let after = &line[ref_pos + 5..];
        let Some(end_bracket) = after.find(']') else { continue };
        let ref_id = after[..end_bracket].trim().to_string();
        if ref_id.is_empty() {
            continue;
        }
        let low = line.to_ascii_lowercase();
        let label = line[..ref_pos].trim().trim_start_matches('-').trim().to_string();
        if !q.is_empty() && low.contains(&q) {
            return Some((ref_id, label));
        }
        if best_fallback.is_none() && fallback_roles.iter().any(|r| low.contains(r)) {
            best_fallback = Some((ref_id, label));
        }
    }
    best_fallback
}

pub async fn execute_browser_mcp(
    action: &str,
    query_or_url: &str,
    element_text: &str,
    browser: &str,
) -> ToolExecResult {
    let act = action.trim().to_ascii_lowercase();
    let res: Result<String, String> = async {
        ensure_browser_mcp_running(browser).await?;
        let mut client = LocalMcpClient::new(BROWSER_MCP_URL, Duration::from_secs(20))?;
        client.initialize().await?;
        match act.as_str() {
            "navigate" => {
                let url = crate::os_launcher::normalize_url(query_or_url);
                let _ = client.call_tool("browser_navigate", json!({ "url": url })).await?;
                Ok(format!("Navigated to {url}"))
            }
            "search" => {
                let snap = client.call_tool("browser_snapshot", json!({})).await.unwrap_or_default();
                if let Some((ref_id, label)) =
                    find_snapshot_ref(&snap, element_text, &["searchbox", "combobox", "textbox"])
                {
                    let _ = client
                        .call_tool(
                            "browser_type",
                            json!({
                                "element": label,
                                "target": ref_id,
                                "text": query_or_url,
                                "submit": true
                            }),
                        )
                        .await?;
                    Ok(format!("Searched '{query_or_url}' in browser"))
                } else {
                    let url = format!("https://www.google.com/search?q={}", url_encode(query_or_url));
                    let _ = client.call_tool("browser_navigate", json!({ "url": url })).await?;
                    Ok(format!("Searched Google for '{query_or_url}'"))
                }
            }
            "click" | "play_media" => {
                let snap = client.call_tool("browser_snapshot", json!({})).await?;
                let target_hint = if !element_text.trim().is_empty() {
                    element_text
                } else {
                    query_or_url
                };
                let roles = if act == "play_media" {
                    &["button \"play", "link \"", "button \""][..]
                } else {
                    &["button", "link"][..]
                };
                let (ref_id, label) = find_snapshot_ref(&snap, target_hint, roles)
                    .ok_or_else(|| format!("No matching element '{target_hint}' in page accessibility tree"))?;
                let _ = client
                    .call_tool("browser_click", json!({ "element": label, "target": ref_id }))
                    .await?;
                Ok(format!("Clicked '{label}'"))
            }
            "type" => {
                let snap = client.call_tool("browser_snapshot", json!({})).await?;
                let (ref_id, label) =
                    find_snapshot_ref(&snap, element_text, &["textbox", "searchbox", "combobox"])
                        .ok_or_else(|| format!("No input field matching '{element_text}'"))?;
                let _ = client
                    .call_tool(
                        "browser_type",
                        json!({ "element": label, "target": ref_id, "text": query_or_url }),
                    )
                    .await?;
                Ok(format!("Typed into '{label}'"))
            }
            "read_page" => {
                let snap = client.call_tool("browser_snapshot", json!({})).await?;
                let preview: String = snap.chars().take(240).collect();
                Ok(format!("Read page ({} chars): {preview}", snap.len()))
            }
            _ => Err(format!("Unsupported browser_mcp action '{action}'")),
        }
    }
    .await;

    match res {
        Ok(summary) => ToolExecResult {
            tool: "browser_mcp".into(),
            ok: true,
            summary,
            requires_approval: false,
        },
        Err(err) => ToolExecResult {
            tool: "browser_mcp".into(),
            ok: false,
            summary: err,
            requires_approval: false,
        },
    }
}

pub async fn execute_desktop_gui_mcp(
    action: &str,
    app_name: &str,
    element_name: &str,
    text: &str,
) -> ToolExecResult {
    let res: Result<String, String> = async {
        ensure_desktop_gui_mcp_running().await?;
        let mut client = LocalMcpClient::new(DESKTOP_GUI_MCP_URL, Duration::from_secs(20))?;
        client.initialize().await?;
        let raw = client
            .call_tool(
                "desktop_gui_mcp",
                json!({
                    "action": action,
                    "app_name": app_name,
                    "element_name": element_name,
                    "text": text
                }),
            )
            .await?;
        if let Ok(v) = serde_json::from_str::<Value>(&raw) {
            if v.get("ok").and_then(Value::as_bool) == Some(false) {
                let err = v.get("error").and_then(Value::as_str).unwrap_or(&raw);
                return Err(err.to_string());
            }
            if let Some(count) = v.get("element_count").and_then(Value::as_u64) {
                let mode = v.get("mode").and_then(Value::as_str).unwrap_or("uia");
                return Ok(format!("Inspected '{app_name}' ({count} elements via {mode})"));
            }
        }
        Ok(format!("desktop_gui_mcp({action}) succeeded on '{app_name}'"))
    }
    .await;

    match res {
        Ok(summary) => ToolExecResult {
            tool: "desktop_gui_mcp".into(),
            ok: true,
            summary,
            requires_approval: false,
        },
        Err(err) => ToolExecResult {
            tool: "desktop_gui_mcp".into(),
            ok: false,
            summary: err,
            requires_approval: false,
        },
    }
}

// ── Sandboxed Script Runner (`script_runner`) ─────────────────────────────────

const ALLOWED_USER_ROOTS: &[&str] = &[
    "desktop",
    "downloads",
    "documents",
    "pictures",
    "music",
    "videos",
];

const BLOCKED_SCRIPT_PATTERNS: &[&str] = &[
    "format-volume",
    "clear-disk",
    "bcdedit",
    "cipher /w",
    "reg delete",
    "remove-item -recurse -force c:\\",
    "rm -rf /",
    "rd /s /q c:\\",
    "invoke-expression",
    "iex(",
    "iex (",
    "shutdown ",
    "stop-computer",
    "restart-computer",
    "net user ",
    "diskpart",
];

pub fn resolve_sandboxed_dir(working_dir: &str) -> Result<PathBuf, String> {
    let raw = working_dir.trim();
    let rel = if raw.is_empty() { "Desktop" } else { raw };
    let path = PathBuf::from(rel);
    if path.is_absolute() {
        return Err(format!("Absolute paths are blocked in sandboxed script_runner: '{raw}'"));
    }
    let mut comps = Vec::new();
    for comp in path.components() {
        match comp {
            Component::Normal(seg) => comps.push(seg.to_os_string()),
            Component::CurDir => {}
            _ => return Err(format!("Path traversal blocked in working_dir: '{raw}'")),
        }
    }
    let first = comps
        .first()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if !ALLOWED_USER_ROOTS.contains(&first.as_str()) {
        return Err(format!(
            "working_dir '{raw}' must stay inside Desktop, Downloads, Documents, Pictures, Music, or Videos"
        ));
    }
    let mut full = platform::home_dir();
    for seg in comps {
        full.push(seg);
    }
    Ok(full)
}

pub fn validate_script_safety(language: &str, code: &str, working_dir: &str) -> Result<PathBuf, String> {
    let lang = language.trim().to_ascii_lowercase();
    if lang != "python" && lang != "powershell" {
        return Err(format!("Unsupported script language '{language}' (expected 'python' or 'powershell')"));
    }
    if code.trim().is_empty() {
        return Err("Script code cannot be empty".into());
    }
    let low = code.to_ascii_lowercase();
    for pat in BLOCKED_SCRIPT_PATTERNS {
        if low.contains(pat) {
            return Err(format!("Blocked potentially destructive pattern '{pat}' in script"));
        }
    }
    resolve_sandboxed_dir(working_dir)
}

pub async fn execute_script_runner(
    language: &str,
    code: &str,
    working_dir: &str,
    approved: bool,
) -> ToolExecResult {
    let safe_dir = match validate_script_safety(language, code, working_dir) {
        Ok(d) => d,
        Err(err) => {
            return ToolExecResult {
                tool: "script_runner".into(),
                ok: false,
                summary: err,
                requires_approval: false,
            };
        }
    };
    if !approved {
        return ToolExecResult {
            tool: "script_runner".into(),
            ok: false,
            summary: "Approval required before running sandboxed script".into(),
            requires_approval: true,
        };
    }

    let lang = language.trim().to_ascii_lowercase();
    let mut cmd = if lang == "python" {
        let mut c = tokio::process::Command::new("python");
        c.args(["-I", "-c", code]);
        c
    } else {
        let mut c = tokio::process::Command::new("powershell");
        c.args(["-NoProfile", "-NonInteractive", "-Command", code]);
        c
    };
    if safe_dir.is_dir() {
        cmd.current_dir(&safe_dir);
    }
    #[cfg(windows)]
    {
        cmd.creation_flags(0x0800_0000);
    }
    cmd.kill_on_drop(true);

    let timed = tokio::time::timeout(Duration::from_secs(SCRIPT_TIMEOUT_SECS), cmd.output()).await;
    match timed {
        Err(_) => ToolExecResult {
            tool: "script_runner".into(),
            ok: false,
            summary: format!("Script timed out after {SCRIPT_TIMEOUT_SECS}s"),
            requires_approval: false,
        },
        Ok(Err(err)) => ToolExecResult {
            tool: "script_runner".into(),
            ok: false,
            summary: format!("Failed starting {lang}: {err}"),
            requires_approval: false,
        },
        Ok(Ok(out)) => {
            let mut text = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let stderr = String::from_utf8_lossy(&out.stderr).trim().to_string();
            if text.is_empty() && !stderr.is_empty() {
                text = stderr;
            }
            if text.len() > MAX_SCRIPT_OUTPUT_BYTES {
                text.truncate(MAX_SCRIPT_OUTPUT_BYTES);
                text.push_str("…");
            }
            let summary = if text.is_empty() {
                format!("{lang} script exited with {}", out.status)
            } else {
                text
            };
            ToolExecResult {
                tool: "script_runner".into(),
                ok: out.status.success(),
                summary,
                requires_approval: false,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{find_snapshot_ref, resolve_sandboxed_dir, validate_script_safety};

    #[test]
    fn finds_playwright_accessibility_ref() {
        let snap = r#"
- navigation "Main":
  - searchbox "Search YouTube" [ref=e12]
  - button "Play Lofi Beats" [ref=e42]
"#;
        assert_eq!(
            find_snapshot_ref(snap, "lofi", &["button"]).map(|(r, _)| r),
            Some("e42".into())
        );
        assert_eq!(
            find_snapshot_ref(snap, "", &["searchbox"]).map(|(r, _)| r),
            Some("e12".into())
        );
    }

    #[test]
    fn script_sandbox_blocks_traversal_and_destructive_commands() {
        assert!(resolve_sandboxed_dir("Desktop").is_ok());
        assert!(resolve_sandboxed_dir("Downloads/reports").is_ok());
        assert!(resolve_sandboxed_dir("../Windows").is_err());
        assert!(resolve_sandboxed_dir("C:\\Windows").is_err());
        assert!(resolve_sandboxed_dir("AppData").is_err());

        assert!(validate_script_safety("python", "print(1 + 1)", "Desktop").is_ok());
        assert!(validate_script_safety("powershell", "Format-Volume -DriveLetter C", "Desktop").is_err());
        assert!(validate_script_safety("bash", "ls", "Desktop").is_err());
    }
}
