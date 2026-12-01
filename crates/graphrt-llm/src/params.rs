//! Which provider parameters a fallback model gets.
//!
//! The parameters every provider knows (`temperature`, `top_p`, `max_tokens`,
//! `stop`, structured output) are fields of [`ChatRequest`] and each provider
//! translates them to its own names. Everything else of a node's
//! `completion_params` is in [`ChatRequest::extra`] and sent as is, which is
//! right for the provider it was written for, but a fallback of another API may
//! refuse it (Bedrock merges unknown keys into `additionalModelRequestFields`,
//! and Claude rejects `presence_penalty` there), and the failover would fail.
//!
//! So when a call fails over to a model of another [`ParamDialect`],
//! [`for_fallback`] keeps of `extra` only what that API has an equivalent for,
//! under its own name ([`EQUIVALENTS`]), and drops the rest with a warning
//! naming the parameter (never its value). The primary model and fallbacks of
//! the same API (OpenAI to Azure OpenAI, for example) get `extra` unchanged, as
//! does any model whose dialect is not known (custom [`crate::ChatModel`]s).

use serde_json::{Map, Value as Json};

use crate::types::ChatRequest;

/// The request API of a provider, which decides the names and the meaning of
/// its provider-specific parameters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ParamDialect {
    /// OpenAI chat completions and compatible servers (Azure OpenAI, Ollama, vLLM, ...).
    OpenAi,
    /// The Anthropic Messages API.
    Anthropic,
    /// The Gemini API (`generationConfig`).
    Gemini,
    /// The AWS Bedrock Converse API (`additionalModelRequestFields`).
    Bedrock,
}

impl ParamDialect {
    /// A short name for messages.
    pub fn as_str(self) -> &'static str {
        match self {
            ParamDialect::OpenAi => "OpenAI",
            ParamDialect::Anthropic => "Anthropic",
            ParamDialect::Gemini => "Gemini",
            ParamDialect::Bedrock => "Bedrock",
        }
    }
}

/// One parameter with the same meaning in several APIs: its name in each
/// (`None` where the API has no equivalent).
struct Equivalent {
    openai: Option<&'static str>,
    anthropic: Option<&'static str>,
    gemini: Option<&'static str>,
    /// Bedrock passes it to the model in `additionalModelRequestFields`, so it
    /// is only known to be accepted by the model family in `bedrock_models`.
    bedrock: Option<&'static str>,
    /// A substring of the Bedrock model ids that accept the parameter.
    bedrock_models: &'static str,
}

impl Equivalent {
    fn name(&self, dialect: ParamDialect) -> Option<&'static str> {
        match dialect {
            ParamDialect::OpenAi => self.openai,
            ParamDialect::Anthropic => self.anthropic,
            ParamDialect::Gemini => self.gemini,
            ParamDialect::Bedrock => self.bedrock,
        }
    }
}

/// Model ids of Claude on Bedrock (`anthropic.claude-...`, or an inference
/// profile such as `us.anthropic.claude-...`).
const BEDROCK_CLAUDE: &str = "anthropic.";

/// Provider-specific parameters with an equivalent in another API. Any other
/// `extra` key (OpenAI `presence_penalty`, `frequency_penalty`, `logit_bias`,
/// `logprobs`, `user`, `reasoning_effort`, Gemini `thinkingConfig`, Bedrock
/// `guardrailConfig`, ...) belongs to its own API only.
///
/// The penalties are left out on purpose although Gemini spells them too: not
/// every Gemini model accepts them, and a fallback must not fail on them.
const EQUIVALENTS: &[Equivalent] = &[
    Equivalent {
        openai: None,
        anthropic: Some("top_k"),
        gemini: Some("topK"),
        bedrock: Some("top_k"),
        bedrock_models: BEDROCK_CLAUDE,
    },
    Equivalent {
        openai: None,
        anthropic: Some("thinking"),
        gemini: None,
        bedrock: Some("thinking"),
        bedrock_models: BEDROCK_CLAUDE,
    },
    Equivalent { openai: Some("seed"), anthropic: None, gemini: Some("seed"), bedrock: None, bedrock_models: "" },
];

