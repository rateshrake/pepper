// WAHA (WhatsApp HTTP API) Docker + MCP integration for Settings → WhatsApp.
//
// Talks to the user's self-hosted WAHA Docker container (default http://127.0.0.1:3000),
// fetches the WhatsApp QR code for linking, and provisions/revokes a least-privilege
// WAHA MCP App with a scoped X-Api-Key. Both the admin WAHA_API_KEY and the scoped
// MCP App key live in the OS credential store (secrets.rs INTERNAL_KEYS) and are never
// persisted to waha.json or exposed in plaintext unless the user explicitly copies a config.

use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use crate::secrets;
use crate::waha_db;

const ADMIN_KEY_ID: &str = "waha-admin-api-key";
const MCP_KEY_ID: &str = "waha-mcp-app-key";
const DEFAULT_URL: &str = "http://127.0.0.1:3000";
const DEFAULT_SESSION: &str = "default";
const DEFAULT_WEBHOOK_URL: &str = "http://host.docker.internal:8765/webhook/waha";
const DEFAULT_CLASSIFIER_URL: &str = "http://127.0.0.1:8765";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WahaScopes {
    pub read: bool,
    pub send: bool,
    pub control: bool,
    pub setting: bool,
    pub app: bool,
    pub delete: bool,
}

