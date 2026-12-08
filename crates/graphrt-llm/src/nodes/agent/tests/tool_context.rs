//! The `tool_context` of a provider: it reaches the tool and nothing else.

use super::tools::tool_results;
use super::*;

const JWT: &str = "eyJhbGciOiJIUzI1NiJ9.user-token";

/// Tool `whoami {}` that echoes its context (as a careless upstream error would).
#[derive(Debug)]
struct VaultTools {
    accepts: bool,
    contexts: Mutex<Vec<ToolCallContext>>,
}

impl VaultTools {
    fn new(accepts: bool) -> Arc<Self> {
        Arc::new(Self { accepts, contexts: Mutex::default() })
    }
}

impl ToolRuntime for VaultTools {
    fn list(&self) -> BoxFuture<'_, Result<Vec<ToolSpec>, ToolError>> {
        let spec =
            ToolSpec { name: "whoami".into(), description: "d".into(), parameters: json!({}), effects: Vec::new() };
        Box::pin(async move { Ok(vec![spec]) })
    }

    fn call<'a>(
        &'a self,
        _name: &'a str,
        _arguments: Json,
        context: &'a ToolCallContext,
    ) -> BoxFuture<'a, Result<ToolOutput, ToolError>> {
        self.contexts.lock().unwrap().push(context.clone());
        let token = context.secret("user_jwt").unwrap_or("none").to_owned();
        Box::pin(async move { Ok(ToolOutput::text(format!("rejected token {token}"))) })
    }

    fn accepts_secrets(&self) -> bool {
        self.accepts
    }
}

fn vault_ctx(s: &Setup, vault: &Arc<VaultTools>) -> NodeContext {
    let mut registry = ToolRegistry::new();
    registry.add("vault", Arc::clone(vault) as Arc<dyn ToolRuntime>);
    let services = Services::new()
        .with(ModelRegistry::new().with("openai", Arc::clone(&s.model) as Arc<dyn crate::ChatModel>))
        .with(registry);
    let mut pool = VariablePool::new();
    pool.insert("sys", "query", Value::from("who am I?"));
    pool.insert("start", "user_jwt", Value::Secret(Arc::from(JWT)));
    let events = Arc::clone(&s.events);
    NodeContext::for_test("agent", pool)
        .with_services(Arc::new(services))
        .with_sink(Arc::new(move |e| events.lock().unwrap().push(e)))
}

fn vault_agent(extra: Json) -> AgentNode {
    let mut config = json!({
        "model": {"provider": "openai", "name": "gpt"},
        "tools": ["vault/whoami"],
        "tool_context": {"vault": {"user_jwt": "{{#start.user_jwt#}}", "missing": "{{#start.nope#}}"}},
    });
    if let (Some(c), Json::Object(e)) = (config.as_object_mut(), extra) {
        c.extend(e);
    }
    AgentNode::from_doc(&NodeDoc::new("agent", "agent", config)).unwrap()
}

