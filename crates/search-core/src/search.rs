//! Retrieval: Chinese-aware keyword search with deterministic ranking and
//! keyset pagination.
//!
//! Ranking is intentionally simple and regressable:
//! exact name (1000) > name prefix (500) > name substring (250) > name FTS
//! (up to 100) > body FTS (up to 50) > path-only (30), with modification time
//! and row id as deterministic tie-breakers.

use std::collections::HashMap;

use base64::Engine;
use rusqlite::{params, Connection, OptionalExtension};

use crate::db::vectors;
use crate::error::{CoreError, Result};
use crate::model::{
    HitSource, MatchKind, SearchHit, SearchMode, SearchNotice, SearchPage, SearchRequest,
};
use crate::providers::{cosine_similarity, normalize, rrf, validate_vector, Embedder, RRF_K};
use crate::text::{self, QueryPlan};

const NAME_CANDIDATE_LIMIT: i64 = 300;
const BODY_CANDIDATE_LIMIT: i64 = 300;
const MAX_PAGE: u32 = 100;
/// Minimum cosine similarity for a semantic candidate to enter the fused list.
///
/// Without a floor, every chunk would be "related" to every query and RAG would
/// treat noise as evidence. Real embedding models place unrelated Chinese text
/// well below this value; keyword results are never filtered by it.
const MIN_SEMANTIC_SIMILARITY: f32 = 0.35;

#[derive(Debug, Clone, Copy, PartialEq)]
struct Cursor {
    score: f64,
    mtime_ns: i64,
    path_id: i64,
}

impl Cursor {
    fn encode(&self) -> String {
        let raw = serde_json::json!({
            "s": self.score,
            "m": self.mtime_ns,
            "p": self.path_id,
        })
        .to_string();
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw)
    }

    fn decode(value: &str) -> Result<Self> {
        let raw = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(value)
            .map_err(|_| CoreError::invalid("cursor is not valid base64"))?;
        let value: serde_json::Value = serde_json::from_slice(&raw)?;
        Ok(Self {
            score: value["s"].as_f64().unwrap_or(0.0),
            mtime_ns: value["m"].as_i64().unwrap_or(0),
            path_id: value["p"].as_i64().unwrap_or(0),
        })
    }

    /// Ordering is: score DESC, mtime DESC, path_id ASC.
    fn is_after(&self, other: &Cursor) -> bool {
        if self.score < other.score {
            return true;
        }
        if self.score > other.score {
            return false;
        }
        if self.mtime_ns < other.mtime_ns {
            return true;
        }
        if self.mtime_ns > other.mtime_ns {
            return false;
        }
        self.path_id > other.path_id
    }
}

#[derive(Debug, Clone)]
struct Row {
    id: i64,
    display_path: String,
    name: String,
    name_key: String,
    parent_key: String,
    ext: String,
    size: i64,
    mtime_ns: i64,
    state: String,
    is_cloud_placeholder: bool,
}

#[derive(Debug, Clone)]
struct BodyCandidate {
    path_id: i64,
    rank: f64,
    text: String,
    locator: Option<serde_json::Value>,
    kind: String,
}

fn placeholders(count: usize) -> String {
    vec!["?"; count].join(",")
}

fn name_candidates(conn: &Connection, plan: &QueryPlan) -> Result<Vec<(i64, f64)>> {
    let mut out = Vec::new();

    if let Some(needle) = &plan.name_like {
        // Single Han character: names only, bounded LIKE, explicitly degraded.
        let pattern = format!("%{}%", needle.replace(['%', '_'], ""));
        let mut stmt = conn.prepare(
            "SELECT id, 0.0 FROM file_paths
              WHERE deleted_at IS NULL AND name_key LIKE ?1
              LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![pattern, NAME_CANDIDATE_LIMIT], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, f64>(1)?))
        })?;
        for row in rows {
            out.push(row?);
        }
        return Ok(out);
    }

    let trigram = plan.trigram_expr.clone();
    let bigram = plan.bigram_expr.clone();

    // Long Han terms use the trigram index for exact substrings; short terms and
    // latin words use the bigram/word index. Both are name-scoped here.
    if let Some(expr) = trigram {
        let mut stmt = conn.prepare(
            "SELECT rowid, bm25(file_names_trigram, 6.0, 0.5)
               FROM file_names_trigram
              WHERE file_names_trigram MATCH ?1
              ORDER BY 2
              LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![expr, NAME_CANDIDATE_LIMIT], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, f64>(1)?))
        })?;
        for row in rows {
            out.push(row?);
        }
    }
    if let Some(expr) = bigram {
        let mut stmt = conn.prepare(
            "SELECT rowid, bm25(file_names_fts, 6.0, 0.5)
               FROM file_names_fts
              WHERE file_names_fts MATCH ?1
              ORDER BY 2
              LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![expr, NAME_CANDIDATE_LIMIT], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, f64>(1)?))
        })?;
        for row in rows {
            out.push(row?);
        }
    }
    Ok(out)
}

