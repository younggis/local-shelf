//! Domain models shared by the scanner, storage, retrieval and the desktop IPC.
//!
//! Field names are serialized as `camelCase` because these types cross into the
//! Vue frontend unchanged.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// How much trust we place in a discovered directory.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    /// Verified on a real machine; the rule carries evidence in the rule file.
    Verified,
    /// Structurally plausible but not yet verified on a real client install.
    Candidate,
}

impl Confidence {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Verified => "verified",
            Self::Candidate => "candidate",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "verified" => Self::Verified,
            _ => Self::Candidate,
        }
    }
}

/// Where the directory came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    /// A Windows known folder resolved through the shell API.
    KnownFolder,
    /// A directory matched by a packaged app rule.
    AppRule,
    /// A directory (or a rule-activated candidate) confirmed by directory shape.
    MigrationCandidate,
    /// A directory added by the user through the folder picker.
    Manual,
    /// A whole volume (or an arbitrary root) scanned with a document/image
    /// allowlist; non-matching entries are not indexed at all.
    Volume,
}

impl SourceKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::KnownFolder => "known_folder",
            Self::AppRule => "app_rule",
            Self::MigrationCandidate => "migration_candidate",
            Self::Manual => "manual",
            Self::Volume => "volume",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "known_folder" => Self::KnownFolder,
            "app_rule" => Self::AppRule,
            "manual" => Self::Manual,
            "volume" => Self::Volume,
            _ => Self::MigrationCandidate,
        }
    }
}

/// Visibility / health of a source root.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceState {
    Pending,
    Scanning,
    Online,
    Partial,
    Offline,
    Disabled,
}

impl SourceState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Scanning => "scanning",
            Self::Online => "online",
            Self::Partial => "partial",
            Self::Offline => "offline",
            Self::Disabled => "disabled",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "scanning" => Self::Scanning,
            "online" => Self::Online,
            "partial" => Self::Partial,
            "offline" => Self::Offline,
            "disabled" => Self::Disabled,
            _ => Self::Pending,
        }
    }
}

/// A source produced by discovery, before it is persisted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DiscoveredSource {
    pub rule_id: String,
    pub rule_version: u32,
    pub label: String,
    pub kind: SourceKind,
    pub app_ids: Vec<String>,
    pub root: PathBuf,
    pub display_path: String,
    pub confidence: Confidence,
    pub evidence: Vec<String>,
    /// Index only documents and images under this root; everything else is
    /// skipped before it can create a row.
    pub whole_drive: bool,
    /// Whether images under this source go to OCR. Whole-drive sources default
    /// to name-only indexing to keep a first full-disk pass bounded.
    pub ocr_images: bool,
}

impl DiscoveredSource {
    pub fn new(
        rule_id: impl Into<String>,
        rule_version: u32,
        label: impl Into<String>,
        kind: SourceKind,
        root: impl Into<PathBuf>,
    ) -> Self {
        let root = root.into();
        let display_path = crate::paths::clean_display(&root);
        Self {
            rule_id: rule_id.into(),
            rule_version,
            label: label.into(),
            kind,
            app_ids: Vec::new(),
            root,
            display_path,
            confidence: Confidence::Candidate,
            evidence: Vec::new(),
            whole_drive: false,
            ocr_images: true,
        }
    }

    /// Mark this source as a whole-volume scan limited to documents and images.
    pub fn volume(mut self, ocr_images: bool) -> Self {
        self.kind = SourceKind::Volume;
        self.whole_drive = true;
        self.ocr_images = ocr_images;
        self
    }

    pub fn with_app(mut self, app_id: impl Into<String>) -> Self {
        self.app_ids.push(app_id.into());
        self
    }

    pub fn verified(mut self) -> Self {
        self.confidence = Confidence::Verified;
        self
    }

    pub fn candidate(mut self) -> Self {
        self.confidence = Confidence::Candidate;
        self
    }

    pub fn with_evidence(mut self, evidence: impl Into<String>) -> Self {
        self.evidence.push(evidence.into());
        self
    }

    pub fn with_display_path(mut self, display: impl Into<String>) -> Self {
        self.display_path = display.into();
        self
    }
}

