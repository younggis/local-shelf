//! Read-only search latency benchmark against an existing index database.
//!
//! Usage:
//!   cargo run -p search-core --example search_bench -- --db <index.db> --runs 15
//!   cargo run -p search-core --example search_bench -- --db <index.db> --query 报价单
//!
//! The benchmark opens the database read-only and runs mixed Chinese queries,
//! reporting p50/p95/p99 latency plus hit counts. It never writes to the index.

use std::path::PathBuf;
use std::time::Instant;

use rusqlite::{Connection, OpenFlags};
use search_core::model::SearchRequest;
use search_core::search;

const DEFAULT_QUERIES: &[&str] = &[
    "报价单",
    "合同",
    "会议纪要",
    "发票",
    "报价",
    "腾讯电子签",
    "5G",
    "数据字典",
    "项目",
    "总结",
];

fn percentile(sorted: &[u128], percent: f64) -> u128 {
    if sorted.is_empty() {
        return 0;
    }
    let index = ((sorted.len() as f64 - 1.0) * percent).round() as usize;
    sorted[index.min(sorted.len() - 1)]
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut db = None;
    let mut runs = 15usize;
    let mut query_override: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--db" => db = args.next().map(PathBuf::from),
            "--runs" => {
                runs = args
                    .next()
                    .and_then(|value| value.parse().ok())
                    .unwrap_or(15)
            }
            "--query" => query_override = args.next(),
            other => return Err(format!("unknown argument: {other}").into()),
        }
    }
    let db = db.ok_or("--db is required")?;
    let connection = Connection::open_with_flags(
        &db,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;

    let queries: Vec<String> = match query_override {
        Some(query) => vec![query],
        None => DEFAULT_QUERIES
            .iter()
            .map(|item| (*item).to_string())
            .collect(),
    };

    let chunks: i64 = connection.query_row("SELECT count(*) FROM chunks", [], |row| row.get(0))?;
    let files: i64 = connection.query_row(
        "SELECT count(*) FROM file_paths WHERE deleted_at IS NULL",
        [],
        |row| row.get(0),
    )?;
    println!(
        "db={} files={files} chunks={chunks} runs_per_query={runs}",
        db.display()
    );

    let mut samples: Vec<u128> = Vec::new();
    for query in &queries {
        let mut timings = Vec::new();
        let mut hits = 0i64;
        for _ in 0..runs {
            let started = Instant::now();
            let page = search::search(&connection, &SearchRequest::new(query))?;
            timings.push(started.elapsed().as_micros());
            hits = page.total_hits;
        }
        timings.sort_unstable();
        let p50 = percentile(&timings, 0.50);
        let p95 = percentile(&timings, 0.95);
        println!(
            "{query:<12} hits={hits:<6} p50={p50:>6}us p95={p95:>6}us max={:>6}us",
            timings.last().copied().unwrap_or(0)
        );
        samples.extend(timings);
    }

    samples.sort_unstable();
    println!(
        "overall n={} p50={}us p95={}us p99={}us max={}us",
        samples.len(),
        percentile(&samples, 0.50),
        percentile(&samples, 0.95),
        percentile(&samples, 0.99),
        samples.last().copied().unwrap_or(0)
    );
    Ok(())
}
