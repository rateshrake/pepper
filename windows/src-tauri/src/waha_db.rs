// Classified WhatsApp SQLite database (whatsapp_message_classifier/data/whatsapp.db).
// Uses WAL mode and busy_timeout so the Python webhook backend and Pepper UI/agent can
// read and update status concurrently without lock contention.

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use rusqlite::{params, params_from_iter, types::Value as SqlValue, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};

use crate::{waha, waha_mcp};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClassifiedMessage {
    pub id: i64,
    pub wa_message_id: String,
    pub wa_chat_id: String,
    pub chat_name: String,
    pub chat_type: String,
    pub whatsapp_sender_id: String,
    pub display_name: String,
    pub message_text: String,
    pub message_type: String,
    pub predicted_label: String,
    pub ui_category: String,
    pub confidence: Option<f64>,
    pub is_read: bool,
    pub read_at: Option<String>,
    pub is_archived: bool,
    pub created_at: String,
    pub reply_count: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessageReply {
    pub id: i64,
    pub message_id: i64,
    pub reply_text: String,
    pub reply_source: String,
    pub send_status: String,
    pub wa_message_id: Option<String>,
    pub created_at: String,
    pub sent_at: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatThreadItem {
    pub id: String,
    pub message_id: i64,
    pub direction: String,
    pub sender_name: String,
    pub text: String,
    pub created_at: String,
    pub is_read: bool,
    pub send_status: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardStats {
    pub total_messages: i64,
    pub unread_messages: i64,
    pub messages_replied: i64,
    pub attention_unread: i64,
    pub free_unread: i64,
    pub spam_unread: i64,
    pub unread_by_label: HashMap<String, i64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WahaDbSnapshot {
    pub db_exists: bool,
    pub db_path: String,
    pub stats: DashboardStats,
    pub messages: Vec<ClassifiedMessage>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WahaReplyResult {
    pub ok: bool,
    pub reply_id: i64,
    pub send_status: String,
    pub wa_message_id: Option<String>,
    pub error: Option<String>,
}

pub fn label_to_ui_category(label: &str) -> &'static str {
    match label.trim().to_ascii_lowercase().as_str() {
        "spam" => "spam",
        "friends" | "free" | "free_time" => "free",
        _ => "attention",
    }
}

fn now_iso() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    // Civil UTC formatting without adding chrono dependency
    let days = (secs / 86400) as i64;
    let rem = secs % 86400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{min:02}:{sec:02}+00:00")
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m as u32, d as u32)
}

fn open_connection(db_path: &Path) -> Result<Connection, String> {
    if let Some(parent) = db_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("Could not create DB directory: {e}"))?;
    }
    let conn = Connection::open(db_path).map_err(|e| format!("Failed to open SQLite DB: {e}"))?;
    conn.execute_batch(
        "
        PRAGMA journal_mode = WAL;
        PRAGMA busy_timeout = 5000;
        PRAGMA foreign_keys = ON;
        ",
    )
    .map_err(|e| format!("Failed to set SQLite PRAGMAs: {e}"))?;
    ensure_schema(&conn)?;
    Ok(conn)
}

fn ensure_schema(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS contacts (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            sender_id TEXT UNIQUE NOT NULL,
            display_name TEXT,
            created_at TEXT NOT NULL,
            last_seen_at TEXT
        );
        CREATE TABLE IF NOT EXISTS chats (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            wa_chat_id TEXT UNIQUE NOT NULL,
            chat_name TEXT,
            chat_type TEXT NOT NULL DEFAULT 'individual',
            created_at TEXT NOT NULL
        );
        CREATE TABLE IF NOT EXISTS messages (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            wa_message_id TEXT UNIQUE NOT NULL,
            chat_id INTEGER NOT NULL,
            sender_id INTEGER NOT NULL,
            message_text TEXT NOT NULL,
            message_type TEXT DEFAULT 'text',
            predicted_label TEXT NOT NULL,
            confidence REAL,
            is_read INTEGER DEFAULT 0,
            read_at TEXT,
            is_archived INTEGER DEFAULT 0,
            created_at TEXT NOT NULL,
            FOREIGN KEY (chat_id) REFERENCES chats(id),
            FOREIGN KEY (sender_id) REFERENCES contacts(id)
        );
        CREATE TABLE IF NOT EXISTS replies (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            message_id INTEGER NOT NULL,
            reply_text TEXT NOT NULL,
            reply_source TEXT NOT NULL,
            send_status TEXT NOT NULL DEFAULT 'pending',
            wa_message_id TEXT,
            created_at TEXT NOT NULL,
            sent_at TEXT,
            FOREIGN KEY (message_id) REFERENCES messages(id) ON DELETE CASCADE,
            CHECK (reply_source IN ('user', 'agent')),
            CHECK (send_status IN ('pending', 'sent', 'failed'))
        );
        CREATE INDEX IF NOT EXISTS idx_messages_category_read
            ON messages(predicted_label, is_read, created_at);
        CREATE INDEX IF NOT EXISTS idx_messages_chat
            ON messages(chat_id, created_at);
        CREATE INDEX IF NOT EXISTS idx_replies_message_status
            ON replies(message_id, send_status);
        ",
    )
    .map_err(|e| format!("Failed to ensure SQLite schema: {e}"))
}

