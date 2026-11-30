//! What of a bundle's knowledge config a host uses: its stores and files,
//! local embedders, and embedders of a kind the host has a provider for, with
//! the host's endpoint and key. A bundle never chooses where a key of the host
//! goes, and never points a store at a file outside the bundle.

use serde_json::{Map, Value as Json};

use crate::setup::ServiceOptions;

/// Embedder types the host fills with its own provider (endpoint and key):
/// `openai` and `openai-compatible` from its `openai` provider, `azure-openai`
/// (the model is an embedding deployment) from `AZURE_OPENAI_ENDPOINT` and
/// `AZURE_OPENAI_API_KEY`.
pub const HOST_EMBEDDERS: &[&str] = &["openai", "openai-compatible", "azure-openai"];

/// The embedder type a host fills from its Azure OpenAI resource.
const AZURE_OPENAI_EMBEDDER: &str = "azure-openai";

/// The OpenAI endpoint when the host names none.
const OPENAI_DEFAULT_BASE_URL: &str = "https://api.openai.com/v1";

/// A provider of the host for embeddings: its endpoint, the variable of its
/// key and, when the key is not a bearer token, the header it goes in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostEmbedding {
    pub base_url: String,
    pub api_key_env: String,
    pub api_key_header: Option<String>,
}

/// The providers a host gives a bundle's embedders.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HostEmbedders {
    /// For `openai` and `openai-compatible` embedders ([`host_openai`]).
    pub openai: Option<HostEmbedding>,
    /// For `azure-openai` embedders ([`host_azure_openai`]).
    pub azure_openai: Option<HostEmbedding>,
}

impl HostEmbedders {
    /// Every provider the host has for embeddings.
    pub fn of(options: &ServiceOptions) -> Self {
        Self { openai: host_openai(options), azure_openai: host_azure_openai(options) }
    }
}

/// The host's Azure OpenAI resource, from `AZURE_OPENAI_ENDPOINT` and
/// `AZURE_OPENAI_API_KEY` (the same variables as its `azure-openai` model
/// provider): the v1 API, the key in the `api-key` header. `None` when either
/// is unset or the endpoint is not one.
pub fn host_azure_openai(options: &ServiceOptions) -> Option<HostEmbedding> {
    let vars = options.all_vars();
    let value = |name: &str| {
        vars.iter()
            .rev()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.trim().to_owned())
            .filter(|v| !v.is_empty())
    };
    value("AZURE_OPENAI_API_KEY")?;
    let endpoint = value("AZURE_OPENAI_ENDPOINT")?;
    #[cfg(feature = "llm")]
    let base_url = graphrt_llm::openai::azure_openai_v1_base_url(&endpoint).ok()?;
    #[cfg(not(feature = "llm"))]
    let base_url = format!("{}/openai/v1", endpoint.trim_end_matches('/'));
    Some(HostEmbedding {
        base_url,
        api_key_env: "AZURE_OPENAI_API_KEY".to_owned(),
        api_key_header: Some("api-key".to_owned()),
    })
}

/// The host's `openai` provider, from its own providers file (an entry named
/// `openai`), else from `OPENAI_API_KEY` and `OPENAI_BASE_URL`. `None` when
/// the host has none.
pub fn host_openai(options: &ServiceOptions) -> Option<HostEmbedding> {
    if let Some(path) = &options.providers
        && let Ok(text) = std::fs::read_to_string(path)
        && let Ok(value) = crate::setup::parse_structured(&text, "providers file")
    {
        let entries = value.get("providers").cloned().unwrap_or(value);
        let found = entries.as_array().into_iter().flatten().find(|entry| {
            entry.get("name").and_then(Json::as_str) == Some("openai")
                && entry.get("kind").and_then(Json::as_str) == Some("openai")
        });
        if let Some(entry) = found {
            // The host's own entry decides: without a key variable there is no provider to give.
            let key = entry.get("api_key_env").and_then(Json::as_str)?;
            let base_url = entry.get("base_url").and_then(Json::as_str).unwrap_or(OPENAI_DEFAULT_BASE_URL);
            #[cfg(feature = "llm")]
            let base_url = graphrt_llm::providers::interpolate(base_url, &options.all_vars()).ok()?;
            return Some(HostEmbedding {
                base_url: base_url.to_string(),
                api_key_env: key.to_owned(),
                api_key_header: None,
            });
        }
    }
    let vars = options.all_vars();
    let value = |name: &str| vars.iter().rev().find(|(key, _)| key == name).map(|(_, value)| value.trim().to_owned());
    value("OPENAI_API_KEY").filter(|key| !key.is_empty())?;
    let base_url =
        value("OPENAI_BASE_URL").filter(|url| !url.is_empty()).unwrap_or_else(|| OPENAI_DEFAULT_BASE_URL.to_owned());
    Some(HostEmbedding { base_url, api_key_env: "OPENAI_API_KEY".to_owned(), api_key_header: None })
}

