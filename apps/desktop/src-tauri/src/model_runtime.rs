//! Build model providers from settings and environment.
//!
//! Nothing here runs at startup: providers are constructed lazily by the command
//! or pipeline that needs them, so a disabled or unreachable model never affects
//! scanning or keyword search.
//!
//! Precedence for the OpenAI-compatible path: `MODEL_OPENAI_*` /
//! `MODEL_EMBEDDING_MODEL` environment variables override stored settings. That
//! lets a deployment inject credentials without rewriting the user profile, and
//! keeps API keys out of the settings row when the environment supplies them.

use std::sync::Arc;

use model_client::provider::{
    MockChat, MockEmbedder, OllamaChat, OllamaEmbedder, OpenAiChat, OpenAiClient,
};
use search_core::model::{ModelProvider, Settings};
use search_core::providers::{ChatProvider, Embedder};

fn env_value(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Verification hook: `LOCAL_SEARCH_MODEL_MOCK=1` swaps in the deterministic
/// providers so the full embedding + RAG path can be exercised without a model
/// service. It is environment-gated (never a UI toggle).
fn mock_enabled() -> bool {
    matches!(
        std::env::var("LOCAL_SEARCH_MODEL_MOCK").as_deref(),
        Ok("1") | Ok("true")
    )
}

/// Resolved OpenAI-compatible endpoint, key presence, embedding and chat models.
pub fn openai_endpoint(settings: &Settings) -> Option<(String, bool)> {
    let env_base = env_value("MODEL_OPENAI_BASE_URL");
    let use_openai = env_base.is_some() || settings.model_provider == ModelProvider::OpenAi;
    if !use_openai {
        return None;
    }
    let base = env_base.unwrap_or_else(|| settings.openai_base_url.clone());
    let key = openai_key(settings).is_some();
    Some((base, key))
}

fn openai_key(settings: &Settings) -> Option<String> {
    env_value("MODEL_OPENAI_API_KEY").or_else(|| {
        let stored = settings.openai_api_key.trim();
        (!stored.is_empty()).then(|| stored.to_string())
    })
}

fn openai_models(settings: &Settings) -> (String, String) {
    let embedding =
        env_value("MODEL_EMBEDDING_MODEL").unwrap_or_else(|| settings.embedding_model.clone());
    let chat = env_value("MODEL_OPENAI_MODEL").unwrap_or_else(|| settings.chat_model.clone());
    (embedding, chat)
}

pub fn provider_name(settings: &Settings) -> &'static str {
    if openai_endpoint(settings).is_some() {
        "openai"
    } else {
        "ollama"
    }
}

/// Embedding provider, or `None` when the user has not enabled semantic search.
pub fn build_embedder(settings: &Settings) -> Option<Arc<dyn Embedder>> {
    if !settings.embedding_enabled {
        return None;
    }
    if mock_enabled() {
        return Some(Arc::new(MockEmbedder::new(settings.embedding_dims())));
    }
    if let Some((base, _has_key)) = openai_endpoint(settings) {
        let (embedding_model, _) = openai_models(settings);
        return Some(Arc::new(OpenAiClient::new(
            base,
            openai_key(settings),
            embedding_model,
            settings.embedding_dims(),
        )));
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
    if let Some((base, _)) = openai_endpoint(settings) {
        let (_, chat_model) = openai_models(settings);
        return Some(Arc::new(OpenAiChat::new(
            base,
            openai_key(settings),
            chat_model,
        )));
    }
    Some(Arc::new(OllamaChat::new(
        settings.ollama_base_url.clone(),
        settings.chat_model.clone(),
    )))
}
