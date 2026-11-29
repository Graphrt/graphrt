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
pub const CREDENTIAL_PREFIXES: &[&str] = &[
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
    "GH_",
    "GITLAB_",
    "CI_",
    "ACTIONS_",
    "SSH_",
    "LANGSMITH_",
    "BRAINTRUST_",
    "OPIK_",
    "PHOENIX_",
    "MLFLOW_",
    "HF_",
    "MISTRAL_",
    "GROQ_",
    "OPENROUTER_",
    "CLOUDFLARE_",
];

/// Whole names of credentials of the host.
pub const CREDENTIAL_NAMES: &[&str] = &[
    "HOME",
    "PATH",
    "USER",
    "KUBECONFIG",
    "NPM_TOKEN",
    "CARGO_REGISTRY_TOKEN",
    "DATABASE_URL",
    "PGPASSWORD",
    "SUPABASE_JWT_SECRET",
];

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
    match value.trim().to_ascii_lowercase().as_str() {
        "off" | "false" | "0" | "no" => true,
        "" | "on" | "true" | "1" | "yes" => false,
        other => {
            eprintln!("warning: {BUNDLE_PRICES_VAR}={other:?} is neither on nor off: bundle prices are not used");
            true
        }
    }
}

/// The variable that names credentials bundles may read all the same,
/// comma-separated (a direct deploy names its secrets there).
pub const BUNDLE_ENV_CREDENTIALS_VAR: &str = "GRAPHRT_BUNDLE_ENV_CREDENTIALS";

/// The names bundles may read: `flags`, then `$GRAPHRT_BUNDLE_ENV` of the env
/// file, else of the process.
pub fn allowed(flags: &[String], env_file: &[(String, String)]) -> Vec<String> {
    listed(flags, env_file, BUNDLE_ENV_VAR)
}

/// The credentials bundles may read all the same: `flags`, then
/// `$GRAPHRT_BUNDLE_ENV_CREDENTIALS` of the env file, else of the process.
pub fn allowed_credentials(flags: &[String], env_file: &[(String, String)]) -> Vec<String> {
    listed(flags, env_file, BUNDLE_ENV_CREDENTIALS_VAR)
}

fn listed(flags: &[String], env_file: &[(String, String)], variable: &str) -> Vec<String> {
    let listed = env_file
        .iter()
        .rev()
        .find(|(name, _)| name == variable)
        .map(|(_, value)| value.clone())
        .or_else(|| std::env::var(variable).ok())
        .unwrap_or_default();
    // A flag may name several, as the variable does: `--bundle-env A,B`.
    let mut names: Vec<String> = Vec::new();
    for name in flags.iter().flat_map(|flag| flag.split(',')).chain(listed.split(',')) {
        let name = name.trim();
        if !name.is_empty() && !names.iter().any(|known| known == name) {
            names.push(name.to_owned());
        }
    }
    names
}

/// What the host gives a bundle's workflow of the env it declares.
#[derive(Debug, Default)]
pub struct BundleEnv {
    /// The values given.
    pub env: IndexMap<String, Value>,
    /// What a run needs and is refused (declared without a default).
    pub refused: Option<Arc<RefusedEnv>>,
    /// What the host should know: refused names and how to give them,
    /// credentials given, names given but not set. Names come from the bundle:
    /// quoted (`{:?}`), so they cannot rewrite a log line.
    pub warnings: Vec<String>,
}

/// The env of a bundle's workflow `graph` (named `name`): the values of the
/// declared variables the host allows, what it refuses, and the warnings.
pub fn describe(name: &str, graph: &Graph, options: &ServiceOptions) -> BundleEnv {
    let vars = options.all_vars();
    let host_reads = host_credentials(options);
    let mut out = BundleEnv::default();
    let mut needed = Vec::new();
    let mut credentials = Vec::new();
    for decl in &graph.workflow().env {
        let variable = &decl.name;
        let named = options.bundle_env.contains(variable);
        let credential = is_credential(variable, &host_reads);
        let as_credential = options.bundle_env_credentials.contains(variable);
        if named && (!credential || as_credential) {
            if credential {
                credentials.push(variable.clone());
            }
            match vars.iter().rev().find(|(key, _)| key == variable) {
                Some((_, value)) => {
                    out.env.insert(variable.clone(), Value::from(value.as_str()));
                }
                None => out.warnings.push(format!(
                    "bundle {name:?} may read env {variable:?}, which is not set on this host{}",
                    if decl.value.is_none() { ": its runs go without it" } else { ": its default is used" }
                )),
            }
            continue;
        }
        if decl.value.is_none() {
            needed.push(variable.clone());
        }
        out.warnings.push(if credential && named {
            format!(
                "bundle {name:?} declares env {variable:?}, a credential of the host: not given \
                 (--bundle-env-allow-credential {variable} gives it too)"
            )
        } else if credential {
            format!(
                "bundle {name:?} declares env {variable:?}, a credential of the host: not given \
                 (--bundle-env {variable} --bundle-env-allow-credential {variable}, or deploy --secret {variable})"
            )
        } else {
            format!(
                "bundle {name:?} declares env {variable:?}: not given (--bundle-env {variable}, \
                 {BUNDLE_ENV_VAR}={variable}, or deploy --secret {variable})"
            )
        });
    }
    if !credentials.is_empty() {
        out.warnings.push(format!(
            "bundle {name:?} reads the host's credentials {credentials:?} (--bundle-env-allow-credential): it can send them anywhere"
        ));
    }
    out.refused = (!needed.is_empty()).then(|| {
        Arc::new(RefusedEnv {
            names: needed,
            hint: "a server gives a bundle env with --bundle-env NAME (a credential of the host also needs \
                   --bundle-env-allow-credential NAME), a direct deploy with --secret NAME"
                .to_owned(),
        })
    });
    out
}

