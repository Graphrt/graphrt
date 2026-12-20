//! Named model providers, registered as a host service.

use std::fmt;
use std::sync::Arc;

use indexmap::IndexMap;

use crate::error::LlmError;
use crate::types::ChatModel;

/// The value of the variable `name`, without surrounding whitespace; `None`
/// when it is unset or blank.
///
/// Keys mounted from files (Secret Manager, Kubernetes secrets, `--data-file`
/// uploads) usually end with a newline, which is never part of a key and makes
/// an HTTP header invalid.
/// The provider name Graphrt Studio gives Graphrt Credit (models paid from a wallet of the Graphrt router).
pub const ROUTER_PROVIDER: &str = "graphrt";
/// The router's OpenAI-compatible root, e.g. `https://api.graphrt.com/v1` (also read by `graphrt estimate`).
pub const ROUTER_URL_ENV: &str = "GRAPHRT_ROUTER_URL";
/// A service token of the router (a secret: mount it, never put it in a file of the bundle).
pub const ROUTER_TOKEN_ENV: &str = "GRAPHRT_ROUTER_TOKEN";
/// The team whose wallet pays (`ws_...`). The `graphrt` provider is registered only when it is set, so a
/// host that has the router's URL and token for `graphrt estimate` alone gets no provider it cannot use.
pub const ROUTER_TEAM_ENV: &str = "GRAPHRT_ROUTER_TEAM";
/// The account id of the member the router records for every call (a team request needs one).
pub const ROUTER_ACTOR_ENV: &str = "GRAPHRT_ROUTER_ACTOR";
const MAX_ROUTER_HEADER_LEN: usize = 128;

/// The `graphrt` provider of a host with a team's router settings: the router speaks the OpenAI chat format,
/// with the service token as the bearer and the team and the member in `x-graphrt-team` and `x-graphrt-actor`.
/// `None` without `GRAPHRT_ROUTER_TEAM`.
///
/// @throws LlmError - `Config` naming the variable that is missing or cannot be sent in a header (never its value)
#[cfg(all(feature = "http", feature = "openai"))]
fn router_provider(get: &dyn Fn(&str) -> Option<String>) -> Result<Option<crate::openai::OpenAiConfig>, LlmError> {
    let Some(team) = get(ROUTER_TEAM_ENV) else { return Ok(None) };
    let required = |name: &str| {
        get(name).ok_or_else(|| {
            LlmError::Config(format!("{ROUTER_TEAM_ENV} is set, so the graphrt provider also needs {name}"))
        })
    };
    let (url, token, actor) = (required(ROUTER_URL_ENV)?, required(ROUTER_TOKEN_ENV)?, required(ROUTER_ACTOR_ENV)?);
    for (name, value) in [(ROUTER_TEAM_ENV, &team), (ROUTER_ACTOR_ENV, &actor)] {
        if value.len() > MAX_ROUTER_HEADER_LEN || !value.bytes().all(|byte| byte.is_ascii_graphic()) {
            return Err(LlmError::Config(format!(
                "{name} must be 1 to {MAX_ROUTER_HEADER_LEN} printable characters without spaces"
            )));
        }
    }
    let mut cfg = crate::openai::OpenAiConfig::new(url.trim_end_matches('/').to_owned(), Some(token));
    cfg.headers = vec![("x-graphrt-team".to_owned(), team), ("x-graphrt-actor".to_owned(), actor)];
    Ok(Some(cfg))
}

pub(crate) fn env_value(vars: &[(String, String)], name: &str) -> Option<String> {
    vars.iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value.trim())
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
}

/// Maps provider names (as used in node configs: `model.provider`) to models.
///
/// Register it with `graphrt_core::Services::insert(registry)`.
///
/// Name resolution (see [`ModelRegistry::get`]) is exact, with two explicit
/// exceptions: aliases added with [`ModelRegistry::alias`], and plugin-style
/// identifiers `<org>/<provider>/<provider>` (for example
/// `acme/openai/openai`), which resolve to `<provider>`. Other names, such as
/// `acme/openai`, are not guessed.
#[derive(Clone, Default)]
pub struct ModelRegistry {
    providers: IndexMap<String, Arc<dyn ChatModel>>,
    /// Prices per provider and model name, for the run's cost budget.
    /// A few entries, looked up by a scan: no hash map code for them.
    pub(crate) prices: Vec<(String, String, Price)>,
    aliases: IndexMap<String, String>,
    /// Why a well-known provider was not registered (shown in "unknown provider" errors).
    hints: IndexMap<String, String>,
    /// Circuit breakers of the providers, for models with fallbacks. Shared by clones.
    breakers: Arc<crate::failover::Breakers>,
    /// Context windows that providers stated when they refused a request, by
    /// provider and model. Shared by clones of the registry.
    #[cfg(feature = "context")]
    context_windows: Arc<std::sync::Mutex<std::collections::HashMap<(String, String), LearnedWindow>>>,
}