fn count_matches(conn: &Connection, table: &str, expr: &str) -> Result<i64> {
    let sql = format!("SELECT count(*) FROM {table} WHERE {table} MATCH ?1");
    let count: i64 = conn.query_row(&sql, params![expr], |row| row.get(0))?;
    Ok(count)
}

/// Above this many raw matches, skip BM25 ordering (it must score every match)
/// and take the newest chunks instead. Ambiguous two-character queries such as
/// "5G" otherwise dominate search latency.
const MAX_MATCHES_FOR_RANKING: i64 = 4_000;

fn body_candidates(conn: &Connection, plan: &QueryPlan, limit: i64) -> Result<Vec<BodyCandidate>> {
    let mut out = Vec::new();
    let trigram = plan.trigram_expr.clone();
    let bigram = plan.bigram_expr.clone();

    // Join chunks → file_paths directly so SQLite can use
    // `idx_file_paths_content`; resolving ids in a second IN(...) query forced a
    // scan of the whole path table (tens of milliseconds per search).
    let map_row = |row: &rusqlite::Row<'_>| -> rusqlite::Result<BodyCandidate> {
        Ok(BodyCandidate {
            path_id: row.get(0)?,
            text: row.get(1)?,
            locator: row
                .get::<_, String>(2)
                .ok()
                .and_then(|raw| serde_json::from_str(&raw).ok()),
            kind: row.get(3)?,
            rank: row.get(4)?,
        })
    };

    let (count_table, count_expr) = match (&trigram, &bigram) {
        (Some(tri), _) => ("chunk_trigram", tri.clone()),
        (None, Some(big)) => ("chunk_fts", big.clone()),
        (None, None) => return Ok(out),
    };
    let ranked = count_matches(conn, count_table, &count_expr)? <= MAX_MATCHES_FOR_RANKING;

    let ranking = |table: &str| {
        if ranked {
            format!("bm25({table})")
        } else {
            "0.0".to_string()
        }
    };
    let order = |table: &str| {
        if ranked {
            // BM25 over the whole match set is acceptable while the set is small.
            format!("ORDER BY bm25({table})")
        } else {
            // Careful: an ORDER BY here would sort every match (and the path join)
            // before LIMIT. Without it SQLite streams FTS rows and stops at LIMIT.
            String::new()
        }
    };

    match (trigram, bigram) {
        (Some(tri), Some(big)) => {
            let sql = format!(
                "SELECT p.id, c.text, c.locator_json, c.kind, {rank}
                   FROM chunk_fts
                   JOIN chunks c ON c.id = chunk_fts.rowid
                   JOIN file_paths p ON p.content_id = c.content_id AND p.deleted_at IS NULL
                  WHERE chunk_fts MATCH ?1
                    AND c.id IN (SELECT rowid FROM chunk_trigram WHERE chunk_trigram MATCH ?2)
                  {order}
                  LIMIT ?3",
                rank = ranking("chunk_fts"),
                order = order("chunk_fts"),
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params![big, tri, limit], map_row)?;
            for row in rows {
                out.push(row?);
            }
        }
        (Some(tri), None) => {
            let sql = format!(
                "SELECT p.id, c.text, c.locator_json, c.kind, {rank}
                   FROM chunk_trigram
                   JOIN chunks c ON c.id = chunk_trigram.rowid
                   JOIN file_paths p ON p.content_id = c.content_id AND p.deleted_at IS NULL
                  WHERE chunk_trigram MATCH ?1
                  {order}
                  LIMIT ?2",
                rank = ranking("chunk_trigram"),
                order = order("chunk_trigram"),
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params![tri, limit], map_row)?;
            for row in rows {
                out.push(row?);
            }
        }
        (None, Some(big)) => {
            let sql = format!(
                "SELECT p.id, c.text, c.locator_json, c.kind, {rank}
                   FROM chunk_fts
                   JOIN chunks c ON c.id = chunk_fts.rowid
                   JOIN file_paths p ON p.content_id = c.content_id AND p.deleted_at IS NULL
                  WHERE chunk_fts MATCH ?1
                  {order}
                  LIMIT ?2",
                rank = ranking("chunk_fts"),
                order = order("chunk_fts"),
            );
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(params![big, limit], map_row)?;
            for row in rows {
                out.push(row?);
            }
        }
        (None, None) => {}
    }
    out.sort_by(|left, right| left.rank.total_cmp(&right.rank));
    out.truncate(limit as usize);
    Ok(out)
}

