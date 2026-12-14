//! Built-in nodes.
//!
//! | kind | role |
//! |---|---|
//! | `start` | root |
//! | `end` | response |
//! | `answer` | response |
//! | `if-else` | branch |
//! | `template-transform` | executable (feature `jinja`) |
//! | `variable-aggregator` | executable |
//! | `assigner` | executable |
//! | `list-operator` | executable |
//! | `iteration` | container |
//! | `loop` | container |
//! | `iteration-start`, `loop-start`, `loop-end` | scope markers |
//! | `human-input` | branch |
//! | `workflow` | executable (feature `subagents`) |
//! | `text-check` | executable (feature `text-check`) |
//! | `delay` | executable (feature `delay`) |
//! | `assert` | executable (feature `assert`) |
//!
//! Node implementations are internal; they are built from workflow documents
//! through [`register_builtins`] / [`crate::node::Registry::with_builtins`].
//! Configuration fields are documented in the workflow format reference.
//!
//! `variable-assigner` is accepted for both assigner configs (`items`,
//! `assigned_variable_selector`) and aggregator configs (`variables`),
//! detected by the configuration shape.

use std::sync::Arc;

use crate::dsl::NodeDoc;
use crate::node::{ConfigError, Node, Registry, parse_config};

mod aggregator;
mod answer;
#[cfg(feature = "assert")]
pub mod assert_node;
mod assigner;
#[cfg(feature = "delay")]
pub mod delay;
mod descriptors;
mod end;
#[cfg(feature = "fact-set")]
pub mod fact_set;
mod human_input;
mod if_else;
mod iteration;
pub use iteration::ITERATION_PARTIAL_PROGRESS;
mod list_operator;
mod loop_node;
mod markers;
#[cfg(feature = "number-format")]
mod number_format;
#[cfg(feature = "rule-check")]
pub mod rule_check;
pub(crate) mod start;
#[cfg(feature = "jinja")]
mod template_transform;
#[cfg(feature = "text-check")]
pub mod text_check;
#[cfg(feature = "subagents")]
pub mod workflow;

/// Register every built-in core node kind.
pub fn register_builtins(registry: &mut Registry) {
    registry.register_lazily_described("start", descriptors::start, |doc| {
        Ok(Arc::new(start::StartNode::new(doc, parse_config(doc)?)?))
    });
    registry
        .register_lazily_described("end", descriptors::end, |doc| Ok(Arc::new(end::EndNode::new(parse_config(doc)?))));
    registry.register_lazily_described("answer", descriptors::answer, |doc| {
        Ok(Arc::new(answer::AnswerNode::new(parse_config(doc)?)))
    });
    registry.register_lazily_described("if-else", descriptors::if_else, |doc| {
        Ok(Arc::new(if_else::IfElseNode::new(doc, parse_config(doc)?)?))
    });
    registry.register_lazily_described("variable-aggregator", descriptors::aggregator, |doc| {
        Ok(Arc::new(aggregator::AggregatorNode::new(parse_config(doc)?)))
    });
    registry.register_lazily_described("assigner", descriptors::assigner, build_assigner);
    registry.register_lazily_described("variable-assigner", descriptors::variable_assigner, |doc| {
        let is_assigner = doc.config.contains_key("items") || doc.config.contains_key("assigned_variable_selector");
        if is_assigner {
            build_assigner(doc)
        } else {
            Ok(Arc::new(aggregator::AggregatorNode::new(parse_config(doc)?)))
        }
    });
    registry.register_lazily_described("list-operator", descriptors::list_operator, |doc| {
        Ok(Arc::new(list_operator::ListOperatorNode::new(doc, parse_config(doc)?)?))
    });
    registry.register_lazily_described("iteration", descriptors::iteration, |doc| {
        Ok(Arc::new(iteration::IterationNode::new(doc, parse_config(doc)?)?))
    });
    registry.register_lazily_described("loop", descriptors::loop_node, |doc| {
        Ok(Arc::new(loop_node::LoopNode::new(doc, parse_config(doc)?)?))
    });
    registry.register_lazily_described("iteration-start", descriptors::iteration_start, |_| {
        Ok(Arc::new(markers::ScopeStartNode))
    });
    registry
        .register_lazily_described("loop-start", descriptors::loop_start, |_| Ok(Arc::new(markers::ScopeStartNode)));
    registry.register_lazily_described("loop-end", descriptors::loop_end, |_| Ok(Arc::new(markers::LoopEndNode)));
    registry.register_lazily_described("human-input", descriptors::human_input, |doc| {
        Ok(Arc::new(human_input::HumanInputNode::new(doc, parse_config(doc)?)?))
    });
    crate::tool_node::register(registry);
    #[cfg(feature = "subagents")]
    registry.register_lazily_described(workflow::KIND, descriptors::workflow, |doc| {
        Ok(Arc::new(workflow::WorkflowNode::new(doc)?))
    });
    #[cfg(feature = "delay")]
    registry.register_lazily_described("delay", descriptors::delay, |doc| {
        Ok(Arc::new(delay::DelayNode::new(doc, parse_config(doc)?)?))
    });
    #[cfg(feature = "assert")]
    registry.register_lazily_described("assert", descriptors::assert, |doc| {
        Ok(Arc::new(assert_node::AssertNode::new(doc, parse_config(doc)?)?))
    });
    #[cfg(feature = "jinja")]
    registry.register_lazily_described("template-transform", descriptors::template_transform, |doc| {
        Ok(Arc::new(template_transform::TemplateTransformNode::new(doc, parse_config(doc)?)?))
    });
    #[cfg(feature = "fact-set")]
    registry.register_lazily_described("fact-set", descriptors::fact_set, |doc| {
        Ok(Arc::new(fact_set::FactSetNode::new(doc, parse_config(doc)?)?))
    });
    #[cfg(feature = "rule-check")]
    registry.register_lazily_described("rule-check", descriptors::rule_check, |doc| {
        Ok(Arc::new(rule_check::RuleCheckNode::new(doc, parse_config(doc)?)?))
    });
    #[cfg(feature = "text-check")]
    registry.register_lazily_described("text-check", descriptors::text_check, |doc| {
        Ok(Arc::new(text_check::TextCheckNode::new(doc, parse_config(doc)?)?))
    });
}

fn build_assigner(doc: &NodeDoc) -> Result<Arc<dyn Node>, ConfigError> {
    Ok(Arc::new(assigner::AssignerNode::new(doc, parse_config(doc)?)?))
}
