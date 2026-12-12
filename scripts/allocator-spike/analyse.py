#!/usr/bin/env python3
"""Analyse RFC 0005 paired allocator measurements using only Python stdlib."""

from __future__ import annotations

import argparse
import hashlib
import json
import math
import random
import statistics
import sys
from pathlib import Path
from typing import Any

BOOTSTRAP_RESAMPLES = 10_000
BOOTSTRAP_SEED_VERSION = "rfc0005-paired-bootstrap-v1"
CONFIDENCE = 0.95
CHECKPOINTS = ("post_burst", "idle_1s", "idle_5s", "idle_30s", "idle_60s")
LATENCY_METRICS = (
    "forwarding",
    "first_useful_output",
    "resumed_turn",
    "tool",
)
PAIR_CHECKS = (
    "workload_completed",
    "semantic_events_equivalent",
    "cancellation_equivalent",
    "recovery_equivalent",
    "retained_context",
    "required_tools_present",
    "durable_records_present",
)
REVIEW_CHECKS = (
    "idle_cpu_acceptable",
    "thread_growth_acceptable",
    "supported_target_ok",
    "allocator_selection_unambiguous",
    "build_release_cost_acceptable",
)


class AnalysisError(ValueError):
    """The input cannot support a fail-closed decision."""


def _require_object(value: Any, name: str) -> dict[str, Any]:
    """Require a JSON object before looking up any fields."""
    if not isinstance(value, dict):
        raise AnalysisError(f"{name} must be an object")
    return value


def _require_string(value: Any, name: str) -> str:
    """Require a non-empty text field."""
    if not isinstance(value, str) or not value.strip():
        raise AnalysisError(f"{name} must be a non-empty string")
    return value


def _require_integer(value: Any, name: str, *, minimum: int = 0) -> int:
    """Validate a whole count without accepting boolean values."""
    if isinstance(value, bool) or not isinstance(value, int) or value < minimum:
        raise AnalysisError(f"{name} must be an integer >= {minimum}")
    return value


def _require_number(value: Any, name: str, *, minimum: float = 0.0) -> float:
    """Reject non-finite measurements and values below the lower limit."""
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise AnalysisError(f"{name} must be a number")
    number = float(value)
    if not math.isfinite(number) or number < minimum:
        raise AnalysisError(f"{name} must be finite and >= {minimum}")
    return number


def _require_boolean(value: Any, name: str) -> bool:
    """Require an explicit JSON boolean for a review decision."""
    if not isinstance(value, bool):
        raise AnalysisError(f"{name} must be true or false")
    return value


