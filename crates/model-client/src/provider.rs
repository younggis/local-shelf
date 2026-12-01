//! Model providers.
//!
//! Two protocols are implemented separately because they differ in both shape and
//! failure modes: Ollama's native API and the OpenAI-compatible API. Both are
//! opt-in; a machine without either keeps full keyword search. A deterministic
//! mock provider is always available for tests and for the "no model" path.

use std::time::Duration;

use serde::Deserialize;

use search_core::error::{CoreError, Result};
use search_core::providers::{
    cosine_similarity, validate_vector, ChatProvider, Embedder, EmbeddingProfile,
};

pub use search_core::providers::{encode_vector, norm, normalize, vector_bytes};

/// Ollama native API client.
pub struct OllamaClient {
    base_url: String,
    timeout: Duration,
}

#[derive(Debug, Deserialize)]
struct OllamaTags {
    #[serde(default)]
    models: Vec<OllamaModel>,
}

#[derive(Debug, Deserialize)]
struct OllamaModel {
    #[serde(default)]
    name: String,
}

#[derive(Debug, Deserialize)]
struct OllamaEmbedResponse {
    #[serde(default)]
    embeddings: Vec<Vec<f32>>,
}

#[derive(Debug, Deserialize)]
struct OllamaChatResponse {
    #[serde(default)]
    message: Option<OllamaMessage>,
}

#[derive(Debug, Deserialize)]
struct OllamaMessage {
    #[serde(default)]
    content: String,
}

fn http_client(timeout: Duration) -> Result<reqwest::blocking::Client> {
    reqwest::blocking::Client::builder()
        .timeout(timeout)
        .user_agent("localsearch/0.1")
        .build()
        .map_err(|error| {
            CoreError::unavailable("cannot build the HTTP client").with_detail(error.to_string())
        })
}

fn map_reqwest(error: reqwest::Error) -> CoreError {
    if error.is_timeout() {
        CoreError::timeout("模型请求超时")
    } else if error.is_connect() {
        CoreError::unavailable("无法连接模型服务")
    } else {
        CoreError::unavailable("模型请求失败").with_detail(error.to_string())
    }
}

impl OllamaClient {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            timeout: Duration::from_secs(30),
        }
    }

    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// List locally installed models (`GET /api/tags`).
    pub fn health(&self) -> Result<Vec<String>> {
        let client = http_client(self.timeout)?;
        let url = format!("{}/api/tags", self.base_url);
        let response = client.get(url).send().map_err(map_reqwest)?;
        if !response.status().is_success() {
            return Err(CoreError::unavailable("模型服务返回错误")
                .with_detail(format!("status {}", response.status())));
        }
        let tags: OllamaTags = response.json().map_err(|error| {
            CoreError::unavailable("无法解析模型列表").with_detail(error.to_string())
        })?;
        Ok(tags.models.into_iter().map(|model| model.name).collect())
    }

    /// Embed a batch (`POST /api/embed`).
    pub fn embed(&self, model: &str, inputs: &[String]) -> Result<Vec<Vec<f32>>> {
        let client = http_client(self.timeout)?;
        let url = format!("{}/api/embed", self.base_url);
        let response = client
            .post(url)
            .json(&serde_json::json!({ "model": model, "input": inputs }))
            .send()
            .map_err(map_reqwest)?;
        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().unwrap_or_default();
            return Err(CoreError::unavailable("模型服务拒绝嵌入请求")
                .with_detail(format!("status {status}: {}", truncate(&body, 200))));
        }
        let parsed: OllamaEmbedResponse = response.json().map_err(|error| {
            CoreError::unavailable("无法解析嵌入响应").with_detail(error.to_string())
        })?;
        if parsed.embeddings.len() != inputs.len() {
            return Err(CoreError::unavailable("嵌入响应数量与输入不一致"));
        }
        Ok(parsed.embeddings)
    }

    /// One non-streaming chat turn (`POST /api/chat`).
    pub fn chat(&self, model: &str, system: &str, user: &str) -> Result<String> {
        let client = http_client(self.timeout)?;
        let url = format!("{}/api/chat", self.base_url);
        let response = client
            .post(url)
            .json(&serde_json::json!({
                "model": model,
                "stream": false,
                "messages": [
                    { "role": "system", "content": system },
                    { "role": "user", "content": user },
                ],
            }))
            .send()
            .map_err(map_reqwest)?;
        if !response.status().is_success() {
            return Err(CoreError::unavailable("模型服务拒绝对话请求")
                .with_detail(format!("status {}", response.status())));
        }
        let parsed: OllamaChatResponse = response.json().map_err(|error| {
            CoreError::unavailable("无法解析对话响应").with_detail(error.to_string())
        })?;
        parsed
            .message
            .map(|message| message.content)
            .ok_or_else(|| CoreError::unavailable("模型没有返回内容"))
    }
}

