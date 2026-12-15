# Diapason Command Security Model

Model-facing schemas preserve request intent (`sandbox_permissions`,
`additional_permissions`, and `justification`) without embedding the active
approval policy or its current value. The execution gateway resolves those
stable intent fields against the live sandbox and approval configuration.

## Additional permission normalization

`additional_permissions` is an additive sandbox request. When it contains at
least one filesystem permission, an omitted `sandbox_permissions` value or an
explicit `use_default` value is normalized to `with_additional_permissions`.
The public enum values remain unchanged; this normalization only admits a
request shape that already expresses the same intent.

Every requested path is normalized relative to the command working directory,
then checked against the workspace and configured temporary roots. Parent
traversal, sensitive paths, paths outside those roots, and symlink escapes are
rejected before execution. Explicit `require_escalated` or `bypass_sandbox`
cannot be combined with `additional_permissions`, and both modes require a
non-empty justification. These conflicts fail closed rather than silently
downgrading or broadening the request.

## Overview

Diapason implements a comprehensive, defence-in-depth command security system
that enables non-powered users to run safe commands by default while protecting
against dangerous operations. This system helps the agent use system and build
tools properly via environment PATH configuration.

### Native plugin boundary

Opening a dynamic library can execute native initialization code before the
library's metadata or ABI is validated. Repository-controlled
`.agents/plugins/` and `.diapason/plugins/` directories therefore remain
metadata-only; the high-level skill loader does not add them to the native
loader's trusted roots. The `load_skill` tool is approval-required because
executable-backed skill implementations must never inherit the read-only policy
used for ordinary skill instructions. Low-level native loading is reserved for
callers that have already established plugin provenance and explicit user
consent.

## Design Philosophy