def _validate_document(
    document: Any,
) -> tuple[dict[str, Any], dict[int, list[dict[str, Any]]]]:
    """Check experiment controls and group matched pairs by agent count."""
    root = _require_object(document, "document")
    if isinstance(root.get("schema_version"), bool) or root.get("schema_version") != 1:
        raise AnalysisError("schema_version must be 1")

    experiment = _require_object(root.get("experiment"), "experiment")
    for field in (
        "experiment_id",
        "evidence_kind",
        "target",
        "commit",
        "lockfile_digest",
        "toolchain",
        "profile",
        "host_hardware",
        "cpu_quota",
        "background_load",
        "sampler",
        "input_digest",
        "environment_digest",
        "conditions_digest",
    ):
        _require_string(experiment.get(field), f"experiment.{field}")
    if experiment["evidence_kind"] not in ("measured", "synthetic_fixture"):
        raise AnalysisError(
            "experiment.evidence_kind must be measured or synthetic_fixture"
        )

    workload = _require_object(experiment.get("workload"), "experiment.workload")
    if workload.get("kind") != "acp_multi_turn_replay":
        raise AnalysisError("experiment.workload.kind must be acp_multi_turn_replay")
    for field in ("deterministic_local_provider", "retained_tool_results"):
        if not _require_boolean(workload.get(field), f"experiment.workload.{field}"):
            raise AnalysisError(
                f"experiment.workload.{field} must be true for this gate"
            )

    worker_budget = _require_integer(
        experiment.get("worker_budget"), "experiment.worker_budget", minimum=1
    )
    intended_density = _require_integer(
        experiment.get("intended_density"), "experiment.intended_density", minimum=1
    )

    allocators: dict[str, dict[str, Any]] = {}
    for variant in ("baseline", "candidate"):
        allocator = _require_object(experiment.get(variant), f"experiment.{variant}")
        for field in ("identity", "version", "settings"):
            _require_string(allocator.get(field), f"experiment.{variant}.{field}")
        if allocator.get("instrumentation_enabled") is not False:
            raise AnalysisError(
                f"experiment.{variant}.instrumentation_enabled must be false"
            )
        allocators[variant] = allocator
    if allocators["baseline"] == allocators["candidate"]:
        raise AnalysisError(
            "candidate must differ from the deployed baseline identity or settings"
        )

    review = _require_object(
        experiment.get("operational_review"), "experiment.operational_review"
    )
    for field in REVIEW_CHECKS:
        value = review.get(field)
        if value is not None and not isinstance(value, bool):
            raise AnalysisError(
                f"experiment.operational_review.{field} must be true, false, or null"
            )

    raw_pairs = root.get("pairs")
    if not isinstance(raw_pairs, list) or not raw_pairs:
        raise AnalysisError("pairs must be a non-empty array")

    grouped: dict[int, list[dict[str, Any]]] = {}
    pair_ids: set[str] = set()
    run_ids: set[str] = set()
    for index, raw_pair in enumerate(raw_pairs):
        pair = _require_object(raw_pair, f"pairs[{index}]")
        pair_id = _require_string(pair.get("pair_id"), f"pairs[{index}].pair_id")
        if pair_id in pair_ids:
            raise AnalysisError(f"duplicate pair_id: {pair_id}")
        pair_ids.add(pair_id)

        process_count = _require_integer(
            pair.get("process_count"), f"pairs[{index}].process_count", minimum=1
        )
        order = pair.get("order")
        if order not in ("baseline_first", "candidate_first"):
            raise AnalysisError(
                f"pairs[{index}].order must be baseline_first or candidate_first"
            )

        checks = _require_object(pair.get("checks"), f"pairs[{index}].checks")
        for check in PAIR_CHECKS:
            _require_boolean(checks.get(check), f"pairs[{index}].checks.{check}")

        for variant in ("baseline", "candidate"):
            run = _require_object(pair.get(variant), f"pairs[{index}].{variant}")
            run_id = _require_string(
                run.get("run_id"), f"pairs[{index}].{variant}.run_id"
            )
            if run_id in run_ids:
                raise AnalysisError(f"duplicate run_id: {run_id}")
            run_ids.add(run_id)
            if not _require_boolean(
                run.get("fresh_process"), f"pairs[{index}].{variant}.fresh_process"
            ):
                raise AnalysisError(f"run {run_id} was not measured in a fresh process")
            run_process_count = _require_integer(
                run.get("process_count"),
                f"pairs[{index}].{variant}.process_count",
                minimum=1,
            )
            if run_process_count != process_count:
                raise AnalysisError(
                    f"run {run_id} process_count does not match its pair"
                )
            run_worker_budget = _require_integer(
                run.get("worker_budget"),
                f"pairs[{index}].{variant}.worker_budget",
                minimum=1,
            )
            if run_worker_budget != worker_budget:
                raise AnalysisError(
                    f"run {run_id} worker_budget differs from the experiment"
                )
            if run.get("conditions_digest") != experiment["conditions_digest"]:
                raise AnalysisError(
                    f"run {run_id} conditions_digest differs from the preregistered conditions"
                )
            if run.get("allocator") != allocators[variant]:
                raise AnalysisError(
                    f"run {run_id} allocator identity/settings do not match experiment.{variant}"
                )
            if not _require_boolean(
                run.get("configuration_verified"),
                f"pairs[{index}].{variant}.configuration_verified",
            ):
                raise AnalysisError(
                    f"run {run_id} allocator configuration was not verified"
                )

            _validate_measurements(
                run.get("measurements"),
                process_count,
                run.get("unavailable", {}),
                run_id,
            )

        grouped.setdefault(process_count, []).append(pair)

    densities = {10, intended_density, *grouped}
    if experiment["evidence_kind"] == "measured":
        densities.add(1)
    for process_count in sorted(densities):
        pairs = grouped.get(process_count, [])
        if len(pairs) < 5:
            raise AnalysisError(
                f"process_count {process_count} requires at least five paired fresh-process repetitions"
            )
        for pair_index, pair in enumerate(pairs):
            expected = "baseline_first" if pair_index % 2 == 0 else "candidate_first"
            if pair["order"] != expected:
                raise AnalysisError(
                    f"process_count {process_count} allocator order must alternate; "
                    f"pair {pair['pair_id']} should be {expected}"
                )

    return experiment, grouped


