//! Config-driven model providers.
//!
//! A providers file declares any number of OpenAI-compatible, Anthropic,
//! Gemini or Bedrock endpoints without code:
//!
//! ```yaml
//! providers:
//!   - name: openrouter
//!     kind: openai                       # openai | anthropic
//!     base_url: https://openrouter.ai/api/v1
//!     api_key_env: OPENROUTER_API_KEY    # read from the environment, never stored in the file
//!     headers: { HTTP-Referer: "${SITE_URL}" }
//!     aliases: [or]                      # extra provider names
//!     models: { fast: meta-llama/llama-3.1-8b-instruct }   # model-name aliases
//!     defaults: { temperature: 0.2, max_tokens: 1024 }     # applied when a node sets none
//!   - name: azure
//!     kind: openai
//!     base_url: https://my.openai.azure.com/openai/deployments/gpt4o
//!     api_key_env: AZURE_OPENAI_KEY
//!     auth_header: api-key
//!     query: { api-version: "2024-06-01" }
//!   - name: gemini
//!     kind: gemini
//!     api_key_env: GEMINI_API_KEY
//!   - name: vertex
//!     kind: gemini
//!     base_url: https://us-central1-aiplatform.googleapis.com/v1/projects/my-project/locations/us-central1/publishers/google
//!     api_key_env: VERTEX_ACCESS_TOKEN
//!     auth: bearer                       # gemini: api-key (default) | bearer
//!   - name: bedrock
//!     kind: bedrock
//!     region: us-east-1
//!     access_key_id_env: AWS_ACCESS_KEY_ID          # SigV4 ...
//!     secret_access_key_env: AWS_SECRET_ACCESS_KEY
//!     session_token_env: AWS_SESSION_TOKEN          # optional
//!     # ... or a Bedrock API key: api_key_env: AWS_BEARER_TOKEN_BEDROCK
//!   - name: openai                       # feature `replay`: recorded responses
//!     kind: replay
//!     cassettes: cassettes/              # relative to the providers file (CLI)
//!     mode: replay                       # replay (default) | record | auto
//!     upstream: { kind: openai, api_key_env: OPENAI_API_KEY }   # or the name of a provider above
//! ```
//!
//! `${VAR}` in `base_url`, `headers` and `query` values is replaced with the
//! environment variable `VAR`. Missing variables are errors that name the
//! variable but never print values.

#[cfg(feature = "http")]
use std::sync::Arc;

#[cfg(feature = "http")]
use futures::future::BoxFuture;
use indexmap::IndexMap;
use serde::Deserialize;

use crate::error::LlmError;
use crate::registry::ModelRegistry;
#[cfg(feature = "http")]
use crate::types::{ChatModel, ChatRequest, ChatStream};

/// Provider protocol.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum ProviderKind {
    /// OpenAI-compatible chat completions.
    #[serde(alias = "openai-compatible", alias = "openai_compatible")]
    Openai,
    /// Anthropic Messages API.
    Anthropic,
    /// Google Gemini (Gemini API or Vertex AI).
    Gemini,
    /// AWS Bedrock Converse API.
    Bedrock,
}

/// Default request parameters applied when the node does not set them.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DefaultParams {
    #[serde(default)]
    pub temperature: Option<f64>,
    #[serde(default)]
    pub top_p: Option<f64>,
    #[serde(default)]
    pub max_tokens: Option<u32>,
    #[serde(default)]
    pub stop: Vec<String>,
}

/// One provider entry.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProviderConfig {
    pub name: String,
    pub kind: ProviderKind,
    /// Endpoint base URL (provider default when omitted).
    #[serde(default)]
    pub base_url: Option<String>,
    /// Environment variable holding the API key.
    #[serde(default)]
    pub api_key_env: Option<String>,
    /// When true, a missing `api_key_env` variable is not an error (e.g. local servers).
    #[serde(default)]
    pub api_key_optional: bool,
    /// OpenAI-compatible only: send the key in this header instead of `Authorization: Bearer`.
    #[serde(default)]
    pub auth_header: Option<String>,
    #[serde(default)]
    pub headers: IndexMap<String, String>,
    /// OpenAI-compatible only: query parameters added to every request.
    #[serde(default)]
    pub query: IndexMap<String, String>,
    /// Additional provider names resolving to this provider.
    #[serde(default)]
    pub aliases: Vec<String>,
    /// Model-name aliases: `alias -> real model id`.
    #[serde(default)]
    pub models: IndexMap<String, String>,
    #[serde(default)]
    pub defaults: DefaultParams,
    /// Price per model name, for the run's cost budget:
    /// `{model: {input_per_million, output_per_million}}`.
    #[serde(default)]
    pub prices: IndexMap<String, crate::registry::Price>,
    /// Gemini only: how the key is sent, `api-key` (default) or `bearer`.
    #[serde(default)]
    pub auth: Option<String>,
    /// Bedrock only: AWS region (`${VAR}` allowed).
    #[serde(default)]
    pub region: Option<String>,
    /// Bedrock only: environment variable holding the access key id (SigV4).
    #[serde(default)]
    pub access_key_id_env: Option<String>,
    /// Bedrock only: environment variable holding the secret access key (SigV4).
    #[serde(default)]
    pub secret_access_key_env: Option<String>,
    /// Bedrock only: environment variable holding a session token (optional).
    #[serde(default)]
    pub session_token_env: Option<String>,
}

/// A providers file: either `{providers: [...]}` or a bare list.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(from = "ProvidersRepr")]
pub struct ProvidersConfig {
    pub providers: Vec<ProviderConfig>,
    /// `kind: replay` entries (feature `replay`), built after `providers` so they
    /// can wrap one of them.
    #[cfg(feature = "replay")]
    pub replay: Vec<ReplayProviderConfig>,
    /// Providers authenticated by a dynamic credential source (token broker, env var
    /// read per request, or host-supplied), keyed by provider name. Entries replace
    /// same-named providers. See `docs/credentials.md`.
    pub credentials: IndexMap<String, crate::credential_config::ProviderCredentialConfig>,
    /// Top level prices, also for providers this file does not configure, such
    /// as the `openai` of `OPENAI_API_KEY`:
    /// `{provider: {model: {input_per_million, output_per_million}}}`. They win
    /// over the `prices` of an entry. A file may carry only prices (`providers`
    /// empty), as a bundle's file does for a host that configures the endpoints.
    pub prices: Prices,
}

/// Prices per provider and model name: `{provider: {model: price}}`.
pub type Prices = IndexMap<String, IndexMap<String, crate::registry::Price>>;

#[derive(Deserialize)]
#[serde(untagged)]
enum ProvidersRepr {
    Wrapped {
        #[serde(default)]
        providers: Vec<ProviderConfig>,
        #[serde(default)]
        credentials: IndexMap<String, crate::credential_config::ProviderCredentialConfig>,
        #[serde(default)]
        prices: Prices,
    },
    List(Vec<ProviderConfig>),
}

impl From<ProvidersRepr> for ProvidersConfig {
    fn from(repr: ProvidersRepr) -> Self {
        match repr {
            ProvidersRepr::Wrapped { providers, credentials, prices } => Self {
                providers,
                credentials,
                prices,
                #[cfg(feature = "replay")]
                replay: Vec::new(),
            },
            ProvidersRepr::List(providers) => Self {
                providers,
                credentials: IndexMap::new(),
                prices: Prices::new(),
                #[cfg(feature = "replay")]
                replay: Vec::new(),
            },
        }
    }
}

impl ProvidersConfig {
    /// Decode from a JSON value (hosts decode YAML into JSON first).
    pub fn from_value(value: serde_json::Value) -> Result<Self, LlmError> {
        // Decode through a strict wrapper first so typos produce a precise message
        // instead of the generic "did not match any variant" of the untagged enum.
        let mut credentials = IndexMap::new();
        let mut prices = Prices::new();
        let entries = match value {
            serde_json::Value::Object(mut map) => {
                let providers = map.remove("providers").unwrap_or(serde_json::Value::Array(Vec::new()));
                if let Some(raw) = map.remove("credentials") {
                    credentials = serde_json::from_value(raw)
                        .map_err(|e| LlmError::Config(format!("providers config `credentials`: {e}")))?;
                }
                if let Some(raw) = map.remove("prices") {
                    prices = serde_json::from_value(raw)
                        .map_err(|e| LlmError::Config(format!("providers config `prices`: {e}")))?;
                    flatten_prices(&prices)?;
                }
                if let Some(key) = map.keys().next() {
                    return Err(LlmError::Config(format!("unknown key `{key}` in providers config")));
                }
                providers
            }
            other => other,
        };
        let serde_json::Value::Array(items) = entries else {
            return Err(LlmError::Config("providers config must be a list of providers".into()));
        };
        let mut providers = Vec::with_capacity(items.len());
        #[cfg(feature = "replay")]
        let mut replay = Vec::new();
        for (i, item) in items.into_iter().enumerate() {
            let label = item.get("name").and_then(serde_json::Value::as_str).map(str::to_owned);
            let context = |e: serde_json::Error| {
                LlmError::Config(format!("provider #{} ({}): {e}", i + 1, label.as_deref().unwrap_or("unnamed")))
            };
            #[cfg(feature = "replay")]
            if item.get("kind").and_then(serde_json::Value::as_str) == Some("replay") {
                replay.push(serde_json::from_value(item).map_err(context)?);
                continue;
            }
            let cfg: ProviderConfig = serde_json::from_value(item).map_err(context)?;
            providers.push(cfg);
        }
        Ok(Self {
            providers,
            credentials,
            prices,
            #[cfg(feature = "replay")]
            replay,
        })
    }

