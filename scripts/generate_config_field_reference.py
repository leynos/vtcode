#!/usr/bin/env python3
"""Generate docs/config/CONFIG_FIELD_REFERENCE.md from diapason-config schema."""

from __future__ import annotations

import argparse
import json
import os
import re
import struct
import subprocess
import sys
from dataclasses import dataclass
from pathlib import Path
from typing import Any


REPO_ROOT = Path(__file__).resolve().parent.parent
DEFAULT_OUTPUT = REPO_ROOT / "docs" / "config" / "CONFIG_FIELD_REFERENCE.md"
CARGO_SCHEMA_CMD = [
    "cargo",
    "run",
    "--locked",
    "-q",
    "-p",
    "diapason-config",
    "--features",
    "schema",
    "--example",
    "schema_dump",
]

# Handwritten guidance that belongs in the reference but not in the schema.
#
# It is emitted here, rather than appended to the generated file, so that
# regenerating the reference cannot delete it. A previous regeneration dropped
# the section while leaving the table intact, and the loss was only noticed in
# review.
STATE_LOCATIONS_SECTION = [
    "## Configuration and state locations",
    "",
    "| Data | Location |",
    "|------|----------|",
    "| Main user configuration | "
    "`$XDG_CONFIG_HOME/diapason/config.toml` (default: `~/.config/diapason/config.toml`) |",
    "| User agent instructions | `$XDG_CONFIG_HOME/diapason/AGENTS.md` |",
    "| Logs, audit records and global sessions | "
    "`$XDG_STATE_HOME/diapason/` (default: `~/.local/state/diapason/`) |",
    "| Repository-local agent data | "
    "`.diapason/` by default; set `DIAPASON_WORKSPACE_DIR` to another relative directory name |",
    "",
    "Diapason does not read or migrate legacy `.vtcode/` directories. See the",
    "[user data directories guide](../guides/user-data-directories.md) for the",
    "complete path and environment-variable contract.",
    "",
]


@dataclass
class FieldEntry:
    """One flattened configuration field in the generated reference."""
    path: str
    type_name: str
    required: bool
    default: str
    description: str


_MAX_WALK_DEPTH = 32

# Field rows the schema walk cannot produce.
#
# The walker emits a row for every leaf and for each branch of a union, but not
# for an object that has properties: those contribute only their children. The
# custom-provider pricing objects are exactly that shape, so their parent rows
# exist only because they are handwritten in the reference. Emitting them here
# keeps the reference complete across regeneration, for the same reason
# ``STATE_LOCATIONS_SECTION`` is emitted rather than appended.
#
# The type names, defaults and descriptions mirror the committed reference so a
# regeneration reproduces those rows unchanged. The description of
# `custom_providers[].pricing` is the one the reference has carried since the
# field was introduced, which is why it differs from the shorter Rust doc
# comment on the field itself.
REFERENCE_SUPPLEMENT_ROWS = [
    FieldEntry(
        path="custom_providers[].rate_limit_headers",
        type_name="object",
        required=False,
        default="By provider name",
        description=(
            "Names containing anthropic, fireworks or together select their provider mappings. "
            "Other names use four Baseten per-minute headers. "
            "See [mappings and units](../development/provider-rate-limit-headers.md)."
        ),
    ),
    FieldEntry(
        path="custom_providers[].pricing",
        type_name="CustomProviderPricingConfig",
        required=False,
        default="",
        description=(
            "Optional explicit pricing for ACP usage cost reporting. Rates are "
            "USD per million tokens; `costUSD` is emitted only when both input "
            "and output rates resolve."
        ),
    ),
    FieldEntry(
        path="custom_providers[].profiles.*.pricing",
        type_name="CustomProviderPricingConfig",
        required=False,
        default="",
        description=(
            "Optional per-model pricing override in USD per million tokens. It "
            "is merged field-by-field over provider pricing; ACP `costUSD` "
            "requires resolved input and output rates."
        ),
    ),
]


