#!/usr/bin/env python3
"""Retained #104 scope proofs and the focused #166 scanner regressions."""

from __future__ import annotations

import sys
import unittest
from unittest.mock import patch

from test_check_no_unwrap_expect_prod import CHECKER, ScannerHarness


class PreservedScopeRegressions(ScannerHarness):
    """Retain the prepared #104 and focused scope regressions."""

    def test_cfg_test_path_module_is_excluded(self) -> None:
        """Exclude a test-only module whose source path is overridden."""
        self.rust("src/lib.rs", '#[cfg(test)] #[path = "support.rs"] mod support;\n')
        support = self.rust("src/support.rs", 'fn check() { value.expect("test"); }\n')

        self.assertIn(support.resolve(), CHECKER.test_only_files(self.files))
        self.assertEqual(self.findings(), [])

    def test_test_functions_with_result_returns_do_not_hide_production(self) -> None:
        """Keep the following production function after a test Result return."""
        for attribute in ("test", "cfg(test)"):
            with self.subTest(attribute=attribute):
                path = self.rust(
                    f"src/{attribute.replace('(', '_').replace(')', '')}.rs",
                    f"#[{attribute}]\nfn check() -> Result<(), String> "
                    '{ value.expect("test"); Ok(()) }\n'
                    'fn production() { value.expect("production"); }\n',
                )
                self.assertEqual(
                    [line for _, line, _ in CHECKER.scan_file(path, [])], [3]
                )

    def test_inline_test_module_does_not_hide_later_production(self) -> None:
        """Resume production scanning after an inline test module closes."""
        path = self.rust(
            "src/lib.rs",
            "#[cfg(test)] mod tests {\n"
            '    fn check() { value.expect("test"); }\n'
            "}\n"
            'fn production() { value.expect("production"); }\n',
        )

        self.assertEqual([line for _, line, _ in CHECKER.scan_file(path, [])], [4])

    def test_test_only_predicates_are_recognized(self) -> None:
        """Recognize conjunctions that require the test configuration."""
        for condition in ("test", 'all(test, feature = "fixtures")', "all(unix, test)"):
            with self.subTest(condition=condition):
                path = self.rust(
                    "src/lib.rs",
                    f"#[cfg({condition})]\nfn check() {{ value.unwrap(); }}\n",
                )
                self.assertEqual(CHECKER.scan_file(path, []), [])

    def test_production_predicates_are_not_test_only(self) -> None:
        """Keep predicates that can succeed outside test builds."""
        for condition in (
            'feature = "latest"',
            'any(test, feature = "fixtures")',
            "not(test)",
        ):
            with self.subTest(condition=condition):
                path = self.rust(
                    "src/lib.rs",
                    f"#[cfg({condition})]\nfn check() {{ value.unwrap(); }}\n",
                )
                self.assertEqual(
                    [line for _, line, _ in CHECKER.scan_file(path, [])], [2]
                )

    @unittest.skipIf(sys.platform == "win32", "Requires POSIX symlink semantics.")
    def test_external_symlink_cannot_prove_test_only_ownership(self) -> None:
        """Enforce an external tracked symlink even when a test module names it."""
        repo = self.root / "repo"
        repo.mkdir()
        external = self.root / "outside.rs"
        external.write_text(
            'fn check() { value.expect("outside"); }\n', encoding="utf-8"
        )
        root_file = repo / "lib.rs"
        root_file.write_text("#[cfg(test)] mod helper;\n", encoding="utf-8")
        linked = repo / "helper.rs"
        linked.symlink_to(external)

        with patch.object(CHECKER, "REPO_ROOT", repo):
            result = CHECKER.scan_files([root_file, linked], [])

        self.assertEqual(
            result.findings,
            [("helper.rs", 1, 'fn check() { value.expect("outside"); }')],
        )
