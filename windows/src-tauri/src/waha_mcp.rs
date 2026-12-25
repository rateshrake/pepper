// WAHA Streamable HTTP MCP client + REST fallback for controlling WhatsApp
// (listing chats, reading messages, sending messages, marking chats as read).

use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter};

use crate::waha;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpTool {
    pub name: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub input_schema: Value,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WahaChatSummary {
    pub id: String,
    pub name: String,
    pub unread_count: i64,
    pub last_message: Option<String>,
    pub timestamp: Option<i64>,
    pub is_group: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WahaChatMessage {
    pub id: String,
    pub from: String,
    pub chat_id: String,
    pub body: String,
    pub from_me: bool,
    pub timestamp: i64,
    pub sender_name: Option<String>,
}

pub fn normalize_chat_id(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.contains('@') {
        return trimmed.to_string();
    }
    let digits: String = trimmed.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        trimmed.to_string()
    } else {
        format!("{digits}@c.us")
    }
}

pub fn parse_sse_or_json(body: &str) -> Result<Value, String> {
    let trimmed = body.trim();
    if trimmed.is_empty() {
        return Err("Empty response body".into());
    }
    if let Ok(v) = serde_json::from_str::<Value>(trimmed) {
        return Ok(v);
    }
    let mut last_parsed: Option<Value> = None;
    let mut data_buf = String::new();
    for line in trimmed.lines() {
        let line = line.trim_end_matches('\r');
        if let Some(rest) = line.strip_prefix("data:") {
            let chunk = rest.trim_start();
            if chunk == "[DONE]" {
                continue;
            }
            if !data_buf.is_empty() {
                data_buf.push('\n');
            }
            data_buf.push_str(chunk);
            if let Ok(v) = serde_json::from_str::<Value>(&data_buf) {
                last_parsed = Some(v);
                data_buf.clear();
            }
        } else if line.is_empty() && !data_buf.is_empty() {
            if let Ok(v) = serde_json::from_str::<Value>(&data_buf) {
                last_parsed = Some(v);
            }
            data_buf.clear();
        }
    }
    if !data_buf.is_empty() {
        if let Ok(v) = serde_json::from_str::<Value>(&data_buf) {
            last_parsed = Some(v);
        }
    }
    last_parsed.ok_or_else(|| format!("Could not parse MCP JSON/SSE response: {trimmed}"))
}

fn extract_tool_result(rpc_json: &Value) -> Result<Value, String> {
    if let Some(err) = rpc_json.get("error") {
        let msg = err
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or("MCP JSON-RPC error");
        return Err(msg.to_string());
    }
    let result = rpc_json
        .get("result")
        .cloned()
        .ok_or_else(|| "MCP response missing result".to_string())?;
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        let text = result
            .get("content")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|i| i.get("text").and_then(Value::as_str))
                    .collect::<Vec<_>>()
                    .join("\n")
            })
            .unwrap_or_else(|| result.to_string());
        return Err(text);
    }
    if let Some(structured) = result.get("structuredContent") {
        return Ok(structured.clone());
    }
    if let Some(arr) = result.get("content").and_then(Value::as_array) {
        let texts: Vec<&str> = arr
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect();
        if texts.len() == 1 {
            if let Ok(parsed) = serde_json::from_str::<Value>(texts[0]) {
                return Ok(parsed);
            }
            return Ok(Value::String(texts[0].to_string()));
        }
        if !texts.is_empty() {
            return Ok(Value::String(texts.join("\n")));
        }
    }
    Ok(result)
}

pub struct WahaMcpClient {
    http: reqwest::Client,
    mcp_url: String,
    api_key: String,
    session_id: Option<String>,
    next_id: u64,
}

impl WahaMcpClient {
    pub fn connect_from_prefs(timeout: Duration) -> Result<(Self, waha::WahaPrefs), String> {
        let prefs = waha::load_prefs_public();
        let base_url = waha::effective_base_url(&prefs)?;
        let api_key = waha::get_mcp_key()
            .or_else(waha::get_admin_key)
            .ok_or_else(|| "No WAHA MCP App key or Admin API key saved".to_string())?;
        let http = reqwest::Client::builder()
            .timeout(timeout)
            .build()
            .map_err(|e| e.to_string())?;
        Ok((
            Self {
                http,
                mcp_url: format!("{base_url}/mcp"),
                api_key,
                session_id: None,
                next_id: 1,
            },
            prefs,
        ))
    }

