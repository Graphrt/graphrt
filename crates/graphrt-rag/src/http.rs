//! HTTP-backed components: OpenAI-compatible embeddings, a generic retriever
//! endpoint and Cohere/Jina/Voyage-compatible rerankers.

use std::fmt;
use std::time::Duration;

use futures::future::BoxFuture;
use serde::{Deserialize, Serialize};

use crate::error::RagError;
use crate::types::{Embedder, Hit, Metadata, Reranker, RetrievalRequest, Retriever};

/// Maximum bytes read from a response body.
const MAX_BODY_BYTES: usize = 32 * 1024 * 1024;
/// Maximum bytes of an error body included in messages.
const MAX_ERROR_BYTES: usize = 2 * 1024;

/// A string that never appears in `Debug` output.
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(if self.0.is_empty() { "\"\"" } else { "\"***\"" })
    }
}

/// Shared HTTP settings.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HttpSettings {
    /// Bearer token (sent as `Authorization: Bearer ...`) unless `api_key_header` is set.
    #[serde(default)]
    pub api_key: Secret,
    /// Send the key in this header instead (e.g. `api-key` for Azure).
    #[serde(default)]
    pub api_key_header: Option<String>,
    /// Extra headers.
    #[serde(default)]
    pub headers: indexmap::IndexMap<String, String>,
    /// Whole-request timeout in milliseconds (default 60 000).
    #[serde(default = "default_timeout")]
    pub timeout_ms: u64,
}

fn default_timeout() -> u64 {
    60_000
}

impl Default for HttpSettings {
    fn default() -> Self {
        Self {
            api_key: Secret::default(),
            api_key_header: None,
            headers: indexmap::IndexMap::new(),
            timeout_ms: default_timeout(),
        }
    }
}

/// Build a reqwest client using rustls with the ring crypto provider.
pub(crate) fn build_client(settings: &HttpSettings) -> Result<reqwest::Client, RagError> {
    graphrt_util::client::ClientOptions::new()
        // Credentials may travel in custom headers (`api-key`, `headers`), which
        // reqwest does not strip on cross-host redirects; never follow redirects.
        .no_redirects()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_millis(settings.timeout_ms.max(1)))
        .build()
        .map_err(|e| RagError::Config(e.to_string()))
}

fn apply_settings(mut req: reqwest::RequestBuilder, settings: &HttpSettings) -> reqwest::RequestBuilder {
    if !settings.api_key.is_empty() {
        req = match &settings.api_key_header {
            Some(header) => req.header(header.as_str(), settings.api_key.expose()),
            None => req.bearer_auth(settings.api_key.expose()),
        };
    }
    for (k, v) in &settings.headers {
        req = req.header(k.as_str(), v.as_str());
    }
    req
}

/// Send a JSON POST and decode a JSON response, mapping failures to [`RagError`].
async fn post_json<T: serde::de::DeserializeOwned>(
    client: &reqwest::Client,
    url: &str,
    settings: &HttpSettings,
    body: &serde_json::Value,
) -> Result<T, RagError> {
    let response = apply_settings(client.post(url), settings)
        .json(body)
        .send()
        .await
        .map_err(|e| RagError::Network(e.without_url().to_string()))?;
    let status = response.status().as_u16();
    let retry_after_ms = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|s| s.saturating_mul(1000));
    let bytes = read_capped(response).await?;
    if !(200..300).contains(&status) {
        let snippet =
            String::from_utf8_lossy(bytes.get(..bytes.len().min(MAX_ERROR_BYTES)).unwrap_or_default()).into_owned();
        return Err(match status {
            401 | 403 => RagError::Auth(format!("HTTP {status}: {snippet}")),
            429 => RagError::RateLimit { message: snippet, retry_after_ms },
            _ => RagError::Http { status, message: snippet },
        });
    }
    serde_json::from_slice(&bytes).map_err(|e| RagError::Decode(e.to_string()))
}

async fn read_capped(mut response: reqwest::Response) -> Result<Vec<u8>, RagError> {
    let mut out = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|e| RagError::Network(e.without_url().to_string()))? {
        if out.len() + chunk.len() > MAX_BODY_BYTES {
            return Err(RagError::Decode(format!("response exceeds {MAX_BODY_BYTES} bytes")));
        }
        out.extend_from_slice(&chunk);
    }
    Ok(out)
}

