//! The tools of one run: binding them to the registry, the skills and the memory, and naming them.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

#[cfg(feature = "skills")]
use graphrt_core::skill::{SKILL_PROVIDER, SkillToolGrant, Skills};
use graphrt_core::tool::{ToolCallContext, ToolRegistry, ToolRuntime, ToolSpec};
#[cfg(feature = "skills")]
use graphrt_core::value::Value;
use graphrt_core::{NodeContext, NodeError};
#[cfg(feature = "skills")]
use serde_json::json;

use crate::types::ToolCall;

use super::AgentNode;
use super::state::AgentState;

/// A tool bound for one run.
#[derive(Clone, Debug)]
pub(super) struct BoundTool {
    /// Name exposed to the model (unique, provider-safe characters).
    pub(super) exposed: String,
    pub(super) provider: String,
    pub(super) name: String,
    pub(super) runtime: Arc<dyn ToolRuntime>,
    pub(super) spec: ToolSpec,
    /// Rendered `tool_context` of the provider, shared by its tools.
    pub(super) context: Option<Arc<ToolCallContext>>,
    /// Skills that grant this tool. Empty for the agent's own tools. Otherwise
    /// the tool is offered only once one of these skills was loaded in the run.
    #[cfg(feature = "skills")]
    gates: Vec<String>,
    /// A skill grant that asks first: every call waits for approval.
    #[cfg(feature = "skills")]
    ask: bool,
    /// One of the skill tools themselves (never set for a registry provider,
    /// whatever its name), so only they can mark a skill as loaded.
    #[cfg(feature = "skills")]
    pub(super) skill_tool: bool,
}

impl BoundTool {
    pub(super) fn context(&self) -> &ToolCallContext {
        self.context.as_deref().unwrap_or(ToolCallContext::empty())
    }

    /// The same tool was selected a second time.
    ///
    /// A tool the agent lists itself stays as the agent configured it. A tool
    /// granted by several skills opens with any of them and asks first if any
    /// of the grants does.
    #[cfg_attr(not(feature = "skills"), allow(clippy::unused_self, clippy::needless_pass_by_ref_mut))]
    fn bound_again(&mut self, origin: Origin<'_>) {
        #[cfg(feature = "skills")]
        if let (false, Origin::Grant(grant)) = (self.gates.is_empty(), origin) {
            self.gates.push(grant.skill.clone());
            self.ask |= grant.ask;
        }
        #[cfg(not(feature = "skills"))]
        let _ = origin;
    }

    /// Whether the model may see and call this tool given the skills loaded so far.
    #[cfg(feature = "skills")]
    pub(super) fn offered(&self, state: &AgentState) -> bool {
        self.gates.is_empty() || self.gates.iter().any(|gate| state.loaded_skills.contains(gate))
    }

    /// Without skill support every bound tool is one of the agent's own.
    #[cfg(not(feature = "skills"))]
    #[allow(clippy::unused_self)]
    pub(super) fn offered(&self, _state: &AgentState) -> bool {
        true
    }

    /// Whether a skill grant makes every call of this tool wait for approval.
    #[cfg(feature = "skills")]
    pub(super) fn asks_first(&self) -> bool {
        self.ask
    }

    #[cfg(not(feature = "skills"))]
    #[allow(clippy::unused_self)]
    pub(super) fn asks_first(&self) -> bool {
        false
    }

    /// Whether only skill grants that say "without asking" offer this tool:
    /// the owner chose that, for a tool that sends or pays too.
    #[cfg(feature = "skills")]
    pub(super) fn granted_without_asking(&self) -> bool {
        !self.gates.is_empty() && !self.ask
    }

    #[cfg(not(feature = "skills"))]
    #[allow(clippy::unused_self)]
    pub(super) fn granted_without_asking(&self) -> bool {
        false
    }
}

/// Whether one of `patterns` (`*`, a tool name, its exposed name or
/// `provider/name`) names `tool`.
pub(super) fn matches_tool(patterns: &[String], tool: &BoundTool) -> bool {
    patterns.iter().any(|pattern| {
        pattern == "*"
            || *pattern == tool.exposed
            || *pattern == tool.name
            || pattern.split_once('/').is_some_and(|(provider, name)| provider == tool.provider && name == tool.name)
    })
}