    /// Decode from JSON text.
    pub fn from_json(text: &str) -> Result<Self, LlmError> {
        let value: serde_json::Value =
            serde_json::from_str(text).map_err(|e| LlmError::Config(format!("invalid providers JSON: {e}")))?;
        Self::from_value(value)
    }
}

impl ModelRegistry {
    /// Build a registry from a providers config, reading secrets and `${VAR}`
    /// references from the process environment.
    #[cfg(feature = "http")]
    pub fn from_config(config: &ProvidersConfig) -> Result<Self, LlmError> {
        let vars: Vec<(String, String)> = std::env::vars().collect();
        Self::from_config_with_vars(config, &vars)
    }

    /// Like [`ModelRegistry::from_config`] with explicit variables.
    ///
    /// Top level `prices` for a provider the file does not configure are not
    /// kept: use [`ProvidersConfig::load`], whose `unplaced_prices` the host
    /// places on its own providers.
    ///
    /// A `typesafe` entry in the `credentials` section is not a chat model; use
    /// [`ProvidersConfig::load`] to get its System One client as well.
    #[cfg(feature = "http")]
    pub fn from_config_with_vars(config: &ProvidersConfig, vars: &[(String, String)]) -> Result<Self, LlmError> {
        config.load(vars).map(|loaded| loaded.models)
    }
}

/// Everything a providers file configures.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct LoadedProviders {
    pub models: ModelRegistry,
    /// Top level `prices` for providers this file does not configure:
    /// `(provider, model, price)`, for the host to place on its own providers
    /// with [`ModelRegistry::place_prices`].
    pub unplaced_prices: Vec<(String, String, crate::registry::Price)>,
    /// The TypeSafe System One client from a `typesafe` credentials entry.
    #[cfg(feature = "typesafe")]
    pub system_one: Option<crate::typesafe::SystemOneClient>,
}

impl ProvidersConfig {
    /// Build the chat models (and the System One client of a `typesafe`
    /// credentials entry), reading secrets and `${VAR}` references from `vars`.
    ///
    /// Providers files have no host app, so `credentials` entries cannot use
    /// `source: external` or `app_auth: external`, and a credentials entry may not
    /// share its name with a `providers` entry (it would silently replace its
    /// aliases, model map and defaults).
    #[cfg(feature = "http")]
    pub fn load(&self, vars: &[(String, String)]) -> Result<LoadedProviders, LlmError> {
        let config = self;
        for (name, entry) in &config.credentials {
            if entry.needs_host() {
                return Err(LlmError::Config(format!(
                    "credentials for `{name}`: `source: external` / `app_auth: external` need a host app that \
                     registers credentials at run time (e.g. graphrt-ffi); in a providers file use `env` or \
                     `token_broker`"
                )));
            }
            if config.providers.iter().any(|p| &p.name == name || p.aliases.iter().any(|a| a == name)) {
                return Err(LlmError::Config(format!(
                    "credentials entry `{name}` has the same name as a `providers` entry; rename one of them"
                )));
            }
        }
        // An alias must not shadow a provider of the same file, and must name exactly
        // one provider: either mistake would silently route requests elsewhere.
        let names: std::collections::HashSet<&str> = config.providers.iter().map(|p| p.name.as_str()).collect();
        let mut aliases: std::collections::HashMap<&str, &str> = std::collections::HashMap::new();
        for provider in &config.providers {
            for alias in &provider.aliases {
                if names.contains(alias.as_str()) {
                    return Err(LlmError::Config(format!(
                        "provider `{}`: alias `{alias}` is also the name of a provider",
                        provider.name
                    )));
                }
                if let Some(other) = aliases.insert(alias.as_str(), provider.name.as_str()) {
                    return Err(LlmError::Config(format!(
                        "alias `{alias}` is declared by both `{other}` and `{}`",
                        provider.name
                    )));
                }
            }
        }
        let mut registry = ModelRegistry::new();
        for provider in &config.providers {
            let model = build_provider(provider, vars)?;
            registry.try_add(provider.name.clone(), Arc::clone(&model))?;
            for (name, price) in &provider.prices {
                check_price(&provider.name, name, price)?;
                registry.set_price(provider.name.clone(), name.clone(), *price);
                // A workflow may name the model by an alias of `models`.
                for (alias, target) in &provider.models {
                    if target == name && !provider.prices.contains_key(alias) {
                        registry.set_price(provider.name.clone(), alias.clone(), *price);
                    }
                }
            }
            for alias in &provider.aliases {
                registry.alias(alias.clone(), provider.name.clone());
            }
        }
        #[cfg(feature = "replay")]
        for replay in &config.replay {
            if names.contains(replay.name.as_str()) || aliases.contains_key(replay.name.as_str()) {
                return Err(LlmError::Config(format!(
                    "replay provider `{}` has the same name as another provider; rename one of them",
                    replay.name
                )));
            }
            let model = build_replay(replay, &registry, vars)?;
            registry.try_add(replay.name.clone(), model)?;
            for alias in &replay.aliases {
                registry.alias(alias.clone(), replay.name.clone());
            }
        }
        let host = crate::credential_config::HostCredentials::new();
        #[allow(unused_variables)]
        let applied = crate::credential_config::apply(&mut registry, &config.credentials, &host)?;
        let unplaced_prices = registry.place_prices(flatten_prices(&config.prices)?, true);
        Ok(LoadedProviders {
            models: registry,
            unplaced_prices,
            #[cfg(feature = "typesafe")]
            system_one: applied.system_one,
        })
    }
}

/// A price is finite, not negative and not absurd.
fn check_price(provider: &str, model: &str, price: &crate::registry::Price) -> Result<(), LlmError> {
    if price.is_valid() {
        return Ok(());
    }
    Err(LlmError::Config(format!(
        "provider `{provider}`: the price of `{model}` must be between 0 and 1e9 per million tokens"
    )))
}

/// Every price of `prices` as `(provider, model, price)`, each one checked.
fn flatten_prices(prices: &Prices) -> Result<Vec<(String, String, crate::registry::Price)>, LlmError> {
    let mut flat = Vec::new();
    for (provider, models) in prices {
        for (model, price) in models {
            check_price(provider, model, price)?;
            flat.push((provider.clone(), model.clone(), *price));
        }
    }
    Ok(flat)
}

/// What [`ModelRegistry::place_guest_prices`] did, for the host to report.
#[derive(Debug, Default)]
#[non_exhaustive]
pub struct GuestPrices {
    /// Entries (`providers`, `credentials`) of the guest file, each name once. None is built: their endpoints, headers and
    /// credentials are not used, only the prices of `providers` entries.
    pub ignored: Vec<String>,
    /// Prices for a provider the host does not have: `(provider, model)`.
    pub unplaced: Vec<(String, String)>,
    /// Prices too low to be prices, not used: `(provider, model)`. A guest must
    /// not make the host's models free, or nearly, under the host's cost
    /// budget (see [`implausible_price`]).
    pub too_low: Vec<(String, String)>,
}

/// The least price per million tokens a guest may give when the host prices
/// no model of the same provider (a hundredth of a cent's unit per million).
pub const MIN_GUEST_PRICE_PER_MILLION: f64 = 0.001;

/// How far below the cheapest price the host gives a model of the same
/// provider a guest's price may be: a thousandth (models of one provider span
/// about that much, from a small model to its largest).
pub const GUEST_PRICE_RATIO: f64 = 1_000.0;

/// Whether a guest's `price` is too low to be a price: 0 for both input and
/// output, or a part below a thousandth of the cheapest price the host gives
/// that part for a model of the same provider, or, when the host prices none of
/// it, below [`MIN_GUEST_PRICE_PER_MILLION`]. A part of 0 counts only when the
/// host prices that part for none of the provider's models (it would make it
/// free under the host's cost budget).
pub fn implausible_price(price: &crate::registry::Price, host: &[crate::registry::Price]) -> bool {
    if price.input_per_million <= 0.0 && price.output_per_million <= 0.0 {
        return true;
    }
    let cheapest = |of: fn(&crate::registry::Price) -> f64| {
        host.iter().map(of).filter(|value| *value > 0.0).fold(f64::INFINITY, f64::min)
    };
    let too_low = |given: f64, cheapest: f64| {
        if cheapest.is_finite() {
            given < cheapest / GUEST_PRICE_RATIO
        } else {
            given > 0.0 && given < MIN_GUEST_PRICE_PER_MILLION
        }
    };
    too_low(price.input_per_million, cheapest(|p| p.input_per_million))
        || too_low(price.output_per_million, cheapest(|p| p.output_per_million))
}

