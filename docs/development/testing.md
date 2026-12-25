# **Testing Guide**

This guide covers Diapason's comprehensive test suite, including unit tests,
integration tests, benchmarks, and testing best practices.

## **Test Overview**

Diapason includes a multi-layered test suite designed to ensure reliability and
performance:

- **Unit Tests**: Test individual components and functions
- **Integration Tests**: Test end-to-end functionality
- **Performance Benchmarks**: Measure and track performance
- **Mock Testing**: Test with realistic mock data

## **Running Tests**

### Standalone startup benchmark

Startup measurements use the release executable directly. Build it once, then
run the standalone harness with an explicit executable path:

```bash
cargo build --release --locked --bin diapason
DIAPASON_BIN="$PWD/target/release/diapason" \
  DIAPASON_BENCH_RUNS=10 \
  cargo bench --locked --bench startup -- --noplot
```

The case matrix is intentionally limited to short-lived, provider-free commands:

```text
diapason --version
diapason --help
diapason schema tools --format ndjson --name code_search
```

Each case is measured in two modes. A cold sample launches a freshly copied
executable (a new copy for every sample); a warm sample launches the same
executable repeatedly after warm-up. Both modes run with isolated temporary
`HOME`, XDG config/data roots, `DIAPASON_CONFIG_PATH`, and workspace
directories, so the benchmark cannot read or modify the developer's normal
configuration, credentials, data, or repository. The workspace is also
explicitly selected for each child process.

The harness writes the raw duration samples and reports a stable median and p95
for every case/mode. Keep the raw samples with the result so regressions can be
reproduced and distributions can be inspected; do not compare a lone best-case
launch. Fresh executable copies are a process/loader cold proxy, not an
operating-system cache flush: the benchmark deliberately does not flush or
evict OS page caches. `DIAPASON_STARTUP_TRACE=1` may be enabled for phase
diagnostics, but should remain disabled for timing samples.

For the broader local performance capture (which also includes cargo-check,
first-user-I/O, and PTY first-render measurements), use:

```bash
./scripts/perf/baseline.sh baseline
./scripts/perf/baseline.sh latest
./scripts/perf/compare.sh \
  .diapason/perf/baseline.json .diapason/perf/latest.json
```

### Basic Test Commands

```bash
# Recommended: run all tests quickly
cargo nextest run

# TDD mode: skip integration/e2e/slow tests, fail fast (when configured)
cargo nextest run --profile quick

# Full CI gate: retry flaky tests, no fail-fast (when configured)
cargo nextest run --profile ci

# Run only tests in crates changed since last commit (when configured)
cargo nextest run --profile changed --changed --since HEAD~1

# Run tests with detailed output
cargo nextest run -- --nocapture

# Run specific test
cargo nextest run test_name

# Run tests for specific crate
cargo nextest run -p diapason-core

# Run tests in release mode
cargo nextest run --release
```

### Local Test Build Optimization

For local test iteration, the test build uses `CARGO_INCREMENTAL=1` (via
`check-dev.sh`) to avoid full recompiles when only a few files have changed.
This overrides the `incremental = false` setting in `[profile.dev]` (which is
needed for sccache compatibility in CI).

```bash
# Fast local test builds with incremental compilation
CARGO_INCREMENTAL=1 cargo nextest run --profile quick

# Or use the dev check script (handles this automatically)
./scripts/check-dev.sh --test
```

The `quick` and `ci` profiles are optional workspace configuration. The check
scripts use those profiles when available and fall back to Nextest's `default`
profile when a local checkout does not provide them; a missing profile must not
prevent the checks from running. `check-dev.sh --changed` performs its own
changed-package filtering because Nextest does not provide Cargo's
`--changed --since` selection flags.

### Test and build requirements

`diapason-core` exposes a non-default `telemetry-test-support` feature that
publishes the `#[doc(hidden)]` `TestPerfRecorder`. `diapason-acp` enables that
feature from its dev-dependencies, so recorder-backed metric assertions compile
only when the feature is on. The same dev-dependencies enable Tokio's
`test-util` feature for paused-clock tests of rate-limit timing.