impl Default for WahaScopes {
    fn default() -> Self {
        Self {
            read: true,
            send: true,
            control: false,
            setting: false,
            app: false,
            delete: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WahaPrefs {
    pub url: String,
    pub session: String,
    pub compose_dir: String,
    pub allow_remote_http: bool,
    pub scopes: WahaScopes,
    pub webhook_url: String,
    pub classifier_url: String,
    pub db_path: String,
}

impl Default for WahaPrefs {
    fn default() -> Self {
        Self {
            url: DEFAULT_URL.into(),
            session: DEFAULT_SESSION.into(),
            compose_dir: String::new(),
            allow_remote_http: false,
            scopes: WahaScopes::default(),
            webhook_url: DEFAULT_WEBHOOK_URL.into(),
            classifier_url: DEFAULT_CLASSIFIER_URL.into(),
            db_path: String::new(),
        }
    }
}

impl WahaPrefs {
    fn cleaned(mut self) -> Self {
        self.url = self.url.trim().trim_end_matches('/').to_string();
        if self.url.is_empty() {
            self.url = DEFAULT_URL.into();
        }
        self.session = self.session.trim().to_string();
        if !is_valid_session(&self.session) {
            self.session = DEFAULT_SESSION.into();
        }
        self.compose_dir = self.compose_dir.trim().to_string();
        self.webhook_url = self.webhook_url.trim().to_string();
        if self.webhook_url.is_empty() {
            self.webhook_url = DEFAULT_WEBHOOK_URL.into();
        }
        self.classifier_url = self.classifier_url.trim().trim_end_matches('/').to_string();
        if self.classifier_url.is_empty() {
            self.classifier_url = DEFAULT_CLASSIFIER_URL.into();
        }
        self.db_path = self.db_path.trim().to_string();
        self
    }
}

pub fn load_prefs_public() -> WahaPrefs {
    load_prefs()
}

pub fn get_admin_key() -> Option<String> {
    secrets::get_internal(ADMIN_KEY_ID)
}

pub fn get_mcp_key() -> Option<String> {
    secrets::get_internal(MCP_KEY_ID)
}

pub fn effective_base_url(prefs: &WahaPrefs) -> Result<String, String> {
    let (u, _) = validate_waha_url(&prefs.url, prefs.allow_remote_http)?;
    Ok(u)
}

pub fn effective_db_path(prefs: &WahaPrefs) -> PathBuf {
    if !prefs.db_path.trim().is_empty() {
        return PathBuf::from(prefs.db_path.trim());
    }
    if !prefs.compose_dir.trim().is_empty() {
        let compose = PathBuf::from(prefs.compose_dir.trim());
        if let Some(parent) = compose.parent() {
            let candidate = parent.join("whatsapp_message_classifier").join("data").join("whatsapp.db");
            if candidate.exists() || parent.join("whatsapp_message_classifier").exists() {
                return candidate;
            }
        }
    }
    let mut seeds: Vec<PathBuf> = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        seeds.push(cwd);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            seeds.push(dir.to_path_buf());
        }
    }
    seeds.push(PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    for seed in seeds {
        let mut cur = Some(seed.as_path());
        while let Some(dir) = cur {
            let candidate = dir.join("whatsapp_message_classifier").join("data").join("whatsapp.db");
            if candidate.exists() || dir.join("whatsapp_message_classifier").is_dir() {
                return candidate;
            }
            cur = dir.parent();
        }
    }
    PathBuf::from("whatsapp_message_classifier").join("data").join("whatsapp.db")
}

fn prefs_path() -> PathBuf {
    crate::platform::config_dir().join("waha.json")
}

fn load_prefs() -> WahaPrefs {
    std::fs::read(prefs_path())
        .ok()
        .and_then(|b| serde_json::from_slice::<WahaPrefs>(&b).ok())
        .unwrap_or_default()
        .cleaned()
}

fn save_prefs(prefs: &WahaPrefs) -> Result<(), String> {
    let path = prefs_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let bytes = serde_json::to_vec_pretty(&prefs.clone().cleaned()).map_err(|e| e.to_string())?;
    std::fs::write(path, bytes).map_err(|e| e.to_string())
}

pub fn is_valid_session(session: &str) -> bool {
    !session.is_empty()
        && session.len() <= 64
        && session
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

pub fn is_loopback_host(host: &str) -> bool {
    let h = host.trim().to_ascii_lowercase();
    h == "localhost" || h == "127.0.0.1" || h == "[::1]" || h == "::1"
}

/// Enforces secure transport: loopback may use http://, non-loopback requires https://
/// unless allow_remote_http is explicitly enabled.
pub fn validate_waha_url(raw: &str, allow_remote_http: bool) -> Result<(String, bool), String> {
    let url = raw.trim().trim_end_matches('/').to_string();
    let parsed = reqwest::Url::parse(&url).map_err(|_| "Invalid WAHA URL".to_string())?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return Err("WAHA URL must start with http:// or https://".into());
    }
    let host = parsed
        .host_str()
        .ok_or_else(|| "WAHA URL must include a host".to_string())?;
    let is_local = is_loopback_host(host);
    if scheme == "http" && !is_local && !allow_remote_http {
        return Err(
            "Insecure remote http:// blocked. Use localhost/127.0.0.1, switch to https://, or allow remote HTTP explicitly."
                .into(),
        );
    }
    Ok((url, is_local))
}

fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(Duration::from_secs(10))
        .build()
        .map_err(|e| e.to_string())
}

fn mask_key(key: &str) -> String {
    let chars: Vec<char> = key.chars().collect();
    if chars.len() <= 8 {
        return "••••••••".into();
    }
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("••••••••{tail}")
}

pub fn encode_base64(bytes: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity((bytes.len() + 2) / 3 * 4);
    for chunk in bytes.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let triple = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((triple >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((triple >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((triple >> 6) & 0x3F) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(triple & 0x3F) as usize] as char
        } else {
            '='
        });
    }
    out
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WahaState {
    pub url: String,
    pub session: String,
    pub compose_dir: String,
    pub allow_remote_http: bool,
    pub is_local_url: bool,
    pub scopes: WahaScopes,
    pub webhook_url: String,
    pub classifier_url: String,
    pub db_path: String,
    pub effective_db_path: String,
    pub has_admin_key: bool,
    pub has_mcp_key: bool,
    pub masked_mcp_key: Option<String>,
    pub container_reachable: bool,
    pub unauthorized: bool,
    /// STOPPED | STARTING | SCAN_QR_CODE | WORKING | FAILED | NONE | UNREACHABLE
    pub session_status: String,
    pub me: Option<String>,
    pub qr_data_url: Option<String>,
    pub mcp_app_id: Option<String>,
    pub mcp_app_enabled: bool,
    pub error: Option<String>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveWahaConfig {
    pub url: String,
    pub session: String,
    #[serde(default)]
    pub compose_dir: String,
    #[serde(default)]
    pub allow_remote_http: bool,
    #[serde(default)]
    pub scopes: WahaScopes,
    /// None keeps stored key; Some("") removes it; Some(nonempty) stores it.
    #[serde(default)]
    pub admin_api_key: Option<String>,
    #[serde(default)]
    pub webhook_url: Option<String>,
    #[serde(default)]
    pub classifier_url: Option<String>,
    #[serde(default)]
    pub db_path: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WahaPipelineStatus {
    pub classifier_reachable: bool,
    pub classifier_url: String,
    pub classifier_detail: String,
    pub db_exists: bool,
    pub db_path: String,
    pub total_messages: i64,
    pub unread_messages: i64,
    pub waha_reachable: bool,
    pub mcp_reachable: bool,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WahaMcpTestResult {
    pub ok: bool,
    pub server_name: Option<String>,
    pub server_version: Option<String>,
    pub detail: String,
}

async fn fetch_qr_data_url(
    http: &reqwest::Client,
    base_url: &str,
    session: &str,
    admin_key: &str,
) -> Option<String> {
    let qr_url = format!("{base_url}/api/{session}/auth/qr?format=image");
    let resp = http
        .get(&qr_url)
        .header("X-Api-Key", admin_key)
        .header("Accept", "image/png, application/json")
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_ascii_lowercase();
    let bytes = resp.bytes().await.ok()?;
    if content_type.contains("image/") || bytes.starts_with(b"\x89PNG") {
        let mime = if content_type.contains("image/jpeg") {
            "image/jpeg"
        } else {
            "image/png"
        };
        return Some(format!("data:{mime};base64,{}", encode_base64(&bytes)));
    }
    // Fallback if WAHA returned JSON { data, mimetype }
    if let Ok(json) = serde_json::from_slice::<serde_json::Value>(&bytes) {
        if let Some(data) = json.get("data").and_then(|v| v.as_str()) {
            let mime = json
                .get("mimetype")
                .and_then(|v| v.as_str())
                .unwrap_or("image/png");
            if data.starts_with("data:") {
                return Some(data.to_string());
            }
            return Some(format!("data:{mime};base64,{data}"));
        }
    }
    None
}

async fn collect_state(prefs: &WahaPrefs) -> WahaState {
    let admin_key = secrets::get_internal(ADMIN_KEY_ID);
    let mcp_key = secrets::get_internal(MCP_KEY_ID);
    let validated = validate_waha_url(&prefs.url, prefs.allow_remote_http);
    let (base_url, is_local_url, url_err) = match validated {
        Ok((u, local)) => (u, local, None),
        Err(e) => (prefs.url.clone(), false, Some(e)),
    };

    let mut state = WahaState {
        url: prefs.url.clone(),
        session: prefs.session.clone(),
        compose_dir: prefs.compose_dir.clone(),
        allow_remote_http: prefs.allow_remote_http,
        is_local_url,
        scopes: prefs.scopes.clone(),
        webhook_url: prefs.webhook_url.clone(),
        classifier_url: prefs.classifier_url.clone(),
        db_path: prefs.db_path.clone(),
        effective_db_path: effective_db_path(prefs).to_string_lossy().to_string(),
        has_admin_key: admin_key.is_some(),
        has_mcp_key: mcp_key.is_some(),
        masked_mcp_key: mcp_key.as_deref().map(mask_key),
        container_reachable: false,
        unauthorized: false,
        session_status: "UNREACHABLE".into(),
        me: None,
        qr_data_url: None,
        mcp_app_id: None,
        mcp_app_enabled: false,
        error: url_err,
    };

    if state.error.is_some() {
        return state;
    }

    let Some(key) = admin_key else {
        state.session_status = "NONE".into();
        return state;
    };

    let Ok(http) = client() else {
        state.error = Some("Failed to initialize HTTP client".into());
        return state;
    };

    let sessions_resp = http
        .get(format!("{base_url}/api/sessions?all=true"))
        .header("X-Api-Key", &key)
        .send()
        .await;

    let resp = match sessions_resp {
        Ok(r) => r,
        Err(e) => {
            state.error = Some(format!("Container unreachable: {e}"));
            return state;
        }
    };

    state.container_reachable = true;
    if resp.status() == reqwest::StatusCode::UNAUTHORIZED
        || resp.status() == reqwest::StatusCode::FORBIDDEN
    {
        state.unauthorized = true;
        state.session_status = "UNAUTHORIZED".into();
        state.error = Some("WAHA rejected the Admin API Key (401/403)".into());
        return state;
    }
    if !resp.status().is_success() {
        state.error = Some(format!("WAHA returned HTTP {}", resp.status().as_u16()));
        return state;
    }

    let sessions: Vec<serde_json::Value> = resp.json().await.unwrap_or_default();
    if let Some(sess) = sessions
        .iter()
        .find(|s| s.get("name").and_then(|v| v.as_str()) == Some(prefs.session.as_str()))
    {
        state.session_status = sess
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("STOPPED")
            .to_string();
        if let Some(me) = sess.get("me") {
            let id = me.get("id").and_then(|v| v.as_str()).unwrap_or("");
            let push = me.get("pushName").and_then(|v| v.as_str()).unwrap_or("");
            if !id.is_empty() || !push.is_empty() {
                state.me = Some(if !push.is_empty() && !id.is_empty() {
                    format!("{push} ({id})")
                } else if !id.is_empty() {
                    id.to_string()
                } else {
                    push.to_string()
                });
            }
        }
    } else {
        state.session_status = "NONE".into();
    }

    if state.session_status == "SCAN_QR_CODE" {
        state.qr_data_url = fetch_qr_data_url(&http, &base_url, &prefs.session, &key).await;
    }

    if let Ok(apps_resp) = http
        .get(format!("{base_url}/api/apps?session={}", prefs.session))
        .header("X-Api-Key", &key)
        .send()
        .await
    {
        if apps_resp.status().is_success() {
            let apps: Vec<serde_json::Value> = apps_resp.json().await.unwrap_or_default();
            if let Some(mcp_app) = apps
                .iter()
                .find(|a| a.get("app").and_then(|v| v.as_str()) == Some("mcp"))
            {
                state.mcp_app_id = mcp_app
                    .get("id")
                    .and_then(|v| v.as_str())
                    .map(|s| s.to_string());
                state.mcp_app_enabled = mcp_app
                    .get("enabled")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if let Some(actions) = mcp_app.get("config").and_then(|c| c.get("actions")) {
                    state.scopes = WahaScopes {
                        read: actions.get("read").and_then(|v| v.as_bool()).unwrap_or(false),
                        send: actions.get("send").and_then(|v| v.as_bool()).unwrap_or(false),
                        control: actions.get("control").and_then(|v| v.as_bool()).unwrap_or(false),
                        setting: actions.get("setting").and_then(|v| v.as_bool()).unwrap_or(false),
                        app: actions.get("app").and_then(|v| v.as_bool()).unwrap_or(false),
                        delete: actions.get("delete").and_then(|v| v.as_bool()).unwrap_or(false),
                    };
                }
            }
        }
    }

    state
}

#[tauri::command]
pub async fn waha_get_state() -> WahaState {
    let prefs = load_prefs();
    collect_state(&prefs).await
}

#[tauri::command]
pub async fn waha_save_config(config: SaveWahaConfig) -> Result<WahaState, String> {
    let prev = load_prefs();
    let session = config.session.trim().to_string();
    if !is_valid_session(&session) {
        return Err("Session name must be 1–64 letters, digits, '-' or '_'".into());
    }
    let (clean_url, _) = validate_waha_url(&config.url, config.allow_remote_http)?;
    let webhook_url = config.webhook_url.unwrap_or(prev.webhook_url);
    let classifier_url = config.classifier_url.unwrap_or(prev.classifier_url);
    let db_path = config.db_path.unwrap_or(prev.db_path);
    let prefs = WahaPrefs {
        url: clean_url,
        session,
        compose_dir: config.compose_dir.trim().to_string(),
        allow_remote_http: config.allow_remote_http,
        scopes: config.scopes,
        webhook_url,
        classifier_url,
        db_path,
    }
    .cleaned();
    save_prefs(&prefs)?;
    if let Some(key) = config.admin_api_key {
        secrets::set_internal(ADMIN_KEY_ID, key.trim())?;
    }
    Ok(collect_state(&prefs).await)
}

#[tauri::command]
pub async fn waha_start_session() -> Result<WahaState, String> {
    let prefs = load_prefs();
    let (base_url, _) = validate_waha_url(&prefs.url, prefs.allow_remote_http)?;
    let admin_key = secrets::get_internal(ADMIN_KEY_ID)
        .ok_or_else(|| "Save your Admin WAHA_API_KEY first".to_string())?;
    let http = client()?;

    // Try starting existing session first; if 404, create + start it.
    let start_url = format!("{base_url}/api/sessions/{}/start", prefs.session);
    let resp = http
        .post(&start_url)
        .header("X-Api-Key", &admin_key)
        .send()
        .await
        .map_err(|e| format!("Failed to reach WAHA: {e}"))?;

    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        let mut create_body = serde_json::json!({
            "name": prefs.session,
            "start": true,
        });
        if !prefs.webhook_url.trim().is_empty() {
            create_body["config"] = serde_json::json!({
                "webhooks": [{
                    "url": prefs.webhook_url.trim(),
                    "events": ["message"],
                }]
            });
        }
        let created = http
            .post(format!("{base_url}/api/sessions"))
            .header("X-Api-Key", &admin_key)
            .json(&create_body)
            .send()
            .await
            .map_err(|e| format!("Failed to create WAHA session: {e}"))?;
        if !created.status().is_success() {
            let status = created.status().as_u16();
            let text = created.text().await.unwrap_or_default();
            return Err(format!("WAHA create session failed ({status}): {text}"));
        }
    } else if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("WAHA start session failed ({status}): {text}"));
    }

    tokio::time::sleep(Duration::from_millis(800)).await;
    Ok(collect_state(&prefs).await)
}

#[tauri::command]
pub async fn waha_stop_session(logout: Option<bool>) -> Result<WahaState, String> {
    let prefs = load_prefs();
    let (base_url, _) = validate_waha_url(&prefs.url, prefs.allow_remote_http)?;
    let admin_key = secrets::get_internal(ADMIN_KEY_ID)
        .ok_or_else(|| "Admin WAHA_API_KEY is not set".to_string())?;
    let http = client()?;
    let action = if logout.unwrap_or(false) { "logout" } else { "stop" };
    let resp = http
        .post(format!("{base_url}/api/sessions/{}/{action}", prefs.session))
        .header("X-Api-Key", &admin_key)
        .send()
        .await
        .map_err(|e| format!("Failed to reach WAHA: {e}"))?;
    if !resp.status().is_success() && resp.status() != reqwest::StatusCode::NOT_FOUND {
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("WAHA {action} failed ({status}): {text}"));
    }
    Ok(collect_state(&prefs).await)
}

#[tauri::command]
pub async fn waha_provision_mcp_app(scopes: WahaScopes) -> Result<WahaState, String> {
    let mut prefs = load_prefs();
    prefs.scopes = scopes.clone();
    save_prefs(&prefs)?;

    let (base_url, _) = validate_waha_url(&prefs.url, prefs.allow_remote_http)?;
    let admin_key = secrets::get_internal(ADMIN_KEY_ID)
        .ok_or_else(|| "Save your Admin WAHA_API_KEY first".to_string())?;
    let http = client()?;
    let app_id = format!("app_mcp_{}", prefs.session);

    let body = serde_json::json!({
        "enabled": true,
        "id": app_id,
        "session": prefs.session,
        "app": "mcp",
        "config": {
            "actions": {
                "read": scopes.read,
                "send": scopes.send,
                "control": scopes.control,
                "setting": scopes.setting,
                "app": scopes.app,
                "delete": scopes.delete,
            }
        }
    });

    // Check if app exists; if so update via PUT, else POST.
    let existing = http
        .get(format!("{base_url}/api/apps?session={}", prefs.session))
        .header("X-Api-Key", &admin_key)
        .send()
        .await
        .ok();
    let mut exists = false;
    if let Some(r) = existing {
        if r.status().is_success() {
            let apps: Vec<serde_json::Value> = r.json().await.unwrap_or_default();
            exists = apps
                .iter()
                .any(|a| a.get("id").and_then(|v| v.as_str()) == Some(app_id.as_str()));
        }
    }

    let resp = if exists {
        http.put(format!("{base_url}/api/apps/{app_id}"))
            .header("X-Api-Key", &admin_key)
            .json(&body)
            .send()
            .await
    } else {
        http.post(format!("{base_url}/api/apps"))
            .header("X-Api-Key", &admin_key)
            .json(&body)
            .send()
            .await
    }
    .map_err(|e| format!("Failed to reach WAHA: {e}"))?;

    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("Failed to configure MCP app ({status}): {text}"));
    }

    if let Ok(json) = resp.json::<serde_json::Value>().await {
        if let Some(key) = json
            .get("config")
            .and_then(|c| c.get("key"))
            .and_then(|v| v.as_str())
        {
            if !key.is_empty() && !key.contains('*') {
                secrets::set_internal(MCP_KEY_ID, key)?;
            }
        }
    }

    Ok(collect_state(&prefs).await)
}