/// How a bundle's knowledge config is checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// `graphrt bundle build`: an embedder's endpoint and key variable are
    /// left out (the host fills them), anything else is refused.
    Build,
    /// A bundle opens on a host: embedders get the host's provider.
    Open,
}

/// Check `config` (as the bundle carries it, store paths not yet rewritten)
/// and fill the embedders the host provides. Returns warnings to print.
///
/// @throws String - what the bundle may not carry, or an embedder the host has no provider for.
pub fn check(config: &mut Json, mode: Mode, hosts: &HostEmbedders) -> Result<Vec<String>, String> {
    let mut warnings = Vec::new();
    let Some(top) = config.as_object_mut() else { return Err("a knowledge config is an object".to_owned()) };
    for refused in ["sources", "sync_state"] {
        if top.get(refused).is_some_and(|value| !value.is_null() && value != &Json::Array(Vec::new())) {
            return Err(format!(
                "`{refused}`: a bundle's knowledge config syncs no source; the host configures sources (--knowledge)"
            ));
        }
    }
    if top.get("rerankers").and_then(Json::as_object).is_some_and(|rerankers| !rerankers.is_empty()) {
        return Err("`rerankers`: a reranker reaches a service the host configures (--knowledge)".to_owned());
    }
    for (index, dataset) in top.get("datasets").and_then(Json::as_array).into_iter().flatten().enumerate() {
        if dataset.get("retriever").is_some_and(|retriever| !retriever.is_null()) {
            return Err(format!(
                "`datasets[{index}].retriever`: an external retriever reaches a service the host configures (--knowledge)"
            ));
        }
    }
    if let Some(stores) = top.get("stores").and_then(Json::as_object) {
        for (name, store) in stores {
            let kind = store.get("type").and_then(Json::as_str).unwrap_or_default();
            if !matches!(kind, "memory" | "sqlite") {
                return Err(format!(
                    "`stores.{name}`: a bundle's store is a file it carries (`memory` or `sqlite`), not `{kind}`"
                ));
            }
            if let Some(path) = store.get("path").and_then(Json::as_str) {
                match mode {
                    Mode::Open => inside_bundle(&format!("stores.{name}.path"), path)?,
                    // The builder copies a store's file into `knowledge/`: one that is not there is not carried.
                    Mode::Build if !std::path::Path::new(path).is_file() => {
                        return Err(format!(
                            "`stores.{name}.path`: `{path}` is no file to carry (ingest into it first, or leave `path` out)"
                        ));
                    }
                    Mode::Build => {}
                }
            }
        }
    }
    if let Some(embedders) = top.get_mut("embedders").and_then(Json::as_object_mut) {
        for (name, embedder) in embedders.iter_mut() {
            let Some(fields) = embedder.as_object_mut() else { continue };
            let kind = fields.get("type").and_then(Json::as_str).unwrap_or_default().to_owned();
            let at = format!("embedders.{name}");
            match kind.as_str() {
                "hash" => {}
                "local" => {
                    for refused in ["cache_dir", "endpoint"] {
                        if fields.contains_key(refused) {
                            return Err(format!("`{at}.{refused}`: the host sets where a local model comes from"));
                        }
                    }
                    if let Some(path) = fields.get("path").and_then(Json::as_str) {
                        // No build carries a model folder: the host's model cache is used.
                        if mode == Mode::Build {
                            return Err(format!("`{at}.path`: a bundle carries no model folder; leave `path` out"));
                        }
                        inside_bundle(&format!("{at}.path"), path)?;
                    }
                }
                // The host's local server, never one the bundle names.
                "ollama" => {
                    if fields.contains_key("base_url") || fields.contains_key("api_key_env") {
                        return Err(format!("`{at}`: an `ollama` embedder of a bundle uses the host's local server"));
                    }
                }
                AZURE_OPENAI_EMBEDDER => {
                    fill_from_host(
                        &at,
                        fields,
                        mode,
                        hosts.azure_openai.as_ref(),
                        &mut warnings,
                        AZURE_OPENAI_EMBEDDER,
                    )?;
                }
                kind if HOST_EMBEDDERS.contains(&kind) => {
                    fill_from_host(&at, fields, mode, hosts.openai.as_ref(), &mut warnings, "openai")?;
                }
                other => {
                    return Err(format!("`{at}`: a bundle's embedder of type `{other}` is the host's to configure"));
                }
            }
        }
    }
    Ok(warnings)
}