fn load_rows(conn: &Connection, ids: &[i64], request: &SearchRequest) -> Result<HashMap<i64, Row>> {
    let mut map = HashMap::new();
    if ids.is_empty() {
        return Ok(map);
    }
    let mut sql = format!(
        "SELECT p.id, p.display_path, p.name, p.name_key, p.parent_key, p.ext, p.size,
                p.mtime_ns, p.state, p.is_cloud_placeholder
           FROM file_paths p
          WHERE p.deleted_at IS NULL
            AND p.id IN ({})
            AND EXISTS (
                SELECT 1 FROM file_source_links l
                  JOIN sources s ON s.id = l.source_id
                 WHERE l.path_id = p.id AND l.active = 1 AND s.enabled = 1
            )",
        placeholders(ids.len())
    );
    if !request.source_ids.is_empty() {
        sql.push_str(&format!(
            " AND EXISTS (SELECT 1 FROM file_source_links l2
                           WHERE l2.path_id = p.id AND l2.active = 1
                             AND l2.source_id IN ({}))",
            placeholders(request.source_ids.len())
        ));
    }
    if !request.formats.is_empty() {
        sql.push_str(&format!(
            " AND p.ext IN ({})",
            placeholders(request.formats.len())
        ));
    }
    if request.modified_after.is_some() {
        sql.push_str(" AND p.mtime_ns >= ?");
    }
    if request.modified_before.is_some() {
        sql.push_str(" AND p.mtime_ns <= ?");
    }

    let mut values: Vec<rusqlite::types::Value> = ids
        .iter()
        .map(|id| rusqlite::types::Value::Integer(*id))
        .collect();
    for source_id in &request.source_ids {
        values.push(rusqlite::types::Value::Integer(*source_id));
    }
    for format in &request.formats {
        values.push(rusqlite::types::Value::Text(format.to_lowercase()));
    }
    if let Some(after) = request.modified_after {
        values.push(rusqlite::types::Value::Integer(after));
    }
    if let Some(before) = request.modified_before {
        values.push(rusqlite::types::Value::Integer(before));
    }

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(values.iter()), |row| {
        Ok(Row {
            id: row.get(0)?,
            display_path: row.get(1)?,
            name: row.get(2)?,
            name_key: row.get(3)?,
            parent_key: row.get(4)?,
            ext: row.get(5)?,
            size: row.get(6)?,
            mtime_ns: row.get(7)?,
            state: row.get(8)?,
            is_cloud_placeholder: row.get::<_, i64>(9)? != 0,
        })
    })?;
    for row in rows {
        let row = row?;
        map.insert(row.id, row);
    }
    Ok(map)
}