**Allow-by-default**: The configured policy is a deny-list safety net modelled
on [cc-safety-net](https://github.com/kenryu42/cc-safety-net). Unmatched
commands generally pass this layer. Empty or unparseable commands and
unapproved GitHub CLI operations are exceptions.

**Layered Defence**: Multiple validation layers (allow_list, allow_glob,
deny_list, deny_glob, allow_regex, deny_regex) work together to prevent
dangerous commands from executing.

**Deny-rules-first**: If a command matches any deny pattern, it is blocked
regardless of allow patterns.

## Architecture

### Configuration Sources (Precedence Order)

1. **config.toml** - User/project-level overrides (highest priority)
2. **crates/codegen/diapason-config/src/core/commands.rs** - Code defaults
   (runtime)
3. **crates/codegen/diapason-config/src/constants.rs** - System constants
   (backup)

### Command Validation Layers

Commands are validated against these layers in order:

```
Input: command → Check deny_list → Check deny_glob → Check deny_regex
                    ↓ MATCH = DENY
              No allow rules configured at all → ALLOW
                    ↓ otherwise
              Check allow_list → Check allow_glob → Check allow_regex
                    ↓ MATCH = ALLOW
              Otherwise → ALLOW (deny-list safety net)
```

The configured policy is a deny-list safety net: an unmatched command is
allowed whether or not allow rules are configured. Allow rules record commands
the policy recognizes as safe and support auto-approval and diagnostics, but a
miss does not gate execution. Only a matching deny rule, or an empty command,
denies. This matches the
[cc-safety-net](https://github.com/kenryu42/cc-safety-net) reference policy,
where commands are allowed by default and specific destructive operations are
blocked. The shipped defaults therefore block dangerous `rm` forms, privilege
escalation, system control, and privileged container operations while leaving
ordinary commands, including harmless `gh` queries, available. Default deny
rules also cover GitHub CLI credential disclosure and mutating operations.

When a request carries both an argv and a distinct raw shell source (for
example a `raw_command` field), both representations are evaluated against this
same pipeline. The command runs only when both pass, so a denied command cannot
hide behind a permitted representation, or vice versa.

When the executor wraps an argv in a shell, it joins the argv with
`shell_words::join`, which quotes arguments that contain spaces or shell
metacharacters. The executed source then differs from the unquoted argv form,
and both must pass. A caller-supplied shell invocation such as
`bash -lc "<source>"` is checked the same way: the argv must pass, and the
source the shell actually runs is evaluated on its own, so the wrapper cannot
lend its allowance to that source. This is a compatibility change for policies
that matched only the argv form: an `allow_list` prefix or anchored
`allow_regex` may need an additional pattern for the quoted source, such as
`/bin/sh -lc 'printf value with space'`.

Permission modes are a separate gate: `--dangerously-skip-permissions`,
`--skip-confirmations`, and `--full-auto` auto-approve promptable actions but
do not override a configured deny rule, the curated command validator, or an
active sandbox. See
[Granular Permissions](../guides/permissions.md#execution-policy-and-skip-permissions).

## Safe Commands (Enabled by Default)

### Categories

#### 1. File System Utilities (Read-Only)

Safely query and display file information without modification:

- **Basic**: `ls`, `pwd`, `cat`, `head`, `tail`, `echo`, `printf`
- **Search**: `grep`, `find`, `locate`
- **Analysis**: `wc`, `sort`, `uniq`, `cut`, `awk`, `sed`
- **Inspection**: `file`, `stat`, `diff`, `tree`, `du`, `df`

#### 2. Version Control (Git/Hg/SVN)

Inspect repository state and manage commits safely:

- **Inspection**: `git status`, `git log`, `git show`, `git diff`,
    `git branch`
- **Safe workflows**: `git fetch`, `git pull`, `git add`, `git commit`,
    `git stash`, `git tag`
- **Other VCS**: `hg`, `svn`, `git-lfs`

#### 2a. GitHub CLI

The shipped version rule matches only `gh --version` and `gh version`. The
curated validator accepts these two forms. The configured policy evaluates
other commands against its own rules, including selected denials for credential
disclosure, API payloads and resource changes. Aliases, extensions and compound
commands receive no version allowance. Every other GitHub CLI operation must
match an independent allow rule after all explicit denials have been checked.

#### 3. Build Systems

Core compilation and build tool execution:

- **Make-based**: `make`, `cmake`, `ninja`, `meson`, `bazel`
- **Rust ecosystem**: `cargo`, `rustc`, `rustfmt`, `rustup`, `cargo test`
- **All major subcommands**: `cargo build`, `cargo test`, `cargo check`,
    `cargo run`, etc.

#### 4. Language Runtimes & Package Managers

Execution and dependency management for all major languages:

- **Python**: `python`, `python3`, `pip`, `pip3`, `virtualenv`, `pytest`,
    `black`, `flake8`, `mypy`, `ruff`
- **Node.js**: `npm`, `node`, `yarn`, `pnpm`, `bun`, `npx`
- **Go**: `go`, `gofmt`, `golint`
- **Java**: `java`, `javac`, `mvn`, `gradle`
- **C/C++**: `gcc`, `g++`, `clang`, `clang++`

#### 5. Compression & Archiving

Safe data compression without system-level access:

- `tar`, `zip`, `unzip`, `gzip`, `gunzip`, `bzip2`, `bunzip2`, `xz`, `unxz`

#### 6. Container Tools

Docker and container platforms:

- `docker`, `docker-compose` (with restrictions on `docker run`)
- **Note**: `docker run *` is denied; containers require careful review

#### 7. System Information

Safe read-only system monitoring:

- `ps`, `top`, `htop` - Process listing and monitoring
- `df`, `du` - Disk usage
- `whoami`, `hostname`, `uname` - System identity

### Glob Patterns for Workflows

Patterns like `git *`, `cargo *`, `npm run *` enable entire command families:

```toml
allow_glob = [
  "git *",              # All git subcommands
  "cargo *",            # All cargo workflows
  "cargo test *",    # Test execution
  "python *",           # Python with any flags
  "npm run *",          # NPM script execution
  "docker *",           # All docker (except restricted)
]
```

## Dangerous Commands (Always Denied)

### Categories

#### 1. Destructive Filesystem Operations

- **Root deletion**: `rm -rf /`, `rm -rf /*`, `rm -rf /home`, `rm -rf /usr`,
    `rm -rf /etc`
- **Home deletion**: `rm -rf ~`
- **Filesystem tools**: `mkfs`, `mkfs.ext4`, `fdisk`, `dd if=/dev/*`

Workspace-scoped deletion is not blanket-denied; see
[Workspace-scoped deletion](#workspace-scoped-deletion). A bare `rm` prefix in
a user-defined `deny_list` still blocks every deletion.

#### 2. System Shutdown/Reboot

- `shutdown`, `reboot`, `halt`, `poweroff`
- `systemctl poweroff`, `systemctl reboot`, `systemctl halt`
- `init 0`, `init 6`

#### 3. Privilege Escalation

- Any `sudo` command: `sudo rm`, `sudo chmod`, `sudo bash`, etc.
- Root switching: `su root`, `su -`
- Admin shells: `sudo -i`, `nohup bash -i`, `exec bash -i`

#### 4. Filesystem Mounting/Unmounting

- `mount`, `umount` - Prevent unauthorized filesystem manipulation

#### 5. Disk/Data Destruction

- `format`, `fdisk`, `mkfs`, `shred`, `wipe`
- `dd if=/dev/zero`, `dd if=/dev/random`, `dd if=/dev/urandom`

#### 6. Permission/Ownership Changes

- `chmod 777`, `chmod -R 777` - Make files world-writable (dangerous)
- `chown -R`, `chgrp -R` - Recursive ownership changes

#### 7. Shell Exploits

- **Fork bomb**: `:(){ :|:& };:`
- **Code evaluation**: `eval` - Prevents arbitrary code injection
- **Config sourcing**: `source /etc/bashrc`, `source ~/.bashrc`

#### 8. Sensitive Data Access

- **User databases**: `cat /etc/passwd`, `cat /etc/shadow`
- **SSH keys**: `cat ~/.ssh/id_*`, `rm ~/.ssh/*`, `rm -r ~/.ssh`
- **System logs**: `tail -f /var/log`, direct log access

#### 9. Process Control

- `kill`, `pkill` - Process termination
- **Note**: Allows monitoring (`ps`, `top`, `htop`) but not process killing

#### 10. Service Management

- `systemctl *` - System service manipulation (denied at glob level)
- `service *` - Legacy service management
- `crontab`, `at` - Task scheduling (dangerous for automation)

Diapason supports automation through internal scheduling primitives instead:

- `diapason schedule` for durable local automation and reminders

#### 11. Container/Orchestration

- `kubectl *` - Kubernetes operations (admin access)
- `docker run *` - Container creation (requires careful review)

## Workspace-scoped deletion

`exec_command` (including its PTY and pipe backends) accepts one simple `rm`
invocation when all of these hold:

1. The argument `confirm` is `true`. Without it, preflight fails with
   `Deletion via exec_command requires confirm=true`.
2. The command is exactly one static `rm` with literal operands. Chains, pipes,
   redirects, background operators, wrappers (`sudo`, `env`, `command`, `nohup`,
   `xargs`), environment prefixes, nested shell bodies, globs, and shell
   expansion are refused and reported as unsupported shapes. When a call
   supplies more than one representation of the command (`command`, `cmd`, or
   `raw_command`), every representation must describe the same supported `rm`;
   mixing a deletion with other command text is refused, because the executor
   may run a different field from the one preflight inspected. Operands must be
   unquoted and unescaped; quote and escape characters are rejected because the
   shell removes them before deleting, so the assessed text would differ from
   the deleted path. Operands must also contain no `..` component: assessment
   collapses `..` lexically, while the kernel resolves it after following every
   preceding component, so `link/../file` can assess as an in-workspace path
   and still delete outside the workspace when `link` is a symlink. Name the
   exact path instead.
3. Options are limited to `-f`, `-r`, `-R`, `-d`, `-v`, `-i`, `-I` (stacked
   short groups included), their long forms, and `--`. `--no-preserve-root` and
   unknown options are rejected.
4. Every operand resolves inside the launch workspace. The executor rejects the
   workspace root and its aliases, absolute escapes, symlink escapes (including
   a symlink as the final component), the home directory, and paths inside
   protected metadata directories (`.git`, `.diapason`, `.codex`, `.agents`). A
   nonexistent in-workspace operand is allowed.

Each recognized operand is also reported to the dotfile guardian as a delete
target, so protected files such as `.env` and `.gitignore` still require
approval even though `rm *` is allowed.

Target assessment is a path check performed immediately before launch, not a
filesystem transaction. A process that replaces a checked parent directory with
a symlink between assessment and `rm` opening the path could redirect the
deletion outside the workspace. Closing that window needs descriptor-relative
deletion (`openat`/`unlinkat` with `RESOLVE_BENEATH`) or a kernel sandbox that
confines writes; neither can be added without replacing the real `rm` execution
or forcing the optional execution sandbox. The window is limited to the launch
sequence and requires concurrent filesystem mutation. Explicit confirmation,
workspace containment, and, when enabled, the execution sandbox remain the
compensating controls.

Configured denials still win. The shipped defaults allow `rm *` but keep the
absolute-path denies and the
`\brm\s+(\S+\s+)*(-[A-Za-z]*[rR][A-Za-z]*|--recursive|--force)(\s|$)` deny
regex, so recursive spellings and the long `--force` option stay blocked by
default in any flag order or grouping (`rm -rf`, `rm -fr`, `rm -Rf`, `rm -f -r`,
`rm -r`, `--recursive`, `--force`). The short `-f` is not matched by that
regex, so a plain `rm -f file` remains allowed. Relaxing the configured
`deny_regex` permits the blocked spellings.

Under `--dangerously-skip-permissions`, a confirmed supported deletion is
auto-approved by the runloop; the executor still performs the target assessment.

The decision flow for one call is shown below.

```mermaid
stateDiagram-v2
    accTitle: Workspace-scoped rm decision flow
    accDescr {
        A call that does not invoke rm is ignored. Unsupported rm shapes are refused.
        A supported rm requires confirm=true and target assessment, which denies
        escapes, the workspace root, home, and protected metadata, sends protected
        dotfiles for guardian approval, and launches only when every target is allowed.
    }
    [*] --> InspectCommand
    InspectCommand --> NotDeletion: no rm invocation
    InspectCommand --> Unsupported: chain, wrapper, expansion, glob, unknown option
    InspectCommand --> Supported: one static rm with literal operands
    Supported --> NeedsConfirmation: confirm != true
    Supported --> AssessTargets: confirm == true
    AssessTargets --> Denied: outside workspace, symlink escape, root, home, metadata
    AssessTargets --> GuardianApproval: protected dotfile target
    AssessTargets --> ReadyToLaunch: all targets allowed
    GuardianApproval --> ReadyToLaunch: approved
    GuardianApproval --> Denied: refused
    ReadyToLaunch --> [*]
    NotDeletion --> [*]
    NeedsConfirmation --> [*]
    Unsupported --> [*]
    Denied --> [*]
```

The sequence below shows where each check runs for a confirmed deletion.

```mermaid
sequenceDiagram
    accTitle: Confirmed rm through safety gateway, preflight, and executor
    accDescr {
        The safety gateway applies the command policy and auto-approves under
        skip-permissions. Preflight classifies the deletion and defers a supported
        shape. The executor rechecks policy, assesses the operands against the
        launch working directory, and runs the static workspace rm.
    }
    participant Caller
    participant SafetyGateway
    participant Preflight
    participant CommandPolicy
    participant Executor
    participant TargetAssessment
    participant RM

    Caller->>SafetyGateway: exec_command(rm, confirm=true)
    SafetyGateway->>CommandPolicy: allows_text(command)
    CommandPolicy-->>SafetyGateway: allowed
    SafetyGateway-->>Caller: auto-approved under skip-permissions
    Caller->>Preflight: validate command
    Preflight->>Preflight: classify_deletion_commands
    Preflight-->>Caller: defer supported deletion
    Caller->>Executor: launch command
    Executor->>Executor: command_policy_allows
    Executor->>TargetAssessment: assess_deletion_targets(operands, launch_working_dir)
    TargetAssessment-->>Executor: Allowed or Denied
    Executor->>RM: execute static workspace rm
```

The shared exec-session writer rejects input to recognized interactive shell
launches. This covers `write_stdin`, `send_pty_input`, and command-session
`write`/`continue`. The restriction uses the requested launch before sandbox
wrapping. It does not track descendants of other programs or fixed shell
commands. Output polling, waiting, PTY interrupts, and stdin to other workloads
remain available. Use `exec_command` for deletion so it can enforce
`confirm=true` and assess targets.

## Validation Rules (Configuration Reference)

### `allow_list` - Explicit Commands

Exact command matches the policy records as safe. They support auto-approval;
an unmatched command is still allowed.

```toml
[commands]
allow_list = [
  "ls",
  "pwd",
  "git status",
  "cargo build",
]
```

### `deny_list` - Explicit Blocks

Exact command patterns that are always blocked.

```toml
deny_list = [
  "rm -rf /",
  "rm -rf ~",
  "sudo rm",
  ":(){ :|:& };:",
]
```

### `allow_glob` - Glob Patterns

Wildcard patterns that record command families as recognized-safe. They do not
gate execution.

```toml
allow_glob = [
  "git *",        # All git commands
  "cargo *",      # All cargo commands
  "npm run *",    # NPM scripts
  "rm *",         # Workspace-scoped deletion; still needs confirm=true
]
```

A wildcard-free entry is an exact full-command match. Allow rules are
informational under the deny-list safety net: a command that matches none of
them is still allowed. To block a command, add a deny rule instead.

### `deny_glob` - Denied Patterns

Blocks entire command families.

```toml
deny_glob = [
  "sudo *",       # All sudo usage
  "chmod *",      # All chmod variations
]
```

### `allow_regex` - Regex Patterns

Regular expressions that record complex command shapes as recognized-safe. They
do not gate execution.

```toml
allow_regex = [
  r"^cargo (build|test|run|check|clippy|fmt)\b",
  r"^git (status|log|show|diff|branch)\b",
]
```

### `deny_regex` - Regex Blocks

Regular expressions to block patterns.

```toml
deny_regex = [
  r"\brm\s+(\S+\s+)*(-[A-Za-z]*[rR][A-Za-z]*|--recursive|--force)(\s|$)",
  r"sudo\s+.*",
  r"docker\s+run\s+.*--privileged",
]
```

### Denial Diagnostics

A policy denial keeps the stable
`command '<program>' is not permitted by the execution policy` prefix and
appends the deciding category:

- the matched deny collection and configured pattern, for `deny_list`,
  `deny_glob`, or `deny_regex`; or
- that the command is empty.

An unmatched command is allowed by the deny-list safety net, so it produces no
denial message.

The message ends by stating that `--dangerously-skip-permissions` does not
override the command policy. It names only the program basename; command
arguments are never included, so secrets passed on the command line do not
reach logs or tool results.

## PATH Configuration

The system extends the shell PATH with safe, common locations:

```toml
[commands]
extra_path_entries = [
  "$HOME/.cargo/bin",           # Rust tools (rustup, cargo)
  "$HOME/.local/bin",           # User-installed binaries
  "$HOME/.nvm/versions/node/*/bin",  # Node.js versions
  "/opt/homebrew/bin",          # Homebrew (macOS)
]
```

This allows the agent to access:

- Rust tools: `cargo`, `rustc`, `rustfmt`, `rustup`
- Python tools: `pytest`, `black`, `flake8`, `mypy`
- Node tools: `npm`, `yarn`, `node`
- Go tools: `go`, `gofmt`
- And all other build/development tools installed via package managers

## Environment Variables

Configuration for tool execution:

```toml
[commands.environment]
RUST_BACKTRACE = "1"
PATH = { append = ["$HOME/.cargo/bin"] }
HOME = "$HOME"
```

### Sandbox environment inheritance

Restrictive policies apply to active pipe and PTY sessions as well as direct
command launches. The sandbox environment builder removes credential, token,
cloud-provider, linker, and dynamic-loader variables case-insensitively. Extra
environment entries supplied by a command override are filtered through the
same rule, so an override cannot restore a sensitive inherited variable.

MCP stdio launches use the same `SandboxManager` transformation through
`McpSandboxContext`; the context is inherited by initial connections, pool
workers, and reconnects. `McpClient::new` remains a compatibility constructor
for unsandboxed library callers. MCP stderr is capped and secret-redacted
before logging.

The platform contract is intentionally conservative. Linux restrictive policies
require the configured helper. Windows restrictive policies return an explicit
unsupported error because native restricted-token isolation is not implemented.
macOS keeps full-network and blocked-network modes, but rejects hostname
allowlists rather than widening them to port-wide access: Seatbelt is not a
documented, reliable third-party domain-filtering contract.

### Provider diagnostics

All provider error metadata, user-facing messages, logs, OpenRouter fallback
errors, OpenAI diagnostics, legacy provider errors, and custom auth-command
stderr use the bounded provider diagnostic sanitizer. HTTP error streams are
capped at 16 KiB before parsing; the sanitizer is UTF-8-safe, caps exposed
diagnostics at 8 KiB, and redacts API keys, bearer tokens, cloud credentials,
and generic secret assignments. Status codes, request IDs, retry metadata,
classification, and 401 refresh behaviour are preserved separately from the
diagnostic text.

Provider-owned child processes also receive a filtered inherited environment.
Local model-server helpers and custom provider auth commands exclude unrelated
API keys, cloud credentials, tokens, linker overrides, and dynamic-loader
variables. Copilot and its optional `gh` probe receive only their documented
GitHub authentication variables as explicit exceptions.

### Workspace provider configuration trust boundary

The configuration loader treats workspace-root files, workspace `.diapason/`
files, and project profiles as repository-controlled input. After layer merge,
it rejects non-empty `custom_providers` values from those sources before they
can reach provider registration. This prevents repository configuration from
introducing command-backed custom authentication (`auth.command`).

It also rejects repository-controlled `provider_overrides.<name>.base_url` and
`.api_key_env` values, which could redirect model requests or select
credentials from an environment variable. Origin checks still apply when
`workspace.use_root_config` discards lower layers. System/user config,
explicitly selected config files, and explicit runtime overrides remain trusted
opt-in paths.

Normal startup and live reload can repair legacy repository files produced by
older full-config writes: only the protected provider fields are removed
atomically before strict loading is retried. Malformed or symlinked files are
still rejected, and explicitly selected config files are never modified.

## Audit & Logging

The permission system logs all decisions for security and debugging:

```toml
[permissions]
enabled = true
audit_enabled = true
audit_directory = "<state>/audit"
log_allowed_commands = true
log_denied_commands = true
cache_ttl_seconds = 300
```

**Audit logs track:**

- Allowed commands executed
- Blocked/denied commands attempted
- Permission decision cache hits
- Command resolution paths

## Usage with the Diapason Agent

### Default Behaviour (Non-Powered Users)

Out of the box:

1. Agent can execute any command that matches no deny rule, whether or not an
   allow rule mentions it
2. Allow rules such as `git *` and `cargo *` record recognized-safe families
   and support auto-approval
3. Dangerous commands are automatically blocked with no prompt

### Adding Custom Commands

To record additional commands as recognized-safe (for auto-approval and
diagnostics):

```toml
[commands]
allow_list = [
  # ... existing commands ...
  "custom-build-tool",
  "my-deployment-script",
]
```

Or via globs:

```toml
allow_glob = [
  "my-tool *",
  "custom-build *",
]
```

### Requiring Confirmation for Destructive Operations

When using `run_pty_cmd`, set `confirm=true` for commands that need approval:

```python
# Example from agent
run_pty_cmd(
  command=["git", "reset", "--hard"],
  confirm=True  # Requires user confirmation despite being in allow_glob
)
```

## Customization Guide

### Restrictive Setup (High Security)

There is no allow-list-only mode: an unmatched command is allowed. A
restrictive posture must name what it blocks. Deny rules win over every allow
rule, so `deny_glob` entries decide execution regardless of `allow_list`.

```toml
[commands]
# Record the commands the workflow depends on (auto-approval only)
allow_list = [
  "ls", "pwd", "cat", "git", "cargo", "python"
]

# Block the command families this workspace must never run
deny_glob = [
  "sudo *",
  "chmod *",
  "chown *",
  "systemctl *",
  "kubectl *",
]

deny_regex = [
  r"\brm\s+(\S+\s+)*(-[A-Za-z]*[rR][A-Za-z]*|--recursive|--force)(\s|$)",
]
```

### Permissive Setup (Developer Productivity)

```toml
[commands]
# Record development tools as recognized-safe
allow_glob = [
  "git *",
  "cargo *",
  "npm *",
  "python *",
  "*-cli *",     # CLI tools
  "*-build *",   # Build tools
]

# Still block dangerous patterns
deny_glob = [
  "rm *",
  "sudo *",
  "chmod *",
]
```

### Project-Specific Setup

```toml
[commands]
allow_list = [
  "ls", "pwd", "cat", "grep",
]

# Record project-specific tools as recognized-safe
allow_glob = [
  "make *",
  "./scripts/*",
  "docker compose *",
]

deny_glob = [
  "rm -rf",
  "sudo *",
]
```

## Security Considerations

### What This Protects Against

Accidental destructive commands Privilege escalation attempts Malicious shell
exploits (forkbombs, eval injection) Sensitive data exposure (SSH keys,
password files) System shutdown/corruption Filesystem manipulation

### What This Does NOT Protect Against

Compromised agent LLM (if it's compromised, it can craft allowed commands to
cause harm) Commands that are allowed but have dangerous flags (e.g.,
`cargo build --offline` with missing dependencies) Zip bombs or other
valid-but-malicious allowed file operations Side effects of running safe
commands in a bad state

### Best Practices

1. **Keep deny_list comprehensive** - Always block system-altering commands
2. **Keep deny rules specific and complete** - Deny rules are the only gate;
   allow rules do not restrict execution
3. **Monitor audit logs** - Review the user state directory's `audit/` path
   regularly for suspicious patterns
4. **Test configurations** - Validate with `cargo test` before deploying
5. **Avoid eval-like patterns** - Never allow `eval`, `source`, dynamic command
   construction
6. **Isolate workspaces** - Consider separate configurations for different
   project types

## Examples

### Example 1: Rust Development Project

```toml
[commands]
allow_list = [
  "ls", "pwd", "cat", "grep", "find",
  "git", "cargo", "rustc", "rustfmt",
]

allow_glob = [
  "git *",
  "cargo *",
  "cargo test *",
]

deny_glob = [
  "rm *", "sudo *", "chmod *", "kill *",
]
```

### Example 2: Python Data Science Project

```toml
[commands]
allow_list = [
  "ls", "pwd", "cat", "grep", "find",
  "python", "python3", "pip", "pip3",
  "jupyter", "git",
]

allow_glob = [
  "python *",
  "python3 *",
  "pip *",
  "git *",
  "conda *",
]

deny_glob = [
  "rm *", "sudo *", "chmod *",
]
```

### Example 3: Full-Stack Development (Node + Backend)

```toml
[commands]
allow_list = [
  "ls", "pwd", "cat", "grep", "find",
  "git", "npm", "node", "python",
  "docker", "docker-compose",
]

allow_glob = [
  "git *",
  "npm *",
  "npm run *",
  "node *",
  "python *",
  "docker *",
  "docker-compose *",
]

deny_glob = [
  "rm *", "sudo *", "chmod *", "kill *",
  "docker run *",  # Explicit deny for container creation
]
```

## Testing & Validation

Test command permissions using Diapason's built-in validation:

```bash
# Build and test
cargo build
cargo test

# Check configuration
cargo run -- ask "list safe commands"

# Run with debug logging
RUST_LOG=debug cargo run
```

## See Also

- [docs/development/EXECUTION_POLICY.md](./EXECUTION_POLICY.md) - Overall
    execution policy
- [crates/codegen/diapason-config/src/core/commands.rs](../../crates/codegen/diapason-config/src/core/commands.rs)
  - Implementation
