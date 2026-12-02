//! Chat-history import and search.
//!
//! The product never talks to a chat client directly. Users (or a later,
//! explicitly consented decryption helper) place export files in a directory;
//! this module parses them into message rows and indexes the text with the same
//! Chinese tokenization used for documents.
//!
//! Supported inputs:
//! * `.jsonl` – one normalized message per line (our own exchange format);
//! * `.txt`   – QQ "消息管理器" text export and WeCom text exports;
//! * `.db` / `.sqlite` – a *decrypted copy* of a client message database; table
//!   and column names are discovered by name heuristics.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Instant;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::db::{now, Database};
use crate::error::Result;
use crate::platform::CancelFlag;
use crate::text;

pub const EXPORT_DIR_NAME: &str = "chat-export";

/// Where exports are read from when the user has not chosen a directory.
pub fn default_export_dir(data_dir: &Path) -> PathBuf {
    data_dir.join(EXPORT_DIR_NAME)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSource {
    pub id: i64,
    pub platform: String,
    pub account: String,
    pub export_path: String,
    pub message_count: i64,
    pub imported_at: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatHit {
    pub message_id: i64,
    pub source_id: i64,
    pub platform: String,
    pub export_path: String,
    pub conversation_id: String,
    pub conversation_name: Option<String>,
    pub sender_name: Option<String>,
    pub sent_at: Option<i64>,
    pub kind: String,
    pub snippet: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSearchPage {
    pub hits: Vec<ChatHit>,
    pub total_hits: i64,
    pub took_ms: u64,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChatSearchRequest {
    pub q: String,
    #[serde(default)]
    pub conversation: Option<String>,
    #[serde(default)]
    pub source_id: Option<i64>,
    #[serde(default)]
    pub limit: Option<i64>,
    #[serde(default)]
    pub offset: Option<i64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ImportReport {
    pub files_seen: i64,
    pub files_imported: i64,
    pub files_skipped: i64,
    pub messages: i64,
    pub failed: i64,
    pub took_ms: u64,
    pub details: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ParsedMessage {
    pub conversation_id: String,
    pub conversation_name: Option<String>,
    pub sender_id: Option<String>,
    pub sender_name: Option<String>,
    pub sent_at: Option<i64>,
    pub kind: String,
    pub text: String,
    pub extra: Option<String>,
    pub msg_uid: Option<String>,
}

#[derive(Debug, Clone)]
pub struct ParsedFile {
    pub platform: String,
    pub account: String,
    pub messages: Vec<ParsedMessage>,
}

fn platform_from_path(path: &Path) -> &'static str {
    let text = path.to_string_lossy().to_lowercase();
    if text.contains("wechat")
        || text.contains("weixin")
        || text.contains("msg") && text.contains("wxid")
    {
        "wechat"
    } else if text.contains("qq") || text.contains("nt_msg") || text.contains("chatmsg") {
        "qq"
    } else if text.contains("wxwork") || text.contains("wecom") {
        "wecom"
    } else {
        "import"
    }
}

fn account_from_path(path: &Path) -> String {
    path.parent()
        .and_then(|parent| parent.file_name())
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_default()
}

fn fingerprint(path: &Path) -> String {
    let meta = std::fs::metadata(path).ok();
    let size = meta.as_ref().map(|meta| meta.len()).unwrap_or(0);
    let mtime = meta
        .and_then(|meta| meta.modified().ok())
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    format!("{size}:{mtime}")
}

fn message_uid(message: &ParsedMessage) -> String {
    if let Some(uid) = &message.msg_uid {
        if !uid.is_empty() {
            return uid.clone();
        }
    }
    let mut hasher = Sha256::new();
    hasher.update(message.conversation_id.as_bytes());
    hasher.update(b"\x1f");
    hasher.update(message.sender_name.as_deref().unwrap_or(""));
    hasher.update(b"\x1f");
    if let Some(sent) = message.sent_at {
        hasher.update(sent.to_string().as_bytes());
    }
    hasher.update(b"\x1f");
    hasher.update(message.text.as_bytes());
    hex::encode(&hasher.finalize()[..16])
}

/// Parse one file; `None` means the format is not recognised.
pub fn parse_file(path: &Path) -> Result<Option<ParsedFile>> {
    let ext = path
        .extension()
        .map(|value| value.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let platform = platform_from_path(path).to_string();
    let account = account_from_path(path);
    match ext.as_str() {
        "jsonl" | "json" => Ok(Some(parse_jsonl(path, platform, account)?)),
        "txt" | "log" => Ok(Some(parse_text(path, platform, account)?)),
        "db" | "sqlite" | "sqlite3" => parse_sqlite(path, platform, account),
        _ => Ok(None),
    }
}

fn parse_jsonl(path: &Path, platform: String, account: String) -> Result<ParsedFile> {
    let content = std::fs::read_to_string(path)?;
    let mut messages = Vec::new();
    for line in content.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(value) = serde_json::from_str::<serde_json::Value>(line) else {
            continue;
        };
        let text = value
            .get("text")
            .and_then(|item| item.as_str())
            .unwrap_or("")
            .to_string();
        if text.trim().is_empty() {
            continue;
        }
        messages.push(ParsedMessage {
            conversation_id: value
                .get("conversationId")
                .and_then(|item| item.as_str())
                .unwrap_or("unknown")
                .to_string(),
            conversation_name: value
                .get("conversationName")
                .and_then(|item| item.as_str())
                .map(|item| item.to_string()),
            sender_id: value
                .get("senderId")
                .and_then(|item| item.as_str())
                .map(|item| item.to_string()),
            sender_name: value
                .get("senderName")
                .and_then(|item| item.as_str())
                .map(|item| item.to_string()),
            sent_at: value.get("sentAt").and_then(|item| item.as_i64()),
            kind: value
                .get("kind")
                .and_then(|item| item.as_str())
                .unwrap_or("text")
                .to_string(),
            text,
            extra: value.get("extra").map(|item| item.to_string()),
            msg_uid: value
                .get("msgUid")
                .and_then(|item| item.as_str())
                .map(|item| item.to_string()),
        });
    }
    Ok(ParsedFile {
        platform,
        account,
        messages,
    })
}

/// Extract `YYYY-MM-DD HH:MM:SS` and the remaining speaker text from a line.
fn split_timestamp(line: &str) -> Option<(i64, String)> {
    let trimmed = line.trim_start();
    if trimmed.len() < 19 || !trimmed.is_char_boundary(19) {
        return None;
    }
    let (stamp, rest) = trimmed.split_at(19);
    let parsed = chrono::NaiveDateTime::parse_from_str(stamp, "%Y-%m-%d %H:%M:%S").ok()?;
    Some((parsed.and_utc().timestamp(), rest.trim().to_string()))
}

fn parse_text(path: &Path, platform: String, account: String) -> Result<ParsedFile> {
    let content = std::fs::read_to_string(path).unwrap_or_default();
    let conversation_id = path
        .file_stem()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "unknown".to_string());
    let mut messages: Vec<ParsedMessage> = Vec::new();
    let mut current: Option<(i64, String, String)> = None; // ts, speaker, body

    let flush = |current: &mut Option<(i64, String, String)>, messages: &mut Vec<ParsedMessage>| {
        if let Some((sent_at, speaker, body)) = current.take() {
            let body = body.trim().to_string();
            if body.is_empty() {
                return;
            }
            let (sender_name, sender_id) = split_speaker(&speaker);
            messages.push(ParsedMessage {
                conversation_id: String::new(),
                conversation_name: None,
                sender_id,
                sender_name,
                sent_at: Some(sent_at),
                kind: "text".to_string(),
                text: body,
                extra: None,
                msg_uid: None,
            });
        }
    };

    for line in content.lines() {
        if line.trim().is_empty() {
            continue;
        }
        if line.contains("消息记录") || line.starts_with("===") || line.starts_with("---") {
            continue;
        }
        if let Some((sent_at, speaker)) = split_timestamp(line) {
            flush(&mut current, &mut messages);
            current = Some((sent_at, speaker, String::new()));
        } else if let Some((_, _, body)) = current.as_mut() {
            if !body.is_empty() {
                body.push('\n');
            }
            body.push_str(line.trim_end());
        }
    }
    flush(&mut current, &mut messages);
    for message in &mut messages {
        message.conversation_id = conversation_id.clone();
    }
    Ok(ParsedFile {
        platform,
        account,
        messages,
    })
}

/// `张三(123456)` → (`张三`, `123456`), `张三:` → (`张三`, None).
fn split_speaker(raw: &str) -> (Option<String>, Option<String>) {
    let raw = raw.trim_end_matches([':', '：']).trim();
    if let Some(open) = raw.rfind('(') {
        if raw.ends_with(')') {
            let name = raw[..open].trim().to_string();
            let id = raw[open + 1..raw.len() - 1].trim().to_string();
            return (
                (!name.is_empty()).then_some(name),
                (!id.is_empty()).then_some(id),
            );
        }
    }
    ((!raw.is_empty()).then(|| raw.to_string()), None)
}

fn column_index(columns: &[(String, String)], candidates: &[&str]) -> Option<usize> {
    // `columns` holds (name, declared type); compare the name, not the type.
    for (index, (name, _)) in columns.iter().enumerate() {
        let lower = name.to_lowercase();
        if candidates.iter().any(|candidate| lower == *candidate) {
            return Some(index);
        }
    }
    for (index, (name, _)) in columns.iter().enumerate() {
        let lower = name.to_lowercase();
        if candidates.iter().any(|candidate| lower.contains(candidate)) {
            return Some(index);
        }
    }
    None
}

fn value_text(value: Option<rusqlite::types::Value>) -> String {
    match value {
        Some(rusqlite::types::Value::Text(text)) => text,
        Some(rusqlite::types::Value::Integer(number)) => number.to_string(),
        Some(rusqlite::types::Value::Real(number)) => number.to_string(),
        Some(rusqlite::types::Value::Blob(bytes)) => String::from_utf8_lossy(&bytes).to_string(),
        _ => String::new(),
    }
}

fn value_i64(value: Option<rusqlite::types::Value>) -> Option<i64> {
    match value {
        Some(rusqlite::types::Value::Integer(number)) => Some(number),
        Some(rusqlite::types::Value::Real(number)) => Some(number as i64),
        Some(rusqlite::types::Value::Text(text)) => text.trim().parse::<i64>().ok(),
        _ => None,
    }
}

fn normalise_timestamp(value: Option<i64>) -> Option<i64> {
    match value {
        Some(value) if value > 10_000_000_000 => Some(value / 1000),
        Some(value) if value > 0 => Some(value),
        _ => None,
    }
}

fn map_kind(raw: Option<i64>) -> String {
    match raw {
        Some(3) | Some(2) => "image".to_string(),
        Some(49) | Some(24) => "file".to_string(),
        Some(34) => "voice".to_string(),
        Some(43) => "video".to_string(),
        Some(10000) => "system".to_string(),
        _ => "text".to_string(),
    }
}

fn parse_sqlite(path: &Path, platform: String, account: String) -> Result<Option<ParsedFile>> {
    let connection = match Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) {
        Ok(connection) => connection,
        Err(_) => return Ok(None),
    };
    let mut tables: Vec<String> = Vec::new();
    {
        let mut stmt = connection.prepare(
            "SELECT name FROM sqlite_master WHERE type='table' AND name NOT LIKE 'sqlite_%'",
        )?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
        for row in rows {
            tables.push(row?);
        }
    }

    let mut messages = Vec::new();
    for table in tables {
        let mut columns: Vec<(String, String)> = Vec::new();
        {
            let mut stmt = connection.prepare(&format!("PRAGMA table_info(\"{table}\")"))?;
            let rows = stmt.query_map([], |row| {
                Ok((row.get::<_, String>(1)?, row.get::<_, String>(2)?))
            })?;
            for row in rows {
                columns.push(row?);
            }
        }
        let Some(text_index) = column_index(
            &columns,
            &[
                "strcontent",
                "content",
                "msgcontent",
                "message",
                "msg",
                "text",
            ],
        ) else {
            continue;
        };
        let conversation_index = column_index(
            &columns,
            &[
                "strtalker",
                "talker",
                "conversationid",
                "chatid",
                "peer",
                "frienduin",
            ],
        );
        let sender_index = column_index(
            &columns,
            &[
                "sendername",
                "sender",
                "fromname",
                "nickname",
                "sendid",
                "fromid",
            ],
        );
        let time_index = column_index(
            &columns,
            &[
                "createtime",
                "create_time",
                "sent_at",
                "msgtime",
                "timestamp",
                "time",
            ],
        );
        let kind_index = column_index(&columns, &["msgtype", "type", "kind"]);
        let uid_index = column_index(&columns, &["localid", "msgid", "msgseq", "serverid", "id"]);

        let selection = |index: Option<usize>, fallback: &str| match index {
            Some(index) => format!("\"{}\"", columns[index].0),
            None => fallback.to_string(),
        };
        let text_column = format!("\"{}\"", columns[text_index].0);
        let sql = format!(
            "SELECT rowid, {text_column}, {conv}, {sender}, {time}, {kind}, {uid} FROM \"{table}\" LIMIT 200000",
            conv = selection(conversation_index, "''"),
            sender = selection(sender_index, "''"),
            time = selection(time_index, "NULL"),
            kind = selection(kind_index, "NULL"),
            uid = selection(uid_index, "NULL"),
        );
        let mut stmt = match connection.prepare(&sql) {
            Ok(stmt) => stmt,
            Err(_) => continue,
        };
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<rusqlite::types::Value>>(1)?,
                row.get::<_, Option<rusqlite::types::Value>>(2)?,
                row.get::<_, Option<rusqlite::types::Value>>(3)?,
                row.get::<_, Option<rusqlite::types::Value>>(4)?,
                row.get::<_, Option<rusqlite::types::Value>>(5)?,
                row.get::<_, Option<rusqlite::types::Value>>(6)?,
            ))
        })?;
        for row in rows {
            let (rowid, text, conversation, sender, sent_at, kind, uid) = row?;
            let text = value_text(text).trim().to_string();
            if text.is_empty() {
                continue;
            }
            messages.push(ParsedMessage {
                conversation_id: {
                    let conversation = value_text(conversation);
                    if conversation.is_empty() {
                        table.clone()
                    } else {
                        conversation
                    }
                },
                conversation_name: None,
                sender_id: None,
                sender_name: {
                    let sender = value_text(sender);
                    (!sender.is_empty()).then_some(sender)
                },
                sent_at: normalise_timestamp(value_i64(sent_at)),
                kind: map_kind(value_i64(kind)),
                text,
                extra: None,
                msg_uid: Some(match value_text(uid) {
                    uid if uid.is_empty() => format!("{table}:{rowid}"),
                    uid => format!("{table}:{uid}"),
                }),
            });
        }
    }

    if messages.is_empty() {
        return Ok(None);
    }
    Ok(Some(ParsedFile {
        platform,
        account,
        messages,
    }))
}

