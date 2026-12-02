//! Platform-independent search core: source rules, scanning orchestration,
//! SQLite storage, Chinese-aware retrieval and job scheduling.

pub mod chat;
pub mod db;
pub mod discover;
pub mod embed;
pub mod error;
pub mod formats;
pub mod ingest;
pub mod jobs;
pub mod model;
pub mod paths;
pub mod platform;
pub mod providers;
pub mod rag;
pub mod scan;
pub mod scheduler;
pub mod search;
pub mod text;

pub use error::{CoreError, ErrorKind, Result};