fn map_message_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ClassifiedMessage> {
    let wa_chat_id: String = row.get("wa_chat_id")?;
    let wa_sender_id: String = row.get("whatsapp_sender_id")?;
    let display_name_raw: Option<String> = row.get("display_name")?;
    let chat_name_raw: Option<String> = row.get("chat_name")?;
    let display_name = display_name_raw
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| wa_sender_id.split('@').next().unwrap_or(&wa_sender_id).to_string());
    let chat_name = chat_name_raw
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| display_name.clone());
    let predicted_label: String = row.get("predicted_label")?;
    let ui_category = label_to_ui_category(&predicted_label).to_string();
    Ok(ClassifiedMessage {
        id: row.get("id")?,
        wa_message_id: row.get("wa_message_id")?,
        wa_chat_id,
        chat_name,
        chat_type: row
            .get::<_, Option<String>>("chat_type")?
            .unwrap_or_else(|| "individual".to_string()),
        whatsapp_sender_id: wa_sender_id,
        display_name,
        message_text: row.get("message_text")?,
        message_type: row
            .get::<_, Option<String>>("message_type")?
            .unwrap_or_else(|| "text".to_string()),
        predicted_label,
        ui_category,
        confidence: row.get("confidence")?,
        is_read: row.get::<_, i64>("is_read")? != 0,
        read_at: row.get("read_at")?,
        is_archived: row.get::<_, i64>("is_archived")? != 0,
        created_at: row.get("created_at")?,
        reply_count: row.get("reply_count")?,
    })
}

pub fn query_stats(conn: &Connection) -> Result<DashboardStats, String> {
    let total_messages: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM messages WHERE is_archived = 0",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    let unread_messages: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM messages WHERE is_read = 0 AND is_archived = 0",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;
    let messages_replied: i64 = conn
        .query_row(
            "SELECT COUNT(DISTINCT message_id) FROM replies WHERE send_status = 'sent'",
            [],
            |r| r.get(0),
        )
        .map_err(|e| e.to_string())?;

    let mut stmt = conn
        .prepare(
            "SELECT predicted_label, COUNT(*) AS cnt
             FROM messages
             WHERE is_read = 0 AND is_archived = 0
             GROUP BY predicted_label",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        .map_err(|e| e.to_string())?;

    let mut unread_by_label = HashMap::new();
    let mut attention_unread = 0;
    let mut free_unread = 0;
    let mut spam_unread = 0;
    for row in rows {
        let (label, cnt) = row.map_err(|e| e.to_string())?;
        match label_to_ui_category(&label) {
            "spam" => spam_unread += cnt,
            "free" => free_unread += cnt,
            _ => attention_unread += cnt,
        }
        *unread_by_label.entry(label).or_insert(0) += cnt;
    }

    Ok(DashboardStats {
        total_messages,
        unread_messages,
        messages_replied,
        attention_unread,
        free_unread,
        spam_unread,
        unread_by_label,
    })
}

pub fn query_dashboard(
    db_path: &Path,
    category: Option<&str>,
    unread_only: bool,
    search: Option<&str>,
    limit: u32,
) -> Result<WahaDbSnapshot, String> {
    query_dashboard_filtered(db_path, category, unread_only, search, limit, false)
}

pub fn query_dashboard_filtered(
    db_path: &Path,
    category: Option<&str>,
    unread_only: bool,
    search: Option<&str>,
    limit: u32,
    unread_or_today: bool,
) -> Result<WahaDbSnapshot, String> {
    let exists = db_path.is_file();
    if !exists {
        return Ok(WahaDbSnapshot {
            db_exists: false,
            db_path: db_path.to_string_lossy().to_string(),
            stats: DashboardStats::default(),
            messages: Vec::new(),
        });
    }
    let conn = open_connection(db_path)?;
    let stats = query_stats(&conn)?;

    let mut sql = String::from(
        "SELECT
            m.id, m.wa_message_id, m.message_text, m.message_type,
            m.predicted_label, m.confidence, m.is_read, m.read_at, m.is_archived, m.created_at,
            c.display_name, c.sender_id AS whatsapp_sender_id,
            ch.wa_chat_id, ch.chat_name, ch.chat_type,
            (SELECT COUNT(*) FROM replies r WHERE r.message_id = m.id AND r.send_status = 'sent') AS reply_count
         FROM messages m
         JOIN contacts c ON m.sender_id = c.id
         JOIN chats ch ON m.chat_id = ch.id
         WHERE m.is_archived = 0",
    );
    let mut bind: Vec<SqlValue> = Vec::new();

    let cat = category.unwrap_or("all").trim().to_ascii_lowercase();
    if !cat.is_empty() && cat != "all" {
        match cat.as_str() {
            "attention" => {
                sql.push_str(" AND LOWER(m.predicted_label) IN ('work', 'review', 'attention', 'attention_needed')");
            }
            "free" | "free_time" => {
                sql.push_str(" AND LOWER(m.predicted_label) IN ('friends', 'free', 'free_time')");
            }
            "spam" => {
                sql.push_str(" AND LOWER(m.predicted_label) = 'spam'");
            }
            other => {
                sql.push_str(" AND LOWER(m.predicted_label) = ?");
                bind.push(SqlValue::Text(other.to_string()));
            }
        }
    }

    if unread_only {
        sql.push_str(" AND m.is_read = 0");
    }

    if unread_or_today {
        sql.push_str(" AND (m.is_read = 0 OR date(m.created_at, 'localtime') = date('now', 'localtime'))");
    }

    if let Some(q) = search.map(str::trim).filter(|s| !s.is_empty()) {
        let like = format!("%{q}%");
        sql.push_str(
            " AND (m.message_text LIKE ? OR COALESCE(c.display_name, '') LIKE ? OR c.sender_id LIKE ? OR COALESCE(ch.chat_name, '') LIKE ?)",
        );
        bind.push(SqlValue::Text(like.clone()));
        bind.push(SqlValue::Text(like.clone()));
        bind.push(SqlValue::Text(like.clone()));
        bind.push(SqlValue::Text(like));
    }

    sql.push_str(" ORDER BY m.created_at DESC, m.id DESC LIMIT ?");
    bind.push(SqlValue::Integer(limit.clamp(1, 500) as i64));

    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params_from_iter(bind.iter()), map_message_row)
        .map_err(|e| e.to_string())?;

    let mut messages = Vec::new();
    for r in rows {
        messages.push(r.map_err(|e| e.to_string())?);
    }

    Ok(WahaDbSnapshot {
        db_exists: true,
        db_path: db_path.to_string_lossy().to_string(),
        stats,
        messages,
    })
}