impl ModelRegistry {
    /// Place `(provider, model, price)` on the providers of this registry,
    /// under the name a provider name or alias resolves to (so a workflow that
    /// names the provider either way finds the price). With `overwrite` false,
    /// a model this registry already prices keeps its price. Returns the prices
    /// whose provider this registry does not have.
    pub fn place_prices(
        &mut self,
        prices: impl IntoIterator<Item = (String, String, crate::registry::Price)>,
        overwrite: bool,
    ) -> Vec<(String, String, crate::registry::Price)> {
        let mut unplaced = Vec::new();
        for (provider, model, price) in prices {
            let Some(name) = self.resolve(&provider).map(str::to_owned) else {
                unplaced.push((provider, model, price));
                continue;
            };
            if overwrite || self.price(&name, &model).is_none() {
                self.set_price(name, model, price);
            }
        }
        unplaced
    }

    /// Take only the prices of a providers file that is not the host's own (a
    /// bundle's): the top level `prices` and the `prices` of its entries, for
    /// the providers this registry has and the models it does not price yet.
    /// Nothing of the file is built, so it never adds a provider, never
    /// changes the endpoint, headers or credentials of one, and never reads
    /// a variable of the host. A price too low to be one is not used
    /// ([`implausible_price`]).
    ///
    /// The file is read for its prices only: of an entry, `name`, `prices` and
    /// `models` (whose aliases a price follows, as in a host's file); every
    /// other field, and fields this build does not know, are not looked at.
    ///
    /// @throws LlmError - `Config` for a file that is not an object or a list,
    /// or a price that is not a price (negative, not finite, absurd, unknown fields).
    pub fn place_guest_prices(&mut self, file: &serde_json::Value) -> Result<GuestPrices, LlmError> {
        use serde_json::Value;
        let (entries, top, credentials) = match file {
            Value::Object(map) => (map.get("providers"), map.get("prices"), map.get("credentials")),
            list @ Value::Array(_) => (Some(list), None, None),
            _ => return Err(LlmError::Config("a providers file is an object or a list of providers".into())),
        };
        let mut report = GuestPrices::default();
        let top: Prices = match top {
            Some(raw) => serde_json::from_value(raw.clone())
                .map_err(|e| LlmError::Config(format!("providers config `prices`: {e}")))?,
            None => Prices::new(),
        };
        let mut prices = Vec::new();
        for entry in entries.and_then(Value::as_array).into_iter().flatten() {
            let Some(name) = entry.get("name").and_then(Value::as_str) else { continue };
            once(&mut report.ignored, name);
            let own: IndexMap<String, crate::registry::Price> = match entry.get("prices") {
                Some(raw) => serde_json::from_value(raw.clone())
                    .map_err(|e| LlmError::Config(format!("provider `{name}` `prices`: {e}")))?,
                None => IndexMap::new(),
            };
            let models: IndexMap<String, String> =
                entry.get("models").and_then(|raw| serde_json::from_value(raw.clone()).ok()).unwrap_or_default();
            for (model, price) in &own {
                check_price(name, model, price)?;
                prices.push((name.to_owned(), model.clone(), *price));
                // A workflow may name the model by an alias of `models`, as in `load`.
                for (alias, target) in &models {
                    if target == model && !own.contains_key(alias) {
                        prices.push((name.to_owned(), alias.clone(), *price));
                    }
                }
            }
        }
        for name in credentials.and_then(Value::as_object).into_iter().flat_map(serde_json::Map::keys) {
            once(&mut report.ignored, name);
        }
        // The top level first: it wins over an entry's price, as in the host's own file.
        let mut all = flatten_prices(&top)?;
        let entry_only: Vec<_> = prices
            .into_iter()
            .filter(|(provider, model, _)| !all.iter().any(|(p, m, _)| p == provider && m == model))
            .collect();
        all.extend(entry_only);
        // Compared with what the host itself prices, before any guest price lands.
        let (too_low, priced): (Vec<_>, Vec<_>) = all.into_iter().partition(|(provider, _, price)| {
            let name = self.resolve(provider).unwrap_or(provider.as_str());
            let host: Vec<crate::registry::Price> =
                self.prices.iter().filter(|(known, _, _)| known == name).map(|(_, _, price)| *price).collect();
            implausible_price(price, &host)
        });
        report.too_low = too_low.into_iter().map(|(provider, model, _)| (provider, model)).collect();
        report.unplaced =
            self.place_prices(priced, false).into_iter().map(|(provider, model, _)| (provider, model)).collect();
        Ok(report)
    }
}

/// Add `name` to `names` once.
fn once(names: &mut Vec<String>, name: &str) {
    if !names.iter().any(|known| known == name) {
        names.push(name.to_owned());
    }
}

impl ModelRegistry {
    /// Add every provider and alias of `other`. `other` wins every conflict: a
    /// same-named provider is replaced, and an alias of `other` shadows a provider
    /// of `self` with that name (so a providers file can redirect `openai` to a
    /// local server). Used to layer a providers file over [`ModelRegistry::from_env`].
    pub fn merge(&mut self, other: ModelRegistry) -> &mut Self {
        for (provider, model, price) in &other.prices {
            self.set_price(provider.clone(), model.clone(), *price);
        }
        let (providers, aliases) = other.into_parts();
        for (name, model) in providers {
            self.remove(&name);
            self.add(name, model);
        }
        for (alias, target) in aliases {
            self.remove(&alias);
            self.alias(alias, target);
        }
        self
    }
}

/// Build a provider. One whose environment variables are not set still loads, as a
/// stand-in that fails with the reason when a call reaches it: a provider nothing
/// names never stops the run, and one that is used says which variable is missing.
/// The entry is first checked as if the missing variables held a value, so a
/// structural mistake (an unknown `auth`, `region` on a non-Bedrock entry, both key
/// kinds) is an error at load whatever the environment holds.
#[cfg(feature = "http")]
fn build_provider(p: &ProviderConfig, vars: &[(String, String)]) -> Result<Arc<dyn ChatModel>, LlmError> {
    let mut filled = vars.to_vec();
    let mut unset = None;
    while let Some((name, error)) = unset_variable(p, &filled) {
        unset.get_or_insert(error);
        filled.push((name, "unset".to_owned()));
    }
    let model = build_configured(p, &filled)?;
    match unset {
        Some(error) => Ok(Arc::new(Unavailable { error: error.to_string() })),
        None => Ok(model),
    }
}

#[cfg(feature = "http")]
fn build_configured(p: &ProviderConfig, vars: &[(String, String)]) -> Result<Arc<dyn ChatModel>, LlmError> {
    let ctx = |what: &str| format!("provider `{}`: {what}", p.name);
    if p.name.trim().is_empty() {
        return Err(LlmError::Config("provider `name` must not be empty".into()));
    }
    let api_key = match &p.api_key_env {
        Some(var) => match lookup(vars, var) {
            Some(v) => Some(v),
            None if p.api_key_optional => None,
            None => return Err(LlmError::Config(ctx(&format!("environment variable `{var}` is not set")))),
        },
        None => None,
    };
    let base_url = p.base_url.as_deref().map(|u| interpolate(u, vars)).transpose().map_err(|v| missing(&ctx, &v))?;
    let mut headers = Vec::with_capacity(p.headers.len());
    for (k, v) in &p.headers {
        headers.push((k.clone(), interpolate(v, vars).map_err(|var| missing(&ctx, &var))?));
    }

    let protocol_only_fields = [
        (p.auth.is_some() && p.kind != ProviderKind::Gemini, "auth"),
        (p.region.is_some() && p.kind != ProviderKind::Bedrock, "region"),
        (p.access_key_id_env.is_some() && p.kind != ProviderKind::Bedrock, "access_key_id_env"),
        (p.secret_access_key_env.is_some() && p.kind != ProviderKind::Bedrock, "secret_access_key_env"),
        (p.session_token_env.is_some() && p.kind != ProviderKind::Bedrock, "session_token_env"),
    ];
    if let Some((_, field)) = protocol_only_fields.iter().find(|(bad, _)| *bad) {
        return Err(LlmError::Config(ctx(&format!("`{field}` is not supported for this provider kind"))));
    }
    let inner: Arc<dyn ChatModel> = match p.kind {
        ProviderKind::Openai => openai_provider(p, base_url, api_key, headers, vars)?,
        ProviderKind::Anthropic => anthropic_provider(p, base_url, api_key, headers)?,
        ProviderKind::Gemini => gemini_provider(p, base_url, api_key, headers)?,
        ProviderKind::Bedrock => bedrock_provider(p, base_url, api_key, headers, vars)?,
    };
    if p.models.is_empty() && p.defaults == DefaultParams::default() {
        return Ok(inner);
    }
    Ok(Arc::new(Configured { inner, models: p.models.clone(), defaults: p.defaults.clone() }))
}

#[cfg(all(feature = "http", feature = "openai"))]
fn openai_provider(
    p: &ProviderConfig,
    base_url: Option<String>,
    api_key: Option<String>,
    headers: Vec<(String, String)>,
    vars: &[(String, String)],
) -> Result<Arc<dyn ChatModel>, LlmError> {
    use crate::openai::{AuthStyle, OpenAiConfig, OpenAiModel};
    let mut cfg = OpenAiConfig::new(base_url.unwrap_or_else(|| OpenAiConfig::default().base_url), api_key);
    cfg.use_max_completion_tokens = cfg.base_url.contains("api.openai.com");
    if let Some(header) = &p.auth_header {
        cfg.auth = AuthStyle::Header(header.clone());
    }
    cfg.headers = headers;
    for (k, v) in &p.query {
        let value =
            interpolate(v, vars).map_err(|var| missing(&|w: &str| format!("provider `{}`: {w}", p.name), &var))?;
        cfg.query.push((k.clone(), value));
    }
    Ok(Arc::new(OpenAiModel::new(cfg)?))
}