fn join_url(base: &str, path: &str) -> String {
    format!("{}/{}", base.trim_end_matches('/'), path.trim_start_matches('/'))
}

// ---------------------------------------------------------------------------
// Embeddings
// ---------------------------------------------------------------------------

/// Configuration of an OpenAI-compatible `/embeddings` endpoint.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OpenAiEmbedderConfig {
    /// API root, e.g. `https://api.openai.com/v1` or `http://localhost:11434/v1`.
    #[serde(default = "default_openai_base")]
    pub base_url: String,
    pub model: String,
    /// Requested output dimensions (models that support it).
    #[serde(default)]
    pub dimensions: Option<usize>,
    /// Texts per request (default 64).
    #[serde(default = "default_batch")]
    pub batch_size: usize,
    /// Prefix added to queries (e.g. `search_query: ` for nomic models).
    #[serde(default)]
    pub query_prefix: String,
    /// Prefix added to documents (e.g. `search_document: `).
    #[serde(default)]
    pub document_prefix: String,
    #[serde(default, flatten)]
    pub http: HttpSettings,
}

fn default_openai_base() -> String {
    "https://api.openai.com/v1".to_owned()
}
fn default_batch() -> usize {
    64
}

impl OpenAiEmbedderConfig {
    pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into(),
            model: model.into(),
            dimensions: None,
            batch_size: default_batch(),
            query_prefix: String::new(),
            document_prefix: String::new(),
            http: HttpSettings::default(),
        }
    }

    pub fn api_key(mut self, key: impl Into<String>) -> Self {
        self.http.api_key = Secret::new(key);
        self
    }
}

/// Embedder for any OpenAI-compatible embeddings API (OpenAI, Azure, Ollama, vLLM, Jina, ...).
#[derive(Clone, Debug)]
pub struct OpenAiEmbedder {
    config: OpenAiEmbedderConfig,
    client: reqwest::Client,
}

#[derive(Deserialize)]
struct EmbeddingResponse {
    data: Vec<EmbeddingItem>,
    /// Sent by OpenAI, not by every compatible API (Gemini's leaves it out).
    #[serde(default)]
    usage: Option<EmbeddingTokens>,
}

#[derive(Deserialize)]
struct EmbeddingTokens {
    #[serde(default)]
    prompt_tokens: u64,
    #[serde(default)]
    total_tokens: u64,
}

#[derive(Deserialize)]
struct EmbeddingItem {
    #[serde(default)]
    index: usize,
    embedding: Vec<f32>,
}

impl OpenAiEmbedder {
    pub fn new(config: OpenAiEmbedderConfig) -> Result<Self, RagError> {
        if config.model.trim().is_empty() {
            return Err(RagError::Config("embedding model is required".into()));
        }
        let client = build_client(&config.http)?;
        Ok(Self { config, client })
    }

    /// The vectors of `texts`, and the input tokens the API counted when it says.
    async fn embed_batch(&self, texts: Vec<String>) -> Result<(Vec<Vec<f32>>, Option<u64>), RagError> {
        let expected = texts.len();
        let mut body = serde_json::json!({ "model": self.config.model, "input": texts, "encoding_format": "float" });
        if let (Some(dims), Some(obj)) = (self.config.dimensions, body.as_object_mut()) {
            obj.insert("dimensions".into(), serde_json::Value::from(dims));
        }
        let url = join_url(&self.config.base_url, "embeddings");
        let mut response: EmbeddingResponse = post_json(&self.client, &url, &self.config.http, &body).await?;
        if response.data.len() != expected {
            return Err(RagError::Decode(format!("expected {expected} embeddings, got {}", response.data.len())));
        }
        response.data.sort_by_key(|item| item.index);
        let tokens = response.usage.map(|usage| usage.prompt_tokens.max(usage.total_tokens)).filter(|t| *t > 0);
        Ok((response.data.into_iter().map(|item| item.embedding).collect(), tokens))
    }

