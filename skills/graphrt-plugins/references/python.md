# Process plugins in Python and TypeScript

A process plugin is a program that speaks JSON-RPC 2.0, one JSON message per
line, over stdin and stdout. graphrt starts it on first use and reuses it.
The SDKs handle the protocol: `graphrt_plugin.py` (Python 3.9+, standard
library only) and `graphrt-plugin.mjs` (Node.js). `graphrt plugin new`
vendors the right file into the plugin folder.

## A Python plugin with a node and a tool

A node that branches by a handle, streams a field, and a tool for agents.

<!-- check: file wordcount/graphrt-plugin.json -->
```json
{
  "name": "wordcount",
  "version": "0.1.0",
  "description": "Counts words",
  "runtime": "process",
  "command": "python3",
  "args": ["-u", "plugin.py"],
  "limits": { "timeout_ms": 10000 },
  "nodes": [
    {
      "kind": "wordcount.count",
      "title": "Count words",
      "category": "transform",
      "config_schema": {
        "type": "object",
        "properties": {
          "text": { "type": "string" },
          "limit": { "type": "integer" }
        },
        "required": ["text"],
        "additionalProperties": false
      },
      "outputs": [
        { "name": "words", "type": "integer" },
        { "name": "progress", "type": "string", "streaming": true }
      ],
      "handles": { "kind": "fixed", "handles": ["short", "long"] }
    }
  ],
  "tools": [
    {
      "name": "count",
      "description": "Count the words of a text",
      "parameters": { "type": "object", "properties": { "text": { "type": "string" } }, "required": ["text"] },
      "effects": ["read"]
    }
  ]
}
```

<!-- check: file wordcount/plugin.py -->
```python
from graphrt_plugin import Plugin, PluginError

plugin = Plugin("wordcount")


def to_int(value, default):
    # Templates send numbers as strings, and empty strings happen.
    if value is None or value == "":
        return default
    try:
        return int(value)
    except (TypeError, ValueError):
        raise PluginError("`limit` must be a whole number", kind="invalid_input")


@plugin.node("wordcount.count")
async def count(ctx, req):
    text = req.config.get("text")
    if not isinstance(text, str):
        raise PluginError("`text` must be a string", kind="invalid_input")
    limit = to_int(req.config.get("limit"), 10)
    words = len(text.split())
    await ctx.chunk("progress", f"{words} words")
    return {"outputs": {"words": words}, "branch": "short" if words <= limit else "long"}


@plugin.tool("count", description="Count the words of a text",
             parameters={"type": "object", "properties": {"text": {"type": "string"}}, "required": ["text"]})
async def count_tool(args):
    words = len(str(args.get("text", "")).split())
    return {"text": str(words), "data": {"words": words}}


if __name__ == "__main__":
    plugin.run()
```

A workflow that branches on the node's handles and calls the tool directly
with a `tool` node. A `tool` node has only the `source` handle, so branching
happens on the plugin node:

<!-- check: workflow words.yaml --plugins wordcount -->
```yaml
version: "1"
name: words
graph:
  nodes:
    - id: start
      type: start
      variables:
        - { variable: text, type: paragraph, required: true }
    - id: count
      type: wordcount.count
      text: "{{#start.text#}}"
      limit: "3"
    - { id: short, type: answer, answer: "short, {{#count.words#}} words" }
    - id: tool
      type: tool
      provider_id: wordcount
      tool_name: count
      tool_parameters:
        text: { type: mixed, value: "{{#start.text#}}" }
    - { id: long, type: answer, answer: "long, the tool says {{#tool.text#}}" }
  edges:
    - { source: start, target: count }
    - { source: count, target: short, handle: short }
    - { source: count, target: tool, handle: long }
    - { source: tool, target: long }
```

<!-- check: sh -->
```sh
graphrt plugin new scaffold --lang python && cp scaffold/graphrt_plugin.py wordcount/
graphrt run words.yaml --plugins wordcount --input text="one two"
# => short, 2 words
graphrt run words.yaml --plugins wordcount --input text="one two three four five"
# => long, the tool says 5
```