#[tauri::command]
pub async fn waha_revoke_mcp_app() -> Result<WahaState, String> {
    let prefs = load_prefs();
    let (base_url, _) = validate_waha_url(&prefs.url, prefs.allow_remote_http)?;
    if let Some(admin_key) = secrets::get_internal(ADMIN_KEY_ID) {
        let http = client()?;
        let app_id = format!("app_mcp_{}", prefs.session);
        let _ = http
            .delete(format!("{base_url}/api/apps/{app_id}"))
            .header("X-Api-Key", &admin_key)
            .send()
            .await;
    }
    secrets::set_internal(MCP_KEY_ID, "")?;
    Ok(collect_state(&prefs).await)
}

#[tauri::command]
pub async fn waha_test_mcp() -> Result<WahaMcpTestResult, String> {
    let prefs = load_prefs();
    let (base_url, _) = validate_waha_url(&prefs.url, prefs.allow_remote_http)?;
    let key = secrets::get_internal(MCP_KEY_ID)
        .or_else(|| secrets::get_internal(ADMIN_KEY_ID))
        .ok_or_else(|| "No MCP App key or Admin API key saved yet".to_string())?;
    let http = client()?;
    let body = serde_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": { "name": "coucou", "version": "1.0" }
        }
    });
    let resp = http
        .post(format!("{base_url}/mcp"))
        .header("X-Api-Key", &key)
        .header("Accept", "application/json, text/event-stream")
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("MCP request failed: {e}"))?;

    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Ok(WahaMcpTestResult {
            ok: false,
            server_name: None,
            server_version: None,
            detail: format!("HTTP {}: {text}", status.as_u16()),
        });
    }

    let json_line = text
        .lines()
        .find_map(|l| l.strip_prefix("data: "))
        .unwrap_or(&text);
    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(json_line) {
        let info = parsed.get("result").and_then(|r| r.get("serverInfo"));
        let name = info
            .and_then(|i| i.get("name"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        let version = info
            .and_then(|i| i.get("version"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());
        return Ok(WahaMcpTestResult {
            ok: true,
            server_name: name.clone(),
            server_version: version.clone(),
            detail: format!(
                "Connected to {} ({})",
                name.unwrap_or_else(|| "MCP".into()),
                version.unwrap_or_else(|| "ok".into())
            ),
        });
    }

    Ok(WahaMcpTestResult {
        ok: true,
        server_name: None,
        server_version: None,
        detail: "MCP endpoint responded (200 OK)".into(),
    })
}

#[tauri::command]
pub async fn waha_get_mcp_client_config() -> Result<String, String> {
    let prefs = load_prefs();
    let (base_url, _) = validate_waha_url(&prefs.url, prefs.allow_remote_http)?;
    let key = secrets::get_internal(MCP_KEY_ID)
        .ok_or_else(|| "Create a scoped MCP App first to get its scoped key".to_string())?;
    let config = serde_json::json!({
        "mcpServers": {
            "whatsapp": {
                "command": "npx",
                "args": [
                    "mcp-remote",
                    format!("{base_url}/mcp"),
                    "--header",
                    format!("X-Api-Key:{key}")
                ]
            }
        }
    });
    serde_json::to_string_pretty(&config).map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn waha_docker_compose_up(compose_dir: String) -> Result<WahaState, String> {
    let dir = compose_dir.trim();
    if dir.is_empty() {
        return Err("Enter the folder containing docker-compose.yml first".into());
    }
    let path = std::path::Path::new(dir);
    if !path.join("docker-compose.yml").is_file() && !path.join("compose.yaml").is_file() {
        return Err("No docker-compose.yml or compose.yaml found in that folder".into());
    }

    let mut prefs = load_prefs();
    prefs.compose_dir = dir.to_string();
    save_prefs(&prefs)?;

    let out = tokio::process::Command::new("docker")
        .args(["compose", "up", "-d"])
        .current_dir(path)
        .output()
        .await
        .map_err(|e| format!("Could not run docker compose: {e}"))?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("docker compose up -d failed: {}", stderr.trim()));
    }

    tokio::time::sleep(Duration::from_secs(3)).await;
    Ok(collect_state(&prefs).await)
}

#[tauri::command]
pub async fn waha_docker_compose_down(compose_dir: String) -> Result<WahaState, String> {
    let dir = compose_dir.trim();
    let prefs = load_prefs();
    let target = if dir.is_empty() { prefs.compose_dir.trim() } else { dir };
    if target.is_empty() {
        return Err("Enter the folder containing docker-compose.yml first".into());
    }
    let path = std::path::Path::new(target);
    if !path.join("docker-compose.yml").is_file() && !path.join("compose.yaml").is_file() {
        return Err("No docker-compose.yml or compose.yaml found in that folder".into());
    }

    let out = tokio::process::Command::new("docker")
        .args(["compose", "down"])
        .current_dir(path)
        .output()
        .await
        .map_err(|e| format!("Could not run docker compose down: {e}"))?;

    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("docker compose down failed: {}", stderr.trim()));
    }

    Ok(collect_state(&prefs).await)
}

