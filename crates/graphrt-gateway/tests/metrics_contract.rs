//! The Prometheus names of `GET /metrics` are a stable contract (`docs/stability.md`):
//! this test compares the rendered text with `docs/schemas/gateway-metrics.txt` (one line
//! per metric: `name type label,label`) and checks that `docs/gateway.md` names every one.
//! Adding a metric means adding a line to both files. Removing, renaming or retyping one,
//! or changing its labels, waits for the next major version.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

use std::collections::BTreeSet;

use graphrt_gateway::metrics::{DeploymentGauges, FrozenStats, Metrics, render_frozen, render_warm};
use graphrt_gateway::pool::PrewarmStats;
use graphrt_gateway::warm::{WakeGate, WakeStormConfig};

const CONTRACT: &str = include_str!("../../../docs/schemas/gateway-metrics.txt");
const GATEWAY_DOC: &str = include_str!("../../../docs/gateway.md");

/// Every metric the gateway can expose, with every optional part switched on.
fn full_exposition() -> String {
    let metrics = Metrics::default();
    let gauges = [DeploymentGauges {
        deployment: "shop".into(),
        version: "v1".into(),
        replicas: 1,
        active_runs: 1,
        queued: 0,
        prewarm: PrewarmStats::default(),
    }];
    let mut text = metrics.render(&gauges, 0);
    let gate = WakeGate::new(WakeStormConfig::default());
    render_warm(&mut text, &[("shop".into(), 1, 10)], Some(&gate));
    render_frozen(&mut text, &FrozenStats { total: 1, limit: 2, per_version: vec![("shop".into(), "v1".into(), 1)] });
    text
}

/// `name type label,label` per metric, from the `# TYPE` line and the first sample.
fn describe(text: &str) -> BTreeSet<String> {
    let mut types = std::collections::BTreeMap::new();
    let mut labels: std::collections::BTreeMap<String, BTreeSet<String>> = std::collections::BTreeMap::new();
    for line in text.lines() {
        if let Some(rest) = line.strip_prefix("# TYPE ") {
            let (name, kind) = rest.split_once(' ').expect("TYPE line has a type");
            types.insert(name.to_owned(), kind.to_owned());
        } else if !line.starts_with('#') && !line.is_empty() {
            let (series, _value) = line.rsplit_once(' ').expect("sample has a value");
            let (name, keys) = match series.split_once('{') {
                Some((name, rest)) => {
                    let body = rest.trim_end_matches('}');
                    let keys: BTreeSet<String> =
                        body.split(',').filter_map(|pair| pair.split_once('=').map(|(k, _)| k.to_owned())).collect();
                    (name, keys)
                }
                None => (series, BTreeSet::new()),
            };
            labels.entry(name.to_owned()).or_default().extend(keys);
        }
    }
    types
        .into_iter()
        .map(|(name, kind)| {
            let keys =
                labels.get(&name).map(|keys| keys.iter().cloned().collect::<Vec<_>>().join(",")).unwrap_or_default();
            format!("{name} {kind} {keys}").trim_end().to_owned()
        })
        .collect()
}

fn contract_lines() -> BTreeSet<String> {
    CONTRACT
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with('#'))
        .map(str::to_owned)
        .collect()
}

#[test]
fn rendered_metrics_match_the_contract_file() {
    let rendered = describe(&full_exposition());
    let contract = contract_lines();
    let missing: Vec<_> = contract.difference(&rendered).collect();
    let extra: Vec<_> = rendered.difference(&contract).collect();
    assert!(
        missing.is_empty() && extra.is_empty(),
        "docs/schemas/gateway-metrics.txt and /metrics differ.\nin the contract only (removed, renamed or retyped, a breaking change): {missing:#?}\nrendered only (new: add it to the file and docs/gateway.md): {extra:#?}"
    );
}

#[test]
fn every_metric_is_documented_in_gateway_md() {
    // The doc abbreviates a run of names with a leading ellipsis (`…_runs_finished_total`).
    let docs = GATEWAY_DOC.replace('…', "graphrt_gateway");
    for line in contract_lines() {
        let name = line.split(' ').next().unwrap();
        assert!(docs.contains(name), "docs/gateway.md does not name {name}");
    }
}

#[test]
fn names_follow_prometheus_conventions() {
    for line in contract_lines() {
        let mut parts = line.split(' ');
        let (name, kind) = (parts.next().unwrap(), parts.next().unwrap());
        assert!(name.starts_with("graphrt_gateway_"), "{name}");
        assert_eq!(kind == "counter", name.ends_with("_total"), "{name} is a {kind}: only counters end in _total");
    }
}