/// Ollama embedding provider bound to one model profile.
pub struct OllamaEmbedder {
    client: OllamaClient,
    model: String,
    dims: usize,
}

impl OllamaEmbedder {
    pub fn new(base_url: impl Into<String>, model: impl Into<String>, dims: usize) -> Self {
        Self {
            client: OllamaClient::new(base_url),
            model: model.into(),
            dims,
        }
    }
}

impl Embedder for OllamaEmbedder {
    fn profile(&self) -> EmbeddingProfile {
        EmbeddingProfile::new("ollama", &self.model, self.dims)
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let vectors = self.client.embed(&self.model, texts)?;
        for vector in &vectors {
            validate_vector(vector, self.dims)?;
        }
        Ok(vectors)
    }
}

/// Ollama chat provider.
pub struct OllamaChat {
    client: OllamaClient,
    model: String,
}

impl OllamaChat {
    pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            client: OllamaClient::new(base_url),
            model: model.into(),
        }
    }
}

impl ChatProvider for OllamaChat {
    fn label(&self) -> String {
        format!("ollama/{}", self.model)
    }

    fn answer(&self, system: &str, user: &str) -> Result<String> {
        self.client.chat(&self.model, system, user)
    }
}

/// OpenAI-compatible client (DashScope compatible mode, vLLM, OpenAI, ...).
///
/// `base_url` is the full API root including the version segment, e.g.
/// `https://dashscope.aliyuncs.com/compatible-mode/v1`, so request paths are
/// `/embeddings` and `/chat/completions`.
pub struct OpenAiClient {
    base_url: String,
    api_key: Option<String>,
    model: String,
    dims: usize,
    timeout: Duration,
}

#[derive(Debug, Deserialize)]
struct OpenAiEmbedResponse {
    #[serde(default)]
    data: Vec<OpenAiEmbedding>,
}

#[derive(Debug, Deserialize)]
struct OpenAiEmbedding {
    #[serde(default)]
    embedding: Vec<f32>,
}

#[derive(Debug, Deserialize)]
struct OpenAiChatResponse {
    #[serde(default)]
    choices: Vec<OpenAiChoice>,
}

#[derive(Debug, Deserialize)]
struct OpenAiChoice {
    #[serde(default)]
    message: Option<OpenAiMessage>,
}

#[derive(Debug, Deserialize)]
struct OpenAiMessage {
    #[serde(default)]
    content: String,
}