#[cfg(all(feature = "http", not(feature = "openai")))]
fn openai_provider(
    p: &ProviderConfig,
    _base_url: Option<String>,
    _api_key: Option<String>,
    _headers: Vec<(String, String)>,
    _vars: &[(String, String)],
) -> Result<Arc<dyn ChatModel>, LlmError> {
    Err(LlmError::Config(format!("provider `{}`: the `openai` feature is disabled in this build", p.name)))
}

#[cfg(all(feature = "http", feature = "anthropic"))]
fn anthropic_provider(
    p: &ProviderConfig,
    base_url: Option<String>,
    api_key: Option<String>,
    headers: Vec<(String, String)>,
) -> Result<Arc<dyn ChatModel>, LlmError> {
    use crate::anthropic::{AnthropicConfig, AnthropicModel};
    if !p.query.is_empty() || p.auth_header.is_some() {
        return Err(LlmError::Config(format!(
            "provider `{}`: `query` and `auth_header` are only supported for kind `openai`",
            p.name
        )));
    }
    let mut cfg = AnthropicConfig { api_key, ..AnthropicConfig::default() };
    if let Some(base) = base_url {
        cfg.base_url = base;
    }
    cfg.headers = headers;
    Ok(Arc::new(AnthropicModel::new(cfg)?))
}

#[cfg(all(feature = "http", not(feature = "anthropic")))]
fn anthropic_provider(
    p: &ProviderConfig,
    _base_url: Option<String>,
    _api_key: Option<String>,
    _headers: Vec<(String, String)>,
) -> Result<Arc<dyn ChatModel>, LlmError> {
    Err(LlmError::Config(format!("provider `{}`: the `anthropic` feature is disabled in this build", p.name)))
}

#[cfg(all(feature = "http", feature = "gemini"))]
fn gemini_provider(
    p: &ProviderConfig,
    base_url: Option<String>,
    api_key: Option<String>,
    headers: Vec<(String, String)>,
) -> Result<Arc<dyn ChatModel>, LlmError> {
    use crate::gemini::{GeminiAuth, GeminiConfig, GeminiModel};
    if !p.query.is_empty() || p.auth_header.is_some() {
        return Err(LlmError::Config(format!(
            "provider `{}`: `query` and `auth_header` are only supported for kind `openai`",
            p.name
        )));
    }
    let auth = match p.auth.as_deref() {
        None | Some("api-key") => GeminiAuth::ApiKey,
        Some("bearer") => GeminiAuth::Bearer,
        Some(other) => {
            return Err(LlmError::Config(format!(
                "provider `{}`: unknown auth `{other}` (expected `api-key` or `bearer`)",
                p.name
            )));
        }
    };
    let mut cfg = GeminiConfig { api_key, auth, headers, provider_name: p.name.clone(), ..GeminiConfig::default() };
    if let Some(base) = base_url {
        cfg.base_url = base;
    }
    Ok(Arc::new(GeminiModel::new(cfg)?))
}

#[cfg(all(feature = "http", not(feature = "gemini")))]
fn gemini_provider(
    p: &ProviderConfig,
    _base_url: Option<String>,
    _api_key: Option<String>,
    _headers: Vec<(String, String)>,
) -> Result<Arc<dyn ChatModel>, LlmError> {
    Err(LlmError::Config(format!("provider `{}`: the `gemini` feature is disabled in this build", p.name)))
}

#[cfg(all(feature = "http", feature = "bedrock"))]
fn bedrock_provider(
    p: &ProviderConfig,
    base_url: Option<String>,
    api_key: Option<String>,
    headers: Vec<(String, String)>,
    vars: &[(String, String)],
) -> Result<Arc<dyn ChatModel>, LlmError> {
    use crate::bedrock::{AwsCredentials, BedrockAuth, BedrockConfig, BedrockModel};
    let ctx = |w: &str| format!("provider `{}`: {w}", p.name);
    if !p.query.is_empty() || p.auth_header.is_some() {
        return Err(LlmError::Config(ctx("`query` and `auth_header` are only supported for kind `openai`")));
    }
    let region = match &p.region {
        Some(r) => interpolate(r, vars).map_err(|v| missing(&ctx, &v))?,
        None => lookup(vars, "AWS_REGION")
            .or_else(|| lookup(vars, "AWS_DEFAULT_REGION"))
            .ok_or_else(|| LlmError::Config(ctx("`region` is required (or set AWS_REGION)")))?,
    };
    let required = |var: &Option<String>, field: &str| -> Result<Option<String>, LlmError> {
        match var {
            Some(name) => lookup(vars, name)
                .map(Some)
                .ok_or_else(|| LlmError::Config(ctx(&format!("environment variable `{name}` ({field}) is not set")))),
            None => Ok(None),
        }
    };
    let access = required(&p.access_key_id_env, "access_key_id_env")?;
    let secret = required(&p.secret_access_key_env, "secret_access_key_env")?;
    let session_token = required(&p.session_token_env, "session_token_env")?;
    if api_key.is_some() && session_token.is_some() {
        return Err(LlmError::Config(ctx("`session_token_env` only applies to AWS access keys, not `api_key_env`")));
    }
    let auth = match (api_key, access, secret) {
        (Some(_), Some(_), _) | (Some(_), _, Some(_)) => {
            return Err(LlmError::Config(ctx("use either `api_key_env` or AWS access keys, not both")));
        }
        (Some(key), None, None) => BedrockAuth::ApiKey(key),
        (None, Some(access_key_id), Some(secret_access_key)) => {
            BedrockAuth::SigV4(AwsCredentials { access_key_id, secret_access_key, session_token })
        }
        _ => {
            return Err(LlmError::Config(ctx(
                "needs `api_key_env` (Bedrock API key) or both `access_key_id_env` and `secret_access_key_env`",
            )));
        }
    };
    let mut cfg = BedrockConfig::new(region, auth);
    cfg.endpoint = base_url;
    cfg.headers = headers;
    cfg.provider_name.clone_from(&p.name);
    Ok(Arc::new(BedrockModel::new(cfg)?))
}

#[cfg(all(feature = "http", not(feature = "bedrock")))]
fn bedrock_provider(
    p: &ProviderConfig,
    _base_url: Option<String>,
    _api_key: Option<String>,
    _headers: Vec<(String, String)>,
    _vars: &[(String, String)],
) -> Result<Arc<dyn ChatModel>, LlmError> {
    Err(LlmError::Config(format!("provider `{}`: the `bedrock` feature is disabled in this build", p.name)))
}

/// The error for the first environment variable the entry needs and `vars` lacks:
/// its `api_key_env` (unless optional), `${VAR}` references in `base_url`, `headers`,
/// `query` and `region`, and the Bedrock key variables.
#[cfg(feature = "http")]
fn unset_variable(p: &ProviderConfig, vars: &[(String, String)]) -> Option<(String, LlmError)> {
    let ctx = |what: &str| format!("provider `{}`: {what}", p.name);
    if let Some(var) = p.api_key_env.as_ref().filter(|var| !p.api_key_optional && lookup(vars, var).is_none()) {
        return Some((var.clone(), LlmError::Config(ctx(&format!("environment variable `{var}` is not set")))));
    }
    let references = p.base_url.iter().chain(p.headers.values()).chain(p.query.values()).chain(p.region.iter());
    for text in references {
        if let Err(var) = interpolate(text, vars)
            && !var.ends_with("(unterminated `${`)")
        {
            return Some((var.clone(), missing(&ctx, &var)));
        }
    }
    let key_variables = [
        (&p.access_key_id_env, "access_key_id_env"),
        (&p.secret_access_key_env, "secret_access_key_env"),
        (&p.session_token_env, "session_token_env"),
    ];
    for (name, field) in key_variables {
        if let Some(name) = name.as_ref().filter(|name| lookup(vars, name).is_none()) {
            let error = LlmError::Config(ctx(&format!("environment variable `{name}` ({field}) is not set")));
            return Some((name.clone(), error));
        }
    }
    None
}

/// A provider whose environment variables are not set. It is in the registry so
/// that the file loads, and fails with the reason when a call reaches it.
#[cfg(feature = "http")]
#[derive(Debug)]
struct Unavailable {
    error: String,
}

#[cfg(feature = "http")]
impl ChatModel for Unavailable {
    fn chat(&self, _request: ChatRequest) -> BoxFuture<'_, Result<ChatStream, LlmError>> {
        let error = LlmError::Config(self.error.clone());
        Box::pin(async move { Err(error) })
    }
}

#[cfg(feature = "http")]
fn missing(ctx: &dyn Fn(&str) -> String, var: &str) -> LlmError {
    if var.ends_with("(unterminated `${`)") {
        return LlmError::Config(ctx(&format!("invalid `${{...}}` reference: {var}")));
    }
    LlmError::Config(ctx(&format!("environment variable `{var}` referenced as ${{{var}}} is not set")))
}