    async fn post_rpc(&mut self, body: Value) -> Result<Value, String> {
        let mut req = self
            .http
            .post(&self.mcp_url)
            .header("X-Api-Key", &self.api_key)
            .header("Accept", "application/json, text/event-stream")
            .header("Content-Type", "application/json")
            .json(&body);
        if let Some(sid) = &self.session_id {
            req = req.header("Mcp-Session-Id", sid);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("WAHA MCP unreachable: {e}"))?;
        if let Some(sid) = resp
            .headers()
            .get("mcp-session-id")
            .and_then(|v| v.to_str().ok())
        {
            if !sid.trim().is_empty() {
                self.session_id = Some(sid.trim().to_string());
            }
        }
        let status = resp.status();
        let text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(format!("WAHA MCP HTTP {}: {text}", status.as_u16()));
        }
        if text.trim().is_empty() {
            return Ok(Value::Null);
        }
        parse_sse_or_json(&text)
    }

    pub async fn initialize(&mut self) -> Result<(), String> {
        let id = self.next_id;
        self.next_id += 1;
        let init_body = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "capabilities": {},
                "clientInfo": { "name": "pepper-coucou", "version": "1.0.0" }
            }
        });
        let init_resp = self.post_rpc(init_body).await?;
        if let Some(err) = init_resp.get("error") {
            return Err(format!("MCP initialize failed: {err}"));
        }
        let _ = self
            .post_rpc(json!({
                "jsonrpc": "2.0",
                "method": "notifications/initialized"
            }))
            .await;
        Ok(())
    }

    pub async fn list_tools(&mut self) -> Result<Vec<McpTool>, String> {
        if self.session_id.is_none() {
            self.initialize().await?;
        }
        let id = self.next_id;
        self.next_id += 1;
        let resp = self
            .post_rpc(json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/list",
                "params": {}
            }))
            .await?;
        if let Some(err) = resp.get("error") {
            return Err(format!("MCP tools/list failed: {err}"));
        }
        let tools_val = resp
            .pointer("/result/tools")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        let mut out = Vec::with_capacity(tools_val.len());
        for t in tools_val {
            if let Some(name) = t.get("name").and_then(Value::as_str) {
                out.push(McpTool {
                    name: name.to_string(),
                    description: t
                        .get("description")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string(),
                    input_schema: t
                        .get("inputSchema")
                        .cloned()
                        .unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
                });
            }
        }
        Ok(out)
    }

    pub async fn call_tool(&mut self, name: &str, arguments: Value) -> Result<Value, String> {
        if self.session_id.is_none() {
            self.initialize().await?;
        }
        let id = self.next_id;
        self.next_id += 1;
        let resp = self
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
        extract_tool_result(&resp)
    }
}

fn rest_client(timeout: Duration) -> Result<(reqwest::Client, String, String, String), String> {
    let prefs = waha::load_prefs_public();
    let base_url = waha::effective_base_url(&prefs)?;
    let key = waha::get_admin_key()
        .or_else(waha::get_mcp_key)
        .ok_or_else(|| "Save your WAHA API Key in Settings → WhatsApp first".to_string())?;
    let http = reqwest::Client::builder()
        .timeout(timeout)
        .build()
        .map_err(|e| e.to_string())?;
    Ok((http, base_url, prefs.session, key))
}

fn pick_mcp_tool<'a>(tools: &'a [McpTool], candidates: &[&str], contains_all: &[&str]) -> Option<&'a str> {
    for exact in candidates {
        if let Some(t) = tools.iter().find(|t| t.name.eq_ignore_ascii_case(exact)) {
            return Some(&t.name);
        }
    }
    if !contains_all.is_empty() {
        if let Some(t) = tools.iter().find(|t| {
            let lower = t.name.to_ascii_lowercase();
            contains_all.iter().all(|kw| lower.contains(kw))
        }) {
            return Some(&t.name);
        }
    }
    None
}

pub async fn list_tools_with_timeout(timeout: Duration) -> Result<Vec<McpTool>, String> {
    let (mut client, _) = WahaMcpClient::connect_from_prefs(timeout)?;
    client.list_tools().await
}