    async fn documents(&self, texts: &[String]) -> Result<(Vec<Vec<f32>>, Option<u64>), RagError> {
        let mut out = Vec::with_capacity(texts.len());
        let mut counted = Some(0_u64);
        for batch in texts.chunks(self.config.batch_size.max(1)) {
            let prefixed = batch.iter().map(|t| format!("{}{t}", self.config.document_prefix)).collect();
            let (vectors, tokens) = self.embed_batch(prefixed).await?;
            out.extend(vectors);
            // Counted only when every batch was.
            counted = counted.zip(tokens).map(|(sum, tokens)| sum.saturating_add(tokens));
        }
        Ok((out, counted.filter(|_| !texts.is_empty())))
    }

    async fn query(&self, text: &str) -> Result<(Vec<f32>, Option<u64>), RagError> {
        let (mut vectors, tokens) = self.embed_batch(vec![format!("{}{text}", self.config.query_prefix)]).await?;
        let vector = vectors.pop().ok_or_else(|| RagError::Decode("embedder returned no vector".into()))?;
        Ok((vector, tokens))
    }
}

impl Embedder for OpenAiEmbedder {
    fn model(&self) -> &str {
        &self.config.model
    }

    fn dimensions(&self) -> Option<usize> {
        self.config.dimensions
    }

    fn embed_documents<'a>(&'a self, texts: &'a [String]) -> BoxFuture<'a, Result<Vec<Vec<f32>>, RagError>> {
        Box::pin(async move { Ok(self.documents(texts).await?.0) })
    }

    fn embed_query<'a>(&'a self, text: &'a str) -> BoxFuture<'a, Result<Vec<f32>, RagError>> {
        Box::pin(async move { Ok(self.query(text).await?.0) })
    }

    fn embed_documents_counted<'a>(&'a self, texts: &'a [String]) -> crate::types::CountedFuture<'a, Vec<Vec<f32>>> {
        Box::pin(self.documents(texts))
    }

    fn embed_query_counted<'a>(&'a self, text: &'a str) -> crate::types::CountedFuture<'a, Vec<f32>> {
        Box::pin(self.query(text))
    }
}

// ---------------------------------------------------------------------------
// Vertex AI embeddings
// ---------------------------------------------------------------------------

/// Gives the access token of one request to Vertex AI. Asked before every request:
/// the host keeps the token and renews it. The error is a message without a secret.
pub type AccessTokens = std::sync::Arc<dyn Fn() -> BoxFuture<'static, Result<String, String>> + Send + Sync>;

/// Configuration of a Google embedding model on Vertex AI.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VertexEmbedderConfig {
    /// Up to and including `/publishers/google`, for example
    /// `https://aiplatform.googleapis.com/v1/projects/<project>/locations/global/publishers/google`.
    pub base_url: String,
    /// For example `gemini-embedding-001`.
    pub model: String,
    /// Requested output dimensions (`outputDimensionality`).
    pub dimensions: Option<usize>,
    /// Whole-request timeout in milliseconds (default 60 000).
    pub timeout_ms: u64,
}

impl VertexEmbedderConfig {
    pub fn new(base_url: impl Into<String>, model: impl Into<String>) -> Self {
        Self { base_url: base_url.into(), model: model.into(), dimensions: None, timeout_ms: default_timeout() }
    }
}

/// Embedder for the Google embedding models of Vertex AI (`:predict`), signed in with
/// an access token of the host instead of an API key. One text per request: that is
/// what `gemini-embedding-001` takes.
#[derive(Clone)]
pub struct VertexEmbedder {
    config: VertexEmbedderConfig,
    tokens: AccessTokens,
    client: reqwest::Client,
}

impl fmt::Debug for VertexEmbedder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VertexEmbedder").field("config", &self.config).finish_non_exhaustive()
    }
}

#[derive(Deserialize)]
struct PredictResponse {
    #[serde(default)]
    predictions: Vec<Prediction>,
}

#[derive(Deserialize)]
struct Prediction {
    embeddings: PredictedEmbedding,
}

#[derive(Deserialize)]
struct PredictedEmbedding {
    values: Vec<f32>,
    #[serde(default)]
    statistics: Option<EmbeddingStatistics>,
}

#[derive(Deserialize)]
struct EmbeddingStatistics {
    #[serde(default)]
    token_count: u64,
}

impl VertexEmbedder {
    pub fn new(config: VertexEmbedderConfig, tokens: AccessTokens) -> Result<Self, RagError> {
        // The model name becomes part of the URL path: only a plain name may.
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
        if config.model.is_empty() || !config.model.chars().all(plain) {
            return Err(RagError::Config(format!("`{}` is not an embedding model name", config.model)));
        }
        let settings = HttpSettings { timeout_ms: config.timeout_ms, ..HttpSettings::default() };
        let client = build_client(&settings)?;
        Ok(Self { config, tokens, client })
    }