`diapason-llm` owns the `Retry-After` wire grammar. Its
`providers/error_handling/retry_after.rs` parses delta-seconds, fractional
seconds and HTTP dates with `httpdate`, a normal dependency of that adapter,
and stores the result as a typed `LLMErrorMetadata::retry_hint`. The
`diapason-core` retry code consumes that typed hint and never parses a wire
value. Tests for integer, fractional, HTTP-date, far-future, past-date and
malformed values live with the parser in `diapason-llm`, while
`crates/codegen/diapason-core/src/retry_after.rs` covers combining the hint
with a quota reset interval. Long provider floors are preserved, with
saturation on overflow.

In `diapason-acp`, `buffered_retry_records_bounded_perf_metrics` and
`streaming_retry_records_bounded_perf_metrics` exercise the awaited retry
recorder. In `diapason-core`,
`test_perf_recorder_records_and_drains_awaited_event` checks that an awaited
event can be drained from the recorder. The paused-clock test
`buffered_acp_retries_remember_server_floor_with_injected_time` verifies that a
retry keeps its server floor without a wall-clock sleep.

`proptest` is a dev-dependency of both `diapason-commons` and `diapason-acp`;
`provider_floor_curve_is_monotonic_and_never_undercut` in
`crates/common/diapason-commons/src/retry/tests.rs` and
`valid_counts_produce_bounded_finite_utilization` in
`crates/codegen/diapason-acp/src/zed/agent/lody_rate_limits.rs` are the
properties this layer adds.

Repository gate order is formatting, format check, lint, then tests.
`make check` runs the format check, lint, build, and test gates, and
`./scripts/check-dev.sh` covers the faster iteration subset. Tests run with
`cargo nextest run`, never `cargo test`.

### Tests that start a Rust build

A running test must never pay for a cold dependency build. A `trybuild` test,
or a test that runs Cargo or `rustc` itself, compiles outside the build that
nextest waits for. Raising a timeout, adding a retry or rerunning the suite is
not a fix: the build must be done before the timed tests start.

Such test binaries form one list, the `filter` of the nested-build rule at the
end of `.config/nextest.toml`. Add a binary by naming its nextest binary ID,
for example:

```toml
filter = 'binary_id(diapason-llm::compile_time_api)'
```

Join several with `|`. An empty list is written `none()`. nextest rejects a
binary ID that does not exist, so add the entry in the change that adds the
test.

Every way of running the tests warms the listed builds the same way:
`make test`, a plain `cargo nextest run`, the CI nextest job and coverage. When
the selection includes a listed test, a nextest setup script runs
`cargo fetch --locked` and then each listed binary once, before any test
starts. A run that selects no listed test skips the script.

nextest does not tell setup scripts which features, profile or target directory
it uses, so a list wrapper records each listed binary during the listing, under
the target directory, and the script runs that same binary with the run's
environment. The nested build therefore matches the one the timed test starts.
The script runs every test in a listed binary that is not `#[ignore]`d, so keep
unrelated slow tests out of those binaries. It fails, and starts no test, when
it finds no record from its own nextest process or a binary has changed since
it was listed. Run the same command again in that case.

Under coverage the warm-up writes its profiles to a temporary directory, so the
report counts the timed tests only.

`make test-warmup` is a convenience that runs only the listed tests, for
example after `cargo clean`. `make test` does not depend on it.

Nested builds run offline after the fetch: the warm-up and the listed tests run
with `CARGO_NET_OFFLINE=true`, and `trybuild` also passes `--offline` itself. A
failing warm-up fails the run, shows the failing build's output and starts no
test.

The list wrapper and the setup script are Unix scripts, so nextest cannot warm
the listed tests on Windows. CI runs no tests there; its Windows job only
checks and lints.

Both nextest features are experimental. `.config/nextest.toml` enables them and
requires nextest 0.9.99 or later.

