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
    let mut warnings = Vec::new();
    if !request.extra.is_empty() {
        let (extra, dropped) = for_fallback(&request.extra, from, to, provider, model);
        request.extra = extra;
        warnings = dropped;
    }
    // `effort` is a field every provider reads, but Gemini and Bedrock refuse it.
    if request.effort.is_some() && matches!(to, Some(ParamDialect::Gemini | ParamDialect::Bedrock)) {
        request.effort = None;
        warnings.push(format!(
            "fallback {provider}/{model}: completion parameter `effort` was not sent, {} has no equivalent for this model",
            to.map_or("", ParamDialect::as_str)
        ));
    }
    warnings
}

/// Whether the Claude model `model` (an Anthropic API id such as
/// `claude-haiku-4-5`, or a Bedrock id such as
/// `us.anthropic.claude-sonnet-4-6`) refuses `temperature` and `top_p` in one
/// request: Claude 4.1 and later ("`temperature` and `top_p` cannot both be
/// specified for this model"). Earlier models (`claude-sonnet-4-20250514`,
/// `claude-3-5-sonnet-...`) take both, and so does any other model.
#[cfg(any(feature = "anthropic", feature = "bedrock"))]
fn takes_temperature_or_top_p(model: &str) -> bool {
    let lowered = model.to_ascii_lowercase();
    let Some((_, rest)) = lowered.split_once("claude-") else {
        return false;
    };
    let mut parts = rest.split(|c: char| !c.is_ascii_alphanumeric());
    let family = parts.next().unwrap_or_default();
    if family.is_empty() || !family.bytes().all(|b| b.is_ascii_alphabetic()) {
        return false;
    }
    let version = |part: Option<&str>| part.filter(|p| p.len() <= 2).and_then(|p| p.parse::<u32>().ok());
    match (version(parts.next()), version(parts.next())) {
        (Some(major), _) if major > 4 => true,
        (Some(4), Some(minor)) => minor >= 1,
        _ => false,
    }
}

/// For a Claude model that takes `temperature` or `top_p` but not both
/// ([`takes_temperature_or_top_p`]): when a request sets both, `top_p` is
/// left out (the temperature is the setting nodes and providers files use
/// most). Returns the warning naming it, never its value.
#[cfg(any(feature = "anthropic", feature = "bedrock"))]
pub(crate) fn fit_claude_sampling(request: &mut ChatRequest) -> Option<String> {
    if request.temperature.is_none() || request.top_p.is_none() || !takes_temperature_or_top_p(&request.model) {
        return None;
    }
    request.top_p = None;
    Some(format!(
        "completion parameter `top_p` was not sent: {} takes `temperature` or `top_p`, not both",
        request.model
    ))
}

/// `stream` with a [`crate::ChatDelta::Warning`] in front when there is one.
#[cfg(any(feature = "anthropic", feature = "bedrock"))]
pub(crate) fn with_warning(stream: crate::ChatStream, warning: Option<String>) -> crate::ChatStream {
    match warning {
        None => stream,
        Some(warning) => {
            let head = futures::stream::iter([Ok(crate::ChatDelta::Warning(warning))]);
            Box::pin(futures::StreamExt::chain(head, stream))
        }
    }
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

    #[cfg(any(feature = "anthropic", feature = "bedrock"))]
    #[test]
    fn claude_4_1_and_later_take_temperature_or_top_p() {
        for model in [
            "claude-haiku-4-5",
            "claude-haiku-4-5-20251001",
            "claude-sonnet-4-6",
            "claude-opus-4-1-20250805",
            "claude-opus-4-5",
            "claude-fable-5-2",
            "us.anthropic.claude-haiku-4-5-20251001-v1:0",
            "global.anthropic.claude-sonnet-4-6",
            "anthropic.claude-opus-4-1-20250805-v1:0",
            "claude-haiku-4-5@20251001",
        ] {
            assert!(takes_temperature_or_top_p(model), "{model}");
        }
        for model in [
            "claude-sonnet-4-20250514",
            "claude-opus-4-20250514",
            "us.anthropic.claude-sonnet-4-20250514-v1:0",
            "claude-3-5-sonnet-20241022",
            "anthropic.claude-3-haiku-20240307-v1:0",
            "claude-3-7-sonnet-latest",
            "amazon.nova-lite-v1:0",
            "gpt-4o-mini",
            "arn:aws:bedrock:us-east-1:123:application-inference-profile/abc",
        ] {
            assert!(!takes_temperature_or_top_p(model), "{model}");
        }
    }

    #[cfg(any(feature = "anthropic", feature = "bedrock"))]
    #[test]
    fn only_top_p_is_dropped_and_only_when_both_are_set() {
        let mut both = ChatRequest::new("claude-haiku-4-5", Vec::new());
        both.temperature = Some(0.3);
        both.top_p = Some(0.9);
        let warning = fit_claude_sampling(&mut both).unwrap();
        assert_eq!((both.temperature, both.top_p), (Some(0.3), None));
        assert!(warning.contains("`top_p`") && !warning.contains("0.9"), "{warning}");

        let mut top_p_only = ChatRequest::new("claude-haiku-4-5", Vec::new());
        top_p_only.top_p = Some(0.9);
        assert!(fit_claude_sampling(&mut top_p_only).is_none());
        assert_eq!(top_p_only.top_p, Some(0.9));

        let mut older = ChatRequest::new("claude-sonnet-4-20250514", Vec::new());
        older.temperature = Some(0.3);
        older.top_p = Some(0.9);
        assert!(fit_claude_sampling(&mut older).is_none());
        assert_eq!(older.top_p, Some(0.9));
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

    #[test]
    fn effort_reaches_openai_and_anthropic_fallbacks_only() {
        let base = ChatRequest::new("m", Vec::new()).with_effort("high");
        for (to, kept) in [
            (ParamDialect::OpenAi, true),
            (ParamDialect::Anthropic, true),
            (ParamDialect::Gemini, false),
            (ParamDialect::Bedrock, false),
        ] {
            let mut request = base.clone();
            let warnings = adapt_request(&mut request, Some(ParamDialect::Anthropic), Some(to), "p", "x");
            assert_eq!(request.effort.is_some(), kept, "{to:?}");
            assert_eq!(warnings.iter().any(|w| w.contains("`effort`")), !kept, "{to:?}: {warnings:?}");
        }
    }
}