/// The tools of one run, with what came with them.
#[derive(Default)]
pub(super) struct BoundTools {
    pub(super) tools: Vec<BoundTool>,
    /// The skill catalog for the system prompt (empty without skills).
    pub(super) catalog: String,
    #[cfg(feature = "memory")]
    pub(super) memory: crate::memory::RunMemory,
}

/// Where a tool being bound comes from.
#[derive(Clone, Copy)]
enum Origin<'a> {
    /// Listed in the agent's own `tools`.
    Agent,
    /// One of the skill tools (`load_skill`, `read_skill_file`).
    #[cfg(feature = "skills")]
    SkillTool,
    /// Granted to a skill by the owner.
    #[cfg(feature = "skills")]
    Grant(&'a SkillToolGrant),
    /// Keeps the lifetime in use in builds without skills.
    #[cfg(not(feature = "skills"))]
    #[allow(dead_code)]
    Unused(std::marker::PhantomData<&'a ()>),
}

/// Collects the tools of one run, giving each a unique exposed name.
#[derive(Default)]
struct Binder {
    listings: HashMap<String, Vec<ToolSpec>>,
    pub(super) bound: Vec<BoundTool>,
    pub(super) used: HashSet<String>,
}

impl Binder {
    /// Bind `name` (or `*`) of a registry provider, listing the provider once.
    async fn bind_registered(
        &mut self,
        provider: &str,
        name: &str,
        runtime: &Arc<dyn ToolRuntime>,
        origin: Origin<'_>,
    ) -> Result<(), NodeError> {
        // The listing is taken out while it is read, so binding can borrow `self`.
        let specs = match self.listings.remove(provider) {
            Some(specs) => specs,
            None => runtime.list().await.map_err(|e| NodeError::new("tool", e.to_string()))?,
        };
        let result = self.bind_specs(provider, name, &specs, runtime, origin);
        self.listings.insert(provider.to_owned(), specs);
        result
    }

    fn bind_specs(
        &mut self,
        provider: &str,
        name: &str,
        specs: &[ToolSpec],
        runtime: &Arc<dyn ToolRuntime>,
        origin: Origin<'_>,
    ) -> Result<(), NodeError> {
        for spec in select_specs(specs, provider, name)? {
            if let Some(existing) = self.bound.iter_mut().find(|b| b.provider == provider && b.name == spec.name) {
                existing.bound_again(origin);
                continue;
            }
            let exposed = unique_name(&spec.name, provider, &mut self.used);
            #[cfg(feature = "skills")]
            let (gates, ask) = match origin {
                Origin::Grant(grant) => (vec![grant.skill.clone()], grant.ask),
                Origin::Agent | Origin::SkillTool => (Vec::new(), false),
            };
            self.bound.push(BoundTool {
                exposed: exposed.clone(),
                provider: provider.to_owned(),
                name: spec.name.clone(),
                runtime: Arc::clone(runtime),
                spec: ToolSpec {
                    name: exposed,
                    description: spec.description.clone(),
                    parameters: spec.parameters.clone(),
                    effects: spec.effects.clone(),
                },
                context: None,
                #[cfg(feature = "skills")]
                gates,
                #[cfg(feature = "skills")]
                ask,
                #[cfg(feature = "skills")]
                skill_tool: matches!(origin, Origin::SkillTool),
            });
        }
        Ok(())
    }
}

/// The tools a `provider/name` reference selects from the provider's listing:
/// all of them for `*`, else the one named (an error when it is missing).
fn select_specs<'a>(specs: &'a [ToolSpec], provider: &str, name: &str) -> Result<Vec<&'a ToolSpec>, NodeError> {
    if name == "*" {
        return Ok(specs.iter().collect());
    }
    let spec = specs
        .iter()
        .find(|s| s.name == name)
        .ok_or_else(|| NodeError::fatal("tool_not_found", format!("provider `{provider}` has no tool `{name}`")))?;
    Ok(vec![spec])
}