pub fn query_last_message(db_path: &Path) -> Result<Option<ClassifiedMessage>, String> {
    let snap = query_dashboard(db_path, Some("all"), false, None, 1)?;
    Ok(snap.messages.into_iter().next())
}

pub fn query_replies(db_path: &Path, message_id: i64) -> Result<Vec<MessageReply>, String> {
    if !db_path.is_file() {
        return Ok(Vec::new());
    }
    let conn = open_connection(db_path)?;
    let mut stmt = conn
        .prepare(
            "SELECT id, message_id, reply_text, reply_source, send_status, wa_message_id, created_at, sent_at
             FROM replies
             WHERE message_id = ?
             ORDER BY created_at ASC, id ASC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([message_id], |r| {
            Ok(MessageReply {
                id: r.get(0)?,
                message_id: r.get(1)?,
                reply_text: r.get(2)?,
                reply_source: r.get(3)?,
                send_status: r.get(4)?,
                wa_message_id: r.get(5)?,
                created_at: r.get(6)?,
                sent_at: r.get(7)?,
            })
        })
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    for r in rows {
        out.push(r.map_err(|e| e.to_string())?);
    }
    Ok(out)
}

pub fn query_chat_thread(
    db_path: &Path,
    wa_chat_id: &str,
    limit: u32,
) -> Result<Vec<ChatThreadItem>, String> {
    if !db_path.is_file() || wa_chat_id.trim().is_empty() {
        return Ok(Vec::new());
    }
    let conn = open_connection(db_path)?;
    let mut stmt = conn
        .prepare(
            "SELECT
                m.id, m.wa_message_id, m.message_text, m.message_type,
                m.predicted_label, m.confidence, m.is_read, m.read_at, m.is_archived, m.created_at,
                c.display_name, c.sender_id AS whatsapp_sender_id,
                ch.wa_chat_id, ch.chat_name, ch.chat_type,
                0 AS reply_count
             FROM messages m
             JOIN contacts c ON m.sender_id = c.id
             JOIN chats ch ON m.chat_id = ch.id
             WHERE ch.wa_chat_id = ? AND m.is_archived = 0
             ORDER BY m.created_at DESC, m.id DESC
             LIMIT ?",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![wa_chat_id, limit.clamp(1, 100) as i64], map_message_row)
        .map_err(|e| e.to_string())?;
    let mut messages = Vec::new();
    for r in rows {
        messages.push(r.map_err(|e| e.to_string())?);
    }
    messages.reverse();

    let mut reply_stmt = conn
        .prepare(
            "SELECT id, reply_text, reply_source, send_status, created_at
             FROM replies
             WHERE message_id = ?
             ORDER BY created_at ASC, id ASC",
        )
        .map_err(|e| e.to_string())?;

    let mut items = Vec::with_capacity(messages.len());
    for m in messages {
        let sender_name = if !m.display_name.trim().is_empty() {
            m.display_name.clone()
        } else {
            m.chat_name.clone()
        };
        items.push(ChatThreadItem {
            id: format!("m:{}", m.id),
            message_id: m.id,
            direction: "in".to_string(),
            sender_name,
            text: m.message_text,
            created_at: m.created_at,
            is_read: m.is_read,
            send_status: None,
        });
        let r_rows = reply_stmt
            .query_map([m.id], |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, String>(4)?,
                ))
            })
            .map_err(|e| e.to_string())?;
        for rr in r_rows {
            let (rid, reply_text, reply_source, send_status, created_at) =
                rr.map_err(|e| e.to_string())?;
            let who = if reply_source == "agent" { "Pepper" } else { "You" };
            items.push(ChatThreadItem {
                id: format!("r:{rid}"),
                message_id: m.id,
                direction: "out".to_string(),
                sender_name: who.to_string(),
                text: reply_text,
                created_at,
                is_read: true,
                send_status: Some(send_status),
            });
        }
    }
    Ok(items)
}

