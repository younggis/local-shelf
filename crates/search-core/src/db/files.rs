use rusqlite::{params, Connection, OptionalExtension};

use crate::error::Result;
use crate::model::{FileMeta, FileState};
use crate::paths;

#[derive(Debug, Clone)]
pub struct UpsertResult {
    pub path_id: i64,
    pub observed_version: i64,
    pub is_new: bool,
    pub changed: bool,
    pub needs_extraction: bool,
}

fn initial_state(meta: &FileMeta, ext: &str) -> FileState {
    if meta.is_cloud_placeholder {
        FileState::MetadataOnly
    } else if crate::formats::is_indexable(ext) {
        FileState::PendingExtract
    } else {
        FileState::MetadataOnly
    }
}

fn write_name_fts(conn: &Connection, path_id: i64, name: &str, parent: &str) -> Result<()> {
    let name_tokens = crate::text::index_body(name);
    let dir_tokens = crate::text::index_body(parent);
    conn.execute(
        "DELETE FROM file_names_fts WHERE rowid = ?1",
        params![path_id],
    )?;
    conn.execute(
        "INSERT INTO file_names_fts(rowid, name, dir) VALUES (?1, ?2, ?3)",
        params![path_id, name_tokens, dir_tokens],
    )?;
    conn.execute(
        "DELETE FROM file_names_trigram WHERE rowid = ?1",
        params![path_id],
    )?;
    conn.execute(
        "INSERT INTO file_names_trigram(rowid, name, dir) VALUES (?1, ?2, ?3)",
        params![
            path_id,
            crate::text::normalize(name),
            crate::text::normalize(parent)
        ],
    )?;
    Ok(())
}