pub async fn send_text(
    chat_id: &str,
    text: &str,
    reply_to: Option<&str>,
) -> Result<Value, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("Message text cannot be empty".into());
    }
    let normalized_chat = normalize_chat_id(chat_id);
    let prefs = waha::load_prefs_public();

    // Try WAHA MCP first when configured
    if let Ok((mut mcp, _)) = WahaMcpClient::connect_from_prefs(Duration::from_secs(8)) {
        if let Ok(tools) = mcp.list_tools().await {
            if let Some(tool_name) = pick_mcp_tool(
                &tools,
                &["send_text", "sendText", "messages_send_text", "waha_send_message"],
                &["send", "text"],
            ) {
                let mut args = json!({
                    "session": prefs.session,
                    "chatId": normalized_chat,
                    "text": trimmed,
                });
                if let Some(rt) = reply_to.filter(|s| !s.trim().is_empty()) {
                    args["reply_to"] = json!(rt);
                }
                if let Ok(res) = mcp.call_tool(tool_name, args).await {
                    return Ok(res);
                }
            }
        }
    }

    // Fallback to WAHA REST API
    let (http, base_url, session, key) = rest_client(Duration::from_secs(10))?;
    let mut body = json!({
        "session": session,
        "chatId": normalized_chat,
        "text": trimmed,
    });
    if let Some(rt) = reply_to.filter(|s| !s.trim().is_empty()) {
        body["reply_to"] = json!(rt);
    }
    let resp = http
        .post(format!("{base_url}/api/sendText"))
        .header("X-Api-Key", &key)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Failed to reach WAHA: {e}"))?;
    let status = resp.status();
    let txt = resp.text().await.unwrap_or_default();
    if !status.is_success() {
        return Err(format!("WAHA sendText failed ({}): {txt}", status.as_u16()));
    }
    Ok(serde_json::from_str(&txt).unwrap_or_else(|_| json!({ "ok": true, "raw": txt })))
}

pub async fn mark_chat_read(chat_id: &str, message_id: Option<&str>) -> Result<bool, String> {
    let normalized_chat = normalize_chat_id(chat_id);
    let prefs = waha::load_prefs_public();

    if let Ok((mut mcp, _)) = WahaMcpClient::connect_from_prefs(Duration::from_secs(8)) {
        if let Ok(tools) = mcp.list_tools().await {
            if let Some(tool_name) = pick_mcp_tool(
                &tools,
                &["send_seen", "sendSeen", "chats_read", "mark_read"],
                &["seen"],
            )
            .or_else(|| pick_mcp_tool(&tools, &[], &["mark", "read"]))
            {
                let mut args = json!({
                    "session": prefs.session,
                    "chatId": normalized_chat,
                });
                if let Some(mid) = message_id.filter(|s| !s.trim().is_empty()) {
                    args["messageId"] = json!(mid);
                }
                if mcp.call_tool(tool_name, args).await.is_ok() {
                    return Ok(true);
                }
            }
        }
    }

    let (http, base_url, session, key) = rest_client(Duration::from_secs(8))?;
    let mut body = json!({
        "session": session,
        "chatId": normalized_chat,
    });
    if let Some(mid) = message_id.filter(|s| !s.trim().is_empty()) {
        body["messageId"] = json!(mid);
    }
    let resp = http
        .post(format!("{base_url}/api/sendSeen"))
        .header("X-Api-Key", &key)
        .json(&body)
        .send()
        .await
        .map_err(|e| format!("Failed to reach WAHA: {e}"))?;
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let txt = resp.text().await.unwrap_or_default();
        return Err(format!("WAHA sendSeen failed ({status}): {txt}"));
    }
    Ok(true)
}