fn upsert_source(
    conn: &Connection,
    parsed: &ParsedFile,
    path: &str,
    fingerprint: &str,
) -> Result<(i64, bool)> {
    let existing: Option<(i64, String)> = conn
        .query_row(
            "SELECT id, fingerprint FROM chat_sources
              WHERE platform = ?1 AND account = ?2 AND export_path = ?3",
            params![parsed.platform, parsed.account, path],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let at = now();
    match existing {
        Some((id, previous)) => {
            if previous == fingerprint {
                return Ok((id, false));
            }
            conn.execute(
                "UPDATE chat_sources SET fingerprint = ?2, imported_at = ?3 WHERE id = ?1",
                params![id, fingerprint, at],
            )?;
            Ok((id, true))
        }
        None => {
            conn.execute(
                "INSERT INTO chat_sources(platform, account, export_path, fingerprint, imported_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![parsed.platform, parsed.account, path, fingerprint, at],
            )?;
            Ok((conn.last_insert_rowid(), true))
        }
    }
}

fn replace_messages(conn: &Connection, source_id: i64, messages: &[ParsedMessage]) -> Result<i64> {
    conn.execute(
        "DELETE FROM chat_messages_fts WHERE rowid IN
            (SELECT id FROM chat_messages WHERE source_id = ?1)",
        params![source_id],
    )?;
    conn.execute(
        "DELETE FROM chat_messages_trigram WHERE rowid IN
            (SELECT id FROM chat_messages WHERE source_id = ?1)",
        params![source_id],
    )?;
    conn.execute(
        "DELETE FROM chat_messages WHERE source_id = ?1",
        params![source_id],
    )?;

    let mut seen: HashSet<String> = HashSet::new();
    let mut inserted = 0i64;
    for message in messages {
        let uid = message_uid(message);
        if !seen.insert(uid.clone()) {
            continue;
        }
        conn.execute(
            "INSERT OR IGNORE INTO chat_messages(
                 source_id, conversation_id, conversation_name, sender_id, sender_name,
                 sent_at, kind, text, extra, msg_uid)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                source_id,
                message.conversation_id,
                message.conversation_name,
                message.sender_id,
                message.sender_name,
                message.sent_at,
                message.kind,
                message.text,
                message.extra,
                uid,
            ],
        )?;
        let rowid = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO chat_messages_fts(rowid, text) VALUES (?1, ?2)",
            params![rowid, text::index_body(&message.text)],
        )?;
        conn.execute(
            "INSERT INTO chat_messages_trigram(rowid, text) VALUES (?1, ?2)",
            params![rowid, text::normalize(&message.text)],
        )?;
        inserted += 1;
    }
    conn.execute(
        "UPDATE chat_sources SET message_count = ?2 WHERE id = ?1",
        params![source_id, inserted],
    )?;
    Ok(inserted)
}

