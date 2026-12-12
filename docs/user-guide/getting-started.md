# Getting Started with Diapason

Welcome to Diapason. This guide introduces the headless coding agent and its
command-line workflows. The former interactive terminal interface, chat
commands, first-run wizard, and slash commands have been removed. See the
[headless migration guide](../development/diapason-headless-migration.md) if
you are moving from an earlier release.

## What Makes Diapason Special

Diapason represents a modern approach to AI-powered software development,
featuring:

- **Multi-Provider LLM Support** - Gemini, OpenAI, Anthropic, Meta AI,
    DeepSeek, OpenRouter, Z.AI, Moonshot, StepFun, MiniMax, and more
- **Headless workflows** - Use `ask` for tool-free prompts and `exec` for
    workspace tasks with tools
- **Advanced Code Intelligence** - Tree-sitter parsers for 6+ programming
    languages
- **Enterprise-Grade Safety** - Comprehensive security controls and path
    validation
- **Flexible Configuration** - TOML-based configuration with granular policies
- **Research-Preview Features** - Cutting-edge agent coordination and context
    engineering
- **Workspace-First Operations** - Full read/write/command access within
    `WORKSPACE_DIR` and built-in project indexing

## Prerequisites

### System Requirements

- **Rust**: 1.88+ (stable recommended)
  - Install from [rustup.rs](https://rustup.rs/)
  - Includes Cargo package manager
- **Git**: For version control and cloning the repository
- **Operating System**: macOS, Linux, or Windows (with WSL2)

For contributor workflow setup (tooling, checks, and test loop), use the
canonical [Development Setup](../development/DEVELOPMENT_SETUP.md) guide.

### API Requirements

Choose one of the supported LLM providers:

- **Gemini** (Primary): `export GEMINI_API_KEY=your_key_here` or
    `export GOOGLE_API_KEY=your_key_here`

  - Get from [Google AI Studio](https://aistudio.google.com/app/apikey)
  - Default model: `gemini-3-flash-preview`; also supports Gemini 3.7 Flash,
    Gemini 3.6 Flash, Gemini 3.5 Flash, and Gemini 3.1 Pro

- **OpenAI**: `export OPENAI_API_KEY=your_key_here`

  - Get from [OpenAI Platform](https://platform.openai.com/api-keys)
  - **ChatGPT subscription (no API key needed):** Run `diapason login openai`.
    Diapason performs an in-process PKCE browser
    login — the Codex CLI is **not** required. By default, Diapason reuses
    Codex's public OAuth client identity as an **unofficial compatibility
    mechanism** (OpenAI has not documented or guaranteed third-party reuse; a
    public client ID is not authorization to reuse another tool's
    registration). If you have Codex CLI installed, Diapason can also reuse its
    `~/.codex/auth.json` via `diapason login openai --from-codex`. See the
    [OAuth guide](../guides/oauth-authentication.md) for details.

- **xAI (Grok)**: `export XAI_API_KEY=your_key_here`
  - Get from the [xAI Console](https://console.x.ai/)
  - Default model: `grok-4.6`; see the
    [xAI provider guide](../providers/PROVIDER_GUIDES.md#xai-grok)

- **Anthropic**: `export ANTHROPIC_API_KEY=your_key_here`
  - Get from [Anthropic Console](https://console.anthropic.com/)

- **Meta AI**: `export MODEL_API_KEY=your_key_here` or
    `export META_API_KEY=your_key_here`
  - Get from the
    [Meta AI developer documentation](https://dev.meta.ai/docs/llms.txt)
  - Default model: `muse-spark-1.2`; see the
    [Meta AI provider guide](../providers/meta.md)

- **Z.AI**: `export ZAI_API_KEY=your_key_here`
  - Get from [Z.AI Platform](https://z.ai/docs)
  - Models: GLM-5.3, GLM-5.3 Flash (320B/18B, hybrid attention, native vision,
    1M context), GLM-5.2
  - Default model: `glm-5.3`; Flash is `glm-5.3-flash` (recommended
    `reasoning_effort: max` / `xhigh`); see the
    [Z.AI provider guide](../providers/zai.md) and
    [GLM-5.3 Flash guide](https://docs.z.ai/guides/vlm/glm-5.3-flash)

- **Moonshot (Kimi)**: `export MOONSHOT_API_KEY=your_key_here`
  - Get from [Moonshot Platform](https://platform.moonshot.ai/docs)
  - Models: Kimi K3, K2.7 Code, K2.5
  - Default model: `kimi-k3`; see the
    [Moonshot provider guide](../providers/PROVIDER_GUIDES.md#moonshot-kimi)

- **StepFun**: `export STEPFUN_API_KEY=your_key_here`
  - Get from [StepFun Platform](https://platform.stepfun.ai/docs)
  - Models: Step-3.7-Flash
  - Default model: `step-3.7-flash`

- **MiniMax**: `export MINIMAX_API_KEY=your_key_here`
  - Get from [MiniMax Platform](https://platform.minimax.io/docs)
  - Models: MiniMax-M3, M2.5
  - Default model: `MiniMax-M3`

- **NVIDIA NIM**: `export NVIDIA_API_KEY=your_key_here`
  - Get from [NVIDIA Build](https://build.nvidia.com/)
  - Models: Nemotron 3 Ultra/Super/Nano, GLM-5.2, DeepSeek V4 Flash

- **Merge Gateway**: `export MERGE_GATEWAY_API_KEY=your_key_here`
  - Create a key in the [Merge dashboard](https://dashboard.merge.dev/), then
    configure `provider = "merge-gateway"`.
  - Default model: `default_routing`; curated routes include `openai/gpt-5.5`,
    `anthropic/claude-opus-5`, and `google/gemini-3.6-flash`.
  - The native Merge Responses API and authenticated `/v1/models` catalogue
    discovery are used by default; see the
    [Merge Gateway provider guide](../providers/merge-gateway.md) for legacy
    `/v1/openai` compatibility.

For more providers, see the [Provider Guides](../providers/PROVIDER_GUIDES.md).

### User data and configuration paths

Diapason keeps project-local `.diapason` state in the workspace and stores
user-global configuration, data, state, caches, runtime files, and managed
binaries in platform-appropriate directories. Run `diapason --version` to see
the paths selected for this installation. The
[user data directories guide](../guides/user-data-directories.md) documents XDG
overrides, Windows/macOS locations, permissions, and the fact that Diapason
does not read legacy VTCode directories.

## Installation

### Option 1: Direct Download (Recommended)

```bash
# Clone the repository
git clone https://github.com/leynos/vtcode.git diapason
cd diapason

# Build the project
cargo build --release

# The binary will be available at target/release/diapason
```

### Option 2: Using Provided Scripts

```bash
# Clone and build using the production script
git clone https://github.com/leynos/vtcode.git diapason
cd diapason

# Build and run in production mode
./scripts/run.sh

# Or build and run in development mode
./scripts/run-debug.sh
```

### Option 3: Cargo Install (Future)

```bash
# When published to crates.io
cargo install diapason

# Optional: install search dependencies after Diapason is on PATH
diapason dependencies install search-tools
```

## Quick Start

### 1. Set Your API Key (Recommended)

Use Diapason's CLI secret management to store a key in your OS keyring:

```bash
diapason secret add openai
```

**ChatGPT subscription users:** No API key needed — run `diapason login openai`
for in-process PKCE OAuth (full auto-refresh, no Codex CLI required) or
`diapason login openai --from-codex` to reuse Codex CLI's existing login.

If you prefer env vars or `.env`, those still work — export them in your shell
or add them to a workspace `.env` and the app reads them automatically.

The first-run wizard has been removed. Configure credentials explicitly with
`diapason secret add`, `diapason login`, or provider environment variables.

#### Restrict accessible providers (optional)

In corporate or air-gapped environments, use `providers_whitelist` to prevent
accidental use of public APIs:

```toml
# config.toml
providers_whitelist = ["opencode-zen", "opencode-go", "gemini"]
```

When set, provider selection and configuration validation respect the list.
Leave it empty (the default) to allow every built-in and custom provider.

### 2. Confirm Workspace Context

`WORKSPACE_DIR` tells Diapason which project folder to treat as its primary
context. The CLI sets this automatically when you launch inside a directory,
but you can override or verify it explicitly:

```bash
# Confirm the workspace root
echo "Workspace: $WORKSPACE_DIR"

# Override if you need to target a different project
export WORKSPACE_DIR="/path/to/your/project"

# Run a one-off task in another workspace
diapason exec --workspace-dir /path/to/your/project "Inspect this project"
```

### 3. Initialize Diapason in Your Project

```bash
# Navigate to your project
cd /path/to/your/project

# Initialize Diapason (creates config.toml and .diapasongitignore)
../diapason/target/release/diapason init
```

### 4. Run Your First Task

```bash
# Run a task with workspace tools
../diapason/target/release/diapason exec "Explain this codebase"
```

### Resume Previous Sessions

Use `diapason exec resume SESSION_ID "Follow-up prompt"` to continue a saved
headless task. Use `--last` instead of the ID for the most recent eligible
session. Add `--fork` to continue in a separate session with copied history.
See the [command reference](./commands.md#session-resume-and-forks).

## Enhanced Terminal Interface

The former interactive terminal interface has been removed. This section is
retained as a link target for existing documentation; use headless commands
such as `ask` and `exec` instead.

### Visual Improvements

TUI themes, message formatting, and terminal rendering are retired.

### Interaction Features

Chat input, mouse interaction, and slash-command suggestions are unavailable.

### Terminal Command Support

Use `diapason exec` for agent tasks that need tools. See the
[command security model](../development/COMMAND_SECURITY_MODEL.md).

### Navigation & Controls

Keyboard navigation and TUI controls no longer apply.

## Configuration

### Quick Slash Commands

This legacy heading is retained as a link target. Slash commands and the
interactive first-run wizard have been removed. Use explicit CLI subcommands
such as `diapason config`, `diapason skills`, and `diapason secret`.

For delegated child-agent workflows and primary agents, see the dedicated
[Subagents guide](./subagents.md). Primary agents (`mode: primary` or
`mode: all`) control the main session directly; subagents (`mode: subagent` or
`mode: all`) are spawned as child threads via `@agent-name`. New
`.diapason/agents/*.md` files should use Diapason tool ids such as
`exec_command`, `write_stdin`, `apply_patch`, and advanced `code_search`, not
Claude-style names like `Read` or `Bash`.

Diapason uses a comprehensive TOML configuration system. The `init` command
creates a `config.toml` file with sensible defaults.

### Basic Configuration

```toml
# Agent settings
[agent]
provider = "openai"  # or anthropic, google, deepseek, etc.
default_model = "gpt-5.6-sol"  # Your preferred model
max_conversation_turns = 150

# Security settings
[features]
human_in_the_loop = true   # enable human-in-the-loop tool approval

# Tool policies
[tools]
default_policy = "prompt"

[tools.policies]
exec_command = "prompt"
code_search = "allow"
apply_patch = "prompt"
```

### Advanced Configuration

```toml
# Command permissions
[commands]
allow_list = ["ls", "pwd", "cat", "git status", "cargo check"]
deny_list = ["rm -rf", "sudo rm", "shutdown"]

# PTY settings
[pty]
enabled = true
default_rows = 24
default_cols = 80
command_timeout_seconds = 300

# Lifecycle hooks - Execute shell commands in response to agent events
# For comprehensive examples and setup, see: ../../guides/lifecycle-hooks.md
[hooks.lifecycle]
# Example: Run security validation before bash commands
pre_tool_use = [
  { 
    matcher = "Bash",
    hooks = [ 
      { 
        command = "$DIAPASON_PROJECT_DIR/.diapason/hooks/security-check.sh",
        timeout_seconds = 10 
      } 
    ] 
  }
]
```

### Session Onboarding

The first-run onboarding wizard and chat greeting have been removed. Configure
the provider and credentials explicitly, then start a task with `ask` or `exec`.

### Terminal parity extras

Vim prompt editing, slash-command status-line generation, and interactive
session notifications are retired.

## Usage Examples

### Basic Chat Session

```bash
diapason exec "Inspect the project and summarize its architecture"
```

`exec` runs a prompt as a headless task. For questions that need no tools, use
`diapason ask`:

- "Analyse this codebase"
- "Add error handling to the user authentication"
- "Refactor this function to be more readable"
- "Create a new API endpoint for user registration"

### Command Line Queries

For quick questions or piping to other tools, use the `ask` command:

```bash
diapason ask "Write a Python function to calculate Fibonacci numbers" > fib.py
```

`diapason ask` is tool-free and prints its response to stdout, making it
suitable for shell scripting and piping.

### Project Analysis

```bash
diapason exec "Analyse the project structure, security, and performance"
```

## Understanding the Agents

### Orchestrator Agent

- **Role**: Strategic coordinator and task planner
- **Capabilities**: Task decomposition, agent delegation, progress tracking
- **Use for**: Complex multi-step tasks requiring coordination

### Explorer Agent

- **Role**: Investigation and verification specialist
- **Capabilities**: Code analysis, system exploration, testing
- **Use for**: Understanding codebases, verifying implementations

### Coder Agent

- **Role**: Implementation specialist
- **Capabilities**: Code writing, refactoring, debugging
- **Use for**: Making code changes, adding features, fixing bugs

## Advanced Features

### Context Engineering

Diapason automatically manages conversation context:

- **Intelligent compression** of long conversations
- **Persistent context store** across sessions
- **Automatic summarization** of completed tasks
- **Context-aware responses** based on full history

### Safety Features

Comprehensive security controls:

- **Path validation** - Prevents access outside workspace
- **Command policies** - Allow/deny lists for terminal commands
- **Human-in-the-loop** - Confirmation for dangerous operations
- **File size limits** - Prevents processing of large files
- **API key masking** - Secure credential handling

### Tool Integration

Rich tool ecosystem:

- **File Operations**: Read, write, edit files safely
- **Search & Analysis**: Fast text search and AST-based analysis
- **Terminal Commands**: Execute shell commands with PTY support
- **Code Intelligence**: Tree-sitter powered syntax analysis
- **Batch Operations**: Process multiple files efficiently

## Troubleshooting

### Common Issues

#### API Key Not Set

```bash
# Check if API key is set
echo $GEMINI_API_KEY

# Set the API key
export GEMINI_API_KEY=your_key_here
```

#### Configuration Issues

```bash
# Validate configuration
diapason config --validate

# Clear the active workspace configuration layer
diapason config reset

# Clear a global or project layer instead
diapason config reset --global
diapason config reset --project
```

#### Build Issues

```bash
# Clean and rebuild
cargo clean
cargo build --release

# Check Rust version
rustc --version
cargo --version
```

### Getting Help

- **Documentation**: Comprehensive guides in `docs/` directory
- **GitHub Issues**: Report bugs and request features
- **GitHub Discussions**: Community support and discussions
- **Configuration Examples**: Check `config.toml.example`

## Security & Safety

Diapason is designed with security as a first-class concern:

### Built-in Security Features

- **Execution Policy** - Only 9 safe commands allowed by default
- **Argument Validation** - Blocks dangerous flags like `--pre`, `-exec`, `-e`
- **Workspace Isolation** - All operations confined to workspace boundaries
- **Human-in-the-Loop** - Three-tier approval system for tool execution
- **Sandbox Integration** - Optional Anthropic sandbox for network commands

### Security Best Practices

1. **Review Tool Approvals** - Review the generated `tool-policy.json` in the
   canonical user config directory regularly
2. **Use "Approve Once"** - For unfamiliar operations, don't auto-approve
3. **Enable Sandbox** - For network commands, configure sandbox policy
4. **Monitor Logs** - Review `$XDG_STATE_HOME/diapason/logs/` for suspicious
   activity
5. **Be Cautious** - Don't process code from untrusted sources

### Learn More

- **[Security Guide](../guides/security.md)** - Complete security documentation
- **[Security Model](../security/SECURITY_MODEL.md)** - Architecture and threat
  model
- **[Historical Tool-Policy Reference](../archive/modules/diapason_tools_policy.md)**
  - Deprecated upstream policy module

## Next Steps

Now that you have Diapason running, explore:

1. **[Security Guide](../guides/security.md)** - Understand security features
2. **[Lifecycle Hooks Guide](../guides/lifecycle-hooks.md)** - Execute shell
   commands in response to agent events for context enrichment, policy
   enforcement, and automation
3. **[Configuration Guide](../config/CONFIGURATION_PRECEDENCE.md)** - Advanced
   configuration options and precedence rules
4. **[Agent Plugins](agent-plugins.md)** - Install portable plugins that bundle
   Agent Skills and MCP servers
5. **[Architecture Guide](../ARCHITECTURE.md)** - System design and components
6. **[Provider Guides](../providers/PROVIDER_GUIDES.md)** - LLM provider
   integration
   - [OpenRouter Integration](../providers/openrouter.md)

## Contributing

Interested in contributing? Check out:

- **[Development Guide](../development/README.md)** - Development setup
- **[Contributing Guide](../../docs/CONTRIBUTING.md)** - Contribution
    guidelines

______________________________________________________________________

**Happy coding with Diapason!**