/// A persisted source with its current health and counters.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Source {
    pub id: i64,
    pub rule_id: String,
    pub rule_version: u32,
    pub label: String,
    pub kind: SourceKind,
    pub app_ids: Vec<String>,
    pub root_key: String,
    pub display_path: String,
    pub enabled: bool,
    pub confidence: Confidence,
    pub evidence: Vec<String>,
    pub state: SourceState,
    pub last_success_scan: Option<String>,
    pub file_count: i64,
    pub doc_count: i64,
    /// Only documents and images are indexed under this root.
    pub whole_drive: bool,
    /// Images under this source are OCR'd (whole-drive sources default off).
    pub ocr_images: bool,
}

/// Metadata read from the filesystem for one candidate file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FileMeta {
    pub path: PathBuf,
    pub display_path: String,
    pub size: i64,
    /// Exact modification time in nanoseconds since the Unix epoch.
    pub mtime_ns: i64,
    pub volume_id: Option<String>,
    pub file_id: Option<String>,
    /// A cloud (OneDrive / Files On-Demand) item whose data is not local.
    pub is_cloud_placeholder: bool,
    pub is_reparse: bool,
    pub read_only: bool,
}

impl FileMeta {
    pub fn name(&self) -> String {
        self.path
            .file_name()
            .map(|value| value.to_string_lossy().to_string())
            .unwrap_or_else(|| self.display_path.clone())
    }

    pub fn ext(&self) -> String {
        self.path
            .extension()
            .map(|value| value.to_string_lossy().to_lowercase())
            .unwrap_or_default()
    }
}

/// What triggered a scan batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanTrigger {
    FirstRun,
    Manual,
    Daily,
    Idle,
    FileEvents,
    Recovery,
}

impl ScanTrigger {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::FirstRun => "first_run",
            Self::Manual => "manual",
            Self::Daily => "daily",
            Self::Idle => "idle",
            Self::FileEvents => "file_events",
            Self::Recovery => "recovery",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "first_run" => Self::FirstRun,
            "manual" => Self::Manual,
            "daily" => Self::Daily,
            "idle" => Self::Idle,
            "file_events" => Self::FileEvents,
            _ => Self::Recovery,
        }
    }
}

/// Request passed to the scanner.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanRequest {
    pub trigger: ScanTrigger,
    /// Empty means "every enabled source".
    pub source_ids: Vec<i64>,
}

impl ScanRequest {
    pub fn all(trigger: ScanTrigger) -> Self {
        Self {
            trigger,
            source_ids: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanState {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl ScanState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "queued" => Self::Queued,
            "running" => Self::Running,
            "completed" => Self::Completed,
            "failed" => Self::Failed,
            "cancelled" => Self::Cancelled,
            _ => Self::Queued,
        }
    }

    /// A batch that did not finish a full enumeration must never drive deletion.
    pub fn is_complete(self) -> bool {
        matches!(self, Self::Completed)
    }
}

/// Live progress of one scan batch.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanStatus {
    pub scan_id: i64,
    pub trigger: ScanTrigger,
    pub state: ScanState,
    pub phase: String,
    pub started_at: Option<String>,
    pub finished_at: Option<String>,
    pub processed: i64,
    pub discovered: i64,
    pub error_count: i64,
    pub error_summary: Option<String>,
    pub source_ids: Vec<i64>,
}

/// Retrieval mode requested by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SearchMode {
    Keyword,
    Hybrid,
    Ask,
}

impl SearchMode {
    pub fn parse(value: &str) -> Self {
        match value {
            "hybrid" => Self::Hybrid,
            "ask" => Self::Ask,
            _ => Self::Keyword,
        }
    }
}

/// Why a hit matched, so the UI can explain the result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchKind {
    FileName,
    Path,
    Body,
    Ocr,
}

/// Search request from the desktop layer.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchRequest {
    pub q: String,
    #[serde(default)]
    pub source_ids: Vec<i64>,
    #[serde(default)]
    pub formats: Vec<String>,
    #[serde(default)]
    pub modified_after: Option<i64>,
    #[serde(default)]
    pub modified_before: Option<i64>,
    #[serde(default)]
    pub mode: Option<SearchMode>,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
}

