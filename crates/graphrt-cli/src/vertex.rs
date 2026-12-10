//! Gemini on Vertex AI (Google Cloud) instead of the Gemini API.
//!
//! Google serves the same models at two addresses. The Gemini API takes an API key
//! (`GEMINI_API_KEY`); Vertex AI takes a Google Cloud identity and bills the project
//! named in the address. With `GOOGLE_GENAI_USE_VERTEXAI=true` (the variables Google's
//! own SDKs read) the `gemini` provider, `--image-model gemini/...` and the `vertex`
//! embedders of a knowledge config call Vertex AI in `GOOGLE_CLOUD_PROJECT`:
//!
//! | Variable | Meaning |
//! |---|---|
//! | `GOOGLE_GENAI_USE_VERTEXAI` | `true` or `1` turns Vertex AI on |
//! | `GOOGLE_CLOUD_PROJECT` | the project that is called and billed |
//! | `GOOGLE_CLOUD_LOCATION` | `global` (default) or a region such as `asia-southeast1` |
//! | `GOOGLE_VERTEX_BASE_URL` | another address than Google's (a test server) |
//!
//! The identity is found like Google's libraries find it: an access token in
//! `GOOGLE_OAUTH_ACCESS_TOKEN`, else the credentials file named by
//! `GOOGLE_APPLICATION_CREDENTIALS`, else the file of `gcloud auth
//! application-default login`, else the metadata server (Cloud Run, GCE, GKE). Tokens
//! are cached and renewed by `graphrt-gcp`; nothing is fetched until a model is called.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use futures::future::BoxFuture;
use graphrt_gcp::auth::{ACCESS_TOKEN_ENV, GcpAuth, GcpAuthBuilder};
use graphrt_provider_api::ProviderError;
use graphrt_provider_api::http::{SecretString, TokenSource};

use crate::error::CliError;

/// The variable that turns Vertex AI on.
pub const USE_VERTEX_ENV: &str = "GOOGLE_GENAI_USE_VERTEXAI";
const PROJECT_ENV: &str = "GOOGLE_CLOUD_PROJECT";
const LOCATION_ENV: &str = "GOOGLE_CLOUD_LOCATION";
const BASE_URL_ENV: &str = "GOOGLE_VERTEX_BASE_URL";
const CREDENTIALS_ENV: &str = "GOOGLE_APPLICATION_CREDENTIALS";

/// The variables of the Gemini API. With Vertex AI on they do not make a `gemini`
/// provider: one name cannot be two addresses.
pub const GEMINI_API_VARS: &[&str] = &["GEMINI_API_KEY", "GOOGLE_API_KEY", "GEMINI_BASE_URL"];

/// Vertex AI in one project and location, and the identity that calls it.
#[derive(Clone)]
pub struct Vertex {
    /// Up to and including `/publishers/google`.
    base_url: String,
    tokens: Arc<dyn TokenSource>,
}

impl fmt::Debug for Vertex {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Vertex").field("base_url", &self.base_url).finish_non_exhaustive()
    }
}

/// A token handed over in `GOOGLE_OAUTH_ACCESS_TOKEN`: used as it is until it ends.
struct GivenToken(SecretString);

impl TokenSource for GivenToken {
    fn token(&self, _force_refresh: bool) -> BoxFuture<'_, Result<SecretString, ProviderError>> {
        Box::pin(async move { Ok(self.0.clone()) })
    }
}

