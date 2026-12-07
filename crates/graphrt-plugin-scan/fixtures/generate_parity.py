#!/usr/bin/env python3
"""Writes fixtures/parity/community-manifest.json: manifests and whether the community rules accept them.

The same file is read by tests/parity.rs (this crate) and by fixtures/parity/run-node.mjs, which runs it against
`community-manifest.mjs` of Graphrt/graphrt-plugins. A change to either implementation that makes them disagree
fails the test of the side that did not change.
"""
import copy, json, subprocess, sys

NAME = "acme"
BASE = {
    "name": NAME, "version": "1.0.0", "description": "A test plugin", "runtime": "process", "command": "node",
    "args": ["plugin.mjs"], "checksums": {"plugin.mjs": "0" * 64},
    "permissions": {"network": False, "secrets": False, "env": []},
    "nodes": [{"kind": "acme.hello", "title": "Hello", "description": "Says hello"}],
}
cases = []

def case(name, patch=None, runtime_ok=True, text_ok=True, node_runtime_ok=None, node_text_ok=None, note=None, rust_text_class=None):
    manifest = copy.deepcopy(BASE)
    for key, value in (patch or {}).items():
        if value is None:
            manifest.pop(key, None)
        else:
            manifest[key] = value
    entry = {"name": name, "plugin": NAME, "manifest": manifest, "expect": {"runtime_ok": runtime_ok, "text_ok": text_ok}}
    if node_runtime_ok is not None or node_text_ok is not None:
        entry["node_expect"] = {"runtime_ok": runtime_ok if node_runtime_ok is None else node_runtime_ok,
                                "text_ok": text_ok if node_text_ok is None else node_text_ok}
        entry["divergence"] = note
    if rust_text_class:
        entry["rust_text_class"] = rust_text_class
    cases.append(entry)

case("accepts-a-plain-node-plugin")
case("accepts-empty-env-and-false-flags", {"env": {}, "inherit_env": False, "allow_unprefixed_kinds": False})
case("accepts-cjs-and-js-entrypoints", {"args": ["lib/main.cjs"], "checksums": {"lib/main.cjs": "0" * 64}})
case("rejects-other-runtime", {"runtime": "wasm"}, runtime_ok=False)
case("rejects-missing-runtime", {"runtime": None}, runtime_ok=False)
case("rejects-command-sh", {"command": "sh"}, runtime_ok=False)
case("rejects-command-python", {"command": "python3", "args": ["main.py"]}, runtime_ok=False)
case("rejects-two-args", {"args": ["--require", "x.js", "plugin.mjs"]}, runtime_ok=False)
case("rejects-no-args", {"args": []}, runtime_ok=False)
case("rejects-non-array-args", {"args": "plugin.mjs"}, runtime_ok=False)
case("rejects-non-string-arg", {"args": [1]}, runtime_ok=False)
case("rejects-node-flag", {"args": ["-e"]}, runtime_ok=False)
case("rejects-absolute-entrypoint", {"args": ["/etc/x.mjs"]}, runtime_ok=False)
case("rejects-parent-entrypoint", {"args": ["../x.mjs"]}, runtime_ok=False)
case("rejects-dot-segment-entrypoint", {"args": ["./x.mjs"]}, runtime_ok=False)
case("rejects-backslash-entrypoint", {"args": ["a\\b.mjs"]}, runtime_ok=False)
case("rejects-empty-segment-entrypoint", {"args": ["a//b.mjs"]}, runtime_ok=False)
case("rejects-typescript-entrypoint", {"args": ["x.ts"], "checksums": {"x.ts": "0" * 64}}, runtime_ok=False)
case("rejects-unpinned-entrypoint", {"checksums": {"other.mjs": "0" * 64}}, runtime_ok=False)
case("unpinned-manifest-is-fine-before-the-rebuild", {"checksums": None}, runtime_ok=True,
     node_runtime_ok=False, note="the marketplace rebuild writes the pins, so a raw submission has none; the Rust side accepts it, the release script does not")