def _validate_measurements(
    measurements_value: Any, process_count: int, unavailable_value: Any, run_id: str
) -> None:
    """Check metric types and preserve missing observations for review."""
    measurements = _require_object(measurements_value, f"run {run_id}.measurements")
    unavailable = _require_object(unavailable_value, f"run {run_id}.unavailable")
    memory = _require_object(
        measurements.get("agent_memory_mib"),
        f"run {run_id}.measurements.agent_memory_mib",
    )
    for allocator_metric in ("pss", "rss", "private"):
        checkpoints = _require_object(
            memory.get(allocator_metric),
            f"run {run_id}.agent_memory_mib.{allocator_metric}",
        )
        for checkpoint in CHECKPOINTS:
            path = f"agent_memory_mib.{allocator_metric}.{checkpoint}"
            values = checkpoints.get(checkpoint)
            if values is None:
                _require_string(
                    unavailable.get(path), f"run {run_id}.unavailable.{path}"
                )
                continue
            if path in unavailable:
                raise AnalysisError(
                    f"run {run_id} marks available metric {path} as unavailable"
                )
            if not isinstance(values, list) or len(values) != process_count:
                raise AnalysisError(
                    f"run {run_id}.{path} must contain one value per agent"
                )
            for agent_index, value in enumerate(values):
                _require_number(value, f"run {run_id}.{path}[{agent_index}]")

    scalar_fields = (
        "cpu_seconds",
        "page_faults",
        "total_threads",
        "idle_cpu_percent",
        "process_tree_peak_mib",
    )
    for field in scalar_fields:
        value = measurements.get(field)
        if value is None:
            _require_string(unavailable.get(field), f"run {run_id}.unavailable.{field}")
        else:
            if field in unavailable:
                raise AnalysisError(
                    f"run {run_id} marks available metric {field} as unavailable"
                )
            if field in ("page_faults", "total_threads"):
                _require_integer(
                    value,
                    f"run {run_id}.measurements.{field}",
                    minimum=1 if field == "total_threads" else 0,
                )
            else:
                _require_number(value, f"run {run_id}.measurements.{field}")

    latencies = _require_object(
        measurements.get("latency_ms"), f"run {run_id}.measurements.latency_ms"
    )
    for metric in LATENCY_METRICS:
        path = f"latency_ms.{metric}"
        values = latencies.get(metric)
        if values is None:
            _require_string(unavailable.get(path), f"run {run_id}.unavailable.{path}")
            continue
        if path in unavailable:
            raise AnalysisError(
                f"run {run_id} marks available metric {path} as unavailable"
            )
        if not isinstance(values, list) or not values:
            raise AnalysisError(f"run {run_id}.{path} must be a non-empty sample array")
        for sample_index, value in enumerate(values):
            _require_number(value, f"run {run_id}.{path}[{sample_index}]")

    allowed_unavailable = set(scalar_fields)
    allowed_unavailable.update(
        f"agent_memory_mib.{memory_metric}.{checkpoint}"
        for memory_metric in ("pss", "rss", "private")
        for checkpoint in CHECKPOINTS
    )
    allowed_unavailable.update(f"latency_ms.{metric}" for metric in LATENCY_METRICS)
    unknown_unavailable = set(unavailable) - allowed_unavailable
    if unknown_unavailable:
        raise AnalysisError(
            f"run {run_id}.unavailable has unknown metric paths: {', '.join(sorted(unknown_unavailable))}"
        )


def nearest_rank_percentile(values: list[float], percentile: float) -> float:
    """Return a nearest-rank percentile (one-based rank ceil(p*n))."""
    if not values or not 0 < percentile <= 1:
        raise ValueError("values must be non-empty and percentile must be in (0, 1]")
    ordered = sorted(values)
    rank = math.ceil(percentile * len(ordered))
    return ordered[rank - 1]


