//! Resolving variables in plugin node configuration.
//!
//! Before a `node.run` request, the host rewrites the node's config:
//!
//! - strings containing `{{#ns.name#}}` placeholders are rendered (a string that is
//!   exactly one placeholder becomes the typed value), and the original template
//!   is kept under `<key>_raw`;
//! - keys ending in `selector` holding a selector get a sibling `<key>_value` with
//!   the selected value (`null` when missing).
//!
//! The same walk collects every referenced selector so the graph can validate
//! references at load time.

#[cfg(feature = "sandbox")]
use std::sync::Arc;

use graphrt_core::pool::{Selector, VariablePool};
use graphrt_core::template::Template;
use graphrt_core::value::Value;

/// Which secrets of a run a plugin receives in plaintext.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum SecretExposure {
    /// None: every secret is masked.
    #[default]
    Masked,
    /// All of them (`permissions.secrets`).
    All,
    /// Those whose name (the last part of the selector, or the key of a tool
    /// call context) is listed (`permissions.secret_names`).
    #[cfg(feature = "sandbox")]
    Named(Arc<[String]>),
}

impl SecretExposure {
    /// What `permissions` ask for, before the host's trust decision.
    pub fn of(permissions: &crate::manifest::Permissions) -> Self {
        if permissions.secrets {
            return Self::All;
        }
        #[cfg(feature = "sandbox")]
        if !permissions.secret_names.is_empty() {
            return Self::Named(permissions.secret_names.clone().into());
        }
        Self::Masked
    }

    /// Whether the secret called `name` is sent in plaintext.
    pub fn allows(&self, name: &str) -> bool {
        #[cfg(not(feature = "sandbox"))]
        let _ = name;
        match self {
            Self::Masked => false,
            Self::All => true,
            #[cfg(feature = "sandbox")]
            Self::Named(names) => names.iter().any(|n| n == name),
        }
    }

    /// Whether any secret may be sent in plaintext.
    pub fn any(&self) -> bool {
        !matches!(self, Self::Masked)
    }
}

impl From<bool> for SecretExposure {
    fn from(expose: bool) -> Self {
        if expose { Self::All } else { Self::Masked }
    }
}

/// Render `config` against `pool`. Secrets are masked unless `expose_secrets`
/// (a `bool`, or a [`SecretExposure`] that names the ones to send).
pub fn render_config(
    config: &serde_json::Map<String, serde_json::Value>,
    pool: &VariablePool,
    expose_secrets: impl Into<SecretExposure>,
) -> serde_json::Value {
    render_with(config, pool, &mut Plain(expose_secrets.into()))
}

/// Every selector referenced by `config`.
pub fn collect_selectors(config: &serde_json::Map<String, serde_json::Value>) -> Vec<Selector> {
    let mut out = Vec::new();
    collect_object(config, &mut out);
    out
}

/// How a value taken from the pool is written into the rendered config.
pub(crate) trait ToJson {
    /// Which secrets text templates render in plaintext.
    fn exposure(&self) -> &SecretExposure;
    fn to_json(&mut self, value: &Value) -> serde_json::Value;
    /// [`Self::to_json`] for the value a placeholder or selector key named `selector` resolved to.
    fn to_json_at(&mut self, value: &Value, _selector: &Selector) -> serde_json::Value {
        self.to_json(value)
    }
}

/// The plain JSON of `value`, with its secrets in plaintext when `exposed`.
pub(crate) fn plain_json(value: &Value, exposed: bool) -> serde_json::Value {
    if exposed { value.to_json_exposed() } else { value.to_json() }
}

/// Text of `template` with the secrets `exposure` allows in plaintext.
fn render_text(template: &Template, pool: &VariablePool, exposure: &SecretExposure) -> String {
    match exposure {
        SecretExposure::Masked => template.render(pool),
        SecretExposure::All => template.render_exposed(pool),
        #[cfg(feature = "sandbox")]
        SecretExposure::Named(_) => {
            let mut out = String::new();
            for part in template.parts() {
                match part {
                    graphrt_core::template::Part::Text(text) => out.push_str(text),
                    graphrt_core::template::Part::Var(selector) => {
                        if let Some(value) = pool.get(selector) {
                            let text = if exposure.allows(selector.name()) {
                                value.to_text_exposed()
                            } else {
                                value.to_text()
                            };
                            out.push_str(&text);
                        }
                    }
                }
            }
            out
        }
    }
}

