#!/usr/bin/env python3
"""Regression tests for configuration reference overrides."""

from __future__ import annotations

import itertools
import json
from pathlib import Path
import random
import re
import sys

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS))

import generate_config_field_reference as generator  # noqa: E402 -- Import after adding scripts to sys.path.


def test_required_header_depends_on_every_parent() -> None:
    """A required child of an optional header mapping is still optional."""
    mapping = {
        "type": "object",
        "properties": {"reset_after_seconds": {"type": "string"}},
        "required": ["reset_after_seconds"],
    }
    schema = {
        "type": "object",
        "properties": {"rate_limit_headers": mapping, "mandatory": mapping},
        "required": ["mandatory"],
    }
    required = {entry.path: entry.required for entry in generator.collect_fields(schema)}
    assert not required["rate_limit_headers.reset_after_seconds"]
    assert required["mandatory.reset_after_seconds"]


def test_override_requires_every_configured_schema_field() -> None:
    """Check that overrides fail when a configured schema field is missing."""
    entries = [
        generator.FieldEntry(
            path="acp.audit.enabled",
            type_name="bool",
            required=False,
            default="false",
            description="",
        )
    ]

    try:
        generator.apply_reference_overrides(entries)
    except RuntimeError as error:
        assert "acp.audit.max_files" in str(error), (
            f"the error must name the missing field, got: {error}"
        )
    else:
        raise AssertionError("an incomplete override set must be rejected")


def test_format_code_span_pads_a_leading_backtick() -> None:
    """A value that opens with a backtick must be padded inside the span."""
    assert generator.format_code_span("`value") == "`` `value ``", "a leading backtick must be padded"


def test_format_code_span_pads_a_trailing_backtick() -> None:
    """A value that closes with a backtick must be padded inside the span."""
    assert generator.format_code_span("value`") == "`` value` ``", "a trailing backtick must be padded"


def _split_rendered_code_span(rendered: str) -> tuple[int, str]:
    """Recover a rendered code span's delimiter length and inner content.

    This is an independent oracle: it reads the rendered string the way a
    Markdown parser does, rather than recomputing what ``format_code_span``
    did.
    """
    delimiter_length = len(rendered) - len(rendered.lstrip("`"))
    assert delimiter_length > 0, f"a code span must open with a backtick run: {rendered!r}"
    assert rendered.endswith("`" * delimiter_length), (
        f"a code span must close with the delimiter run it opened: {rendered!r}"
    )
    return delimiter_length, rendered[delimiter_length : len(rendered) - delimiter_length]


def _gfm_decode_code_span(content: str) -> str:
    """Apply GFM's whitespace normalization to a code span's raw content.

    GFM removes exactly one space from each end when the content both begins
    and ends with a space, but is not made only of spaces. Modelling that rule
    here lets the round-trip assertions compare the value a renderer would
    show, rather than the padding the generator emitted.
    """
    if content.startswith(" ") and content.endswith(" ") and content.strip(" ") != "":
        return content[1:-1]
    return content


def _expected_cell_text(value: str) -> str:
    """Escape a table cell by the GFM rule, independently of the generator.

    A literal pipe inside a cell must be backslash-escaped, and a newline
    cannot appear in a cell. Stating the rule here rather than calling
    ``escape_cell`` means a helper that dropped a pipe instead of escaping it
    fails the test instead of changing the expectation along with the output.
    """
    return value.replace("|", "\\|").replace("\n", " ").strip()


# The characters that matter to the renderer: backticks (delimiter and
# boundary padding), pipes (table-cell escaping), spaces (padding) and ordinary
# text. Values are non-empty because GFM cannot express an empty inline code
# span, and every caller passes a field path, type name, or JSON-rendered
# default.
_SPAN_ALPHABET = ("`", "|", " ", "a")


def _span_cases() -> list[str]:
    """Return a deterministic corpus of code-span values.

    The bounded enumeration is the chosen form for this test, not a stand-in
    for a property-based library. Only four characters change what the renderer
    does, so every combination up to length four is enumerated exhaustively and
    the interesting boundary cases — leading and trailing backtick runs, pipes,
    padding and their mixtures — are all reachable by construction. Hypothesis
    would sample that same tiny alphabet without proving more, and it would add
    a dependency to a script test suite that otherwise runs with the standard
    library alone.

    Longer strings come from a seeded generator, so run length and position
    vary reproducibly.
    """
    cases = [
        "".join(combination)
        for length in range(1, 5)
        for combination in itertools.product(_SPAN_ALPHABET, repeat=length)
    ]
    rng = random.Random(0x5EED)
    for _ in range(200):
        length = rng.randint(1, 40)
        cases.append("".join(rng.choice(_SPAN_ALPHABET) for _ in range(length)))
    return cases