/// Record a file observed during a scan.
///
/// When size, exact mtime or the volume file id changed, the observation
/// version is bumped and the previous content association is retired so a stale
/// extraction can never overwrite a newer one.
pub fn upsert_seen(
    conn: &Connection,
    meta: &FileMeta,
    scan_id: i64,
    at: &str,
    skip_extraction: bool,
) -> Result<UpsertResult> {
    let path_key = paths::path_key(&meta.path);
    let name = meta.name();
    let ext = meta.ext();
    let parent = paths::parent_display(&meta.path);
    let parent_key = paths::path_key(std::path::Path::new(&parent));
    let name_key = crate::text::normalize(&name);
    // Whole-volume sources can opt out of image OCR: the file still gets a name
    // row, but no extraction job is created.
    let state = if skip_extraction {
        FileState::MetadataOnly
    } else {
        initial_state(meta, &ext)
    };

    let existing = conn
        .query_row(
            "SELECT id, size, mtime_ns, file_id, observed_version, is_cloud_placeholder, deleted_at
               FROM file_paths WHERE path_key = ?1",
            params![path_key],
            |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Option<String>>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                    row.get::<_, Option<String>>(6)?,
                ))
            },
        )
        .optional()?;

    match existing {
        None => {
            conn.execute(
                "INSERT INTO file_paths
                    (path_key, display_path, name, name_key, ext, parent_key, volume_id, file_id,
                     size, mtime_ns, content_id, observed_version, state,
                     is_cloud_placeholder, read_only, deleted_at, last_seen_scan, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, NULL, 1, ?11, ?12, ?13, NULL, ?14, ?15, ?15)",
                params![
                    path_key,
                    meta.display_path,
                    name,
                    name_key,
                    ext,
                    parent_key,
                    meta.volume_id,
                    meta.file_id,
                    meta.size,
                    meta.mtime_ns,
                    state.as_str(),
                    if meta.is_cloud_placeholder { 1 } else { 0 },
                    if meta.read_only { 1 } else { 0 },
                    scan_id,
                    at,
                ],
            )?;
            let path_id = conn.last_insert_rowid();
            write_name_fts(conn, path_id, &name, &parent)?;
            Ok(UpsertResult {
                path_id,
                observed_version: 1,
                is_new: true,
                changed: true,
                needs_extraction: state == FileState::PendingExtract,
            })
        }
        Some((id, size, mtime, file_id, version, was_placeholder, deleted_at)) => {
            let id_matches = match (&file_id, &meta.file_id) {
                (Some(left), Some(right)) => left == right,
                _ => true,
            };
            // A cloud placeholder becoming local (or the reverse) keeps size and
            // mtime, so the placeholder flag is part of the fingerprint too;
            // otherwise hydrated files would never be parsed.
            let placeholder_changed = (was_placeholder != 0) != meta.is_cloud_placeholder;
            let unchanged =
                size == meta.size && mtime == meta.mtime_ns && id_matches && !placeholder_changed;
            if unchanged {
                conn.execute(
                    "UPDATE file_paths
                        SET last_seen_scan = ?2, deleted_at = NULL, updated_at = ?3
                      WHERE id = ?1",
                    params![id, scan_id, at],
                )?;
                if deleted_at.is_some() {
                    // Reappeared after a completed deletion; keep the version but
                    // make sure the name index reflects it.
                    write_name_fts(conn, id, &name, &parent)?;
                }
                return Ok(UpsertResult {
                    path_id: id,
                    observed_version: version,
                    is_new: false,
                    changed: false,
                    needs_extraction: false,
                });
            }

            let next_version = version + 1;
            conn.execute(
                "UPDATE file_paths
                    SET display_path = ?2, name = ?3, name_key = ?4, ext = ?5, parent_key = ?6,
                        volume_id = ?7, file_id = ?8, size = ?9, mtime_ns = ?10,
                        content_id = NULL, observed_version = ?11, state = ?12,
                        is_cloud_placeholder = ?13, read_only = ?14, deleted_at = NULL,
                        last_seen_scan = ?15, updated_at = ?16
                  WHERE id = ?1",
                params![
                    id,
                    meta.display_path,
                    name,
                    name_key,
                    ext,
                    parent_key,
                    meta.volume_id,
                    meta.file_id,
                    meta.size,
                    meta.mtime_ns,
                    next_version,
                    state.as_str(),
                    if meta.is_cloud_placeholder { 1 } else { 0 },
                    if meta.read_only { 1 } else { 0 },
                    scan_id,
                    at,
                ],
            )?;
            write_name_fts(conn, id, &name, &parent)?;
            let _ = was_placeholder;
            Ok(UpsertResult {
                path_id: id,
                observed_version: next_version,
                is_new: false,
                changed: true,
                needs_extraction: state == FileState::PendingExtract,
            })
        }
    }
}

pub fn link_source(conn: &Connection, path_id: i64, source_id: i64, scan_id: i64) -> Result<()> {
    conn.execute(
        "INSERT INTO file_source_links(path_id, source_id, last_seen_scan, active, evidence)
         VALUES (?1, ?2, ?3, 1, '')
         ON CONFLICT(path_id, source_id) DO UPDATE SET last_seen_scan = ?3, active = 1",
        params![path_id, source_id, scan_id],
    )?;
    Ok(())
}

/// Deactivate links for paths a completed scan did not revisit.
pub fn deactivate_unseen_links(conn: &Connection, source_id: i64, scan_id: i64) -> Result<usize> {
    let changed = conn.execute(
        "UPDATE file_source_links
            SET active = 0
          WHERE source_id = ?1 AND active = 1 AND last_seen_scan < ?2",
        params![source_id, scan_id],
    )?;
    Ok(changed)
}

/// Soft-delete paths that no longer have any active source link.
pub fn soft_delete_orphans(conn: &Connection, at: &str) -> Result<usize> {
    let changed = conn.execute(
        "UPDATE file_paths
            SET deleted_at = ?1, content_id = NULL, state = 'stale', updated_at = ?1
          WHERE deleted_at IS NULL
            AND NOT EXISTS (
                SELECT 1 FROM file_source_links l
                 WHERE l.path_id = file_paths.id AND l.active = 1
            )",
        params![at],
    )?;
    Ok(changed)
}

