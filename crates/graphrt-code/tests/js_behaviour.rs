//! Pins what users can see of the JavaScript engine (number and date formatting, JSON,
//! error messages and line numbers, regular expressions, async ordering, builtins), so
//! an engine upgrade that changes any of it fails here instead of in a workflow.
//! The values were the same with rquickjs 0.14 and 0.15, except `e12` (see there).

#![cfg(feature = "js")]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::collections::BTreeMap;

use graphrt_code::{CodeNode, KIND};
use graphrt_core::VariablePool;
use graphrt_core::dsl::NodeDoc;
use graphrt_core::node::{Node, NodeContext, NodeOutcome};

const PROBE: &str = include_str!("js_behaviour/probe.js");

#[tokio::test]
async fn engine_behaviour_is_unchanged() {
    let expected: BTreeMap<&str, &str> = [
        // async code
        ("a1", "1,2,m,after"),
        ("a2", "[\"rejected\",\"fulfilled\"]"),
        ("a3", "2"),
        ("a4", "1,2"),
        ("a5", "function"),
        ("a6", "function"),
        // dates (UTC only)
        ("d1", "2026-12-25T13:05:09.007Z"),
        ("d2", "\"2026-12-25T13:05:09.007Z\""),
        ("d3", "Fri, 25 Dec 2026 13:05:09 GMT"),
        ("d4", "1798156800000"),
        ("d6", "1798167600000"),
        ("d7", "NaN"),
        ("d10", "NaN"),
        // error messages and line numbers
        ("e1", "TypeError: cannot read property 'x' of null"),
        ("e1s", "at main (<input>:40:11)"),
        ("e2", "ReferenceError: undefinedThing is not defined"),
        ("e3", "TypeError: not a function"),
        ("e4", "SyntaxError: unexpected token in expression: ';'"),
        ("e5", "RangeError: invalid array length"),
        ("e6", "RangeError: Maximum call stack size exceeded"),
        ("e7", "TypeError: cannot read property 'y' of undefined"),
        ("e8", "at main (<input>:48:19)"),
        ("e9", "RangeError: cannot convert to BigInt: not an integer"),
        ("e10", "RangeError: invalid repeat count"),
        ("e11", "1"),
        // rquickjs 0.14: "RangeError: invalid string length"
        ("e12", "RangeError: string too long"),
        ("e13", "true"),
        // JSON in and out
        ("j1", "{\"a\":[1,\"x\",null,true],\"b\":{\"c\":1.5},\"e\":\"\u{2028}\\ud800\"}"),
        ("j2", "{\n  \"2\": 4,\n  \"10\": 3,\n  \"z\": 1,\n  \"a\": 2\n}"),
        ("j3", "{\"big\":12345678901234567000,\"neg\":0,\"exp\":1000}"),
        ("j4", "SyntaxError: Expected property name or '}' in JSON at position 1 (line 1 column 2)"),
        ("j5", "SyntaxError: Expected property name or '}' in JSON at position 7 (line 1 column 8)"),
        ("j6", "TypeError: circular reference"),
        ("j7", "TypeError: BigInt are forbidden in JSON.stringify"),
        ("j8", "function"),
        // other builtins
        ("m1", "undefined"),
        ("m2", "{\"odd\":[1,3],\"even\":[2]}"),
        ("m3", "function"),
        ("m4", "[1,2,3]"),
        ("m5", "function"),
        ("m6", "abx|y"),
        ("m7", "function"),
        ("m8", "function"),
        ("m9", "function"),
        ("m10", "function"),
        ("m11", "2"),
        ("m12", "SS2"),
        ("m13", "object|function|function"),
        // numbers
        ("n1", "0.30000000000000004"),
        ("n2", "1234567.89"),
        ("n3", "1e+21"),
        ("n4", "123.5"),
        ("n5", "ff"),
        ("n6", "1234567.891"),
        ("n7", "1234567.891"),
        ("n8", "0|true"),
        ("n9", "9007199254740992"),
        ("n10", "1.23e-6"),
        ("n11", "18446744073709551616"),
        ("n12", "undefined"),
        ("n13", "1e-7"),
        // regular expressions
        ("r1", "25/12/2026"),
        ("r2", "[\"1\",\"22\",\"333\"]"),
        ("r3", "{\"y\":\"2026\"}"),
        ("r4", "true"),
        ("r5", "[\"a\",\"b\",\"c\"]"),
        ("r6", "true"),
        ("r7", "[1,3]"),
        ("r8", "42"),
        ("r9", "bbb"),
        ("r10", "SyntaxError: expecting ')'"),
        ("r11", "true"),
        ("r12", "function"),
    ]
    .into_iter()
    .collect();

    let node = CodeNode::from_doc(&NodeDoc::new("c", KIND, serde_json::json!({ "code": PROBE }))).unwrap();
    let output = match node.run(NodeContext::for_test("c", VariablePool::new())).await {
        Ok(NodeOutcome::Completed(output)) => output,
        other => panic!("probe did not complete: {other:?}"),
    };
    let actual: BTreeMap<&str, &str> = output
        .outputs
        .iter()
        .map(|(key, value)| (key, value.as_str().unwrap_or_else(|| panic!("`{key}` is not a string: {value:?}"))))
        .collect();
    assert_eq!(actual, expected);
}
