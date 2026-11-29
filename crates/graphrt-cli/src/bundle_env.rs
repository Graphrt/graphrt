//! The env a bundle's workflows get: none unless the host allows it by name.
//!
//! A workflow file on the host is the host's own, and reads any variable it
//! declares. A bundle is foreign code: a variable it declares gets its value
//! only when the host names it (`--bundle-env NAME`, `$GRAPHRT_BUNDLE_ENV`, or
//! a secret a direct deploy set, which the deploy names there). A credential of
//! the host (a model key, a cloud credential, `GRAPHRT_*`, a channel token, a
//! variable the host's providers file or knowledge config reads) is refused
//! even then, unless the host also passes `--bundle-env-allow-credential NAME`.
//! A refused variable is left out, the host says so at start, and a run that
//! needs it (declared without a default) fails at its start with `env_refused`.

use std::sync::Arc;

use graphrt_core::engine::RefusedEnv;
use graphrt_core::graph::Graph;
use graphrt_core::value::Value;
use indexmap::IndexMap;

use crate::setup::ServiceOptions;

/// The variable that lists the env bundles may read, comma-separated.
pub const BUNDLE_ENV_VAR: &str = "GRAPHRT_BUNDLE_ENV";

/// Prefixes of variables that hold credentials or settings of the host.
const CREDENTIAL_PREFIXES: &[&str] = &[
    "GRAPHRT_",
    "AWS_",
    "GOOGLE_",
    "GCP_",
    "GCLOUD_",
    "AZURE_",
    "FLY_",
    "OPENAI_",
    "ANTHROPIC_",
    "GEMINI_",
    "BEDROCK_",
    "TYPESAFE_",
    "OLLAMA_",
    "COHERE_",
    "QDRANT_",
    "LANGFUSE_",
    "OTEL_",
    "TELEGRAM_",
    "SLACK_",
    "WHATSAPP_",
    "TEAMS_",
    "MICROSOFT_",
    "KUBERNETES_",
    "DOCKER_",
    "GITHUB_",
    "SSH_",
];

/// Whole names of credentials of the host.
const CREDENTIAL_NAMES: &[&str] = &["HOME", "PATH", "USER", "KUBECONFIG", "NPM_TOKEN", "CARGO_REGISTRY_TOKEN"];

/// The variable that turns bundle prices off (`off`, `false`, `0` or `no`).
pub const BUNDLE_PRICES_VAR: &str = "GRAPHRT_BUNDLE_PRICES";

/// Whether `$GRAPHRT_BUNDLE_PRICES` (of the env file, else of the process) refuses bundle prices.
pub fn prices_refused(env_file: &[(String, String)]) -> bool {
    let value = env_file
        .iter()
        .rev()
        .find(|(name, _)| name == BUNDLE_PRICES_VAR)
        .map(|(_, value)| value.clone())
        .or_else(|| std::env::var(BUNDLE_PRICES_VAR).ok())
        .unwrap_or_default();
    matches!(value.trim().to_ascii_lowercase().as_str(), "off" | "false" | "0" | "no")
}

/// The names bundles may read: `flags`, then `$GRAPHRT_BUNDLE_ENV` of the env
/// file, else of the process.
pub fn allowed(flags: &[String], env_file: &[(String, String)]) -> Vec<String> {
    let listed = env_file
        .iter()
        .rev()
        .find(|(name, _)| name == BUNDLE_ENV_VAR)
        .map(|(_, value)| value.clone())
        .or_else(|| std::env::var(BUNDLE_ENV_VAR).ok())
        .unwrap_or_default();
    let mut names: Vec<String> = flags.iter().map(|name| name.trim().to_owned()).collect();
    names.extend(listed.split(',').map(|name| name.trim().to_owned()));
    names.retain(|name| !name.is_empty());
    names.dedup();
    names
}

