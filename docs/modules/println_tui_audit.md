# Audit: Raw println!/print! calls that could leak into the TUI

This audit covered output safety while the removed TUI owned the terminal. Its
findings and code references are historical; this note remains so existing
links resolve. For current stdout, stderr, and error handling, see the
[headless migration guide](../development/diapason-headless-migration.md#diagnostics).
