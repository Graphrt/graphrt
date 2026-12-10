//! `delay`: waits before the run goes on, for work that must not go out in a
//! burst (one message after another to different people, calls to a service
//! with a rate limit).
//!
//! ```yaml
//! - { id: pause, type: delay, seconds: 10 }                    # always 10 s
//! - { id: pause, type: delay, min_seconds: 5, max_seconds: 15 } # a new pick each time it runs
//! ```
//!
//! Each value is a number or a template that renders to one
//! (`"{{#start.pause#}}"`), so a person can set the pause when they start a
//! run. Give `seconds`, or `min_seconds` and `max_seconds`; with the two, the
//! wait is picked evenly between them each time the node runs, so the items of
//! a loop are not sent at a fixed rhythm.
//!
//! Outputs: `waited_ms` and `waited_seconds`, the wait that was picked. The
//! wait counts toward the node's timeout (`timeout_ms`, or the host's default)
//! like any other work: a `delay` longer than its timeout fails with `timeout`.
//! With a clock without timers the node completes at once.

use std::hash::{BuildHasher, Hash, Hasher};
use std::time::Duration;

use futures::future::BoxFuture;
use serde::Deserialize;

use crate::dsl::NodeDoc;
use crate::node::{ConfigError, Node, NodeContext, NodeError, NodeOutput, NodeResult};
use crate::pool::{Selector, VariablePool};
use crate::template::Template;
use crate::value::Value;

/// The longest wait of one `delay` node: a day.
pub const MAX_SECONDS: f64 = 86_400.0;

/// `delay` configuration as written.
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DelayConfig {
    /// A fixed wait.
    #[serde(default)]
    pub seconds: Option<serde_json::Value>,
    /// The shortest wait of a random one.
    #[serde(default)]
    pub min_seconds: Option<serde_json::Value>,
    /// The longest wait of a random one.
    #[serde(default)]
    pub max_seconds: Option<serde_json::Value>,
}

/// A number of seconds as written: a number, or a template that renders to one.
#[derive(Debug)]
enum Seconds {
    Fixed(f64),
    Rendered(Template),
}

impl Seconds {
    fn parse(field: &str, value: &serde_json::Value) -> Result<Self, String> {
        match value {
            serde_json::Value::Number(number) => {
                let seconds = number.as_f64().ok_or_else(|| format!("`{field}` is not a number"))?;
                in_range(field, seconds).map(Self::Fixed)
            }
            serde_json::Value::String(text) => {
                let template = Template::parse(text);
                if template.is_static() {
                    return parse_seconds(field, text).map(Self::Fixed);
                }
                Ok(Self::Rendered(template))
            }
            other => Err(format!("`{field}` must be a number of seconds or a template, got {other}")),
        }
    }

    fn resolve(&self, field: &str, pool: &VariablePool) -> Result<f64, NodeError> {
        match self {
            Self::Fixed(seconds) => Ok(*seconds),
            Self::Rendered(template) => parse_seconds(field, &template.render(pool)).map_err(NodeError::invalid_input),
        }
    }

    fn selectors(&self) -> Vec<Selector> {
        match self {
            Self::Fixed(_) => Vec::new(),
            Self::Rendered(template) => template.selectors().cloned().collect(),
        }
    }
}

fn parse_seconds(field: &str, text: &str) -> Result<f64, String> {
    let seconds: f64 =
        text.trim().parse().map_err(|_| format!("`{field}` must be a number of seconds, got {text:?}"))?;
    in_range(field, seconds)
}

fn in_range(field: &str, seconds: f64) -> Result<f64, String> {
    if !seconds.is_finite() || seconds < 0.0 {
        return Err(format!("`{field}` must be zero or more seconds, got {seconds}"));
    }
    if seconds > MAX_SECONDS {
        return Err(format!("`{field}` is at most {MAX_SECONDS} seconds (a day), got {seconds}"));
    }
    Ok(seconds)
}

/// What the node waits.
#[derive(Debug)]
enum Wait {
    Fixed(Seconds),
    Between { min: Seconds, max: Seconds },
}

/// The `delay` node.
#[derive(Debug)]
pub struct DelayNode {
    wait: Wait,
}