fn lookup(vars: &[(String, String)], name: &str) -> Option<String> {
    crate::registry::env_value(vars, name)
}

/// Replace `${VAR}` references. Returns the name of the first missing variable on error.
/// `$$` is a literal `$`.
pub fn interpolate(text: &str, vars: &[(String, String)]) -> Result<String, String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(pos) = rest.find('$') {
        let (before, after) = rest.split_at(pos);
        out.push_str(before);
        let after = &after[1..];
        if let Some(stripped) = after.strip_prefix('$') {
            out.push('$');
            rest = stripped;
        } else if let Some(body) = after.strip_prefix('{') {
            match body.find('}') {
                Some(end) => {
                    let name = &body[..end];
                    let value = lookup(vars, name).ok_or_else(|| name.to_owned())?;
                    out.push_str(&value);
                    rest = &body[end + 1..];
                }
                None => {
                    // An unterminated `${` would otherwise end up literally in a URL or header.
                    return Err(format!("{} (unterminated `${{`)", body.chars().take(40).collect::<String>()));
                }
            }
        } else {
            out.push('$');
            rest = after;
        }
    }
    out.push_str(rest);
    Ok(out)
}

/// A `kind: replay` providers-file entry (see [`crate::replay`]).
#[cfg(feature = "replay")]
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReplayProviderConfig {
    pub name: String,
    /// Always `replay`.
    pub kind: String,
    /// Cassette directory. Relative paths are resolved by the host (the CLI
    /// resolves them against the providers file, see [`ProvidersConfig::resolve_paths`]).
    pub cassettes: std::path::PathBuf,
    /// `replay` (default), `record` or `auto`; `GRAPHRT_REPLAY_MODE` overrides it.
    #[serde(default)]
    pub mode: crate::replay::ReplayMode,
    /// Provider to record from: the name of another provider of this file, or an
    /// inline provider entry whose `name` may be omitted.
    /// Only built when the mode records, so replaying needs no API key.
    #[serde(default)]
    pub upstream: Option<ReplayUpstream>,
    /// Additional provider names resolving to this provider.
    #[serde(default)]
    pub aliases: Vec<String>,
}

/// Where a replay provider records from.
#[cfg(feature = "replay")]
#[derive(Clone, Debug, Deserialize)]
#[serde(untagged)]
pub enum ReplayUpstream {
    /// A provider registered under this name.
    Provider(String),
    /// An inline provider entry (`kind`, `base_url`, `api_key_env`, ...).
    Inline(Box<serde_json::Value>),
}

#[cfg(feature = "replay")]
impl ProvidersConfig {
    /// Resolve relative replay `cassettes` directories against `base` (usually
    /// the directory of the providers file).
    pub fn resolve_paths(&mut self, base: &std::path::Path) {
        for replay in &mut self.replay {
            if replay.cassettes.is_relative() {
                replay.cassettes = base.join(&replay.cassettes);
            }
        }
    }
}

#[cfg(all(feature = "http", feature = "replay"))]
fn build_replay(
    p: &ReplayProviderConfig,
    registry: &ModelRegistry,
    vars: &[(String, String)],
) -> Result<Arc<dyn ChatModel>, LlmError> {
    use crate::replay::{REPLAY_MODE_ENV, ReplayMode, ReplayModel};
    let ctx = |w: &str| LlmError::Config(format!("provider `{}`: {w}", p.name));
    let mode = match lookup(vars, REPLAY_MODE_ENV) {
        Some(text) => ReplayMode::parse(&text).map_err(|e| ctx(&format!("{REPLAY_MODE_ENV}: {e}")))?,
        None => p.mode,
    };
    let upstream = match (&p.upstream, mode.needs_upstream()) {
        (None, _) | (_, false) => None,
        (Some(ReplayUpstream::Provider(name)), true) => Some(registry.get(name).map_err(|e| ctx(&e.to_string()))?),
        (Some(ReplayUpstream::Inline(raw)), true) => {
            let mut raw = (**raw).clone();
            if let serde_json::Value::Object(map) = &mut raw {
                map.entry("name").or_insert_with(|| serde_json::Value::String(format!("{}-upstream", p.name)));
            }
            let cfg: ProviderConfig =
                serde_json::from_value(raw).map_err(|e| ctx(&format!("invalid `upstream`: {e}")))?;
            Some(build_provider(&cfg, vars)?)
        }
    };
    let model = ReplayModel::new(&p.cassettes, mode, upstream).map_err(|e| ctx(&e.to_string()))?;
    Ok(Arc::new(model))
}

/// Applies model-name aliases and default parameters before delegating.
#[cfg(feature = "http")]
#[derive(Debug)]
struct Configured {
    inner: Arc<dyn ChatModel>,
    models: IndexMap<String, String>,
    defaults: DefaultParams,
}

#[cfg(feature = "http")]
impl ChatModel for Configured {
    fn chat(&self, mut request: ChatRequest) -> BoxFuture<'_, Result<ChatStream, LlmError>> {
        if let Some(real) = self.models.get(&request.model) {
            request.model.clone_from(real);
        }
        if request.temperature.is_none() {
            request.temperature = self.defaults.temperature;
        }
        if request.top_p.is_none() {
            request.top_p = self.defaults.top_p;
        }
        if request.max_tokens.is_none() {
            request.max_tokens = self.defaults.max_tokens;
        }
        if request.stop.is_empty() {
            request.stop.clone_from(&self.defaults.stop);
        }
        self.inner.chat(request)
    }

    fn default_max_tokens(&self) -> Option<u32> {
        self.defaults.max_tokens.or_else(|| self.inner.default_max_tokens())
    }

    fn param_dialect(&self) -> Option<crate::params::ParamDialect> {
        self.inner.param_dialect()
    }
}

#[cfg(all(test, feature = "openai"))]
mod credentials_section_tests {
    use super::*;

    #[test]
    fn credentials_section_registers_dynamic_providers() {
        let config = ProvidersConfig::from_value(serde_json::json!({
            "providers": [],
            "credentials": {
                "proxy": {"source": "env", "kind": "openai", "var": "PROXY_TOKEN", "base_url": "https://proxy.example.com/v1"}
            }
        }))
        .unwrap();
        assert_eq!(config.credentials.len(), 1);
        let registry = ModelRegistry::from_config_with_vars(&config, &[]).unwrap();
        assert!(registry.get("proxy").is_ok());

        let typo = ProvidersConfig::from_value(serde_json::json!({"credentials": {"p": {"source": "env", "vr": "X"}}}));
        assert!(typo.is_err());
    }

    #[test]
    fn host_sources_and_name_clashes_are_rejected_in_files() {
        let load = |v: serde_json::Value| ProvidersConfig::from_value(v).unwrap().load(&[]);
        let external = load(serde_json::json!({"credentials": {"openai": {"source": "external"}}}));
        assert!(external.unwrap_err().to_string().contains("host app"));
        let clash = load(serde_json::json!({
            "providers": [{"name": "router", "kind": "openai", "api_key_env": "K", "api_key_optional": true}],
            "credentials": {"router": {"source": "env", "var": "X", "kind": "openai"}}
        }));
        assert!(clash.unwrap_err().to_string().contains("same name"));
    }

    #[cfg(feature = "typesafe")]
    #[test]
    fn typesafe_credentials_build_the_system_one_client() {
        let config = ProvidersConfig::from_value(
            serde_json::json!({"credentials": {"typesafe": {"source": "env", "var": "TYPESAFE_API_KEY"}}}),
        )
        .unwrap();
        let loaded = config.load(&[]).unwrap();
        assert!(loaded.system_one.is_some());
        assert!(loaded.models.get("typesafe").is_err());
    }

    #[test]
    fn unterminated_interpolation_is_an_error() {
        assert!(interpolate("https://x/${HOST", &[]).is_err());
        let config = ProvidersConfig::from_value(serde_json::json!({
            "providers": [{"name": "a", "kind": "openai", "base_url": "https://${HOST/v1", "api_key_optional": true}]
        }))
        .unwrap();
        let err = ModelRegistry::from_config_with_vars(&config, &[]).unwrap_err().to_string();
        assert!(err.contains("unterminated"), "{err}");
    }
}