/// Values as their plain JSON, secrets masked unless exposed.
struct Plain(SecretExposure);

impl ToJson for Plain {
    fn exposure(&self) -> &SecretExposure {
        &self.0
    }

    fn to_json(&mut self, value: &Value) -> serde_json::Value {
        plain_json(value, self.0 == SecretExposure::All)
    }

    fn to_json_at(&mut self, value: &Value, selector: &Selector) -> serde_json::Value {
        plain_json(value, self.0.allows(selector.name()))
    }
}

/// [`render_config`] with the conversion of pool values chosen by the caller.
pub(crate) fn render_with(
    config: &serde_json::Map<String, serde_json::Value>,
    pool: &VariablePool,
    convert: &mut impl ToJson,
) -> serde_json::Value {
    serde_json::Value::Object(render_object(config, pool, convert))
}

fn render_object(
    map: &serde_json::Map<String, serde_json::Value>,
    pool: &VariablePool,
    convert: &mut impl ToJson,
) -> serde_json::Map<String, serde_json::Value> {
    let mut out = serde_json::Map::with_capacity(map.len());
    for (key, value) in map {
        out.insert(key.clone(), render_value(value, pool, convert));
    }
    // Siblings are added after the walk so they never overwrite user keys.
    for (key, value) in map {
        if let serde_json::Value::String(s) = value
            && has_placeholder(s)
        {
            let raw_key = format!("{key}_raw");
            if !out.contains_key(&raw_key) {
                out.insert(raw_key, value.clone());
            }
        }
        if key.ends_with("selector")
            && let Some(selector) = as_selector(value)
        {
            let value_key = format!("{key}_value");
            if !out.contains_key(&value_key) {
                let resolved =
                    pool.get(&selector).map(|v| convert.to_json_at(&v, &selector)).unwrap_or(serde_json::Value::Null);
                out.insert(value_key, resolved);
            }
        }
    }
    out
}

fn render_value(value: &serde_json::Value, pool: &VariablePool, convert: &mut impl ToJson) -> serde_json::Value {
    match value {
        serde_json::Value::String(s) if has_placeholder(s) => {
            let template = Template::parse(s);
            if template.is_static() {
                return value.clone();
            }
            match template.parts() {
                [graphrt_core::template::Part::Var(selector)] => convert.to_json_at(&template.resolve(pool), selector),
                _ => serde_json::Value::String(render_text(&template, pool, convert.exposure())),
            }
        }
        serde_json::Value::Object(map) => serde_json::Value::Object(render_object(map, pool, convert)),
        serde_json::Value::Array(items) => {
            serde_json::Value::Array(items.iter().map(|v| render_value(v, pool, convert)).collect())
        }
        other => other.clone(),
    }
}

fn collect_object(map: &serde_json::Map<String, serde_json::Value>, out: &mut Vec<Selector>) {
    for (key, value) in map {
        if key.ends_with("selector")
            && let Some(selector) = as_selector(value)
        {
            out.push(selector);
            continue;
        }
        collect_value(value, out);
    }
}

fn collect_value(value: &serde_json::Value, out: &mut Vec<Selector>) {
    match value {
        serde_json::Value::String(s) if has_placeholder(s) => {
            out.extend(Template::parse(s).selectors().cloned());
        }
        serde_json::Value::Object(map) => collect_object(map, out),
        serde_json::Value::Array(items) => items.iter().for_each(|v| collect_value(v, out)),
        _ => {}
    }
}

fn has_placeholder(s: &str) -> bool {
    s.contains("{{#")
}