impl fmt::Debug for ModelRegistry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ModelRegistry")
            .field("providers", &self.providers.keys().collect::<Vec<_>>())
            .field("aliases", &self.aliases)
            .finish()
    }
}

/// A context window with the time it was learned.
#[cfg(feature = "context")]
type LearnedWindow = (u64, std::time::Instant);

/// How long a learned context window is used. A provider that still means it
/// says it again at the next refusal, and a wrong one (a misread message, a
/// model whose window was raised) goes away by itself.
#[cfg(feature = "context")]
const CONTEXT_WINDOW_TTL: std::time::Duration = std::time::Duration::from_secs(30 * 60);

/// Context windows remembered per registry. Beyond it the table starts over:
/// it is a cache of what providers said, and they will say it again.
#[cfg(feature = "context")]
const MAX_CONTEXT_WINDOWS: usize = 256;

/// What a model costs, in the price unit of the providers file (any
/// currency: the run's cost budget is in millionths of it).
#[derive(Clone, Copy, Debug, PartialEq, serde::Deserialize)]
#[serde(deny_unknown_fields)]
#[non_exhaustive]
pub struct Price {
    // Optional when a price may be only `per_image` (an image model).
    #[cfg_attr(feature = "image-prices", serde(default))]
    pub input_per_million: f64,
    #[cfg_attr(feature = "image-prices", serde(default))]
    pub output_per_million: f64,
    /// What one generated image costs (`image/generate`), when the model makes images.
    #[cfg(feature = "image-prices")]
    #[serde(default)]
    pub per_image: Option<ImagePrice>,
}

/// Most sizes one `per_image` price lists.
#[cfg(feature = "image-prices")]
pub const MAX_IMAGE_PRICE_SIZES: usize = 8;

/// The highest price of one image a providers file may give (a guard against
/// a misplaced decimal point, not a market price).
#[cfg(feature = "image-prices")]
const MAX_PRICE_PER_IMAGE: f64 = 1.0e6;

/// The `per_image` price of an image model, in the price unit of the
/// providers file: one number for every size, or a price per size
/// (`WIDTHxHEIGHT`, as the `size` of `image/generate`) with an optional
/// `default` for the others.
///
/// ```yaml
/// prices:
///   gemini:
///     gemini-3.1-flash-image: { per_image: 0.067 }
///   openai:
///     gpt-image-2: { per_image: { 1024x1024: 0.04, 1536x1024: 0.06, default: 0.06 } }
/// ```
///
/// A size that is not listed and no `default` has no price.
#[cfg(feature = "image-prices")]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ImagePrice {
    /// The price of a size that is not listed (and of a call without a size).
    pub default: Option<f64>,
    /// `(width, height, price)`, the first `len` entries.
    sizes: [(u32, u32, f64); MAX_IMAGE_PRICE_SIZES],
    len: usize,
}

#[cfg(feature = "image-prices")]
impl ImagePrice {
    /// The price of an image of `size` (`WIDTHxHEIGHT`), `None` when it has none.
    pub fn for_size(&self, size: Option<&str>) -> Option<f64> {
        let listed = size.and_then(parse_size).and_then(|(width, height)| {
            self.sizes().find(|(w, h, _)| *w == width && *h == height).map(|(_, _, price)| price)
        });
        listed.or(self.default)
    }

    /// The listed sizes and their prices.
    pub fn sizes(&self) -> impl Iterator<Item = (u32, u32, f64)> + '_ {
        self.sizes.iter().take(self.len).copied()
    }

    /// Every price is finite, not negative and not absurd.
    pub fn is_valid(&self) -> bool {
        let valid = |price: f64| price.is_finite() && (0.0..=MAX_PRICE_PER_IMAGE).contains(&price);
        self.default.is_none_or(valid) && self.sizes().all(|(_, _, price)| valid(price))
    }
}