/// Import every recognised file below `dir`.
pub fn import_dir(db: &Database, dir: &Path, cancel: &CancelFlag) -> Result<ImportReport> {
    let started = Instant::now();
    let mut report = ImportReport::default();
    if !dir.is_dir() {
        return Ok(report);
    }
    let mut files: Vec<PathBuf> = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&current) else {
            continue;
        };
        for entry in entries.flatten() {
            if cancel.is_cancelled() {
                break;
            }
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let ext = path
                .extension()
                .map(|value| value.to_string_lossy().to_lowercase())
                .unwrap_or_default();
            if matches!(
                ext.as_str(),
                "jsonl" | "json" | "txt" | "log" | "db" | "sqlite" | "sqlite3"
            ) {
                files.push(path);
            }
        }
    }
    files.sort();
    report.files_seen = files.len() as i64;

    for path in files {
        if cancel.is_cancelled() {
            break;
        }
        let parsed = match parse_file(&path) {
            Ok(Some(parsed)) => parsed,
            Ok(None) => {
                report.files_skipped += 1;
                continue;
            }
            Err(error) => {
                report.failed += 1;
                report.details.push(format!(
                    "{}: {}{}",
                    path.display(),
                    error.message(),
                    error
                        .detail()
                        .map(|detail| format!(" ({detail})"))
                        .unwrap_or_default()
                ));
                continue;
            }
        };
        if parsed.messages.is_empty() {
            report.files_skipped += 1;
            continue;
        }
        let display = path.display().to_string();
        let print = fingerprint(&path);
        let mut conn = db.writer()?;
        let tx = conn.transaction()?;
        match upsert_source(&tx, &parsed, &display, &print) {
            Ok((source_id, changed)) => {
                if !changed {
                    report.files_skipped += 1;
                    continue;
                }
                match replace_messages(&tx, source_id, &parsed.messages) {
                    Ok(count) => {
                        report.files_imported += 1;
                        report.messages += count;
                    }
                    Err(error) => {
                        report.failed += 1;
                        report
                            .details
                            .push(format!("{}: {}", path.display(), error.message()));
                    }
                }
            }
            Err(error) => {
                report.failed += 1;
                report
                    .details
                    .push(format!("{}: {}", path.display(), error.message()));
            }
        }
        tx.commit()?;
    }
    report.took_ms = started.elapsed().as_millis() as u64;
    Ok(report)
}

