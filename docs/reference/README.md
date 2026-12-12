# ANSI Escape Sequences Documentation Index

## WebMCP

See the [WebMCP deployment reference](./webmcp.md) for browser origins and
headless pairing.

## ANSI references

- [ANSI escape sequences](./ansi-escape-sequences.md) describes standard
  control and colour sequences.
- [ANSI in Diapason](./ansi-in-diapason.md) documents the shared parser and
  headless PTY/tool output handling.
- [ANSI quick reference](./ansi-quick-reference.md) lists common sequences
  and debugging approaches.

The former `diapason-ui` and Ratatui rendering guidance has been retired. Use
the ANSI parser for sanitizing captured output; do not use the old Ratatui
style-conversion examples.