impl SearchRequest {
    pub fn new(q: impl Into<String>) -> Self {
        Self {
            q: q.into(),
            ..Default::default()
        }
    }

    pub fn limit(&self) -> u32 {
        self.limit.unwrap_or(30).clamp(1, 100)
    }
}

/// Degradation notices returned alongside results.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SearchNotice {
    /// Query was too short for body search; only file names were searched.
    NameOnlyShortQuery,
    /// Trigram/body index was not available and the query fell back to names.
    BodyIndexUnavailable,
    /// Vector search was requested but no usable model profile exists.
    SemanticUnavailable,
    /// Semantic search timed out; keyword results are still shown.
    SemanticTimeout,
}

/// One ranked file result.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit {
    pub path_id: i64,
    pub name: String,
    pub display_path: String,
    pub parent_path: String,
    pub ext: String,
    pub size: i64,
    pub mtime_ns: i64,
    pub sources: Vec<HitSource>,
    pub snippet: Option<String>,
    pub locator: Option<serde_json::Value>,
    pub match_kinds: Vec<MatchKind>,
    pub score: f64,
    pub index_state: String,
    pub is_cloud_placeholder: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HitSource {
    pub id: i64,
    pub label: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchPage {
    pub hits: Vec<SearchHit>,
    pub next_cursor: Option<String>,
    pub notices: Vec<SearchNotice>,
    pub took_ms: u64,
    pub scanned_rows: i64,
    pub total_hits: i64,
}

/// File states persisted in `file_paths.state`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileState {
    PendingExtract,
    Extracting,
    Extracted,
    MetadataOnly,
    Unsupported,
    Failed,
    Restricted,
    Stale,
}

impl FileState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::PendingExtract => "pending_extract",
            Self::Extracting => "extracting",
            Self::Extracted => "extracted",
            Self::MetadataOnly => "metadata_only",
            Self::Unsupported => "unsupported",
            Self::Failed => "failed",
            Self::Restricted => "restricted",
            Self::Stale => "stale",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "extracting" => Self::Extracting,
            "extracted" => Self::Extracted,
            "metadata_only" => Self::MetadataOnly,
            "unsupported" => Self::Unsupported,
            "failed" => Self::Failed,
            "restricted" => Self::Restricted,
            "stale" => Self::Stale,
            _ => Self::PendingExtract,
        }
    }
}

/// Scheduling modes required by the plan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScheduleMode {
    Daily,
    Idle,
    Manual,
}

impl ScheduleMode {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Daily => "daily",
            Self::Idle => "idle",
            Self::Manual => "manual",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "idle" => Self::Idle,
            "manual" => Self::Manual,
            _ => Self::Daily,
        }
    }
}

/// Which remote/local model service backs embeddings and chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ModelProvider {
    /// Local Ollama daemon (`/api/embed`, `/api/chat`).
    #[default]
    #[serde(rename = "ollama")]
    Ollama,
    /// Any OpenAI-compatible endpoint (DashScope compatible mode, vLLM, OpenAI).
    #[serde(rename = "openai")]
    OpenAi,
}

/// User-configurable settings persisted as key/value rows.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub schedule_mode: ScheduleMode,
    /// Local wall-clock time, `HH:MM`.
    pub daily_time: String,
    pub idle_seconds: u32,
    pub run_on_startup: bool,
    pub keep_in_tray: bool,
    pub extract_concurrency: u32,
    pub ocr_enabled: bool,
    pub embedding_enabled: bool,
    pub chat_enabled: bool,
    pub ollama_base_url: String,
    /// Embedding/chat service used when `embedding_enabled`/`chat_enabled`.
    #[serde(default)]
    pub model_provider: ModelProvider,
    /// Full OpenAI-compatible API root, including the version segment.
    #[serde(default = "default_openai_base_url")]
    pub openai_base_url: String,
    /// Stored in the local settings row; leave empty to rely on the environment.
    #[serde(default)]
    pub openai_api_key: String,
    pub embedding_model: String,
    pub chat_model: String,
    /// Declared output dimension of the embedding model; must match the provider.
    #[serde(default = "default_embedding_dims")]
    pub embedding_dims: u32,
    /// Register every fixed drive as a whole-volume source on discovery.
    #[serde(default = "default_true")]
    pub auto_scan_drives: bool,
    /// Whether the user allowed importing chat exports (asked once at startup).
    #[serde(default)]
    pub chat_import_consented: bool,
    /// Import chat history from the export directory on every pipeline run.
    #[serde(default)]
    pub chat_import_enabled: bool,
    /// Where chat exports live; empty means `<data dir>/chat-export`.
    #[serde(default)]
    pub chat_import_dir: String,
    pub max_file_bytes: i64,
}