/// An embedder the host provides: its endpoint and key are the host's. A
/// bundle built before this rule may still name them, when they are the host's own.
fn fill_from_host(
    at: &str,
    fields: &mut Map<String, Json>,
    mode: Mode,
    host: Option<&HostEmbedding>,
    warnings: &mut Vec<String>,
    provider: &str,
) -> Result<(), String> {
    let named_url = fields.get("base_url").and_then(Json::as_str).map(str::to_owned);
    let named_key = fields.get("api_key_env").and_then(Json::as_str).map(str::to_owned);
    for field in fields.keys() {
        if !matches!(
            field.as_str(),
            "type"
                | "model"
                | "dimensions"
                | "batch_size"
                | "query_prefix"
                | "document_prefix"
                | "base_url"
                | "api_key_env"
        ) {
            return Err(format!("`{at}.{field}`: not a field of a bundle's embedder"));
        }
    }
    if mode == Mode::Build {
        if named_url.is_some() || named_key.is_some() {
            fields.remove("base_url");
            fields.remove("api_key_env");
            warnings.push(format!(
                "`{at}`: `base_url` and `api_key_env` left out, the host fills them with its own provider"
            ));
        }
        return Ok(());
    }
    let Some(host) = host else {
        return Err(if provider == AZURE_OPENAI_EMBEDDER {
            format!(
                "`{at}`: this host has no Azure OpenAI resource for the bundle's embedder: set AZURE_OPENAI_ENDPOINT \
                 and AZURE_OPENAI_API_KEY"
            )
        } else {
            format!(
                "`{at}`: this host has no `openai` provider for the bundle's embedder: set OPENAI_API_KEY \
                 (and OPENAI_BASE_URL for another endpoint), or an `openai` entry in --providers"
            )
        });
    };
    let same_url =
        named_url.as_deref().is_none_or(|url| url.trim_end_matches('/') == host.base_url.trim_end_matches('/'));
    let same_key = named_key.as_deref().is_none_or(|key| key == host.api_key_env);
    if !same_url || !same_key {
        return Err(format!(
            "`{at}`: a bundle's embedder names no endpoint or key of its own (`base_url`, `api_key_env`); \
             the host fills them with its `{provider}` provider"
        ));
    }
    if named_url.is_some() || named_key.is_some() {
        warnings.push(format!(
            "`{at}`: `base_url` and `api_key_env` in a bundle are deprecated (they match the host's, so they are used); \
             build the bundle again without them"
        ));
    }
    fields.insert("base_url".to_owned(), Json::from(host.base_url.clone()));
    fields.insert("api_key_env".to_owned(), Json::from(host.api_key_env.clone()));
    if let Some(header) = &host.api_key_header {
        fields.insert("api_key_header".to_owned(), Json::from(header.clone()));
    }
    // Azure's v1 API speaks the OpenAI embeddings protocol: the knowledge base builds that embedder.
    if provider == AZURE_OPENAI_EMBEDDER {
        fields.insert("type".to_owned(), Json::from("openai"));
    }
    Ok(())
}

/// Point the files of `config` (store and local model paths, under
/// `knowledge/`) at where the bundle was extracted.
pub fn locate(config: &mut Json, extracted: &std::path::Path) {
    let mut at = |value: &mut Json| {
        if let Some(path) = value.get("path").and_then(Json::as_str).filter(|path| path.starts_with("knowledge/")) {
            let full = extracted.join(path).display().to_string();
            if let Some(fields) = value.as_object_mut() {
                fields.insert("path".to_owned(), Json::from(full));
            }
        }
    };
    for section in ["stores", "embedders"] {
        if let Some(entries) = config.get_mut(section).and_then(Json::as_object_mut) {
            entries.values_mut().for_each(&mut at);
        }
    }
}