/// `["node","var",...]` or `"node.var"` (no whitespace).
fn as_selector(value: &serde_json::Value) -> Option<Selector> {
    match value {
        serde_json::Value::Array(items) => {
            let parts: Option<Vec<&str>> = items.iter().map(serde_json::Value::as_str).collect();
            parts.filter(|p| p.len() >= 2).and_then(|p| Selector::new(p).ok())
        }
        serde_json::Value::String(s) if !s.chars().any(char::is_whitespace) && s.contains('.') => {
            Selector::parse(s).ok()
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    fn pool() -> VariablePool {
        let mut p = VariablePool::new();
        p.insert("start", "name", Value::from("Ada"));
        p.insert("start", "n", Value::Int(3));
        p.insert("env", "KEY", Value::Secret(Arc::from("s3cret")));
        p
    }

    fn cfg(v: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
        v.as_object().cloned().unwrap()
    }

    #[test]
    fn renders_templates_and_selectors() {
        let c = cfg(serde_json::json!({
            "greeting": "hi {{#start.name#}}",
            "count": "{{#start.n#}}",
            "plain": "no vars",
            "value_selector": ["start", "name"],
            "nested": [{"query_selector": "start.n"}],
            "missing_selector": ["start", "nope"]
        }));
        let out = render_config(&c, &pool(), false);
        assert_eq!(out["greeting"], "hi Ada");
        assert_eq!(out["greeting_raw"], "hi {{#start.name#}}");
        assert_eq!(out["count"], 3);
        assert_eq!(out["plain"], "no vars");
        assert!(out.get("plain_raw").is_none());
        assert_eq!(out["value_selector_value"], "Ada");
        assert_eq!(out["nested"][0]["query_selector_value"], 3);
        assert_eq!(out["missing_selector_value"], serde_json::Value::Null);
    }

    #[test]
    fn masks_secrets_unless_exposed() {
        let c = cfg(serde_json::json!({"key": "{{#env.KEY#}}", "auth": "Bearer {{#env.KEY#}}"}));
        let masked = render_config(&c, &pool(), false);
        assert_eq!(masked["key"], "******");
        assert!(!masked.to_string().contains("s3cret"));
        let exposed = render_config(&c, &pool(), true);
        assert_eq!(exposed["auth"], "Bearer s3cret");
    }

    #[test]
    fn collects_references() {
        let c = cfg(serde_json::json!({
            "a": "{{#start.name#}} and {{#sys.query#}}",
            "variable_selector": ["start", "n"],
            "list": [{"x": "{{#llm.text#}}"}],
            "title": "not.a.selector"
        }));
        let sels: Vec<String> = collect_selectors(&c).iter().map(ToString::to_string).collect();
        assert_eq!(sels, ["start.name", "sys.query", "start.n", "llm.text"]);
    }

    #[test]
    fn user_keys_win_over_siblings() {
        let c = cfg(serde_json::json!({"value_selector": ["start", "name"], "value_selector_value": "mine"}));
        assert_eq!(render_config(&c, &pool(), false)["value_selector_value"], "mine");
    }

    #[cfg(feature = "sandbox")]
    fn two_secrets() -> VariablePool {
        let mut p = pool();
        p.insert("env", "OTHER", Value::Secret(Arc::from("other-secret")));
        p
    }

    #[cfg(feature = "sandbox")]
    #[test]
    fn named_secrets_reach_the_plugin_and_the_rest_stay_masked() {
        let c = cfg(serde_json::json!({
            "typed": "{{#env.KEY#}}",
            "other": "{{#env.OTHER#}}",
            "text": "a={{#env.KEY#}} b={{#env.OTHER#}}",
            "key_selector": ["env", "KEY"],
            "other_selector": ["env", "OTHER"],
        }));
        let named = SecretExposure::Named(vec!["KEY".to_owned()].into());
        let out = render_config(&c, &two_secrets(), named);
        assert_eq!(out["typed"], "s3cret");
        assert_eq!(out["other"], "******");
        assert_eq!(out["text"], "a=s3cret b=******");
        assert_eq!(out["key_selector_value"], "s3cret");
        assert_eq!(out["other_selector_value"], "******");
        let all = render_config(&c, &two_secrets(), true);
        assert_eq!((all["typed"].as_str(), all["other"].as_str()), (Some("s3cret"), Some("other-secret")));
        let none = render_config(&c, &two_secrets(), SecretExposure::Masked);
        assert_eq!(none["text"], "a=****** b=******");
    }

    #[cfg(feature = "sandbox")]
    #[test]
    fn exposure_follows_the_manifest() {
        use crate::manifest::Permissions;
        let named = Permissions { secret_names: vec!["KEY".into()], ..Permissions::default() };
        assert!(SecretExposure::of(&named).allows("KEY"));
        assert!(!SecretExposure::of(&named).allows("OTHER"));
        assert!(SecretExposure::of(&Permissions { secrets: true, ..Permissions::default() }).allows("ANY"));
        assert!(!SecretExposure::of(&Permissions::default()).any());
    }
}
