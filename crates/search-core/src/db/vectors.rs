use rusqlite::{params, Connection, OptionalExtension};

use crate::error::{CoreError, Result};
use crate::providers::{decode_vector, encode_vector, EmbeddingProfile};

/// Largest number of vectors the first version keeps in memory for an exact
/// scan. Beyond this the UI reports partial semantic coverage; full-text search
/// still covers every source (plan §7.2).
pub const MAX_VECTORS_IN_MEMORY: usize = 50_000;
/// Memory budget for one semantic scan.
pub const MAX_VECTOR_BYTES: usize = 256 * 1024 * 1024;

/// Find or create the profile row, enforcing a stable dimension.
pub fn upsert_profile(conn: &Connection, profile: &EmbeddingProfile) -> Result<i64> {
    let existing: Option<(i64, i64)> = conn
        .query_row(
            "SELECT id, dims FROM model_profiles
              WHERE kind = 'embedding' AND provider_kind = ?1 AND model_name = ?2
                AND model_revision = ?3",
            params![profile.provider, profile.model, profile.revision],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;

    if let Some((id, dims)) = existing {
        if dims != profile.dims as i64 && dims > 0 {
            return Err(CoreError::new(
                crate::error::ErrorKind::Conflict,
                format!(
                    "embedding profile {} was stored with {dims} dimensions, provider now reports {}",
                    profile.label(),
                    profile.dims
                ),
            ));
        }
        return Ok(id);
    }

    conn.execute(
        "INSERT INTO model_profiles(kind, provider_kind, model_name, model_revision, dims,
                                    normalization, chunker_version, base_url, enabled,
                                    created_at, updated_at)
         VALUES ('embedding', ?1, ?2, ?3, ?4, ?5, 'v1', '', 1, ?6, ?6)",
        params![
            profile.provider,
            profile.model,
            profile.revision,
            profile.dims as i64,
            if profile.normalize { "l2" } else { "none" },
            crate::db::now()
        ],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn profile_dims(conn: &Connection, profile_id: i64) -> Result<Option<usize>> {
    let dims: Option<i64> = conn
        .query_row(
            "SELECT dims FROM model_profiles WHERE id = ?1",
            params![profile_id],
            |row| row.get(0),
        )
        .optional()?;
    Ok(dims.map(|value| value as usize))
}

pub fn put(conn: &Connection, profile_id: i64, chunk_id: i64, vector: &[f32]) -> Result<()> {
    conn.execute(
        "INSERT INTO embeddings(chunk_id, profile_id, vector, created_at)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(chunk_id, profile_id) DO UPDATE SET vector = ?3, created_at = ?4",
        params![
            chunk_id,
            profile_id,
            encode_vector(vector),
            crate::db::now()
        ],
    )?;
    Ok(())
}

pub fn count(conn: &Connection, profile_id: i64) -> Result<i64> {
    let count: i64 = conn.query_row(
        "SELECT count(*) FROM embeddings WHERE profile_id = ?1",
        params![profile_id],
        |row| row.get(0),
    )?;
    Ok(count)
}

/// Chunks that still need a vector for this profile, in a stable order.
pub fn missing_chunks(
    conn: &Connection,
    profile_id: i64,
    limit: usize,
) -> Result<Vec<(i64, i64, String)>> {
    let mut stmt = conn.prepare(
        "SELECT c.id, c.content_id, c.text
           FROM chunks c
          WHERE NOT EXISTS (
                SELECT 1 FROM embeddings e
                 WHERE e.chunk_id = c.id AND e.profile_id = ?1
          )
          ORDER BY c.id
          LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![profile_id, limit as i64], |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, String>(2)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Load vectors for an exact in-memory scan, bounded by count and bytes.
///
/// Returns `(chunk_id, vector)` pairs. The caller reports partial coverage when
/// the profile has more vectors than the budget allows.
pub fn load_for_scan(conn: &Connection, profile_id: i64) -> Result<Vec<(i64, Vec<f32>)>> {
    let dims = profile_dims(conn, profile_id)?.unwrap_or(0);
    if dims == 0 {
        return Ok(Vec::new());
    }
    let max_by_memory = (MAX_VECTOR_BYTES / (dims * 4)).max(1);
    let limit = MAX_VECTORS_IN_MEMORY.min(max_by_memory);
    let mut stmt = conn.prepare(
        "SELECT chunk_id, vector FROM embeddings WHERE profile_id = ?1 ORDER BY chunk_id LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![profile_id, limit as i64], |row| {
        Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (chunk_id, bytes) = row?;
        if let Some(values) = decode_vector(&bytes) {
            if values.len() == dims {
                out.push((chunk_id, values));
            }
        }
    }
    Ok(out)
}

/// Look up an existing profile without creating one (read paths must not write).
pub fn find_profile(conn: &Connection, profile: &EmbeddingProfile) -> Result<Option<i64>> {
    let id: Option<i64> = conn
        .query_row(
            "SELECT id FROM model_profiles
              WHERE kind = 'embedding' AND provider_kind = ?1 AND model_name = ?2
                AND model_revision = ?3 AND dims = ?4",
            params![
                profile.provider,
                profile.model,
                profile.revision,
                profile.dims as i64
            ],
            |row| row.get(0),
        )
        .optional()?;
    Ok(id)
}

/// Count chunks that still need a vector for this profile.
pub fn count_missing(conn: &Connection, profile_id: i64) -> Result<i64> {
    let count: i64 = conn.query_row(
        "SELECT count(*) FROM chunks c
          WHERE NOT EXISTS (
                SELECT 1 FROM embeddings e
                 WHERE e.chunk_id = c.id AND e.profile_id = ?1
          )",
        params![profile_id],
        |row| row.get(0),
    )?;
    Ok(count)
}

/// Text and locator for the given chunk ids, used to build semantic snippets.
pub fn chunk_texts(
    conn: &Connection,
    chunk_ids: &[i64],
) -> Result<std::collections::HashMap<i64, (String, Option<serde_json::Value>)>> {
    let mut map = std::collections::HashMap::new();
    if chunk_ids.is_empty() {
        return Ok(map);
    }
    let sql = format!(
        "SELECT id, text, locator_json FROM chunks WHERE id IN ({})",
        vec!["?"; chunk_ids.len()].join(",")
    );
    let mut stmt = conn.prepare(&sql)?;
    let values: Vec<rusqlite::types::Value> = chunk_ids
        .iter()
        .map(|id| rusqlite::types::Value::Integer(*id))
        .collect();
    let rows = stmt.query_map(rusqlite::params_from_iter(values.iter()), |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, String>(2).ok(),
        ))
    })?;
    for row in rows {
        let (id, text, locator) = row?;
        map.insert(
            id,
            (
                text,
                locator.and_then(|raw| serde_json::from_str(&raw).ok()),
            ),
        );
    }
    Ok(map)
}

/// Paths and metadata for the given chunks, respecting visibility filters.
pub fn chunk_paths(
    conn: &Connection,
    chunk_ids: &[i64],
    source_ids: &[i64],
) -> Result<Vec<(i64, i64, i64)>> {
    if chunk_ids.is_empty() {
        return Ok(Vec::new());
    }
    let placeholders = vec!["?"; chunk_ids.len()].join(",");
    let mut sql = format!(
        "SELECT c.id, c.content_id, p.id
           FROM chunks c
           JOIN file_paths p ON p.content_id = c.content_id
          WHERE p.deleted_at IS NULL
            AND c.id IN ({placeholders})
            AND EXISTS (
                SELECT 1 FROM file_source_links l
                  JOIN sources s ON s.id = l.source_id
                 WHERE l.path_id = p.id AND l.active = 1 AND s.enabled = 1
            )"
    );
    if !source_ids.is_empty() {
        sql.push_str(&format!(
            " AND EXISTS (SELECT 1 FROM file_source_links l2
                           WHERE l2.path_id = p.id AND l2.active = 1
                             AND l2.source_id IN ({}))",
            vec!["?"; source_ids.len()].join(",")
        ));
    }
    let mut values: Vec<rusqlite::types::Value> = chunk_ids
        .iter()
        .map(|id| rusqlite::types::Value::Integer(*id))
        .collect();
    for source_id in source_ids {
        values.push(rusqlite::types::Value::Integer(*source_id));
    }
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(values.iter()), |row| {
        Ok((
            row.get::<_, i64>(0)?,
            row.get::<_, i64>(1)?,
            row.get::<_, i64>(2)?,
        ))
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}