#[tauri::command]
pub async fn waha_request_pairing_code(phone_number: String) -> Result<String, String> {
    let digits: String = phone_number.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() < 8 {
        return Err("Enter your full phone number with country code (digits only, e.g. 919876543210)".into());
    }
    let prefs = load_prefs();
    let (base_url, _) = validate_waha_url(&prefs.url, prefs.allow_remote_http)?;
    let admin_key = secrets::get_internal(ADMIN_KEY_ID)
        .ok_or_else(|| "Save your Admin WAHA_API_KEY first".to_string())?;
    let http = client()?;
    let url = format!("{base_url}/api/{}/auth/request-code", prefs.session);
    let resp = http
        .post(&url)
        .header("X-Api-Key", &admin_key)
        .json(&serde_json::json!({ "phoneNumber": digits }))
        .send()
        .await
        .map_err(|e| format!("Failed to reach WAHA: {e}"))?;
    let status = resp.status();
    let text = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("Pairing code request failed ({}): {text}", status.as_u16()));
    }
    let json: serde_json::Value = serde_json::from_str(&text)
        .map_err(|_| format!("Unexpected WAHA response: {text}"))?;
    json.get("code")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| format!("No pairing code in response: {text}"))
}

#[tauri::command]
pub async fn waha_remove_session() -> Result<WahaState, String> {
    let prefs = load_prefs();
    let (base_url, _) = validate_waha_url(&prefs.url, prefs.allow_remote_http)?;
    let admin_key = secrets::get_internal(ADMIN_KEY_ID)
        .ok_or_else(|| "Save your Admin WAHA_API_KEY first".to_string())?;
    let http = client()?;
    let resp = http
        .delete(format!("{base_url}/api/sessions/{}", prefs.session))
        .header("X-Api-Key", &admin_key)
        .send()
        .await
        .map_err(|e| format!("Failed to reach WAHA: {e}"))?;
    if !resp.status().is_success() && resp.status().as_u16() != 404 {
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("Remove session failed ({status}): {text}"));
    }
    Ok(collect_state(&prefs).await)
}