/// The bound tool a call names (by its exposed, possibly de-duplicated name).
pub(super) fn bound_tool<'a>(tools: &'a [BoundTool], call: &ToolCall) -> Option<&'a BoundTool> {
    tools.iter().find(|t| t.exposed == call.name)
}

/// Model-safe tool name: `[A-Za-z0-9_-]{1,64}`, unique within the run.
pub(super) fn unique_name(name: &str, provider: &str, used: &mut HashSet<String>) -> String {
    let clean = |s: &str| -> String {
        let mut out: String = s
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
            .take(64)
            .collect();
        if out.is_empty() {
            out.push_str("tool");
        }
        out
    };
    let mut candidate = clean(name);
    if used.contains(&candidate) {
        candidate = clean(&format!("{provider}_{name}"));
    }
    let base = candidate.clone();
    let mut n = 2;
    while used.contains(&candidate) {
        let suffix = format!("_{n}");
        let keep = 64usize.saturating_sub(suffix.len());
        candidate = format!("{}{suffix}", base.chars().take(keep).collect::<String>());
        n += 1;
    }
    used.insert(candidate.clone());
    candidate
}

impl AgentNode {
    /// Resolve tool references against the registry and attach the agent's
    /// skills, assigning unique exposed names. Returns the tools and the skill
    /// catalog for the system prompt (empty without skills).
    pub(super) async fn bind_tools(&self, ctx: &NodeContext) -> Result<BoundTools, NodeError> {
        #[cfg(feature = "memory")]
        let with_memory = self.memory.is_some();
        #[cfg(not(feature = "memory"))]
        let with_memory = false;
        #[cfg(feature = "subagents")]
        let with_children = self.subagents.is_some();
        #[cfg(not(feature = "subagents"))]
        let with_children = false;
        if self.refs.is_empty() && self.config.skills.is_empty() && !with_memory && !with_children {
            return Ok(BoundTools::default());
        }
        let mut binder = Binder::default();
        if !self.refs.is_empty() {
            let registry = ctx.require_service::<ToolRegistry>("tool registry (graphrt_core::tool::ToolRegistry)")?;
            for (provider, name) in &self.refs {
                let runtime = registry
                    .get(provider)
                    .cloned()
                    .ok_or_else(|| NodeError::fatal("tool_not_found", format!("unknown tool provider `{provider}`")))?;
                binder.bind_registered(provider, name, &runtime, Origin::Agent).await?;
            }
        }
        #[cfg(feature = "skills")]
        let catalog = self.attach_skills(ctx, &mut binder).await?;
        #[cfg(not(feature = "skills"))]
        let catalog = String::new();
        #[cfg(feature = "memory")]
        let memory = match &self.memory {
            Some(config) => {
                let (memory, runtime) = crate::memory::RunMemory::attach(ctx, config, &self.config.model)?;
                let specs = runtime.list().await.map_err(|e| NodeError::new("tool", e.to_string()))?;
                binder.bind_specs(crate::memory::MEMORY_PROVIDER, "*", &specs, &runtime, Origin::Agent)?;
                memory
            }
            None => crate::memory::RunMemory::default(),
        };
        #[cfg(feature = "subagents")]
        if let Some(config) = &self.subagents {
            let specs = crate::subagents::specs(ctx, config)?;
            let runtime: Arc<dyn ToolRuntime> = Arc::new(crate::subagents::NotDirectly);
            binder.bind_specs(crate::subagents::SUBAGENT_PROVIDER, "*", &specs, &runtime, Origin::Agent)?;
        }
        let mut bound = binder.bound;
        self.attach_tool_context(ctx, &mut bound)?;
        #[cfg(feature = "memory")]
        {
            let names: Vec<(String, String)> = bound
                .iter()
                .filter(|b| b.provider == crate::memory::MEMORY_PROVIDER)
                .map(|b| (b.exposed.clone(), b.name.clone()))
                .collect();
            let secrets: Vec<String> =
                bound.iter().filter_map(|b| b.context.as_ref()).flat_map(|c| c.secrets.values().cloned()).collect();
            memory.bound(names, secrets);
        }
        Ok(BoundTools {
            tools: bound,
            catalog,
            #[cfg(feature = "memory")]
            memory,
        })
    }

