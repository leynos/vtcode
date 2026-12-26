# CI/CD and Code Quality

This document describes the CI/CD pipeline and code quality tools used in the
diapason project.

## GitHub Actions Workflows

The project uses several GitHub Actions workflows to ensure code quality and
automate testing:

### 1. CI Workflow (`ci.yml`)

**Triggers:**

- Push to `main` (filtered by `.rs`, `.toml`, `.lock`, `.yml`, `.json`, `.md`,
  `scripts/`)
- Pull requests to `main` (same path filters)
- Weekly schedule (Monday 5 AM UTC)
- Manual `workflow_dispatch`

**Jobs:**

- **Fast Checks (`fast-checks`)**: One GitHub-hosted job with a five-minute
  cap, aimed at three minutes on a cold runner. It holds the six shortest
  checks as named steps: the workflow security policy (including the
  compiler-cache wiring), the custom invariants (file sizes, Markdown location,
  docs links), the unwrap/expect policy, the Zen governance baselines (warn
  only), changed-Markdown linting and formatting (`make check-fmt`). A failing
  step does not stop the later steps from running, and any failure other than a
  Zen warning fails the job. Nothing needs this job and it needs nothing, so
  Clippy, nextest and MSRV start at once. It replaces the separate
  `Check Custom Invariants`, `Check Markdown`, `Zen Governance (Warn)`,
  `Workflow Security Policy`, `Unwrap/Expect Enforcement` and
  `Check Formatting` jobs; `main` has no ruleset or branch protection, so no
  required check name changed. Split the job again if it regularly takes more
  than three minutes cold or becomes the last check to finish.
  `Check License Notices` stays separate because it would push the job past
  three minutes.
- **Lint Check (clippy)**: Runs comprehensive linting with `-D warnings`
- **Test**: Runs `cargo nextest run` on Ubuntu (plus macOS and Windows for PRs)
- **Benchmarks**: Performance regression testing
- **Security Audit**: `cargo audit` for vulnerable dependencies
- **Documentation**: Builds and tests documentation (`cargo doc`)

#### Compiler cache

The Rust jobs that compile with a shared compiler cache (`lint-clippy`,
`check-cross-platform` and `test` in `ci.yml`, and `eval` in `tool-eval.yml`)
get it from one step, the pinned
`leynos/shared-actions/.github/actions/setup-rust` action, instead of
installing the toolchain, `Swatinem/rust-cache` and
`mozilla-actions/sccache-action` by hand.

- **Toolchain:** `rust-toolchain.toml` (1.93.0) decides. Do not pass a
  `toolchain` input: it sets a rustup override that beats the file.
- **Cargo cache:** the action restores `~/.cargo/registry` and `~/.cargo/git`
  with `actions/cache`. It does not use `Swatinem/rust-cache`.
- **Backend:** chosen by runner. These jobs run on GitHub-hosted runners, where
  the action uses local-disk sccache, with the directory saved and restored
  through GitHub Actions cache storage. The
  `metric setup-rust.sccache.backend=` log line names the choice.
- **Startup:** the action exports `RUSTC_WRAPPER` before it starts the sccache
  server, with a 60 s startup timeout. If the server still cannot start, the
  action clears the wrapper before any later step, so the job compiles without
  the cache and shows a `sccache-fallback` warning annotation, a "FALLBACK"
  line on the run summary, and `metric setup-rust.sccache.server=start-failed`
  in the log. A healthy start logs `metric setup-rust.sccache.server=started`.
  Search for the annotation title to count fallbacks.
- **Do not** set `RUSTC_WRAPPER` or `SCCACHE_*` in a workflow or job `env`, or
  add the three hand-rolled steps back.
  `scripts/check_compiler_cache_wiring.py` (run by the Fast Checks job and
  `make lint-policies`, with behavioural tests in
  `scripts/tests/test_check_compiler_cache_wiring.py`) fails when a listed job
  does.
- **Test job timeout:** the action does not archive `target`, so a cold
  `Cargo nextest` job compiles the workspace from scratch (about 10 minutes for
  the nextest build plus another for the focused harness tests). Its
  `timeout-minutes` is 40 for that reason; the old 20 minutes relied on
  `Swatinem/rust-cache` restoring `target`.