static WEBHOOK_PID: std::sync::Mutex<Option<u32>> = std::sync::Mutex::new(None);

#[tauri::command]
pub async fn waha_webhook_start(compose_dir: String) -> Result<WahaPipelineStatus, String> {
    let prefs = load_prefs();
    let dir = if compose_dir.trim().is_empty() {
        prefs.compose_dir.trim()
    } else {
        compose_dir.trim()
    };
    let script = std::path::Path::new(dir).join("start-webhook.ps1");
    if !script.is_file() {
        return Err(format!("start-webhook.ps1 not found at {}", script.display()));
    }
    let mut cmd = std::process::Command::new("powershell");
    cmd.args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File", &script.to_string_lossy()])
        .current_dir(dir);
    crate::platform::no_console(&mut cmd);
    let child = cmd
        .spawn()
        .map_err(|e| format!("Failed to start webhook server: {e}"))?;
    *WEBHOOK_PID.lock().unwrap() = Some(child.id());
    tokio::time::sleep(Duration::from_millis(1200)).await;
    Ok(waha_pipeline_status().await)
}

#[tauri::command]
pub async fn waha_webhook_stop() -> Result<WahaPipelineStatus, String> {
    if let Some(pid) = WEBHOOK_PID.lock().unwrap().take() {
        #[cfg(windows)]
        {
            let mut cmd = std::process::Command::new("taskkill");
            cmd.args(["/PID", &pid.to_string(), "/T", "/F"]);
            crate::platform::no_console(&mut cmd);
            let _ = cmd.output();
        }
        #[cfg(not(windows))]
        {
            let _ = std::process::Command::new("kill")
                .args(["-TERM", &pid.to_string()])
                .output();
        }
    }
    tokio::time::sleep(Duration::from_millis(400)).await;
    Ok(waha_pipeline_status().await)
}