pub fn list_sources(conn: &Connection) -> Result<Vec<ChatSource>> {
    let mut stmt = conn.prepare(
        "SELECT id, platform, account, export_path, message_count, imported_at
           FROM chat_sources ORDER BY imported_at DESC, id DESC",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(ChatSource {
            id: row.get(0)?,
            platform: row.get(1)?,
            account: row.get(2)?,
            export_path: row.get(3)?,
            message_count: row.get(4)?,
            imported_at: row.get(5)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub fn remove_source(conn: &Connection, source_id: i64) -> Result<()> {
    conn.execute(
        "DELETE FROM chat_messages_fts WHERE rowid IN
            (SELECT id FROM chat_messages WHERE source_id = ?1)",
        params![source_id],
    )?;
    conn.execute(
        "DELETE FROM chat_messages_trigram WHERE rowid IN
            (SELECT id FROM chat_messages WHERE source_id = ?1)",
        params![source_id],
    )?;
    conn.execute(
        "DELETE FROM chat_messages WHERE source_id = ?1",
        params![source_id],
    )?;
    conn.execute("DELETE FROM chat_sources WHERE id = ?1", params![source_id])?;
    Ok(())
}

pub fn search(conn: &Connection, request: &ChatSearchRequest) -> Result<ChatSearchPage> {
    let started = Instant::now();
    let plan = text::plan_query(&request.q);
    let limit = request.limit.unwrap_or(30).clamp(1, 200);
    let offset = request.offset.unwrap_or(0).max(0);
    let mut page = ChatSearchPage::default();

    let Some(expr) = plan
        .bigram_expr
        .clone()
        .or_else(|| plan.trigram_expr.clone())
    else {
        return Ok(page);
    };
    let table = if plan.bigram_expr.is_some() {
        "chat_messages_fts"
    } else {
        "chat_messages_trigram"
    };

    // Optional filters use NULL-tolerant comparisons so the parameter numbers
    // stay stable whether or not a filter is supplied.
    let filters = " AND (?4 IS NULL OR m.conversation_id = ?4)
                    AND (?5 IS NULL OR m.source_id = ?5)";
    let count_sql = format!(
        "SELECT count(*) FROM {table} f
           JOIN chat_messages m ON m.id = f.rowid
          WHERE {table} MATCH ?1{filters}"
    );
    let sql = format!(
        "SELECT m.id, m.source_id, s.platform, s.export_path, m.conversation_id,
                m.conversation_name, m.sender_name, m.sent_at, m.kind, m.text
           FROM {table} f
           JOIN chat_messages m ON m.id = f.rowid
           JOIN chat_sources s ON s.id = m.source_id
          WHERE {table} MATCH ?1{filters}
          ORDER BY bm25({table})
          LIMIT ?2 OFFSET ?3"
    );

    let values: Vec<Box<dyn rusqlite::ToSql>> = vec![
        Box::new(expr.clone()),
        Box::new(limit),
        Box::new(offset),
        Box::new(request.conversation.clone()),
        Box::new(request.source_id),
    ];

    let params_ref: Vec<&dyn rusqlite::ToSql> = values.iter().map(|value| value.as_ref()).collect();
    page.total_hits = conn.query_row(&count_sql, params_ref.as_slice(), |row| row.get(0))?;
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_ref.as_slice(), |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, String>(2)?,
            row.get::<_, String>(3)?,
            row.get::<_, String>(4)?,
            row.get::<_, Option<String>>(5)?,
            row.get::<_, Option<String>>(6)?,
            row.get::<_, Option<i64>>(7)?,
            row.get::<_, String>(8)?,
            row.get::<_, String>(9)?,
        ))
    })?;
    for row in rows {
        let (
            message_id,
            source_id,
            platform,
            export_path,
            conversation_id,
            conversation_name,
            sender_name,
            sent_at,
            kind,
            body,
        ) = row?;
        page.hits.push(ChatHit {
            message_id,
            source_id,
            platform,
            export_path,
            conversation_id,
            conversation_name,
            sender_name,
            sent_at,
            kind,
            snippet: text::make_snippet(&body, &plan.terms, 160),
        });
    }
    page.took_ms = started.elapsed().as_millis() as u64;
    Ok(page)
}