- **Pin:** bump the `setup-rust@<sha>` reference in all four jobs together.

### 2. Tool Eval Workflow (`tool-eval.yml`)

**Triggers:**

- Push to `main`, and pull requests to `main`, on `.rs`, `.toml`, `.lock`,
  `scripts/`, `.github/workflows/`. Pushes to other branches do not start it;
  the pull request run covers them, so a pull request commit builds once.

**Jobs:**

- **Tool Evaluation**: Validates built-in tool behaviour and safety gateways
- **Integration tests**: End-to-end tool execution checks

### 3. Build Linux & Windows (`build-linux-windows.yml`)

**Triggers:**

- Manual `workflow_dispatch` with release tag input
- Called from `release.yml` on publish

**Jobs:**

- **Build Linux**: Compiles `x86_64-unknown-linux-gnu`,
  `x86_64-unknown-linux-musl`, and `aarch64-unknown-linux-gnu` binaries
- **Build Windows**: Compiles `x86_64-pc-windows-msvc` binary
- **Upload Artefacts**: Stores compiled binaries + extension-stripped `.sha256`
  sidecars for release

**Required release target matrix** (enforced by `scripts/release.sh`):

| Target                      | Built by                  | Archive                      |
| --------------------------- | ------------------------- | ---------------------------- |
| `x86_64-apple-darwin`       | local (`release.sh`)      | `.tar.gz`                    |
| `aarch64-apple-darwin`      | local (`release.sh`)      | `.tar.gz`                    |
| `x86_64-unknown-linux-gnu`  | `build-linux-windows.yml` | `.tar.gz`                    |
| `x86_64-unknown-linux-musl` | `build-linux-windows.yml` | `.tar.gz`                    |
| `aarch64-unknown-linux-gnu` | `build-linux-windows.yml` | `.tar.gz`                    |
| `x86_64-pc-windows-msvc`    | `build-linux-windows.yml` | `.zip` (required by default) |

`release.sh` derives a raw `compat-diapason-<v>-<target>.tar.gz.compat`
executable from each normal archive. These are the legacy updater compatibility
bridge for v0.141.0-v0.141.4 (see
[Update System Guide](../guides/UPDATE_SYSTEM.md)). The `compat-` prefix is
load-bearing: GitHub returns release assets sorted alphabetically by name, and
the prefix makes the compat asset sort before `diapason-<v>-<target>.tar.gz` so
the broken legacy updater picks the raw binary instead of the gzip archive it
cannot extract. The release fails if any required target archive (including
Windows by default) is missing. Set `RELEASE_REQUIRE_WINDOWS=false` only for an
emergency macOS/Linux rescue when Windows CI is flaky.

**Binary size & cold-start optimization:**

All release profiles inherit `[profile.release]` which uses `opt-level = "z"`
(size optimization) + full LTO + `codegen-units = 1`. Binary size directly
impacts cold-start time — dyld page-faults loading the Mach-O dominate the
first-launch latency.

| Build path                 | Profile                                           | Extra size flags                                 |
| -------------------------- | ------------------------------------------------- | ------------------------------------------------ |
| macOS local (`release.sh`) | `release`                                         | `-Wl,-dead_strip` via `CARGO_TARGET_*_RUSTFLAGS` |
| Linux CI                   | `release-fast` (thin LTO, 4 codegen units)        | `-Wl,--gc-sections` via `RUSTFLAGS`              |
| Windows CI                 | `release-fast-windows` (no LTO, 16 codegen units) | MSVC `/OPT:REF` (default)                        |

`release.sh` also runs a cold-start spot check (fresh `/tmp` copy → `--version`
timing) after the macOS aarch64 build to catch sub-1s regressions before
shipping. All build commands use `--locked` to ensure the Cargo.lock matches
Cargo.toml so the size-optimized profiles are actually applied.

### 4. Coverage (`coverage.yml`)

**Triggers:**

- Push and PR to `main` on `.rs`, `Cargo.toml`, `Cargo.lock`, `coverage.yml`

**Jobs:**

- **Code Coverage**: `cargo tarpaulin` with XML output
- **Coverage Report**: Uploads to code coverage service