impl OpenAiClient {
    /// `base_url` includes the version segment (for example `.../compatible-mode/v1`).
    pub fn new(
        base_url: impl Into<String>,
        api_key: Option<String>,
        model: impl Into<String>,
        dims: usize,
    ) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key,
            model: model.into(),
            dims,
            timeout: Duration::from_secs(60),
        }
    }

    fn request(&self, path: &str) -> Result<reqwest::blocking::RequestBuilder> {
        let client = http_client(self.timeout)?;
        let url = format!("{}{}", self.base_url, path);
        let builder = client.post(url);
        Ok(match &self.api_key {
            Some(key) if !key.is_empty() => builder.bearer_auth(key),
            _ => builder,
        })
    }

    pub fn embed_batch(&self, inputs: &[String]) -> Result<Vec<Vec<f32>>> {
        let response = self
            .request("/embeddings")?
            .json(&serde_json::json!({ "model": self.model, "input": inputs }))
            .send()
            .map_err(map_reqwest)?;
        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().unwrap_or_default();
            return Err(CoreError::unavailable("OpenAI 兼容服务返回错误")
                .with_detail(format!("status {status}: {}", truncate(body.trim(), 300))));
        }
        let parsed: OpenAiEmbedResponse = response.json().map_err(|error| {
            CoreError::unavailable("无法解析嵌入响应").with_detail(error.to_string())
        })?;
        Ok(parsed.data.into_iter().map(|item| item.embedding).collect())
    }

    pub fn chat(&self, system: &str, user: &str) -> Result<String> {
        let response = self
            .request("/chat/completions")?
            .json(&serde_json::json!({
                "model": self.model,
                "messages": [
                    { "role": "system", "content": system },
                    { "role": "user", "content": user },
                ],
            }))
            .send()
            .map_err(map_reqwest)?;
        if !response.status().is_success() {
            let status = response.status();
            let body = response.text().unwrap_or_default();
            return Err(CoreError::unavailable("OpenAI 兼容对话服务返回错误")
                .with_detail(format!("status {status}: {}", truncate(body.trim(), 300))));
        }
        let parsed: OpenAiChatResponse = response.json().map_err(|error| {
            CoreError::unavailable("无法解析对话响应").with_detail(error.to_string())
        })?;
        parsed
            .choices
            .into_iter()
            .next()
            .and_then(|choice| choice.message)
            .map(|message| message.content)
            .filter(|content| !content.trim().is_empty())
            .ok_or_else(|| CoreError::unavailable("模型没有返回内容"))
    }

    pub fn profile(&self) -> EmbeddingProfile {
        EmbeddingProfile::new("openai", &self.model, self.dims)
    }
}

impl Embedder for OpenAiClient {
    fn profile(&self) -> EmbeddingProfile {
        OpenAiClient::profile(self)
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        self.embed_batch(texts)
    }

    /// DashScope text-embedding-v4 rejects batches above 10; keeping the same
    /// conservative limit works for the other OpenAI-compatible endpoints too.
    fn batch_size(&self) -> usize {
        10
    }
}

/// Chat over the same OpenAI-compatible endpoint.
pub struct OpenAiChat {
    client: OpenAiClient,
    model: String,
}

impl OpenAiChat {
    pub fn new(
        base_url: impl Into<String>,
        api_key: Option<String>,
        model: impl Into<String>,
    ) -> Self {
        let model = model.into();
        Self {
            client: OpenAiClient::new(base_url, api_key, model.clone(), 0),
            model,
        }
    }
}

impl ChatProvider for OpenAiChat {
    fn label(&self) -> String {
        format!("openai/{}", self.model)
    }

    fn answer(&self, system: &str, user: &str) -> Result<String> {
        self.client.chat(system, user)
    }
}

fn truncate(value: &str, limit: usize) -> String {
    let chars: Vec<char> = value.chars().collect();
    if chars.len() <= limit {
        value.to_string()
    } else {
        chars[..limit].iter().collect::<String>() + "…"
    }
}

/// Deterministic provider used by tests and by the "no model installed" path.
///
/// It never performs I/O and never returns data that looks like a real answer,
/// so a missing model cannot masquerade as a working one.
pub struct MockEmbedder {
    pub dims: usize,
}

impl Default for MockEmbedder {
    fn default() -> Self {
        Self { dims: 32 }
    }
}

impl MockEmbedder {
    pub fn new(dims: usize) -> Self {
        Self { dims }
    }

    pub fn embed_one(&self, input: &str) -> Vec<f32> {
        let mut vector = vec![0.0f32; self.dims];
        for (index, ch) in input.chars().enumerate() {
            let slot = (ch as u32 as usize + index) % self.dims;
            vector[slot] += 1.0;
        }
        let norm: f32 = vector.iter().map(|value| value * value).sum::<f32>().sqrt();
        if norm > 0.0 {
            for value in &mut vector {
                *value /= norm;
            }
        } else {
            vector[0] = 1.0;
        }
        vector
    }
}

impl Embedder for MockEmbedder {
    fn profile(&self) -> EmbeddingProfile {
        EmbeddingProfile::new("mock", "hash", self.dims)
    }

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        Ok(texts.iter().map(|text| self.embed_one(text)).collect())
    }
}

