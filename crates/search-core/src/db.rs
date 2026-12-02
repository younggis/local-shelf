//! SQLite storage: WAL, versioned migrations, FTS5 self-check and repositories.

pub mod content;
pub mod files;
pub mod jobs;
pub mod scans;
pub mod settings;
pub mod sources;
pub mod vectors;

use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use chrono::Utc;
use rusqlite::Connection;

use crate::error::{CoreError, Result};

/// Result of the startup capability probe.
#[derive(Debug, Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StorageCheck {
    pub sqlite_version: String,
    pub fts5: bool,
    pub trigram: bool,
    pub wal: bool,
    pub path: String,
}

const MIGRATIONS: &[(&str, i64)] = &[
    ("0001_initial", 1),
    ("0002_volume_sources", 2),
    ("0003_chat_import", 3),
];

/// Whole-volume sources: an allowlist flag plus a per-source OCR toggle.
const SCHEMA_V2: &str = r#"
ALTER TABLE sources ADD COLUMN whole_drive INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sources ADD COLUMN ocr_images INTEGER NOT NULL DEFAULT 1;
"#;

/// Imported chat history: one row per export file and one row per message.
const SCHEMA_V3: &str = r#"
CREATE TABLE chat_sources (
    id              INTEGER PRIMARY KEY,
    platform        TEXT NOT NULL,
    account         TEXT NOT NULL DEFAULT '',
    export_path     TEXT NOT NULL,
    fingerprint     TEXT NOT NULL DEFAULT '',
    message_count   INTEGER NOT NULL DEFAULT 0,
    imported_at     TEXT,
    UNIQUE(platform, account, export_path)
);

CREATE TABLE chat_messages (
    id                 INTEGER PRIMARY KEY,
    source_id          INTEGER NOT NULL REFERENCES chat_sources(id) ON DELETE CASCADE,
    conversation_id    TEXT NOT NULL,
    conversation_name  TEXT,
    sender_id          TEXT,
    sender_name        TEXT,
    sent_at            INTEGER,
    kind               TEXT NOT NULL,
    text               TEXT NOT NULL,
    extra              TEXT,
    msg_uid            TEXT,
    UNIQUE(source_id, msg_uid)
);

CREATE INDEX idx_chat_messages_conv ON chat_messages(conversation_id, sent_at);
CREATE INDEX idx_chat_messages_time ON chat_messages(sent_at);

CREATE VIRTUAL TABLE chat_messages_fts USING fts5(
    text,
    tokenize = 'unicode61 remove_diacritics 0'
);

CREATE VIRTUAL TABLE chat_messages_trigram USING fts5(
    text,
    tokenize = 'trigram'
);
"#;

const SCHEMA_V1: &str = r#"
CREATE TABLE settings (
    key         TEXT PRIMARY KEY,
    value       TEXT NOT NULL,
    updated_at  TEXT NOT NULL
);

CREATE TABLE sources (
    id                  INTEGER PRIMARY KEY,
    rule_id             TEXT NOT NULL,
    rule_version        INTEGER NOT NULL,
    label               TEXT NOT NULL,
    kind                TEXT NOT NULL,
    app_ids             TEXT NOT NULL DEFAULT '[]',
    root_key            TEXT NOT NULL UNIQUE,
    display_path        TEXT NOT NULL,
    enabled             INTEGER NOT NULL DEFAULT 1,
    confidence          TEXT NOT NULL,
    evidence            TEXT NOT NULL DEFAULT '[]',
    state               TEXT NOT NULL DEFAULT 'pending',
    last_success_scan   TEXT,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);
CREATE INDEX idx_sources_enabled ON sources(enabled, state);

