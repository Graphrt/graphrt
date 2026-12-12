# Graphrt documentation

Start with the [project README](../README.md) for install and a first workflow.
[Compatibility](compatibility.md) lists which versions of the runtime, SDK,
desktop app and plugins work together, and which surfaces are stable or preview.

[Stability](stability.md) says which surfaces are stable from 1.0 and which
are preview (may change in a minor release).

[Upgrading to 1.0](upgrading.md) lists the breaking changes from 0.6 and the
format version of every store, and how stores of 0.6 move to 1.0.

## Writing workflows

- [Provenance](provenance.md): every figure of a report traced to its query, file or node (`fact-set`, `grounding.cite`, `graphrt trace`)
- [Workflow format](workflow-format.md): nodes, variables, templates, edges, conversation history
- [Model providers](providers.md): OpenAI-compatible, Anthropic, Gemini, Bedrock and more; live provider tests
- [TypeSafe System One (Jev)](typesafe.md): the fast classification model
- [Files and images](files-and-images.md): agent workspaces, the `files` tools, limits, one workspace per user, vision input, the `image` tools, image generation
- [Images in tool results](tool-images.md)
- [Skills for coding agents](agent-skills.md): teach the coding agent you work with to write workflows, plugins and agents, one command to install, every example checked in CI

## Evaluating

- [Recording and replaying runs](recording.md): `graphrt run --record` keeps every model, tool, plugin and HTTP call of a run in one file, `--replay` serves them again offline, with the same answers and no cost, plus the file format for programs that read recordings
- [What a run costs, and where a cheaper model will do](cost.md): `graphrt estimate` and `run --estimate` show the cost in rupiah and dollars before a run, `graphrt savings` replays a recording on cheaper models and says which nodes to move, with prices and the comparison from a graphrt-router
- [Workflows that mend themselves](self-healing.md): `graphrt heal` proposes a small diff of the YAML when a node breaks because a field, a format or an endpoint changed, proves it against recorded runs and waits for your approval
- [Evaluation](evals.md): `graphrt eval` test suites, judges as workflows, trials, baselines, calibration, the `replay` provider, CI gates, and online evaluation with `serve --evaluators`

## Running and serving

