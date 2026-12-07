//! The community manifest rules agree with `community-manifest.mjs` of Graphrt/graphrt-plugins.
//!
//! Both implementations run `fixtures/parity/community-manifest.json`: this test is the Rust side, and
//! `fixtures/parity/run-node.mjs` the Node side. The one deliberate difference is marked `node_expect`.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::indexing_slicing,
    clippy::cast_possible_truncation
)]

use graphrt_plugin_scan::{Class, permission_problems, runtime_problems, text_findings, text_problems};
use serde_json::Value;

#[test]
fn the_rust_rules_give_the_answers_of_the_shared_fixture() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/parity/community-manifest.json");
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let cases = fixture["cases"].as_array().unwrap();
    assert!(cases.len() >= 65, "{} cases", cases.len());
    let mut failures = Vec::new();
    for case in cases {
        let manifest = case["manifest"].as_object().unwrap();
        let plugin = case["plugin"].as_str().unwrap();
        let runtime_ok = runtime_problems(manifest).is_empty();
        let text_ok =
            text_problems(plugin, manifest).is_empty() && permission_problems(manifest.get("permissions")).is_empty();
        let expect = &case["expect"];
        if let Some(class) = case["rust_text_class"].as_str() {
            let found = text_findings(plugin, manifest);
            let block = found.iter().any(|(class, _)| *class == Class::Block);
            if block != (class == "block") || found.is_empty() {
                failures.push(format!("{}: text class {found:?}, expected {class}", case["name"]));
            }
        }
        if runtime_ok != expect["runtime_ok"].as_bool().unwrap() || text_ok != expect["text_ok"].as_bool().unwrap() {
            failures.push(format!("{}: runtime_ok {runtime_ok}, text_ok {text_ok}, expected {expect}", case["name"]));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

#[test]
fn the_documented_divergence_is_the_only_one() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/parity/community-manifest.json");
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let diverging: Vec<&str> = fixture["cases"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|case| case.get("node_expect").is_some())
        .map(|case| case["name"].as_str().unwrap())
        .collect();
    assert_eq!(diverging, ["unpinned-manifest-is-fine-before-the-rebuild"]);
}

#[test]
fn the_format_characters_are_those_of_node() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/fixtures/parity/community-manifest.json");
    let fixture: Value = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    let ranges = fixture["node_cf_ranges"].as_array().unwrap();
    assert!(ranges.len() > 10);
    for range in ranges {
        let (from, to) = (range[0].as_u64().unwrap(), range[1].as_u64().unwrap());
        for code_point in from..=to {
            let ch = char::from_u32(u32::try_from(code_point).unwrap()).unwrap();
            assert!(graphrt_plugin_scan::is_invisible_text_char(ch), "U+{code_point:04X} is Cf in Node");
        }
    }
}