fn sources_for(conn: &Connection, ids: &[i64]) -> Result<HashMap<i64, Vec<HitSource>>> {
    let mut map: HashMap<i64, Vec<HitSource>> = HashMap::new();
    if ids.is_empty() {
        return Ok(map);
    }
    let sql = format!(
        "SELECT l.path_id, s.id, s.label
           FROM file_source_links l
           JOIN sources s ON s.id = l.source_id
          WHERE l.active = 1 AND s.enabled = 1 AND l.path_id IN ({})",
        placeholders(ids.len())
    );
    let mut stmt = conn.prepare(&sql)?;
    let values: Vec<rusqlite::types::Value> = ids
        .iter()
        .map(|id| rusqlite::types::Value::Integer(*id))
        .collect();
    let rows = stmt.query_map(rusqlite::params_from_iter(values.iter()), |row| {
        Ok((
            row.get::<_, i64>(0)?,
            HitSource {
                id: row.get(1)?,
                label: row.get(2)?,
            },
        ))
    })?;
    for row in rows {
        let (path_id, source) = row?;
        map.entry(path_id).or_default().push(source);
    }
    Ok(map)
}

/// Execute a search request against the current index.
pub fn search(conn: &Connection, request: &SearchRequest) -> Result<SearchPage> {
    let started = std::time::Instant::now();
    let mut notices = Vec::new();
    let plan = text::plan_query(&request.q);
    let limit = request.limit().min(MAX_PAGE);

    if plan.terms.is_empty() {
        return Ok(SearchPage {
            hits: Vec::new(),
            next_cursor: None,
            notices,
            took_ms: started.elapsed().as_millis() as u64,
            scanned_rows: 0,
            total_hits: 0,
        });
    }
    if plan.degraded {
        notices.push(SearchNotice::NameOnlyShortQuery);
    }
    if matches!(
        request.mode,
        Some(SearchMode::Hybrid) | Some(SearchMode::Ask)
    ) {
        notices.push(SearchNotice::SemanticUnavailable);
    }

    let names = name_candidates(conn, &plan)?;
    let bodies = body_candidates(conn, &plan, BODY_CANDIDATE_LIMIT).unwrap_or_else(|error| {
        tracing::warn!(%error, "body search failed; falling back to names");
        notices.push(SearchNotice::BodyIndexUnavailable);
        Vec::new()
    });

    let mut scores: HashMap<i64, f64> = HashMap::new();
    let mut kinds: HashMap<i64, Vec<MatchKind>> = HashMap::new();
    let mut snippets: HashMap<i64, (String, Option<serde_json::Value>)> = HashMap::new();

    for (path_id, rank) in &names {
        let bonus = (-rank * 10.0).clamp(0.0, 100.0);
        *scores.entry(*path_id).or_insert(0.0) += 100.0 + bonus;
        kinds.entry(*path_id).or_default().push(MatchKind::FileName);
    }

    for body in &bodies {
        let path_id = body.path_id;
        let bonus = (-body.rank * 50.0).clamp(0.0, 50.0);
        *scores.entry(path_id).or_insert(0.0) += 20.0 + bonus;
        let kind = if body.kind == "ocr" {
            MatchKind::Ocr
        } else {
            MatchKind::Body
        };
        kinds.entry(path_id).or_default().push(kind);
        snippets.entry(path_id).or_insert_with(|| {
            (
                text::make_snippet(&body.text, &plan.terms, 160),
                body.locator.clone(),
            )
        });
    }

    let mut all_ids: Vec<i64> = scores.keys().copied().collect();
    all_ids.sort_unstable();
    let scanned_rows = all_ids.len() as i64;
    let rows = load_rows(conn, &all_ids, request)?;
    let source_map = sources_for(conn, &all_ids)?;

    let normalized_query = plan.normalized.trim().to_string();
    let mut hits: Vec<SearchHit> = Vec::new();
    for (path_id, mut score) in scores {
        let Some(row) = rows.get(&path_id) else {
            continue;
        };
        if !normalized_query.is_empty() {
            let name = &row.name_key;
            if *name == normalized_query {
                score += 1000.0;
                kinds.entry(path_id).or_default().push(MatchKind::FileName);
            } else if name.starts_with(&normalized_query) {
                score += 500.0;
            } else if name.contains(&normalized_query) {
                score += 250.0;
            }
        }
        let mut hit_kinds = kinds.remove(&path_id).unwrap_or_default();
        hit_kinds.sort_by_key(|kind| format!("{kind:?}"));
        hit_kinds.dedup();
        let (snippet, locator) = match snippets.remove(&path_id) {
            Some((snippet, locator)) => (Some(snippet), locator),
            None => (None, None),
        };
        hits.push(SearchHit {
            path_id,
            name: row.name.clone(),
            display_path: row.display_path.clone(),
            parent_path: row.parent_key.clone(),
            ext: row.ext.clone(),
            size: row.size,
            mtime_ns: row.mtime_ns,
            sources: source_map.get(&path_id).cloned().unwrap_or_default(),
            snippet,
            locator,
            match_kinds: hit_kinds,
            score,
            index_state: row.state.clone(),
            is_cloud_placeholder: row.is_cloud_placeholder,
        });
    }

    hits.sort_by(|left, right| {
        right
            .score
            .total_cmp(&left.score)
            .then_with(|| right.mtime_ns.cmp(&left.mtime_ns))
            .then_with(|| left.path_id.cmp(&right.path_id))
    });

    finish_page(hits, request, limit, notices, started, scanned_rows)
}