### 5. Release (`release.yml`)

**Triggers:**

- Manual `workflow_dispatch` with version tag

**Jobs:**

- **Build Binaries**: Triggers `build-linux-windows.yml`
- **Create Release**: Drafts GitHub Release with changelog
- **Publish**: Publishes to Homebrew. Crates are not published to crates.io;
  `scripts/release.sh --publish-crates` is refused while the manifests say
  `publish = false`

### 6. Spelling (`spelling.yml`)

**Triggers:**

- Push and pull request to `main`, with no path filters
- Manual `workflow_dispatch`

**Jobs:**

- **Check Typos**: Sets up `uv` and runs `make spelling`, which runs the pinned
  `typos-config-builder gate`

The workflow deliberately has no path filters. `make spelling` checks every
tracked file, so a filtered trigger would skip file types such as HTML, CSS or
Dockerfiles and let misspellings into the asserted baseline.

## Code Quality Tools

### GitHub Actions workflow validation

`make lint` preserves the existing shell and workflow-security policy checks,
then runs `make github-actions-lint`. The focused target runs yamllint with the
repository `.yamllint.yml` policy before actionlint, so malformed YAML fails
before GitHub Actions-specific validation runs.

CI pins yamllint 1.38.0 through `uv tool install`. It caches only the uv
download cache and recreates the tool environment on every run, so a runner
Python update cannot leave a stale interpreter path behind. CI downloads
actionlint 1.7.12 from its pinned release URL, verifies archive SHA-256
`8aca8db96f1b94770f1b0d72b6dddcb1ebb8123cb3712530b08cc387b349a3d8`, then passes
that verified archive to the reviewed installer revision
`914e7df21a07ef503a81201c76d2b11c789d3fca`. The CI lint invocation uses
`/usr/bin/make` with `BUILD_JOBS` and `ACTIONLINT` set as environment variables
rather than command-line assignments: a command-line assignment is exported
through `MAKEFLAGS` into every nested make run, including the build scripts
Cargo launches. This preserves CI's four-job limit and prevents a
checkout-controlled `make` from replacing the system binary.

Run `make test-github-actions-validation` to exercise the parsed workflow and
controlled-linter contracts. It uses uv to provide PyYAML only for the test
process; application code gains no Python runtime dependency.

### rustfmt

**Installation:**

```bash
rustup component add rustfmt
```

**Usage:**

```bash
# Check formatting
cargo fmt --all -- --check

# Auto-format code
cargo fmt --all

# Print current configuration
cargo fmt --print-config default rustfmt.toml
```

**Configuration:** Create a `rustfmt.toml` or `.rustfmt.toml` file in your
project root:

```toml
edition = "2021"
max_width = 100
tab_spaces = 4
```

### clippy

**Installation:**

```bash
rustup component add clippy
```

**Usage:**

```bash
# Run clippy with warnings as errors
cargo clippy -- -D warnings

# Run on specific target
cargo clippy --lib

# Fix clippy suggestions automatically
cargo clippy --fix
```

**Common clippy lints:**

- `clippy::all`: Enable all lints
- `clippy::pedantic`: More strict lints
- `clippy::nursery`: Experimental lints
- `clippy::cargo`: Cargo.toml specific lints

### First-party debt scan

The lint migration keeps the actionable marker scan separate from generated or
fixture content. Run it from the repository root:

```bash
./scripts/first-party-debt-scan.sh
```

The scanner covers first-party `src/`, `crates/`, and `scripts/` content while
excluding vendored, generated, fixture, template, sample, and task-panel
content. New `TODO:`, `FIXME:`, `HACK:`, or `XXX:` markers fail the check.

The workspace lint gate also enforces the previously suppressed result,
indexing, string-slice, cast, and allow-without-reason lint families:

```bash
cargo clippy --workspace --all-targets --all-features -- -D warnings
cargo nextest run --locked --workspace
```

## Local Development

### Development Check Script

Use the provided development check script to run the same checks locally:

```bash
# Run all checks
./scripts/check.sh

# Run specific checks
./scripts/check.sh fmt      # Format check
./scripts/check.sh clippy   # Clippy check
./scripts/check.sh test     # Run tests
./scripts/check.sh build    # Build project
./scripts/check.sh docs     # Generate docs
```