def parse_args() -> argparse.Namespace:
    """Parse the command-line arguments for the reference generator."""
    parser = argparse.ArgumentParser(
        description="Generate config field reference docs from diapason-config schema."
    )
    parser.add_argument(
        "--output",
        type=Path,
        default=DEFAULT_OUTPUT,
        help=f"Output markdown file path (default: {DEFAULT_OUTPUT}).",
    )
    parser.add_argument(
        "--schema",
        type=Path,
        help="Read a previously captured schema JSON instead of invoking Cargo.",
    )
    parser.add_argument(
        "--home-dir",
        type=Path,
        help=(
            "Home directory to normalize absolute defaults against. Supply the "
            "snapshot host's home when --schema was captured elsewhere; defaults "
            "to the current user's home."
        ),
    )
    return parser.parse_args()


def load_schema_from_cargo() -> dict[str, Any]:
    """Run the schema example through cargo and return the parsed JSON schema.

    Raises RuntimeError if cargo fails or its stdout is not valid JSON.
    """
    result = subprocess.run(
        CARGO_SCHEMA_CMD,
        cwd=REPO_ROOT,
        env=os.environ.copy(),
        capture_output=True,
        text=True,
        check=False,
    )
    if result.returncode != 0:
        stderr = result.stderr.strip()
        raise RuntimeError(
            "Failed to export configuration schema.\n"
            "Remediation:\n"
            "1. Ensure Rust toolchain is installed and `cargo` is available.\n"
            "2. Run: cargo run --locked -p diapason-config --features schema --example schema_dump\n"
            f"3. Cargo stderr:\n{stderr}"
        )

    try:
        return json.loads(result.stdout)
    except json.JSONDecodeError as exc:
        raise RuntimeError(
            "Schema export output was not valid JSON.\n"
            "Remediation:\n"
            "1. Re-run cargo command directly to inspect output.\n"
            "2. Ensure diapason-config example `schema_dump` prints JSON only."
        ) from exc


def load_schema_from_snapshot(schema_path: Path) -> dict[str, Any]:
    """Load a configuration schema snapshot captured from `vtcode-config`.

    Parameters
    ----------
    schema_path : Path
        Path to a JSON schema snapshot.

    Returns
    -------
    dict[str, Any]
        The decoded schema document.

    Raises
    ------
    RuntimeError
        If the snapshot cannot be read or is not valid JSON.
    """
    try:
        return json.loads(schema_path.read_text(encoding="utf-8"))
    except OSError as exc:
        raise RuntimeError(
            f"Failed to read schema snapshot {schema_path}: {exc}"
        ) from exc
    except json.JSONDecodeError as exc:
        raise RuntimeError(
            f"Schema snapshot {schema_path} was not valid JSON: {exc}"
        ) from exc


def decode_json_pointer_segment(segment: str) -> str:
    """Decode one JSON Pointer segment by undoing the ~1 and ~0 escapes."""
    return segment.replace("~1", "/").replace("~0", "~")


def resolve_pointer(document: dict[str, Any], pointer: str) -> Any:
    """Resolve a local #/ JSON Pointer against the root schema document."""
    if not pointer.startswith("#/"):
        raise KeyError(f"Unsupported schema reference pointer: {pointer}")
    current: Any = document
    for segment in pointer[2:].split("/"):
        key = decode_json_pointer_segment(segment)
        current = current[key]
    return current


def deep_copy(value: Any) -> Any:
    """Return a deep copy of a JSON-compatible value."""
    return json.loads(json.dumps(value))


def merge_schema(base: dict[str, Any], overlay: dict[str, Any]) -> dict[str, Any]:
    """Return a copy of base with the overlay applied.

    Overlay ``$ref`` keys are ignored, ``required`` names are unioned and
    sorted, and ``properties`` are merged key by key.
    """
    merged = deep_copy(base)
    for key, value in overlay.items():
        if key == "$ref":
            continue
        if key == "required":
            existing = set(merged.get("required", []))
            existing.update(value)
            merged["required"] = sorted(existing)
            continue
        if key == "properties":
            props = merged.setdefault("properties", {})
            props.update(value)
            continue
        merged[key] = deep_copy(value)
    return merged


