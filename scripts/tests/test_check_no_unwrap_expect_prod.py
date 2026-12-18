#!/usr/bin/env python3
"""Regression tests for production unwrap/expect path classification."""

from __future__ import annotations

import sys
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

SCRIPTS = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPTS))

import check_no_unwrap_expect_prod as scanner


class TestPathClassification(unittest.TestCase):
    """Check which paths the unwrap/expect scanner treats as test code."""

    def test_nested_test_support_module_is_excluded(self) -> None:
        """Check that a nested test support module is classified as test code."""
        support_path = (
            scanner.REPO_ROOT
            / "crates/codegen/diapason-acp/src/zed/agent/tool_config_tests/support.rs"
        )

        self.assertTrue(scanner.is_test_path(support_path))

    def test_cfg_test_path_module_is_excluded(self) -> None:
        """Exclude a test-only module whose source path is overridden."""
        support_path = (
            scanner.REPO_ROOT
            / "crates/codegen/diapason-acp/src/zed/agent/rate_limit_test_support.rs"
        )

        self.assertTrue(scanner.is_test_path(support_path))

    def test_production_rust_module_remains_scanned(self) -> None:
        """Check that a production Rust module is still scanned."""
        production_path = (
            scanner.REPO_ROOT
            / "crates/codegen/diapason-acp/src/zed/provider_runtime.rs"
        )

        self.assertFalse(scanner.is_test_path(production_path))

    def test_contests_module_is_not_mistaken_for_test_source(self) -> None:
        """Check that a module named contests.rs is not treated as test code."""
        production_path = scanner.REPO_ROOT / "crates/example/src/contests.rs"

        self.assertFalse(scanner.is_test_path(production_path))


class TestCfgTestModuleParsing(unittest.TestCase):
    """Check how module declarations inherit configuration attributes."""

    def test_single_line_declaration_is_collected(self) -> None:
        """Collect a complete gated declaration written on one line."""
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "lib.rs"
            source.write_text(
                '#[cfg(test)] #[path = "support.rs"] mod support;\n',
                encoding="utf-8",
            )

            declared = scanner._declared_cfg_test_modules(source)

        self.assertEqual(declared, {(Path(directory) / "support.rs").resolve()})

    def test_attributed_const_does_not_gate_next_module(self) -> None:
        """Ensure a constant consumes its own configuration attributes."""
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "lib.rs"
            source.write_text(
                "#[cfg(test)] const _: () = ();\n"
                '#[path = "runtime.rs"] pub mod runtime;\n',
                encoding="utf-8",
            )
            test_only, production = scanner._declared_modules(source)

        self.assertEqual(test_only, set())
        self.assertEqual(production, {(Path(directory) / "runtime.rs").resolve()})

    def test_shared_production_target_remains_scanned(self) -> None:
        """Keep a module when production code uses the same source file."""
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "lib.rs"
            source.write_text(
                "pub mod shared;\n"
                '#[cfg(test)] #[path = "shared.rs"] pub mod test_shared;\n',
                encoding="utf-8",
            )
            shared = (Path(directory) / "shared.rs").resolve()
            with patch.object(
                scanner, "list_tracked_rust_files", return_value=[source]
            ):
                scanner.cfg_test_path_modules.cache_clear()
                excluded = scanner.cfg_test_path_modules()
                scanner.cfg_test_path_modules.cache_clear()

        self.assertNotIn(shared, excluded)

    def test_attributes_split_across_lines_are_collected(self) -> None:
        """Retain path and configuration attributes across line breaks."""
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "lib.rs"
            source.write_text(
                '#[cfg(test)]\n#[path = "helpers.rs"]\nmod helpers;\n',
                encoding="utf-8",
            )

            declared = scanner._declared_cfg_test_modules(source)

        self.assertEqual(declared, {(Path(directory) / "helpers.rs").resolve()})

    def test_nested_cfg_operand_still_gates_module(self) -> None:
        """A nested platform choice before test keeps its module test-only."""
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "lib.rs"
            source.write_text(
                '#[cfg(all(any(unix, windows), test))] #[path = "helpers.rs"] mod helpers;\n',
                encoding="utf-8",
            )
            declared = scanner._declared_cfg_test_modules(source)

        self.assertEqual(declared, {(Path(directory) / "helpers.rs").resolve()})


class TestCfgTestPredicate(unittest.TestCase):
    """Exercise configuration predicates without parsing module bodies."""

    def test_test_only_predicates_are_recognized(self) -> None:
        """Recognize conjunctions that require the test configuration."""
        for line in (
            "#[cfg(test)]",
            '#[cfg(all(test, feature = "fixtures"))]',
            "#[cfg(all(unix, test))]",
            '#[cfg(all(unix, feature = "fixtures", test))]',
            "#[cfg(all(any(unix, windows), test))]",
            "#[cfg(all(not(any(unix, windows)), test))]",
            '#[cfg(all(feature = "a,b", test))]',
        ):
            with self.subTest(line=line):
                self.assertTrue(scanner.has_required_test_cfg(line))

    def test_production_predicates_are_not_test_only(self) -> None:
        """Keep predicates that can succeed outside test builds."""
        for line in (
            '#[cfg(feature = "latest")]',
            '#[cfg(any(test, feature = "fixtures"))]',
            "#[cfg(not(test))]",
            "#[cfg(all(unix, not(test)))]",
            '#[cfg(any(all(unix, test), feature = "fixtures"))]',
            "#[cfg(any(all(test, unix), all(windows, test)))]",
            "#[cfg(all(any(unix, windows), not(test)))]",
        ):
            with self.subTest(line=line):
                self.assertFalse(scanner.has_required_test_cfg(line))

    def test_nested_cfg_helper_is_skipped_but_production_helper_is_scanned(self) -> None:
        """Enforce mode must still find a neighbouring production unwrap."""
        with tempfile.TemporaryDirectory() as directory:
            source = Path(directory) / "lib.rs"
            source.write_text(
                "#[cfg(all(any(unix, windows), test))]\n"
                "fn test_helper() {\n"
                "    Some(1).unwrap();\n"
                "}\n"
                "fn production_helper() {\n"
                "    Some(2).unwrap();\n"
                "}\n",
                encoding="utf-8",
            )
            with patch.object(scanner, "REPO_ROOT", Path(directory)):
                findings = scanner.scan_file(source, [])

        self.assertEqual(len(findings), 1)
        self.assertEqual(findings[0][:2], ("lib.rs", 6))


if __name__ == "__main__":
    unittest.main()