impl Vertex {
    /// Vertex AI as `vars` (the environment and the env file) describe it, or `None`
    /// when it is not turned on.
    ///
    /// @throws CliError (usage) - Vertex AI is on without a project, a project or location
    ///   that is not a plain name, or a credentials file that cannot be read.
    pub fn from_vars(vars: &[(String, String)]) -> Result<Option<Self>, CliError> {
        let lookup = |name: &str| {
            let found = vars.iter().rev().find(|(key, _)| key == name).map(|(_, value)| value.trim().to_owned());
            found.filter(|value| !value.is_empty())
        };
        if !lookup(USE_VERTEX_ENV).is_some_and(|value| matches!(value.to_ascii_lowercase().as_str(), "true" | "1")) {
            return Ok(None);
        }
        let project = lookup(PROJECT_ENV).ok_or_else(|| {
            CliError::usage(format!("`{USE_VERTEX_ENV}` is set, so `{PROJECT_ENV}` must name the Google Cloud project"))
        })?;
        let location = lookup(LOCATION_ENV).unwrap_or_else(|| "global".to_owned());
        // Both become part of an address.
        let plain = |value: &str| {
            value.len() <= 64 && value.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        };
        for (name, value) in [(PROJECT_ENV, &project), (LOCATION_ENV, &location)] {
            if !plain(value) {
                return Err(CliError::usage(format!("`{name}`: `{value}` is not a project id or a location")));
            }
        }
        let origin = match lookup(BASE_URL_ENV) {
            Some(url) => url.trim_end_matches('/').to_owned(),
            None if location == "global" => "https://aiplatform.googleapis.com".to_owned(),
            None => format!("https://{location}-aiplatform.googleapis.com"),
        };
        let failed = |error: ProviderError| CliError::usage(format!("Vertex AI credentials: {error}"));
        let auth = if let Some(token) = lookup(ACCESS_TOKEN_ENV) {
            let source: Arc<dyn TokenSource> = Arc::new(GivenToken(SecretString::new(token)));
            GcpAuthBuilder::token_source(source, format!("access token from {ACCESS_TOKEN_ENV}")).build()
        } else if let Some(path) = lookup(CREDENTIALS_ENV) {
            let json = std::fs::read_to_string(&path)
                .map_err(|error| CliError::usage(format!("cannot read `{CREDENTIALS_ENV}` {path}: {error}")))?;
            GcpAuthBuilder::from_credentials_json(&json).and_then(GcpAuthBuilder::build)
        } else {
            GcpAuth::from_env()
        }
        .map_err(failed)?;
        Ok(Some(Self {
            base_url: format!("{origin}/v1/projects/{project}/locations/{location}/publishers/google"),
            tokens: auth.access_tokens(),
        }))
    }

    /// The address the model methods hang off (`<base>/models/<model>:<method>`).
    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// The access token of one request, for the callers that take a closure
    /// (`graphrt_image::GeminiImages::vertex`, `graphrt_rag::VertexEmbedder`).
    pub fn access_tokens(&self) -> Arc<dyn Fn() -> BoxFuture<'static, Result<String, String>> + Send + Sync> {
        let tokens = Arc::clone(&self.tokens);
        Arc::new(move || {
            let tokens = Arc::clone(&tokens);
            Box::pin(async move {
                let token = tokens.token(false).await.map_err(|error| error.to_string())?;
                Ok(token.expose().to_owned())
            })
        })
    }

    /// The `gemini` chat model on Vertex AI.
    ///
    /// @throws CliError (usage) - The model client cannot be built.
    #[cfg(feature = "llm")]
    pub fn chat_model(&self) -> Result<Arc<dyn graphrt_llm::ChatModel>, CliError> {
        use graphrt_llm::gemini::{GeminiAuth, GeminiConfig, GeminiModel};
        let config =
            GeminiConfig { base_url: self.base_url.clone(), auth: GeminiAuth::Bearer, ..GeminiConfig::default() }
                .with_credentials(Arc::new(VertexCredentials {
                    tokens: Arc::clone(&self.tokens),
                    refused: AtomicBool::new(false),
                }));
        let model = GeminiModel::new(config).map_err(|e| CliError::usage(format!("model configuration: {e}")))?;
        Ok(Arc::new(model))
    }

    /// The embedder of a knowledge config entry of `type: vertex` (its `model`, and
    /// optionally `dimensions` and `timeout_ms`).
    ///
    /// @throws RagError (Config) - A key the entry does not have, or a missing model.
    #[cfg(feature = "rag")]
    pub fn embedder(
        &self,
        name: &str,
        raw: &serde_json::Value,
    ) -> Result<Arc<dyn graphrt_rag::Embedder>, graphrt_rag::RagError> {
        let config = |message: String| graphrt_rag::RagError::Config(format!("`{name}`: {message}"));
        let entry = raw.as_object().ok_or_else(|| config("must be an object".to_owned()))?;
        if let Some(key) =
            entry.keys().find(|key| !matches!(key.as_str(), "type" | "model" | "dimensions" | "timeout_ms"))
        {
            return Err(config(format!(
                "unknown key `{key}` (a `vertex` embedder has `model`, `dimensions`, `timeout_ms`)"
            )));
        }
        let model = entry.get("model").and_then(serde_json::Value::as_str).ok_or_else(|| {
            config("a `vertex` embedder needs a `model`, for example gemini-embedding-001".to_owned())
        })?;
        let number = |key: &str| match entry.get(key) {
            None => Ok(None),
            Some(value) => value
                .as_u64()
                .filter(|n| *n > 0)
                .map(Some)
                .ok_or_else(|| config(format!("`{key}` must be a positive integer"))),
        };
        let mut settings = graphrt_rag::VertexEmbedderConfig::new(self.base_url.clone(), model);
        settings.dimensions = number("dimensions")?.and_then(|n| usize::try_from(n).ok());
        if let Some(timeout) = number("timeout_ms")? {
            settings.timeout_ms = timeout;
        }
        Ok(Arc::new(graphrt_rag::VertexEmbedder::new(settings, self.access_tokens())?))
    }
}