pub fn get_message_wa_target(
    db_path: &Path,
    message_id: i64,
) -> Result<Option<(String, String)>, String> {
    if !db_path.is_file() {
        return Ok(None);
    }
    let conn = open_connection(db_path)?;
    conn.query_row(
        "SELECT ch.wa_chat_id, m.wa_message_id
         FROM messages m
         JOIN chats ch ON m.chat_id = ch.id
         WHERE m.id = ?",
        [message_id],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    )
    .optional()
    .map_err(|e| e.to_string())
}

pub fn find_chat_by_name_or_id(
    db_path: &Path,
    query: &str,
) -> Result<Option<(String, String)>, String> {
    if !db_path.is_file() {
        return Ok(None);
    }
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let conn = open_connection(db_path)?;
    let exact_like = format!("%{trimmed}%");
    conn.query_row(
        "SELECT ch.wa_chat_id, COALESCE(NULLIF(c.display_name, ''), NULLIF(ch.chat_name, ''), c.sender_id) AS label
         FROM messages m
         JOIN contacts c ON m.sender_id = c.id
         JOIN chats ch ON m.chat_id = ch.id
         WHERE ch.wa_chat_id = ?
            OR c.sender_id = ?
            OR LOWER(COALESCE(c.display_name, '')) = LOWER(?)
            OR LOWER(COALESCE(ch.chat_name, '')) = LOWER(?)
            OR LOWER(COALESCE(c.display_name, '')) LIKE LOWER(?)
            OR LOWER(COALESCE(ch.chat_name, '')) LIKE LOWER(?)
            OR c.sender_id LIKE ?
         ORDER BY m.created_at DESC
         LIMIT 1",
        params![
            trimmed,
            trimmed,
            trimmed,
            trimmed,
            exact_like,
            exact_like,
            exact_like
        ],
        |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    )
    .optional()
    .map_err(|e| e.to_string())
}

