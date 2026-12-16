# Documentation map

Read the document that owns the boundary you are changing. These guides explain durable
choices, safety rules and operator procedures—not every type, setting or implementation.
[`AGENTS.md`](../AGENTS.md) owns repository workflow and validation commands.

| Need | Owner |
| --- | --- |
| Architecture and dependency rules | [Architecture](arch.md) |
| Persistence integrity, concurrency and authority | [Storage](storage.md) |
| Listing semantics and ingestion guarantees | [ProductListing](product-listing.md) |
| Listing source withdrawal and reinstatement: public visibility, ingestion refusal, the listings job | [Listing sources](listing-sources.md) |
| Which businesses we list: scope, partner admission, discovery onboarding and crawl eligibility | [Provider eligibility](provider-eligibility.md) |
| Advertised shipping/collection terms, profile selection and pure assessment | [Shipping](shipping.md) |
| Durable ID format and prefixes | [Object IDs](object-ids.md) |
| Geographic assertions, reference releases, comparison and geocoding/provider retention | [Geography](geography.md) |
| Email consent, provider eligibility and evidence | [Marketing consent](marketing-consent.md) |
| Account deletion, provider identity lifecycle, re-registration and the last active day | [Account lifecycle](account-lifecycle.md) |
| Event sources, routes and completion semantics | [Event flow](events/flow.md) |
| Outbox source changes, failure custody and redrive | [Worker runbook](durable-worker-runbook.md) |
| PostgreSQL job queue: delivery, FIFO groups, deduplication and custody | [Job queue](../src/platform-postgres-queue/README.md) |
| Delivery outbox: capture, dispatch, custody and reprojection | [Delivery outbox](../src/delivery-outbox/README.md) |
| Host processes: configuration from environment and files, PostgreSQL pools, shutdown | [Host process](../src/platform-process/README.md) |
| Worker process: consumers per scope, concurrency, timeouts, shutdown, outbox dispatcher | [Worker](../src/aura-historia-worker/README.md), [consumer runtime](../src/platform-worker/README.md) |
| Operator and scheduled commands: migrate, inspect, redrive, `reproject-all`, cleanup | [Ops commands](../src/aura-historia-ops/README.md) |
| Production operations: credentials, logs, scheduled work, rollback and the resources that stay on AWS | [Infrastructure](infra.md) |
| Host tiers, memory plan, firewall and the deploy user | [Host guide](../host/README.md) |
| Prod Compose project: secrets, first start, deploys, timers, backups and restore | [Prod Compose project](../host/prod/README.md) |
| Local tests, CI lanes and fixture diagnostics | [Testing and CI](ci.md) |
| HTTP creation retry exceptions and recovery | [Command retries](command-retries.md) |
| HTTP routing, authentication and cache isolation | [API front door](http-api-front-door.md) |
| Content notices: who may submit, targets, snapshots and personal data | [Content notices](content-notices.md) |
| OAuth consent, shared resource and credential binding | [OAuth](oauth.md) |
| MCP protocol compatibility, registry and bounded transport | [MCP transport](mcp.md) |
| Discovery documents for agents: server card, API catalog, protected-resource metadata, website documents | [Agent discovery](agent-discovery.md) |
| External search host setup, security and recovery | [Self-hosted OpenSearch](opensearch-stage.md) |
| Public API requests/responses and change history | [OpenAPI](swagger.yaml), [changelog](CHANGELOG.md) |
| Normalization diagnostics, replay corpus and fixtures | [Normalization replay](normalization-replay.md) |
| Crawler | [Crawler guide](crawler/README.md) |

## What belongs here

- Keep a rule in one owning document; link to it from adjacent guides.
- Keep schemas, payload fields, algorithms, exact resource settings and test cases in
  code, migrations, configuration and tests. Explain only the guarantees and failure
  behavior a reader needs to design or operate safely. Explicit architectural rules,
  rationale and illustrative code patterns belong in the architecture guide; do not
  remove useful explanations merely to shorten it.
- Put public API changes in OpenAPI/the changelog, not release diaries in design guides.
- Keep inspection results, rollout checklists and acceptance evidence with the release
  or issue. Documentation and synth are not proof of current deployed state.
- Amend an existing owner when possible; add a document only for a distinct boundary
  and give it an entry in this map. Do not grow general guides into implementation inventories.

Local CDK commands live in [`infra/README.md`](../infra/README.md) and host procedures in
[`host/`](../host/README.md); operating guarantees live here. Swagger hosting files and crawler documentation have separate ownership.