    /// Attach the skills of `skills`: bind the skill tools and the tools the
    /// owner granted to each skill. Returns the catalog for the system prompt.
    ///
    /// A granted tool that is not available in this host (its plugin was
    /// removed, say) is left out and reported as `skill_tool_unavailable`: the
    /// skill still loads, it just cannot use that tool.
    #[cfg(feature = "skills")]
    async fn attach_skills(&self, ctx: &NodeContext, binder: &mut Binder) -> Result<String, NodeError> {
        if self.config.skills.is_empty() {
            return Ok(String::new());
        }
        let skills = ctx.require_service::<Skills>("skill source (graphrt_core::skill::Skills)")?;
        let attached =
            skills.0.attach(&self.config.skills).await.map_err(|e| NodeError::fatal(e.kind, e.to_string()))?;
        if attached.is_empty() {
            return Ok(String::new());
        }
        if binder.bound.iter().any(|b| b.provider == SKILL_PROVIDER) {
            return Err(NodeError::fatal(
                "skill_provider_conflict",
                format!("an agent that uses skills cannot also list tools of a provider named `{SKILL_PROVIDER}`"),
            ));
        }
        let specs = attached.runtime.list().await.map_err(|e| NodeError::new("tool", e.to_string()))?;
        binder.bind_specs(SKILL_PROVIDER, "*", &specs, &attached.runtime, Origin::SkillTool)?;
        let registry = ctx.service::<ToolRegistry>();
        for grant in &attached.grants {
            // The name the agent's own workflows are bound under is never granted.
            #[cfg(feature = "subagents")]
            if grant.provider == crate::subagents::SUBAGENT_PROVIDER {
                ctx.progress(
                    "skill_tool_unavailable",
                    Value::from_json(
                        json!({"skill": grant.skill, "tool": format!("{}/{}", grant.provider, grant.tool)}),
                    ),
                );
                continue;
            }
            let bound = match registry.and_then(|r| r.get(&grant.provider)) {
                Some(runtime) => {
                    binder.bind_registered(&grant.provider, &grant.tool, runtime, Origin::Grant(grant)).await.is_ok()
                }
                None => false,
            };
            if !bound {
                ctx.progress(
                    "skill_tool_unavailable",
                    Value::from_json(json!({
                        "skill": grant.skill, "tool": format!("{}/{}", grant.provider, grant.tool),
                    })),
                );
            }
        }
        Ok(attached.catalog)
    }

    /// Render `tool_context` (secrets exposed) for each configured provider and
    /// share it with that provider's bound tools. Fails when a provider does not
    /// accept secrets: silently dropping the values would hide a misconfiguration.
    fn attach_tool_context(&self, ctx: &NodeContext, bound: &mut [BoundTool]) -> Result<(), NodeError> {
        for (provider, templates) in &self.tool_context {
            let Some(first) = bound.iter().find(|b| &b.provider == provider) else { continue };
            if !first.runtime.accepts_secrets() {
                return Err(NodeError::fatal(
                    "tool_context_denied",
                    format!(
                        "tool provider `{provider}` does not accept a tool context (a plugin needs \
                         `permissions.secrets` and must be trusted, e.g. `--trust-plugin {provider}`)"
                    ),
                ));
            }
            let mut context = ToolCallContext::default();
            for (name, template) in templates {
                let value = template.render_exposed(&ctx.pool);
                // A missing variable renders empty: leave the name out so the tool can refuse.
                if value.is_empty() {
                    continue;
                }
                ctx.observe_secret(&value);
                context.secrets.insert(name.clone(), value);
            }
            let context = Arc::new(context);
            for tool in bound.iter_mut().filter(|b| &b.provider == provider) {
                tool.context = Some(Arc::clone(&context));
            }
        }
        Ok(())
    }
}
