# ANSI Code Stripping in Tool Output

Diapason retains ANSI stripping for captured tool and PTY output. The shared
parser removes control sequences before output is used in plain-text summaries.
The `allow_tool_ansi` configuration setting controls whether coloured tool
output is allowed; its default is `false`.

The parser is implemented in
`crates/common/diapason-commons/src/ansi/parser.rs` and re-exported through
core utilities. This behaviour is independent of the removed terminal UI. For
sequence details, see [ANSI in Diapason](../reference/ansi-in-diapason.md).