def _bootstrap_median_ci(values: list[float], metric_key: str) -> tuple[float, float]:
    """Percentile interval from deterministic resampling of paired observations."""
    if not values:
        raise ValueError("bootstrap requires at least one paired observation")
    seed_bytes = hashlib.sha256(
        f"{BOOTSTRAP_SEED_VERSION}:{metric_key}".encode()
    ).digest()
    rng = random.Random(int.from_bytes(seed_bytes[:8], "big"))
    resampled_medians: list[float] = []
    sample_count = len(values)
    for _ in range(BOOTSTRAP_RESAMPLES):
        sample = [values[rng.randrange(sample_count)] for _ in range(sample_count)]
        resampled_medians.append(statistics.median(sample))
    return (
        nearest_rank_percentile(resampled_medians, 0.025),
        nearest_rank_percentile(resampled_medians, 0.975),
    )


def _measurement_value(run: dict[str, Any], metric: str) -> float | None:
    """Extract a run-level value without imputing missing evidence."""
    measurements = run["measurements"]
    if metric.startswith(("pss_", "rss_", "private_")):
        memory_metric, checkpoint = metric.split("_", 1)
        values = measurements["agent_memory_mib"][memory_metric][checkpoint]
        return None if values is None else statistics.median(values)
    if metric.startswith("latency_"):
        latency_name = metric.removeprefix("latency_")
        values = measurements["latency_ms"][latency_name]
        return None if values is None else nearest_rank_percentile(values, 0.95)
    value = measurements[metric]
    return None if value is None else float(value)


def _pair_values(
    pairs: list[dict[str, Any]],
    metric: str,
    transform: str,
) -> tuple[list[float], list[str]]:
    """Compare matched measurements within the same trial pair."""
    values: list[float] = []
    missing: list[str] = []
    for pair in pairs:
        baseline = _measurement_value(pair["baseline"], metric)
        candidate = _measurement_value(pair["candidate"], metric)
        if baseline is None or candidate is None:
            missing.append(pair["pair_id"])
            continue
        if transform == "ratio":
            if baseline <= 0:
                missing.append(pair["pair_id"])
                continue
            values.append(candidate / baseline)
        elif transform == "savings_mib":
            values.append(baseline - candidate)
        elif transform == "savings_fraction":
            if baseline <= 0:
                missing.append(pair["pair_id"])
                continue
            values.append((baseline - candidate) / baseline)
        else:
            raise ValueError(f"unsupported paired transform: {transform}")
    return values, missing


def _statistical_gate(
    *,
    name: str,
    pairs: list[dict[str, Any]],
    metric: str,
    transform: str,
    threshold: float,
    direction: str,
    unit: str,
) -> dict[str, Any]:
    """Apply the acceptance threshold to paired estimates and uncertainty."""
    values, missing = _pair_values(pairs, metric, transform)
    gate: dict[str, Any] = {
        "name": name,
        "status": "INCONCLUSIVE",
        "metric": metric,
        "threshold": threshold,
        "direction": direction,
        "unit": unit,
        "paired_run_count": len(pairs),
        "estimate": statistics.median(values) if values else None,
        "ci95": None,
        "missing_pair_ids": missing,
    }
    if missing or len(values) != len(pairs):
        gate["reason"] = (
            "one or more paired observations are unavailable or have a zero baseline"
        )
        return gate

    ci = _bootstrap_median_ci(values, name)
    gate["ci95"] = [ci[0], ci[1]]
    if direction == "at_least":
        passes = ci[0] >= threshold
    elif direction == "at_most":
        passes = ci[1] <= threshold
    else:
        raise ValueError(f"unsupported gate direction: {direction}")
    if passes:
        gate["status"] = "PASS"
        gate["reason"] = "the full paired-bootstrap 95% interval clears the threshold"
    else:
        gate["reason"] = (
            "the full paired-bootstrap 95% interval does not clear the threshold"
        )
    return gate