    /// The vector of one text, and the input tokens Vertex AI counted.
    async fn embed_one(&self, text: &str) -> Result<(Vec<f32>, Option<u64>), RagError> {
        let token = (self.tokens)().await.map_err(RagError::Auth)?;
        let settings =
            HttpSettings { api_key: Secret::new(token), timeout_ms: self.config.timeout_ms, ..HttpSettings::default() };
        let mut body = serde_json::json!({ "instances": [{ "content": text }] });
        if let (Some(dims), Some(obj)) = (self.config.dimensions, body.as_object_mut()) {
            obj.insert("parameters".into(), serde_json::json!({ "outputDimensionality": dims }));
        }
        let url = join_url(&self.config.base_url, &format!("models/{}:predict", self.config.model));
        let response: PredictResponse = post_json(&self.client, &url, &settings, &body).await?;
        let embedding = response
            .predictions
            .into_iter()
            .next()
            .ok_or_else(|| RagError::Decode("Vertex AI returned no embedding".into()))?
            .embeddings;
        let tokens = embedding.statistics.map(|s| s.token_count).filter(|t| *t > 0);
        Ok((embedding.values, tokens))
    }

    async fn documents(&self, texts: &[String]) -> Result<(Vec<Vec<f32>>, Option<u64>), RagError> {
        let mut out = Vec::with_capacity(texts.len());
        let mut counted = Some(0_u64);
        for text in texts {
            let (vector, tokens) = self.embed_one(text).await?;
            out.push(vector);
            // Counted only when every text was.
            counted = counted.zip(tokens).map(|(sum, tokens)| sum.saturating_add(tokens));
        }
        Ok((out, counted.filter(|_| !texts.is_empty())))
    }
}

impl Embedder for VertexEmbedder {
    fn model(&self) -> &str {
        &self.config.model
    }

    fn dimensions(&self) -> Option<usize> {
        self.config.dimensions
    }

    fn embed_documents<'a>(&'a self, texts: &'a [String]) -> BoxFuture<'a, Result<Vec<Vec<f32>>, RagError>> {
        Box::pin(async move { Ok(self.documents(texts).await?.0) })
    }

    fn embed_query<'a>(&'a self, text: &'a str) -> BoxFuture<'a, Result<Vec<f32>, RagError>> {
        Box::pin(async move { Ok(self.embed_one(text).await?.0) })
    }

    fn embed_documents_counted<'a>(&'a self, texts: &'a [String]) -> crate::types::CountedFuture<'a, Vec<Vec<f32>>> {
        Box::pin(self.documents(texts))
    }

    fn embed_query_counted<'a>(&'a self, text: &'a str) -> crate::types::CountedFuture<'a, Vec<f32>> {
        Box::pin(self.embed_one(text))
    }
}

// ---------------------------------------------------------------------------
// Generic retriever endpoint
// ---------------------------------------------------------------------------

/// Configuration of a remote retrieval endpoint.
///
/// Contract — request (`POST <url>`, JSON):
/// ```json
/// {"query": "...", "top_k": 4, "datasets": ["kb1"], "score_threshold": 0.5,
///  "filter": {"logical_operator": "and", "conditions": [...]}, "rerank": false}
/// ```
/// Response:
/// ```json
/// {"records": [{"content": "...", "score": 0.83, "title": "...",
///               "id": "...", "document_id": "...", "dataset_id": "...", "metadata": {}}]}
/// ```
/// Only `content` and `score` are required per record.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HttpRetrieverConfig {
    pub url: String,
    #[serde(default, flatten)]
    pub http: HttpSettings,
}

/// A [`Retriever`] that delegates to a remote RAG service.
#[derive(Clone, Debug)]
pub struct HttpRetriever {
    config: HttpRetrieverConfig,
    client: reqwest::Client,
}

#[derive(Deserialize)]
struct RecordsResponse {
    records: Vec<Record>,
}

#[derive(Deserialize)]
struct Record {
    content: String,
    score: f32,
    #[serde(default)]
    title: String,
    #[serde(default)]
    id: Option<String>,
    #[serde(default)]
    document_id: String,
    #[serde(default)]
    dataset_id: Option<String>,
    #[serde(default)]
    metadata: Metadata,
}

