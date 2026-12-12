# Development Setup

Canonical local setup for contributing to Diapason.

## Prerequisites

- Rust toolchain (stable) via [rustup](https://rustup.rs/)
- Git
- On Linux, the [mold](https://github.com/rui314/mold) linker and a compiler
  that accepts `-fuse-ld=mold` (GCC 12.1 or newer, or clang):
  `.cargo/config.toml` selects it for every Linux build. Install it with your
  package manager, for example `sudo apt-get install mold`. Without it, link
  steps fail; assign `RUSTFLAGS` (for example `RUSTFLAGS=""`) to build without
  it.
- An LLM provider credential: either (a) a shell/workspace env var like
  `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `GEMINI_API_KEY`, `GOOGLE_API_KEY`,
  `ZAI_API_KEY`, `MOONSHOT_API_KEY`, `STEPFUN_API_KEY`, or `MINIMAX_API_KEY`,
  (b) an OAuth session for an auth-managed provider, or (c) a key stored via
  `diapason secret add <provider>`.

## One-Time Setup

```bash
git clone https://github.com/leynos/vtcode.git diapason
cd diapason
./scripts/setup.sh --with-hooks
```

`./scripts/setup.sh` verifies `rustfmt`/`clippy`, installs `cargo-nextest` when
missing, and runs `cargo check`.

## Credential identities

Secure API-key storage is scoped by `(provider, key name)`, where the key name
is the environment variable used for that credential. This keeps multiple
profiles for one provider independent:

```bash
diapason secret add mimo --key-name MIMO_API_KEY
diapason secret add mimo --key-name MIMO_TOKEN_PLAN_KEY
diapason secret status mimo --key-name MIMO_TOKEN_PLAN_KEY
```

Environment variables and workspace `.env` values take precedence over secure
storage. Existing provider-only entries are migrated lazily only when the
requested key is the provider default; non-default profiles require an explicit
key name. Configured `[[custom_providers]]` and `[providers.<name>]` overrides
use the same identity rules.

For debug or release launches:

```bash
./scripts/run.sh
./scripts/run-debug.sh
```

## Daily Development Loop

```bash
# Fast compile check
cargo check

# Fast test loop (recommended)
cargo nextest run

# Fallback if nextest is unavailable
cargo test --workspace
```

## Full Quality Gate

```bash
./scripts/check.sh
```

This runs formatting checks, linting, governance checks, build, tests
(nextest-first), and docs generation.

## Makefile Gate

The repository-root `Makefile` provides the local release/PR checks as
individual targets. `make` uses `check` as its default target. The complete
gate runs sequentially in this order: `check-fmt`, `lint`, `build`, `test`,
`test-harness`, `check-ast-grep`, and `advisory`. The `typecheck` target is
available separately and is not part of the default `check` dependency list.

These are the public targets:

| Target                | Runs                                                               |
| --------------------- | ------------------------------------------------------------------ |
| `check`               | The complete sequential gate                                       |
| `check-fmt`           | `cargo fmt --all -- --check`                                       |
| `lint`                | Shell, policy, spelling, workflow, Clippy and documentation checks |
| `lint-shell`          | Shell syntax and truncated-command checks                          |
| `lint-policies`       | Workflow-security and structured-logging checks                    |
| `spelling`            | Regenerate `typos.toml` and check tracked files for spelling       |
| `github-actions-lint` | Yamllint and actionlint workflow validation                        |
| `lint-clippy`         | Workspace Clippy with warnings denied                              |
| `lint-docs`           | Workspace documentation generation without dependencies            |
| `build`               | Locked workspace build                                             |
| `typecheck`           | Locked workspace check with all targets and features               |
| `test`                | Locked workspace Nextest run                                       |
| `test-harness`        | PTY, pipe and inline-event harness suites                          |
| `check-ast-grep`      | The Diapason ast-grep check when `ast-grep` is installed           |
| `advisory`            | Warn-mode source hygiene and legibility reports                    |

The gate accepts these variables for local toolchain and test-runner overrides:

- `CARGO` selects the Cargo executable (default: `cargo`).
- `BUILD_JOBS` passes the Cargo job setting (default: `--jobs 6`).
- `NEXTEST_PROFILE` selects the Nextest profile (default: `default`).

The gate requires `make`, Rust tooling (`cargo fmt`, Clippy and Cargo
documentation), Python 3 for advisory checks, Bash for shell checks, uv for
spelling, yamllint and actionlint for workflows, and `cargo-nextest` for tests.
The ast-grep scan is optional: `check-ast-grep` reports a skip when the
`ast-grep` executable is unavailable. See
[Structural Rule Checks](testing.md#structural-rule-checks) for installation
and workspace setup instructions.

## Spelling Gate

Run the spelling gate with `make spelling`. It needs `uv`, which fetches the
pinned `typos-config-builder` release and its Python 3.14 interpreter on first
use:

```bash
make spelling
```

The gate regenerates the tracked `typos.toml` from the shared en-GB-oxendict
dictionary and the repository overlay in `typos.local.toml`, checks every
tracked file with Typos, and applies the shared phrase corrections. Never edit
`typos.toml` by hand; commit the file when the gate regenerates it. The overlay
keeps only documented exact external/API or wire terms and fixed historical
identifiers and hashes; correct ordinary prose rather than adding an exception.
`make lint` invokes this target. The spelling tool is separate from the
unchanged Rust toolchain configuration.

## Common Commands

```bash
# Format
cargo fmt --all

# Lint (deny warnings)
cargo clippy --workspace --all-targets --all-features -- -D warnings

# Build
cargo build --workspace

# Docs
cargo doc --workspace --no-deps

# Docs, including private items (maintainer inspection)
cargo doc --workspace --no-deps --document-private-items
```

## Troubleshooting

- Link errors mentioning `mold` or `-fuse-ld=mold` on Linux:
  - Install `mold` (see Prerequisites), or build with `RUSTFLAGS=""` to
    bypass the Cargo configuration's linker flag.
- `cargo nextest` missing:
  - Run `cargo install cargo-nextest --locked`
- No provider credential found:
  - Run `diapason secret add <provider>` to store a key in your OS keyring
    (recommended), or
  - Use `diapason secret add <provider> --key-name <ENV_VAR>` for a non-default
    provider profile, or
  - `export OPENAI_API_KEY="sk-..."` (or the equivalent env var for your
    provider) in your shell, or
  - Run `diapason login <provider>` for OAuth/managed-auth providers (copilot,
    openai, openrouter).
- Script permissions:
  - Run `chmod +x scripts/*.sh`