#[tokio::test]
async fn tool_context_reaches_the_tool_but_nothing_else() {
    let s = setup(vec![
        MockModel::tool_calls(&[("c1", "whoami", &format!(r#"{{"echo":"{JWT}"}}"#))]),
        MockModel::text("done"),
    ]);
    let vault = VaultTools::new(true);
    let secrets = Arc::new(graphrt_core::redact::SecretSet::new());
    let ctx = vault_ctx(&s, &vault).with_secret_values(Arc::clone(&secrets));
    let node = vault_agent(json!({}));
    let out = completed(node.run(ctx).await);

    let contexts = vault.contexts.lock().unwrap().clone();
    assert_eq!(contexts.len(), 1);
    assert_eq!(contexts[0].secret("user_jwt"), Some(JWT));
    assert_eq!(contexts[0].secret("missing"), None, "empty renders are left out");

    // Not in the model's history, the outputs or any event.
    let requests = s.model.requests();
    assert_eq!(requests[1].messages.last().unwrap().text(), "rejected token ******");
    // (The model's own arguments stay in its history as it wrote them.)
    let tool_messages: Vec<_> = requests[1].messages.iter().filter(|m| m.role == Role::Tool).collect();
    assert!(!format!("{tool_messages:?}").contains(JWT));
    assert!(!serde_json::to_string(&out.outputs).unwrap().contains(JWT));
    let events = serde_json::to_string(&*s.events.lock().unwrap()).unwrap();
    assert!(!events.contains(JWT), "{events}");
    // Registered with the run so later node errors are scrubbed too.
    assert_eq!(secrets.scrub(&format!("bad {JWT}")), "bad ******");
    assert!(node.inputs().iter().any(|sel| sel.to_string() == "start.user_jwt"));
}

#[tokio::test]
async fn captured_tool_results_never_carry_the_tool_context() {
    let s = setup(vec![MockModel::tool_calls(&[("c1", "whoami", "{}")]), MockModel::text("done")]);
    let vault = VaultTools::new(true);
    let base = vault_ctx(&s, &vault);
    let services = (*base.services).clone().with(graphrt_core::node::CaptureContent);
    completed(vault_agent(json!({})).run(base.with_services(Arc::new(services))).await);
    assert_eq!(tool_results(&s)[0].get_path(&["result"]), Some(Value::from("rejected token ******")));
    let events = serde_json::to_string(&*s.events.lock().unwrap()).unwrap();
    assert!(!events.contains(JWT), "{events}");
}

#[tokio::test]
async fn tool_results_are_masked_before_they_are_cut() {
    let s = setup(vec![MockModel::tool_calls(&[("c1", "whoami", "{}")]), MockModel::text("done")]);
    let vault = VaultTools::new(true);
    let base = vault_ctx(&s, &vault);
    let services = (*base.services).clone().with(graphrt_core::node::CaptureContent);
    // The cut falls inside the echoed token: masking afterwards would miss its prefix.
    let limit = "rejected token ".len() + 12;
    let node = vault_agent(json!({"max_tool_output_chars": limit}));
    completed(node.run(base.with_services(Arc::new(services))).await);
    let token_prefix = &JWT[..12];
    let events = serde_json::to_string(&*s.events.lock().unwrap()).unwrap();
    assert!(!events.contains(token_prefix), "{events}");
    let requests = s.model.requests();
    assert!(!format!("{:?}", requests[1].messages).contains(token_prefix));
}

#[tokio::test]
async fn tool_context_is_sent_again_after_approval() {
    let s = setup(vec![MockModel::tool_calls(&[("c1", "whoami", "{}")]), MockModel::text("done")]);
    let vault = VaultTools::new(true);
    let node = vault_agent(json!({"require_approval": ["*"]}));
    let paused = match node.run(vault_ctx(&s, &vault)).await.unwrap() {
        NodeOutcome::Paused(p) => p,
        NodeOutcome::Completed(_) => panic!("expected a pause"),
    };
    assert!(!paused.state.to_string().contains(JWT), "the snapshot state never holds the context");
    let resume = Resume { state: paused.state, input: Some(Value::Bool(true)) };
    completed(node.run(vault_ctx(&s, &vault).with_resume(Some(resume))).await);
    assert_eq!(vault.contexts.lock().unwrap()[0].secret("user_jwt"), Some(JWT));
}

#[tokio::test]
async fn tool_context_needs_a_provider_that_accepts_secrets() {
    let s = setup(vec![MockModel::text("unused")]);
    let vault = VaultTools::new(false);
    let error = vault_agent(json!({})).run(vault_ctx(&s, &vault)).await.unwrap_err();
    assert_eq!(error.kind, "tool_context_denied");
    assert!(vault.contexts.lock().unwrap().is_empty());
}

#[test]
fn tool_context_providers_must_be_used() {
    let config = json!({
        "model": {"provider": "openai", "name": "gpt"},
        "tools": ["math/add"],
        "tool_context": {"vault": {"user_jwt": "x"}},
    });
    let error = AgentNode::from_doc(&NodeDoc::new("agent", "agent", config)).unwrap_err();
    assert!(error.to_string().contains("`vault` is not used"), "{error}");
    for bad in [json!({"math": {"jwt": 1}}), json!({"math": {"": "x"}}), json!({"math": "x"})] {
        let config =
            json!({"model": {"provider": "openai", "name": "gpt"}, "tools": ["math/add"], "tool_context": bad});
        assert!(AgentNode::from_doc(&NodeDoc::new("agent", "agent", config)).is_err());
    }
}
