use rusqlite::{params, Connection, OptionalExtension};

use crate::error::Result;
use crate::model::{ScanRequest, ScanState, ScanStatus, ScanTrigger};

pub fn create(conn: &Connection, request: &ScanRequest, at: &str) -> Result<i64> {
    let source_ids = serde_json::to_string(&request.source_ids).unwrap_or_else(|_| "[]".into());
    conn.execute(
        "INSERT INTO scans(trigger, state, source_ids, started_at, finished_at, processed,
                           discovered, error_count, error_summary, complete_enumeration)
         VALUES (?1, 'queued', ?2, NULL, NULL, 0, 0, 0, NULL, ?3)",
        params![request.trigger.as_str(), source_ids, at],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn mark_running(conn: &Connection, id: i64, at: &str) -> Result<()> {
    conn.execute(
        "UPDATE scans SET state = 'running', started_at = ?2 WHERE id = ?1",
        params![id, at],
    )?;
    Ok(())
}

pub fn update_progress(
    conn: &Connection,
    id: i64,
    processed: i64,
    discovered: i64,
    error_count: i64,
    error_summary: Option<&str>,
) -> Result<()> {
    conn.execute(
        "UPDATE scans SET processed = ?2, discovered = ?3, error_count = ?4, error_summary = ?5
          WHERE id = ?1",
        params![id, processed, discovered, error_count, error_summary],
    )?;
    Ok(())
}

pub fn finish(
    conn: &Connection,
    id: i64,
    state: ScanState,
    complete_enumeration: bool,
    at: &str,
) -> Result<()> {
    conn.execute(
        "UPDATE scans SET state = ?2, finished_at = ?3, complete_enumeration = ?4 WHERE id = ?1",
        params![
            id,
            state.as_str(),
            at,
            if complete_enumeration { 1 } else { 0 }
        ],
    )?;
    Ok(())
}

fn row_to_status(row: &rusqlite::Row<'_>) -> rusqlite::Result<ScanStatus> {
    let source_ids: String = row.get("source_ids")?;
    Ok(ScanStatus {
        scan_id: row.get("id")?,
        trigger: ScanTrigger::parse(&row.get::<_, String>("trigger")?),
        state: ScanState::parse(&row.get::<_, String>("state")?),
        phase: String::new(),
        started_at: row.get("started_at")?,
        finished_at: row.get("finished_at")?,
        processed: row.get("processed")?,
        discovered: row.get("discovered")?,
        error_count: row.get("error_count")?,
        error_summary: row.get("error_summary")?,
        source_ids: serde_json::from_str(&source_ids).unwrap_or_default(),
    })
}

pub fn status(conn: &Connection, id: i64) -> Result<Option<ScanStatus>> {
    let mut stmt = conn.prepare("SELECT * FROM scans WHERE id = ?1")?;
    let row = stmt.query_row(params![id], row_to_status).optional()?;
    Ok(row)
}

pub fn latest(conn: &Connection) -> Result<Option<ScanStatus>> {
    let mut stmt = conn.prepare("SELECT * FROM scans ORDER BY id DESC LIMIT 1")?;
    let row = stmt.query_row([], row_to_status).optional()?;
    Ok(row)
}

/// Scans that were started but never finished, used for crash recovery.
pub fn unfinished(conn: &Connection) -> Result<Vec<i64>> {
    let mut stmt =
        conn.prepare("SELECT id FROM scans WHERE state IN ('queued', 'running') ORDER BY id")?;
    let rows = stmt.query_map([], |row| row.get::<_, i64>(0))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub fn last_success(conn: &Connection) -> Result<Option<String>> {
    let at: Option<String> = conn
        .query_row(
            "SELECT finished_at FROM scans WHERE state = 'completed' AND finished_at IS NOT NULL
              ORDER BY id DESC LIMIT 1",
            [],
            |row| row.get(0),
        )
        .optional()?;
    Ok(at)
}