## The Python SDK

- `@plugin.node("<name>.<kind>")` handlers are `async def handler(ctx, req)`.
  `req.config` is the node config with templates already resolved. Return
  `{"outputs": {...}}`, plus `"branch": "<handle>"` for a node with fixed
  handles.
- `await ctx.chunk(field, text)` streams a `streaming` output,
  `await ctx.progress(name, data)` reports progress, `ctx.log(message)` logs.
- `raise PluginError(message, kind="invalid_input")` fails the node with that
  error type. `kind` becomes the run's `error_type`.
- `@plugin.tool(name, description=..., parameters=...)` handlers take
  `(args)` or `(args, context)`. `context.secrets` holds values from an
  agent's `tool_context`, only for trusted plugins with
  `permissions.secrets`. Return `{"text": ..., "data": {...}}`, and images as
  `{"media_type": "image/png", "data": bytes}` in `images`.
- Pause for a person: return `pause(kind, data, state)` and read
  `req.resume` when the run is resumed.
- Files (manifest `permissions.files`): `read_file(req.config["image"])` reads
  a file value, `file_out(req.output_path("out.png"), mime="image/png")`
  returns one.
- Never `print()`. Use stderr or `ctx.log`.

## Python packages

Declare the interpreter and a hashed lockfile, and graphrt provisions both
with `uv`, also on hosts without Python:

<!-- check: skip a manifest fragment -->
```json
{
  "command": "python",
  "args": ["-u", "plugin.py"],
  "environment": { "python": "3.12.8", "lockfile": "requirements.txt" }
}
```

<!-- check: skip needs uv and network -->
```sh
uv pip compile --generate-hashes --python-version 3.12 requirements.in -o requirements.txt
```

`command` must then be `python` or `python3`. Every package is pinned with
`==` and a `--hash`.

## TypeScript and JavaScript

`graphrt plugin new acme --lang typescript` gives `plugin.mjs` and the SDK
file `graphrt-plugin.mjs`. A plugin with one node:

<!-- check: file upper/graphrt-plugin.json -->
```json
{
  "name": "upper",
  "version": "0.1.0",
  "runtime": "process",
  "command": "node",
  "args": ["plugin.mjs"],
  "nodes": [
    {
      "kind": "upper.text",
      "title": "Uppercase",
      "config_schema": { "type": "object", "properties": { "text": { "type": "string" } }, "required": ["text"] },
      "outputs": [{ "name": "text", "type": "string" }]
    }
  ]
}
```

<!-- check: file upper/plugin.mjs -->
```js
import { Plugin, PluginError } from "./graphrt-plugin.mjs";

new Plugin("upper")
  .node("upper.text", async (ctx, req) => {
    if (typeof req.config.text !== "string") {
      throw new PluginError("`text` must be a string", { kind: "invalid_input" });
    }
    return { outputs: { text: req.config.text.toUpperCase() } };
  })
  .run();
```

<!-- check: workflow shout.yaml --plugins upper -->
```yaml
version: "1"
name: shout
graph:
  nodes:
    - { id: start, type: start, variables: [{ variable: text, type: text-input, required: true }] }
    - { id: up, type: upper.text, text: "{{#start.text#}}" }
    - { id: answer, type: answer, answer: "{{#up.text#}}" }
  edges:
    - { source: start, target: up }
    - { source: up, target: answer }
```

<!-- check: sh -->
```sh
graphrt plugin new scaffold-js --lang typescript && cp scaffold-js/graphrt-plugin.mjs upper/
graphrt run shout.yaml --plugins upper --input text=hello
# => HELLO
```

`PluginError(message, { kind, retryable, retryAfterMs })` fails the node.
Never `console.log`: it writes to stdout. Use `console.error`.

## Rust process plugins

`graphrt plugin new acme --lang rust` gives a Cargo project on
`graphrt-plugin-sdk`. Build it with `cargo build --release`, and the manifest
points `command` at the binary inside the plugin folder. Pin it with
`checksums` when you ship it.
