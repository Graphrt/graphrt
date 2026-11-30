//! Live: Azure OpenAI embeddings the way a host fills a bundle's `azure-openai` embedder
//! (`<endpoint>/openai/v1`, the key in the `api-key` header). Opt-in twice, like
//! graphrt-llm's `live_providers`: `GRAPHRT_LIVE_PROVIDERS=1` and the credentials set,
//! otherwise it prints a skip line and passes. One request of two short inputs.
//!
//! ```sh
//! GRAPHRT_LIVE_PROVIDERS=1 AZURE_OPENAI_ENDPOINT=... AZURE_OPENAI_API_KEY=... \
//!   GRAPHRT_LIVE_AZURE_OPENAI_EMBEDDING_DEPLOYMENT=text-embedding-3-small \
//!   cargo test -p graphrt-rag --test live_azure_embeddings -- --nocapture
//! ```

#![cfg(feature = "http")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::print_stdout)]

use graphrt_rag::{Embedder, OpenAiEmbedder, OpenAiEmbedderConfig, Secret};

#[tokio::test]
async fn azure_openai_embeddings_live() {
    let read = |name: &str| std::env::var(name).ok().filter(|value| !value.trim().is_empty());
    let (Some("1"), Some(endpoint), Some(key)) =
        (read("GRAPHRT_LIVE_PROVIDERS").as_deref(), read("AZURE_OPENAI_ENDPOINT"), read("AZURE_OPENAI_API_KEY"))
    else {
        println!(
            "skipping live Azure OpenAI embeddings (set GRAPHRT_LIVE_PROVIDERS=1, AZURE_OPENAI_ENDPOINT and AZURE_OPENAI_API_KEY)"
        );
        return;
    };
    let deployment =
        read("GRAPHRT_LIVE_AZURE_OPENAI_EMBEDDING_DEPLOYMENT").unwrap_or_else(|| "text-embedding-3-small".into());
    // The resource root, as graphrt-llm's `azure_openai_v1_base_url` keeps it.
    let (scheme, rest) = endpoint.trim().split_once("://").expect("the endpoint is a URL");
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let mut config = OpenAiEmbedderConfig::new(format!("{scheme}://{host}/openai/v1"), deployment.clone());
    config.http.api_key = Secret::new(key.clone());
    config.http.api_key_header = Some("api-key".to_owned());
    let embedder = OpenAiEmbedder::new(config).unwrap();
    let scrub = |text: String| text.replace(&key, "<key>").replace(host, "<host>");
    let vectors = embedder
        .embed_documents(&["Opening hours: 9 to 17".to_owned(), "Prices include tax".to_owned()])
        .await
        .unwrap_or_else(|error| panic!("{}", scrub(error.to_string())));
    let query =
        embedder.embed_query("When do you open?").await.unwrap_or_else(|error| panic!("{}", scrub(error.to_string())));
    println!("azure-openai embedding deployment {deployment}: {} vectors of {} dimensions", vectors.len(), query.len());
    assert_eq!(vectors.len(), 2);
    assert!(!query.is_empty() && vectors.iter().all(|vector| vector.len() == query.len()));
}
