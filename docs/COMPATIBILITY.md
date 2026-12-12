# Diapason Platform Compatibility Matrix

Inspired by [caniuse.rs](https://caniuse.rs), this document tracks feature
availability and platform support across the Diapason ecosystem.

## Quick Reference

| Feature               | Linux | macOS | Windows  | WASM    | Notes                                                                                                                                            |
| --------------------- | ----- | ----- | -------- | ------- | ------------------------------------------------------------------------------------------------------------------------------------------------ |
| Core CLI              | Yes   | Yes   | Yes      | No      | Headless `ask` and `exec` agent commands                                                                                                         |
| Keyring Auth          | Yes   | Yes   | Yes      | No      | OS-specific backends                                                                                                                             |
| MCP Protocol          | Yes   | Yes   | Yes      | No      | Model Context Protocol                                                                                                                           |
| ACP Server            | Yes   | Yes   | Yes      | Partial | Agent Client Protocol over stdio                                                                                                                 |
| WebMCP browser bridge | Yes   | Yes   | No       | No      | Opt-in authenticated bridge; filesystem access requires Unix directory-handle support and the browser client is a separate supported WebMCP page |
| File Watching         | Yes   | Yes   | Yes      | No      | notify crate                                                                                                                                     |
| Desktop Notifications | Yes   | Yes   | Yes      | No      | Optional feature                                                                                                                                 |
| Bash Runner           | Yes   | Yes   | Improved | No      | Windows uses PowerShell with cross-platform process groups                                                                                       |
| PTY Sessions          | Yes   | Yes   | Partial  | No      | Limited on Windows                                                                                                                               |

**Legend:** Yes = Fully Supported | Partial = Partial Support | No = Not
Supported

______________________________________________________________________

## Minimum Supported Rust Version (MSRV)

The [root manifest](../Cargo.toml) declares Rust 1.93.0. Use the
[pinned compiler](../rust-toolchain.toml) and check the locked graph with
`cargo check --locked`. The workspace defaults to the CLI and core library.
Enable the native notification backend with `--features desktop-notifications`.

### Crate Version Matrix

No crate is published to crates.io: every manifest says `publish = false`.

| Crate                       | Version | MSRV        | Edition |
| --------------------------- | ------- | ----------- | ------- |
| diapason                    | 0.156.1 | 1.93.0      | 2024    |
| diapason-a2a                | 0.156.1 | 1.93.0      | 2024    |
| diapason-acp                | 0.156.1 | 1.93.0      | 2024    |
| diapason-auth               | 0.156.1 | 1.93.0      | 2024    |
| diapason-bash-runner        | 0.156.1 | 1.93.0      | 2024    |
| diapason-config             | 0.156.1 | 1.93.0      | 2024    |
| diapason-core               | 0.156.1 | 1.93.0      | 2024    |
| diapason-eval               | 0.156.1 | 1.93.0      | 2024    |
| diapason-indexer            | 0.156.1 | 1.93.0      | 2024    |
| diapason-llm                | 0.156.1 | 1.93.0      | 2024    |
| diapason-mcp                | 0.156.1 | 1.93.0      | 2024    |
| diapason-memory             | 0.156.1 | 1.93.0      | 2024    |
| diapason-safety             | 0.156.1 | 1.93.0      | 2024    |
| diapason-skills             | 0.156.1 | 1.93.0      | 2024    |
| diapason-webmcp             | 0.156.1 | 1.93.0      | 2024    |
| xtask                       | 0.156.1 | Unspecified | 2024    |
| diapason-agent-plugins      | 0.156.1 | 1.93.0      | 2024    |
| diapason-commons            | 0.156.1 | 1.93.0      | 2024    |
| diapason-exec-events        | 0.156.1 | 1.93.0      | 2024    |
| diapason-macros             | 0.156.1 | 1.93.0      | 2024    |
| diapason-telemetry          | 0.156.1 | 1.93.0      | 2024    |
| diapason-utility-tool-specs | 0.156.1 | 1.93.0      | 2024    |

______________________________________________________________________

## Platform-Specific Features

### Linux

| Feature                  | Status | Dependencies  | Notes                                    |
| ------------------------ | ------ | ------------- | ---------------------------------------- |
| Secret Service (Keyring) | Yes    | `libsecret`   | Requires `secret-service` DBus interface |
| Desktop Notifications    | Yes    | `libnotify`   | Via `notify-rust` crate                  |
| PTY Sessions             | Yes    | `libc`        | Full Unix PTY support                    |
| File Permissions         | Yes    | `libc`        | Unix permission model                    |
| Signal Handling          | Yes    | `signal-hook` | POSIX signals                            |

### macOS

| Feature               | Status | Dependencies           | Notes                     |
| --------------------- | ------ | ---------------------- | ------------------------- |
| Keychain (Keyring)    | Yes    | Security Framework     | Native macOS keychain     |
| Desktop Notifications | Yes    | `mac-notification-sys` | Native NSUserNotification |
| PTY Sessions          | Yes    | `libc`                 | Full Unix PTY support     |
| File Permissions      | Yes    | `libc`                 | Unix permission model     |
| Signal Handling       | Yes    | `signal-hook`          | POSIX signals             |
| Touch ID Auth         | No     | -                      | Not yet implemented       |

### Windows

| Feature                      | Status  | Dependencies    | Notes                     |
| ---------------------------- | ------- | --------------- | ------------------------- |
| Credential Manager (Keyring) | Yes     | Windows API     | Via `keyring` crate       |
| Desktop Notifications        | Yes     | Windows Runtime | Via `windows` crate       |
| PTY Sessions                 | Partial | `conpty`        | Limited via ConPTY        |
| File Permissions             | Partial | `windows-sys`   | ACL-based, not Unix perms |
| Signal Handling              | Partial | `windows-sys`   | Limited Ctrl+C/Ctrl+Break |
| PowerShell Integration       | Yes     | -               | Default shell backend     |

### WebAssembly (WASM)

| Feature     | Status  | Notes                    |
| ----------- | ------- | ------------------------ |
| Core Logic  | Partial | Pure Rust logic may work |
| File System | No      | No native FS access      |
| Network     | Partial | Via WASI or web APIs     |
| Keyring     | No      | No OS keyring access     |
| PTY/Bash    | No      | No process spawning      |

______________________________________________________________________

## LLM Provider Compatibility

| Provider        | Status | Feature Flag    | Notes                                                                                                  |
| --------------- | ------ | --------------- | ------------------------------------------------------------------------------------------------------ |
| OpenAI          | Yes    | `openai`        | Full support                                                                                           |
| Anthropic       | Yes    | `anthropic-api` | Via HTTP API                                                                                           |
| Google (Gemini) | Yes    | `google`        | Full support                                                                                           |
| Ollama          | Yes    | `ollama`        | Local models                                                                                           |
| OpenRouter      | Yes    | `openrouter`    | Multi-provider gateway                                                                                 |
| LM Studio       | Yes    | `lmstudio`      | Local inference                                                                                        |
| DeepSeek        | Yes    | `deepseek`      | Full support                                                                                           |
| Meta AI         | Yes    | `meta`          | Official Muse models via Meta's OpenAI-compatible API                                                  |
| Moonshot        | Yes    | `moonshot`      | Full support                                                                                           |
| Z.AI            | Yes    | `zai`           | GLM-5.3 support                                                                                        |
| Xiaomi MiMo     | Yes    | `mimo`          | Full support                                                                                           |
| Evolink         | Yes    | `evolink`       | Full support                                                                                           |
| StepFun         | Yes    | `stepfun`       | Full support                                                                                           |
| MiniMax         | Yes    | `minimax`       | Full support                                                                                           |
| Poolside        | Yes    | `poolside`      | Full support                                                                                           |
| Qwen            | Yes    | `qwen`          | Alibaba Cloud                                                                                          |
| HuggingFace     | Yes    | `huggingface`   | Inference Providers                                                                                    |
| xAI             | Yes    | `xai`           | Grok models                                                                                            |
| NVIDIA          | Yes    | `nvidia`        | NVIDIA NIM, OpenAI compatible                                                                          |
| Merge Gateway   | Yes    | `merge-gateway` | Native Merge Responses API and authenticated model catalogue; explicit `/v1/openai` Chat compatibility |
| OpenCode Zen    | Yes    | `opencode-zen`  | Full support                                                                                           |
| OpenCode Go     | Yes    | `opencode-go`   | Full support                                                                                           |
| Mistral         | Yes    | `mistral`       | Full support                                                                                           |

______________________________________________________________________

## Feature Flags Matrix

| Feature                 | Default | Description                    | Platform Notes |
| ----------------------- | ------- | ------------------------------ | -------------- |
| `tool-chat`             | Yes     | Enable tool-based chat         | All platforms  |
| `a2a-server`            | Yes     | Agent-to-Agent protocol server | All platforms  |
| `anthropic-api`         | No      | Anthropic API integration      | All platforms  |
| `desktop-notifications` | No      | OS desktop notifications       | Not on WASM    |
| `webmcp`                | No      | Authenticated browser bridge   | Unix platforms |
| `schema`                | No      | JSON schema export             | All platforms  |
| `telemetry-tracing`     | No      | Tracing instrumentation        | All platforms  |

______________________________________________________________________

## Dependency Compatibility

### Critical Dependencies

| Dependency | Version | MSRV | Platform Support      |
| ---------- | ------- | ---- | --------------------- |
| `tokio`    | 1.49    | 1.70 | All platforms         |
| `serde`    | 1.0     | 1.56 | All platforms         |
| `reqwest`  | 0.12    | 1.63 | All platforms         |
| `keyring`  | 3.x     | 1.70 | Linux, macOS, Windows |
| `notify`   | 6.1     | 1.70 | All platforms         |

### Optional Dependencies

| Dependency    | Version | Feature                 | Platform Support      |
| ------------- | ------- | ----------------------- | --------------------- |
| `notify-rust` | 4.12    | `desktop-notifications` | Linux, macOS, Windows |
| `schemars`    | 1.2     | `schema`                | All platforms         |
| `axum`        | 0.8     | `a2a-server`            | All platforms         |

______________________________________________________________________

## Known Limitations

### Cross-Platform Issues

1. **File Permissions**: Unix permission model doesn't map cleanly to Windows
   ACLs
2. **PTY Support**: Windows ConPTY has different behaviour than Unix PTYs
3. **Signal Handling**: Windows has limited signal support (Ctrl+C, Ctrl+Break
   only)
4. **Keyring Fallback**: Auto-fallback from keyring to file storage when
   unavailable

### Platform-Specific Workarounds

| Platform | Issue                       | Workaround                        |
| -------- | --------------------------- | --------------------------------- |
| Linux    | Missing `libsecret`         | Falls back to file-based storage  |
| macOS    | Old macOS versions          | Limited to macOS 10.13+           |
| Windows  | PowerShell execution policy | May require `Set-ExecutionPolicy` |

______________________________________________________________________

## Checking Compatibility

### Check MSRV Compatibility

```bash
# Verify MSRV across all crates
cargo msrv verify

# Check for newer MSRV requirements
cargo msrv find
```

### Check Platform Support

```bash
# Check Linux build
cargo build --target x86_64-unknown-linux-gnu

# Check macOS build
cargo build --target aarch64-apple-darwin
cargo build --target x86_64-apple-darwin

# Check Windows build
cargo build --target x86_64-pc-windows-msvc
cargo build --target x86_64-pc-windows-gnu

# Check WASM support (limited)
cargo build --target wasm32-unknown-unknown --no-default-features
```

### Check Feature Compatibility

```bash
# Check with all features
cargo check --all-features

# Check with no default features
cargo check --no-default-features

# Check specific feature combinations
cargo check --features "desktop-notifications,anthropic-api"
```

______________________________________________________________________

## Contributing

When adding new features, please:

1. **Update this matrix**: Document platform support in the appropriate section
2. **Add feature flags**: Use conditional compilation for platform-specific code
3. **Test cross-platform**: Verify builds on at least 2 platforms
4. **Document limitations**: Note any platform-specific caveats

### Template for New Features

```markdown
| New Feature | Linux | macOS | Windows | WASM | Notes |
|-------------|-------|-------|---------|------|-------|
| Feature Name | Yes/Partial/No | Yes/Partial/No | Yes/Partial/No | Yes/Partial/No | Implementation notes |
```

______________________________________________________________________

## Related Resources

- [caniuse.rs](https://caniuse.rs) - Rust feature stability tracker
- [rust-lang.github.io/rust-clippy](https://rust-lang.github.io/rust-clippy) -
  Clippy lint documentation
- [arewewebyet.org](https://arewewebyet.org) - Rust web ecosystem compatibility
- [rust-lang.github.io/rfcs](https://rust-lang.github.io/rfcs) - Rust RFCs and
  feature tracking

______________________________________________________________________

*Last updated: 2026-06-28* *Diapason Version: 0.133.21*