fn parse_chats_value(v: &Value) -> Vec<WahaChatSummary> {
    let arr = if let Some(a) = v.as_array() {
        a.clone()
    } else if let Some(a) = v.get("chats").and_then(Value::as_array) {
        a.clone()
    } else {
        Vec::new()
    };
    arr.into_iter()
        .filter_map(|item| {
            let id = item
                .get("id")
                .and_then(|v| {
                    v.as_str()
                        .map(String::from)
                        .or_else(|| v.get("_serialized").and_then(Value::as_str).map(String::from))
                })?;
            let name = item
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .unwrap_or_else(|| id.split('@').next().unwrap_or(&id).to_string());
            let unread_count = item
                .get("unreadCount")
                .and_then(Value::as_i64)
                .unwrap_or(0);
            let last_message = item
                .pointer("/lastMessage/body")
                .and_then(Value::as_str)
                .map(String::from);
            let timestamp = item
                .pointer("/lastMessage/timestamp")
                .and_then(Value::as_i64)
                .or_else(|| item.get("timestamp").and_then(Value::as_i64));
            Some(WahaChatSummary {
                is_group: id.ends_with("@g.us"),
                id,
                name,
                unread_count,
                last_message,
                timestamp,
            })
        })
        .collect()
}

fn parse_messages_value(v: &Value, default_chat: &str) -> Vec<WahaChatMessage> {
    let arr = if let Some(a) = v.as_array() {
        a.clone()
    } else if let Some(a) = v.get("messages").and_then(Value::as_array) {
        a.clone()
    } else {
        Vec::new()
    };
    arr.into_iter()
        .filter_map(|item| {
            let id = item.get("id").and_then(Value::as_str)?.to_string();
            let from = item
                .get("from")
                .and_then(Value::as_str)
                .unwrap_or(default_chat)
                .to_string();
            let chat_id = item
                .get("chatId")
                .and_then(Value::as_str)
                .unwrap_or(default_chat)
                .to_string();
            let body = item
                .get("body")
                .and_then(Value::as_str)
                .or_else(|| item.get("caption").and_then(Value::as_str))
                .unwrap_or("")
                .to_string();
            let from_me = item.get("fromMe").and_then(Value::as_bool).unwrap_or(false);
            let timestamp = item.get("timestamp").and_then(Value::as_i64).unwrap_or(0);
            let sender_name = item
                .pointer("/_data/notifyName")
                .and_then(Value::as_str)
                .or_else(|| item.pointer("/_data/Info/PushName").and_then(Value::as_str))
                .map(String::from);
            Some(WahaChatMessage {
                id,
                from,
                chat_id,
                body,
                from_me,
                timestamp,
                sender_name,
            })
        })
        .collect()
}

pub async fn list_chats(limit: u32) -> Result<Vec<WahaChatSummary>, String> {
    let capped = limit.clamp(1, 100);
    let prefs = waha::load_prefs_public();

    if let Ok((mut mcp, _)) = WahaMcpClient::connect_from_prefs(Duration::from_secs(6)) {
        if let Ok(tools) = mcp.list_tools().await {
            if let Some(tool_name) = pick_mcp_tool(
                &tools,
                &["get_chats_overview", "chats_overview", "get_chats", "chats_list", "waha_get_chats"],
                &["chat", "overview"],
            )
            .or_else(|| pick_mcp_tool(&tools, &[], &["chats"]))
            {
                if let Ok(res) = mcp
                    .call_tool(
                        tool_name,
                        json!({ "session": prefs.session, "limit": capped }),
                    )
                    .await
                {
                    let chats = parse_chats_value(&res);
                    if !chats.is_empty() {
                        return Ok(chats);
                    }
                }
            }
        }
    }

    let (http, base_url, session, key) = rest_client(Duration::from_secs(10))?;
    let resp = http
        .get(format!("{base_url}/api/{session}/chats/overview?limit={capped}"))
        .header("X-Api-Key", &key)
        .send()
        .await
        .map_err(|e| format!("Failed to reach WAHA: {e}"))?;
    if resp.status().is_success() {
        let val: Value = resp.json().await.unwrap_or(Value::Null);
        return Ok(parse_chats_value(&val));
    }
    let fallback = http
        .get(format!("{base_url}/api/{session}/chats?limit={capped}"))
        .header("X-Api-Key", &key)
        .send()
        .await
        .map_err(|e| format!("Failed to reach WAHA: {e}"))?;
    if !fallback.status().is_success() {
        return Err(format!("WAHA list chats failed ({})", fallback.status().as_u16()));
    }
    let val: Value = fallback.json().await.unwrap_or(Value::Null);
    Ok(parse_chats_value(&val))
}

