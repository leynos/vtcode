"""Expand grouped Rust imports and read qualified paths without matching prose."""

from collections.abc import Iterator

import tree_sitter_rust
from tree_sitter import Language, Node, Parser

RUST = Language(tree_sitter_rust.language())


def _name(node: Node) -> str:
    """Normalize raw identifiers and scoped names, ignoring interposed comments."""
    name = node.child_by_field_name("name")
    if name is None:
        return node.text.decode().removeprefix("r#")
    path = node.child_by_field_name("path")
    return _join(_name(path) if path else "", _name(name))


def _join(prefix: str, name: str) -> str:
    """Bind a use-tree leaf to the path inherited from its enclosing group."""
    return f"{prefix}::{name}" if prefix else name


def _imports(node: Node, prefix: str = "") -> Iterator[tuple[int, str]]:
    """Yield original line numbers and full paths for each use-tree leaf."""
    if node.is_extra:
        return
    if node.type == "use_list":
        for item in node.named_children:
            yield from _imports(item, prefix)
        return
    path = node.child_by_field_name("path")
    if node.type == "scoped_use_list":
        base = _join(prefix, _name(path)) if path else prefix
        yield from _imports(node.child_by_field_name("list"), base)
        return
    if node.type == "use_wildcard":
        roots = [child for child in node.named_children if not child.is_extra]
        base = _join(prefix, _name(roots[0])) if roots else prefix
        name = _join(base, "*")
    else:
        item = path if node.type == "use_as_clause" else node
        name = prefix if item.type == "self" else _join(prefix, _name(item))
    yield node.start_point.row + 1, name


def _macro_paths(tree: Node) -> Iterator[tuple[int, str]]:
    """Read adjacent path segments in an unexpanded macro token tree.

    Rust's grammar leaves macro arguments as tokens. A pair is sufficient
    for the boundary check, which matches crate names and module pairs.
    Nested groups are visited by the normal tree walk.
    """
    tokens = [token for token in tree.children if not token.is_extra]
    for index, separator in enumerate(tokens[1:-1], start=1):
        if separator.type != "::":
            continue
        left, right = tokens[index - 1], tokens[index + 1]
        if left.type == right.type == "identifier":
            yield left.start_point.row + 1, _join(_name(left), _name(right))


def rust_paths(source: str) -> Iterator[tuple[int, str]]:
    """Visit paths in parsed source, including unused and conditional imports."""
    root = Parser(RUST).parse(source.encode()).root_node
    if root.has_error:
        raise ValueError("Rust source parse failed")
    pending = [root]
    while pending:
        node = pending.pop()
        if node.type == "use_declaration":
            yield from _imports(node.child_by_field_name("argument"))
        elif node.type == "extern_crate_declaration":
            yield node.start_point.row + 1, _name(node.child_by_field_name("name"))
        else:
            if node.type == "token_tree":
                yield from _macro_paths(node)
            elif node.type in {"scoped_identifier", "scoped_type_identifier"}:
                yield node.start_point.row + 1, _name(node)
            pending.extend(reversed(node.named_children))
