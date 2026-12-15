# Security Documentation Index

Complete guide to Diapason's security documentation.

## Quick Start

**New to Diapason Security?** Start here:

- [Security Model](./SECURITY_MODEL.md) - Complete security architecture

## Core Documentation

### For Users

**[Security Guide](../guides/security.md)**

- Security features overview
- Configuration instructions
- Best practices
- Incident response

### For Developers

**[Security Model](./SECURITY_MODEL.md)**

- Complete security architecture
- Defence-in-depth layers
- Threat model
- Adding new commands safely
- Security testing procedures

**[Unsafe Code Inventory](./UNSAFE_INVENTORY.md)**

- Maintainer inventory of intentional unsafe and FFI boundaries
- Safety invariants and review rules for new sites

**[Web Fetch Security](./SECURITY_WEB_FETCH.md)**

- Web fetch security policies

### For Organizations

**[Execution Policy](../development/EXECUTION_POLICY.md)**

- Command execution policies
- Approval workflows
- Policy configuration

## Security Features by Layer

### Layer 1: Command Deny List

- **Location**: `crates/codegen/diapason-core/src/tools/command_policy.rs`
- **Documentation**:
  [Security Model - Layer 1](./SECURITY_MODEL.md#layer-1-command-deny-list)
- **Allow-by-default safety net**: commands are blocked only when they match a
  configured deny rule; a `gh` invocation is never blocked for lacking an
  allow-list entry

### Layer 2: Argument Validation

- **Location**: `crates/codegen/diapason-core/src/execpolicy/mod.rs`
- **Documentation**:
  [Security Model - Layer 2](./SECURITY_MODEL.md#layer-2-per-command-argument-validation)
- **Per-command validators**: Explicit flag allowlists, execution flag blocking

### Layer 3: Workspace Isolation

- **Location**: `crates/codegen/diapason-core/src/execpolicy/mod.rs`
- **Documentation**:
  [Security Model - Layer 3](./SECURITY_MODEL.md#layer-3-workspace-boundary-enforcement)
- **Path validation**: Normalization, symlink resolution, boundary checks

### Layer 4: Sandbox Integration

- **Location**: `crates/codegen/diapason-core/src/sandbox/`,
  `crates/codegen/diapason-core/src/tools/bash_tool.rs`
- **Documentation**:
  [Security Guide - Sandbox](../guides/security.md#sandbox-configuration)
- **Anthropic sandbox**: Filesystem isolation, network allowlist

### Layer 5: Human-in-the-Loop

- **Location**: `src/agent/runloop/unified/tool_routing.rs`
- **Documentation**:
  [Security Guide - Approval System](../guides/security.md#human-in-the-loop)
- **Three-tier approval**: Once, Session, Permanent

### Layer 6: Shell Shape Validation and Approval Learning

- **Location**:
  `crates/codegen/diapason-safety/src/command_safety/shell_parser.rs`,
  `src/agent/runloop/unified/tool_routing/shell_approval.rs`
- **Documentation**:
  [Security Model - Shell Shape Validation](./SECURITY_MODEL.md#layer-6-shell-shape-validation-and-approval-learning)
- **Dynamic `find` syntax**: Rejected at preflight and excluded from learned
  read-only families

### Layer 7: Workspace Lifecycle Hook Approval

- **Location**: `crates/codegen/diapason-config/src/loader/manager.rs`
  (workspace-hook collection),
  `crates/codegen/diapason-core/src/hooks/lifecycle/engine/mod.rs` (fail-closed
  gate
  - SHA-256 digest), `src/agent/runloop/unified/session_setup/hook_approval.rs`
  (approval overlay)
- **Documentation**:
  [Security Model - Workspace Lifecycle Hook Approval][sec-model-l7],
  [Security Guide - Workspace Lifecycle Hook Approval][sec-guide-l7]
- **Workspace-controlled hooks** (`config.toml`, `.diapason/`, project profiles,
  agent-spec files): gate the whole engine — no lifecycle hook runs until the
  exact command set is approved for the workspace; digest-bound approval
  revalidated before every spawn, after config reload, and across primary-agent
  switches

### Layer 8: Workspace Provider Configuration Trust Boundary

- **Location**: `crates/codegen/diapason-config/src/loader/manager.rs`
- **Documentation**:
  [Security Model - Workspace Provider Configuration Trust Boundary][sec-model-l8]
  ,
  [Security Guide - Workspace Provider Configuration Trust Boundary][sec-guide-l8]
- **Repository-controlled provider settings**: non-empty custom providers,
  command-backed auth, and provider endpoint/credential overrides are rejected
  before provider registration; explicit user/system configuration remains
  supported

## Configuration

### Tool Policy

- **Defaults**: `config.toml` in the canonical user config directory
- **Persisted approvals**: `tool-policy.json` in the canonical user config
  directory
- **Historical documentation**:
  [Tool-Policy Reference](../archive/modules/diapason_tools_policy.md)
- **Current paths**:
  [User Data Directories](../guides/user-data-directories.md)

### Workspace Configuration

- **File**: `config.toml`
- **Documentation**: [Configuration Guide](../config/config.md)

### Sandbox Configuration

- **File**: `config.toml` (sandbox section)
- **Documentation**:
  [Security Guide - Sandbox](../guides/security.md#sandbox-configuration)

## Reporting Security Issues

### Responsible Disclosure

1. **Do Not Disclose Publicly** - Report privately first
2. **GitHub Security Advisory** - Use GitHub's security advisory feature
3. **Provide Details** - Include reproduction steps
4. **Coordinate Disclosure** - Allow time for fix

### Contact

- **GitHub**:
  [Security Advisories](https://github.com/leynos/vtcode/security/advisories)
- **Email**: See GitHub profile

______________________________________________________________________

**Documentation Version**: 1.0 **Last Updated**: October 25, 2025 **Security
Model Version**: 1.0

[sec-model-l7]: ./SECURITY_MODEL.md#layer-7-workspace-lifecycle-hook-approval
[sec-guide-l7]: ../guides/security.md#workspace-lifecycle-hook-approval
[sec-model-l8]: ./SECURITY_MODEL.md#layer-8-workspace-provider-configuration-trust-boundary
[sec-guide-l8]: ../guides/security.md#workspace-provider-configuration-trust-boundary
