# CI and local tests

## Local feedback

Start with the package or test you changed:

```sh
cargo test --locked -p product-listing-postgres --all-features --test public_catalogue_overview
cargo test --locked -p product-listing-core --all-features
```

Use the repository toolchain. Integration and some library tests need Linux,
Docker and the Docker CLI; fixtures start local PostgreSQL and OpenSearch, and
Floci for the S3 and SES clients, with fake credentials. No deployed service or AWS login is required.
The [fixture guide](../src/test-api/README.md) explains ownership and cleanup.

Broader validation: `cargo test --locked --workspace --all-features` includes
library, binary, integration and documentation tests. Nextest needs a separate
`cargo test --locked --workspace --all-features --doc` invocation for doctests.

Fixture diagnostics under `src/test-api/tests/` are ignored by default. Run a
selected diagnostic outside a managed supervisor:

```sh
cargo test --locked -p test-api --all-features --test postgres -- --ignored --test-threads=1
```

## Required CI

[Integrate](../.github/workflows/integrate.yml) runs independent lint and four
test lanes on relevant PRs and `develop` pushes. Nextest uses four slots.

| Lane | Packages | Service profile |
| --- | --- | --- |
| API | API package, including acceptance tests | `api` |
| CRAWLER | Crawler | `postgres` |
| INFRASTRUCTURE | Other packages using integration fixtures | `all` |
| REMAINING | Packages without shared infrastructure requirements | `none` |

[The manifest](../ci/test-lanes.json) assigns every workspace package exactly
once. Add new packages to the appropriate array; new targets in an assigned
package are included automatically. Missing, duplicated and unknown packages
fail validation. Inspect ownership with:

```sh
python3 ci/inventory.py --output /tmp/aura-inventory --lane API
```

The [driver](../ci/run-test-lane.py) compiles selected tests, validates ownership,
runs them under one supervisor and runs their doctests. Migration bootstrap runs
first in a separate pristine PostgreSQL environment because its absent-role
assertions need an untouched cluster.

To reproduce a lane with the CI compiler and build settings:

```sh
rustup toolchain install nightly-2026-10-20 --profile minimal
export RUSTUP_TOOLCHAIN=nightly-2026-10-20
export CARGO_BUILD_JOBS=4
export CARGO_INCREMENTAL=0
export CARGO_PROFILE_DEV_DEBUG=1
export CARGO_PROFILE_TEST_DEBUG=1
export CARGO_TARGET_DIR="$PWD/target/no-coverage"
bash ci/install-test-tools.sh "$PWD/target/ci-tools"
export PATH="$PWD/target/ci-tools:$PATH"
cargo build --locked -p test-api --all-features --bin aura-test-env
python3 ci/run-test-lane.py --lane API --slots 4 --profile api \
  --features test-api/supervisor,test-api/aura-historia-api \
  --supervisor "$CARGO_TARGET_DIR/debug/aura-test-env" \
  --state-dir /tmp/aura-test-env-local --output /tmp/aura-api-results
```

Select the lane/profile from the table; the [fixture guide](../src/test-api/README.md)
lists what each profile starts. The remaining lane needs no services.
Give concurrent runs separate output directories.

## Release images

The [deploy workflow](../.github/workflows/deploy.yml) starts when a backend release is
published. It builds the image for the release's commit through the [image checks](../.github/workflows/container-images.yml), with the same
image and prod Compose smoke tests as a pull request, and publishes it to GHCR only when they
pass. It runs no Rust, infrastructure or MJML suites itself: deploy commits that passed them
on their pull request. The [host deploy runbook](../host/prod/README.md#deploys) owns the rest.

The [Loops content workflow](../.github/workflows/loops-content.yml) is separate and runs only
by hand, on a backend release tag in the same `prod` environment, to plan or apply the
lifecycle emails in [`loops/`](../loops/README.md#pushing-to-loops). It needs the environment's
`LOOPS_API_KEY` secret and its `LOOPS_NEWSLETTER_LIST_ID` and `LOOPS_PREVIEW_RECIPIENTS`
variables. [Loops content checks](../.github/workflows/loops-checks.yml) test the manifest rules
on pull requests.

The ordinary workflows retain path filters: before requiring their checks for
merging, remove those workflow filters or add an always-present dispatcher
that explicitly accounts for skipped paths. GitHub leaves a required path-filtered
workflow pending when it never starts. GitHub owners must verify the actual ruleset and
environment restrictions; repository YAML alone does not configure them.

## Cache and failures

Required tests use no LLVM instrumentation or Sonar analysis. Each job resets
`target/no-coverage`, then restores compatible external dependencies through
the pinned cache action. Workspace crates and test executables are rebuilt.
Keys separate lanes, compiler/environment, Cargo inputs and execution policy.
Inspect restore logs to distinguish an exact hit, fallback and miss.

The disk guard stops execution below three GiB free. Tests keep installed SDKs;
lint retains its existing disk preparation. Cleanup removes only owned resources
and preserves command failure/cancellation status.

Artifacts retain command output, discovery and JUnit. Start with the failing
command and supervisor `AURA_TEST_ENV` diagnostics. After a hard kill, run
`aura-test-env gc` against the same state directory; see the fixture guide.

Historical measurements and their limits are recorded in
[PR #2422](https://github.com/aura-historia/backend/pull/2422).
Further cache improvements are tracked in
[#2425](https://github.com/aura-historia/backend/issues/2425).