def _review_gates(experiment: dict[str, Any]) -> list[dict[str, Any]]:
    """Convert the experiment review decisions into explicit gates."""
    review = experiment["operational_review"]
    gates = []
    for check in REVIEW_CHECKS:
        value = review[check]
        status = (
            "PASS" if value is True else "FAIL" if value is False else "INCONCLUSIVE"
        )
        gates.append(
            {
                "name": check,
                "status": status,
                "estimate": value,
                "ci95": None,
                "reason": (
                    "review recorded as acceptable"
                    if value is True
                    else "review recorded as unacceptable"
                    if value is False
                    else "review is missing"
                ),
            }
        )
    return gates


def _pair_check_gates(grouped: dict[int, list[dict[str, Any]]]) -> list[dict[str, Any]]:
    """Report failed or absent paired correctness checks by density."""
    failures: list[dict[str, Any]] = []
    for process_count, pairs in sorted(grouped.items()):
        for pair in pairs:
            for check in PAIR_CHECKS:
                value = pair["checks"][check]
                if value is not True:
                    failures.append(
                        {
                            "name": f"{check}@{process_count}agents/{pair['pair_id']}",
                            "status": "FAIL" if value is False else "INCONCLUSIVE",
                            "estimate": value,
                            "ci95": None,
                            "reason": "paired workload equivalence check failed"
                            if value is False
                            else "check is missing",
                        }
                    )
    return failures


def _group_summary(pairs: list[dict[str, Any]]) -> dict[str, Any]:
    """Summarize the runs for a single process density."""
    summary: dict[str, Any] = {"pair_count": len(pairs), "variants": {}}
    metrics = [
        *(
            f"{memory_metric}_{checkpoint}"
            for memory_metric in ("pss", "rss", "private")
            for checkpoint in CHECKPOINTS
        ),
        *(f"latency_{metric}" for metric in LATENCY_METRICS),
        "cpu_seconds",
        "page_faults",
        "total_threads",
        "idle_cpu_percent",
        "process_tree_peak_mib",
    ]
    for variant in ("baseline", "candidate"):
        variant_summary: dict[str, Any] = {}
        for metric in metrics:
            per_pair = [_measurement_value(pair[variant], metric) for pair in pairs]
            available = [value for value in per_pair if value is not None]
            variant_summary[metric] = {
                "median_per_run": statistics.median(available) if available else None,
                "per_run": per_pair,
                "available_pair_count": len(available),
            }
        summary["variants"][variant] = variant_summary
    return summary


def _unavailable_report(
    grouped: dict[int, list[dict[str, Any]]],
) -> list[dict[str, Any]]:
    """Describe the missing evidence without claiming a performance change."""
    unavailable: list[dict[str, Any]] = []
    for process_count, pairs in sorted(grouped.items()):
        for pair in pairs:
            for variant in ("baseline", "candidate"):
                run = pair[variant]
                for metric_path, reason in sorted(run["unavailable"].items()):
                    unavailable.append(
                        {
                            "process_count": process_count,
                            "pair_id": pair["pair_id"],
                            "variant": variant,
                            "run_id": run["run_id"],
                            "metric": metric_path,
                            "reason": reason,
                        }
                    )
    return unavailable