def normalize_schema_node(
    node: dict[str, Any],
    root_schema: dict[str, Any],
    ref_stack: tuple[str, ...] = (),
) -> dict[str, Any]:
    """Expand ``$ref`` and ``allOf`` entries so the node can be inspected.

    A reference already on ``ref_stack`` is treated as recursive and stops
    expansion at that node.
    """
    normalized = deep_copy(node)

    while "$ref" in normalized:
        ref = normalized["$ref"]
        if ref in ref_stack:
            # Recursive schema branch; stop expansion here.
            return {k: v for k, v in normalized.items() if k != "$ref"}
        target = resolve_pointer(root_schema, ref)
        normalized = merge_schema(target, normalized)
        ref_stack = (*ref_stack, ref)

    if "allOf" in normalized:
        all_of = normalized.pop("allOf")
        base = normalized
        for sub in all_of:
            sub_normalized = normalize_schema_node(sub, root_schema, ref_stack)
            base = merge_schema(base, sub_normalized)
        normalized = base

    return normalized


def _normalize_home_prefix(value: Any, home_dir: str) -> Any:
    """Replace complete home path prefixes recursively in structured defaults."""
    home_root = Path(home_dir).absolute()
    if isinstance(value, str):
        try:
            relative = Path(value).relative_to(home_root)
        except ValueError:
            return value
        if not relative.parts:
            return "$HOME"
        return f"$HOME/{relative.as_posix()}"
    if isinstance(value, list):
        return [_normalize_home_prefix(item, home_dir) for item in value]
    if isinstance(value, dict):
        return {
            key: _normalize_home_prefix(item, home_dir) for key, item in value.items()
        }
    return value


def format_default(
    value: Any, float_format: str | None = None, home_dir: str | None = None
) -> str:
    """Render a default using the snapshot host's home directory."""
    value = _normalize_home_prefix(value, home_dir or os.path.expanduser("~"))
    return _format_default_value(value, float_format)


def _format_default_value(value: Any, float_format: str | None) -> str:
    """Render a schema default as JSON text, truncated to 120 characters.

    Floats marked with ``float_format == "float"`` are shortened to the
    shortest decimal that round-trips through float32.
    """
    if isinstance(value, float) and float_format == "float":
        # schemars widens `f32` defaults to `f64`, leaving binary tails like
        # 0.699999988079071 for 0.7. Render the shortest decimal that still
        # round-trips to the same float32.
        shortened = _shortest_f32_text(value)
        if shortened is not None:
            text = shortened
        else:
            text = json.dumps(value, ensure_ascii=True)
    else:
        text = json.dumps(value, ensure_ascii=True)

    return text


def _shortest_f32_text(value: float) -> str | None:
    """Return the shortest decimal text that round-trips to the same float32."""
    try:
        packed = struct.pack("<f", value)
    except OverflowError:
        return None
    for precision in range(1, 10):
        text = f"{value:.{precision}g}"
        try:
            if struct.pack("<f", float(text)) == packed:
                if "." not in text and "e" not in text and "E" not in text:
                    text = f"{text}.0"
                return text
        except OverflowError:
            return None
    return None


def format_type_name(node: dict[str, Any]) -> str:
    """Return a display name for the type of a normalized schema node."""
    type_value = node.get("type")
    if isinstance(type_value, list):
        return " | ".join(sorted(str(item) for item in type_value))
    if isinstance(type_value, str):
        return type_value

    if "enum" in node:
        values = [json.dumps(value, ensure_ascii=True) for value in node["enum"]]
        preview = ", ".join(values[:4])
        if len(values) > 4:
            preview = f"{preview}, ..."
        return f"enum({preview})"

    variants: list[str] = []
    for key in ("oneOf", "anyOf"):
        for option in node.get(key, []):
            option_type = option.get("type")
            if isinstance(option_type, str):
                variants.append(option_type)
            elif "enum" in option:
                variants.append("enum")
            elif "$ref" in option:
                variants.append(option["$ref"].split("/")[-1])
    if variants:
        return " | ".join(sorted(set(variants)))

    if "properties" in node:
        return "object"
    if "items" in node:
        return "array"
    if "additionalProperties" in node:
        return "map"

    return "unknown"


def normalize_description(text: str | None) -> str:
    """Collapse runs of whitespace in a description, or return an empty string."""
    if not text:
        return ""
    return " ".join(text.strip().split())


def _is_union_schema(node: dict[str, Any]) -> bool:
    """Recognize either supported set of alternative schemas."""
    return "oneOf" in node or "anyOf" in node


def _is_object_schema(node: dict[str, Any]) -> bool:
    """Recognize objects even when the schema omits the type keyword."""
    return node.get("type") == "object" or "properties" in node