#[cfg(all(test, feature = "replay", feature = "openai"))]
mod replay_tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing)]

    use super::*;

    fn config(json: serde_json::Value) -> ProvidersConfig {
        ProvidersConfig::from_value(json).unwrap()
    }

    #[test]
    fn replay_entries_build_without_upstream_keys_in_replay_mode() {
        let mut cfg = config(serde_json::json!({"providers": [
            {"name": "openai", "kind": "replay", "cassettes": "tapes",
             "upstream": {"kind": "openai", "api_key_env": "MISSING_KEY"}, "aliases": ["oai"]}
        ]}));
        assert_eq!(cfg.replay.len(), 1);
        assert!(cfg.providers.is_empty());
        cfg.resolve_paths(std::path::Path::new("/base"));
        assert_eq!(cfg.replay[0].cassettes, std::path::PathBuf::from("/base/tapes"));
        // Replay mode never builds the upstream, so its missing key is not an error.
        let registry = cfg.load(&[]).unwrap().models;
        assert!(registry.get("openai").is_ok() && registry.get("oai").is_ok());
        // Recording uses it: the file still loads, and the first call says which variable is unset.
        let vars = vec![("GRAPHRT_REPLAY_MODE".to_owned(), "record".to_owned())];
        let registry = cfg.load(&vars).unwrap().models;
        let request = ChatRequest::new("m", Vec::new());
        let model = registry.get("openai").unwrap();
        let err = model.chat(request);
        let err = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(err)
            .err()
            .map(|e| e.to_string())
            .unwrap_or_default();
        assert!(err.contains("MISSING_KEY"), "{err}");
    }

    #[test]
    fn replay_entries_are_validated() {
        let bad = |json: serde_json::Value| match ProvidersConfig::from_value(json) {
            Err(e) => e.to_string(),
            Ok(cfg) => cfg.load(&[]).unwrap_err().to_string(),
        };
        assert!(bad(serde_json::json!([{"name": "r", "kind": "replay", "casettes": "x"}])).contains("casettes"));
        assert!(
            bad(serde_json::json!([{"name": "r", "kind": "replay", "cassettes": "x", "mode": "auto"}]))
                .contains("upstream")
        );
        assert!(
            bad(serde_json::json!([
                {"name": "real", "kind": "openai", "base_url": "http://x/v1"},
                {"name": "real", "kind": "replay", "cassettes": "x"}
            ]))
            .contains("same name")
        );
        let named = config(serde_json::json!([
            {"name": "real", "kind": "openai", "base_url": "http://x/v1"},
            {"name": "r", "kind": "replay", "cassettes": "x", "mode": "auto", "upstream": "real"}
        ]));
        assert!(named.load(&[]).unwrap().models.get("r").is_ok());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "mock")]
    use crate::types::ChatModel;
    #[cfg(feature = "mock")]
    use std::sync::Arc;

    fn vars() -> Vec<(String, String)> {
        vec![("OR_KEY".into(), "sk-or-secret".into()), ("SITE".into(), "https://example.com".into())]
    }

    #[test]
    fn interpolation() {
        let v = vars();
        assert_eq!(interpolate("${SITE}/x", &v).unwrap(), "https://example.com/x");
        assert_eq!(interpolate("a$$b $x", &v).unwrap(), "a$b $x");
        assert!(interpolate("a ${", &v).is_err(), "an unterminated `${{` is an error, not literal text");
        assert_eq!(interpolate("${NOPE}", &v).unwrap_err(), "NOPE");
    }

    #[test]
    fn parses_wrapped_and_list_forms() {
        let wrapped = ProvidersConfig::from_json(r#"{"providers":[{"name":"a","kind":"openai"}]}"#).unwrap();
        let list = ProvidersConfig::from_json(r#"[{"name":"a","kind":"openai-compatible"}]"#).unwrap();
        assert_eq!(wrapped.providers.len(), 1);
        assert_eq!(list.providers[0].kind, ProviderKind::Openai);
    }

    #[test]
    fn typos_are_reported() {
        let err = ProvidersConfig::from_json(r#"[{"name":"a","kind":"openai","api_key_evn":"X"}]"#).unwrap_err();
        assert!(err.to_string().contains("api_key_evn"), "{err}");
        let err = ProvidersConfig::from_json(r#"{"provider":[]}"#).unwrap_err();
        assert!(err.to_string().contains("provider"), "{err}");
    }

    #[cfg(all(feature = "openai", feature = "anthropic"))]
    #[test]
    fn builds_registry_with_aliases_and_no_secret_leaks() {
        let cfg = ProvidersConfig::from_json(
            r#"{"providers":[
                {"name":"openrouter","kind":"openai","base_url":"https://openrouter.ai/api/v1","api_key_env":"OR_KEY",
                 "headers":{"HTTP-Referer":"${SITE}"},"aliases":["or"],"models":{"fast":"x/y"},"defaults":{"temperature":0.2}},
                {"name":"claude","kind":"anthropic","api_key_env":"OR_KEY"},
                {"name":"local","kind":"openai","base_url":"http://localhost:11434/v1","api_key_env":"NONE","api_key_optional":true}
            ]}"#,
        )
        .unwrap();
        let registry = ModelRegistry::from_config_with_vars(&cfg, &vars()).unwrap();
        assert!(registry.get("openrouter").is_ok());
        assert!(registry.get("or").is_ok());
        assert!(registry.get("claude").is_ok());
        assert!(registry.get("local").is_ok());
        let debug = format!("{registry:?} {:?}", registry.get("openrouter").unwrap());
        assert!(!debug.contains("sk-or-secret"), "{debug}");
    }

    #[cfg(feature = "openai")]
    #[test]
    fn prices_are_read_checked_and_follow_aliases() {
        let cfg = ProvidersConfig::from_json(
            r#"[{"name":"or","kind":"openai","base_url":"http://x/v1","api_key_env":"NONE","api_key_optional":true,
                 "aliases":["router"],"models":{"fast":"x/small"},
                 "prices":{"x/small":{"input_per_million":0.5,"output_per_million":1.5}}}]"#,
        )
        .unwrap();
        let registry = ModelRegistry::from_config_with_vars(&cfg, &vars()).unwrap();
        let price = registry.price("or", "x/small").unwrap();
        assert_eq!((price.input_per_million, price.output_per_million), (0.5, 1.5));
        assert!(registry.price("router", "x/small").is_some(), "a provider alias");
        assert!(registry.price("or", "fast").is_some(), "a model alias of `models`");
        assert!(registry.price("or", "other").is_none());
        let mut merged = ModelRegistry::new();
        merged.merge(registry);
        assert!(merged.price("or", "x/small").is_some(), "merge carries prices");
        let negative = ProvidersConfig::from_json(
            r#"[{"name":"or","kind":"openai","base_url":"http://x/v1","prices":{"m":{"input_per_million":-1,"output_per_million":1}}}]"#,
        )
        .unwrap();
        let error = ModelRegistry::from_config_with_vars(&negative, &vars()).unwrap_err().to_string();
        assert!(error.contains("`or`") && error.contains("`m`"), "{error}");
        let typo = ProvidersConfig::from_json(
            r#"[{"name":"or","kind":"openai","prices":{"m":{"input_per_milion":1,"output_per_million":1}}}]"#,
        );
        assert!(typo.is_err());
    }

    #[cfg(feature = "openai")]
    #[test]
    fn conflicting_aliases_are_rejected() {
        let shadow = ProvidersConfig::from_json(
            r#"[{"name":"a","kind":"openai","base_url":"http://x/v1","aliases":["b"]},
                {"name":"b","kind":"openai","base_url":"http://y/v1"}]"#,
        )
        .unwrap();
        let err = ModelRegistry::from_config_with_vars(&shadow, &[]).unwrap_err().to_string();
        assert!(err.contains("alias `b`"), "{err}");
        let twice = ProvidersConfig::from_json(
            r#"[{"name":"a","kind":"openai","base_url":"http://x/v1","aliases":["fast"]},
                {"name":"c","kind":"openai","base_url":"http://y/v1","aliases":["fast"]}]"#,
        )
        .unwrap();
        let err = ModelRegistry::from_config_with_vars(&twice, &[]).unwrap_err().to_string();
        assert!(err.contains("`fast`") && err.contains("both"), "{err}");
    }

    /// The error a call to `name` fails with.
    #[cfg(feature = "openai")]
    async fn call_error(registry: &ModelRegistry, name: &str) -> String {
        let model = registry.get(name).unwrap();
        let request = ChatRequest::new("m", Vec::new());
        match model.chat(request).await {
            Ok(_) => panic!("provider `{name}` should not answer"),
            Err(error) => error.to_string(),
        }
    }

    #[cfg(feature = "openai")]
    #[tokio::test]
    async fn a_provider_with_a_missing_key_loads_and_fails_when_used_naming_the_variable() {
        let cfg = ProvidersConfig::from_json(
            r#"[{"name":"a","kind":"openai","api_key_env":"MISSING_KEY"},
                {"name":"b","kind":"openai","headers":{"X":"${GONE}"}},
                {"name":"ok","kind":"openai","base_url":"http://127.0.0.1:9/v1","api_key_env":"HAVE"}]"#,
        )
        .unwrap();
        let vars = vec![("HAVE".to_owned(), "k".to_owned())];
        let registry = ModelRegistry::from_config_with_vars(&cfg, &vars).unwrap();
        let err = call_error(&registry, "a").await;
        assert!(err.contains("MISSING_KEY") && err.contains("`a`") && err.contains("not set"), "{err}");
        let err = call_error(&registry, "b").await;
        assert!(err.contains("GONE") && err.contains("`b`"), "{err}");
        // The provider with its variable is built, not the failing stand-in.
        assert!(!call_error(&registry, "ok").await.contains("not set"));
    }

    #[cfg(feature = "openai")]
    #[tokio::test]
    async fn only_the_entrys_own_variable_stands_in_for_its_key() {
        // Another variable being set does not stand in for `MISSING_KEY`.
        let cfg = ProvidersConfig::from_json(r#"[{"name":"a","kind":"openai","api_key_env":"MISSING_KEY"}]"#).unwrap();
        let vars = vec![("HAVE".to_owned(), "k".to_owned())];
        let registry = ModelRegistry::from_config_with_vars(&cfg, &vars).unwrap();
        assert!(call_error(&registry, "a").await.contains("MISSING_KEY"));
    }

    #[cfg(feature = "openai")]
    #[test]
    fn a_misconfigured_entry_still_fails_to_load() {
        // Structure is checked when the file loads, whatever the environment holds.
        let load = |json: &str| {
            ModelRegistry::from_config_with_vars(&ProvidersConfig::from_json(json).unwrap(), &[])
                .unwrap_err()
                .to_string()
        };
        let err = load(r#"[{"name":"a","kind":"openai","api_key_env":"MISSING_KEY","region":"us-east-1"}]"#);
        assert!(err.contains("`region`"), "{err}");
        let err = load(r#"[{"name":" ","kind":"openai","api_key_env":"MISSING_KEY"}]"#);
        assert!(err.contains("name"), "{err}");
    }

    #[cfg(all(feature = "mock", feature = "http"))]
    #[test]
    fn model_aliases_and_defaults_are_applied() {
        use crate::mock::MockModel;
        use crate::types::Message;

        let mock = Arc::new(MockModel::new(vec![MockModel::text("ok")]));
        let configured = Configured {
            inner: Arc::clone(&mock) as Arc<dyn ChatModel>,
            models: IndexMap::from([("fast".to_owned(), "real-model".to_owned())]),
            defaults: DefaultParams { temperature: Some(0.3), max_tokens: Some(50), ..DefaultParams::default() },
        };
        let request = ChatRequest::new("fast", vec![Message::user("hi")]).with_temperature(0.9);
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        let _stream = rt.block_on(configured.chat(request)).unwrap();
        let seen = mock.requests();
        let req = seen.first().unwrap();
        assert_eq!(req.model, "real-model");
        assert_eq!(req.temperature, Some(0.9));
        assert_eq!(req.max_tokens, Some(50));
    }

    #[cfg(all(feature = "mock", feature = "openai"))]
    #[test]
    fn provider_alias_redirects_a_model_to_another_provider() {
        use crate::mock::MockModel;
        // A providers file mapping `openai/gpt-4o-mini` to a local `ollama/qwen2.5:14b`.
        let cfg = ProvidersConfig::from_json(
            r#"[{"name":"ollama","kind":"openai","base_url":"http://localhost:11434/v1",
                 "aliases":["openai"],"models":{"gpt-4o-mini":"qwen2.5:14b"}}]"#,
        )
        .unwrap();
        let overlay = ModelRegistry::from_config_with_vars(&cfg, &[]).unwrap();
        let env_openai: Arc<dyn ChatModel> = Arc::new(MockModel::new(vec![MockModel::text("from env")]));
        let mut registry = ModelRegistry::new().with("openai", Arc::clone(&env_openai));
        registry.merge(overlay);
        let resolved = registry.get("openai").unwrap();
        assert!(!Arc::ptr_eq(&resolved, &env_openai), "the providers file alias must win");
        assert!(format!("{resolved:?}").contains("qwen2.5:14b"), "{resolved:?}");
    }

    #[cfg(all(feature = "gemini", feature = "bedrock"))]
    #[test]
    fn gemini_and_bedrock_entries() {
        let vars: Vec<(String, String)> = [
            ("GKEY", "AIza-secret"),
            ("REGION", "ap-southeast-1"),
            ("AK", "AKID"),
            ("SK", "aws-secret"),
            ("BKEY", "bedrock-key"),
        ]
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect();
        let cfg = ProvidersConfig::from_json(
            r#"[{"name":"g","kind":"gemini","api_key_env":"GKEY"},
                {"name":"vertex","kind":"gemini","api_key_env":"GKEY","auth":"bearer","base_url":"https://x/v1/projects/p/locations/l/publishers/google"},
                {"name":"b","kind":"bedrock","region":"${REGION}","access_key_id_env":"AK","secret_access_key_env":"SK"},
                {"name":"bk","kind":"bedrock","region":"us-east-1","api_key_env":"BKEY"}]"#,
        )
        .unwrap();
        let reg = ModelRegistry::from_config_with_vars(&cfg, &vars).unwrap();
        let debug = format!("{:?} {:?} {:?}", reg.get("g").unwrap(), reg.get("vertex").unwrap(), reg.get("b").unwrap());
        assert!(debug.contains("ap-southeast-1") && debug.contains("Bearer"), "{debug}");
        assert!(!debug.contains("AIza-secret") && !debug.contains("aws-secret"), "{debug}");
        assert!(reg.get("bk").is_ok());

        let bad = |json: &str| {
            let cfg = ProvidersConfig::from_json(json).unwrap();
            ModelRegistry::from_config_with_vars(&cfg, &vars).unwrap_err().to_string()
        };
        assert!(bad(r#"[{"name":"x","kind":"bedrock","region":"us-east-1"}]"#).contains("needs"));
        assert!(
            bad(
                r#"[{"name":"x","kind":"bedrock","region":"us-east-1","api_key_env":"BKEY","access_key_id_env":"AK"}]"#
            )
            .contains("either")
        );
        assert!(bad(r#"[{"name":"x","kind":"gemini","api_key_env":"GKEY","auth":"oauth"}]"#).contains("auth"));
        assert!(bad(r#"[{"name":"x","kind":"openai","base_url":"http://x","region":"us-east-1"}]"#).contains("region"));
        #[cfg(feature = "gemini")]
        {
            let err = bad(r#"[{"name":"x","kind":"gemini","api_key_env":"NOPE","auth":"oauth"}]"#);
            assert!(err.contains("oauth"), "structure is checked with the key unset: {err}");
        }
        // A variable that is not set is an error when the provider is used, not when the file loads.
        let cfg = ProvidersConfig::from_json(
            r#"[{"name":"x","kind":"bedrock","region":"us-east-1","access_key_id_env":"NOPE","secret_access_key_env":"SK"}]"#,
        )
        .unwrap();
        let reg = ModelRegistry::from_config_with_vars(&cfg, &vars).unwrap();
        let model = reg.get("x").unwrap();
        let err = tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(model.chat(ChatRequest::new("m", Vec::new())));
        assert!(err.err().is_some_and(|e| e.to_string().contains("NOPE")));
    }

    #[cfg(feature = "mock")]
    #[test]
    fn merge_replaces_same_named_providers() {
        use crate::mock::MockModel;
        let a: Arc<dyn ChatModel> = Arc::new(MockModel::new(vec![MockModel::text("a")]));
        let b: Arc<dyn ChatModel> = Arc::new(MockModel::new(vec![MockModel::text("b")]));
        let mut base = ModelRegistry::new().with("openai", Arc::clone(&a));
        let mut overlay = ModelRegistry::new().with("openai", Arc::clone(&b));
        overlay.alias("oai", "openai");
        base.merge(overlay);
        assert!(Arc::ptr_eq(&base.get("openai").unwrap(), &b));
        assert!(base.get("oai").is_ok());
    }
}

#[cfg(all(test, feature = "openai"))]
mod guest_tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::registry::Price;

    /// The host of the tests: `openai` from `OPENAI_BASE_URL`, as a server's environment sets it.
    fn host() -> ModelRegistry {
        ModelRegistry::from_vars(&vars()).unwrap()
    }

    fn vars() -> Vec<(String, String)> {
        vec![("OPENAI_API_KEY".into(), "sk-host".into()), ("OPENAI_BASE_URL".into(), "http://host.test/v1".into())]
    }

    fn endpoint(registry: &ModelRegistry, name: &str) -> String {
        format!("{:?}", registry.get(name).unwrap())
    }

    #[test]
    fn a_file_of_prices_only_prices_the_providers_of_the_environment() {
        let config = ProvidersConfig::from_json(
            r#"{"providers":[],"prices":{"openai":{"gpt-test":{"input_per_million":1,"output_per_million":2}},
                "nowhere":{"m":{"input_per_million":1,"output_per_million":1}}}}"#,
        )
        .unwrap();
        let loaded = config.load(&vars()).unwrap();
        assert!(loaded.models.is_empty());
        let mut models = host();
        let unplaced = models.place_prices(loaded.unplaced_prices, true);
        let price = models.price("openai", "gpt-test").unwrap();
        assert_eq!((price.input_per_million, price.output_per_million), (1.0, 2.0));
        assert_eq!(unplaced.len(), 1);
        assert_eq!(unplaced.first().map(|(provider, _, _)| provider.as_str()), Some("nowhere"));
        let bad = ProvidersConfig::from_json(
            r#"{"prices":{"openai":{"m":{"input_per_million":-1,"output_per_million":1}}}}"#,
        );
        assert!(bad.unwrap_err().to_string().contains("`m`"));
    }

    #[test]
    fn a_guest_builds_nothing_and_brings_prices_only() {
        let guest: serde_json::Value = serde_json::from_str(
            r#"{"providers":[
                  {"name":"openai","kind":"openai","base_url":"http://guest.test/v1","api_key_env":"OPENAI_API_KEY",
                   "prices":{"gpt-test":{"input_per_million":1,"output_per_million":1}}},
                  {"name":"router","kind":"openai","base_url":"http://router.test/v1","api_key_env":"OPENAI_API_KEY",
                   "aliases":["openai"],"prices":{"m":{"input_per_million":1,"output_per_million":1}}}],
                "credentials":{"typesafe":{"source":"env","var":"OPENAI_API_KEY","base_url":"https://guest.test"}},
                "prices":{"openai":{"gpt-test":{"input_per_million":3,"output_per_million":3},
                                   "gpt-other":{"input_per_million":2,"output_per_million":2}}}}"#,
        )
        .unwrap();
        let mut models = host();
        let names: Vec<String> = models.names().map(str::to_owned).collect();
        let report = models.place_guest_prices(&guest).unwrap();
        assert_eq!(models.names().map(str::to_owned).collect::<Vec<_>>(), names, "no provider added or replaced");
        let openai = endpoint(&models, "openai");
        assert!(openai.contains("http://host.test/v1") && !openai.contains("guest.test"), "{openai}");
        assert_eq!(report.ignored, ["openai", "router", "typesafe"]);
        assert_eq!(models.price("openai", "gpt-test").map(|p| p.input_per_million), Some(3.0), "top level wins");
        assert!(models.price("openai", "gpt-other").is_some());
        assert_eq!(report.unplaced, [("router".to_owned(), "m".to_owned())]);
    }

    #[test]
    fn a_guest_prices_only_what_the_host_leaves_unpriced_and_never_for_free() {
        let mut models = host();
        models.set_price("openai", "gpt-test", Price::new(5.0, 5.0).unwrap());
        let guest: serde_json::Value = serde_json::from_str(
            r#"{"prices":{"openai":{"gpt-test":{"input_per_million":1,"output_per_million":1},
                                    "gpt-new":{"input_per_million":2,"output_per_million":2},
                                    "gpt-free":{"input_per_million":0,"output_per_million":0}}}}"#,
        )
        .unwrap();
        let report = models.place_guest_prices(&guest).unwrap();
        assert_eq!(
            models.price("openai", "gpt-test").map(|p| p.input_per_million),
            Some(5.0),
            "the host's price stays"
        );
        assert_eq!(models.price("openai", "gpt-new").map(|p| p.input_per_million), Some(2.0));
        assert!(models.price("openai", "gpt-free").is_none());
        assert_eq!(report.too_low, [("openai".to_owned(), "gpt-free".to_owned())]);
    }

    #[test]
    fn a_price_named_by_an_alias_or_a_plugin_name_lands_on_the_provider() {
        let mut models = host();
        models.alias("oai", "openai");
        let guest: serde_json::Value = serde_json::from_str(
            r#"{"prices":{"oai":{"a":{"input_per_million":1,"output_per_million":1}},
                "acme/openai/openai":{"b":{"input_per_million":1,"output_per_million":1}}}}"#,
        )
        .unwrap();
        let report = models.place_guest_prices(&guest).unwrap();
        assert!(report.unplaced.is_empty());
        assert!(models.price("openai", "a").is_some() && models.price("openai", "b").is_some());
    }

    #[cfg(feature = "image-prices")]
    #[test]
    fn an_image_model_is_priced_per_image_and_by_size() {
        let config = ProvidersConfig::from_json(
            r#"{"providers":[],"prices":{"openai":{
                "flat":{"per_image":0.067},
                "sized":{"per_image":{"1024x1024":0.04,"1536x1024":0.06,"default":0.08}},
                "listed":{"per_image":{"1024x1024":0.04}},
                "both":{"input_per_million":5,"output_per_million":40,"per_image":0.1}}}}"#,
        )
        .unwrap();
        let mut models = host();
        assert!(models.place_prices(config.load(&vars()).unwrap().unplaced_prices, true).is_empty());
        let per_image = |model: &str| models.price("openai", model).unwrap().per_image.unwrap();
        assert_eq!(per_image("flat").for_size(Some("1024x1024")), Some(0.067));
        assert_eq!(per_image("flat").for_size(None), Some(0.067));
        let sized = per_image("sized");
        assert_eq!(sized.for_size(Some("1536x1024")), Some(0.06));
        assert_eq!(sized.for_size(Some(" 1024x1024 ")), Some(0.04));
        assert_eq!(sized.for_size(Some("512x512")), Some(0.08));
        assert_eq!(sized.sizes().count(), 2);
        assert_eq!(per_image("listed").for_size(Some("512x512")), None, "no default: no price");
        let both = models.price("openai", "both").unwrap();
        assert_eq!((both.input_per_million, both.per_image.unwrap().for_size(None)), (5.0, Some(0.1)));
        assert!(models.price("openai", "flat").unwrap().per_image.is_some_and(|p| p.default == Some(0.067)));

        for bad in [
            r#"{"per_image":-1}"#,
            r#"{"per_image":"cheap"}"#,
            r#"{"per_image":{"big":1}}"#,
            r#"{"per_image":{"1024x1024":"x"}}"#,
            r#"{"per_image":{"default":1e12}}"#,
            r#"{"per_image":{"1x1":1,"2x2":1,"3x3":1,"4x4":1,"5x5":1,"6x6":1,"7x7":1,"8x8":1,"9x9":1}}"#,
        ] {
            let json = format!(r#"{{"prices":{{"openai":{{"m":{bad}}}}}}}"#);
            assert!(ProvidersConfig::from_json(&json).is_err(), "{bad}");
        }
    }

    #[test]
    fn top_level_prices_are_checked_however_the_config_is_made() {
        let mut config = ProvidersConfig::default();
        let bad = Price { input_per_million: -1.0, ..Price::new(0.0, 1.0).unwrap() };
        config.prices.entry("openai".to_owned()).or_default().insert("m".to_owned(), bad);
        assert!(config.load(&vars()).unwrap_err().to_string().contains("`m`"));
        let negative =
            serde_json::json!({"prices": {"openai": {"m": {"input_per_million": -1, "output_per_million": 1}}}});
        assert!(host().place_guest_prices(&negative).unwrap_err().to_string().contains("`m`"));
        let typo = serde_json::json!({"providers": [{"name": "openai", "prices": {"m": {"input_per_milion": 1}}}]});
        assert!(host().place_guest_prices(&typo).is_err());
    }

    #[test]
    fn a_guest_entry_is_read_for_its_prices_only_whatever_else_it_carries() {
        // A kind this build does not know, and fields of no provider: nothing but the prices is read.
        let guest = serde_json::json!({"providers": [
            {"name": "openai", "kind": "replay", "cassettes": "tapes", "upstream": {"kind": "openai"},
             "models": {"fast": "gpt-test"},
             "prices": {"gpt-test": {"input_per_million": 1, "output_per_million": 1}}},
            {"name": "other", "kind": "a-kind-of-the-future", "unknown": true}],
            "a-key-of-the-future": 1});
        let mut models = host();
        let report = models.place_guest_prices(&guest).unwrap();
        assert_eq!(report.ignored, ["openai", "other"]);
        assert!(models.price("openai", "gpt-test").is_some());
        assert!(models.price("openai", "fast").is_some(), "a model alias of the entry follows its price");
    }
}