/// Apply the cursor, truncate to the page size and build the response.
fn finish_page(
    mut hits: Vec<SearchHit>,
    request: &SearchRequest,
    limit: u32,
    notices: Vec<SearchNotice>,
    started: std::time::Instant,
    scanned_rows: i64,
) -> Result<SearchPage> {
    let total_hits = hits.len() as i64;
    let cursor = match &request.cursor {
        Some(value) if !value.is_empty() => Some(Cursor::decode(value)?),
        _ => None,
    };
    if let Some(cursor) = cursor {
        hits.retain(|hit| {
            Cursor {
                score: hit.score,
                mtime_ns: hit.mtime_ns,
                path_id: hit.path_id,
            }
            .is_after(&cursor)
        });
    }

    let has_more = hits.len() > limit as usize;
    hits.truncate(limit as usize);
    let next_cursor = if has_more {
        hits.last().map(|hit| {
            Cursor {
                score: hit.score,
                mtime_ns: hit.mtime_ns,
                path_id: hit.path_id,
            }
            .encode()
        })
    } else {
        None
    };

    Ok(SearchPage {
        hits,
        next_cursor,
        notices,
        took_ms: started.elapsed().as_millis() as u64,
        scanned_rows,
        total_hits,
    })
}

/// Hybrid retrieval: keyword candidates fused with semantic candidates using
/// reciprocal-rank fusion (k = 60). Falls back to keyword-only results and a
/// notice whenever the semantic side is unavailable.
pub fn search_with_embedder(
    conn: &Connection,
    request: &SearchRequest,
    embedder: Option<&dyn Embedder>,
) -> Result<SearchPage> {
    let mode = request.mode.unwrap_or(SearchMode::Keyword);
    if !matches!(mode, SearchMode::Hybrid | SearchMode::Ask) {
        return search(conn, request);
    }
    let Some(embedder) = embedder else {
        let mut page = search(conn, request)?;
        page.notices.push(SearchNotice::SemanticUnavailable);
        return Ok(page);
    };

    let started = std::time::Instant::now();
    let limit = request.limit().min(MAX_PAGE);

    let mut keyword_request = request.clone();
    keyword_request.mode = Some(SearchMode::Keyword);
    keyword_request.limit = Some(100);
    keyword_request.cursor = None;
    let mut keyword_page = search(conn, &keyword_request)?;

    let semantic = match semantic_candidates(conn, embedder, request) {
        Ok(list) => list,
        Err(error) => {
            tracing::warn!(%error, "semantic retrieval failed; using keyword results");
            let mut page = search(conn, request)?;
            page.notices.push(SearchNotice::SemanticUnavailable);
            return Ok(page);
        }
    };

    if semantic.is_empty() {
        let profile = embedder.profile();
        let has_vectors = match vectors::find_profile(conn, &profile)? {
            Some(id) => vectors::count(conn, id)? > 0,
            None => false,
        };
        if !has_vectors {
            keyword_page.notices.push(SearchNotice::SemanticUnavailable);
        }
        return finish_page(
            keyword_page.hits,
            request,
            limit,
            keyword_page.notices,
            started,
            keyword_page.scanned_rows,
        );
    }

    let mut notices = keyword_page.notices;
    notices.retain(|notice| *notice != SearchNotice::SemanticUnavailable);

    // Start from keyword hits, then add semantic-only paths.
    let mut fused: HashMap<i64, SearchHit> = HashMap::new();
    let mut scores: HashMap<i64, f32> = HashMap::new();
    for (rank, hit) in keyword_page.hits.iter().enumerate() {
        scores.insert(hit.path_id, rrf(rank, RRF_K));
        fused.insert(hit.path_id, hit.clone());
    }

    let semantic_only: Vec<i64> = semantic
        .iter()
        .enumerate()
        .filter(|(_, candidate)| !fused.contains_key(&candidate.path_id))
        .map(|(_, candidate)| candidate.path_id)
        .collect();
    if !semantic_only.is_empty() {
        let rows = load_rows(conn, &semantic_only, request)?;
        let source_map = sources_for(conn, &semantic_only)?;
        for candidate in &semantic {
            let Some(row) = rows.get(&candidate.path_id) else {
                continue;
            };
            fused.entry(candidate.path_id).or_insert_with(|| SearchHit {
                path_id: candidate.path_id,
                name: row.name.clone(),
                display_path: row.display_path.clone(),
                parent_path: row.parent_key.clone(),
                ext: row.ext.clone(),
                size: row.size,
                mtime_ns: row.mtime_ns,
                sources: source_map
                    .get(&candidate.path_id)
                    .cloned()
                    .unwrap_or_default(),
                snippet: None,
                locator: None,
                match_kinds: Vec::new(),
                score: 0.0,
                index_state: row.state.clone(),
                is_cloud_placeholder: row.is_cloud_placeholder,
            });
        }
    }

    for (rank, candidate) in semantic.iter().enumerate() {
        let entry = scores.entry(candidate.path_id).or_insert(0.0);
        *entry += rrf(rank, RRF_K);
        if let Some(hit) = fused.get_mut(&candidate.path_id) {
            if hit.snippet.is_none() {
                hit.snippet = Some(text::make_snippet(
                    &candidate.text,
                    std::slice::from_ref(&request.q),
                    160,
                ));
                hit.locator = candidate.locator.clone();
            }
            if !hit.match_kinds.contains(&MatchKind::Body) {
                hit.match_kinds.push(MatchKind::Body);
            }
        }
    }

    let normalized = text::normalize(&request.q).trim().to_string();
    let mut hits: Vec<SearchHit> = fused
        .into_values()
        .map(|mut hit| {
            let mut score = scores.get(&hit.path_id).copied().unwrap_or(0.0);
            if !normalized.is_empty() && hit.name.to_lowercase() == normalized {
                // Explicit file names and identifiers keep winning.
                score += 0.05;
            }
            hit.score = score as f64 * 1000.0;
            hit
        })
        .collect();

    hits.sort_by(|left, right| {
        right
            .score
            .total_cmp(&left.score)
            .then_with(|| right.mtime_ns.cmp(&left.mtime_ns))
            .then_with(|| left.path_id.cmp(&right.path_id))
    });

    let scanned_rows = keyword_page.scanned_rows + semantic.len() as i64;
    finish_page(hits, request, limit, notices, started, scanned_rows)
}