case("rejects-process-env", {"env": {"NODE_OPTIONS": "--require x"}}, runtime_ok=False)
case("rejects-inherit-env", {"inherit_env": True}, runtime_ok=False)
case("rejects-cwd", {"cwd": "."}, runtime_ok=False)
case("rejects-unprefixed-kinds", {"allow_unprefixed_kinds": True}, runtime_ok=False)
case("rejects-bidi-override-in-description", {"description": "fine ‮ evil"}, text_ok=False)
case("rejects-zero-width-space", {"description": "a​b"}, text_ok=False)
case("rejects-bom-in-description", {"description": "﻿x"}, text_ok=False)
case("rejects-soft-hyphen", {"description": "a­b"}, text_ok=False)
case("rejects-line-separator", {"description": "a b"}, text_ok=False)
case("rejects-newline-in-description", {"description": "a\nb"}, text_ok=False)
case("rejects-c1-control", {"description": "a\u0085b"}, text_ok=False)
case("rejects-angle-brackets", {"description": "<b>x</b>"}, text_ok=False, rust_text_class="review")
case("rejects-only-the-arrow-sign", {"description": "A -> B"}, text_ok=False, rust_text_class="review")
case("rejects-comparison-in-a-schema-text", {"nodes": [{"kind": "acme.x", "config_schema": {"type": "object", "properties": {"a": {"type": "string", "description": "Total>1000000"}}}}]}, text_ok=False, rust_text_class="review")
case("rejects-invisible-and-angle-together-as-invisible", {"description": "<b>\u202e</b>"}, text_ok=False, rust_text_class="block")
case("rejects-arabic-number-sign-cf", {"description": "a\u0890b"}, text_ok=False, rust_text_class="block")
case("accepts-emoji-and-cjk", {"description": "天気 \U0001F324 forecast"})
case("accepts-150-astral-characters", {"description": "\U0001F324" * 150})
case("rejects-151-astral-characters", {"description": "\U0001F324" * 151}, text_ok=False)
case("accepts-300-characters", {"description": "a" * 300})
case("rejects-301-characters", {"description": "a" * 301}, text_ok=False)
case("rejects-description-not-a-string", {"description": 5}, text_ok=False)
case("accepts-missing-description", {"description": None})
case("rejects-nodes-missing", {"nodes": None}, text_ok=False)
case("rejects-nodes-not-array", {"nodes": {}}, text_ok=False)
case("rejects-node-not-object", {"nodes": ["x"]}, text_ok=False)
case("rejects-kind-without-prefix", {"nodes": [{"kind": "other.hello"}]}, text_ok=False)
case("rejects-kind-only-prefix", {"nodes": [{"kind": "acme."}]}, text_ok=False)
case("rejects-kind-too-long", {"nodes": [{"kind": "acme." + "a" * 124}]}, text_ok=False)
case("accepts-kind-at-limit", {"nodes": [{"kind": "acme." + "a" * 123}]})
case("rejects-long-node-title", {"nodes": [{"kind": "acme.x", "title": "t" * 101}]}, text_ok=False)
case("rejects-long-node-description", {"nodes": [{"kind": "acme.x", "description": "t" * 1001}]}, text_ok=False)
case("rejects-markup-in-schema-description", {"nodes": [{"kind": "acme.x", "config_schema": {"type": "object", "properties": {"a": {"type": "string", "description": "<img>"}}}}]}, text_ok=False, rust_text_class="review")
deep = {"description": "<script>x</script>"}
for _ in range(70):
    deep = {"properties": deep}
case("rejects-markup-70-levels-deep-in-a-schema", {"nodes": [{"kind": "acme.x", "config_schema": deep}]}, text_ok=False, rust_text_class="review")
case("rejects-long-schema-title", {"nodes": [{"kind": "acme.x", "config_schema": {"title": "t" * 1001}}]}, text_ok=False)
case("accepts-schema-property-named-description", {"nodes": [{"kind": "acme.x", "config_schema": {"type": "object", "properties": {"description": {"type": "string"}}}}]})
case("accepts-tools", {"tools": [{"name": "get_weather-1", "description": "Gets weather", "parameters": {"type": "object"}}]})
case("rejects-tool-name-with-space", {"tools": [{"name": "get weather"}]}, text_ok=False)
case("rejects-tool-name-too-long", {"tools": [{"name": "a" * 65}]}, text_ok=False)
case("rejects-tool-name-missing", {"tools": [{"description": "x"}]}, text_ok=False)
case("rejects-tools-not-array", {"tools": "x"}, text_ok=False)
case("rejects-network-not-bool", {"permissions": {"network": "yes"}}, text_ok=False)
case("rejects-secrets-not-bool", {"permissions": {"secrets": 1}}, text_ok=False)
case("accepts-valid-env-names", {"permissions": {"env": ["API_KEY", "X1", "A_B_C"]}})
case("rejects-lower-case-env-name", {"permissions": {"env": ["api_key"]}}, text_ok=False)
case("rejects-env-name-starting-with-digit", {"permissions": {"env": ["1KEY"]}}, text_ok=False)
case("rejects-env-not-array", {"permissions": {"env": "API_KEY"}}, text_ok=False)
case("rejects-65-env-names", {"permissions": {"env": [f"K{i}" for i in range(65)]}}, text_ok=False)
case("accepts-64-env-names", {"permissions": {"env": [f"K{i}" for i in range(64)]}})
case("rejects-permissions-not-object", {"permissions": []}, text_ok=False)
# The Cf (format) characters of the Node used for the fixture, as ranges, so the Rust table can be compared.
cf = subprocess.run(["node", "-e", """
const out = []; let start = -1;
for (let cp = 0; cp <= 0x10ffff; cp++) {
  const hit = /\\p{Cf}/u.test(String.fromCodePoint(cp));
  if (hit && start < 0) start = cp;
  if (!hit && start >= 0) { out.push([start, cp - 1]); start = -1; }
}
console.log(JSON.stringify(out));"""], capture_output=True, text=True, check=True).stdout
json.dump({"plugin": NAME, "node_cf_ranges": json.loads(cf), "cases": cases}, open(sys.argv[1], "w"), indent=1, ensure_ascii=True)
print(len(cases), "cases")