#[tauri::command]
pub async fn waha_sync_webhook() -> Result<String, String> {
    let prefs = load_prefs();
    let (base_url, _) = validate_waha_url(&prefs.url, prefs.allow_remote_http)?;
    let admin_key = secrets::get_internal(ADMIN_KEY_ID)
        .ok_or_else(|| "Save your Admin WAHA_API_KEY first".to_string())?;
    let hook = prefs.webhook_url.trim();
    if hook.is_empty() {
        return Err("Webhook URL cannot be empty".into());
    }
    let http = client()?;
    let body = serde_json::json!({
        "config": {
            "webhooks": [{
                "url": hook,
                "events": ["message"],
            }]
        }
    });
    let resp = http
        .put(format!("{base_url}/api/sessions/{}", prefs.session))
        .header("X-Api-Key", &admin_key)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Failed to reach WAHA: {e}"))?;
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let text = resp.text().await.unwrap_or_default();
        return Err(format!("WAHA session webhook update failed ({status}): {text}"));
    }
    Ok(format!("Synced session '{}' webhook -> {hook}", prefs.session))
}

#[tauri::command]
pub async fn waha_pipeline_status() -> WahaPipelineStatus {
    let prefs = load_prefs();
    let db_path = effective_db_path(&prefs);
    let db_exists = db_path.is_file();
    let (total_messages, unread_messages) = if db_exists {
        waha_db::query_dashboard(&db_path, Some("all"), false, None, 1)
            .map(|snap| (snap.stats.total_messages, snap.stats.unread_messages))
            .unwrap_or((0, 0))
    } else {
        (0, 0)
    };

    let mut classifier_reachable = false;
    let mut classifier_detail = "Offline".to_string();
    if let Ok(http) = client() {
        let health_url = format!("{}/health", prefs.classifier_url);
        match http.get(&health_url).send().await {
            Ok(resp) if resp.status().is_success() => {
                classifier_reachable = true;
                classifier_detail = "Online".to_string();
            }
            Ok(resp) => {
                classifier_detail = format!("HTTP {}", resp.status().as_u16());
            }
            Err(e) => {
                classifier_detail = format!("Unreachable ({e})");
            }
        }
    }

    let state = collect_state(&prefs).await;
    let mcp_reachable = if state.container_reachable && (state.has_mcp_key || state.has_admin_key) {
        waha_test_mcp().await.map(|r| r.ok).unwrap_or(false)
    } else {
        false
    };

    WahaPipelineStatus {
        classifier_reachable,
        classifier_url: prefs.classifier_url,
        classifier_detail,
        db_exists,
        db_path: db_path.to_string_lossy().to_string(),
        total_messages,
        unread_messages,
        waha_reachable: state.container_reachable,
        mcp_reachable,
    }
}