impl DelayNode {
    pub fn new(doc: &NodeDoc, config: DelayConfig) -> Result<Self, ConfigError> {
        let parse = |field: &'static str, value: &serde_json::Value| {
            Seconds::parse(field, value).map_err(|message| ConfigError::new(doc, message).at_field(field))
        };
        let wait = match (&config.seconds, &config.min_seconds, &config.max_seconds) {
            (Some(seconds), None, None) => Wait::Fixed(parse("seconds", seconds)?),
            (None, Some(min), Some(max)) => {
                let (min, max) = (parse("min_seconds", min)?, parse("max_seconds", max)?);
                if let (Seconds::Fixed(low), Seconds::Fixed(high)) = (&min, &max)
                    && low > high
                {
                    return Err(ConfigError::new(
                        doc,
                        format!("`min_seconds` ({low}) is more than `max_seconds` ({high})"),
                    )
                    .at_field("min_seconds"));
                }
                Wait::Between { min, max }
            }
            _ => {
                return Err(ConfigError::new(
                    doc,
                    "give `seconds` (a fixed wait), or both `min_seconds` and `max_seconds` (a random wait between them)",
                ));
            }
        };
        Ok(Self { wait })
    }

    /// The wait of this run of the node, in milliseconds. `entropy` picks the
    /// point between the two bounds of a random wait.
    fn pick_ms(&self, pool: &VariablePool, entropy: u64) -> Result<u64, NodeError> {
        match &self.wait {
            Wait::Fixed(seconds) => Ok(to_ms(seconds.resolve("seconds", pool)?)),
            Wait::Between { min, max } => {
                let (low, high) = (min.resolve("min_seconds", pool)?, max.resolve("max_seconds", pool)?);
                if low > high {
                    return Err(NodeError::invalid_input(format!(
                        "`min_seconds` ({low}) is more than `max_seconds` ({high})"
                    )));
                }
                let (low, high) = (to_ms(low), to_ms(high));
                Ok(low + entropy % (high - low + 1))
            }
        }
    }
}

/// Seconds already checked by [`in_range`] (0 to a day) as whole milliseconds.
#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
fn to_ms(seconds: f64) -> u64 {
    (seconds * 1000.0).round() as u64
}

/// A number that differs from one run of a node to the next. The standard
/// library's hasher is keyed at random per process (where the platform has
/// randomness); the time and the execution id tell the calls of one process apart.
fn entropy(ctx: &NodeContext) -> u64 {
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    ctx.clock.now_ms().hash(&mut hasher);
    ctx.exec_id.hash(&mut hasher);
    ctx.attempt.hash(&mut hasher);
    hasher.finish()
}