def test_format_code_span_round_trips_and_cannot_close_early() -> None:
    """A rendered span must enclose its value without closing early.

    The oracle reads the rendered string the way a Markdown parser does, so a
    delimiter that appears inside the content, or padding that changes the
    value, fails the test.
    """
    for value in _span_cases():
        rendered = generator.format_code_span(value)
        delimiter_length, content = _split_rendered_code_span(rendered)

        assert "`" * delimiter_length not in content, (
            "the delimiter must be longer than every backtick run it encloses, or "
            f"the span closes early: {value!r} -> {rendered!r}"
        )

        assert _gfm_decode_code_span(content) == value, (
            "the rendered span must decode back to the value it was given: "
            f"{value!r} -> {rendered!r}"
        )


def test_format_code_span_uses_the_shortest_safe_delimiter() -> None:
    """The delimiter must be exactly one backtick longer than the longest run.

    A shorter delimiter would close early; a longer one would render more
    backticks than the value needs.
    """
    for value in _span_cases():
        rendered = generator.format_code_span(value)
        delimiter_length, _content = _split_rendered_code_span(rendered)
        longest_run = max((len(match) for match in re.findall(r"`+", value)), default=0)

        assert delimiter_length == longest_run + 1, (
            "the delimiter must be exactly one backtick longer than the longest run "
            f"in the value: {value!r} -> {rendered!r}"
        )


def test_format_code_span_survives_gfm_whitespace_normalization() -> None:
    """A boundary-space value must decode back to itself under GFM's rule.

    The generator adds one space on each side of a value that both starts and
    ends with a space, so GFM's single-space strip leaves the value intact. A
    body made only of spaces is exempt from that strip and must not be padded.
    Boundary backticks and internal backtick runs must still survive.
    """
    rendered = generator.format_code_span(" a ")
    _delimiter_length, content = _split_rendered_code_span(rendered)
    assert content == "  a  ", f"a boundary-space value needs a space at each end: {rendered!r}"
    assert _gfm_decode_code_span(content) == " a ", (
        f"a boundary-space value must survive the GFM strip: {rendered!r}"
    )

    for value in (" ", "   "):
        rendered = generator.format_code_span(value)
        _delimiter_length, content = _split_rendered_code_span(rendered)
        assert content == value, (
            "GFM does not strip an all-space body, so it must not be padded: "
            f"{value!r} -> {rendered!r}"
        )

    for value in ("|", "`", "a``b"):
        rendered = generator.format_code_span(value)
        _delimiter_length, content = _split_rendered_code_span(rendered)
        assert _gfm_decode_code_span(content) == value, (
            f"{value!r} must round trip through the GFM code-span decode: {rendered!r}"
        )


def test_generated_table_cells_preserve_pipes_and_backticks() -> None:
    """A generated row must keep its five columns and its default value.

    The row is split on unescaped pipes, so a default containing a pipe must
    stay inside its cell. The default cell is then read with the same
    parser-style oracle, so a delimiter that closes early or padding that
    changes the value fails the test. The expected cell text comes from
    ``_expected_cell_text`` rather than ``escape_cell``, so a helper that
    dropped a pipe cannot satisfy the assertion by dropping it from the
    expectation too.
    """
    for value in _span_cases():
        escaped = _expected_cell_text(value)
        if not escaped:
            # A whitespace-only default strips to nothing, which GFM cannot
            # express as an inline code span; that case is out of scope here.
            continue
        entry = generator.FieldEntry(
            path="example.path",
            type_name="string",
            required=False,
            default=value,
            description="Example value.",
        )
        row = next(
            line
            for line in generator.render_markdown([entry]).splitlines()
            if line.startswith("| `example.path`")
        )
        cells = [cell.strip() for cell in re.split(r"(?<!\\)\|", row)[1:-1]]

        assert len(cells) == 5, f"a pipe in the default must not add a column: {value!r} -> {row!r}"
        assert cells[3].count("|") == value.count("|"), (
            "a generated cell must keep every pipe in the default: "
            f"{value!r} -> {row!r}"
        )
        assert cells[3].count("\\|") == value.count("|"), (
            "every pipe in a generated cell must be backslash-escaped: "
            f"{value!r} -> {row!r}"
        )

        delimiter_length, content = _split_rendered_code_span(cells[3])
        assert _gfm_decode_code_span(content) == escaped, (
            "a generated table cell must decode to the escaped default it was given: "
            f"{value!r} -> {row!r}"
        )
        assert "`" * delimiter_length not in content, (
            "the default cell's delimiter must not appear inside its content: "
            f"{value!r} -> {row!r}"
        )


def test_long_default_remains_parseable_json() -> None:
    """A default too long for one line must still parse as JSON."""
    value = [f"entry-{index}-with-enough-text-to-exceed-the-old-limit" for index in range(4)]

    rendered = generator.format_default(value)

    assert json.loads(rendered) == value, "a long default must stay parseable as JSON"