/// `extra` of a request made for a model of dialect `from`, adapted for the
/// fallback `to` (model `model`). Returns the adapted parameters and the
/// warnings for the ones dropped. Unchanged when both dialects are the same or
/// either is not known.
pub(crate) fn for_fallback(
    extra: &Map<String, Json>,
    from: Option<ParamDialect>,
    to: Option<ParamDialect>,
    provider: &str,
    model: &str,
) -> (Map<String, Json>, Vec<String>) {
    let (Some(from), Some(to)) = (from, to) else {
        return (extra.clone(), Vec::new());
    };
    if from == to {
        return (extra.clone(), Vec::new());
    }
    let mut kept = Map::new();
    let mut warnings = Vec::new();
    for (key, value) in extra {
        let target = EQUIVALENTS.iter().find(|e| e.name(from) == Some(key.as_str())).and_then(|e| {
            let accepted = to != ParamDialect::Bedrock || model.to_ascii_lowercase().contains(e.bedrock_models);
            e.name(to).filter(|_| accepted)
        });
        match target {
            Some(name) => {
                kept.insert(name.to_owned(), value.clone());
            }
            None => warnings.push(format!(
                "fallback {provider}/{model}: completion parameter `{key}` was not sent, {} has no equivalent for this model",
                to.as_str()
            )),
        }
    }
    (kept, warnings)
}

/// `request` adapted for a fallback, see [`for_fallback`].
pub(crate) fn adapt_request(
    request: &mut ChatRequest,
    from: Option<ParamDialect>,
    to: Option<ParamDialect>,
    provider: &str,
    model: &str,
) -> Vec<String> {
    if request.extra.is_empty() {
        return Vec::new();
    }
    let (extra, warnings) = for_fallback(&request.extra, from, to, provider, model);
    request.extra = extra;
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn extra(value: Json) -> Map<String, Json> {
        match value {
            Json::Object(map) => map,
            _ => Map::new(),
        }
    }

    #[test]
    fn same_dialect_or_unknown_dialect_keeps_everything() {
        let params = extra(json!({"presence_penalty": 0.5, "logit_bias": {"1": 2}}));
        for (from, to) in [
            (Some(ParamDialect::OpenAi), Some(ParamDialect::OpenAi)),
            (None, Some(ParamDialect::Bedrock)),
            (Some(ParamDialect::OpenAi), None),
        ] {
            let (kept, warnings) = for_fallback(&params, from, to, "p", "m");
            assert_eq!(kept, params);
            assert!(warnings.is_empty());
        }
    }

    #[test]
    fn openai_only_parameters_are_dropped_for_other_apis_naming_only_the_key() {
        let params = extra(json!({
            "presence_penalty": 0.5, "frequency_penalty": 0.25, "logit_bias": {"50256": -100}, "seed": 7
        }));
        let (kept, warnings) = for_fallback(
            &params,
            Some(ParamDialect::OpenAi),
            Some(ParamDialect::Bedrock),
            "bedrock",
            "us.anthropic.claude-haiku-4-5-20251001-v1:0",
        );
        assert!(kept.is_empty(), "{kept:?}");
        assert_eq!(warnings.len(), 4);
        assert!(warnings[0].contains("`presence_penalty`") && warnings[0].contains("Bedrock"), "{warnings:?}");
        assert!(warnings.iter().all(|w| !w.contains("-100") && !w.contains("0.5")), "{warnings:?}");

        let (kept, warnings) =
            for_fallback(&params, Some(ParamDialect::OpenAi), Some(ParamDialect::Gemini), "gemini", "gemini-2.5-flash");
        assert_eq!(kept, extra(json!({"seed": 7})));
        assert_eq!(warnings.len(), 3);
    }

    #[test]
    fn equivalents_are_renamed_and_claude_only_fields_need_a_claude_model_on_bedrock() {
        let params = extra(json!({"top_k": 5, "thinking": {"type": "enabled", "budget_tokens": 1024}}));
        let (kept, _) =
            for_fallback(&params, Some(ParamDialect::Anthropic), Some(ParamDialect::Gemini), "g", "gemini-2.5-flash");
        assert_eq!(kept, extra(json!({"topK": 5})));

        let (kept, warnings) = for_fallback(
            &params,
            Some(ParamDialect::Anthropic),
            Some(ParamDialect::Bedrock),
            "b",
            "anthropic.claude-sonnet-4-5",
        );
        assert_eq!(kept, params);
        assert!(warnings.is_empty());

        let (kept, warnings) = for_fallback(
            &params,
            Some(ParamDialect::Anthropic),
            Some(ParamDialect::Bedrock),
            "b",
            "amazon.nova-lite-v1:0",
        );
        assert!(kept.is_empty());
        assert_eq!(warnings.len(), 2);

        let gemini = extra(json!({"topK": 3, "thinkingConfig": {"thinkingBudget": 0}}));
        let (kept, warnings) =
            for_fallback(&gemini, Some(ParamDialect::Gemini), Some(ParamDialect::Anthropic), "a", "claude-haiku-4-5");
        assert_eq!(kept, extra(json!({"top_k": 3})));
        assert!(warnings[0].contains("`thinkingConfig`"), "{warnings:?}");
    }
}
