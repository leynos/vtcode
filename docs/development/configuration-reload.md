# Configuration reset and loading

This guide describes the implementation contract for resetting and loading
configuration.

## Shared reset service

`diapason_core::config::ConfigService::reset` is the single reset path for the
CLI. It resolves the selected layer through the current
`ConfigDefaultsProvider`, validates an optional explicit path against known
layers, rejects symlinks and non-regular files, writes an empty TOML document
atomically, invalidates the workspace cache, and reloads the effective layer
stack. It never touches credential storage.

The CLI maps `diapason config reset` to the workspace layer, `--global` to the
canonical user layer, and `--project` to the current project profile. An
explicit `--config path` selects the workspace-layer file for that invocation.
Reset remains command-owned during startup so a malformed configuration can be
repaired without provider authentication or model initialization.

## Loading contract

Diapason reads configuration at startup. It does not watch configuration files,
so an edit applies to the next run.

Normal startup uses a repair-capable loader for legacy repository files. If an
otherwise parseable workspace or project file still contains protected provider
definitions or endpoint/credential overrides from an older flattened write,
only those fields are removed atomically and the configuration is loaded again.
Malformed or symlinked files remain errors, and explicitly selected config
files are never repaired.

Planning-mode policy changes are repository writes too: entering or leaving
Planning mode must persist only the tool-policy fields in the workspace layer.
The shared repository-safe writer removes trusted custom providers and provider
endpoint/credential overrides, including stale copies left by older releases.

## Verification

Use nextest for focused checks:

```bash
cargo nextest run --locked -p diapason-config
cargo nextest run --locked -p diapason-core -E 'test(/reset/)'
RUSTFLAGS='-D warnings' cargo check --locked --tests -p diapason-config -p diapason-core -p diapason
```

Reset and loading tests must cover layer preservation, cache invalidation,
explicit paths, symlink/non-regular-file rejection and malformed files.