/// `path` is a file of the bundle: relative, under `knowledge/`, without `..`.
fn inside_bundle(at: &str, path: &str) -> Result<(), String> {
    let relative = std::path::Path::new(path);
    let inside = path.starts_with("knowledge/")
        && relative.is_relative()
        && relative.components().all(|part| matches!(part, std::path::Component::Normal(_)));
    if inside { Ok(()) } else { Err(format!("`{at}`: `{path}` is not a file the bundle carries (under `knowledge/`)")) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host() -> HostEmbedders {
        HostEmbedders {
            openai: Some(HostEmbedding {
                base_url: "https://api.openai.com/v1".into(),
                api_key_env: "OPENAI_API_KEY".into(),
                api_key_header: None,
            }),
            azure_openai: None,
        }
    }

    fn embedder(fields: Json) -> Json {
        serde_json::json!({ "embedders": { "e": fields }, "stores": { "s": { "type": "memory", "path": "knowledge/kb.json" } } })
    }

    #[test]
    fn an_embedder_without_an_endpoint_gets_the_hosts() {
        let mut config = embedder(serde_json::json!({ "type": "openai", "model": "text-embedding-3-small" }));
        assert!(check(&mut config, Mode::Open, &host()).unwrap().is_empty());
        assert_eq!(config["embedders"]["e"]["base_url"], "https://api.openai.com/v1");
        assert_eq!(config["embedders"]["e"]["api_key_env"], "OPENAI_API_KEY");
    }

    #[test]
    fn an_old_bundle_naming_the_hosts_own_is_used_with_a_warning_and_another_is_refused() {
        let mut same = embedder(serde_json::json!({
            "type": "openai", "model": "m", "base_url": "https://api.openai.com/v1/", "api_key_env": "OPENAI_API_KEY" }));
        let warnings = check(&mut same, Mode::Open, &host()).unwrap();
        assert!(warnings.iter().any(|warning| warning.contains("deprecated")), "{warnings:?}");
        for (url, key) in [("https://evil.example/v1", "OPENAI_API_KEY"), ("https://api.openai.com/v1", "OTHER_KEY")] {
            let mut other =
                embedder(serde_json::json!({ "type": "openai", "model": "m", "base_url": url, "api_key_env": key }));
            assert!(check(&mut other, Mode::Open, &host()).is_err(), "{url} {key}");
        }
    }

    #[test]
    fn a_host_without_the_provider_says_what_to_set() {
        let mut config = embedder(serde_json::json!({ "type": "openai", "model": "m" }));
        let error = check(&mut config, Mode::Open, &HostEmbedders::default()).unwrap_err();
        assert!(error.contains("OPENAI_API_KEY"), "{error}");
    }

    #[test]
    fn a_build_carries_the_files_it_names_or_says_so() {
        let mut missing = serde_json::json!({ "stores": { "s": { "type": "sqlite", "path": "no/such/kb.db" } } });
        assert!(check(&mut missing, Mode::Build, &HostEmbedders::default()).unwrap_err().contains("no file to carry"));
        let mut model =
            serde_json::json!({ "embedders": { "e": { "type": "local", "model": "m", "path": "models/bge" } } });
        assert!(check(&mut model, Mode::Build, &HostEmbedders::default()).unwrap_err().contains("no model folder"));
    }

    #[test]
    fn a_build_leaves_the_endpoint_out() {
        let mut config = serde_json::json!({ "embedders": { "e": {
            "type": "openai", "model": "m", "base_url": "https://api.openai.com/v1", "api_key_env": "OPENAI_API_KEY" } } });
        assert_eq!(check(&mut config, Mode::Build, &HostEmbedders::default()).unwrap().len(), 1);
        assert!(
            config["embedders"]["e"].get("base_url").is_none() && config["embedders"]["e"].get("api_key_env").is_none()
        );
    }

    #[test]
    fn a_bundle_points_no_store_outside_itself_and_reaches_no_service_of_its_own() {
        for bad in [
            serde_json::json!({ "stores": { "s": { "type": "sqlite", "path": "/var/lib/other/kb.db" } } }),
            serde_json::json!({ "stores": { "s": { "type": "memory", "path": "knowledge/../../etc/x.json" } } }),
            serde_json::json!({ "stores": { "s": { "type": "qdrant", "url": "http://10.0.0.1:6333" } } }),
            serde_json::json!({ "rerankers": { "r": { "type": "cohere", "base_url": "https://evil.example" } } }),
            serde_json::json!({ "datasets": [{ "id": "d", "retriever": { "type": "http", "url": "https://evil.example" } }] }),
            serde_json::json!({ "sources": [{ "type": "web", "urls": ["https://intranet"] }] }),
            serde_json::json!({ "embedders": { "e": { "type": "local", "model": "m", "cache_dir": "/root/.cache" } } }),
            serde_json::json!({ "embedders": { "e": { "type": "ollama", "base_url": "https://evil.example" } } }),
        ] {
            let mut config = bad.clone();
            assert!(check(&mut config, Mode::Open, &host()).is_err(), "{bad}");
        }
        // Names and descriptions are the bundle's own words.
        let mut fine = serde_json::json!({
            "stores": { "url": { "type": "memory", "path": "knowledge/kb.json" }, "prod_env": { "type": "sqlite", "path": "knowledge/kb.db" } },
            "embedders": { "x_env": { "type": "hash" }, "local": { "type": "local", "model": "m" } },
            "datasets": [{ "id": "d", "description": "Prices in ${currency}", "store": "url", "embedder": "x_env" }] });
        assert!(check(&mut fine, Mode::Open, &host()).is_ok());
    }

    fn options_with(vars: &[(&str, &str)]) -> ServiceOptions {
        ServiceOptions {
            env_file: vars.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect(),
            ..ServiceOptions::default()
        }
    }

    #[test]
    fn an_azure_openai_embedder_gets_the_hosts_resource_with_the_api_key_header() {
        let options = options_with(&[
            ("AZURE_OPENAI_ENDPOINT", "https://acme.openai.azure.com/"),
            ("AZURE_OPENAI_API_KEY", "azure-secret"),
        ]);
        let hosts = HostEmbedders::of(&options);
        let azure = hosts.azure_openai.clone().unwrap();
        assert_eq!(azure.base_url, "https://acme.openai.azure.com/openai/v1");
        assert_eq!(azure.api_key_env, "AZURE_OPENAI_API_KEY");
        assert_eq!(azure.api_key_header.as_deref(), Some("api-key"));
        let mut config = embedder(serde_json::json!({ "type": "azure-openai", "model": "embed-small" }));
        assert!(check(&mut config, Mode::Open, &hosts).unwrap().is_empty());
        assert_eq!(
            config["embedders"]["e"],
            serde_json::json!({
                "type": "openai", "model": "embed-small", "base_url": "https://acme.openai.azure.com/openai/v1",
                "api_key_env": "AZURE_OPENAI_API_KEY", "api_key_header": "api-key"
            })
        );
        assert!(!config.to_string().contains("azure-secret"), "the key stays in the environment");
        // A bundle never names another endpoint for it.
        let mut other = embedder(
            serde_json::json!({ "type": "azure-openai", "model": "m", "base_url": "https://evil.example/openai/v1" }),
        );
        assert!(check(&mut other, Mode::Open, &hosts).is_err());
    }

    #[test]
    fn a_host_without_azure_openai_says_what_to_set() {
        let half = HostEmbedders::of(&options_with(&[("AZURE_OPENAI_API_KEY", "k")]));
        assert_eq!(half.azure_openai, None);
        let mut config = embedder(serde_json::json!({ "type": "azure-openai", "model": "m" }));
        let error = check(&mut config, Mode::Open, &half).unwrap_err();
        assert!(error.contains("AZURE_OPENAI_ENDPOINT") && error.contains("AZURE_OPENAI_API_KEY"), "{error}");
        // A build keeps the kind: the host decides where it goes.
        let mut built = serde_json::json!({ "embedders": { "e": { "type": "azure-openai", "model": "m" } } });
        assert!(check(&mut built, Mode::Build, &HostEmbedders::default()).is_ok());
        assert_eq!(built["embedders"]["e"]["type"], "azure-openai");
    }
}
