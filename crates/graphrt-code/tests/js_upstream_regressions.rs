//! Upstream regression tests of the quickjs-ng memory-safety fixes that
//! RUSTSEC-2026-0709 lists as missing from `rquickjs-sys` before 0.15: use after free
//! in `Map`/`Set.prototype.clear`, `FinalizationRegistry.prototype.unregister` and
//! generators captured in their prologue, out-of-bounds closure variables in direct
//! `eval`, and a heap overflow when a long substring becomes an atom.
//!
//! They are upstream's own tests (in `quickjs_upstream/`), run through the code node
//! the way workflow code runs. With rquickjs 0.14 five of them crash the host process
//! (SIGSEGV or SIGABRT) and the atom test fails its assertion; with 0.15 all pass.
//! Each runs in its own test, so a crash names the bug.

#![cfg(feature = "js")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use graphrt_code::{CodeNode, KIND};
use graphrt_core::dsl::NodeDoc;
use graphrt_core::node::{Node, NodeContext, NodeOutcome};
use graphrt_core::{Value, VariablePool};

const PRELUDE: &str = include_str!("quickjs_upstream/prelude.js");

async fn run_upstream_test(test: &str) {
    let code = format!("{PRELUDE}\n{test}");
    let node = CodeNode::from_doc(&NodeDoc::new("c", KIND, serde_json::json!({ "code": code }))).unwrap();
    match node.run(NodeContext::for_test("c", VariablePool::new())).await {
        Ok(NodeOutcome::Completed(output)) => {
            assert_eq!(output.outputs.get("ok"), Some(&Value::Bool(true)), "{output:?}");
        }
        other => panic!("upstream regression test failed: {other:?}"),
    }
}

/// Upstream fix b15a5f1.
#[tokio::test]
async fn map_and_set_clear_do_not_use_freed_records() {
    run_upstream_test(include_str!("quickjs_upstream/map_set_clear.js")).await;
}

/// Upstream fix b3f3934.
#[tokio::test]
async fn finalization_registry_unregister_does_not_use_freed_entries() {
    run_upstream_test(include_str!("quickjs_upstream/finalization_registry_unregister.js")).await;
}

/// Upstream fix 9520aeb.
#[tokio::test]
async fn generator_captured_in_its_prologue_stays_alive() {
    run_upstream_test(include_str!("quickjs_upstream/generator_prologue.js")).await;
}

/// Upstream fix 691775b.
#[tokio::test]
async fn direct_eval_past_the_closure_variable_limit_is_a_syntax_error() {
    run_upstream_test(include_str!("quickjs_upstream/eval_closure_var_limit.js")).await;
}

/// Upstream fix 4589fdb.
#[tokio::test]
async fn direct_eval_in_an_empty_argument_scope_is_compiled_correctly() {
    run_upstream_test(include_str!("quickjs_upstream/eval_empty_argument_scope.js")).await;
}

/// Upstream fix 16ae782.
#[tokio::test]
async fn long_substring_interned_as_an_atom_is_terminated() {
    run_upstream_test(include_str!("quickjs_upstream/atom_string_slice.js")).await;
}
