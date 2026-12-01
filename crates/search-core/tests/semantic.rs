//! Hybrid retrieval and RAG evidence tests with deterministic fake providers.
//!
//! These run without Ollama or any network access: the fake embedder maps
//! synonyms into the same bucket so "semantic-only" retrieval is observable, and
//! the fake chat provider lets us assert citation validation exactly.

use std::path::Path;

use search_core::db::Database;
use search_core::embed;
use search_core::ingest::{ExtractBudget, ExtractOutcome, Extractor};
use search_core::model::{
    DiscoveredSource, ScanRequest, ScanTrigger, SearchMode, SearchRequest, SourceKind,
};
use search_core::platform::{CancelFlag, StdFsPlatform};
use search_core::providers::{normalize, ChatProvider, Embedder, EmbeddingProfile};
use search_core::rag;
use search_core::scan;
use search_core::search;

const DIMS: usize = 8;

/// Bucket 0: money/quotation words; bucket 1: contracts; bucket 2: meetings.
struct FakeEmbedder {
    dims: usize,
    /// Deliberately return a wrong length to test validation.
    break_dims: bool,
}

impl Default for FakeEmbedder {
    fn default() -> Self {
        Self {
            dims: DIMS,
            break_dims: false,
        }
    }
}

impl Embedder for FakeEmbedder {
    fn profile(&self) -> EmbeddingProfile {
        EmbeddingProfile::new("fake", "bucket", self.dims)
    }

    fn embed(&self, texts: &[String]) -> search_core::Result<Vec<Vec<f32>>> {
        let mut out = Vec::new();
        for text in texts {
            let mut vector = vec![0.0f32; self.dims];
            if text.contains("报价") || text.contains("总价") || text.contains("金额") {
                vector[0] += 1.0;
            }
            if text.contains("合同") || text.contains("协议") {
                vector[1] += 1.0;
            }
            if text.contains("会议") || text.contains("纪要") {
                vector[2] += 1.0;
            }
            // Texts with none of the buckets hash into their own dimension, so
            // unrelated texts are orthogonal (mirrors a real model's low score).
            if vector.iter().all(|value| *value == 0.0) {
                let hash = text.bytes().fold(0u32, |acc, byte| {
                    acc.wrapping_mul(31).wrapping_add(byte as u32)
                });
                let slot = 3 + (hash as usize % (self.dims - 3));
                vector[slot] = 1.0;
            }
            normalize(&mut vector);
            if self.break_dims {
                vector.truncate(self.dims - 2);
            }
            out.push(vector);
        }
        Ok(out)
    }
}

struct FakeChat {
    reply: String,
}

impl ChatProvider for FakeChat {
    fn label(&self) -> String {
        "fake-chat".to_string()
    }

    fn answer(&self, _system: &str, _user: &str) -> search_core::Result<String> {
        Ok(self.reply.clone())
    }
}

/// One line per chunk so body text is predictable.
struct LineExtractor;

