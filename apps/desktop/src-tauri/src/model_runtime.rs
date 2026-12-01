//! Build providers from user settings.
//!
//! Nothing here runs at startup: providers are constructed lazily by the command
//! or pipeline that needs them, so a disabled or unreachable model never affects
//! scanning or keyword search.

use std::sync::Arc;

use model_client::provider::{MockChat, MockEmbedder, OllamaChat, OllamaEmbedder};
use search_core::model::Settings;
use search_core::providers::{ChatProvider, Embedder};
/// Verification hook: `LOCAL_SEARCH_MODEL_MOCK=1` swaps in the deterministic
/// providers so the full embedding + RAG path can be exercised on a machine
/// without Ollama. It is environment-gated (never a UI toggle) and documented in
/// `docs/verification.md`; normal runs always use Ollama.
fn mock_enabled() -> bool {
    matches!(
        std::env::var("LOCAL_SEARCH_MODEL_MOCK").as_deref(),
        Ok("1") | Ok("true")
    )
}

/// Embedding provider, or `None` when the user has not enabled semantic search.
pub fn build_embedder(settings: &Settings) -> Option<Arc<dyn Embedder>> {
    if !settings.embedding_enabled {
        return None;
    }
    if mock_enabled() {
        return Some(Arc::new(MockEmbedder::new(settings.embedding_dims())));
    }
    Some(Arc::new(OllamaEmbedder::new(
        settings.ollama_base_url.clone(),
        settings.embedding_model.clone(),
        settings.embedding_dims(),
    )))
}

/// Chat provider, or `None` when Q&A is disabled.
pub fn build_chat(settings: &Settings) -> Option<Arc<dyn ChatProvider>> {
    if !settings.chat_enabled {
        return None;
    }
    if mock_enabled() {
        return Some(Arc::new(MockChat::default()));
    }
    Some(Arc::new(OllamaChat::new(
        settings.ollama_base_url.clone(),
        settings.chat_model.clone(),
    )))
}