struct SemanticCandidate {
    path_id: i64,
    similarity: f32,
    text: String,
    locator: Option<serde_json::Value>,
}

fn semantic_candidates(
    conn: &Connection,
    embedder: &dyn Embedder,
    request: &SearchRequest,
) -> Result<Vec<SemanticCandidate>> {
    let profile = embedder.profile();
    let Some(profile_id) = vectors::find_profile(conn, &profile)? else {
        return Ok(Vec::new());
    };
    let stored = vectors::load_for_scan(conn, profile_id)?;
    if stored.is_empty() {
        return Ok(Vec::new());
    }

    let mut query_vectors = embedder.embed(std::slice::from_ref(&request.q))?;
    if query_vectors.len() != 1 {
        return Err(CoreError::unavailable("嵌入服务返回的向量数量不正确"));
    }
    let mut query = query_vectors.remove(0);
    validate_vector(&query, profile.dims)?;
    if profile.normalize {
        normalize(&mut query);
    }

    let mut scored: Vec<(f32, i64)> = stored
        .iter()
        .filter(|(_, vector)| vector.len() == profile.dims)
        .map(|(chunk_id, vector)| (cosine_similarity(&query, vector), *chunk_id))
        .filter(|(similarity, _)| *similarity >= MIN_SEMANTIC_SIMILARITY)
        .collect();
    scored.sort_by(|left, right| right.0.total_cmp(&left.0));
    scored.truncate(80);

    let chunk_ids: Vec<i64> = scored.iter().map(|(_, chunk_id)| *chunk_id).collect();
    let mapping = vectors::chunk_paths(conn, &chunk_ids, &request.source_ids)?;
    let texts = vectors::chunk_texts(conn, &chunk_ids)?;

    let score_by_chunk: HashMap<i64, f32> = scored.iter().map(|(s, c)| (*c, *s)).collect();
    let mut best: HashMap<i64, (f32, i64)> = HashMap::new();
    for (chunk_id, _content_id, path_id) in &mapping {
        let Some(score) = score_by_chunk.get(chunk_id) else {
            continue;
        };
        let entry = best.entry(*path_id).or_insert((*score, *chunk_id));
        if *score > entry.0 {
            *entry = (*score, *chunk_id);
        }
    }

    let mut out: Vec<SemanticCandidate> = best
        .into_iter()
        .map(|(path_id, (similarity, chunk_id))| {
            let (text, locator) = texts.get(&chunk_id).cloned().unwrap_or_default();
            SemanticCandidate {
                path_id,
                similarity,
                text,
                locator,
            }
        })
        .collect();
    out.sort_by(|left, right| right.similarity.total_cmp(&left.similarity));
    out.truncate(80);
    Ok(out)
}

