//! Provider contracts shared by retrieval, embedding and answer generation.
//!
//! `search-core` owns these traits so the hybrid search and RAG paths can be
//! tested without any network or model installation; `model-client` provides the
//! Ollama / OpenAI-compatible implementations and deterministic mocks.

use serde::{Deserialize, Serialize};

use crate::error::{CoreError, Result};

/// Identity of an embedding model. Vectors from different identities must never
/// be compared or mixed in one index.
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

    pub fn label(&self) -> String {
        if self.revision.is_empty() {
            format!("{}/{}@{}d", self.provider, self.model, self.dims)
        } else {
            format!(
                "{}/{}#{}@{}d",
                self.provider, self.model, self.revision, self.dims
            )
        }
    }
}

/// One embedding provider instance, bound to a single profile.
pub trait Embedder: Send + Sync {
    fn profile(&self) -> EmbeddingProfile;

    fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>>;

    /// Maximum number of texts accepted by one request.
    ///
    /// OpenAI-compatible endpoints differ widely (DashScope caps at 10, OpenAI
    /// accepts thousands), so the embedding loop asks the provider instead of
    /// using a single global constant.
    fn batch_size(&self) -> usize {
        16
    }

    fn label(&self) -> String {
        self.profile().label()
    }
}

/// One chat provider instance.
pub trait ChatProvider: Send + Sync {
    fn label(&self) -> String;

    /// Single non-streaming turn; implementations enforce their own timeout.
    fn answer(&self, system: &str, user: &str) -> Result<String>;
}

/// Reject dimension mismatches, non-finite values and zero vectors before they
/// reach the database.
pub fn validate_vector(values: &[f32], dims: usize) -> Result<()> {
    if values.len() != dims {
        return Err(CoreError::invalid(format!(
            "embedding dimension mismatch: got {}, expected {dims}",
            values.len()
        )));
    }
    if values.iter().any(|value| !value.is_finite()) {
        return Err(CoreError::invalid("embedding contains non-finite values"));
    }
    let norm = norm(values);
    if norm <= f32::EPSILON {
        return Err(CoreError::invalid("embedding has zero norm"));
    }
    Ok(())
}

pub fn norm(values: &[f32]) -> f32 {
    values.iter().map(|value| value * value).sum::<f32>().sqrt()
}

/// Scale a vector to unit length in place; returns false for a zero vector.
pub fn normalize(values: &mut [f32]) -> bool {
    let length = norm(values);
    if length <= f32::EPSILON {
        return false;
    }
    for value in values.iter_mut() {
        *value /= length;
    }
    true
}

/// Cosine similarity; zero vectors yield 0 instead of NaN.
pub fn cosine_similarity(left: &[f32], right: &[f32]) -> f32 {
    if left.len() != right.len() || left.is_empty() {
        return 0.0;
    }
    let mut dot = 0.0f32;
    let mut left_norm = 0.0f32;
    let mut right_norm = 0.0f32;
    for (a, b) in left.iter().zip(right.iter()) {
        dot += a * b;
        left_norm += a * a;
        right_norm += b * b;
    }
    if left_norm <= f32::EPSILON || right_norm <= f32::EPSILON {
        return 0.0;
    }
    dot / (left_norm.sqrt() * right_norm.sqrt())
}

/// Reciprocal-rank fusion with the plan's initial `k = 60`.
pub const RRF_K: f32 = 60.0;

pub fn rrf(rank: usize, k: f32) -> f32 {
    1.0 / (k + rank as f32 + 1.0)
}

/// Bytes used to store one f32 vector.
pub fn vector_bytes(dims: usize) -> usize {
    dims * std::mem::size_of::<f32>()
}

/// Serialize a vector as little-endian f32 bytes.
pub fn encode_vector(values: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(values.len() * 4);
    for value in values {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    bytes
}

/// Decode little-endian f32 bytes; returns `None` when the length is not a
/// multiple of four (corrupt row).
pub fn decode_vector(bytes: &[u8]) -> Option<Vec<f32>> {
    if bytes.len() % 4 != 0 {
        return None;
    }
    let mut values = Vec::with_capacity(bytes.len() / 4);
    for chunk in bytes.chunks_exact(4) {
        values.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    Some(values)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vector_round_trip() {
        let values = vec![0.5f32, -1.25, 3.0, 0.0];
        let bytes = encode_vector(&values);
        assert_eq!(decode_vector(&bytes).expect("decode"), values);
        assert!(decode_vector(&[0, 1, 2]).is_none());
    }

    #[test]
    fn validates_dimensions_and_values() {
        assert!(validate_vector(&[1.0, 0.0], 2).is_ok());
        assert!(validate_vector(&[1.0], 2).is_err());
        assert!(validate_vector(&[f32::NAN, 1.0], 2).is_err());
        assert!(validate_vector(&[0.0, 0.0], 2).is_err());
    }

    #[test]
    fn normalizes_and_measures_similarity() {
        let mut values = vec![3.0, 4.0];
        assert!(normalize(&mut values));
        assert!((norm(&values) - 1.0).abs() < 1e-6);
        assert!((cosine_similarity(&values, &values) - 1.0).abs() < 1e-6);
        assert_eq!(cosine_similarity(&[0.0, 0.0], &[1.0, 0.0]), 0.0);
        assert_eq!(cosine_similarity(&[1.0], &[1.0, 0.0]), 0.0);
    }

    #[test]
    fn rrf_prefers_higher_ranks() {
        assert!(rrf(0, RRF_K) > rrf(9, RRF_K));
        assert!((rrf(0, 60.0) - 1.0 / 61.0).abs() < 1e-6);
    }

    #[test]
    fn profile_label_is_stable() {
        let profile = EmbeddingProfile::new("ollama", "bge-m3", 1024);
        assert_eq!(profile.label(), "ollama/bge-m3@1024d");
        let mut revised = profile.clone();
        revised.revision = "abc".into();
        assert!(revised.label().contains("#abc"));
    }
}