fn default_true() -> bool {
    true
}

fn default_embedding_dims() -> u32 {
    1024
}

fn default_openai_base_url() -> String {
    "https://api.openai.com/v1".to_string()
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            schedule_mode: ScheduleMode::Daily,
            daily_time: "23:00".to_string(),
            idle_seconds: 600,
            run_on_startup: true,
            keep_in_tray: true,
            extract_concurrency: 2,
            ocr_enabled: true,
            embedding_enabled: false,
            chat_enabled: false,
            ollama_base_url: "http://127.0.0.1:11434".to_string(),
            model_provider: ModelProvider::Ollama,
            openai_base_url: default_openai_base_url(),
            openai_api_key: String::new(),
            embedding_model: "bge-m3".to_string(),
            chat_model: "qwen2.5:7b".to_string(),
            embedding_dims: default_embedding_dims(),
            auto_scan_drives: true,
            chat_import_consented: false,
            chat_import_enabled: false,
            chat_import_dir: String::new(),
            max_file_bytes: 256 * 1024 * 1024,
        }
    }
}

impl Settings {
    pub fn embedding_dims(&self) -> usize {
        self.embedding_dims.max(1) as usize
    }
}

/// Aggregated index health shown on the sources/status page.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexStatus {
    pub file_count: i64,
    pub content_count: i64,
    pub chunk_count: i64,
    pub pending_jobs: i64,
    pub failed_jobs: i64,
    pub source_count: i64,
    pub enabled_source_count: i64,
    pub placeholder_count: i64,
    pub db_bytes: i64,
    pub last_scan_finished_at: Option<String>,
    pub last_scan_state: Option<String>,
    pub worker_ready: bool,
    pub ocr_ready: bool,
    pub pdf_ready: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_settings_json_gains_provider_defaults() {
        let legacy = r#"{
            "scheduleMode": "daily",
            "dailyTime": "23:00",
            "idleSeconds": 600,
            "runOnStartup": true,
            "keepInTray": true,
            "extractConcurrency": 2,
            "ocrEnabled": true,
            "embeddingEnabled": false,
            "chatEnabled": false,
            "ollamaBaseUrl": "http://127.0.0.1:11434",
            "embeddingModel": "bge-m3",
            "chatModel": "qwen2.5:7b",
            "embeddingDims": 1024,
            "maxFileBytes": 268435456
        }"#;
        let settings: Settings = serde_json::from_str(legacy).expect("legacy settings");
        assert_eq!(settings.model_provider, ModelProvider::Ollama);
        assert_eq!(settings.openai_base_url, "https://api.openai.com/v1");
        assert!(settings.openai_api_key.is_empty());
        assert!(settings.auto_scan_drives, "whole-computer default is on");
    }

    #[test]
    fn openai_settings_round_trip() {
        let settings = Settings {
            model_provider: ModelProvider::OpenAi,
            openai_base_url: "https://dashscope.aliyuncs.com/compatible-mode/v1".to_string(),
            openai_api_key: "sk-test".to_string(),
            embedding_model: "text-embedding-v4".to_string(),
            ..Settings::default()
        };
        let json = serde_json::to_string(&settings).expect("serialize");
        assert!(
            json.contains("\"modelProvider\":\"openai\""),
            "unexpected serialization: {json}"
        );
        let parsed: Settings = serde_json::from_str(&json).expect("parse");
        assert_eq!(parsed.model_provider, ModelProvider::OpenAi);
        assert_eq!(
            parsed.openai_base_url,
            "https://dashscope.aliyuncs.com/compatible-mode/v1"
        );
    }
}