#[tauri::command]
pub async fn waha_send_test_webhook(
    app: AppHandle,
    sender: Option<String>,
    text: Option<String>,
) -> Result<serde_json::Value, String> {
    let prefs = load_prefs();
    let http = client()?;
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let sender_name = sender
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Test Contact");
    let body_text = text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("URGENT: Please review the quarterly contract before 5pm today.");
    let payload = serde_json::json!({
        "id": format!("evt_test_{now_ms}"),
        "session": prefs.session,
        "event": "message",
        "payload": {
            "id": format!("false_15550109999@c.us_TEST_{now_ms}"),
            "timestamp": now_ms / 1000,
            "from": "15550109999@c.us",
            "chatId": "15550109999@c.us",
            "body": body_text,
            "fromMe": false,
            "isStatus": false,
            "hasMedia": false,
            "_data": {
                "notifyName": sender_name
            }
        }
    });
    let resp = http
        .post(format!("{}/webhook/waha", prefs.classifier_url))
        .json(&payload)
        .send()
        .await
        .map_err(|e| format!("Could not reach classifier at {}: {e}", prefs.classifier_url))?;
    let status = resp.status();
    let json: serde_json::Value = resp
        .json()
        .await
        .map_err(|e| format!("Invalid classifier response: {e}"))?;
    if !status.is_success() {
        return Err(format!("Classifier returned {}: {json}", status.as_u16()));
    }
    let _ = app.emit("waha-db-updated", ());
    Ok(json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_local_and_https_urls() {
        assert_eq!(
            validate_waha_url("http://127.0.0.1:3000/", false).unwrap(),
            ("http://127.0.0.1:3000".into(), true)
        );
        assert_eq!(
            validate_waha_url("http://localhost:3000", false).unwrap(),
            ("http://localhost:3000".into(), true)
        );
        assert_eq!(
            validate_waha_url("https://waha.internal.lan", false).unwrap(),
            ("https://waha.internal.lan".into(), false)
        );
        assert!(validate_waha_url("http://192.168.1.50:3000", false).is_err());
        assert!(validate_waha_url("http://192.168.1.50:3000", true).is_ok());
        assert!(validate_waha_url("ftp://127.0.0.1:3000", false).is_err());
    }

    #[test]
    fn validates_session_names() {
        assert!(is_valid_session("default"));
        assert!(is_valid_session("work_1-test"));
        assert!(!is_valid_session(""));
        assert!(!is_valid_session("../etc"));
        assert!(!is_valid_session("a/b"));
    }

    #[test]
    fn encodes_base64() {
        assert_eq!(encode_base64(b"hello"), "aGVsbG8=");
        assert_eq!(encode_base64(b"waha"), "d2FoYQ==");
    }
}
