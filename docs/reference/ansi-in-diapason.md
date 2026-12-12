# ANSI Escape Sequences in Diapason

Diapason uses ANSI support for coloured CLI output and to sanitize captured
PTY/tool output. The TUI and Ratatui renderer have been removed; their style
conversion and rendering paths no longer apply.

## ANSI Parser

The shared parser is in `crates/common/diapason-commons/src/ansi/parser.rs`. It
provides `strip_ansi` for decoded text and removes CSI, OSC, DCS, PM, APC, and
SOS control sequences. Core re-exports the parser through
`crates/codegen/diapason-core/src/utils/ansi_parser.rs`.

PTY and tool output paths use the parser before producing plain-text summaries.
`allow_tool_ansi` defaults to `false`; see the
[ANSI stripping guide](../ansi/ANSI_STRIPPING_GUIDE.md).

## Shared ANSI Sequences

Reusable sequence and notification helpers live in
`crates/common/diapason-commons/src/ansi_codes/`. Ordinary CLI colour output
follows the colour policy described in the
[colour guidelines](../guides/COLOUR_GUIDELINES.md).

## PTY Output Processing

ANSI stripping is lexical: it removes control sequences but does not emulate
cursor movement or reconstruct a terminal screen. Carriage returns and line
breaks are preserved for plain-text output processing.

## Reference

For sequence definitions, see the
[ANSI escape sequence reference](./ansi-escape-sequences.md). The former
Ratatui style mapping and TUI rendering examples have been retired.