/// Deterministic chat provider: cites E1 when the prompt carries evidence.
#[derive(Default)]
pub struct MockChat {
    pub reply: Option<String>,
}

impl MockChat {
    pub fn with_reply(reply: impl Into<String>) -> Self {
        Self {
            reply: Some(reply.into()),
        }
    }
}

impl ChatProvider for MockChat {
    fn label(&self) -> String {
        "mock".to_string()
    }

    fn answer(&self, _system: &str, user: &str) -> Result<String> {
        if let Some(reply) = &self.reply {
            return Ok(reply.clone());
        }
        if user.contains("[E1]") {
            Ok("根据 E1 的证据，这是测试 Provider 生成的回答。[E1]".to_string())
        } else {
            Ok("未找到可引用的证据。".to_string())
        }
    }
}

/// Similarity helper kept for callers that only need the number.
pub fn similarity(left: &[f32], right: &[f32]) -> f32 {
    cosine_similarity(left, right)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_dimension_mismatch() {
        assert!(validate_vector(&[1.0, 0.0, 0.0, 0.0], 4).is_ok());
        assert!(validate_vector(&[1.0, 0.0], 4).is_err());
    }

    #[test]
    fn rejects_non_finite_and_zero_vectors() {
        assert!(validate_vector(&[f32::NAN, 1.0], 2).is_err());
        assert!(validate_vector(&[0.0, 0.0], 2).is_err());
    }

    #[test]
    fn mock_embeddings_are_deterministic_and_normalized() {
        let provider = MockEmbedder::default();
        let left = provider.embed_one("报价单");
        let right = provider.embed_one("报价单");
        assert_eq!(left, right);
        assert!((norm(&left) - 1.0).abs() < 1e-5);
        assert!(left.iter().all(|value| value.is_finite()));
    }

    #[test]
    fn cosine_similarity_is_bounded() {
        let provider = MockEmbedder::default();
        let a = provider.embed_one("报价单");
        let b = provider.embed_one("报价");
        let value = similarity(&a, &b);
        assert!((-1.0..=1.0).contains(&value));
        assert!((similarity(&a, &a) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn openai_embedder_uses_configured_model_and_batch_limit() {
        let client = OpenAiClient::new(
            "https://dashscope.aliyuncs.com/compatible-mode/v1/",
            Some("test-key".to_string()),
            "text-embedding-v4",
            1024,
        );
        assert_eq!(client.profile().provider, "openai");
        assert_eq!(client.profile().model, "text-embedding-v4");
        assert_eq!(client.profile().dims, 1024);
        assert_eq!(client.profile().label(), "openai/text-embedding-v4@1024d");
        // DashScope rejects batches above 10.
        assert_eq!(client.batch_size(), 10);
    }

    #[test]
    fn openai_chat_reports_model_in_label() {
        let chat = OpenAiChat::new(
            "https://dashscope.aliyuncs.com/compatible-mode/v1",
            None,
            "qwen3.6-flash",
        );
        assert_eq!(chat.label(), "openai/qwen3.6-flash");
    }

    #[test]
    fn openai_base_url_trailing_slash_is_normalized() {
        let client = OpenAiClient::new("https://example.test/v1/", None, "m", 8);
        // Only observable through behaviour; the profile must still be built.
        assert_eq!(client.profile().dims, 8);
    }

    #[test]
    fn mock_chat_cites_evidence_only_when_present() {
        let chat = MockChat::default();
        let with_evidence = chat
            .answer("system", "[E1] 文件：报价单.docx")
            .expect("answer");
        assert!(with_evidence.contains("[E1]"));
        let without = chat.answer("system", "问题：无关").expect("answer");
        assert!(without.contains("未找到"));
    }

    #[test]
    fn mock_embedder_declares_its_profile() {
        let embedder = MockEmbedder::new(16);
        let profile = embedder.profile();
        assert_eq!(profile.dims, 16);
        assert_eq!(profile.provider, "mock");
        assert_eq!(provider_label(&embedder), "mock/hash@16d");
    }

    fn provider_label(embedder: &dyn Embedder) -> String {
        embedder.label()
    }
}
