"""Expand grouped Rust imports and read qualified paths without matching prose."""

from collections.abc import Iterator
from itertools import pairwise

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
    """Parse literal use declarations and qualified paths in macro bodies."""
    tokens = [token for token in tree.children if not token.is_extra]
    for index, token in enumerate(tokens):
        if token.type == "use":
            # Rust leaves a macro body unparsed. Reuse the grammar for its
            # literal declarations so groups and aliases follow the same rules.
            end = next(
                (i for i in range(index + 1, len(tokens)) if tokens[i].type == ";"),
                None,
            )
            if end is not None:
                source = tree.text[
                    token.start_byte - tree.start_byte : tokens[end].end_byte
                    - tree.start_byte
                ]
                declaration = Parser(RUST).parse(source).root_node
                for item in declaration.named_children:
                    if item.type == "use_declaration" and not item.has_error:
                        for line, name in _imports(
                            item.child_by_field_name("argument")
                        ):
                            yield token.start_point.row + line, name
        if token.type == "::" and 0 < index < len(tokens) - 1:
            left, right = tokens[index - 1], tokens[index + 1]
            if left.type == right.type == "identifier":
                yield left.start_point.row + 1, _join(_name(left), _name(right))


def _redirects_source(node: Node) -> bool:
    """Reject remapped module files and source inclusions in the checked crate."""
    if node.type == "attribute":
        return any(
            child.type == "identifier" and _name(child) == "path"
            for child in node.named_children
        )
    if node.type == "macro_invocation":
        name = node.child_by_field_name("macro")
        return name is not None and _name(name).split("::")[-1] == "include"
    if node.type != "token_tree":
        return False
    tokens = [child for child in node.children if not child.is_extra]
    for left, right in pairwise(tokens):
        if left.type != "identifier":
            continue
        if _name(left) == "include" and right.type == "!":
            return True
        if (
            _name(left) == "path"
            and right.type == "="
            and node.parent.type in {"attribute", "token_tree"}
        ):
            # Only attributes can remap source. A normal macro may accept
            # a named argument such as log!(path = file).
            parent = node.parent
            while parent.type == "token_tree":
                parent = parent.parent
            if parent.type == "attribute" or tokens[0].type == "[":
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
            if node.type == "token_tree":
                yield from _macro_paths(node)
            elif node.type in {"scoped_identifier", "scoped_type_identifier"}:
                yield node.start_point.row + 1, _name(node)
            pending.extend(reversed(node.named_children))