/// `1024x1536` -> `(1024, 1536)`.
#[cfg(feature = "image-prices")]
fn parse_size(size: &str) -> Option<(u32, u32)> {
    let (width, height) = size.trim().split_once('x')?;
    Some((width.parse().ok()?, height.parse().ok()?))
}

// Through `serde_json::Value`, as the other hand written decoders of this crate.
#[cfg(feature = "image-prices")]
impl<'de> serde::Deserialize<'de> for ImagePrice {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        use serde::de::Error;
        let invalid = |what: String| D::Error::custom(format!("`per_image`: {what}"));
        let number = |value: &serde_json::Value, key: &str| {
            value.as_f64().ok_or_else(|| invalid(format!("`{key}` must be a number")))
        };
        let mut price = Self::default();
        match serde_json::Value::deserialize(deserializer)? {
            value @ serde_json::Value::Number(_) => price.default = Some(number(&value, "per_image")?),
            serde_json::Value::Object(map) => {
                for (key, value) in &map {
                    if key == "default" {
                        price.default = Some(number(value, key)?);
                        continue;
                    }
                    let (width, height) = parse_size(key)
                        .ok_or_else(|| invalid(format!("`{key}` is not a size such as 1024x1024 or `default`")))?;
                    let slot = price
                        .sizes
                        .get_mut(price.len)
                        .ok_or_else(|| invalid(format!("at most {MAX_IMAGE_PRICE_SIZES} sizes")))?;
                    *slot = (width, height, number(value, key)?);
                    price.len += 1;
                }
            }
            _ => return Err(invalid("a number, or a map of sizes to numbers".to_owned())),
        }
        if !price.is_valid() {
            return Err(invalid(format!("a price is between 0 and {MAX_PRICE_PER_IMAGE}")));
        }
        Ok(price)
    }
}

/// The highest price per million tokens a providers file may give (a guard
/// against a misplaced decimal point, not a market price).
const MAX_PRICE_PER_MILLION: f64 = 1.0e9;

impl Price {
    /// A price, checked like one in a providers file.
    ///
    /// @throws LlmError - `Config` for a negative, not finite or absurd price.
    pub fn new(input_per_million: f64, output_per_million: f64) -> Result<Self, LlmError> {
        let price = Self {
            input_per_million,
            output_per_million,
            #[cfg(feature = "image-prices")]
            per_image: None,
        };
        if price.is_valid() {
            Ok(price)
        } else {
            Err(LlmError::Config(format!(
                "a price per million tokens is between 0 and {MAX_PRICE_PER_MILLION}, got {input_per_million} and {output_per_million}"
            )))
        }
    }

    /// The cost of `usage` in micro units: a price per million tokens is the
    /// cost of one token in micro units.
    pub fn cost_micros(&self, usage: &graphrt_core::event::Usage) -> u64 {
        // A provider that reports only a total: priced as input.
        let (prompt, completion) = if usage.prompt_tokens == 0 && usage.completion_tokens == 0 {
            (usage.total_tokens, 0)
        } else {
            (usage.prompt_tokens, usage.completion_tokens)
        };
        #[allow(clippy::cast_precision_loss)]
        let micros = prompt as f64 * self.input_per_million + completion as f64 * self.output_per_million;
        if micros.is_finite() && micros > 0.0 {
            #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
            let micros = micros.round().min(u64::MAX as f64) as u64;
            micros
        } else {
            0
        }
    }

    /// Both prices are finite, not negative and not absurd.
    pub fn is_valid(&self) -> bool {
        [self.input_per_million, self.output_per_million]
            .iter()
            .all(|p| p.is_finite() && *p >= 0.0 && *p <= MAX_PRICE_PER_MILLION)
    }
}