pub async fn get_chat_messages(chat_id: &str, limit: u32) -> Result<Vec<WahaChatMessage>, String> {
    let capped = limit.clamp(1, 100);
    let normalized_chat = normalize_chat_id(chat_id);
    let prefs = waha::load_prefs_public();

    if let Ok((mut mcp, _)) = WahaMcpClient::connect_from_prefs(Duration::from_secs(6)) {
        if let Ok(tools) = mcp.list_tools().await {
            if let Some(tool_name) = pick_mcp_tool(
                &tools,
                &["get_chat_messages", "chats_get_messages", "get_messages"],
                &["chat", "messages"],
            ) {
                if let Ok(res) = mcp
                    .call_tool(
                        tool_name,
                        json!({
                            "session": prefs.session,
                            "chatId": normalized_chat,
                            "limit": capped
                        }),
                    )
                    .await
                {
                    let msgs = parse_messages_value(&res, &normalized_chat);
                    if !msgs.is_empty() {
                        return Ok(msgs);
                    }
                }
            }
        }
    }

    let (http, base_url, session, key) = rest_client(Duration::from_secs(10))?;
    let resp = http
        .get(format!(
            "{base_url}/api/{session}/chats/{}/messages?limit={capped}",
            urlencoding_chat(&normalized_chat)
        ))
        .header("X-Api-Key", &key)
        .send()
        .await
        .map_err(|e| format!("Failed to reach WAHA: {e}"))?;
    if !resp.status().is_success() {
        let status = resp.status().as_u16();
        let txt = resp.text().await.unwrap_or_default();
        return Err(format!("WAHA get messages failed ({status}): {txt}"));
    }
    let val: Value = resp.json().await.unwrap_or(Value::Null);
    Ok(parse_messages_value(&val, &normalized_chat))
}

fn urlencoding_chat(s: &str) -> String {
    s.replace('@', "%40")
}

#[tauri::command]
pub async fn waha_mcp_list_tools() -> Result<Vec<McpTool>, String> {
    list_tools_with_timeout(Duration::from_secs(8)).await
}

#[tauri::command]
pub async fn waha_mcp_call_tool(name: String, arguments: Value) -> Result<Value, String> {
    let (mut client, _) = WahaMcpClient::connect_from_prefs(Duration::from_secs(10))?;
    client.call_tool(&name, arguments).await
}

#[tauri::command]
pub async fn waha_list_chats(limit: Option<u32>) -> Result<Vec<WahaChatSummary>, String> {
    list_chats(limit.unwrap_or(30)).await
}

#[tauri::command]
pub async fn waha_chat_messages(
    chat_id: String,
    limit: Option<u32>,
) -> Result<Vec<WahaChatMessage>, String> {
    get_chat_messages(&chat_id, limit.unwrap_or(30)).await
}

#[tauri::command]
pub async fn waha_mark_chat_read(chat_id: String) -> Result<bool, String> {
    mark_chat_read(&chat_id, None).await
}

#[tauri::command]
pub async fn waha_send_message(
    app: AppHandle,
    chat_id: String,
    text: String,
    reply_to: Option<String>,
) -> Result<Value, String> {
    let res = send_text(&chat_id, &text, reply_to.as_deref()).await?;
    let _ = app.emit("waha-db-updated", ());
    Ok(res)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_chat_ids() {
        assert_eq!(normalize_chat_id("+1 (555) 123-4567"), "15551234567@c.us");
        assert_eq!(normalize_chat_id("15551234567@c.us"), "15551234567@c.us");
        assert_eq!(normalize_chat_id("1203630001@g.us"), "1203630001@g.us");
    }

    #[test]
    fn parses_plain_json_and_sse_streams() {
        let plain = r#"{"jsonrpc":"2.0","id":1,"result":{"tools":[{"name":"send_text"}]}}"#;
        let p = parse_sse_or_json(plain).unwrap();
        assert_eq!(p["result"]["tools"][0]["name"], "send_text");

        let sse = "event: message\ndata: {\"jsonrpc\":\"2.0\",\"id\":2,\"result\":{\"content\":[{\"type\":\"text\",\"text\":\"{\\\"ok\\\":true}\"}]}}\n\n";
        let s = parse_sse_or_json(sse).unwrap();
        let extracted = extract_tool_result(&s).unwrap();
        assert_eq!(extracted["ok"], true);
    }
}