impl Node for DelayNode {
    fn run(&self, ctx: NodeContext) -> BoxFuture<'_, NodeResult> {
        Box::pin(async move {
            let wait_ms = self.pick_ms(&ctx.pool, entropy(&ctx))?;
            if wait_ms > 0 {
                ctx.clock.sleep(Duration::from_millis(wait_ms)).await;
            }
            #[allow(clippy::cast_precision_loss)]
            let waited_seconds = wait_ms as f64 / 1000.0;
            Ok(NodeOutput::new()
                .with("waited_ms", Value::Int(i64::try_from(wait_ms).unwrap_or(i64::MAX)))
                .with("waited_seconds", Value::Float(waited_seconds))
                .into())
        })
    }

    fn inputs(&self) -> Vec<Selector> {
        match &self.wait {
            Wait::Fixed(seconds) => seconds.selectors(),
            Wait::Between { min, max } => {
                let mut selectors = min.selectors();
                selectors.extend(max.selectors());
                selectors
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use serde_json::json;

    use super::*;
    use crate::node::{Clock, NodeOutcome};

    /// Records what it was asked to sleep and returns at once.
    #[derive(Debug, Default)]
    struct RecordingClock {
        slept: Mutex<Vec<Duration>>,
    }

    impl Clock for RecordingClock {
        fn now_ms(&self) -> u64 {
            7
        }
        fn sleep(&self, duration: Duration) -> BoxFuture<'static, ()> {
            self.slept.lock().unwrap().push(duration);
            Box::pin(futures::future::ready(()))
        }
    }

    fn node(config: serde_json::Value) -> Result<DelayNode, ConfigError> {
        let doc = NodeDoc::new("pause", "delay", config);
        DelayNode::new(&doc, crate::node::parse_config(&doc)?)
    }

    fn pool(values: &[(&str, serde_json::Value)]) -> VariablePool {
        let mut pool = VariablePool::new();
        for (name, value) in values {
            pool.insert("start", name, Value::from_json(value.clone()));
        }
        pool
    }

    async fn run(node: &DelayNode, pool: VariablePool) -> Result<(NodeOutput, Vec<Duration>), NodeError> {
        let clock = Arc::new(RecordingClock::default());
        let mut ctx = NodeContext::for_test("pause", pool);
        ctx.clock = clock.clone();
        match node.run(ctx).await? {
            NodeOutcome::Completed(out) => Ok((out, clock.slept.lock().unwrap().clone())),
            other => panic!("unexpected outcome {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_fixed_wait_sleeps_that_long_and_reports_it() {
        let (out, slept) = run(&node(json!({"seconds": 2.5})).unwrap(), VariablePool::new()).await.unwrap();
        assert_eq!(slept, vec![Duration::from_millis(2500)]);
        assert_eq!(out.outputs.get("waited_ms"), Some(&Value::Int(2500)));
        assert_eq!(out.outputs.get("waited_seconds"), Some(&Value::Float(2.5)));
    }

    #[tokio::test]
    async fn zero_seconds_does_not_sleep() {
        let (out, slept) = run(&node(json!({"seconds": 0})).unwrap(), VariablePool::new()).await.unwrap();
        assert!(slept.is_empty());
        assert_eq!(out.outputs.get("waited_ms"), Some(&Value::Int(0)));
    }

    #[test]
    fn a_random_wait_stays_between_its_bounds_and_reaches_both() {
        let node = node(json!({"min_seconds": 5, "max_seconds": 5.003})).unwrap();
        let picks: std::collections::BTreeSet<u64> =
            (0..64).map(|entropy| node.pick_ms(&VariablePool::new(), entropy).unwrap()).collect();
        assert_eq!(picks.into_iter().collect::<Vec<_>>(), vec![5000, 5001, 5002, 5003]);
    }

    #[tokio::test]
    async fn a_random_wait_of_a_run_is_between_its_bounds() {
        let node = node(json!({"min_seconds": 1, "max_seconds": 3})).unwrap();
        for _ in 0..20 {
            let (_, slept) = run(&node, VariablePool::new()).await.unwrap();
            let waited = slept.first().copied().unwrap();
            assert!((Duration::from_secs(1)..=Duration::from_secs(3)).contains(&waited), "{waited:?}");
        }
    }

    #[tokio::test]
    async fn the_bounds_can_come_from_the_inputs_of_the_run() {
        let node = node(json!({"min_seconds": "{{#start.shortest#}}", "max_seconds": "{{#start.longest#}}"})).unwrap();
        assert_eq!(node.inputs().len(), 2);
        let (_, slept) = run(&node, pool(&[("shortest", json!(4)), ("longest", json!("4"))])).await.unwrap();
        assert_eq!(slept, vec![Duration::from_secs(4)]);
    }

    #[tokio::test]
    async fn an_input_that_is_not_a_number_or_out_of_order_fails_the_node() {
        let fixed = node(json!({"seconds": "{{#start.pause#}}"})).unwrap();
        let error = run(&fixed, pool(&[("pause", json!("soon"))])).await.unwrap_err();
        assert_eq!(error.kind, "invalid_input");
        assert!(error.message.contains("`seconds` must be a number of seconds"), "{}", error.message);

        let between = node(json!({"min_seconds": "{{#start.shortest#}}", "max_seconds": 3})).unwrap();
        let error = run(&between, pool(&[("shortest", json!(9))])).await.unwrap_err();
        assert!(error.message.contains("is more than `max_seconds`"), "{}", error.message);
    }

    #[test]
    fn a_configuration_that_cannot_work_is_refused_when_the_document_is_read() {
        for (config, expected) in [
            (json!({}), "give `seconds`"),
            (json!({"min_seconds": 5}), "give `seconds`"),
            (json!({"seconds": 1, "max_seconds": 5}), "give `seconds`"),
            (json!({"seconds": -1}), "zero or more"),
            (json!({"seconds": "later"}), "must be a number of seconds"),
            (json!({"seconds": 90000}), "at most"),
            (json!({"seconds": true}), "must be a number of seconds or a template"),
            (json!({"min_seconds": 9, "max_seconds": 3}), "is more than `max_seconds`"),
        ] {
            let error = node(config.clone()).unwrap_err();
            assert!(error.to_string().contains(expected), "{config}: {error}");
        }
    }
}
