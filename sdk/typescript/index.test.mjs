// Tests for tool result images: node --test
import assert from "node:assert/strict";
import { PassThrough } from "node:stream";
import { test } from "node:test";

import { mkdtemp, readFile as readText, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";

import { Plugin, PluginError, fileOut, readFile, toolContext, toolResult } from "./index.mjs";

const PNG = Buffer.from("hello");

/** Send `messages` to a plugin and collect its replies until every request with an id is answered. */
async function exchange(plugin, messages) {
  const input = new PassThrough();
  const output = new PassThrough();
  const replies = [];
  let buffered = "";
  const expected = messages.filter((m) => m.id !== undefined).length;
  const done = new Promise((resolve) => {
    output.on("data", (chunk) => {
      buffered += chunk.toString();
      let newline;
      while ((newline = buffered.indexOf("\n")) >= 0) {
        replies.push(JSON.parse(buffered.slice(0, newline)));
        buffered = buffered.slice(newline + 1);
      }
      if (replies.length >= expected) resolve();
    });
  });
  const running = plugin.run({ input, output });
  for (const m of messages) input.write(JSON.stringify({ jsonrpc: "2.0", ...m }) + "\n");
  await done;
  input.end();
  await running;
  return replies;
}

function screenPlugin(images) {
  return new Plugin("screen").tool({ name: "shot" }, async () => ({ text: "800x600", images }));
}

const call = { id: "t", method: "tool.call", params: { name: "shot", arguments: {} } };

test("images are sent to hosts that announce tool_images", async () => {
  const replies = await exchange(screenPlugin([{ media_type: "image/png", data: PNG }, { url: "https://x/a.png" }]), [
    { id: "i", method: "initialize", params: { features: ["tool_images"] } },
    call,
  ]);
  const reply = replies.find((r) => r.id === "t");
  assert.deepEqual(reply.result, {
    text: "800x600",
    is_error: false,
    images: [{ media_type: "image/png", data_base64: PNG.toString("base64") }, { url: "https://x/a.png" }],
  });
});

test("images are dropped with a note for older hosts", async () => {
  const replies = await exchange(screenPlugin([{ media_type: "image/png", data_base64: "aGVsbG8=" }]), [
    { id: "i", method: "initialize", params: {} },
    call,
  ]);
  const reply = replies.find((r) => r.id === "t");
  assert.equal(reply.result.images, undefined);
  assert.equal(reply.result.text, "800x600\n[1 image(s) omitted: the graphrt host does not support image tool results]");
});

test("invalid images fail the call", async () => {
  const replies = await exchange(screenPlugin([{ media_type: "image/bmp", data_base64: "aGVs" }]), [
    { id: "i", method: "initialize", params: { features: ["tool_images"] } },
    call,
  ]);
  const reply = replies.find((r) => r.id === "t");
  assert.equal(reply.error.data.kind, "invalid_output");
  assert.match(reply.error.message, /image\/bmp/);
});

test("results above the host's line limit are reported, not sent", async () => {
  const big = Buffer.alloc(4096, 1);
  const replies = await exchange(screenPlugin([{ media_type: "image/png", data: big }]), [
    { id: "i", method: "initialize", params: { features: ["tool_images"], max_message_bytes: 2048 } },
    call,
  ]);
  const reply = replies.find((r) => r.id === "t");
  assert.equal(reply.error.data.kind, "message_too_large");
});

test("toolResult validates limits", () => {
  assert.deepEqual(toolResult("hi"), { text: "hi", is_error: false });
  const five = Array.from({ length: 5 }, () => ({ url: "https://x/a.png" }));
  assert.throws(() => toolResult({ text: "", images: five }), PluginError);
  assert.throws(() => toolResult({ text: "", images: [{ url: "http://x/a.png" }] }), /https/);
  assert.throws(() => toolResult({ text: "", images: [{ media_type: "image/png", data_base64: "%%%" }] }), /base64/);
  const huge = "A".repeat(((5 * 1024 * 1024) / 3 + 1) * 4);
  assert.throws(() => toolResult({ text: "", images: [{ media_type: "image/png", data_base64: huge }] }), /limit/);
});

test("tool handlers receive the call context as a second argument", async () => {
  const plugin = new Plugin("db")
    .tool({ name: "who" }, async (_args, context) => context.secrets.user_jwt ?? "anonymous")
    .tool({ name: "legacy" }, async (args) => `legacy ${args.n}`);
  const replies = await exchange(plugin, [
    { id: "i", method: "initialize", params: { features: ["tool_images", "tool_context"] } },
    { id: "a", method: "tool.call", params: { name: "who", arguments: {}, context: { secrets: { user_jwt: "eyJ-1", n: 7 } } } },
    { id: "b", method: "tool.call", params: { name: "who", arguments: {} } },
    { id: "c", method: "tool.call", params: { name: "legacy", arguments: { n: 1 }, context: { secrets: { user_jwt: "eyJ-1" } } } },
  ]);
  const text = (id) => replies.find((r) => r.id === id).result.text;
  assert.equal(text("a"), "eyJ-1");
  assert.equal(text("b"), "anonymous");
  assert.equal(text("c"), "legacy 1");
});

test("toolContext keeps only string secrets", () => {
  assert.deepEqual(toolContext(undefined), { secrets: {} });
  assert.deepEqual(toolContext({ secrets: ["x"] }), { secrets: {} });
  assert.deepEqual(toolContext({ secrets: { a: "1", b: 2 } }), { secrets: { a: "1" } });
  assert.ok(Object.isFrozen(toolContext({ secrets: { a: "1" } }).secrets));
});

test("node requests carry the workflow and run folders, null when the host does not send them", async () => {
  const plugin = new Plugin("where").node("where.dirs", async (_ctx, req) => ({
    outputs: { workflowDir: req.workflowDir, runDir: req.runDir },
  }));
  const run = (id, extra) => ({
    id,
    method: "node.run",
    params: { request_id: id, kind: "where.dirs", node_id: "n", attempt: 1, config: {}, ...extra },
  });
  const replies = await exchange(plugin, [
    { id: "i", method: "initialize", params: {} },
    run("a", { workflow_dir: "/shop/workflows", run_dir: "/shop" }),
    run("b", {}),
  ]);
  assert.deepEqual(replies.find((r) => r.id === "a").result.outputs, { workflowDir: "/shop/workflows", runDir: "/shop" });
  assert.deepEqual(replies.find((r) => r.id === "b").result.outputs, { workflowDir: null, runDir: null });
});

test("files in the config are read and returned files are described", async () => {
  const dir = await mkdtemp(join(tmpdir(), "graphrt-sdk-"));
  try {
    const source = join(dir, "doc.txt");
    await writeFile(source, "hello");
    const plugin = new Plugin("files").node("files.upper", async (_ctx, req) => {
      const text = (await readFile(req.config.doc)).toString().toUpperCase();
      if (req.outputDir) {
        await writeFile(req.outputPath("../up.txt"), text);
        return { outputs: { file: fileOut({ path: req.outputPath("up.txt"), mime: "text/plain" }) } };
      }
      return { outputs: { file: fileOut({ data: Buffer.from(text), name: "up.txt" }) } };
    });
    const run = (id, doc, extra) => ({
      id,
      method: "node.run",
      params: { request_id: id, kind: "files.upper", node_id: "n", attempt: 1, config: { doc }, ...extra },
    });
    const replies = await exchange(plugin, [
      { id: "i", method: "initialize", params: {} },
      run("a", { $file: true, name: "doc.txt", path: source }, { output_dir: dir }),
      run("b", { $file: true, name: "doc.txt", data_base64: Buffer.from("inline").toString("base64") }, {}),
      run("c", { $file: true, name: "doc.txt", reference: "workspace:doc.txt" }, {}),
    ]);
    const byPath = replies.find((r) => r.id === "a").result.outputs.file.$file_out;
    assert.deepEqual(byPath, { path: join(dir, "up.txt"), mime: "text/plain" });
    assert.equal(await readText(byPath.path, "utf8"), "HELLO");
    const inline = replies.find((r) => r.id === "b").result.outputs.file.$file_out;
    assert.equal(Buffer.from(inline.data_base64, "base64").toString(), "INLINE");
    const error = replies.find((r) => r.id === "c").error;
    assert.equal(error.data.kind, "invalid_input");
    assert.match(error.message, /files: \[read\]/);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test("fileOut takes exactly one source", () => {
  assert.throws(() => fileOut({}), PluginError);
  assert.throws(() => fileOut({ path: "a.png", data: Buffer.from("x") }), PluginError);
  assert.deepEqual(fileOut({ data: Buffer.from("hi") }), { $file_out: { data_base64: "aGk=" } });
});
