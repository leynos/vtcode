# Tool Summary Display

The `ui.tool_output_mode` and `ui.tool_display_mode` settings controlled how
the retired terminal interface summarized tool calls and results. Existing
values still load and have no effect. ACP clients and `exec` receive tool
results through their own protocols and event streams.

Static, bounded reads of `.diapason/context/tool_outputs/` using `cat`, `sed`,
`tail`, or bounded `rg` pipelines are marked `no_spool` before generic output
processing. Dynamic paths, redirects, writes, in-place edits, and malformed
commands remain fail-closed; they cannot opt out of normal spooling.
