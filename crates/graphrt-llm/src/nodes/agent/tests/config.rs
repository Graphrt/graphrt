//! Configuration of the node: validation, builds without a feature, the inputs.

use super::*;
use crate::nodes::agent::AgentConfig;
use crate::nodes::agent::tools::unique_name;

#[cfg(feature = "context")]
#[test]
fn a_wrong_context_window_is_a_configuration_error() {
    let config = json!({"model": {"provider": "openai", "name": "gpt"}, "context_window": {"max_token": 5}});
    let error = AgentNode::from_doc(&NodeDoc::new("agent", "agent", config)).unwrap_err();
    assert!(error.to_string().contains("unknown field `max_token`"), "{error}");
}

#[cfg(not(feature = "context"))]
#[test]
fn context_window_needs_the_feature() {
    let doc = |window: Json| {
        let config = json!({"model": {"provider": "openai", "name": "gpt"}, "context_window": window});
        AgentNode::from_doc(&NodeDoc::new("agent", "agent", config))
    };
    assert!(doc(json!("off")).is_ok());
    assert!(doc(json!(false)).is_ok());
    for asked in [json!("auto"), json!("summarize"), json!({"max_tokens": 5}), json!(true)] {
        let error = doc(asked).unwrap_err();
        assert!(error.to_string().contains("cargo feature `context`"), "{error}");
    }
}

#[test]
fn inputs_cover_templates_and_memory() {
    let node = agent(json!({"query": "{{#start.q#}}", "instruction": "{{#env.persona#}}", "memory": {}}));
    let inputs: Vec<String> = node.inputs().iter().map(ToString::to_string).collect();
    for expected in ["start.q", "env.persona", "sys.history", "sys.query"] {
        assert!(inputs.iter().any(|i| i == expected), "missing {expected} in {inputs:?}");
    }
}

#[tokio::test]
async fn unknown_provider_is_fatal() {
    let s = setup(vec![]);
    let err = agent(json!({"tools": ["nope/x"]})).run(ctx(&s)).await.unwrap_err();
    assert!(!err.retryable);
    assert_eq!(err.kind, "tool_not_found");
}

#[cfg(not(feature = "learning"))]
#[test]
fn learning_without_learning_support_is_a_configuration_error() {
    let doc = NodeDoc::new("a", "agent", json!({"model": {"provider": "p", "name": "m"}, "learning": {"agent": "x"}}));
    let error = AgentNode::from_doc(&doc).unwrap_err().to_string();
    assert!(error.contains("cargo feature `learning`"), "{error}");
}

#[cfg(not(feature = "skills"))]
#[test]
fn listing_skills_without_skill_support_is_a_configuration_error() {
    let doc = NodeDoc::new("a", "agent", json!({"model": {"provider": "p", "name": "m"}, "skills": ["report"]}));
    let error = AgentNode::from_doc(&doc).unwrap_err().to_string();
    assert!(error.contains("cargo feature `skills`"), "{error}");
    let empty = NodeDoc::new("a", "agent", json!({"model": {"provider": "p", "name": "m"}, "skills": []}));
    assert!(AgentNode::from_doc(&empty).is_ok());
}

#[test]
fn config_validation_and_names() {
    let bad = NodeDoc::new("a", "agent", json!({"model": {"provider": "p", "name": "m"}, "tools": ["no-slash"]}));
    assert!(AgentNode::from_doc(&bad).is_err());
    let bad = NodeDoc::new("a", "agent", json!({"model": {"provider": "p", "name": "m"}, "max_iterations": 0}));
    assert!(AgentNode::from_doc(&bad).is_err());
    let mut used = HashSet::new();
    assert_eq!(unique_name("search", "web", &mut used), "search");
    assert_eq!(unique_name("search", "docs", &mut used), "docs_search");
    assert_eq!(unique_name("search", "docs", &mut used), "docs_search_2");
    assert_eq!(unique_name("a.b/c", "p", &mut used), "a_b_c");
}

#[test]
fn the_constructor_gives_what_a_document_with_only_a_model_gets() {
    let model = json!({"provider": "openai", "name": "gpt-4o-mini"});
    let from_doc: AgentConfig = serde_json::from_value(json!({"model": model})).unwrap();
    let built = AgentConfig::new(serde_json::from_value(model).unwrap());
    // Debug prints every field, so a field added without a default in `new` shows up here.
    assert_eq!(format!("{built:?}"), format!("{from_doc:?}"));
}
