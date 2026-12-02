use rusqlite::{params, Connection, OptionalExtension};

use crate::db::now;
use crate::error::Result;
use crate::model::{Confidence, DiscoveredSource, Source, SourceKind, SourceState};

fn parse_json_array(value: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(value).unwrap_or_default()
}

/// Insert or refresh a discovered source.
///
/// User intent (`enabled`) and the last health state are preserved across
/// restarts; rule metadata is refreshed so a newer rule version wins.
pub fn upsert(conn: &Connection, source: &DiscoveredSource, scan_time: &str) -> Result<i64> {
    // Must match the keys produced by the scanner, which walks `display_path`.
    let root_key = crate::paths::key_for_display(&source.root);
    let existing: Option<i64> = conn
        .query_row(
            "SELECT id FROM sources WHERE root_key = ?1",
            params![root_key],
            |row| row.get(0),
        )
        .optional()?;

    let app_ids = serde_json::to_string(&source.app_ids).unwrap_or_else(|_| "[]".into());
    let evidence = serde_json::to_string(&source.evidence).unwrap_or_else(|_| "[]".into());

    match existing {
        Some(id) => {
            conn.execute(
                "UPDATE sources
                    SET rule_id = ?2, rule_version = ?3, label = ?4, kind = ?5,
                        app_ids = ?6, display_path = ?7, confidence = ?8,
                        evidence = ?9, whole_drive = ?10, updated_at = ?11
                  WHERE id = ?1",
                params![
                    id,
                    source.rule_id,
                    source.rule_version,
                    source.label,
                    source.kind.as_str(),
                    app_ids,
                    source.display_path,
                    source.confidence.as_str(),
                    evidence,
                    if source.whole_drive { 1 } else { 0 },
                    scan_time,
                ],
            )?;
            Ok(id)
        }
        None => {
            conn.execute(
                "INSERT INTO sources
                    (rule_id, rule_version, label, kind, app_ids, root_key, display_path,
                     enabled, confidence, evidence, state, whole_drive, ocr_images,
                     created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 1, ?8, ?9, 'pending', ?10, ?11, ?12, ?12)",
                params![
                    source.rule_id,
                    source.rule_version,
                    source.label,
                    source.kind.as_str(),
                    app_ids,
                    root_key,
                    source.display_path,
                    source.confidence.as_str(),
                    evidence,
                    if source.whole_drive { 1 } else { 0 },
                    if source.ocr_images { 1 } else { 0 },
                    now(),
                ],
            )?;
            Ok(conn.last_insert_rowid())
        }
    }
}

fn row_to_source(row: &rusqlite::Row<'_>) -> rusqlite::Result<Source> {
    let app_ids: String = row.get("app_ids")?;
    let evidence: String = row.get("evidence")?;
    let kind: String = row.get("kind")?;
    let confidence: String = row.get("confidence")?;
    let state: String = row.get("state")?;
    Ok(Source {
        id: row.get("id")?,
        rule_id: row.get("rule_id")?,
        rule_version: row.get::<_, i64>("rule_version")? as u32,
        label: row.get("label")?,
        kind: SourceKind::parse(&kind),
        app_ids: parse_json_array(&app_ids),
        root_key: row.get("root_key")?,
        display_path: row.get("display_path")?,
        enabled: row.get::<_, i64>("enabled")? != 0,
        confidence: Confidence::parse(&confidence),
        evidence: parse_json_array(&evidence),
        state: SourceState::parse(&state),
        last_success_scan: row.get("last_success_scan")?,
        file_count: row.get("file_count")?,
        doc_count: row.get("doc_count")?,
        whole_drive: row.get::<_, i64>("whole_drive")? != 0,
        ocr_images: row.get::<_, i64>("ocr_images")? != 0,
    })
}

