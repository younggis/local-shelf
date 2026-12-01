//! Probe an OpenAI-compatible endpoint with the real client implementation.
//!
//! ```text
//! set MODEL_OPENAI_BASE_URL=https://dashscope.aliyuncs.com/compatible-mode/v1
//! set MODEL_OPENAI_API_KEY=sk-...
//! cargo run -p model-client --example probe -- --embedding text-embedding-v4 --chat qwen3.6-flash
//! ```
//!
//! The API key is read from the environment only; it is never written to disk.

use model_client::provider::{OpenAiChat, OpenAiClient};
use search_core::providers::ChatProvider;
use search_core::providers::Embedder;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut embedding_model = "text-embedding-v4".to_string();
    let mut chat_model = "qwen3.6-flash".to_string();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--embedding" => embedding_model = args.next().ok_or("--embedding needs a value")?,
            "--chat" => chat_model = args.next().ok_or("--chat needs a value")?,
            other => return Err(format!("unknown argument: {other}").into()),
        }
    }

    let base =
        std::env::var("MODEL_OPENAI_BASE_URL").map_err(|_| "MODEL_OPENAI_BASE_URL is not set")?;
    let key =
        std::env::var("MODEL_OPENAI_API_KEY").map_err(|_| "MODEL_OPENAI_API_KEY is not set")?;

    let embedder = OpenAiClient::new(
        base.clone(),
        Some(key.clone()),
        embedding_model.clone(),
        1024,
    );
    let vectors = embedder.embed(&["报价单的含税总价是多少".to_string()])?;
    let dims = vectors.first().map(|vector| vector.len()).unwrap_or(0);
    println!(
        "embedding: model={embedding_model} dims={dims} profile={}",
        embedder.profile().label()
    );

    let chat = OpenAiChat::new(base, Some(key), chat_model.clone());
    let reply = chat.answer("你只回答一个词：OK。", "请回答 OK")?;
    println!(
        "chat: model={chat_model} label={} reply={}",
        chat.label(),
        reply.trim()
    );
    Ok(())
}