/// The env of a bundle's workflow `graph` (named `name`): the values of the
/// declared variables the host allows, and what it refuses.
pub fn resolve(
    name: &str,
    graph: &Graph,
    options: &ServiceOptions,
) -> (IndexMap<String, Value>, Option<Arc<RefusedEnv>>) {
    let vars = options.all_vars();
    let host_reads = host_credentials(options);
    let mut env = IndexMap::new();
    let mut needed = Vec::new();
    let mut refused = Vec::new();
    let mut credentials = Vec::new();
    for decl in &graph.workflow().env {
        let named = options.bundle_env.contains(&decl.name);
        let credential = is_credential(&decl.name, &host_reads);
        let given = named && (!credential || options.bundle_env_credentials.contains(&decl.name));
        if given {
            if credential {
                credentials.push(decl.name.clone());
            }
            if let Some((_, value)) = vars.iter().rev().find(|(key, _)| *key == decl.name) {
                env.insert(decl.name.clone(), Value::from(value.as_str()));
            }
            continue;
        }
        refused.push((decl.name.clone(), credential));
        if decl.value.is_none() {
            needed.push(decl.name.clone());
        }
    }
    if !credentials.is_empty() {
        eprintln!(
            "warning: bundle `{name}` reads the host's credentials {} (--bundle-env-allow-credential): it can send them anywhere",
            credentials.join(", ")
        );
    }
    for (variable, credential) in &refused {
        if *credential {
            eprintln!(
                "warning: bundle `{name}` declares env `{variable}`, a credential of the host: not given \
                 (--bundle-env {variable} --bundle-env-allow-credential {variable} gives it)"
            );
        } else {
            eprintln!(
                "warning: bundle `{name}` declares env `{variable}`: not given (--bundle-env {variable} or \
                 {BUNDLE_ENV_VAR}={variable} gives it)"
            );
        }
    }
    let refused = (!needed.is_empty()).then(|| {
        Arc::new(RefusedEnv {
            names: needed,
            hint: "the server gives a bundle env with --bundle-env NAME (a credential of the host also needs \
                   --bundle-env-allow-credential NAME)"
                .to_owned(),
        })
    });
    (env, refused)
}

/// Whether `name` is a credential or a setting of the host: by its prefix or
/// whole name, or a variable the host's own providers file or knowledge config
/// reads (`host_reads`).
pub fn is_credential(name: &str, host_reads: &[String]) -> bool {
    CREDENTIAL_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
        || CREDENTIAL_NAMES.contains(&name)
        || host_reads.iter().any(|read| read == name)
}

/// The variables the host's providers file and knowledge config read
/// (`*_env` fields, `var` of a credentials entry, `${VAR}` references).
fn host_credentials(options: &ServiceOptions) -> Vec<String> {
    let mut names = Vec::new();
    for path in [&options.providers, &options.knowledge].into_iter().flatten() {
        let Ok(text) = std::fs::read_to_string(path) else { continue };
        if let Ok(value) = crate::setup::parse_structured(&text, "host config") {
            collect_env_names(&value, &mut names);
        }
        collect_references(&text, &mut names);
    }
    names
}

fn collect_env_names(value: &serde_json::Value, names: &mut Vec<String>) {
    match value {
        serde_json::Value::Object(fields) => {
            for (key, value) in fields {
                if let (true, Some(name)) = (key.ends_with("_env") || key == "var", value.as_str()) {
                    names.push(name.to_owned());
                }
                collect_env_names(value, names);
            }
        }
        serde_json::Value::Array(items) => items.iter().for_each(|item| collect_env_names(item, names)),
        _ => {}
    }
}

/// `${VAR}` references in `text`.
fn collect_references(text: &str, names: &mut Vec<String>) {
    let mut rest = text;
    while let Some(start) = rest.find("${") {
        let after = rest.get(start + 2..).unwrap_or_default();
        let Some(end) = after.find('}') else { break };
        if let Some(name) = after.get(..end) {
            names.push(name.to_owned());
        }
        rest = after.get(end..).unwrap_or_default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_of_the_host_are_known_by_prefix_name_channel_and_config() {
        let reads = vec!["DB_PASSWORD".to_owned()];
        for name in ["OPENAI_API_KEY", "AWS_SECRET_ACCESS_KEY", "GRAPHRT_API_KEY", "TELEGRAM_BOT_TOKEN", "DB_PASSWORD"]
        {
            assert!(is_credential(name, &reads), "{name}");
        }
        assert!(!is_credential("SUPABASE_URL", &reads));
    }

    #[test]
    fn host_configs_name_the_variables_they_read() {
        let mut names = Vec::new();
        collect_env_names(
            &serde_json::json!({"providers": [{"api_key_env": "OR_KEY"}], "credentials": {"x": {"var": "TOKEN_A"}}}),
            &mut names,
        );
        collect_references("headers: { X: \"${SITE_TOKEN}\" }", &mut names);
        assert_eq!(names, ["OR_KEY", "TOKEN_A", "SITE_TOKEN"]);
    }

    #[test]
    fn the_allowed_names_come_from_flags_and_the_variable() {
        let file = vec![(BUNDLE_ENV_VAR.to_owned(), " SUPABASE_URL, SUPABASE_KEY ,".to_owned())];
        assert_eq!(allowed(&["STRIPE_PUBLIC".to_owned()], &file), ["STRIPE_PUBLIC", "SUPABASE_URL", "SUPABASE_KEY"]);
    }
}
