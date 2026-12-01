# Repository guidance

## Layout

- This is a Rust workspace for a backend that runs as long-lived processes on one self-hosted host, with identity, CDN and email on AWS.
- `src/` contains workspace crates; `host/` contains the host's Compose project, scripts and units; `infra/` contains CDK for the resources that stay on AWS; `migrations/` contains business PostgreSQL migrations; `docs/` contains durable architecture and public-contract documentation.
- `mjml/` and `opensearch/` contain shared email and OpenSearch assets.
- Email templates are designed on the Aura Historia Redesign design canvas first and mirrored in `mjml/`; follow [mjml/README.md](mjml/README.md) before adding or changing any email.
- `loops/` contains the lifecycle emails Loops sends to the newsletter list, as content and a manifest that a release job pushes to Loops. They are designed on the same canvas first; follow [loops/README.md](loops/README.md) before adding or changing any Loops email, footer or workflow.

## Work safely

- Read the relevant code, tests, configuration, and canonical documentation before editing.
- Keep changes focused. Do not change runtime behavior unless the task requires it.
- Treat `docs/arch.md` as the architecture source of truth for design guardrails. Explain and document intentional general deviations.
- Prefer existing types, patterns, and dependencies over introducing new abstractions or packages.
- Keep persisted formats and public identifiers stable. Persist enum values in `SCREAMING_SNAKE_CASE`; retain canonical standardized identifiers such as ISO language codes.

## Architecture

- Preserve dependency direction: domain code does not depend on infrastructure.
- Keep API, MCP, worker, ops and other runtime code thin. Business use cases belong in service crates; domain behavior belongs in core crates.
- Service code owns use-case orchestration and transaction boundaries.
- Repositories persist aggregates; readers build read models. Do not use repositories for presentation reads.
- Keep storage rows, provider payloads, search documents, and transport DTOs within their adapter boundaries. Map them explicitly.
- Preserve technical failure causes through `#[source]` and `application::error::BoxError`, including transaction failures.
- PostgreSQL is authoritative business state unless a bounded context explicitly documents otherwise. OpenSearch and other projections are rebuildable read state.
- Do not introduce hidden distributed transactions, controller orchestration, or N+1 hydration.

## Security and contracts

- Fail closed on invalid persisted state and untrusted external input.
- Route deserialization through existing newtype constructors so their validation or normalization rules cannot be bypassed.
- Do not log credentials, tokens, raw provider payloads, or other sensitive content.
- Update `docs/swagger.yaml` and `docs/CHANGELOG.md` when a public API contract changes.
- Changing product search ranking or sort modes (`product_listing_search_reader.rs`, `opensearch/hybrid-search-pipeline.json`) requires updating [Search ranking](docs/product-listing.md#search-ranking) and the webapp's legally required ranking disclosure (`search.ranking.*`) in the same release.
- Update the owning specialized document when a durable event, persistence, or operational contract changes; do not copy implementation details into `docs/arch.md` or `docs/storage.md`.

## Documentation

- **`docs/arch.md` and `docs/storage.md` are design harnesses, not implementation inventories.** Keep them to durable principles, ownership boundaries, invariants, failure behavior and third-party API guardrails. Concrete implementations are allowed only as explicitly illustrative examples, never as a running catalogue of current types, tables, columns, methods, limits, routes or deployment steps.
- Put exact schema and code details in migrations, code and tests; put specific event, API and operational contracts in their owning specialized docs and runbooks. Link from the guides instead of duplicating those contracts.
- Amend the existing canonical document when one covers the contract instead of creating overlapping documentation. Keep documentation concise and identify stable operator requirements.
- Describe the final contract once. Avoid task-by-task histories, repeated guarantees, exhaustive test/example catalogues and rollout instructions for intermediate states that never deployed. Keep examples only when they explain a non-obvious rule; prefer links to executable tests and the owning runbook.

## Tests

- Put unit tests in a trailing `#[cfg(test)] mod tests { ... }` of the file that contains the code under test, not in sibling `tests.rs`, `*_tests.rs` or `tests/` module files. Tests that need only the public API go in the crate's `tests/` directory. `docs/arch.md` (test visibility and testing strategy) owns the rule; `ci/check-test-layout.py` enforces it.
- Test each behavior at the cheapest layer that proves it. Do not repeat validation, mapping, registration or error-mapping assertions in integration or acceptance tests when unit tests already prove them; those tests are for SQL, transactions, concurrency, composition and the exposed contract.

## Validation

Start with a focused package or test, for example `cargo test --locked -p product-listing-postgres --all-features --test public_catalogue_overview`. Use `--locked` so validation does not update dependencies. Plain Cargo tests start their own local fixtures. Integration and some library tests require Linux, Docker and the Docker CLI; use fake test credentials and isolated local services.

For parallel tests with shared services, use the lane commands in [docs/ci.md](docs/ci.md). That guide covers lane assignment, Nextest installation, explicit doctests and reproducing CI locally. The [fixture guide](src/test-api/README.md) owns context, worker shutdown and cleanup requirements. Fixture diagnostics under `src/test-api/tests/` are ignored by default; run a selected diagnostic explicitly with `--ignored --test-threads=1`.

Run broader validation when the change warrants it:

```sh
cargo fmt --all -- --check
python3 ci/check-test-layout.py
cargo check --locked --workspace
cargo clippy --locked --workspace --all-targets --all-features -- -D warnings -D clippy::result-large-err
cargo depgraph-check check
cargo test --locked --workspace --all-features
npm --prefix infra test
npm --prefix infra run synth:all
```