- [The `graphrt` CLI](cli.md): every command and flag
- [Serving workflows](serving.md): HTTP API, SSE, run store, per-user tokens (`--verify-jwt`), webhooks, knowledge base
- [Knowledge connectors](knowledge-connectors.md): keep a knowledge base in sync with web sites, REST APIs, Google Drive, Notion and SharePoint, incrementally and on a schedule
- [Monitoring and approving from a phone](monitoring.md): monitoring page (installable), device tokens, approvals inbox, requests that expire, push notifications
- [A served agent in Slack and Microsoft Teams](slack-teams.md): Socket Mode or the Events API, an Azure Bot with a verified token, threads as conversations, Block Kit and Adaptive Cards, approvals as buttons, notifications of failed runs and pending approvals
- [Approvals on WhatsApp and Slack](approval-chat.md): a workflow stops at a decision, asks the people you name in WhatsApp (an approved template) or Slack, continues on their answer, takes its own way out when nobody answers; for business owners, with an example
- [Talking to a served agent on Telegram and WhatsApp](channels.md): one flag per channel, long polling and webhooks, a conversation per customer, files, questions and approvals in the chat, hand over to a person, limits, the `graphrt-channel` crate
- [Admin console](console.md): sign in with OpenID Connect, roles on every route, audit log, encrypted secrets, agent registry with environments, promotion and rollback
- [Collaboration server](collab.md): team workspaces where people build agents together in real time, invites and roles, presence, offline edits that merge, versions, plugin services, hosted or self hosted ([design](design/collab.md))
- [Using a served agent from a browser](web.md): chat page, chat widget, guests, CORS, conversations on the server, browser client, UI blocks renderer
- [Deploying Graphrt](deploy.md): container, Fly.io, Cloud Run, systemd
- [One agent on Cloud Run or ECS Fargate](deploy-cloud-run-ecs.md): `graphrt serve` without the gateway, secrets, a volume for the store, zero-downtime redeploys, verified on real GCP and AWS
- [Direct deploys to Google Cloud Run](deploy-cloud-run.md): `graphrt deploy --target cloud-run --direct`, no gateway and no image build, a Google sign in instead of keys, the same JSON Lines as Fly
- [Direct deploys to Fly.io](deploy-direct.md) (preview): `graphrt deploy --target fly --direct`, no gateway; JSON Lines contract for apps (status, versions, rollback, pause/resume, remove), API key, least-privilege tokens
- [Direct deploys to AWS Lambda](deploy-direct-aws.md): `graphrt deploy --target lambda --direct`, a public Function URL that costs nothing while idle, no gateway, no Docker, the store in an S3 bucket (conversations, monitoring, push, channels). Same JSON Lines contract, AWS profiles, the smallest IAM policy
- [What each direct target supports](deploy-capabilities.md): `graphrt deploy capabilities --json` for apps
- [Gateway](gateway.md): always-on front of scale-to-zero agents, SQLite store, auth, limits, webhooks, cron, `graphrt deploy --target local|k8s|cloud-run|aca|ecs|lambda|fly`, measured cold starts, stable except Azure Container Apps
- [Gateway active/passive](gateway-ha.md) (preview): on-prem HA on a shared volume, fenced lease, systemd units, volumes not to use
- [Gateway protocol](gateway-protocol.md): `serve --trust-gateway`, signed `/internal/v1` API, run store contract (epochs, idempotent appends, coordination store), SSE ids and `Last-Event-ID`
- [Kubernetes provider (gateway)](kubernetes-provider.md): scale-to-zero of agent Deployments, RBAC, cluster auth (in-cluster, kubeconfig, exec plugins), optional KEDA
- [Gateway on Cloud Run](gateway-cloud-run.md): GCP auth, the Cloud Run provider and deploy driver, IAM roles, billing caveats
- [Gateway on AWS](gateway-aws.md): ECS Fargate and Lambda targets of the gateway, credentials, IAM policies, limits
- [Fly Machines provider of the gateway](gateway-fly.md): Machine pools, suspend/stop, 6PN, Fly secrets, `kill_timeout`
- [Azure Container Apps and Entra ID](deploy-azure.md): the gateway's Azure provider (`graphrt-provider-azure`), auth, RBAC, ingress timeouts, conformance
- [Bundles (`.grt`)](bundles.md)
- [Observability](observability.md): OpenTelemetry traces and metrics, GenAI semantic conventions, presets for Langfuse, LangSmith, Braintrust, Opik, Phoenix and MLflow
- [Usage telemetry](telemetry.md)

## Guides

- [Chatbot: Flutter / React Native + Supabase](chatbot-supabase.md): multi-user chatbot with no secret in the app, RLS, prompt-injection defences, end-to-end security tests
- [Running Graphrt on phones and desktops](mobile.md)
- [Model credentials on user devices](credentials.md)
- [Embedding Graphrt](embedding.md) in a Rust program

## Extending

- [Plugins](plugins.md) and the [plugin manifest specification](plugin-manifest.md) ([JSON schema](schemas/plugin-manifest.schema.json))
- [Plugin sandbox](plugin-sandbox.md): declare the domains, folders, programs and secrets a process plugin needs, and graphrt enforces them (Linux)
- [WebAssembly plugins](wasm-plugins.md)
- [Skills](skills.md): `SKILL.md` packages loaded on demand, tool grants, pinned content, `graphrt skill`
- [Self learning](learning.md): lessons with provenance, approval, isolation per agent and user, `graphrt learn`
- [Long term memory](memory.md): notes an agent saves per user, the write gate, `/v1/memory`, `/v1/me/memory`, `graphrt memory`

## Internals and security

- [Architecture](architecture.md)
- [Skills and self learning](skills-and-learning.md) (design): research, threats, decisions and the contract for user interfaces
- [Security guide](security.md)
- [Files and images: research, design and threat model](files-and-images-design.md)
- [Memory: research, design and threat model](memory-design.md): short term, long term and graph memory behind one interface
- [Agents that call workflows, budgets and checkpoints](orchestration-design.md) (design)
- [Benchmarks](benchmarks.md)