`make lint-policies` runs `scripts/check_nested_build_tests.py`, which fails
when a test uses `trybuild` or a similar harness, or spawns `cargo` or `rustc`
to build, and its binary is not listed. Spawns that only ask a question, such as
`cargo --version`, and spawns outside test code are not reported. Keep a
nested build in the test binary that runs it: the check cannot tell which
binaries compile a shared helper under `tests/`.

### Hermetic workspace fixtures

Tests that load workspace configuration should install the test-only
`IsolatedConfigDefaultsGuard` fixture from
`crates/codegen/diapason-core/tests/support/config_defaults.rs` for their
temporary workspace. The guard installs workspace-only configuration defaults
while it is held, serializes access to the shared defaults provider, and
restores the previous provider when it is dropped. Keep the guard and the
temporary directory alive for the complete fixture scope, for example:

```rust
let temp_dir = tempfile::TempDir::new()?;
let _config_defaults =
    config_defaults::IsolatedConfigDefaultsGuard::install(temp_dir.path())
        .await;
```

Tests that change process environment variables must use the shared environment
lock together with the scoped `temp-env` helpers. Use `filetime` when a test
needs deterministic file modification times; process-isolated cases can use the
workspace's `rusty-fork` test dependency. These dependencies are for test
fixtures and do not change the runtime dependency surface.

### Hermetic tests

Tests must be hermetic. A test must not change the process environment, the
working directory, user-level configuration or global state. Inject the
dependency instead: pass a path, a store, a clock or a reader to the code under
test. A lock or a guard that restores global state afterwards is not a
substitute.