/// [`describe`], with its warnings printed: the env and what is refused.
pub fn resolve(
    name: &str,
    graph: &Graph,
    options: &ServiceOptions,
) -> (IndexMap<String, Value>, Option<Arc<RefusedEnv>>) {
    let described = describe(name, graph, options);
    for warning in &described.warnings {
        eprintln!("warning: {warning}");
    }
    (described.env, described.refused)
}

/// Whether `name` is a credential or a setting of the host: by its prefix or
/// whole name, or a variable the host's own providers file or knowledge config
/// reads (`host_reads`).
pub fn is_credential(name: &str, host_reads: &[String]) -> bool {
    CREDENTIAL_PREFIXES.iter().any(|prefix| name.starts_with(prefix))
        || CREDENTIAL_NAMES.contains(&name)
        || host_reads.iter().any(|read| read == name)
}

/// The variables the host's own config files read: its providers file,
/// knowledge config and MCP servers file (`*_env` fields, `var` of a
/// credentials entry, `env` and `pass_env` of a server, `${VAR}` references).
/// A file that cannot be read is said: its names count as unknown.
fn host_credentials(options: &ServiceOptions) -> Vec<String> {
    let mut names = Vec::new();
    for path in [&options.providers, &options.knowledge, &options.mcp_config].into_iter().flatten() {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) => {
                eprintln!("warning: cannot read `{}` for the credentials it names: {error}", path.display());
                continue;
            }
        };
        match crate::setup::parse_structured(&text, "host config") {
            Ok(value) => collect_env_names(&value, &mut names),
            Err(error) => eprintln!("warning: `{}`: {error}: the credentials it names are not known", path.display()),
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
                // An MCP server's own environment: the names it is given.
                if key == "env"
                    && let Some(env) = value.as_object()
                {
                    names.extend(env.keys().cloned());
                }
                if key == "pass_env"
                    && let Some(list) = value.as_array()
                {
                    names.extend(list.iter().filter_map(serde_json::Value::as_str).map(str::to_owned));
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

    #[cfg(any(feature = "deploy-fly", feature = "deploy-cloud-run", feature = "deploy-aws"))]
    #[test]
    fn deploys_and_the_direct_deploy_crate_name_the_same_variables() {
        assert_eq!(BUNDLE_ENV_VAR, graphrt_provider_api::direct::BUNDLE_ENV_VAR);
        assert_eq!(BUNDLE_ENV_CREDENTIALS_VAR, graphrt_provider_api::direct::BUNDLE_ENV_CREDENTIALS_VAR);
        let file = vec![(BUNDLE_ENV_CREDENTIALS_VAR.to_owned(), "GITHUB_TOKEN,TELEGRAM_BOT_TOKEN".to_owned())];
        assert_eq!(allowed_credentials(&[], &file), ["GITHUB_TOKEN", "TELEGRAM_BOT_TOKEN"]);
    }

    #[test]
    fn the_allowed_names_come_from_flags_and_the_variable() {
        let file = vec![(BUNDLE_ENV_VAR.to_owned(), " SUPABASE_URL, SUPABASE_KEY ,".to_owned())];
        assert_eq!(allowed(&["STRIPE_PUBLIC".to_owned()], &file), ["STRIPE_PUBLIC", "SUPABASE_URL", "SUPABASE_KEY"]);
        // A flag names several as the variable does, each once.
        assert_eq!(allowed(&["A,B".to_owned(), "A".to_owned()], &[]), ["A", "B"]);
    }
}