def _is_array_schema(node: dict[str, Any]) -> bool:
    """Recognize arrays by their type or item declaration."""
    return node.get("type") == "array" or "items" in node


def _prefer_non_empty(primary: str, fallback: str) -> str:
    """Use the fallback for missing field text."""
    if not primary and fallback:
        return fallback
    return primary


def _prefer_known_type_name(primary: str, fallback: str) -> str:
    """Keep a known type when another branch lacks type information."""
    if primary == "unknown" and fallback != "unknown":
        return fallback
    return primary


class _FieldCollector:
    """Collect one field per path across nested and alternative schemas."""
    def __init__(self, root_schema: dict[str, Any], home_dir: str | None = None) -> None:
        """Retain the definition root and optional snapshot home for this traversal."""
        self.root_schema = root_schema
        self.home_dir = home_dir
        self.field_map: dict[str, FieldEntry] = {}

    def collect(self) -> list[FieldEntry]:
        """Walk the root and return named entries in reference order."""
        self._walk_field(self.root_schema, "", required=False, depth=0)
        entries = [entry for entry in self.field_map.values() if entry.path]
        entries.sort(key=lambda item: item.path)
        return entries

    def _upsert_field(self, entry: FieldEntry) -> None:
        """Combine repeated paths without discarding known field metadata."""
        existing = self.field_map.get(entry.path)
        if existing is None:
            self.field_map[entry.path] = entry
            return

        self.field_map[entry.path] = FieldEntry(
            path=existing.path,
            type_name=_prefer_known_type_name(existing.type_name, entry.type_name),
            required=existing.required or entry.required,
            default=_prefer_non_empty(existing.default, entry.default),
            description=_prefer_non_empty(existing.description, entry.description),
        )

    def _build_field_entry(
        self, node: dict[str, Any], path: str, required: bool
    ) -> tuple[dict[str, Any], FieldEntry]:
        """Resolve a node and render its reference entry together."""
        normalized = normalize_schema_node(node, self.root_schema)
        description = normalize_description(normalized.get("description"))
        default = (
            format_default(
                normalized["default"], normalized.get("format"), self.home_dir
            )
            if "default" in normalized
            else ""
        )
        entry = FieldEntry(
            path=path,
            type_name=format_type_name(normalized),
            required=required,
            default=default,
            description=description,
        )
        return normalized, entry

    def _walk_properties(
        self, node: dict[str, Any], entry: FieldEntry, depth: int
    ) -> None:
        """Visit each named property with its required status."""
        path = entry.path
        parent_required = entry.required or not path
        properties = node.get("properties", {})
        required_set = set(node.get("required", []))
        for prop_name in sorted(properties):
            child_path = f"{path}.{prop_name}" if path else prop_name
            self._walk_field(
                properties[prop_name],
                child_path,
                parent_required and prop_name in required_set,
                depth,
            )

    def _union_object_branches(self, node: dict[str, Any]) -> list[dict[str, Any]]:
        """Resolve object alternatives that may contribute nested fields."""
        branches = [node] if "properties" in node else []
        for key in ("oneOf", "anyOf"):
            for option in node.get(key, []):
                resolved = normalize_schema_node(option, self.root_schema)
                if _is_object_schema(resolved):
                    branches.append(resolved)
        return branches

    def _walk_union(self, node: dict[str, Any], entry: FieldEntry, depth: int) -> None:
        """Record the union and collect the fields of each object branch."""
        self._upsert_field(entry)
        # Optional/enum-wrapped objects (`Option<T>`, untagged variants) still
        # define concrete child fields; walk their object branches.
        for branch in self._union_object_branches(node):
            self._walk_properties(branch, entry, depth + 1)

    def _walk_additional_properties(
        self, node: dict[str, Any], entry: FieldEntry, depth: int
    ) -> None:
        """Describe map values beneath the wildcard key path."""
        additional = node.get("additionalProperties")
        if isinstance(additional, dict):
            map_path = f"{entry.path}.*" if entry.path else "*"
            self._walk_field(additional, map_path, required=False, depth=depth + 1)
        elif additional is True and entry.path:
            self._upsert_field(
                FieldEntry(
                    path=f"{entry.path}.*",
                    type_name="any",
                    required=False,
                    default="",
                    description="Additional map entries.",
                )
            )

    def _walk_object(self, node: dict[str, Any], entry: FieldEntry, depth: int) -> None:
        """Collect fixed properties and any additional map values."""
        properties = node.get("properties", {})
        if not properties:
            self._upsert_field(entry)
        self._walk_properties(node, entry, depth + 1)
        self._walk_additional_properties(node, entry, depth)

    def _walk_array(self, node: dict[str, Any], entry: FieldEntry, depth: int) -> None:
        """Record the array and visit its item schema under the array path."""
        self._upsert_field(entry)
        items = node.get("items")
        if isinstance(items, dict):
            self._walk_field(items, f"{entry.path}[]", required=False, depth=depth + 1)

    def _walk_field(
        self, node: dict[str, Any], path: str, required: bool, depth: int
    ) -> None:
        # Real config nesting stays under ~10 levels; the cap only guards against
        # pathological self-referential `$ref` schemas.
        """Dispatch a resolved field to its schema-specific traversal."""
        if depth > _MAX_WALK_DEPTH:
            return
        normalized, entry = self._build_field_entry(node, path, required)
        if _is_union_schema(normalized):
            self._walk_union(normalized, entry, depth)
            return
        if _is_object_schema(normalized):
            self._walk_object(normalized, entry, depth)
            return
        if _is_array_schema(normalized):
            self._walk_array(normalized, entry, depth)
            return
        self._upsert_field(entry)