impl ModelRegistry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the price of `model` at `provider` (the names a workflow uses).
    pub fn set_price(&mut self, provider: impl Into<String>, model: impl Into<String>, price: Price) -> &mut Self {
        let (provider, model) = (provider.into(), model.into());
        match self.prices.iter_mut().find(|(p, m, _)| *p == provider && *m == model) {
            Some(entry) => entry.2 = price,
            None => self.prices.push((provider, model, price)),
        }
        self
    }

    /// The price of `model` at `provider`, also when `provider` is an alias.
    pub fn price(&self, provider: &str, model: &str) -> Option<Price> {
        let find =
            |p: &str| self.prices.iter().find(|(name, m, _)| name == p && m == model).map(|(_, _, price)| *price);
        find(provider).or_else(|| find(self.aliases.get(provider)?))
    }

    /// The context window of `model` at `provider` in tokens, when that
    /// provider stated it in a refusal within the last half hour.
    #[cfg(feature = "context")]
    pub fn context_window(&self, provider: &str, model: &str) -> Option<u64> {
        let windows = self.context_windows.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let (tokens, learned) = windows.get(&(provider.to_owned(), model.to_owned()))?;
        (learned.elapsed() < CONTEXT_WINDOW_TTL).then_some(*tokens)
    }

    /// Remember the context window a provider stated for `model`, for half an
    /// hour. A value under 1 000 tokens is ignored: no model has such a
    /// window, and a wrong entry trims every run of that model while it lasts.
    #[cfg(feature = "context")]
    pub fn learn_context_window(&self, provider: &str, model: &str, tokens: u64) {
        self.learn_context_window_at(provider, model, tokens, std::time::Instant::now());
    }

    #[cfg(feature = "context")]
    pub(crate) fn learn_context_window_at(&self, provider: &str, model: &str, tokens: u64, at: std::time::Instant) {
        if tokens < 1_000 {
            return;
        }
        let key = (provider.to_owned(), model.to_owned());
        let mut windows = self.context_windows.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if windows.len() >= MAX_CONTEXT_WINDOWS && !windows.contains_key(&key) {
            windows.clear();
        }
        windows.insert(key, (tokens, at));
    }

    /// The providers' circuit breakers (see [`crate::failover`]), shared by clones.
    pub fn breakers(&self) -> Arc<crate::failover::Breakers> {
        Arc::clone(&self.breakers)
    }

    /// Register a provider, replacing any provider already registered under
    /// `name`. Use [`ModelRegistry::try_add`] to reject duplicates instead.
    pub fn add(&mut self, name: impl Into<String>, model: Arc<dyn ChatModel>) -> &mut Self {
        self.providers.insert(name.into(), model);
        self
    }

    /// Register a provider, failing if `name` is already registered.
    pub fn try_add(&mut self, name: impl Into<String>, model: Arc<dyn ChatModel>) -> Result<&mut Self, LlmError> {
        let name = name.into();
        if self.providers.contains_key(&name) {
            return Err(LlmError::Config(format!("model provider `{name}` is already registered")));
        }
        self.providers.insert(name, model);
        Ok(self)
    }

    /// Make `alias` resolve to the provider registered as `target`.
    pub fn alias(&mut self, alias: impl Into<String>, target: impl Into<String>) -> &mut Self {
        self.aliases.insert(alias.into(), target.into());
        self
    }

    /// Builder-style [`ModelRegistry::add`].
    pub fn with(mut self, name: impl Into<String>, model: Arc<dyn ChatModel>) -> Self {
        self.add(name, model);
        self
    }

    /// Remove a provider (and any alias with that name). Returns whether something was removed.
    pub fn remove(&mut self, name: &str) -> bool {
        let provider = self.providers.shift_remove(name).is_some();
        let alias = self.aliases.shift_remove(name).is_some();
        provider || alias
    }

    /// Decompose into providers and aliases.
    pub fn into_parts(self) -> (IndexMap<String, Arc<dyn ChatModel>>, IndexMap<String, String>) {
        (self.providers, self.aliases)
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.providers.keys().map(String::as_str)
    }

    pub fn is_empty(&self) -> bool {
        self.providers.is_empty()
    }

    /// Whether `name` resolves to a provider, as [`ModelRegistry::get`] resolves it.
    pub fn has(&self, name: &str) -> bool {
        self.resolve(name).is_some()
    }

    /// The name of the provider `name` resolves to, as [`ModelRegistry::get`]
    /// resolves it: `name` itself, the target of an alias, or the provider of a
    /// plugin-style identifier.
    pub fn resolve<'a>(&'a self, name: &'a str) -> Option<&'a str> {
        if self.providers.contains_key(name) {
            return Some(name);
        }
        if let Some(target) = self.aliases.get(name).filter(|target| self.providers.contains_key(target.as_str())) {
            return Some(target);
        }
        plugin_provider(name).filter(|short| self.providers.contains_key(*short))
    }

    /// Resolve a provider name: an exact name, then an alias, then a
    /// plugin-style `<org>/<provider>/<provider>` identifier.
    pub fn get(&self, name: &str) -> Result<Arc<dyn ChatModel>, LlmError> {
        if let Some(m) = self.providers.get(name) {
            return Ok(Arc::clone(m));
        }
        if let Some(m) = self.aliases.get(name).and_then(|target| self.providers.get(target)) {
            return Ok(Arc::clone(m));
        }
        if let Some(m) = plugin_provider(name).and_then(|short| self.providers.get(short)) {
            return Ok(Arc::clone(m));
        }
        let known: Vec<&str> = self.names().collect();
        let hint = self.hints.get(name).map(|h| format!("; {h}")).unwrap_or_default();
        Err(LlmError::Config(format!("unknown model provider `{name}` (configured: {known:?}){hint}")))
    }

    /// Build a registry from environment variables:
    ///
    /// | Variables | Provider name |
    /// |---|---|
    /// | `OPENAI_API_KEY`, optional `OPENAI_BASE_URL` | `openai` |
    /// | `ANTHROPIC_API_KEY`, optional `ANTHROPIC_BASE_URL` | `anthropic` |
    /// | `OLLAMA_HOST` (default `http://localhost:11434`; always registered) | `ollama` |
    /// | `GRAPHRT_OPENAI_COMPAT_<NAME>_BASE_URL`, optional `..._API_KEY` | `<name>` (lowercase) |
    /// | `DEEPSEEK_API_KEY`, optional `DEEPSEEK_BASE_URL` (default `https://api.deepseek.com/v1`) | `deepseek` |
    /// | `AZURE_OPENAI_ENDPOINT` and `AZURE_OPENAI_API_KEY`, optional `AZURE_OPENAI_API_VERSION` | `azure-openai` (v1 API; model = deployment name) |
    /// | `GEMINI_API_KEY` or `GOOGLE_API_KEY`, optional `GEMINI_BASE_URL` | `gemini` |
    /// | `GRAPHRT_ROUTER_URL`, `GRAPHRT_ROUTER_TOKEN`, `GRAPHRT_ROUTER_TEAM` and `GRAPHRT_ROUTER_ACTOR` | `graphrt` (Graphrt Credit through the Graphrt router, see [`ROUTER_TEAM_ENV`]) |
    /// | `AWS_REGION` (or `AWS_DEFAULT_REGION`) plus `AWS_BEARER_TOKEN_BEDROCK` or `AWS_ACCESS_KEY_ID` + `AWS_SECRET_ACCESS_KEY` (+ `AWS_SESSION_TOKEN`), optional `BEDROCK_ENDPOINT_URL` | `bedrock` |
    #[cfg(feature = "http")]
    pub fn from_env() -> Result<Self, LlmError> {
        let vars: Vec<(String, String)> = std::env::vars().collect();
        Self::from_vars(&vars)
    }

    /// Like [`ModelRegistry::from_env`] but reads from the given variables.
    #[cfg(feature = "http")]
    pub fn from_vars(vars: &[(String, String)]) -> Result<Self, LlmError> {
        let get = |k: &str| env_value(vars, k);
        #[allow(unused_mut)]
        let mut registry = Self::new();

        #[cfg(feature = "openai")]
        {
            use crate::openai::{OpenAiConfig, OpenAiModel};
            let key = get("OPENAI_API_KEY");
            let base = get("OPENAI_BASE_URL");
            if key.is_some() || base.is_some() {
                let mut cfg = OpenAiConfig::new(base.unwrap_or_else(|| OpenAiConfig::default().base_url), key);
                cfg.use_max_completion_tokens = cfg.base_url.contains("api.openai.com");
                registry.try_add("openai", Arc::new(OpenAiModel::new(cfg)?))?;
            }
            {
                // `ollama` is always available: it defaults to the standard local port, and
                // only connects when a node actually uses it.
                let host = get("OLLAMA_HOST").unwrap_or_else(|| "http://localhost:11434".to_owned());
                let host = if host.starts_with("http") { host } else { format!("http://{host}") };
                let cfg = OpenAiConfig::new(format!("{}/v1", host.trim_end_matches('/')), None);
                registry.try_add("ollama", Arc::new(OpenAiModel::new(cfg)?))?;
            }
            // Azure OpenAI through its v1 API: every deployment of the resource, by name.
            match (get("AZURE_OPENAI_ENDPOINT"), get("AZURE_OPENAI_API_KEY")) {
                (Some(endpoint), Some(key)) => {
                    let mut cfg = OpenAiConfig::azure(&endpoint, key)?;
                    if let Some(version) = get("AZURE_OPENAI_API_VERSION") {
                        cfg.query.push(("api-version".to_owned(), version));
                    }
                    registry.try_add(crate::openai::AZURE_OPENAI_PROVIDER, Arc::new(OpenAiModel::new(cfg)?))?;
                }
                (Some(_), None) | (None, Some(_)) => {
                    registry.hints.insert(
                        crate::openai::AZURE_OPENAI_PROVIDER.into(),
                        "azure-openai is registered when both AZURE_OPENAI_ENDPOINT and AZURE_OPENAI_API_KEY are set"
                            .into(),
                    );
                }
                (None, None) => {}
            }
            // DeepSeek through its OpenAI-compatible API (`max_tokens`, as DeepSeek expects). A host
            // that already names it with `GRAPHRT_OPENAI_COMPAT_DEEPSEEK_BASE_URL` keeps that one.
            if let Some(key) =
                get("DEEPSEEK_API_KEY").filter(|_| get("GRAPHRT_OPENAI_COMPAT_DEEPSEEK_BASE_URL").is_none())
            {
                let base = get("DEEPSEEK_BASE_URL").unwrap_or_else(|| crate::openai::DEEPSEEK_BASE_URL.to_owned());
                registry.try_add(
                    crate::openai::DEEPSEEK_PROVIDER,
                    Arc::new(OpenAiModel::new(OpenAiConfig::new(base, Some(key)))?),
                )?;
            }
            const PREFIX: &str = "GRAPHRT_OPENAI_COMPAT_";
            for (name, value) in vars {
                let Some(rest) = name.strip_prefix(PREFIX) else { continue };
                let Some(provider) = rest.strip_suffix("_BASE_URL") else { continue };
                let value = value.trim();
                if value.is_empty() || provider.is_empty() {
                    continue;
                }
                let key = get(&format!("{PREFIX}{provider}_API_KEY"));
                let cfg = OpenAiConfig::new(value.to_owned(), key);
                // A duplicate (e.g. `..._OPENAI_BASE_URL` next to `OPENAI_API_KEY`) is an error, not an override.
                registry.try_add(provider.to_ascii_lowercase(), Arc::new(OpenAiModel::new(cfg)?))?;
            }
            if let Some(cfg) = router_provider(&get)? {
                registry.try_add(ROUTER_PROVIDER, Arc::new(OpenAiModel::new(cfg)?))?;
            }
        }

        #[cfg(feature = "anthropic")]
        {
            use crate::anthropic::{AnthropicConfig, AnthropicModel};
            if let Some(key) = get("ANTHROPIC_API_KEY") {
                let mut cfg = AnthropicConfig::new(key);
                if let Some(base) = get("ANTHROPIC_BASE_URL") {
                    cfg.base_url = base;
                }
                registry.try_add("anthropic", Arc::new(AnthropicModel::new(cfg)?))?;
            }
        }

        #[cfg(feature = "gemini")]
        {
            use crate::gemini::{GeminiConfig, GeminiModel};
            if let Some(key) = get("GEMINI_API_KEY").or_else(|| get("GOOGLE_API_KEY")) {
                let mut cfg = GeminiConfig::new(key);
                if let Some(base) = get("GEMINI_BASE_URL") {
                    cfg.base_url = base;
                }
                registry.try_add("gemini", Arc::new(GeminiModel::new(cfg)?))?;
            }
        }

        #[cfg(feature = "bedrock")]
        {
            use crate::bedrock::{AwsCredentials, BedrockAuth, BedrockConfig, BedrockModel};
            // Without a region nothing is registered: AWS keys in the environment are
            // common for unrelated tools and must not break startup.
            if let Some(region) = get("AWS_REGION").or_else(|| get("AWS_DEFAULT_REGION")) {
                let auth =
                    match (get("AWS_BEARER_TOKEN_BEDROCK"), get("AWS_ACCESS_KEY_ID"), get("AWS_SECRET_ACCESS_KEY")) {
                        (Some(token), _, _) => Some(BedrockAuth::ApiKey(token)),
                        (None, Some(access_key_id), Some(secret_access_key)) => {
                            Some(BedrockAuth::SigV4(AwsCredentials {
                                access_key_id,
                                secret_access_key,
                                session_token: get("AWS_SESSION_TOKEN"),
                            }))
                        }
                        (None, access, secret) => {
                            let missing = match (access.is_some(), secret.is_some()) {
                                (true, false) => "AWS_SECRET_ACCESS_KEY is not set",
                                (false, true) => "AWS_ACCESS_KEY_ID is not set",
                                _ => "neither AWS_BEARER_TOKEN_BEDROCK nor AWS access keys are set",
                            };
                            registry.hints.insert(
                                "bedrock".into(),
                                format!("bedrock was not registered: AWS region is set but {missing}"),
                            );
                            None
                        }
                    };
                if let Some(auth) = auth {
                    let mut cfg = BedrockConfig::new(region, auth);
                    cfg.endpoint = get("BEDROCK_ENDPOINT_URL");
                    registry.try_add("bedrock", Arc::new(BedrockModel::new(cfg)?))?;
                }
            }
        }

        let _ = &get;
        Ok(registry)
    }
}