/// `vars` without the variables of the Gemini API.
pub fn without_gemini_api(vars: &[(String, String)]) -> Vec<(String, String)> {
    vars.iter().filter(|(name, _)| !GEMINI_API_VARS.contains(&name.as_str())).cloned().collect()
}

/// The identity of [`Vertex`] as the credential of a model request. After a refusal
/// (HTTP 401 or 403) the next token is a new one, not the cached one.
#[cfg(feature = "llm")]
struct VertexCredentials {
    tokens: Arc<dyn TokenSource>,
    refused: AtomicBool,
}

#[cfg(feature = "llm")]
impl fmt::Debug for VertexCredentials {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("VertexCredentials")
    }
}

#[cfg(feature = "llm")]
impl graphrt_llm::credentials::CredentialSource for VertexCredentials {
    fn credential<'a>(
        &'a self,
        _provider: &'a str,
    ) -> BoxFuture<'a, Result<graphrt_llm::credentials::Credential, graphrt_llm::LlmError>> {
        Box::pin(async move {
            let force = self.refused.swap(false, Ordering::Relaxed);
            let token = self
                .tokens
                .token(force)
                .await
                .map_err(|error| graphrt_llm::LlmError::Auth(format!("Vertex AI credentials: {error}")))?;
            Ok(graphrt_llm::credentials::Credential::new(token.expose()))
        })
    }

    fn invalidate(&self, _provider: &str) {
        self.refused.store(true, Ordering::Relaxed);
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn vars(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    #[test]
    fn vertex_is_off_until_the_variable_turns_it_on() {
        assert!(Vertex::from_vars(&vars(&[(PROJECT_ENV, "my-project")])).unwrap().is_none());
        assert!(Vertex::from_vars(&vars(&[(USE_VERTEX_ENV, "false"), (PROJECT_ENV, "my-project")])).unwrap().is_none());
        let missing = Vertex::from_vars(&vars(&[(USE_VERTEX_ENV, "true")])).unwrap_err();
        assert!(missing.to_string().contains(PROJECT_ENV), "{missing}");
    }

    #[test]
    fn the_address_names_the_project_and_the_location() {
        let on = |extra: &[(&str, &str)]| {
            let mut all =
                vec![(USE_VERTEX_ENV, "true"), (PROJECT_ENV, "my-project"), (ACCESS_TOKEN_ENV, "ya29.secret")];
            all.extend_from_slice(extra);
            Vertex::from_vars(&vars(&all))
        };
        let global = on(&[]).unwrap().unwrap();
        assert_eq!(
            global.base_url(),
            "https://aiplatform.googleapis.com/v1/projects/my-project/locations/global/publishers/google"
        );
        assert!(!format!("{global:?}").contains("ya29"));
        let region = on(&[(LOCATION_ENV, "asia-southeast1")]).unwrap().unwrap();
        assert_eq!(
            region.base_url(),
            "https://asia-southeast1-aiplatform.googleapis.com/v1/projects/my-project/locations/asia-southeast1/publishers/google"
        );
        let test = on(&[(BASE_URL_ENV, "http://127.0.0.1:9/")]).unwrap().unwrap();
        assert!(test.base_url().starts_with("http://127.0.0.1:9/v1/projects/my-project/"), "{}", test.base_url());
        // A value that would change the address is refused.
        assert!(on(&[(LOCATION_ENV, "evil.example/x")]).is_err());
        assert!(Vertex::from_vars(&vars(&[(USE_VERTEX_ENV, "1"), (PROJECT_ENV, "a/b")])).is_err());
    }

    #[test]
    fn the_gemini_api_variables_are_set_aside() {
        let all = vars(&[
            ("GEMINI_API_KEY", "k"),
            ("GOOGLE_API_KEY", "k"),
            ("GEMINI_BASE_URL", "u"),
            ("OPENAI_API_KEY", "o"),
        ]);
        assert_eq!(without_gemini_api(&all), vars(&[("OPENAI_API_KEY", "o")]));
    }

    #[tokio::test]
    async fn a_given_token_is_the_token_of_every_request() {
        let vertex = Vertex::from_vars(&vars(&[
            (USE_VERTEX_ENV, "true"),
            (PROJECT_ENV, "my-project"),
            (ACCESS_TOKEN_ENV, "ya29.given"),
        ]))
        .unwrap()
        .unwrap();
        assert_eq!((vertex.access_tokens())().await.unwrap(), "ya29.given");
    }
}
