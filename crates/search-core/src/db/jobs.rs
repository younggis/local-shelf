use rusqlite::{params, Connection, OptionalExtension};

use crate::error::Result;

pub const KIND_EXTRACT: &str = "extract";

#[derive(Debug, Clone)]
pub struct Job {
    pub id: i64,
    pub kind: String,
    pub payload: String,
    pub attempts: i64,
    pub max_attempts: i64,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobCounts {
    pub queued: i64,
    pub running: i64,
    pub done: i64,
    pub failed: i64,
    pub cancelled: i64,
}

/// Enqueue a job once per idempotency key.
pub fn enqueue(
    conn: &Connection,
    kind: &str,
    idempotency_key: &str,
    payload: &str,
    priority: i64,
    at: &str,
) -> Result<Option<i64>> {
    let inserted = conn.execute(
        "INSERT OR IGNORE INTO jobs
            (idempotency_key, kind, payload, state, priority, attempts, max_attempts,
             lease_until, next_run_at, last_error, created_at, updated_at)
         VALUES (?1, ?2, ?3, 'queued', ?4, 0, 3, NULL, ?5, NULL, ?5, ?5)",
        params![idempotency_key, kind, payload, priority, at],
    )?;
    if inserted == 0 {
        return Ok(None);
    }
    Ok(Some(conn.last_insert_rowid()))
}

/// Atomically claim the next ready job and lease it.
pub fn claim(conn: &Connection, at: &str, lease_until: &str) -> Result<Option<Job>> {
    let mut stmt = conn.prepare(
        "UPDATE jobs
            SET state = 'running', attempts = attempts + 1, lease_until = ?2, updated_at = ?1
          WHERE id = (
              SELECT id FROM jobs
               WHERE state = 'queued'
                 AND (next_run_at IS NULL OR next_run_at <= ?1)
                 AND attempts < max_attempts
               ORDER BY priority ASC, id ASC
               LIMIT 1
          )
          RETURNING id, kind, payload, attempts, max_attempts",
    )?;
    let mut rows = stmt.query(params![at, lease_until])?;
    match rows.next()? {
        Some(row) => Ok(Some(Job {
            id: row.get(0)?,
            kind: row.get(1)?,
            payload: row.get(2)?,
            attempts: row.get(3)?,
            max_attempts: row.get(4)?,
        })),
        None => Ok(None),
    }
}

pub fn complete(conn: &Connection, id: i64, at: &str) -> Result<()> {
    conn.execute(
        "UPDATE jobs SET state = 'done', lease_until = NULL, last_error = NULL, updated_at = ?2
          WHERE id = ?1",
        params![id, at],
    )?;
    Ok(())
}

pub fn retry(conn: &Connection, id: i64, error: &str, next_at: &str, at: &str) -> Result<()> {
    conn.execute(
        "UPDATE jobs
            SET state = 'queued', lease_until = NULL, next_run_at = ?3, last_error = ?2, updated_at = ?4
          WHERE id = ?1",
        params![id, error, next_at, at],
    )?;
    Ok(())
}

pub fn fail(conn: &Connection, id: i64, error: &str, at: &str) -> Result<()> {
    conn.execute(
        "UPDATE jobs SET state = 'failed', lease_until = NULL, last_error = ?2, updated_at = ?3
          WHERE id = ?1",
        params![id, error, at],
    )?;
    Ok(())
}

/// Return jobs whose lease expired (worker crash, reboot) to the queue.
pub fn recover_expired(conn: &Connection, at: &str) -> Result<usize> {
    let changed = conn.execute(
        "UPDATE jobs SET state = 'queued', lease_until = NULL, updated_at = ?1
          WHERE state = 'running' AND lease_until IS NOT NULL AND lease_until < ?1",
        params![at],
    )?;
    Ok(changed)
}

/// Discard queued work whose idempotency key starts with `prefix`.
///
/// Kept for explicit maintenance flows; it must not run per scanned file because
/// a `LIKE` scan over the jobs table makes a full scan quadratic.
pub fn cancel_for_key_prefix(conn: &Connection, prefix: &str, at: &str) -> Result<usize> {
    let changed = conn.execute(
        "UPDATE jobs SET state = 'cancelled', updated_at = ?2
          WHERE state = 'queued' AND idempotency_key LIKE ?1",
        params![format!("{prefix}%"), at],
    )?;
    Ok(changed)
}

pub fn counts(conn: &Connection) -> Result<JobCounts> {
    let mut counts = JobCounts::default();
    let mut stmt = conn.prepare("SELECT state, count(*) FROM jobs GROUP BY state")?;
    let rows = stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    for row in rows {
        let (state, count) = row?;
        match state.as_str() {
            "queued" => counts.queued = count,
            "running" => counts.running = count,
            "done" => counts.done = count,
            "failed" => counts.failed = count,
            "cancelled" => counts.cancelled = count,
            _ => {}
        }
    }
    Ok(counts)
}

/// Drop finished jobs so the queue table never grows without bound.
pub fn prune_finished(conn: &Connection, keep: i64) -> Result<usize> {
    let changed = conn.execute(
        "DELETE FROM jobs WHERE state IN ('done', 'cancelled') AND id NOT IN (
             SELECT id FROM jobs WHERE state IN ('done', 'cancelled') ORDER BY id DESC LIMIT ?1)",
        params![keep],
    )?;
    Ok(changed)
}

pub fn pending_count(conn: &Connection) -> Result<i64> {
    let count: i64 = conn.query_row(
        "SELECT count(*) FROM jobs WHERE state IN ('queued', 'running')",
        [],
        |row| row.get(0),
    )?;
    Ok(count)
}

pub fn get(conn: &Connection, id: i64) -> Result<Option<(String, String, String)>> {
    let row = conn
        .query_row(
            "SELECT state, kind, payload FROM jobs WHERE id = ?1",
            params![id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        )
        .optional()?;
    Ok(row)
}
