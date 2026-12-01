use rusqlite::{params, Connection, OptionalExtension};

use crate::error::Result;

/// One extracted text unit with its back-reference.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChunkInput {
    pub text: String,
    pub locator: serde_json::Value,
    pub kind: String,
    pub lang: Option<String>,
}

/// Find or create the content row for a file hash.
pub fn get_or_create(
    conn: &Connection,
    sha256: &str,
    byte_size: i64,
    format: &str,
    at: &str,
) -> Result<i64> {
    let existing: Option<i64> = conn
        .query_row(
            "SELECT id FROM contents WHERE sha256 = ?1",
            params![sha256],
            |row| row.get(0),
        )
        .optional()?;
    if let Some(id) = existing {
        return Ok(id);
    }
    conn.execute(
        "INSERT INTO contents(sha256, byte_size, format, extract_state, extractor_version,
                              active_extraction_id, created_at, updated_at)
         VALUES (?1, ?2, ?3, 'pending', NULL, NULL, ?4, ?4)",
        params![sha256, byte_size, format, at],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn active_extraction(conn: &Connection, content_id: i64) -> Result<Option<i64>> {
    let id: Option<i64> = conn.query_row(
        "SELECT active_extraction_id FROM contents WHERE id = ?1",
        params![content_id],
        |row| row.get(0),
    )?;
    Ok(id)
}

pub fn extract_state(conn: &Connection, content_id: i64) -> Result<Option<String>> {
    let state = conn
        .query_row(
            "SELECT extract_state FROM contents WHERE id = ?1",
            params![content_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(state)
}

pub fn format_of(conn: &Connection, content_id: i64) -> Result<Option<String>> {
    let format = conn
        .query_row(
            "SELECT format FROM contents WHERE id = ?1",
            params![content_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(format)
}

pub fn begin_extraction(
    conn: &Connection,
    content_id: i64,
    extractor_version: &str,
    at: &str,
) -> Result<i64> {
    conn.execute(
        "INSERT INTO extractions(content_id, extractor_version, status, started_at, chunk_count)
         VALUES (?1, ?2, 'running', ?3, 0)",
        params![content_id, extractor_version, at],
    )?;
    Ok(conn.last_insert_rowid())
}

/// Atomically publish a finished extraction: chunks, FTS and the active pointer
/// move together so readers never observe a half-written body.
pub fn finish_extraction(
    conn: &Connection,
    extraction_id: i64,
    content_id: i64,
    chunks: &[ChunkInput],
    status: &str,
    error_code: Option<&str>,
    at: &str,
) -> Result<usize> {
    let previous: Option<i64> = conn.query_row(
        "SELECT active_extraction_id FROM contents WHERE id = ?1",
        params![content_id],
        |row| row.get(0),
    )?;

    if let Some(old) = previous {
        if old != extraction_id {
            delete_chunks(conn, old)?;
        }
    }

    for (ordinal, chunk) in chunks.iter().enumerate() {
        conn.execute(
            "INSERT INTO chunks(extraction_id, content_id, ordinal, text, locator_json, lang, kind)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                extraction_id,
                content_id,
                ordinal as i64,
                chunk.text,
                chunk.locator.to_string(),
                chunk.lang,
                chunk.kind,
            ],
        )?;
        let chunk_id = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO chunk_fts(rowid, body) VALUES (?1, ?2)",
            params![chunk_id, crate::text::index_body(&chunk.text)],
        )?;
        conn.execute(
            "INSERT INTO chunk_trigram(rowid, body) VALUES (?1, ?2)",
            params![chunk_id, crate::text::normalize(&chunk.text)],
        )?;
    }

    conn.execute(
        "UPDATE extractions SET status = ?2, error_code = ?3, finished_at = ?4, chunk_count = ?5
          WHERE id = ?1",
        params![extraction_id, status, error_code, at, chunks.len() as i64],
    )?;
    let extract_state = match status {
        "ok" => "extracted",
        "partial" => "extracted",
        "unsupported" => "metadata_only",
        _ => "failed",
    };
    conn.execute(
        "UPDATE contents
            SET extract_state = ?2, active_extraction_id = ?3, extractor_version = ?4, updated_at = ?5
          WHERE id = ?1",
        params![
            content_id,
            extract_state,
            if status == "failed" || status == "unsupported" {
                previous
            } else {
                Some(extraction_id)
            },
            None::<String>,
            at
        ],
    )?;
    Ok(chunks.len())
}

pub fn mark_failed(
    conn: &Connection,
    content_id: i64,
    extraction_id: Option<i64>,
    error_code: &str,
    at: &str,
) -> Result<()> {
    if let Some(id) = extraction_id {
        conn.execute(
            "UPDATE extractions SET status = 'failed', error_code = ?2, finished_at = ?3 WHERE id = ?1",
            params![id, error_code, at],
        )?;
    }
    conn.execute(
        "UPDATE contents SET extract_state = 'failed', updated_at = ?2 WHERE id = ?1",
        params![content_id, at],
    )?;
    Ok(())
}

pub fn delete_chunks(conn: &Connection, extraction_id: i64) -> Result<()> {
    let mut ids: Vec<i64> = Vec::new();
    {
        let mut stmt = conn.prepare("SELECT id FROM chunks WHERE extraction_id = ?1")?;
        let rows = stmt.query_map(params![extraction_id], |row| row.get::<_, i64>(0))?;
        for row in rows {
            ids.push(row?);
        }
    }
    for id in ids {
        conn.execute("DELETE FROM chunk_fts WHERE rowid = ?1", params![id])?;
        conn.execute("DELETE FROM chunk_trigram WHERE rowid = ?1", params![id])?;
    }
    conn.execute(
        "DELETE FROM chunks WHERE extraction_id = ?1",
        params![extraction_id],
    )?;
    Ok(())
}

/// Every chunk that is currently visible for a content row.
pub fn active_chunks(conn: &Connection, content_id: i64) -> Result<Vec<(i64, String)>> {
    let active: Option<i64> = conn.query_row(
        "SELECT active_extraction_id FROM contents WHERE id = ?1",
        params![content_id],
        |row| row.get(0),
    )?;
    let Some(active) = active else {
        return Ok(Vec::new());
    };
    let mut stmt =
        conn.prepare("SELECT id, text FROM chunks WHERE extraction_id = ?1 ORDER BY ordinal")?;
    let rows = stmt.query_map(params![active], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub fn counts(conn: &Connection) -> Result<(i64, i64, i64)> {
    let contents: i64 = conn.query_row("SELECT count(*) FROM contents", [], |row| row.get(0))?;
    let chunks: i64 = conn.query_row("SELECT count(*) FROM chunks", [], |row| row.get(0))?;
    let files: i64 = conn.query_row(
        "SELECT count(*) FROM file_paths WHERE deleted_at IS NULL",
        [],
        |row| row.get(0),
    )?;
    Ok((files, contents, chunks))
}