/// Reactivate every link of a source that was previously disabled.
pub fn reactivate_links(conn: &Connection, source_id: i64) -> Result<usize> {
    let changed = conn.execute(
        "UPDATE file_source_links SET active = 1 WHERE source_id = ?1",
        params![source_id],
    )?;
    Ok(changed)
}

#[derive(Debug, Clone)]
pub struct PathRow {
    pub id: i64,
    pub display_path: String,
    pub name: String,
    pub ext: String,
    pub size: i64,
    pub mtime_ns: i64,
    pub observed_version: i64,
    pub content_id: Option<i64>,
    pub state: FileState,
    pub is_cloud_placeholder: bool,
}

pub fn get(conn: &Connection, id: i64) -> Result<Option<PathRow>> {
    let row = conn
        .query_row(
            "SELECT id, display_path, name, ext, size, mtime_ns, observed_version, content_id,
                    state, is_cloud_placeholder
               FROM file_paths WHERE id = ?1",
            params![id],
            |row| {
                Ok(PathRow {
                    id: row.get(0)?,
                    display_path: row.get(1)?,
                    name: row.get(2)?,
                    ext: row.get(3)?,
                    size: row.get(4)?,
                    mtime_ns: row.get(5)?,
                    observed_version: row.get(6)?,
                    content_id: row.get(7)?,
                    state: FileState::parse(&row.get::<_, String>(8)?),
                    is_cloud_placeholder: row.get::<_, i64>(9)? != 0,
                })
            },
        )
        .optional()?;
    Ok(row)
}

pub fn get_by_key(conn: &Connection, path_key: &str) -> Result<Option<PathRow>> {
    let id: Option<i64> = conn
        .query_row(
            "SELECT id FROM file_paths WHERE path_key = ?1",
            params![path_key],
            |row| row.get(0),
        )
        .optional()?;
    match id {
        Some(id) => get(conn, id),
        None => Ok(None),
    }
}

/// True when the path still has at least one active, enabled source.
pub fn has_visible_source(conn: &Connection, path_id: i64) -> Result<bool> {
    let count: i64 = conn.query_row(
        "SELECT count(*) FROM file_source_links l
           JOIN sources s ON s.id = l.source_id
          WHERE l.path_id = ?1 AND l.active = 1 AND s.enabled = 1",
        params![path_id],
        |row| row.get(0),
    )?;
    Ok(count > 0)
}

pub fn set_state(
    conn: &Connection,
    path_id: i64,
    state: FileState,
    content_id: Option<i64>,
) -> Result<()> {
    conn.execute(
        "UPDATE file_paths SET state = ?2, content_id = ?3, updated_at = ?4 WHERE id = ?1",
        params![path_id, state.as_str(), content_id, crate::db::now()],
    )?;
    Ok(())
}

/// Files that still need body extraction, oldest change first.
pub fn pending_extraction(conn: &Connection, limit: i64) -> Result<Vec<PathRow>> {
    let mut stmt = conn.prepare(
        "SELECT id, display_path, name, ext, size, mtime_ns, observed_version, content_id,
                state, is_cloud_placeholder
           FROM file_paths
          WHERE deleted_at IS NULL AND state = 'pending_extract'
          ORDER BY mtime_ns DESC
          LIMIT ?1",
    )?;
    let rows = stmt.query_map(params![limit], |row| {
        Ok(PathRow {
            id: row.get(0)?,
            display_path: row.get(1)?,
            name: row.get(2)?,
            ext: row.get(3)?,
            size: row.get(4)?,
            mtime_ns: row.get(5)?,
            observed_version: row.get(6)?,
            content_id: row.get(7)?,
            state: FileState::parse(&row.get::<_, String>(8)?),
            is_cloud_placeholder: row.get::<_, i64>(9)? != 0,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Count files per state for the status page.
pub fn state_counts(conn: &Connection) -> Result<Vec<(String, i64)>> {
    let mut stmt = conn.prepare(
        "SELECT state, count(*) FROM file_paths WHERE deleted_at IS NULL GROUP BY state",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}