CREATE TABLE scans (
    id                  INTEGER PRIMARY KEY,
    trigger             TEXT NOT NULL,
    state               TEXT NOT NULL,
    source_ids          TEXT NOT NULL DEFAULT '[]',
    started_at          TEXT,
    finished_at         TEXT,
    processed           INTEGER NOT NULL DEFAULT 0,
    discovered          INTEGER NOT NULL DEFAULT 0,
    error_count         INTEGER NOT NULL DEFAULT 0,
    error_summary       TEXT,
    complete_enumeration INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_scans_state ON scans(state, id DESC);

CREATE TABLE file_paths (
    id                  INTEGER PRIMARY KEY,
    path_key            TEXT NOT NULL UNIQUE,
    display_path        TEXT NOT NULL,
    name                TEXT NOT NULL,
    name_key            TEXT NOT NULL,
    ext                 TEXT NOT NULL,
    parent_key          TEXT NOT NULL,
    volume_id           TEXT,
    file_id             TEXT,
    size                INTEGER NOT NULL,
    mtime_ns            INTEGER NOT NULL,
    content_id          INTEGER,
    observed_version    INTEGER NOT NULL DEFAULT 1,
    state               TEXT NOT NULL,
    is_cloud_placeholder INTEGER NOT NULL DEFAULT 0,
    read_only           INTEGER NOT NULL DEFAULT 0,
    deleted_at          TEXT,
    last_seen_scan      INTEGER,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);
CREATE INDEX idx_file_paths_ext ON file_paths(ext);
CREATE INDEX idx_file_paths_mtime ON file_paths(mtime_ns);
CREATE INDEX idx_file_paths_content ON file_paths(content_id);
CREATE INDEX idx_file_paths_parent ON file_paths(parent_key);
CREATE INDEX idx_file_paths_deleted ON file_paths(deleted_at);
CREATE INDEX idx_file_paths_state ON file_paths(state);

CREATE TABLE file_source_links (
    path_id         INTEGER NOT NULL REFERENCES file_paths(id) ON DELETE CASCADE,
    source_id       INTEGER NOT NULL REFERENCES sources(id) ON DELETE CASCADE,
    last_seen_scan  INTEGER NOT NULL,
    active          INTEGER NOT NULL DEFAULT 1,
    evidence        TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (path_id, source_id)
);
CREATE INDEX idx_fsl_source ON file_source_links(source_id, active);

CREATE TABLE contents (
    id                  INTEGER PRIMARY KEY,
    sha256              TEXT NOT NULL UNIQUE,
    byte_size           INTEGER NOT NULL,
    format              TEXT NOT NULL,
    extract_state       TEXT NOT NULL,
    extractor_version   TEXT,
    active_extraction_id INTEGER,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);

CREATE TABLE extractions (
    id                  INTEGER PRIMARY KEY,
    content_id          INTEGER NOT NULL REFERENCES contents(id) ON DELETE CASCADE,
    extractor_version   TEXT NOT NULL,
    status              TEXT NOT NULL,
    error_code          TEXT,
    started_at          TEXT NOT NULL,
    finished_at         TEXT,
    chunk_count         INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX idx_extractions_content ON extractions(content_id, status);

CREATE TABLE chunks (
    id              INTEGER PRIMARY KEY,
    extraction_id   INTEGER NOT NULL REFERENCES extractions(id) ON DELETE CASCADE,
    content_id      INTEGER NOT NULL,
    ordinal         INTEGER NOT NULL,
    text            TEXT NOT NULL,
    locator_json    TEXT NOT NULL DEFAULT '{}',
    lang            TEXT,
    kind            TEXT NOT NULL DEFAULT 'text'
);
CREATE INDEX idx_chunks_extraction ON chunks(extraction_id, ordinal);
CREATE INDEX idx_chunks_content ON chunks(content_id);

CREATE VIRTUAL TABLE file_names_fts USING fts5(name, dir, tokenize='unicode61');
CREATE VIRTUAL TABLE file_names_trigram USING fts5(name, dir, tokenize='trigram');
CREATE VIRTUAL TABLE chunk_fts USING fts5(body, tokenize='unicode61');
CREATE VIRTUAL TABLE chunk_trigram USING fts5(body, tokenize='trigram');

CREATE TABLE jobs (
    id                  INTEGER PRIMARY KEY,
    idempotency_key     TEXT NOT NULL UNIQUE,
    kind                TEXT NOT NULL,
    payload             TEXT NOT NULL,
    state               TEXT NOT NULL,
    priority            INTEGER NOT NULL DEFAULT 100,
    attempts            INTEGER NOT NULL DEFAULT 0,
    max_attempts        INTEGER NOT NULL DEFAULT 3,
    lease_until         TEXT,
    next_run_at         TEXT,
    last_error          TEXT,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL
);
CREATE INDEX idx_jobs_ready ON jobs(state, next_run_at, priority);

CREATE TABLE model_profiles (
    id                  INTEGER PRIMARY KEY,
    kind                TEXT NOT NULL,
    provider_kind       TEXT NOT NULL,
    model_name          TEXT NOT NULL,
    model_revision      TEXT NOT NULL DEFAULT '',
    dims                INTEGER NOT NULL DEFAULT 0,
    normalization       TEXT NOT NULL DEFAULT 'none',
    chunker_version     TEXT NOT NULL DEFAULT 'v1',
    base_url            TEXT NOT NULL DEFAULT '',
    enabled             INTEGER NOT NULL DEFAULT 0,
    created_at          TEXT NOT NULL,
    updated_at          TEXT NOT NULL,
    UNIQUE(kind, provider_kind, model_name, model_revision)
);

CREATE TABLE embeddings (
    chunk_id    INTEGER NOT NULL REFERENCES chunks(id) ON DELETE CASCADE,
    profile_id  INTEGER NOT NULL REFERENCES model_profiles(id) ON DELETE CASCADE,
    vector      BLOB NOT NULL,
    created_at  TEXT NOT NULL,
    PRIMARY KEY (chunk_id, profile_id)
);
"#;

/// Handle to the index database.
///
/// A single writer connection is serialized by a mutex; readers open their own
/// connection so WAL snapshots never block the scanner.
pub struct Database {
    path: PathBuf,
    writer: Mutex<Connection>,
}

impl std::fmt::Debug for Database {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Database")
            .field("path", &self.path)
            .finish()
    }
}

fn apply_pragmas(conn: &Connection) -> Result<()> {
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA synchronous=NORMAL;
         PRAGMA foreign_keys=ON;
         PRAGMA busy_timeout=5000;
         PRAGMA temp_store=MEMORY;
         PRAGMA cache_size=-32000;",
    )?;
    Ok(())
}