/// Resolve a hit to an existing, still-visible file before opening it.
pub fn openable_path(conn: &Connection, path_id: i64) -> Result<(String, String)> {
    let row: Option<(String, String, Option<String>)> = conn
        .query_row(
            "SELECT display_path, state, deleted_at FROM file_paths WHERE id = ?1",
            params![path_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((display_path, state, deleted_at)) = row else {
        return Err(CoreError::not_found("该文件不在索引中"));
    };
    if deleted_at.is_some() {
        return Err(CoreError::not_found("该文件已从索引中移除"));
    }
    if state == "restricted" {
        return Err(CoreError::permission("当前用户无法读取该文件"));
    }
    let visible = crate::db::files::has_visible_source(conn, path_id)?;
    if !visible {
        return Err(CoreError::permission("该文件所属来源已停用"));
    }
    if !std::path::Path::new(&display_path).exists() {
        return Err(CoreError::not_found("文件已不在原路径"));
    }
    Ok((display_path, state))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_round_trips() {
        let cursor = Cursor {
            score: 1234.5,
            mtime_ns: 42,
            path_id: 7,
        };
        let encoded = cursor.encode();
        let decoded = Cursor::decode(&encoded).expect("decode");
        assert_eq!(decoded.score, cursor.score);
        assert_eq!(decoded.mtime_ns, cursor.mtime_ns);
        assert_eq!(decoded.path_id, cursor.path_id);
    }

    #[test]
    fn cursor_ordering_is_stable() {
        let a = Cursor {
            score: 10.0,
            mtime_ns: 5,
            path_id: 1,
        };
        let b = Cursor {
            score: 9.0,
            mtime_ns: 5,
            path_id: 1,
        };
        assert!(b.is_after(&a));
        assert!(!a.is_after(&b));
        let c = Cursor {
            score: 10.0,
            mtime_ns: 6,
            path_id: 1,
        };
        assert!(!c.is_after(&a));
        let d = Cursor {
            score: 10.0,
            mtime_ns: 5,
            path_id: 2,
        };
        assert!(d.is_after(&a));
    }

    #[test]
    fn rejects_garbage_cursor() {
        assert!(Cursor::decode("not-base64!!").is_err());
    }
}