def collect_fields(
    root_schema: dict[str, Any], home_dir: str | None = None
) -> list[FieldEntry]:
    """Collect every documented field from a schema.

    Parameters
    ----------
    root_schema : dict[str, Any]
        Decoded `vtcode-config` schema, either exported or read from a snapshot.
    home_dir : str or None, optional
        Home directory used to normalize absolute defaults. When omitted, the
        generator host's home is used.

    Returns
    -------
    list[FieldEntry]
        Field entries sorted by configuration path.
    """
    return _FieldCollector(root_schema, home_dir).collect()


def apply_reference_overrides(entries: list[FieldEntry]) -> None:
    """Apply the ACP audit reference descriptions and default to schema fields.

    This replaces the descriptions for ``acp.audit.enabled``,
    ``acp.audit.max_files``, ``acp.audit.max_size_bytes``, and
    ``acp.audit.path``. It also sets the documented default for
    ``acp.audit.path``.

    Every configured override must match a schema field so schema changes cannot
    silently leave stale reference policy behind.

    Parameters
    ----------
    entries : list[FieldEntry]
        Collected configuration fields that will be updated in place.

    Raises
    ------
    RuntimeError
        If any configured override does not match a collected schema field.
    """
    descriptions = {
        "acp.audit.enabled": "Persist ACP tool invocation metadata and hashes as JSONL audit entries",
        "acp.audit.max_files": "Maximum number of ACP audit files to retain",
        "acp.audit.max_size_bytes": "Maximum active ACP audit file size before rotation",
        "acp.audit.path": (
            "JSONL path for the opt-in ACP tool audit. The default resolves "
            'through `DiapasonPaths::state_path("audit/tools.jsonl")`.'
        ),
    }
    matched: set[str] = set()
    for entry in entries:
        if entry.path in descriptions:
            entry.description = descriptions[entry.path]
            matched.add(entry.path)
        if entry.path == "acp.audit.path":
            entry.default = "<state>/audit/tools.jsonl"

    unmatched = descriptions.keys() - matched
    if unmatched:
        paths = ", ".join(sorted(unmatched))
        raise RuntimeError(f"Configuration reference overrides do not match schema fields: {paths}")


def apply_reference_supplements(entries: list[FieldEntry]) -> list[FieldEntry]:
    """Add the rows in :data:`REFERENCE_SUPPLEMENT_ROWS` to collected fields.

    A supplement replaces any schema-derived entry for the same path, so the
    rendered table always holds exactly one authoritative row there. That
    matters if the walk later learns to emit these parent objects: the
    reference keeps the documented row instead of gaining a duplicate or
    silently changing shape.

    Parameters
    ----------
    entries : list[FieldEntry]
        Collected configuration fields, already carrying reference overrides.

    Returns
    -------
    list[FieldEntry]
        The entries plus the supplements, sorted by configuration path.
    """
    supplemented = {entry.path for entry in REFERENCE_SUPPLEMENT_ROWS}
    merged = [entry for entry in entries if entry.path not in supplemented]
    merged.extend(REFERENCE_SUPPLEMENT_ROWS)
    merged.sort(key=lambda item: item.path)
    return merged