impl HttpRetriever {
    pub fn new(config: HttpRetrieverConfig) -> Result<Self, RagError> {
        if config.url.trim().is_empty() {
            return Err(RagError::Config("retriever url is required".into()));
        }
        let client = build_client(&config.http)?;
        Ok(Self { config, client })
    }
}

impl Retriever for HttpRetriever {
    fn retrieve<'a>(&'a self, request: &'a RetrievalRequest) -> BoxFuture<'a, Result<Vec<Hit>, RagError>> {
        Box::pin(async move {
            let body = serde_json::json!({
                "query": request.query,
                "top_k": request.top_k,
                "datasets": request.datasets,
                "score_threshold": request.score_threshold,
                "filter": request.filter,
                "rerank": request.rerank,
            });
            let response: RecordsResponse = post_json(&self.client, &self.config.url, &self.config.http, &body).await?;
            let default_dataset = request.datasets.first().cloned().unwrap_or_default();
            let hits = response
                .records
                .into_iter()
                .enumerate()
                .map(|(i, r)| Hit {
                    id: r.id.unwrap_or_else(|| format!("{}#{i}", r.document_id)),
                    dataset_id: r.dataset_id.unwrap_or_else(|| default_dataset.clone()),
                    document_id: r.document_id,
                    title: r.title,
                    content: r.content,
                    score: r.score,
                    metadata: r.metadata,
                })
                .collect();
            Ok(hits)
        })
    }
}

// ---------------------------------------------------------------------------
// Reranker
// ---------------------------------------------------------------------------

/// Configuration of a `/rerank` endpoint (Cohere, Jina, Voyage, vLLM, TEI...).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct HttpRerankerConfig {
    /// API root, e.g. `https://api.cohere.com/v2` or `https://api.jina.ai/v1`.
    pub base_url: String,
    pub model: String,
    #[serde(default, flatten)]
    pub http: HttpSettings,
}

/// Reranker for Cohere/Jina/Voyage-compatible APIs.
#[derive(Clone, Debug)]
pub struct HttpReranker {
    config: HttpRerankerConfig,
    client: reqwest::Client,
}

#[derive(Deserialize)]
struct RerankResponse {
    #[serde(alias = "data")]
    results: Vec<RerankItem>,
}

#[derive(Deserialize)]
struct RerankItem {
    index: usize,
    #[serde(alias = "score")]
    relevance_score: f32,
}

impl HttpReranker {
    pub fn new(config: HttpRerankerConfig) -> Result<Self, RagError> {
        let client = build_client(&config.http)?;
        Ok(Self { config, client })
    }
}

impl Reranker for HttpReranker {
    fn rerank<'a>(&'a self, query: &'a str, documents: &'a [String]) -> BoxFuture<'a, Result<Vec<f32>, RagError>> {
        Box::pin(async move {
            let body = serde_json::json!({
                "model": self.config.model,
                "query": query,
                "documents": documents,
                "top_n": documents.len(),
            });
            let url = join_url(&self.config.base_url, "rerank");
            let response: RerankResponse = post_json(&self.client, &url, &self.config.http, &body).await?;
            let mut scores: Vec<Option<f32>> = vec![None; documents.len()];
            for item in response.results {
                let slot = scores
                    .get_mut(item.index)
                    .ok_or_else(|| RagError::Decode(format!("reranker returned out-of-range index {}", item.index)))?;
                *slot = Some(item.relevance_score);
            }
            // `top_n` asks for every document; a partial answer means the response
            // is not what this client understands.
            let scored = scores.iter().filter(|s| s.is_some()).count();
            if scored != documents.len() {
                return Err(RagError::Decode(format!("reranker scored {scored} of {} documents", documents.len())));
            }
            Ok(scores.into_iter().map(|s| s.unwrap_or(f32::MIN)).collect())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_is_redacted() {
        let cfg = OpenAiEmbedderConfig::new("http://x", "m").api_key("sk-very-secret");
        assert!(!format!("{cfg:?}").contains("sk-very-secret"));
    }

    #[test]
    fn url_join() {
        assert_eq!(join_url("http://a/v1/", "/embeddings"), "http://a/v1/embeddings");
    }
}
