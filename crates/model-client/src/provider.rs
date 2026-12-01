//! Model providers.
//!
//! Two protocols are implemented separately because they differ in both shape
//! and failure modes: Ollama's native API and the OpenAI-compatible API. Both are
//! opt-in; a machine without either keeps full keyword search. A deterministic
//! mock provider is always available for tests.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use search_core::error::{CoreError, Result};

/// One embedding profile identity. Vectors from different identities must never
/// be compared.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EmbeddingProfile {
    pub provider: String,
    pub model: String,
    pub revision: String,
    pub dims: usize,
    pub normalize: bool,
}

impl EmbeddingProfile {
    pub fn new(provider: &str, model: &str, dims: usize) -> Self {
        Self {
            provider: provider.to_string(),
            model: model.to_string(),
            revision: String::new(),
            dims,
            normalize: true,
        }
    }
}

/// Validate a provider vector before it is stored.
pub fn validate_vector(values: &[f32], profile: &EmbeddingProfile) -> Result<()> {
    if values.len() != profile.dims {
        return Err(CoreError::invalid(format!(
            "embedding dimension mismatch: got {}, expected {}",
            values.len(),
            profile.dims
        )));
    }
    if values.iter().any(|value| !value.is_finite()) {
        return Err(CoreError::invalid("embedding contains non-finite values"));
    }
    let norm: f32 = values.iter().map(|value| value * value).sum::<f32>().sqrt();
    if norm <= f32::EPSILON {
        return Err(CoreError::invalid("embedding has zero norm"));
    }
    Ok(())
}

pub fn cosine_similarity(left: &[f32], right: &[f32]) -> f32 {
    let dot: f32 = left.iter().zip(right).map(|(a, b)| a * b).sum();
    let left_norm: f32 = left.iter().map(|value| value * value).sum::<f32>().sqrt();
    let right_norm: f32 = right.iter().map(|value| value * value).sum::<f32>().sqrt();
    if left_norm <= f32::EPSILON || right_norm <= f32::EPSILON {
        return 0.0;
    }
    dot / (left_norm * right_norm)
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

/// OpenAI-compatible client (also works for local gateways).
pub struct OpenAiClient {
    base_url: String,
    api_key: Option<String>,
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

impl OpenAiClient {
    pub fn new(base_url: impl Into<String>, api_key: Option<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
            api_key,
            timeout: Duration::from_secs(30),
        }
    }

    fn request(&self, path: &str) -> reqwest::blocking::RequestBuilder {
        let client = match http_client(self.timeout) {
            Ok(client) => client,
            Err(error) => {
                // A client build failure surfaces on send as a connection error.
                tracing::warn!(%error, "http client build failed");
                reqwest::blocking::Client::new()
            }
        };
        let url = format!("{}{}", self.base_url, path);
        let builder = client.post(url);
        match &self.api_key {
            Some(key) => builder.bearer_auth(key),
            None => builder,
        }
    }

    pub fn embed(&self, model: &str, inputs: &[String]) -> Result<Vec<Vec<f32>>> {
        let response = self
            .request("/v1/embeddings")
            .json(&serde_json::json!({ "model": model, "input": inputs }))
            .send()
            .map_err(map_reqwest)?;
        if !response.status().is_success() {
            return Err(CoreError::unavailable("OpenAI 兼容服务返回错误")
                .with_detail(format!("status {}", response.status())));
        }
        let parsed: OpenAiEmbedResponse = response.json().map_err(|error| {
            CoreError::unavailable("无法解析嵌入响应").with_detail(error.to_string())
        })?;
        Ok(parsed.data.into_iter().map(|item| item.embedding).collect())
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
pub struct MockProvider {
    pub dims: usize,
}

impl Default for MockProvider {
    fn default() -> Self {
        Self { dims: 32 }
    }
}

impl MockProvider {
    pub fn embed(&self, input: &str) -> Vec<f32> {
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

    pub fn answer(&self, question: &str, evidence: &[String]) -> String {
        if evidence.is_empty() {
            return "未找到可引用的证据。".to_string();
        }
        format!(
            "根据 E1：{}（问题：{}；本回答由测试 Provider 生成）",
            truncate(&evidence[0], 80),
            truncate(question, 40)
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_dimension_mismatch() {
        let profile = EmbeddingProfile::new("mock", "test", 4);
        assert!(validate_vector(&[1.0, 0.0, 0.0, 0.0], &profile).is_ok());
        assert!(validate_vector(&[1.0, 0.0], &profile).is_err());
    }

    #[test]
    fn rejects_non_finite_and_zero_vectors() {
        let profile = EmbeddingProfile::new("mock", "test", 2);
        assert!(validate_vector(&[f32::NAN, 1.0], &profile).is_err());
        assert!(validate_vector(&[0.0, 0.0], &profile).is_err());
    }

    #[test]
    fn mock_embeddings_are_deterministic_and_normalized() {
        let provider = MockProvider::default();
        let left = provider.embed("报价单");
        let right = provider.embed("报价单");
        assert_eq!(left, right);
        let norm: f32 = left.iter().map(|value| value * value).sum::<f32>().sqrt();
        assert!((norm - 1.0).abs() < 1e-5);
        assert!(left.iter().all(|value| value.is_finite()));
    }

    #[test]
    fn cosine_similarity_is_bounded() {
        let provider = MockProvider::default();
        let a = provider.embed("报价单");
        let b = provider.embed("报价");
        let similarity = cosine_similarity(&a, &b);
        assert!((-1.0..=1.0).contains(&similarity));
        assert!((cosine_similarity(&a, &a) - 1.0).abs() < 1e-5);
    }

    #[test]
    fn mock_answer_without_evidence_says_so() {
        let provider = MockProvider::default();
        assert!(provider.answer("问题", &[]).contains("未找到"));
    }
}
