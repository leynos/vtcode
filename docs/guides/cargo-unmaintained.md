# Cargo-Unmaintained

Guide for using `cargo-unmaintained` to detect unmaintained dependencies in VT
Code.

## Overview

[`cargo-unmaintained`](https://github.com/trailofbits/cargo-unmaintained) is a
Rust tool that automatically finds unmaintained packages in Rust projects. It
uses heuristics to detect unmaintained packages by checking:

1. **Archived repository** - The package's repository is archived
2. **Not a repository member** - The package is not a member of its named
   repository
3. **Stale dependencies** - The package depends on a package whose latest
   version is incompatible and was released over a year ago, and the package
   either has no repository or its last commit was over a year ago

## Installation

CI installs a pinned release with one local patch. Use the same script for a
result that matches CI:

```bash
python3 scripts/install_cargo_unmaintained.py
```

The published 1.10.0 release aborts the whole scan when a crate that it would
report has only prerelease versions, as the Verus crates behind Regorus do.
`patches/cargo-unmaintained/1.10.0-prerelease-only.patch` treats such a crate
as having no newer normal version, so the scan finishes and still reports it.
The script verifies the crate's checksum, requires the patch to apply exactly
and runs the tests that the patch adds, which need `cargo-nextest`. Before
changing the pinned version, check whether the upstream `latest_version`
function still fails with "has no normal version"
([issue #316](https://github.com/leynos/vtcode/issues/316)). Remove the patch
once it does not.

## Usage

### Basic Scan

Run a scan on the entire workspace:

```bash
cd /path/to/diapason
cargo unmaintained
```

### Verbose Output

Get detailed progress information:

```bash
cargo unmaintained --verbose
```

### JSON Output

For programmatic usage or CI integration:

```bash
cargo unmaintained --json
```

### Check Specific Package

Scan only a specific package:

```bash
cargo unmaintained --package diapason-core
```

### Show Dependency Paths

See which dependencies bring in unmaintained packages:

```bash
cargo unmaintained --tree
```

## Configuration

### Classified baseline

CI runs `scripts/check_unmaintained_baseline.py`. It invokes the pinned
`cargo-unmaintained` release with JSON output, validates the documented output
shape, and compares every stable finding field with
`scripts/cargo_unmaintained_baseline.json`.

The baseline is tracked debt for
[issue #108](https://github.com/leynos/vtcode/issues/108), not an ignore list.
Every entry records its exact package version, repository status kind, stale
dependency requirements, classification, and rationale. The checker
deliberately ignores only the changing age count. A new package, version,
status, requirement, malformed result, scanner error, or invalid baseline fails
CI.

One dropped connection to a dependency's repository host makes the scanner stop
without a result. The checker therefore runs an aborted scan up to three times
and logs each retry. It never repeats a scan that produced a result, and it
fails when every attempt aborts.

Do not add packages to `[package.metadata.unmaintained].ignore` to pass this
check. Do not add `--no-exit-code`, `continue-on-error`, or an automated
baseline refresh. A missing previous finding is reported as eligible for manual
removal after it has been reviewed.

### GitHub Token (Optional)

To check if repositories are archived, you can set a GitHub token:

```bash
# Recommended: Path to file containing token
export GITHUB_TOKEN_PATH="$HOME/.github_token"

# Or: Direct token value (less secure)
export GITHUB_TOKEN="your_token_here"
```

Save token to config file:

```bash
cargo unmaintained --save-token
```

## Exit Codes

- `0` - No unmaintained packages found
- `1` - Unmaintained packages found
- `2` - Irrecoverable error occurred

## Common Options

| Option                 | Description                                                   |
| ---------------------- | ------------------------------------------------------------- |
| `--color <WHEN>`       | Colour output: `always`, `auto`, or `never` (default: `auto`) |
| `--fail-fast`          | Exit as soon as an unmaintained package is found              |
| `--json`               | Output JSON (experimental)                                    |
| `--max-age <DAYS>`     | Max age for repository commits (default: 365)                 |
| `--no-cache`           | Disable disk caching                                          |
| `--no-exit-code`       | Don't set exit code on unmaintained packages                  |
| `--no-warnings`        | Suppress warnings                                             |
| `-p, --package <NAME>` | Check only a specific package                                 |
| `--purge`              | Remove cached data and exit                                   |
| `--tree`               | Show dependency paths to unmaintained packages                |
| `--verbose`            | Show detailed progress information                            |

## Integration with Diapason Development

### Pre-commit Check

Add to your pre-commit workflow to catch unmaintained dependencies early:

```bash
#!/bin/bash
# .git/hooks/pre-commit
python3 scripts/check_unmaintained_baseline.py
```

### CI/CD Integration

Add to your GitHub Actions workflow:

```yaml
- name: Check for unmaintained dependencies
  run: python3 scripts/check_unmaintained_baseline.py
```

### Periodic Audits

Run periodic audits to catch newly unmaintained packages:

```bash
# Monthly audit
cargo unmaintained --verbose --tree
```

## Troubleshooting

### GitHub API Rate Limits

If you see `401` or rate limit errors, set a GitHub token:

```bash
export GITHUB_TOKEN_PATH="$HOME/.github_token"
```

### Slow Scans

For large workspaces like Diapason, scans can take time. Use these options to
speed up:

```bash
# Disable caching for fresh scan
cargo unmaintained --no-cache

# Suppress warnings for cleaner output
cargo unmaintained --no-warnings
```

### False Positives

The scanner uses maintenance heuristics; an entry may need an upstream review,
but CI does not suppress it. If a finding is new or changes:

1. Inspect the package's lockfile and dependency path.
2. Check its repository and release metadata.
3. Open or update the tracking issue with the evidence.
4. Deliberately update the classified baseline only when the finding remains
   accepted debt.

## Example Output

```text
Scanning 632 packages and their dependencies
archival status of `some-crate` using GitHub API...ok (unarchived)
membership of `some-crate` using shallow clone...ok (member)
latest version of `another-crate` using crates.io index...ok (1.2.3)

`old-crate` appears to be unmaintained
  Repository: https://github.com/user/old-crate
  Last commit: 548 days ago
  Used by: diapason-core -> dependency-chain -> old-crate
```

## Resources

- [cargo-unmaintained GitHub Repository](https://github.com/trailofbits/cargo-unmaintained)
- [crates.io page](https://crates.io/crates/cargo-unmaintained)
- [Trail of Bits Blog](https://www.trailofbits.com/)

## License

cargo-unmaintained is licensed under AGPLv3.