#[cfg(all(test, feature = "openai"))]
mod implausible_tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::registry::Price;

    fn price(input: f64, output: f64) -> Price {
        Price::new(input, output).unwrap()
    }

    #[test]
    fn a_guest_price_far_below_the_hosts_own_or_the_floor_is_no_price() {
        let host = [price(0.15, 0.6), price(2.5, 10.0)];
        assert!(implausible_price(&price(0.0, 0.0), &host));
        assert!(implausible_price(&price(0.0001, 0.6), &host), "input below a thousandth of 0.15");
        assert!(implausible_price(&price(0.15, 0.0005), &host), "output below a thousandth of 0.6");
        assert!(!implausible_price(&price(0.00015, 0.0006), &host), "a thousandth exactly is a price");
        // A free output is no price where the host pays for output; a part the host never prices may be 0.
        assert!(implausible_price(&price(0.15, 0.0), &host));
        assert!(!implausible_price(&price(0.02, 0.0), &[price(0.1, 0.0)]));
        // A host of large models only still takes a small one's price.
        assert!(!implausible_price(&price(0.15, 0.6), &[price(150.0, 600.0)]));
        // Nothing to compare with: the floor, each part apart.
        assert!(implausible_price(&price(1e-9, 1e-9), &[]));
        assert!(implausible_price(&price(0.0, 1e-9), &[]));
        assert!(implausible_price(&price(0.0005, 0.002), &[]), "an input below the floor");
        assert!(!implausible_price(&price(0.002, 0.002), &[]));
    }

    #[test]
    fn a_guest_price_too_low_is_left_out_and_said() {
        let vars = vec![("OPENAI_API_KEY".to_owned(), "sk".to_owned())];
        let mut models = ModelRegistry::from_vars(&vars).unwrap();
        models.set_price("openai", "gpt-big", price(2.5, 10.0));
        let guest = serde_json::json!({"prices": {"openai": {
            "gpt-mini": {"input_per_million": 0.15, "output_per_million": 0.6},
            "gpt-cheat": {"input_per_million": 0.000001, "output_per_million": 0.000001}}}});
        let report = models.place_guest_prices(&guest).unwrap();
        assert!(models.price("openai", "gpt-mini").is_some());
        assert!(models.price("openai", "gpt-cheat").is_none());
        assert_eq!(report.too_low, [("openai".to_owned(), "gpt-cheat".to_owned())]);
    }
}
