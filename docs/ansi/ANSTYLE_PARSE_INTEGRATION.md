# anstyle-parse Integration Guide

The parser integration proposed in this guide was superseded by the shared
parser in `diapason-commons`. The old parser-wrapper and Ratatui conversion
steps are retired. This page retains current PTY notes for existing links.

## PTY Output Processing

Core uses the shared ANSI parser to sanitize captured PTY and tool output:

- Parser implementation: `crates/common/diapason-commons/src/ansi/parser.rs`
- Core re-export: `crates/codegen/diapason-core/src/utils/ansi_parser.rs`
- PTY session output: `crates/codegen/diapason-core/src/tools/pty/scrollback.rs`
- Tool output:
  `crates/codegen/diapason-core/src/tools/registry/executors/exec_output.rs`

`strip_ansi` removes terminal control sequences from decoded text. It does not
emulate cursor movement or reconstruct a terminal screen. See
[ANSI in Diapason](../reference/ansi-in-diapason.md) for the current shared
parser contract.
