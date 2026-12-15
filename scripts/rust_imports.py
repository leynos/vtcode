"""Expand grouped Rust imports and read qualified paths without matching prose."""

from collections.abc import Iterator
from itertools import pairwise

import tree_sitter_rust
from tree_sitter import Language, Node, Parser

RUST = Language(tree_sitter_rust.language())
MACRO_CONTAINERS = {"token_tree", "token_repetition"}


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


def _tokens(tree: Node) -> list[Node]:
    """Keep punctuation while ignoring comments."""
    return [child for child in tree.children if not child.is_extra]


def _literal_declaration(tokens: list[Node]) -> Iterator[tuple[int, str]]:
    """Parse a complete import, giving metavariable aliases a Rust spelling."""
    first = tokens[0]
    source = bytearray(
        first.parent.text[
            first.start_byte - first.parent.start_byte : tokens[-1].end_byte
            - first.parent.start_byte
        ]
    )
    groups = [tokens]
    while groups:
        group = groups.pop()
        groups.extend(_tokens(item) for item in group if item.type == "token_tree")
        for left, right in pairwise(group):
            if left.type == "as" and right.type == "metavariable":
                # Keep byte offsets and line numbers unchanged.
                source[right.start_byte - first.start_byte] = ord("_")
    for item in Parser(RUST).parse(bytes(source)).root_node.named_children:
        if item.has_error:
            continue
        if item.type == "extern_crate_declaration":
            yield first.start_point.row + 1, _name(item.child_by_field_name("name"))
        elif item.type == "use_declaration":
            for line, name in _imports(item.child_by_field_name("argument")):
                yield first.start_point.row + line, name


def _macro_paths(tree: Node) -> Iterator[tuple[int, str]]:
    """Parse literal imports and complete qualified paths in macro bodies."""
    tokens = _tokens(tree)
    for index, token in enumerate(tokens):
        if token.type == "use" or (
            token.text == b"extern"
            and index + 1 < len(tokens)
            and tokens[index + 1].type == "crate"
        ):
            end = next(
                (i for i in range(index + 1, len(tokens)) if tokens[i].type == ";"),
                None,
            )
            if end is not None:
                yield from _literal_declaration(tokens[index : end + 1])
        if token.type != "identifier":
            continue
        if (
            index >= 2
            and tokens[index - 1].type == "::"
            and tokens[index - 2].type == "identifier"
        ):
            continue
        path = [_name(token)]
        cursor = index + 1
        while (
            cursor + 1 < len(tokens)
            and tokens[cursor].type == "::"
            and tokens[cursor + 1].type == "identifier"
        ):
            path.append(_name(tokens[cursor + 1]))
            cursor += 2
        if len(path) > 1:
            yield token.start_point.row + 1, "::".join(path)


def _path_attribute(tokens: list[Node]) -> bool:
    """Inspect only attribute positions, skipping each cfg_attr condition."""
    if not tokens:
        return False
    if _name(tokens[0]) == "path":
        return len(tokens) > 1 and tokens[1].type == "="
    if _name(tokens[0]) != "cfg_attr" or len(tokens) < 2:
        return False
    arguments = _tokens(tokens[1])[1:-1]
    return any(
        _path_attribute(arguments[i + 1 :])
        for i, token in enumerate(arguments)
        if token.type == ","
    )


def _redirects_source(node: Node) -> bool:
    """Reject remapped module files and source inclusions in the checked crate."""
    if node.type == "attribute":
        return _path_attribute(_tokens(node))
    if node.type == "macro_invocation":
        name = node.child_by_field_name("macro")
        return name is not None and _name(name).split("::")[-1] == "include"
    if node.type not in MACRO_CONTAINERS:
        return False
    tokens = _tokens(node)
    for index, (left, right) in enumerate(pairwise(tokens)):
        if left.type == "identifier" and _name(left) == "include" and right.type == "!":
            return True
        is_attribute = left.type == "#" or (
            left.type == "!" and index and tokens[index - 1].type == "#"
        )
        if (
            is_attribute
            and right.type == "token_tree"
            and right.children[0].type == "["
            and _path_attribute(_tokens(right)[1:-1])
        ):
            return True
    return False


def rust_paths(
    source: str, *, reject_redirects: bool = False
) -> Iterator[tuple[int, str]]:
    """Visit paths in parsed source, including unused and conditional imports."""
    root = Parser(RUST).parse(source.encode()).root_node
    if root.has_error:
        raise ValueError("Rust source parse failed")
    pending = [root]
    while pending:
        node = pending.pop()
        if reject_redirects and _redirects_source(node):
            raise ValueError("source redirection")
        if node.type == "use_declaration":
            yield from _imports(node.child_by_field_name("argument"))
        elif node.type == "extern_crate_declaration":
            yield node.start_point.row + 1, _name(node.child_by_field_name("name"))
        else:
            if node.type in MACRO_CONTAINERS:
                yield from _macro_paths(node)
            elif node.type in {"scoped_identifier", "scoped_type_identifier"}:
                yield node.start_point.row + 1, _name(node)
            pending.extend(reversed(node.named_children))