Some existing code still depends on global state.
[Issue #421](https://github.com/leynos/vtcode/issues/421) tracks its removal.
Do not add new cases.

### Time limits in tests

A test must pass on a busy machine. Full local runs share the host with other
builds, and a step that takes half a second alone can take ten.

A limit that only guards against a hang is one shared, generous value of 60
seconds. In `diapason-acp`, use `hang_guard`, `wait_until` or `TEST_HANG_LIMIT`
from `crates/codegen/diapason-acp/src/zed/agent/test_support.rs`. A crate
without the helper declares one named constant of the same value.

Use a different limit only when the limit is the subject of the test, such as a
deadline that must expire or a quiet window in which nothing may arrive. Do not
let such a test depend on the machine's speed:

- pause the Tokio clock (`#[tokio::test(start_paused = true)]`) so that timers
  fire in a fixed order, as the background ledger lock tests do;
- inject the worker or the clock, so that the test of an outcome does not race
  the deadline, and test separately that the deadline is enforced. The policy
  fixture tests do this; or
- give only the party that must miss the deadline the short limit.

Do not add nextest retries or serialize tests to hide a failure.

### User configuration in tests

A test must never write the user's real `config.toml`. Opening an ACP session
records trust for its workspace, so `ZedAgentSetup` and `AcpLaunchOptions`
require the caller to supply the synchronizer. ACP test fixtures pass
`NoOpWorkspaceTrustSynchronizer` from
`crates/codegen/diapason-acp/src/zed/agent/test_support.rs`, which accepts each
request without storing it. A test of `DefaultWorkspaceTrustSynchronizer` gives
it a store on a temporary directory.

User preferences, workspace trust and lifecycle-hook approvals live in a
`DotManager` store that the binary creates once and passes on. A test builds
its own with `DotManager::from_paths`, on paths from
`DiapasonPaths::from_environment`, and needs no environment change for it. Root
crate tests use `temp_user_store` from `src/startup/test_support.rs`.

Injecting the store does not isolate everything. Some code still resolves the
user directories from the environment: loading the configuration layers and the
user instruction and agent files
([issue #413](https://github.com/leynos/vtcode/issues/413)), and auth storage
([issue #414](https://github.com/leynos/vtcode/issues/414)). A test that
reaches any of these also redirects the XDG directories, holding the shared
environment lock for the whole test. Root crate tests use
`block_on_with_env_user_dirs_redirected` from `src/startup/test_support.rs`.
These redirects are temporary: #413 and #414 remove the need for them.

### Sign-in storage in tests

A test must never read or clear the user's saved logins. `diapason-auth` keeps
them behind an `AuthStore`, which holds the user directories, a keyring backend
and the Codex home. The binary creates one from the real paths with
`AuthStore::system()` and passes it to `diapason login`, `logout` and `auth`.
It resolves the user directories only when an operation touches a file. A test
builds its own with `AuthStore::in_directory`, on a temporary directory: the
keyring is held in memory and no environment variable is read. Other crates
enable the `test-support` feature of `diapason-auth`, on their
`[dev-dependencies]` entry only.

The free functions, such as `save_oauth_token_with_mode`, use the real storage.
Do not call them from a test. `diapason-config`, `diapason-core`,
`diapason-llm`, `diapason-mcp`, `diapason-acp` and binary startup still reach
them, directly or through API key resolution;
[issue #414](https://github.com/leynos/vtcode/issues/414) tracks the remainder.

A test that runs the `diapason` binary must set `XDG_CONFIG_HOME`,
`XDG_STATE_HOME`, `XDG_DATA_HOME`, `XDG_CACHE_HOME` and `HOME` on the child
process.

### Test-only feature seams

`diapason-core` carries a `test-support` Cargo feature that exposes the
fault-injection seams only that crate's own unit tests would otherwise reach,
so a dependent crate's tests can script the same faults. It adds no dependency.
Today it gates `ExecSessionManager::fail_snapshot_reads`, a `#[doc(hidden)]`
method that arms a persistent snapshot-read failure with a caller-supplied
message. The fault is not one-shot: every subsequent snapshot read through that
manager fails for the rest of its lifetime, and no method disarms it. A test
that arms it therefore cannot expect a clean read from that manager, or from
any clone of it, for the rest of its scope: every later read that goes through
it observes the fault, whether it is the background liveness projection, a
restore's observation of a recorded exec session, or an exec-session poll. That
is enough to drive the "read failed for another reason" branch without a real
storage fault. Because the field and the branch that reads it are compiled only
under `cfg(test)` or this feature, a production build omits both.

`diapason-acp` enables the feature only on its `[dev-dependencies]` entry for
`diapason-core`; the ordinary `[dependencies]` entry does not. That is what
lets the liveness privacy regression fail an exec-session read. Never enable
`test-support` for a production build.

#### Git fixture route

Git-dependent tests use the fixture helpers in
[`git_info_test_support.rs`](../../crates/codegen/diapason-core/src/git_info_test_support.rs).
`isolated_git_repository` and `isolated_git_repository_with` create a
temporary repository with a fixed author, commit date, and remote URL.
`run_in_clean_test_process` re-runs one named test in a child process, and
Git-dependent tests run only through that child so inherited redirect variables
cannot point them at the surrounding checkout or its configuration.

The child removes every variable named in `GIT_ENV_OVERRIDES` and then applies
three isolating replacements: `GIT_CONFIG_NOSYSTEM=1`, a `GIT_CONFIG_GLOBAL`
path that is never created, and `GIT_CONFIG_COUNT=0`. Removal alone restores
Git's default lookup, so the replacement values matter as much as the removals.
The parent accepts the child only when the captured output carries a libtest
`test result:` summary reporting at least one passed test; success without that
summary fails the fixture rather than passing silently.

### ACP provider streaming

ACP streaming changes use complementary layers rather than one oversized
integration test:

- pure deadline and eligibility rules use deterministic instants and Proptest;
- the official ACP Rust SDK duplex harness covers session updates, tool
  execution, follow-up streams, and incomplete-turn checkpointing;
- WireMock replays exact OpenAI-compatible SSE, including fragmented tool-call
  arguments and truncated terminal sequences; and
- ignored VidaiMock tests exercise real TTFT, inter-token cadence, and
  mid-stream disconnect physics through the custom-provider adapter.

Run the deterministic layers with normal crate tests. Run the wall-clock
physics layer explicitly when VidaiMock 0.1.3 is installed:

```bash
cargo nextest run --run-ignored ignored-only \
  -p diapason-llm vidaimock_
```

The physics tests bind only to an ephemeral localhost port. Their fixtures are
under `tests/fixtures/vidaimock/`; never put API keys, request bodies, or
unsanitized provider captures there. See
[VidaiMock Arli scenarios](vidaimock-fixtures.md) for the scenario catalogue
and probe instructions.

### Structural Rule Checks

Diapason bundles a generic `ast-grep` project scaffold and materializes it into
the current workspace when you run `diapason init`.

```bash
# Install ast-grep if needed
diapason dependencies install ast-grep

# Materialize sgconfig.yml, rules/, and rule-tests/ in the current workspace
diapason init

# Run the Diapason check entrypoint
diapason check ast-grep

# Or run the underlying ast-grep commands directly
ast-grep test --config sgconfig.yml

# Scan the repository with the configured rules
ast-grep scan --config sgconfig.yml

# Legacy repo wrapper around `diapason check ast-grep`
./scripts/check.sh ast-grep
```

If `ast-grep` is not installed yet, run
`diapason dependencies install ast-grep`. If the workspace does not have
`sgconfig.yml` yet, run `diapason init` before invoking the check command. If a
user asks for ast-grep installation or first-use help, route them to the bundled
`ast-grep` skill before falling back to external package-manager instructions.

For ast-grep rule authoring guidance, use the bundled `ast-grep` skill. It now
covers the atomic / relational / composite / utility rule cheat sheet, the YAML
config cheat sheet, and CLI iteration with `scan --rule` and
`scan --inline-rules`. That skill also covers project bootstrapping with
`ast-grep new` / `ast-grep new rule`, though this repository already includes
the required scaffold. Rewrite workflows such as `ast-grep run --rewrite`, YAML
string `fix`, `FixConfig`, and `expandStart` or `expandEnd` are intentionally
routed through that skill, including comma and list-item cleanup cases where
the rewritten range must grow beyond the matched node. CLI-only topics such as
`--stdin`, raw `--json`, `scan -r`, `lsp`, shell completions, and GitHub Action
setup are also documented there. When ast-grep rule syntax is not expressive
enough, that skill now also documents when to switch to ast-grep’s
JavaScript/Python/Rust API instead of piling more complexity into YAML. It also
covers ast-grep pattern syntax itself, including `$VAR`, `$$$ARGS`, `$_`,
`$$VAR`, object-style patterns when fragments are ambiguous, rule-object
features such as positive root-rule requirements, limited `kind` ESQuery syntax,
`nthChild` formulas / `reverse` / `ofRule`, `range`, relational `field`,
`stopBy`, and local/global utility rules, plus config keys and semantics such as
`url`, `metadata`, `constraints`, `severity`, `message`, `note`, `labels`,
`files`, `ignores`, `transform`, `fix`, `rewriters`, `caseInsensitive` glob
objects, YAML `---` rule separators, `severity: off`, `--include-metadata`,
`./` glob pitfalls, and `files` / `ignores` precedence. It also covers
FAQ-style troubleshooting such as Playground and CLI differences, using
`ast-grep run --debug-query`, incomplete fragments that need `context` plus
`selector`, `kind` plus `pattern` pitfalls, rule-order sensitivity,
multi-language guidance, naming-convention matching via `constraints.regex`,
and ast-grep’s static-analysis limits. It also covers the high-level ast-grep
workflow: pattern / YAML / API inputs, Tree-Sitter parsing, Rust tree matching,
search/rewrite/lint/analyze scenarios, and why ast-grep scales well across CPU
cores. It also covers pattern core concepts such as textual vs structural
matching, CST vs AST, named vs unnamed nodes, `kind` vs `field`, and
significant vs trivial syntax. It also covers pattern parsing details such as
invalid / incomplete / ambiguous snippets, effective-node selection via
`selector`, meta-variable detection rules, unnamed-node capture, lazy
`$$$ARGS`, and when `expandoChar` matters. It also covers the match algorithm
and strictness levels used by ast-grep commands. It also covers Find & Patch
style rewrites such as `rewriters`, `transform.rewrite`, `joinBy`, and
one-to-many rewrites like splitting barrel imports. It also covers
transformation-object details such as `replace`, `substring`, `convert`,
`toCase`, `separatedBy`, `CaseChange`, string-form transforms, and the
experimental matching-order behaviour of `transform.rewrite`. It also covers
rewriter-specific rules such as required `id` / `rule` / `fix`, rewriter-local
capture scope, rewriter-local `utils` / `transform`, and using sibling
rewriters from the same list. It also covers `sgconfig.yml` itself in more
detail: `ruleDirs`, `testConfigs`, `testDir`, `snapshotDir`, `utilDirs`,
`languageGlobs` precedence, target-triple `libraryPath`, `languageSymbol`, and
dynamic `injected` language selection through `$LANG`. It also covers custom
language setup, including `customLanguages`, parser compilation with
`tree-sitter build`, the `TREE_SITTER_LIBDIR` fallback, `expandoChar`, and
parser inspection with `tree-sitter parse`. It also covers multi-language
documents and language injection, including built-in HTML `<script>` /
`<style>` extraction, `languageInjections`, `hostLanguage`, `injected`,
`$CONTENT` captures, styled-components CSS, and GraphQL template literals. It
also covers ast-grep’s built-in language catalogue, alias selection for
`--lang` / YAML `language`, built-in extension mapping, and when Diapason’s
local inference subset differs from ast-grep’s full built-in list. It also
covers the programmatic API surface in more concrete terms: Node NAPI `parse` /
`kind` / `pattern`, `Lang`, `SgRoot`, `SgNode`, `NapiConfig`, Python `SgRoot` /
`SgNode`, edit objects, and the deprecation of language-specific JS objects like
`js.parse(...)`. Quick-start guidance there also covers shell quoting for
metavariables, Linux `ast-grep` vs `sg`, and the optional-chaining rewrite
example. Catalogue-style example discovery and adaptation are also routed
there, especially when examples depend on `constraints`, `utils`, `transform`,
`rewriters`, or built-in fixes.

### Integration Tests

```bash
# Run only integration tests (binary filter)
cargo nextest run -E 'binary(/integration/)'

# Run integration tests with output
cargo nextest run -E 'binary(/integration/)' -- --nocapture
```

### Benchmarks

```bash
# Run all benchmarks
cargo bench

# Run specific Criterion benches used in this workspace
cargo bench -p diapason-core --bench tool_pipeline
cargo bench -p diapason-core --bench agent_harness
```

### Fuzz Testing (cargo-fuzz)

```bash
# List fuzz targets
cargo +nightly fuzz list

# Build and run a target for 60 seconds
cargo +nightly fuzz build shell_parser
cargo +nightly fuzz run shell_parser -- -max_total_time=60
```

See [Fuzzing Guide](./fuzzing.md) for target details, corpus layout, and crash
reproduction.

## **Test Structure**

```
tests/
 mod.rs                 # Test module declarations
 common.rs              # Shared test utilities
 mock_data.rs           # Mock data and responses
 integration_tests.rs   # End-to-end integration tests

benches/
 tool_pipeline.rs       # diapason-core tool pipeline benchmarks
 agent_harness.rs       # interactive prompt/indexer workload benchmarks

src/
 lib.rs                 # Unit tests for library exports
 tools.rs               # Unit tests for tool registry
 tree_sitter_runtime.rs # Tree-sitter runtime and unit tests
```

## **Test Profiles & Groups**

Tests are organized into nextest profiles and test groups for selective
execution:

| Profile        | Use Case                 | Key Settings                                  |
| -------------- | ------------------------ | --------------------------------------------- |
| `default`      | Local dev – everything   | `fail-fast`, 30s timeout, 3 retry periods     |
| `quick`        | TDD iteration (optional) | Skips integration/e2e/slow tests, 10s timeout |
| `changed`      | Changed-crate testing    | `--changed --since HEAD~1` support            |
| `ci`           | Full CI gate (optional)  | `fail-fast=false`, 2 retries, 60s timeout     |
| `ci-partition` | Parallel CI shards       | Hash-based partition, 1 retry                 |

### Test Groups

Tests assigned to groups inherit resource and timeout constraints:

| Group         | Max Threads | Timeout | Assigned Tests                                          |
| ------------- | ----------- | ------- | ------------------------------------------------------- |
| `slow`        | 2           | 120s    | Tests tagged with `/slow_\|bench_\|heavy/`              |
| `integration` | 4           | 60s     | Integration binaries, tests tagged `/e2e\|integration/` |

## **Test Categories**

### Unit Tests

Located in the source files alongside the code they test:

```rust
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_specific_functionality() {
        // Test code here
    }
}
```

### Integration Tests

Located in `tests/integration_tests.rs`:

```rust
#[cfg(test)]
mod integration_tests {
    use diapason::tools::ToolRegistry;
    use serde_json::json;

    #[tokio::test]
    async fn test_tool_integration() {
        // Integration test code here
    }
}
```

### Specification Compliance Tests

Located in standalone files in `tests/`:

- `tests/open_responses_compliance.rs`: Validates strict adherence to the
    [Open Responses](https://www.openresponses.org/) specification.

```bash
# Run Open Responses compliance tests
cargo nextest run -E 'binary(/open_responses_compliance/)'
```

### Benchmarks

Located in `benches/` directory:

```rust
use criterion::{black_box, criterion_group, criterion_main, Criterion};

fn benchmark_function(c: &mut Criterion) {
    // Benchmark setup and execution
}

criterion_group!(benches, benchmark_function);
criterion_main!(benches);
```

## **Testing Tools and Components**

### Tool Registry Testing

Test the default shell tool for file listing:

```rust
#[tokio::test]
async fn test_exec_command_lists_files() {
    let env = create_test_project();
    let mut registry = ToolRegistry::new();

    let args = json!({
        "cmd": "find . -maxdepth 1 -type f",
        "workdir": env.root()
    });

    let result = registry.execute("exec_command", args).await;
    assert!(result.is_ok());
}
```

### Tree-sitter Testing

Tree-sitter runtime coverage lives with
`crates/codegen/diapason-core/src/tools/tree_sitter_runtime.rs`; there is no
`create_test_analyser` helper. Run a focused current test with:

```bash
cargo nextest run -p diapason-core tree_sitter_usage_allowlist_is_frozen
```

### Search Functionality Testing

Test regex-based text search through the shell:

```rust
#[tokio::test]
async fn test_exec_command_rg() {
    let env = TestEnv::new();
    let content = "fn main() { println!(\"test\"); }";
    env.create_test_file("test.rs", content);

    let mut registry = ToolRegistry::new();

    let args = json!({
        "cmd": "rg 'fn main' .",
        "workdir": env.root()
    });

    let result = registry.execute("exec_command", args).await;
    assert!(result.is_ok());
}
```

Use advanced `code_search` for focused literal queries across definitions,
syntactic usages, text, and paths. Use `exec_command` or the ast-grep skill for
arbitrary structural patterns.

## **Mock Data and Testing Utilities**

### Common Test Setup

```rust
use tests::common::{TestEnv, create_test_project};

#[test]
fn test_with_test_environment() {
    let env = TestEnv::new();
    env.create_test_file("test.txt", "content");

    // Test code here
}
```

### Mock Gemini Responses

```rust
use tests::mock_data::MockGeminiResponses;

#[test]
fn test_with_mock_response() {
    let response = MockGeminiResponses::simple_function_call();
    assert!(response["candidates"].is_array());
}
```

### Test File Creation

```rust
use tests::common::TestEnv;

#[test]
fn test_file_operations() {
    let env = TestEnv::new();

    // Create test files
    env.create_test_file("main.rs", "fn main() {}");
    env.create_test_dir("src");

    // Test operations
}
```

## **Performance Benchmarks**

### Core Tool Pipeline Performance

```bash
cargo bench -p diapason-core --bench tool_pipeline
```

Measures:

- Rate limiter throughput and latency
- Tool pipeline outcome construction overhead

### Interactive Prompt and Indexed Search Performance

```bash
cargo bench -p diapason-core --bench agent_harness
cargo nextest run -p diapason-indexer
```

Measures warm prompt-resource cache hits, few-shot selection, tool-definition
sorting, and indexed file-search scoring. The benchmark is intentionally local
and comparative rather than a CI threshold.

### Tool Cache Performance

Measures:

- Owned vs `Arc` retrieval overhead

## **Testing Best Practices**

### Test Organization

1. **Unit Tests**: Test individual functions and methods
2. **Integration Tests**: Test component interactions
3. **End-to-End Tests**: Test complete workflows
4. **Performance Tests**: Benchmark critical paths

### Test Naming Conventions

```rust
#[test]
fn test_descriptive_name() {
    // Test implementation
}

#[tokio::test]
async fn test_async_functionality() {
    // Async test implementation
}
```

### Assertions

```rust
// Prefer specific assertions
assert_eq!(result, expected_value);
assert!(condition, "Descriptive message");

// Use appropriate matchers
assert!(result.is_ok());
assert!(error_msg.contains("expected text"));
```

### Test Isolation

```rust
#[test]
fn test_independent_functionality() {
    let env = TestEnv::new(); // Fresh environment for each test
    // Test implementation
}
```

## **Continuous Integration**

### GitHub Actions Setup

```yaml
name: Tests
on: [push, pull_request]

jobs:
    test:
        runs-on: ubuntu-latest
        steps:
            - uses: actions/checkout@v3
            - uses: dtolnay/rust-toolchain@stable
            - run: cargo nextest run
            - run: cargo bench
```

### Test Coverage

```bash
# Install cargo-tarpaulin
cargo install cargo-tarpaulin

# Generate coverage report
cargo tarpaulin --out Html

# Open coverage report
open tarpaulin-report.html
```

## **Debugging Tests**

### Running Failed Tests

```bash
# Rerun failed tests from previous run
cargo nextest run --rerun '(<run-id>)'

# Run with backtrace
RUST_BACKTRACE=1 cargo nextest run
```

### Debugging Output

```rust
#[test]
fn test_with_debug_output() {
    let result = some_function();
    println!("Debug: {:?}", result); // Will show in --nocapture mode
    assert!(result.is_ok());
}
```

## **Performance Monitoring**

### Benchmark Baselines

```bash
# Capture baseline and latest local metrics
./scripts/perf/baseline.sh baseline
./scripts/perf/baseline.sh latest
```

### Performance Regression Detection

```bash
# Compare baseline vs latest
./scripts/perf/compare.sh
```

## **Testing Checklist**

- [ ] Unit tests for all public functions
- [ ] Integration tests for component interactions
- [ ] Error handling tests
- [ ] Edge case testing
- [ ] Performance benchmarks
- [ ] Documentation examples tested
- [ ] Cross-platform compatibility
- [ ] Memory leak testing (if applicable)

## **Additional Resources**

### Testing Frameworks

- **[Rust Testing Book](https://doc.rust-lang.org/book/ch11-00-testing.html)**
- **
    [Criterion.rs Documentation](https://bheisler.github.io/criterion.rs/book/)
    **
- **[Mockito Documentation](https://docs.rs/mockito/latest/mockito/)**

### Best Practices

- **
    [Rust Testing Guidelines](https://rust-lang.github.io/rfcs/2909-destructuring-assignment.html)
    **
- **
    [Effective Rust Testing](https://www.lurklurk.org/effective-rust/testing.html)
    **

## **Getting Help**

### Common Issues

**Test fails intermittently**

- Check for race conditions in async tests
- Ensure proper test isolation
- Use unique test data for each test

**Benchmark results vary**

- Run benchmarks multiple times
- Use statistical significance testing
- Consider environmental factors

**Mock setup is complex**

- Simplify test scenarios
- Use builder patterns for complex objects
- Consider integration tests instead of complex mocks

______________________________________________________________________

## **Navigation**

- **[Back to Documentation Index](./../README.md)**
- **[User Guide](../user-guide/)**
- **[Contributing Guide](../CONTRIBUTING.md)**

______________________________________________________________________

**Happy Testing!**