def test_render_markdown_keeps_the_state_locations_section() -> None:
    """Regenerating must not delete the handwritten state-location guidance.

    The section is not derivable from the schema, so the generator has to emit
    it. A regeneration that dropped it would leave the reference table intact
    and the loss would only surface in review.

    The expectations are written out here rather than read from
    ``STATE_LOCATIONS_SECTION``: taking them from the constant the test exists
    to protect would let an emptied constant satisfy the test, and an emptied
    constant makes the generator omit the section entirely.
    """
    rendered_lines = generator.render_markdown([]).splitlines()
    rendered = "\n".join(rendered_lines)

    heading = "## Configuration and state locations"
    assert heading in rendered_lines, "the generated reference dropped its state-location heading"

    essential_rows = (
        "| Main user configuration |",
        "| User agent instructions |",
        "| Logs, audit records and global sessions |",
        "| Repository-local agent data |",
    )
    field_table_header = "| Field | Type | Required | Default | Description |"
    assert field_table_header in rendered, "the generated reference dropped its field table"
    section_start = rendered.index(heading)
    section_end = rendered.index(field_table_header)
    assert section_start < section_end, "the state-location guidance must precede the generated field table"

    # Search only the section itself: a row emitted after the field table
    # belongs to some other part of the document and must not satisfy this.
    state_locations = rendered[section_start:section_end]
    missing = [row for row in essential_rows if row not in state_locations]
    assert not missing, f"the generated reference dropped handwritten location rows: {missing!r}"


def test_reference_supplements_survive_regeneration() -> None:
    """Rows the schema walk cannot emit must still reach the reference.

    The walker emits a row for each leaf and for each union branch, never for
    an object that has properties, so the custom-provider pricing parents are
    absent from the collected fields. Without the supplement they would vanish
    from every regeneration.
    """
    rendered = generator.render_markdown(generator.apply_reference_supplements([])).splitlines()

    for supplement in generator.REFERENCE_SUPPLEMENT_ROWS:
        row = (
            f"| {generator.format_code_span(supplement.path)} | "
            f"{generator.format_code_span(supplement.type_name)} | no | "
            f"{generator.format_code_span(supplement.default or '-')} | "
            f"{generator.escape_cell(supplement.description)} |"
        )
        assert row in rendered, f"the generated reference dropped {supplement.path}"


def test_reference_supplement_replaces_a_collected_row() -> None:
    """A supplement must never duplicate a row the walk starts producing."""
    collected = [
        generator.FieldEntry(
            path="custom_providers[].pricing",
            type_name="object",
            required=False,
            default="",
            description="From the schema walk.",
        ),
        generator.FieldEntry(
            path="agent.default_model",
            type_name="string",
            required=False,
            default="",
            description="",
        ),
    ]

    merged = generator.apply_reference_supplements(collected)
    paths = [entry.path for entry in merged]

    assert paths.count("custom_providers[].pricing") == 1, "a supplement must not duplicate a row"
    assert paths == sorted(paths), "supplements must keep the table sorted"
    pricing = next(entry for entry in merged if entry.path == "custom_providers[].pricing")
    assert pricing.type_name == "CustomProviderPricingConfig", "the supplement must win over the walk"


def test_snapshot_host_home_normalizes_absolute_defaults() -> None:
    """Render the same home-relative default on a different host."""
    schema = {
        "type": "object",
        "properties": {
            "state_path": {
                "type": "string",
                "default": "/build/agent/.state/vtcode",
            }
        },
    }

    entries = generator.collect_fields(schema, home_dir="/build/agent")

    assert [entry.default for entry in entries] == ['"$HOME/.state/vtcode"']


def test_home_prefix_requires_a_path_component_boundary() -> None:
    """Keep sibling directories whose names merely share a home prefix."""
    rendered = generator.format_default("/build/agent-other/state", home_dir="/build/agent")

    assert json.loads(rendered) == "/build/agent-other/state"


def test_home_prefix_matches_the_home_directory_itself() -> None:
    """Render the home directory itself without a trailing separator."""
    rendered = generator.format_default("/build/agent", home_dir="/build/agent")

    assert json.loads(rendered) == "$HOME"




def test_render_markdown_escapes_pipes_inside_backtick_safe_code_span() -> None:
    """A pipe stays escaped even when the value also needs a wider delimiter."""
    entry = generator.FieldEntry(
        path="example.path",
        type_name="string",
        required=False,
        default="value|with`tick",
        description="Example value.",
    )

    rows = [
        line
        for line in generator.render_markdown([entry]).splitlines()
        if line.startswith("| `example.path`")
    ]

    expected_rows = ["| `example.path` | `string` | no | ``value\\|with`tick`` | Example value. |"]
    assert rows == expected_rows, "a pipe inside a backtick-safe span must stay escaped"


def test_relative_home_preserves_ordinary_defaults() -> None:
    """Only absolute paths below the supplied home are normalized."""
    assert json.loads(generator.format_default("inline", home_dir=".")) == "inline", (
        "a default that is not a path must be left unchanged"
    )
    absolute = str(Path.cwd() / ".state")
    assert json.loads(generator.format_default(absolute, home_dir=".")) == "$HOME/.state", (
        "an absolute path below a relative home must use the $HOME prefix"
    )


if __name__ == "__main__":
    # Run every test in this module. Calling a hand-picked subset silently
    # skipped the tests added later, so a direct run could report success
    # while the rest of the suite failed. The runner stays last so its
    # `globals()` scan sees every test defined above it.
    for name, test in sorted(globals().items()):
        if name.startswith("test_") and callable(test):
            test()
    print("all tests passed")
