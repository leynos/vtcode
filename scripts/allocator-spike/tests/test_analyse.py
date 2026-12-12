"""Focused tests for the RFC 0005 paired decision gate."""

from __future__ import annotations

import copy
import json
import sys
import unittest
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(SCRIPT_DIR))

import analyse

FIXTURE = SCRIPT_DIR / "fixtures" / "synthetic-go.json"


def load_fixture() -> dict:
    """Read a fresh synthetic experiment for mutation by one test."""
    with FIXTURE.open(encoding="utf-8") as fixture_file:
        return json.load(fixture_file)


def find_gate(report: dict, name: str) -> dict:
    """Select the requested gate from the analysis report."""
    return next(gate for gate in report["gates"] if gate["name"] == name)


class AnalysisTests(unittest.TestCase):
    """Check acceptance, rejection and inconclusive allocator decisions."""
    def test_synthetic_fixture_clears_all_gates_and_is_deterministic(self) -> None:
        """Check synthetic fixture clears all gates and is deterministic."""
        document = load_fixture()
        first = analyse.analyse(document)
        second = analyse.analyse(document)

        self.assertEqual(first, second)
        self.assertEqual(first["decision"], "GO")
        self.assertEqual(first["evidence_kind"], "synthetic_fixture")
        self.assertIn("not experimental evidence", first["evidence_warning"])
        self.assertEqual(first["method"]["bootstrap_resamples"], 10_000)
        self.assertTrue(all(gate["status"] == "PASS" for gate in first["gates"]))
        self.assertEqual(
            find_gate(first, "pss_10_agents_idle_30s_reduction_fraction")["threshold"],
            0.15,
        )
        self.assertEqual(
            find_gate(first, "pss_10_agents_idle_30s_reduction_mib")["threshold"],
            8.0,
        )

    def test_per_run_p95_uses_nearest_rank(self) -> None:
        """Check per run p95 uses nearest rank."""
        self.assertEqual(analyse.nearest_rank_percentile(list(range(1, 101)), 0.95), 95)
        self.assertEqual(
            analyse.nearest_rank_percentile([4.0, 1.0, 3.0, 2.0], 0.95), 4.0
        )

    def test_statistical_interval_that_does_not_clear_threshold_is_inconclusive(
        self,
    ) -> None:
        """Check statistical interval that does not clear threshold is inconclusive."""
        document = load_fixture()
        for pair in document["pairs"]:
            pair["candidate"]["measurements"]["agent_memory_mib"]["pss"]["idle_30s"] = [
                value + 13.0
                for value in pair["candidate"]["measurements"]["agent_memory_mib"][
                    "pss"
                ]["idle_30s"]
            ]

        report = analyse.analyse(document)

        self.assertEqual(report["decision"], "INCONCLUSIVE")
        self.assertEqual(
            find_gate(report, "pss_10_agents_idle_30s_reduction_fraction")["status"],
            "INCONCLUSIVE",
        )
        self.assertIsNotNone(
            find_gate(report, "pss_10_agents_idle_30s_reduction_fraction")["ci95"]
        )

    def test_failed_semantic_equivalence_is_no_go(self) -> None:
        """Check failed semantic equivalence is no go."""
        document = load_fixture()
        document["pairs"][0]["checks"]["semantic_events_equivalent"] = False

        report = analyse.analyse(document)

        self.assertEqual(report["decision"], "NO_GO")
        failed = [gate for gate in report["gates"] if gate["status"] == "FAIL"]
        self.assertEqual(len(failed), 1)
        self.assertIn("semantic_events_equivalent", failed[0]["name"])

    def test_missing_process_tree_metric_is_reported_and_inconclusive(self) -> None:
        """Check missing process tree metric is reported and inconclusive."""
        document = load_fixture()
        for pair in document["pairs"]:
            for variant in ("baseline", "candidate"):
                run = pair[variant]
                run["measurements"]["process_tree_peak_mib"] = None
                run["unavailable"]["process_tree_peak_mib"] = (
                    "cgroup access unavailable"
                )

        report = analyse.analyse(document)

        self.assertEqual(report["decision"], "INCONCLUSIVE")
        gate = find_gate(report, "process_tree_peak_memory_regression")
        self.assertEqual(gate["status"], "INCONCLUSIVE")
        self.assertEqual(
            gate["missing_pair_ids"], [f"pair-{index:02d}" for index in range(1, 6)]
        )
        self.assertIsNone(gate["ci95"])
        self.assertEqual(len(report["unavailable_measurements"]), 10)
        self.assertEqual(
            report["unavailable_measurements"][0]["reason"], "cgroup access unavailable"
        )

    def test_missing_primary_pss_is_not_imputed(self) -> None:
        """Check missing primary pss is not imputed."""
        document = load_fixture()
        for pair in document["pairs"]:
            run = pair["candidate"]
            run["measurements"]["agent_memory_mib"]["pss"]["idle_30s"] = None
            run["unavailable"]["agent_memory_mib.pss.idle_30s"] = (
                "PSS access unavailable"
            )

        report = analyse.analyse(document)

        self.assertEqual(report["decision"], "INCONCLUSIVE")
        gate = find_gate(report, "pss_10_agents_idle_30s_reduction_fraction")
        self.assertEqual(gate["status"], "INCONCLUSIVE")
        self.assertEqual(len(gate["missing_pair_ids"]), 5)
        self.assertTrue(
            any(
                item["metric"] == "agent_memory_mib.pss.idle_30s"
                and item["reason"] == "PSS access unavailable"
                for item in report["unavailable_measurements"]
            )
        )

    def test_intended_density_has_its_own_paired_evidence(self) -> None:
        """Check intended density has its own paired evidence."""
        document = load_fixture()
        document["experiment"]["intended_density"] = 50
        intended_pairs = copy.deepcopy(document["pairs"])
        for pair in intended_pairs:
            pair["pair_id"] += "-50"
            pair["process_count"] = 50
            for variant in ("baseline", "candidate"):
                run = pair[variant]
                run["run_id"] += "-50"
                run["process_count"] = 50
                for samples in run["measurements"]["agent_memory_mib"].values():
                    for checkpoint, values in samples.items():
                        samples[checkpoint] = values * 5
        document["pairs"].extend(intended_pairs)

        report = analyse.analyse(document)

        self.assertEqual(report["decision"], "GO")
        self.assertEqual(report["groups"]["50"]["pair_count"], 5)
        self.assertEqual(
            find_gate(report, "pss_50_agents_idle_30s_nonnegative_benefit")["status"],
            "PASS",
        )

        for pair in intended_pairs:
            pair["candidate"]["measurements"]["cpu_seconds"] *= 2
        self.assertNotEqual(analyse.analyse(document)["decision"], "GO")

    def test_measured_evidence_needs_single_agent_control(self):
        """Check measured evidence needs single agent control."""
        document = load_fixture()
        document["experiment"]["evidence_kind"] = "measured"
        with self.assertRaisesRegex(analyse.AnalysisError, "process_count 1 "):
            analyse.analyse(document)

    def test_order_and_minimum_pair_count_are_enforced(self) -> None:
        """Check order and minimum pair count are enforced."""
        document = load_fixture()
        document["pairs"][1]["order"] = "baseline_first"
        with self.assertRaisesRegex(analyse.AnalysisError, "must alternate"):
            analyse.analyse(document)

        document = load_fixture()
        document["pairs"].pop()
        with self.assertRaisesRegex(analyse.AnalysisError, "at least five"):
            analyse.analyse(document)


if __name__ == "__main__":
    unittest.main()