impl Extractor for LineExtractor {
    fn extract(&self, path: &Path, ext: &str, _budget: &ExtractBudget) -> ExtractOutcome {
        if ext != "txt" {
            return ExtractOutcome::unsupported(ext, "only text fixtures");
        }
        let text = std::fs::read_to_string(path).unwrap_or_default();
        let chunks = text
            .lines()
            .filter(|line| !line.trim().is_empty())
            .map(|line| search_core::db::content::ChunkInput {
                text: line.to_string(),
                locator: serde_json::json!({"line": 1}),
                kind: "text".to_string(),
                lang: Some("zh".to_string()),
            })
            .collect();
        ExtractOutcome::ok("text", chunks)
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    root: std::path::PathBuf,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().expect("tempdir");
    let root = dir.path().to_path_buf();
    std::fs::create_dir_all(root.join("Documents")).expect("dir");
    // Keyword document: name and body contain 报价.
    std::fs::write(
        root.join("Documents").join("报价单.txt"),
        "报价单 明细\n软件许可 8000".as_bytes(),
    )
    .expect("write");
    // Semantic-only document: neither name nor body contains 报价, but it shares
    // the money bucket (总价) in the fake embedding space.
    std::fs::write(
        root.join("Documents").join("价格.txt"),
        "含税总价 12000 元".as_bytes(),
    )
    .expect("write");
    std::fs::write(
        root.join("Documents").join("会议纪要.txt"),
        "会议纪要 讨论了交付周期".as_bytes(),
    )
    .expect("write");
    Fixture { _dir: dir, root }
}

fn prepare(fixture: &Fixture, embed: bool) -> (Database, FakeEmbedder) {
    let db = Database::open(fixture.root.join("index.db")).expect("db");
    let platform = StdFsPlatform::default().with_known_folder(
        "Documents",
        "文档",
        fixture.root.join("Documents"),
    );
    let source = DiscoveredSource::new(
        "manual.semantic",
        1,
        "语义测试目录",
        SourceKind::Manual,
        fixture.root.join("Documents"),
    )
    .verified();
    scan::register_sources(&db, &[source]).expect("register");

    let cancel = CancelFlag::new();
    let mut progress = |_p: scan::ScanProgress| {};
    scan::run(
        &db,
        &platform,
        &ScanRequest::all(ScanTrigger::FirstRun),
        &cancel,
        &mut progress,
    )
    .expect("scan");
    search_core::jobs::drain_once(
        &db,
        &platform,
        &LineExtractor,
        50,
        &ExtractBudget::default(),
    )
    .expect("extract");

    let embedder = FakeEmbedder::default();
    if embed {
        let report = embed::run_once(&db, &embedder, 100, &cancel).expect("embed");
        assert_eq!(report.remaining, 0, "all chunks embedded: {report:?}");
        assert!(report.embedded >= 3);
    }
    (db, embedder)
}

fn hybrid(db: &Database, embedder: &FakeEmbedder, q: &str) -> search_core::model::SearchPage {
    let conn = db.writer().expect("writer");
    let request = SearchRequest {
        mode: Some(SearchMode::Hybrid),
        ..SearchRequest::new(q)
    };
    search::search_with_embedder(&conn, &request, Some(embedder)).expect("hybrid search")
}

#[test]
fn semantic_search_finds_documents_the_keyword_pass_misses() {
    let fixture = fixture();
    let (db, embedder) = prepare(&fixture, true);

    // Keyword-only: the price document does not contain 报价.
    let conn = db.writer().expect("writer");
    let keyword = search::search(&conn, &SearchRequest::new("报价")).expect("keyword");
    assert!(
        keyword.hits.iter().any(|hit| hit.name == "报价单.txt"),
        "keyword hit expected"
    );
    assert!(
        !keyword.hits.iter().any(|hit| hit.name == "价格.txt"),
        "价格.txt must not match the keyword pass: {:?}",
        keyword.hits.iter().map(|h| &h.name).collect::<Vec<_>>()
    );
    drop(conn);

    let page = hybrid(&db, &embedder, "报价");
    let names: Vec<&str> = page.hits.iter().map(|hit| hit.name.as_str()).collect();
    assert!(names.contains(&"报价单.txt"), "keyword hit kept: {names:?}");
    assert!(names.contains(&"价格.txt"), "semantic hit added: {names:?}");
    let price = page
        .hits
        .iter()
        .find(|hit| hit.name == "价格.txt")
        .expect("price hit");
    assert!(price
        .match_kinds
        .contains(&search_core::model::MatchKind::Body));
    assert!(price.snippet.is_some());
    assert!(!page
        .notices
        .contains(&search_core::model::SearchNotice::SemanticUnavailable));
}

#[test]
fn hybrid_without_vectors_degrades_to_keyword_and_says_so() {
    let fixture = fixture();
    let (db, embedder) = prepare(&fixture, false);
    let page = hybrid(&db, &embedder, "报价");
    assert!(page.hits.iter().any(|hit| hit.name == "报价单.txt"));
    assert!(
        page.notices
            .contains(&search_core::model::SearchNotice::SemanticUnavailable),
        "notices: {:?}",
        page.notices
    );
}

#[test]
fn embedding_dimension_mismatch_is_rejected() {
    let fixture = fixture();
    let (_db, _) = prepare(&fixture, false);
    let db = Database::open(fixture.root.join("vectors.db")).expect("db2");
    let platform = StdFsPlatform::default().with_known_folder(
        "Documents",
        "文档",
        fixture.root.join("Documents"),
    );
    scan::register_sources(
        &db,
        &[DiscoveredSource::new(
            "manual.semantic",
            1,
            "语义测试目录",
            SourceKind::Manual,
            fixture.root.join("Documents"),
        )],
    )
    .expect("register");
    let cancel = CancelFlag::new();
    let mut progress = |_p: scan::ScanProgress| {};
    scan::run(
        &db,
        &platform,
        &ScanRequest::all(ScanTrigger::FirstRun),
        &cancel,
        &mut progress,
    )
    .expect("scan");
    search_core::jobs::drain_once(
        &db,
        &platform,
        &LineExtractor,
        50,
        &ExtractBudget::default(),
    )
    .expect("extract");

    let broken = FakeEmbedder {
        dims: DIMS,
        break_dims: true,
    };
    let error = embed::run_once(&db, &broken, 5, &cancel).expect_err("dims must fail");
    assert!(error.message().contains("dimension"), "error: {error}");
}

#[test]
fn answer_cites_evidence_and_rejects_unknown_ids() {
    let fixture = fixture();
    let (db, embedder) = prepare(&fixture, true);
    let conn = db.writer().expect("writer");
    let request = SearchRequest::new("报价");

    let good = rag::answer(
        &conn,
        &request,
        &FakeChat {
            reply: "含税总价是 12000 元 [E1]。".into(),
        },
        Some(&embedder),
    )
    .expect("answer");
    assert!(!good.evidence.is_empty());
    assert_eq!(good.evidence[0].id, "E1");
    assert!(!good.uncited, "answer cited evidence");
    assert!(good.invalid_citations.is_empty());
    assert!(!good.degraded);

    let hallucinated = rag::answer(
        &conn,
        &request,
        &FakeChat {
            reply: "见 [E9] 与 [E2]。".into(),
        },
        Some(&embedder),
    )
    .expect("answer");
    assert!(hallucinated.degraded);
    assert!(hallucinated.invalid_citations.contains(&"E9".to_string()));
    assert!(!hallucinated.invalid_citations.contains(&"E2".to_string()));

    let uncited = rag::answer(
        &conn,
        &request,
        &FakeChat {
            reply: "我不确定。".into(),
        },
        Some(&embedder),
    )
    .expect("answer");
    assert!(uncited.uncited);
}

#[test]
fn answer_without_retrieval_evidence_says_not_found() {
    let fixture = fixture();
    let (db, embedder) = prepare(&fixture, true);
    let conn = db.writer().expect("writer");
    let request = SearchRequest::new("完全不存在的查询词xyz");
    let answer = rag::answer(
        &conn,
        &request,
        &FakeChat {
            reply: "这里不应该被调用 [E1]".into(),
        },
        Some(&embedder),
    )
    .expect("answer");
    assert!(
        answer.evidence.is_empty(),
        "unexpected evidence: {:?}",
        answer
            .evidence
            .iter()
            .map(|item| (&item.name, &item.snippet))
            .collect::<Vec<_>>()
    );
    assert!(answer.text.contains("未找到"));
}

#[test]
fn disabling_sources_removes_evidence_from_answers() {
    let fixture = fixture();
    let (db, embedder) = prepare(&fixture, true);
    {
        let conn = db.writer().expect("writer");
        for source in search_core::db::sources::list(&conn, true).expect("sources") {
            search_core::db::sources::set_enabled(&conn, source.id, false).expect("disable");
        }
    }
    let conn = db.writer().expect("writer");
    let answer = rag::answer(
        &conn,
        &SearchRequest::new("报价"),
        &FakeChat {
            reply: "[E1]".into(),
        },
        Some(&embedder),
    )
    .expect("answer");
    assert!(answer.evidence.is_empty(), "disabled sources must not leak");
    assert!(answer.text.contains("未找到"));
}

#[test]
fn embedding_can_be_cancelled_between_batches() {
    let fixture = fixture();
    let (db, _) = prepare(&fixture, false);
    let cancel = CancelFlag::new();
    cancel.cancel();
    let report = embed::run_once(&db, &FakeEmbedder::default(), 10, &cancel).expect("embed");
    assert!(report.cancelled);
    assert_eq!(report.embedded, 0);
}

#[test]
fn coverage_reports_partial_or_complete() {
    let fixture = fixture();
    let (db, embedder) = prepare(&fixture, true);
    let coverage = embed::coverage(&db, Some(&embedder)).expect("coverage");
    assert!(coverage.vectors > 0);
    assert_eq!(coverage.vectors, coverage.chunks);
    assert!(coverage.complete);
}