### Manual Setup

To set up the development environment manually:

```bash
# Install required components
rustup component add rustfmt clippy

# Install additional tools
cargo install cargo-audit      # Security auditing
cargo install cargo-outdated   # Dependency checking
cargo install cargo-udeps      # Unused dependencies
cargo install cargo-msrv       # MSRV checking
cargo install cargo-license    # License checking
cargo install cargo-tarpaulin  # Code coverage
```

## Best Practices

### 1. Pre-commit Hooks

Set up pre-commit hooks to run checks before committing:

```bash
# Install pre-commit (if using)
pre-commit install

# Or create .git/hooks/pre-commit manually:
#!/bin/bash
./scripts/check.sh
```

### 2. Editor Integration

#### VS Code

Add to `.vscode/settings.json`:

```json
{
  "rust-analyzer.checkOnSave.command": "clippy",
  "editor.formatOnSave": true,
  "rust-analyzer.rustfmt.enableRangeFormatting": true
}
```

#### Vim/Neovim

```vim
autocmd BufWritePre *.rs :silent! !cargo fmt -- %:p
```

### 3. IDE Integration

Most Rust IDEs support rustfmt and clippy:

- **IntelliJ/CLion**: Built-in Rust plugin
- **VS Code**: rust-analyzer extension
- **Vim**: rust.vim plugin
- **Emacs**: rustic-mode

## CI/CD Configuration

### Branch Protection

Configure branch protection rules in GitHub:

1. Go to repository Settings → Branches
2. Add rule for `main`/`master` branch
3. Require status checks to pass:
   - `fmt`
   - `clippy`
   - `test`
   - `security-audit`

### Status Badges

Add these badges to your README:

```markdown
[![CI](https://github.com/leynos/vtcode/actions/workflows/ci.yml/badge.svg)](https://github.com/leynos/vtcode/actions/workflows/ci.yml)
[![Coverage](https://github.com/leynos/vtcode/actions/workflows/coverage.yml/badge.svg)](https://github.com/leynos/vtcode/actions/workflows/coverage.yml)
```

## Troubleshooting

### Common Issues

#### rustfmt not found

```bash
rustup component add rustfmt
rustup update
```

#### clippy warnings not showing

```bash
cargo clippy -- -W clippy::all
```

#### MSRV issues

```bash
cargo msrv --workspace
cargo msrv --workspace set 1.93.0  # Set specific version
```

#### Dependency issues

```bash
cargo update
cargo outdated
cargo udeps
```

### Performance Optimization

#### Faster CI builds

```yaml
# In workflow
- uses: actions/cache@v3
  with:
    path: |
      ~/.cargo/registry
      ~/.cargo/git
      target
    key: ${{ runner.os }}-cargo-${{ hashFiles('**/Cargo.lock') }}
```

#### Parallel jobs

```yaml
strategy:
  matrix:
    os: [ubuntu-latest, macos-latest, windows-latest]
```

## Security

### Dependency Auditing

```bash
# Install cargo-audit
cargo install cargo-audit

# Run audit
cargo audit

# Fix vulnerabilities
cargo audit fix
```

### License Compliance

```bash
# Check licenses (quick overview)
cargo install cargo-license
cargo license --workspace

# Regenerate THIRD-PARTY-NOTICES from Cargo.lock (full automation)
cargo install --locked --features cli cargo-about
scripts/generate-notices.sh          # regenerate the file
scripts/generate-notices.sh --check  # CI mode: exit 1 if out of date
```

The `license-notices` CI job runs `scripts/generate-notices.sh --check` on
every PR to catch stale license notices before merge. The file has a manual
header (`scripts/templates/third-party-header.txt` for in-tree source ports)
and an auto-generated dependency listing
(`scripts/templates/third-party-notices.hbs` via cargo-about).

## References

- [rustfmt Documentation](https://rust-lang.github.io/rustfmt/)
- [clippy Documentation](https://rust-lang.github.io/rust-clippy/)
- [GitHub Actions Documentation](https://docs.github.com/en/actions)
- [Cargo Documentation](https://doc.rust-lang.org/cargo/)