def analyse(document: Any) -> dict[str, Any]:
    """Return an RFC 0005 report without modifying or running the experiment."""
    experiment, grouped = _validate_document(document)
    ten_agent_pairs = grouped[10]
    intended_pairs = grouped[experiment["intended_density"]]

    gates: list[dict[str, Any]] = [
        _statistical_gate(
            name="pss_10_agents_idle_30s_reduction_fraction",
            pairs=ten_agent_pairs,
            metric="pss_idle_30s",
            transform="savings_fraction",
            threshold=0.15,
            direction="at_least",
            unit="fraction",
        ),
        _statistical_gate(
            name="pss_10_agents_idle_30s_reduction_mib",
            pairs=ten_agent_pairs,
            metric="pss_idle_30s",
            transform="savings_mib",
            threshold=8.0,
            direction="at_least",
            unit="MiB per agent",
        ),
        _statistical_gate(
            name="pss_10_agents_idle_60s_nonnegative_benefit",
            pairs=ten_agent_pairs,
            metric="pss_idle_60s",
            transform="savings_fraction",
            threshold=0.0,
            direction="at_least",
            unit="fraction",
        ),
    ]
    density = experiment["intended_density"]
    if density != 10:
        for seconds in (30, 60):
            gates.append(
                _statistical_gate(
                    name=f"pss_{density}_agents_idle_{seconds}s_nonnegative_benefit",
                    pairs=intended_pairs,
                    metric=f"pss_idle_{seconds}s",
                    transform="savings_fraction",
                    threshold=0.0,
                    direction="at_least",
                    unit="fraction",
                )
            )

    ratios = {
        **{
            f"{metric}_p95_regression": f"latency_{metric}"
            for metric in LATENCY_METRICS
        },
        "cpu_regression": "cpu_seconds",
        "process_tree_peak_memory_regression": "process_tree_peak_mib",
    }
    for count, pairs in sorted(grouped.items()):
        for name, metric in ratios.items():
            gates.append(
                _statistical_gate(
                    name=name if count == 10 else f"{count}_agents_{name}",
                    pairs=pairs,
                    metric=metric,
                    transform="ratio",
                    threshold=1.05,
                    direction="at_most",
                    unit="candidate/baseline ratio",
                )
            )
    gates.extend(_review_gates(experiment))
    gates.extend(_pair_check_gates(grouped))

    statuses = {gate["status"] for gate in gates}
    decision = (
        "NO_GO"
        if "FAIL" in statuses
        else "INCONCLUSIVE"
        if "INCONCLUSIVE" in statuses
        else "GO"
    )
    return {
        "schema_version": 1,
        "experiment_id": experiment["experiment_id"],
        "experiment": experiment,
        "evidence_kind": experiment["evidence_kind"],
        "decision": decision,
        "evidence_warning": (
            "Synthetic fixture only; this decision is not experimental evidence."
            if experiment["evidence_kind"] == "synthetic_fixture"
            else None
        ),
        "baseline": experiment["baseline"],
        "candidate": experiment["candidate"],
        "intended_density": experiment["intended_density"],
        "recommendation_scope": (
            f"Evidence is limited to the tested intended density of {experiment['intended_density']} agents; "
            "it does not establish a broader fleet-wide default."
        ),
        "method": {
            "independent_observation": "one complete fresh-process pair",
            "run_p95": "nearest rank: sorted sample at one-based rank ceil(0.95 * n)",
            "paired_estimate": "median of per-pair ratios or differences",
            "confidence_interval": "paired percentile bootstrap interval for the median",
            "confidence_level": CONFIDENCE,
            "bootstrap_resamples": BOOTSTRAP_RESAMPLES,
            "bootstrap_seed": BOOTSTRAP_SEED_VERSION,
            "bootstrap_interval_percentiles": "nearest-rank 2.5th and 97.5th percentiles",
            "threshold_rule": "a statistical gate passes only when its entire 95% interval clears its threshold; otherwise it is inconclusive",
        },
        "gates": gates,
        "unavailable_measurements": _unavailable_report(grouped),
        "groups": {
            str(count): _group_summary(pairs)
            for count, pairs in sorted(grouped.items())
        },
    }


def _reject_json_constant(value: str) -> None:
    """Reject non-standard numeric tokens before measurement validation."""
    raise AnalysisError(f"non-finite JSON number is not permitted: {value}")


def main(argv: list[str] | None = None) -> int:
    """Validate the input and emit the allocator decision as JSON."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("input", type=Path, help="paired measurement JSON document")
    parser.add_argument(
        "--output", type=Path, help="write report JSON to this path instead of stdout"
    )
    args = parser.parse_args(argv)

    try:
        with args.input.open(encoding="utf-8") as input_file:
            document = json.load(input_file, parse_constant=_reject_json_constant)
        report = analyse(document)
    except (OSError, json.JSONDecodeError, AnalysisError) as error:
        print(f"allocator-spike analysis error: {error}", file=sys.stderr)
        return 2

    rendered = json.dumps(report, indent=2, sort_keys=True) + "\n"
    if args.output is None:
        sys.stdout.write(rendered)
    else:
        try:
            args.output.write_text(rendered, encoding="utf-8")
        except OSError as error:
            print(f"allocator-spike analysis error: {error}", file=sys.stderr)
            return 2
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