def escape_cell(value: str) -> str:
    """Escape pipes and newlines so a value fits in a Markdown table cell."""
    return value.replace("|", "\\|").replace("\n", " ").strip()


# refused_by: modify_delete_guard · collision: none (no common ancestor text)
def format_code_span(value: str) -> str:
    """Render ``value`` as an inline Markdown code span.

    Parameters
    ----------
    value : str
        Text to render. It may contain backtick runs, so the delimiter is one
        backtick longer than the longest run in ``value`` to avoid closing the
        span early.

    Returns
    -------
    str
        An inline code span delimited by the chosen backtick run. Values that
        start or end with a backtick are padded with one space inside the
        delimiters; otherwise that boundary backtick would extend the
        adjacent delimiter run and stop it matching its partner. A value that
        both starts and ends with a space, but is not entirely spaces, is
        padded the same way so its boundary spaces survive GFM's one-space
        strip. Values made only of spaces are left alone because GFM does not
        strip them. GFM removes the padding when it renders the span.
    """
    longest_backtick_run = 0
    current_backtick_run = 0
    for character in value:
        if character == "`":
            current_backtick_run += 1
            longest_backtick_run = max(longest_backtick_run, current_backtick_run)
        else:
            current_backtick_run = 0
    delimiter = "`" * (longest_backtick_run + 1)
    needs_boundary_padding = value.startswith("`") or value.endswith("`")
    needs_space_padding = (
        value.startswith(" ")
        and value.endswith(" ")
        and value.strip(" ") != ""
    )
    content = f" {value} " if needs_boundary_padding or needs_space_padding else value
    return f"{delimiter}{content}{delimiter}"


def render_markdown(entries: list[FieldEntry]) -> str:
    """Render the field entries as the Markdown config reference document."""
    lines = [
        "# Config Field Reference",
        "",
        "Generated from the `diapason-config` schema (`DiapasonConfig`). See the [regeneration notes](../development/DEVELOPMENT_SETUP.md) for fields omitted from this snapshot.",
        "",
        "Regenerate:",
        "",
        "```bash",
        "python3 scripts/generate_config_field_reference.py",
        "make fmt",
        "```",
        "",
        *STATE_LOCATIONS_SECTION,
        "| Field | Type | Required | Default | Description |",
        "|-------|------|----------|---------|-------------|",
    ]
    for entry in entries:
        required = "yes" if entry.required else "no"
        default = entry.default or "-"
        description = entry.description or "-"
        lines.append(
# refused_by: statement_fold · collision: `f"| `{escape_cell(entry.path)}` | `{escape_cell(entry.type_name…` +1 more
            f"| {format_code_span(escape_cell(entry.path))} | "
            f"{format_code_span(escape_cell(entry.type_name))} | "
            f"{required} | {format_code_span(escape_cell(default))} | "
            f"{escape_cell(description)} |"
        )
    lines.append("")
    return "\n".join(lines)


def main() -> int:
    """Generate the config field reference and write it to the output path.

    Returns 0 on success and 1 when schema export or collection fails.
    """
    args = parse_args()
    output_path = args.output
    if not output_path.is_absolute():
        output_path = REPO_ROOT / output_path

    try:
        if args.schema is None:
            schema = load_schema_from_cargo()
        else:
            schema_path = args.schema
            if not schema_path.is_absolute():
                schema_path = REPO_ROOT / schema_path
            schema = load_schema_from_snapshot(schema_path)
        home_dir = str(args.home_dir.expanduser().absolute()) if args.home_dir else None
        entries = collect_fields(schema, home_dir=home_dir)
        apply_reference_overrides(entries)
        entries = apply_reference_supplements(entries)
        markdown = render_markdown(entries)
    except RuntimeError as exc:
        print(str(exc), file=sys.stderr)
        return 1

    output_path.parent.mkdir(parents=True, exist_ok=True)
    output_path.write_text(markdown, encoding="utf-8")
    try:
        display_path = output_path.relative_to(REPO_ROOT)
    except ValueError:
        display_path = output_path
    print(f"Wrote {len(entries)} config fields to {display_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