impl Database {
    /// Open (creating if necessary) the index database at `path`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                CoreError::unavailable("cannot create the index directory")
                    .with_detail(format!("{}: {error}", parent.display()))
            })?;
        }
        let conn = Connection::open(&path).map_err(|error| {
            CoreError::unavailable("cannot open the index database")
                .with_detail(format!("{}: {error}", path.display()))
        })?;
        apply_pragmas(&conn)?;
        let db = Self {
            path,
            writer: Mutex::new(conn),
        };
        db.migrate()?;
        Ok(db)
    }

    /// In-memory database used by tests.
    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        apply_pragmas(&conn)?;
        let db = Self {
            path: PathBuf::from(":memory:"),
            writer: Mutex::new(conn),
        };
        db.migrate()?;
        Ok(db)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Serialized writer connection.
    pub fn writer(&self) -> Result<MutexGuard<'_, Connection>> {
        self.writer
            .lock()
            .map_err(|_| CoreError::internal("index writer lock was poisoned"))
    }

    /// Independent connection for read queries.
    pub fn reader(&self) -> Result<Connection> {
        let conn = if self.path == Path::new(":memory:") {
            return Err(CoreError::internal(
                "in-memory database has a single connection; use writer() in tests",
            ));
        } else {
            Connection::open(&self.path)?
        };
        conn.execute_batch("PRAGMA busy_timeout=5000; PRAGMA query_only=ON;")?;
        Ok(conn)
    }

    fn migrate(&self) -> Result<()> {
        let mut conn = self.writer()?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS schema_migrations (
                 version    INTEGER PRIMARY KEY,
                 name       TEXT NOT NULL,
                 applied_at TEXT NOT NULL
             );",
        )?;
        let mut applied: Vec<i64> = Vec::new();
        {
            let mut stmt = conn.prepare("SELECT version FROM schema_migrations")?;
            let rows = stmt.query_map([], |row| row.get::<_, i64>(0))?;
            for row in rows {
                applied.push(row?);
            }
        }
        let tx = conn.transaction()?;
        for (name, version) in MIGRATIONS {
            if applied.contains(version) {
                continue;
            }
            if *version == 1 {
                tx.execute_batch(SCHEMA_V1)?;
            } else if *version == 2 {
                tx.execute_batch(SCHEMA_V2)?;
            } else if *version == 3 {
                tx.execute_batch(SCHEMA_V3)?;
            }
            tx.execute(
                "INSERT INTO schema_migrations(version, name, applied_at) VALUES (?1, ?2, ?3)",
                rusqlite::params![version, name, Utc::now().to_rfc3339()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    /// Confirm the native SQLite build has the modules the search relies on.
    pub fn self_check(&self) -> Result<StorageCheck> {
        let conn = self.writer()?;
        let sqlite_version: String =
            conn.query_row("SELECT sqlite_version()", [], |row| row.get(0))?;
        let mut fts5 = true;
        let mut trigram = true;
        if let Err(error) = conn.execute_batch(
            "CREATE VIRTUAL TABLE IF NOT EXISTS _probe_fts USING fts5(x, tokenize='trigram');
             INSERT INTO _probe_fts(x) VALUES ('报价单');
             DROP TABLE _probe_fts;",
        ) {
            tracing::warn!(%error, "FTS5 probe failed");
            fts5 = false;
            trigram = false;
        }
        let journal_mode: String =
            conn.query_row("PRAGMA journal_mode", [], |row| row.get::<_, String>(0))?;
        Ok(StorageCheck {
            sqlite_version,
            fts5,
            trigram,
            wal: journal_mode.eq_ignore_ascii_case("wal") || self.path == Path::new(":memory:"),
            path: self.path.display().to_string(),
        })
    }

    /// Size of the database plus its WAL file, for the status page.
    pub fn disk_usage(&self) -> i64 {
        let mut total = 0;
        for suffix in ["", "-wal", "-shm"] {
            let candidate = PathBuf::from(format!("{}{}", self.path.display(), suffix));
            if let Ok(meta) = std::fs::metadata(candidate) {
                total += meta.len() as i64;
            }
        }
        total
    }

    /// Rebuild the FTS tables from their source rows.
    ///
    /// FTS rows are derived data, so a rebuild is always safe and is used after
    /// a stopped scan or a crash that left them out of sync.
    pub fn rebuild_fts(&self) -> Result<()> {
        let mut conn = self.writer()?;
        let tx = conn.transaction()?;
        tx.execute_batch(
            "DELETE FROM file_names_fts;
             DELETE FROM file_names_trigram;
             DELETE FROM chunk_fts;
             DELETE FROM chunk_trigram;",
        )?;
        {
            let mut stmt =
                tx.prepare("SELECT id, name, parent_key FROM file_paths WHERE deleted_at IS NULL")?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?;
            for row in rows {
                let (id, name, parent) = row?;
                let name_tokens = crate::text::index_body(&name);
                let dir_tokens = crate::text::index_body(&parent);
                tx.execute(
                    "INSERT INTO file_names_fts(rowid, name, dir) VALUES (?1, ?2, ?3)",
                    rusqlite::params![id, name_tokens, dir_tokens],
                )?;
                tx.execute(
                    "INSERT INTO file_names_trigram(rowid, name, dir) VALUES (?1, ?2, ?3)",
                    rusqlite::params![
                        id,
                        crate::text::normalize(&name),
                        crate::text::normalize(&parent)
                    ],
                )?;
            }
        }
        {
            let mut stmt = tx.prepare("SELECT id, text, kind FROM chunks")?;
            let rows = stmt.query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })?;
            for row in rows {
                let (id, text, _kind) = row?;
                tx.execute(
                    "INSERT INTO chunk_fts(rowid, body) VALUES (?1, ?2)",
                    rusqlite::params![id, crate::text::index_body(&text)],
                )?;
                tx.execute(
                    "INSERT INTO chunk_trigram(rowid, body) VALUES (?1, ?2)",
                    rusqlite::params![id, crate::text::normalize(&text)],
                )?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    /// Remove every derived index row while keeping sources and user settings.
    pub fn clear_index(&self) -> Result<()> {
        let mut conn = self.writer()?;
        let tx = conn.transaction()?;
        tx.execute_batch(
            "DELETE FROM embeddings;
             DELETE FROM chunks;
             DELETE FROM extractions;
             DELETE FROM contents;
             DELETE FROM file_source_links;
             DELETE FROM file_paths;
             DELETE FROM jobs;
             DELETE FROM scans;
             DELETE FROM file_names_fts;
             DELETE FROM file_names_trigram;
             DELETE FROM chunk_fts;
             DELETE FROM chunk_trigram;",
        )?;
        tx.commit()?;
        Ok(())
    }
}

/// Current UTC timestamp in RFC 3339 form, used for every `*_at` column.
pub fn now() -> String {
    Utc::now().to_rfc3339()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_memory_database_reports_fts_capabilities() {
        let db = Database::open_in_memory().expect("db");
        let check = db.self_check().expect("self check");
        assert!(check.fts5, "bundled SQLite must ship FTS5");
        assert!(check.trigram, "trigram tokenizer must exist");
        assert!(!check.sqlite_version.is_empty());
    }

    #[test]
    fn migrations_are_idempotent() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("index.db");
        let db = Database::open(&path).expect("first open");
        drop(db);
        let db = Database::open(&path).expect("second open");
        let count: i64 = db
            .writer()
            .expect("writer")
            .query_row("SELECT count(*) FROM schema_migrations", [], |row| {
                row.get(0)
            })
            .expect("count");
        assert_eq!(count, MIGRATIONS.len() as i64);
        // The volume-source columns must exist after migration 2.
        let columns: Vec<String> = {
            let conn = db.writer().expect("writer");
            let mut stmt = conn.prepare("PRAGMA table_info(sources)").expect("pragma");
            let rows = stmt
                .query_map([], |row| row.get::<_, String>(1))
                .expect("columns");
            rows.filter_map(|row| row.ok()).collect()
        };
        assert!(columns.iter().any(|name| name == "whole_drive"));
        assert!(columns.iter().any(|name| name == "ocr_images"));
    }
}
