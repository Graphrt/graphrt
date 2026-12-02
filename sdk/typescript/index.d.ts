/** Protocol version implemented by this SDK. */
export declare const PROTOCOL_VERSION: 1;
/** Default line limit; the host announces its own in `initialize`. */
export declare const MAX_MESSAGE_BYTES: number;

/** Error reported to the host as a failed node. */
export declare class PluginError extends Error {
  constructor(message: string, options?: { kind?: string; retryable?: boolean; retryAfterMs?: number });
  kind: string;
  retryable: boolean;
  retryAfterMs?: number;
}

export interface Resume {
  /** State returned with `pause(...)`. */
  state: unknown;
  /** Host-supplied input (e.g. a submitted form), or null. */
  input: unknown;
}

export interface RunRequest {
  requestId: string;
  kind: string;
  nodeId: string;
  attempt: number;
  /**
   * `<run_id>:<exec_id>`: the same for every attempt and re-execution of this
   * node execution; key external side effects on it. Empty with older hosts.
   */
  idempotencyKey: string;
  /** Node config with variables resolved by the host. */
  config: Record<string, any>;
  resume: Resume | null;
  /**
   * Absolute folder of the workflow file, for paths the config gives relative
   * to it. `null` when the host does not know (a served workflow) or is an older one.
   */
  workflowDir: string | null;
  /** Folder the run was started in (`graphrt run`), `null` when unknown. */
  runDir: string | null;
  /**
   * Directory of this request where a process plugin with
   * `permissions.files: [write]` writes the files it returns (removed by the
   * host afterwards). `null` for other plugins and older hosts.
   */
  outputDir: string | null;
  /** Path in `outputDir` for a file named `name`; throws without an output directory. */
  outputPath(name: string): string;
}

/** A file value in a node's config, as sent to plugins with `permissions.files: [read]`. */
export interface FileValue {
  $file: true;
  name: string;
  kind?: string;
  mime_type?: string | null;
  size?: number;
  extension?: string | null;
  /** Read only copy (process plugins). */
  path?: string;
  /** The bytes (HTTP and WebAssembly plugins). */
  data_base64?: string;
}

/** A file a node returns; the host stores it and puts a file value in its place. */
export interface FileOut {
  $file_out: { path?: string; data_base64?: string; name?: string; mime?: string };
}

export declare const NODE_FILES_FEATURE: "node_files";
export declare const FILE_OUT_KEY: "$file_out";
/** Bytes of a file value in a node's config. */
export declare function readFile(value: unknown): Promise<Buffer>;
/** A file to return in `outputs`: exactly one of `path` and `data`. */
export declare function fileOut(file: { path?: string; data?: Uint8Array; name?: string; mime?: string }): FileOut;

export interface RunResult {
  outputs: Record<string, unknown>;
  branch?: string | null;
  writes?: Array<{ selector: string[] | string; value: unknown }>;
  usage?: { prompt_tokens: number; completion_tokens: number; total_tokens: number; cost_micros?: number };
  metadata?: Record<string, unknown>;
}

export interface PauseResult {
  pause: { kind: string; data: unknown; state: unknown };
}

export declare function pause(kind: string, data?: unknown, state?: unknown): PauseResult;

export declare class RunContext {
  readonly requestId: string;
  /** Stream text for output `field`. */
  chunk(field: string, text: string): void;
  /** Report structured progress. */
  progress(name: string, data?: unknown): void;
  /** Send a log line to the host. */
  log(message: string, level?: "debug" | "info" | "warn" | "error"): void;
  /** Fired when the host cancels this request. */
  readonly signal: AbortSignal;
  readonly cancelled: boolean;
}

export interface ToolSpec {
  name: string;
  description?: string;
  parameters?: Record<string, unknown>;
  /**
   * What a call does besides answering. An agent asks a person before a call of
   * a `send` or `pay` tool unless the workflow auto approves it. Declare them in
   * the manifest too: the host keeps the manifest's effects.
   */
  effects?: Array<"read" | "write" | "send" | "pay">;
}

/** Feature a host lists in `initialize` when tool results may carry `images`. */
export declare const TOOL_IMAGES_FEATURE: "tool_images";
/** Feature a host lists in `initialize` when `tool.call` may carry a `context`. */
export declare const TOOL_CONTEXT_FEATURE: "tool_context";

/**
 * Per-call values from the host, outside the model-written arguments (`tool.call`
 * `context`). `secrets` is empty unless the plugin requests `permissions.secrets`
 * and the operator trusts it.
 */
export interface ToolContext {
  readonly secrets: Readonly<Record<string, string>>;
}

/** Normalize a `tool.call` `context` (missing or malformed parts become empty). */
export declare function toolContext(context: unknown): ToolContext;

export type ToolHandler = (args: Record<string, any>, context: ToolContext) => ToolResult | Promise<ToolResult>;
export declare const MAX_TOOL_IMAGES: number;
export declare const MAX_TOOL_IMAGE_BYTES: number;
export declare const TOOL_IMAGE_MEDIA_TYPES: string[];

export type ToolImageMediaType = "image/png" | "image/jpeg" | "image/webp" | "image/gif";

/** An image shown to the model with a tool result (at most 4; 5 MiB each). */
export type ToolImage =
  | { media_type: ToolImageMediaType; data_base64: string }
  | { media_type: ToolImageMediaType; data: Uint8Array }
  | { url: string };

export type ToolResult = string | { text: string; data?: unknown; is_error?: boolean; images?: ToolImage[] };

/** Normalize a handler result into a `tool.call` result (images dropped with a note for older hosts). */
export declare function toolResult(
  result: ToolResult | null | undefined,
  options?: { hostSupportsImages?: boolean },
): { text: string; data?: unknown; is_error: boolean; images?: Array<{ media_type: string; data_base64: string } | { url: string }> };

export type NodeHandler = (
  ctx: RunContext,
  req: RunRequest,
) => RunResult | PauseResult | Record<string, unknown> | void | Promise<RunResult | PauseResult | Record<string, unknown> | void>;

export declare class Plugin {
  constructor(name: string);
  readonly name: string;
  node(kind: string, handler: NodeHandler, descriptor?: Record<string, unknown>): this;
  tool(spec: ToolSpec, handler: ToolHandler): this;
  run(options?: { input?: NodeJS.ReadableStream; output?: NodeJS.WritableStream }): Promise<void>;
}