/// `<org>/<provider>/<provider>` -> `<provider>`.
fn plugin_provider(name: &str) -> Option<&str> {
    let mut parts = name.split('/');
    let (org, plugin, provider) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() || org.is_empty() || provider.is_empty() || plugin != provider {
        return None;
    }
    Some(provider)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mock::MockModel;

    #[test]
    fn resolves_names_explicitly() {
        let mut reg = ModelRegistry::new().with("openai", Arc::new(MockModel::new(vec![])));
        assert!(reg.get("openai").is_ok());
        assert!(reg.get("vendor/openai/openai").is_ok());
        assert!(matches!(reg.get("acme/openai"), Err(LlmError::Config(_))), "no guessing");
        assert!(matches!(reg.get("a/b/openai"), Err(LlmError::Config(_))));
        assert!(matches!(reg.get("nope"), Err(LlmError::Config(_))));
        reg.alias("acme/openai", "openai");
        assert!(reg.get("acme/openai").is_ok());
    }

    #[test]
    fn try_add_rejects_duplicates() {
        let mut reg = ModelRegistry::new();
        assert!(reg.try_add("m", Arc::new(MockModel::new(vec![]))).is_ok());
        assert!(matches!(reg.try_add("m", Arc::new(MockModel::new(vec![]))), Err(LlmError::Config(_))));
    }

    #[cfg(feature = "openai")]
    #[test]
    fn duplicate_env_providers_are_rejected() {
        let vars = vec![
            ("OPENAI_API_KEY".to_owned(), "sk-abc".to_owned()),
            ("GRAPHRT_OPENAI_COMPAT_OPENAI_BASE_URL".to_owned(), "https://other/v1".to_owned()),
        ];
        assert!(matches!(ModelRegistry::from_vars(&vars), Err(LlmError::Config(_))));
    }

    #[cfg(feature = "openai")]
    fn router_vars(pairs: &[(&str, &str)]) -> Vec<(String, String)> {
        pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
    }

    #[cfg(feature = "openai")]
    const ROUTER: &[(&str, &str)] = &[
        ("GRAPHRT_ROUTER_URL", "https://api.graphrt.test/v1/"),
        ("GRAPHRT_ROUTER_TOKEN", "grt_team_secret_token"),
        ("GRAPHRT_ROUTER_TEAM", "ws_core"),
        ("GRAPHRT_ROUTER_ACTOR", "acct_publisher"),
    ];

    #[cfg(feature = "openai")]
    #[test]
    fn the_router_settings_of_a_team_make_the_graphrt_provider_and_its_token_stays_hidden() {
        let reg = ModelRegistry::from_vars(&router_vars(ROUTER)).unwrap();
        assert!(reg.names().any(|name| name == ROUTER_PROVIDER));
        assert!(!format!("{:?}", reg.get(ROUTER_PROVIDER).unwrap()).contains("grt_team_secret_token"));
    }

    #[cfg(feature = "openai")]
    #[test]
    fn the_url_and_token_alone_are_for_graphrt_estimate_and_make_no_provider() {
        let reg = ModelRegistry::from_vars(&router_vars(&ROUTER[..2])).unwrap();
        assert!(!reg.names().any(|name| name == ROUTER_PROVIDER));
    }

    #[cfg(feature = "openai")]
    #[test]
    fn a_team_without_its_member_or_with_a_bad_header_value_is_refused_without_the_token() {
        let without_actor = router_vars(&ROUTER[..3]);
        let error = ModelRegistry::from_vars(&without_actor).unwrap_err().to_string();
        assert!(error.contains("GRAPHRT_ROUTER_ACTOR") && !error.contains("grt_team_secret_token"), "{error}");
        let mut spaced = router_vars(ROUTER);
        spaced[3].1 = "acct 1\r\nx-graphrt-team: ws_other".to_owned();
        let error = ModelRegistry::from_vars(&spaced).unwrap_err().to_string();
        assert!(error.contains("GRAPHRT_ROUTER_ACTOR"), "{error}");
        let mut doubled = router_vars(ROUTER);
        doubled.push(("GRAPHRT_OPENAI_COMPAT_GRAPHRT_BASE_URL".to_owned(), "https://other/v1".to_owned()));
        assert!(matches!(ModelRegistry::from_vars(&doubled), Err(LlmError::Config(_))), "one graphrt provider");
    }

    #[test]
    fn env_values_lose_the_newline_of_a_mounted_secret() {
        let vars = vec![
            ("KEY".to_owned(), "sk-abc\n".to_owned()),
            ("PADDED".to_owned(), "  sk-xyz \r\n".to_owned()),
            ("BLANK".to_owned(), " \n".to_owned()),
        ];
        assert_eq!(env_value(&vars, "KEY").as_deref(), Some("sk-abc"));
        assert_eq!(env_value(&vars, "PADDED").as_deref(), Some("sk-xyz"));
        assert_eq!(env_value(&vars, "BLANK"), None);
        assert_eq!(env_value(&vars, "MISSING"), None);
    }

    #[cfg(all(feature = "openai", feature = "anthropic"))]
    #[test]
    fn from_vars_builds_providers_without_leaking_keys() {
        let vars = vec![
            ("OPENAI_API_KEY".to_owned(), "sk-abc".to_owned()),
            ("ANTHROPIC_API_KEY".to_owned(), "ak-xyz".to_owned()),
            ("OLLAMA_HOST".to_owned(), "localhost:11434".to_owned()),
            ("GRAPHRT_OPENAI_COMPAT_GROQ_BASE_URL".to_owned(), "https://api.groq.com/openai/v1".to_owned()),
        ];
        let reg = ModelRegistry::from_vars(&vars).unwrap();
        let names: Vec<&str> = reg.names().collect();
        assert_eq!(names, vec!["openai", "ollama", "groq", "anthropic"]);
        let debug = format!("{:?}", reg.get("openai").unwrap());
        assert!(!debug.contains("sk-abc"));
        let debug = format!("{:?}", reg.get("anthropic").unwrap());
        assert!(!debug.contains("ak-xyz"));
    }

    #[cfg(all(feature = "gemini", feature = "bedrock"))]
    #[test]
    fn from_vars_registers_gemini_and_bedrock() {
        let vars = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
            pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
        };
        let reg = ModelRegistry::from_vars(&vars(&[
            ("GOOGLE_API_KEY", "AIza-secret"),
            ("AWS_REGION", "us-west-2"),
            ("AWS_ACCESS_KEY_ID", "AKID"),
            ("AWS_SECRET_ACCESS_KEY", "aws-secret"),
            ("AWS_SESSION_TOKEN", "aws-token"),
        ]))
        .unwrap();
        let debug = format!("{:?} {:?}", reg.get("gemini").unwrap(), reg.get("bedrock").unwrap());
        assert!(
            !debug.contains("AIza-secret") && !debug.contains("aws-secret") && !debug.contains("aws-token"),
            "{debug}"
        );
        assert!(debug.contains("us-west-2"));

        let bearer = ModelRegistry::from_vars(&vars(&[
            ("AWS_DEFAULT_REGION", "eu-central-1"),
            ("AWS_BEARER_TOKEN_BEDROCK", "bedrock-key"),
        ]))
        .unwrap();
        assert!(format!("{:?}", bearer.get("bedrock").unwrap()).contains("ApiKey(<redacted>)"));

        // Keys without a region register nothing.
        let none =
            ModelRegistry::from_vars(&vars(&[("AWS_ACCESS_KEY_ID", "A"), ("AWS_SECRET_ACCESS_KEY", "S")])).unwrap();
        assert!(none.get("bedrock").is_err());

        // A region with half the keys explains itself when the provider is used.
        let partial =
            ModelRegistry::from_vars(&vars(&[("AWS_REGION", "us-east-1"), ("AWS_ACCESS_KEY_ID", "A")])).unwrap();
        let err = partial.get("bedrock").unwrap_err().to_string();
        assert!(err.contains("AWS_SECRET_ACCESS_KEY is not set"), "{err}");
    }
}