pub fn list(conn: &Connection, include_disabled: bool) -> Result<Vec<Source>> {
    let sql = format!(
        "SELECT s.*,
                (SELECT count(*) FROM file_source_links l
                  JOIN file_paths p ON p.id = l.path_id
                 WHERE l.source_id = s.id AND l.active = 1 AND p.deleted_at IS NULL) AS file_count,
                (SELECT count(*) FROM file_source_links l
                  JOIN file_paths p ON p.id = l.path_id
                 WHERE l.source_id = s.id AND l.active = 1 AND p.deleted_at IS NULL
                   AND p.content_id IS NOT NULL) AS doc_count
           FROM sources s
          {}
          ORDER BY s.enabled DESC, s.label COLLATE NOCASE",
        if include_disabled {
            ""
        } else {
            "WHERE s.enabled = 1"
        }
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map([], row_to_source)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub fn get(conn: &Connection, id: i64) -> Result<Option<Source>> {
    let mut stmt = conn.prepare(
        "SELECT s.*,
                (SELECT count(*) FROM file_source_links l
                  JOIN file_paths p ON p.id = l.path_id
                 WHERE l.source_id = s.id AND l.active = 1 AND p.deleted_at IS NULL) AS file_count,
                (SELECT count(*) FROM file_source_links l
                  JOIN file_paths p ON p.id = l.path_id
                 WHERE l.source_id = s.id AND l.active = 1 AND p.deleted_at IS NULL
                   AND p.content_id IS NOT NULL) AS doc_count
           FROM sources s WHERE s.id = ?1",
    )?;
    let source = stmt.query_row(params![id], row_to_source).optional()?;
    Ok(source)
}

pub fn set_enabled(conn: &Connection, id: i64, enabled: bool) -> Result<()> {
    conn.execute(
        "UPDATE sources SET enabled = ?2, state = ?3, updated_at = ?4 WHERE id = ?1",
        params![
            id,
            if enabled { 1 } else { 0 },
            if enabled { "pending" } else { "disabled" },
            now()
        ],
    )?;
    // Disabling a source immediately removes its paths from every search surface
    // while keeping the row so the user's choice survives rediscovery.
    conn.execute(
        "UPDATE file_source_links SET active = ?2 WHERE source_id = ?1",
        params![id, if enabled { 1 } else { 0 }],
    )?;
    if !enabled {
        conn.execute(
            "UPDATE file_paths SET deleted_at = ?2
              WHERE id IN (SELECT path_id FROM file_source_links WHERE source_id = ?1)
                AND NOT EXISTS (
                    SELECT 1 FROM file_source_links l
                     WHERE l.path_id = file_paths.id AND l.active = 1
                )",
            params![id, now()],
        )?;
    }
    Ok(())
}

pub fn set_state(conn: &Connection, id: i64, state: SourceState) -> Result<()> {
    conn.execute(
        "UPDATE sources SET state = ?2, updated_at = ?3 WHERE id = ?1",
        params![id, state.as_str(), now()],
    )?;
    Ok(())
}

/// Toggle image OCR for one source and schedule a rescan so the change applies.
pub fn set_ocr_images(conn: &Connection, id: i64, enabled: bool) -> Result<()> {
    conn.execute(
        "UPDATE sources SET ocr_images = ?2, state = 'pending', updated_at = ?3 WHERE id = ?1",
        params![id, if enabled { 1 } else { 0 }, now()],
    )?;
    Ok(())
}

pub fn mark_scanned(conn: &Connection, id: i64, state: SourceState) -> Result<()> {
    conn.execute(
        "UPDATE sources SET state = ?2, last_success_scan = ?3, updated_at = ?3 WHERE id = ?1",
        params![id, state.as_str(), now()],
    )?;
    Ok(())
}

pub fn enabled_ids(conn: &Connection) -> Result<Vec<i64>> {
    let mut stmt = conn.prepare("SELECT id FROM sources WHERE enabled = 1 ORDER BY id")?;
    let rows = stmt.query_map([], |row| row.get::<_, i64>(0))?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Roots that are already covered by an enabled source, used to collapse
/// overlapping discoveries onto a single physical scan.
pub fn enabled_roots(conn: &Connection) -> Result<Vec<(i64, String)>> {
    let mut stmt = conn
        .prepare("SELECT id, root_key FROM sources WHERE enabled = 1 ORDER BY length(root_key)")?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Drop sources whose directory no longer exists, except manual ones.
pub fn remove_vanished(conn: &Connection) -> Result<Vec<String>> {
    let mut stmt = conn
        .prepare("SELECT id, display_path FROM sources WHERE kind != 'manual' AND enabled = 1")?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut vanished = Vec::new();
    for row in rows {
        let (id, display) = row?;
        if !std::path::Path::new(&display).exists() {
            vanished.push(display);
            conn.execute("DELETE FROM sources WHERE id = ?1", params![id])?;
        }
    }
    Ok(vanished)
}
