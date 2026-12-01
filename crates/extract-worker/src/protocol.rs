//! NDJSON protocol between the desktop shell and the extraction worker.
//!
//! One request per line, one response per line. Requests carry a bounded budget;
//! responses carry the extraction version and structured chunks so the parent
//! can commit them atomically.

use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerRequest {
    pub id: u64,
    pub method: String,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub ext: Option<String>,
    #[serde(default)]
    pub budget: Option<BudgetRequest>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BudgetRequest {
    #[serde(default)]
    pub max_bytes: Option<u64>,
    #[serde(default)]
    pub max_chunks: Option<usize>,
    #[serde(default)]
    pub deadline_secs: Option<u64>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerResponse {
    pub id: u64,
    pub ok: bool,
    pub protocol_version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status: Option<crate::engine::EngineStatus>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<search_core::ingest::ExtractOutcome>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<WorkerError>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerError {
    pub code: String,
    pub message: String,
}

impl WorkerResponse {
    pub fn ok(id: u64) -> Self {
        Self {
            id,
            ok: true,
            protocol_version: PROTOCOL_VERSION,
            status: None,
            result: None,
            error: None,
        }
    }

    pub fn error(id: u64, code: &str, message: impl Into<String>) -> Self {
        Self {
            id,
            ok: false,
            protocol_version: PROTOCOL_VERSION,
            status: None,
            result: None,
            error: Some(WorkerError {
                code: code.to_string(),
                message: message.into(),
            }),
        }
    }
}