pub fn set_message_read(
    db_path: &Path,
    message_id: i64,
) -> Result<Option<(String, String)>, String> {
    if !db_path.is_file() {
        return Ok(None);
    }
    let conn = open_connection(db_path)?;
    let target = conn
        .query_row(
            "SELECT ch.wa_chat_id, m.wa_message_id
             FROM messages m
             JOIN chats ch ON m.chat_id = ch.id
             WHERE m.id = ?",
            [message_id],
            |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if target.is_some() {
        conn.execute(
            "UPDATE messages SET is_read = 1, read_at = COALESCE(read_at, ?) WHERE id = ?",
            params![now_iso(), message_id],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(target)
}

pub fn set_chat_read(db_path: &Path, wa_chat_id: &str) -> Result<u64, String> {
    if !db_path.is_file() {
        return Ok(0);
    }
    let conn = open_connection(db_path)?;
    let changed = conn
        .execute(
            "UPDATE messages
             SET is_read = 1, read_at = COALESCE(read_at, ?)
             WHERE is_read = 0 AND is_archived = 0
               AND chat_id IN (SELECT id FROM chats WHERE wa_chat_id = ?)",
            params![now_iso(), wa_chat_id],
        )
        .map_err(|e| e.to_string())?;
    Ok(changed as u64)
}

pub fn set_category_read(db_path: &Path, category: &str) -> Result<u64, String> {
    if !db_path.is_file() {
        return Ok(0);
    }
    let conn = open_connection(db_path)?;
    let now = now_iso();
    let cat = category.trim().to_ascii_lowercase();
    let changed = match cat.as_str() {
        "" | "all" => conn.execute(
            "UPDATE messages SET is_read = 1, read_at = ? WHERE is_read = 0 AND is_archived = 0",
            params![now],
        ),
        "attention" => conn.execute(
            "UPDATE messages SET is_read = 1, read_at = ? WHERE is_read = 0 AND is_archived = 0 AND LOWER(predicted_label) IN ('work', 'review', 'attention', 'attention_needed')",
            params![now],
        ),
        "free" | "free_time" => conn.execute(
            "UPDATE messages SET is_read = 1, read_at = ? WHERE is_read = 0 AND is_archived = 0 AND LOWER(predicted_label) IN ('friends', 'free', 'free_time')",
            params![now],
        ),
        other => conn.execute(
            "UPDATE messages SET is_read = 1, read_at = ? WHERE is_read = 0 AND is_archived = 0 AND LOWER(predicted_label) = ?",
            params![now, other],
        ),
    }
    .map_err(|e| e.to_string())?;
    Ok(changed as u64)
}

pub fn set_message_label(db_path: &Path, message_id: i64, label: &str) -> Result<bool, String> {
    let normalized = label.trim().to_ascii_lowercase();
    if !matches!(normalized.as_str(), "work" | "friends" | "spam" | "review") {
        return Err("Label must be one of: work, friends, spam, review".into());
    }
    let conn = open_connection(db_path)?;
    // Manual user classification sets confidence to 1.0 (verified) unless explicitly set back to review.
    let changed = if normalized == "review" {
        conn.execute(
            "UPDATE messages SET predicted_label = ? WHERE id = ?",
            params![normalized, message_id],
        )
        .map_err(|e| e.to_string())?
    } else {
        conn.execute(
            "UPDATE messages SET predicted_label = ?, confidence = 1.0 WHERE id = ?",
            params![normalized, message_id],
        )
        .map_err(|e| e.to_string())?
    };
    Ok(changed > 0)
}

fn get_message_text(db_path: &Path, message_id: i64) -> Option<String> {
    let conn = open_connection(db_path).ok()?;
    conn.query_row(
        "SELECT message_text FROM messages WHERE id = ?",
        [message_id],
        |row| row.get::<_, String>(0),
    )
    .optional()
    .ok()
    .flatten()
}

pub fn set_message_archived(db_path: &Path, message_id: i64) -> Result<bool, String> {
    let conn = open_connection(db_path)?;
    let changed = conn
        .execute("UPDATE messages SET is_archived = 1 WHERE id = ?", [message_id])
        .map_err(|e| e.to_string())?;
    Ok(changed > 0)
}

pub fn create_reply_row(
    db_path: &Path,
    message_id: i64,
    reply_text: &str,
    reply_source: &str,
) -> Result<i64, String> {
    if !matches!(reply_source, "user" | "agent") {
        return Err("Invalid reply source".into());
    }
    let conn = open_connection(db_path)?;
    conn.execute(
        "INSERT INTO replies (message_id, reply_text, reply_source, send_status, created_at)
         VALUES (?, ?, ?, 'pending', ?)",
        params![message_id, reply_text, reply_source, now_iso()],
    )
    .map_err(|e| e.to_string())?;
    Ok(conn.last_insert_rowid())
}

pub fn update_reply_row(
    db_path: &Path,
    reply_id: i64,
    send_status: &str,
    wa_message_id: Option<&str>,
) -> Result<(), String> {
    if !matches!(send_status, "pending" | "sent" | "failed") {
        return Err("Invalid send status".into());
    }
    let conn = open_connection(db_path)?;
    let sent_at = (send_status == "sent").then(now_iso);
    conn.execute(
        "UPDATE replies
         SET send_status = ?,
             wa_message_id = COALESCE(?, wa_message_id),
             sent_at = COALESCE(?, sent_at)
         WHERE id = ?",
        params![send_status, wa_message_id, sent_at, reply_id],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn current_db_path() -> std::path::PathBuf {
    let prefs = waha::load_prefs_public();
    let candidate = waha::effective_db_path(&prefs);
    if candidate.is_file() {
        return candidate;
    }
    if let Ok(env_path) = std::env::var("PEPPER_WHATSAPP_DB") {
        let p = std::path::PathBuf::from(env_path.trim());
        if p.is_file() {
            return p;
        }
    }
    let rel = Path::new("whatsapp_message_classifier").join("data").join("whatsapp.db");
    let roots = [std::env::current_dir().ok(), std::env::current_exe().ok()];
    for root in roots.into_iter().flatten() {
        for anc in root.ancestors() {
            let p = anc.join(&rel);
            if p.is_file() {
                return p;
            }
        }
    }
    candidate
}

pub async fn reply_to_db_message(
    app: &AppHandle,
    message_id: i64,
    text: &str,
    source: &str,
) -> Result<WahaReplyResult, String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("Reply text cannot be empty".into());
    }
    let db_path = current_db_path();
    let (wa_chat_id, wa_msg_id) = get_message_wa_target(&db_path, message_id)?
        .ok_or_else(|| format!("Message #{message_id} not found in database"))?;

    let reply_id = create_reply_row(&db_path, message_id, trimmed, source)?;
    match waha_mcp::send_text(&wa_chat_id, trimmed, Some(&wa_msg_id)).await {
        Ok(val) => {
            let sent_wa_id = val.get("id").and_then(|v| v.as_str()).map(String::from);
            let _ = update_reply_row(&db_path, reply_id, "sent", sent_wa_id.as_deref());
            let _ = set_message_read(&db_path, message_id);
            let _ = waha_mcp::mark_chat_read(&wa_chat_id, Some(&wa_msg_id)).await;
            let _ = app.emit("waha-db-updated", ());
            Ok(WahaReplyResult {
                ok: true,
                reply_id,
                send_status: "sent".into(),
                wa_message_id: sent_wa_id,
                error: None,
            })
        }
        Err(err) => {
            let _ = update_reply_row(&db_path, reply_id, "failed", None);
            let _ = app.emit("waha-db-updated", ());
            Err(err)
        }
    }
}

#[tauri::command]
pub fn waha_db_dashboard(
    category: Option<String>,
    unread_only: Option<bool>,
    search: Option<String>,
    limit: Option<u32>,
    unread_or_today: Option<bool>,
) -> Result<WahaDbSnapshot, String> {
    let db_path = current_db_path();
    query_dashboard_filtered(
        &db_path,
        category.as_deref(),
        unread_only.unwrap_or(false),
        search.as_deref(),
        limit.unwrap_or(100),
        unread_or_today.unwrap_or(false),
    )
}

#[tauri::command]
pub fn waha_db_get_replies(message_id: i64) -> Result<Vec<MessageReply>, String> {
    let db_path = current_db_path();
    query_replies(&db_path, message_id)
}

#[tauri::command]
pub fn waha_db_chat_thread(
    wa_chat_id: String,
    limit: Option<u32>,
) -> Result<Vec<ChatThreadItem>, String> {
    let db_path = current_db_path();
    query_chat_thread(&db_path, &wa_chat_id, limit.unwrap_or(30))
}

#[tauri::command]
pub async fn waha_db_mark_read(
    app: AppHandle,
    message_id: i64,
    sync_waha: Option<bool>,
) -> Result<bool, String> {
    let db_path = current_db_path();
    let target = set_message_read(&db_path, message_id)?;
    let found = target.is_some();
    if sync_waha.unwrap_or(true) {
        if let Some((chat_id, wa_msg_id)) = target {
            let _ = waha_mcp::mark_chat_read(&chat_id, Some(&wa_msg_id)).await;
        }
    }
    let _ = app.emit("waha-db-updated", ());
    Ok(found)
}

#[tauri::command]
pub fn waha_db_mark_category_read(app: AppHandle, category: String) -> Result<u64, String> {
    let db_path = current_db_path();
    let count = set_category_read(&db_path, &category)?;
    let _ = app.emit("waha-db-updated", ());
    Ok(count)
}

fn classifier_base_url() -> String {
    let prefs = waha::load_prefs_public();
    let trimmed = prefs.classifier_url.trim().trim_end_matches('/');
    if trimmed.is_empty() {
        "http://127.0.0.1:8765".to_string()
    } else {
        trimmed.to_string()
    }
}

#[tauri::command]
pub async fn waha_db_reclassify(app: AppHandle, message_id: i64, label: String) -> Result<bool, String> {
    let db_path = current_db_path();
    let normalized = label.trim().to_ascii_lowercase();
    let message_text = get_message_text(&db_path, message_id);
    let ok = set_message_label(&db_path, message_id, &normalized)?;
    let _ = app.emit("waha-db-updated", ());

    // Best-effort feedback push so the Python classifier learns and retrains immediately.
    if ok && matches!(normalized.as_str(), "work" | "friends" | "spam") {
        if let Some(text) = message_text.filter(|t| !t.trim().is_empty()) {
            let endpoint = format!("{}/api/feedback", classifier_base_url());
            if let Ok(client) = reqwest::Client::builder()
                .timeout(Duration::from_secs(4))
                .build()
            {
                let _ = client
                    .post(&endpoint)
                    .json(&serde_json::json!({
                        "message_id": message_id,
                        "message_text": text,
                        "label": normalized,
                    }))
                    .send()
                    .await;
            }
        }
    }

    Ok(ok)
}

#[tauri::command]
pub async fn waha_sync_classifier_threshold(threshold: f64) -> Result<bool, String> {
    let clamped = threshold.clamp(0.30, 0.95);
    let endpoint = format!("{}/api/config", classifier_base_url());
    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(3))
        .build()
        .map_err(|e| e.to_string())?;
    match client
        .post(&endpoint)
        .json(&serde_json::json!({ "confidence_threshold": clamped }))
        .send()
        .await
    {
        Ok(resp) => Ok(resp.status().is_success()),
        Err(_) => Ok(false),
    }
}

#[tauri::command]
pub fn waha_db_archive(app: AppHandle, message_id: i64) -> Result<bool, String> {
    let db_path = current_db_path();
    let ok = set_message_archived(&db_path, message_id)?;
    let _ = app.emit("waha-db-updated", ());
    Ok(ok)
}

#[tauri::command]
pub async fn waha_db_reply(
    app: AppHandle,
    message_id: i64,
    text: String,
    source: Option<String>,
) -> Result<WahaReplyResult, String> {
    let src = source.as_deref().unwrap_or("user");
    reply_to_db_message(&app, message_id, &text, src).await
}

fn db_fingerprint(db_path: &Path) -> Option<(i64, i64, i64)> {
    if !db_path.is_file() {
        return None;
    }
    let conn = open_connection(db_path).ok()?;
    conn.query_row(
        "SELECT
            COALESCE(MAX(id), 0),
            COALESCE(SUM(CASE WHEN is_read = 0 AND is_archived = 0 THEN 1 ELSE 0 END), 0),
            COUNT(*)
         FROM messages",
        [],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
    )
    .ok()
}

pub fn start_watcher(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut last: Option<(i64, i64, i64)> = db_fingerprint(&current_db_path());
        let mut ticker = tokio::time::interval(Duration::from_secs(4));
        loop {
            ticker.tick().await;
            let db_path = current_db_path();
            let current = db_fingerprint(&db_path);
            if current != last {
                let prev_max = last.map(|v| v.0).unwrap_or(0);
                last = current;
                let _ = app.emit("waha-db-updated", ());
                if let Some((cur_max, _, _)) = current {
                    if cur_max > prev_max {
                        if let Ok(Some(latest)) = query_last_message(&db_path) {
                            if !latest.is_read {
                                let _ = app.emit("waha-new-message", latest);
                            }
                        }
                    }
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_db(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "coucou-waha-db-{}-{}-{}",
            name,
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join("whatsapp.db")
    }

    fn seed_message(
        db_path: &Path,
        wa_msg_id: &str,
        wa_chat_id: &str,
        sender_name: &str,
        text: &str,
        label: &str,
    ) -> i64 {
        let conn = open_connection(db_path).unwrap();
        let ts = now_iso();
        conn.execute(
            "INSERT OR IGNORE INTO contacts (sender_id, display_name, created_at, last_seen_at) VALUES (?, ?, ?, ?)",
            params![wa_chat_id, sender_name, ts, ts],
        )
        .unwrap();
        let contact_id: i64 = conn
            .query_row(
                "SELECT id FROM contacts WHERE sender_id = ?",
                [wa_chat_id],
                |r| r.get(0),
            )
            .unwrap();
        conn.execute(
            "INSERT OR IGNORE INTO chats (wa_chat_id, chat_name, chat_type, created_at) VALUES (?, ?, 'individual', ?)",
            params![wa_chat_id, sender_name, ts],
        )
        .unwrap();
        let chat_id: i64 = conn
            .query_row(
                "SELECT id FROM chats WHERE wa_chat_id = ?",
                [wa_chat_id],
                |r| r.get(0),
            )
            .unwrap();
        conn.execute(
            "INSERT INTO messages (wa_message_id, chat_id, sender_id, message_text, message_type, predicted_label, confidence, is_read, is_archived, created_at)
             VALUES (?, ?, ?, ?, 'text', ?, 0.92, 0, 0, ?)",
            params![wa_msg_id, chat_id, contact_id, text, label, ts],
        )
        .unwrap();
        conn.last_insert_rowid()
    }

    #[test]
    fn maps_labels_to_ui_categories() {
        assert_eq!(label_to_ui_category("work"), "attention");
        assert_eq!(label_to_ui_category("review"), "attention");
        assert_eq!(label_to_ui_category("friends"), "free");
        assert_eq!(label_to_ui_category("spam"), "spam");
    }

    #[test]
    fn queries_updates_and_replies_on_sqlite_db() {
        let db = temp_db("crud");
        let id1 = seed_message(&db, "m1", "111@c.us", "Boss", "Please send report", "work");
        let id2 = seed_message(&db, "m2", "222@c.us", "Alice", "Coffee later?", "friends");
        let id3 = seed_message(&db, "m3", "333@c.us", "PromoBot", "Free prize now!", "spam");

        let snap = query_dashboard(&db, Some("all"), true, None, 50).unwrap();
        assert!(snap.db_exists);
        assert_eq!(snap.stats.total_messages, 3);
        assert_eq!(snap.stats.unread_messages, 3);
        assert_eq!(snap.stats.attention_unread, 1);
        assert_eq!(snap.stats.free_unread, 1);
        assert_eq!(snap.stats.spam_unread, 1);

        let spam_only = query_dashboard(&db, Some("spam"), true, None, 50).unwrap();
        assert_eq!(spam_only.messages.len(), 1);
        assert_eq!(spam_only.messages[0].display_name, "PromoBot");

        assert!(set_message_label(&db, id2, "work").unwrap());
        assert!(set_message_read(&db, id1).unwrap().is_some());
        let rid = create_reply_row(&db, id1, "On it!", "user").unwrap();
        update_reply_row(&db, rid, "sent", Some("wa_reply_1")).unwrap();
        assert_eq!(query_replies(&db, id1).unwrap().len(), 1);

        let after = query_dashboard(&db, Some("all"), false, None, 50).unwrap();
        assert_eq!(after.stats.unread_messages, 2);
        assert_eq!(after.stats.messages_replied, 1);

        assert!(set_message_archived(&db, id3).unwrap());
        let non_archived = query_dashboard(&db, Some("all"), false, None, 50).unwrap();
        assert_eq!(non_archived.stats.total_messages, 2);

        let _ = std::fs::remove_dir_all(db.parent().unwrap());
    }

    #[test]
    fn reads_external_db_path_from_env_if_set() {
        let Ok(raw) = std::env::var("COUCOU_TEST_WAHA_DB") else {
            return;
        };
        let path = Path::new(&raw);
        let snap = query_dashboard(path, Some("all"), false, None, 50).unwrap();
        assert!(snap.db_exists);
        assert_eq!(snap.stats.total_messages, 3);
        assert_eq!(snap.stats.unread_messages, 3);
        assert_eq!(snap.messages.len(), 3);
        let cats: Vec<&str> = snap.messages.iter().map(|m| m.ui_category.as_str()).collect();
        assert!(cats.contains(&"attention"));
        assert!(cats.contains(&"free"));
        assert!(cats.contains(&"spam"));
    }

    #[test]
    fn filters_unread_or_today_and_builds_chat_thread() {
        let db = temp_db("unread_or_today");
        let y_unread = seed_message(&db, "y_unread", "111@c.us", "Alice", "Yesterday unread", "friends");
        let y_read = seed_message(&db, "y_read", "111@c.us", "Alice", "Yesterday read", "friends");
        let t_read = seed_message(&db, "t_read", "111@c.us", "Alice", "Today read", "friends");
        let t_unread = seed_message(&db, "t_unread", "222@c.us", "Bob", "Today unread", "work");

        {
            let conn = open_connection(&db).unwrap();
            conn.execute(
                "UPDATE messages SET created_at = datetime('now', '-1 day') WHERE id IN (?, ?)",
                params![y_unread, y_read],
            )
            .unwrap();
        }
        assert!(set_message_read(&db, y_read).unwrap().is_some());
        assert!(set_message_read(&db, t_read).unwrap().is_some());

        let rid = create_reply_row(&db, t_read, "Got it!", "user").unwrap();
        update_reply_row(&db, rid, "sent", Some("wa_r1")).unwrap();

        let filtered = query_dashboard_filtered(&db, Some("all"), false, None, 50, true).unwrap();
        let ids: Vec<i64> = filtered.messages.iter().map(|m| m.id).collect();
        assert!(ids.contains(&y_unread), "yesterday unread should be included");
        assert!(!ids.contains(&y_read), "yesterday read should be excluded");
        assert!(ids.contains(&t_read), "today read should be included");
        assert!(ids.contains(&t_unread), "today unread should be included");

        let thread = query_chat_thread(&db, "111@c.us", 30).unwrap();
        assert_eq!(thread.len(), 4);
        assert_eq!(thread[0].direction, "in");
        assert_eq!(thread[3].direction, "out");
        assert_eq!(thread[3].text, "Got it!");

        let _ = std::fs::remove_dir_all(db.parent().unwrap());
    }
}
