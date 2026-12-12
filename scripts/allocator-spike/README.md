# RFC 0005 paired measurement gate

`analyse.py` reads a JSON record of paired allocator runs and emits a JSON
decision report. It uses only the Python standard library and never launches a
benchmark or changes the measurements. Inputs should be immutable evidence
files; retain the original per-process and per-sample records alongside the
analysis input.

Run the analyser and its focused tests with:

```bash
python3 scripts/allocator-spike/analyse.py measurements.json --output decision.json
python3 -m unittest discover -s scripts/allocator-spike/tests -v
```

The fixture under `fixtures/` is synthetic test data. Its apparent `GO` result
is only a test of the decision logic and is not allocator evidence.

## Input contract, version 1

The root object has `schema_version: 1`, an `experiment` object, and a `pairs`
array. The experiment records:

- `experiment_id`, `evidence_kind` (`measured` or `synthetic_fixture`), target,
  commit, lockfile digest, toolchain, release profile, host hardware, CPU
  quota, background load, sampler version, input digest, environment digest,
  and a `conditions_digest` covering the pinned CPU/quota, inputs, environment,
  background load, and other shared run conditions;
- The `workload` object must have kind `acp_multi_turn_replay` and both
  `deterministic_local_provider` and `retained_tool_results` set to true.
- `worker_budget`, `intended_density`, and `baseline` / `candidate` allocator
  objects. Each allocator object has `identity`, `version`, `settings`, and
  `instrumentation_enabled: false`. The two objects must differ;
- `operational_review`, with boolean or null values for `idle_cpu_acceptable`,
  `thread_growth_acceptable`, `supported_target_ok`,
  `allocator_selection_unambiguous`, and `build_release_cost_acceptable`. A
  reviewer must set all five true before the gate can return `GO`; false is a
  no-go and null is inconclusive.

Each element in `pairs` contains a unique `pair_id`, `process_count`, an
alternating `order` (`baseline_first`, then `candidate_first`, and so on within
each process-count group), both variant run objects, and these boolean `checks`:
`workload_completed`, `semantic_events_equivalent`, `cancellation_equivalent`,
`recovery_equivalent`, `retained_context`, `required_tools_present`, and
`durable_records_present`. A false check is a no-go. At least five
fresh-process pairs are required at 10 processes and at `intended_density`; if
that density is 10, the same five pairs satisfy both. Measured evidence also
requires five single-agent control pairs. Every supplied density has its own
latency, CPU and peak memory checks.

Each variant run records a unique `run_id`, `fresh_process: true`, its
`process_count`, `worker_budget`, the experiment's `conditions_digest`, the
matching allocator object, and `configuration_verified: true`. It also has
`measurements` and an `unavailable` object. Every run must match the declared
allocator, settings, worker budget, and conditions; mismatches invalidate the
input instead of producing a decision.

`measurements` contains:

- `agent_memory_mib.pss`, `.rss`, and `.private`, each with
  `post_burst`, `idle_1s`, `idle_5s`, `idle_30s`, and `idle_60s` arrays. Each
  available array has one value per agent in MiB. PSS gates use the median
  across agents within each run, then treat the complete baseline/candidate run
  pair as the independent observation.
- `latency_ms.forwarding`, `.first_useful_output`, `.resumed_turn`, and `.tool`
  arrays containing raw samples for that run. The analyser calculates a
  nearest-rank p95 separately for each variant and run.
- `cpu_seconds`, `page_faults`, `total_threads`, `idle_cpu_percent`, and
  `process_tree_peak_mib`. Process-tree values include child/background work;
  do not substitute summed RSS for a cgroup/process-tree measurement.

Unavailable metrics are represented by JSON `null`, with a non-empty reason at
the same dotted path in `unavailable`, for example
`"process_tree_peak_mib": "cgroup access unavailable"`. The analyser reports
the missing paired runs and makes affected statistical gates inconclusive. It
does not impute values or drop incomplete pairs. In particular, missing PSS
cannot pass the memory gate.

## Decision method

For each pair, compute candidate/baseline ratios for latency p95, CPU, and peak
process-tree memory. Compute PSS fractional savings as
`(baseline_per_agent_median - candidate_per_agent_median) / baseline_per_agent_median`
and absolute savings in MiB. The estimate for every metric is the median of
those paired ratios or differences.

The interval is a deterministic paired percentile bootstrap for the median:
10,000 resamples, each resampling complete pair observations with replacement.
The PRNG seed is the first 64 bits of SHA-256 over the fixed seed-version label
and gate name. The lower and upper bounds are nearest-rank 2.5th and 97.5th
percentiles of the bootstrap medians. Thus identical input and gate names
produce byte-for-byte identical interval values.

A statistical gate passes only when the entire interval clears its threshold.
If the interval overlaps or lies beyond the threshold, the result is
`INCONCLUSIVE`; the point estimate alone never passes. The 10-process PSS gate
requires lower bounds of at least 15% and 8 MiB at 30 seconds idle. Its 60
second PSS benefit and the intended-density 30 and 60 second PSS benefits must
have a non-negative lower confidence bound. Latency p95, CPU, and peak
process-tree memory ratios must have an upper confidence bound no greater than
1.05.

The RFC does not assign numeric limits to idle CPU or thread growth, so those
remain explicit operational-review checks. The report also presents per-run
medians/p95 values, PSS/RSS/private-memory summaries, CPU, faults, threads, and
peak process-tree memory. The input remains the source for raw observations.

`GO` requires every statistical and operational gate to pass. Failed semantic,
completion, recovery, retention, tool, durable-record, or operational checks
produce `NO_GO`. Any missing or statistically inconclusive gate produces
`INCONCLUSIVE`, unless another gate independently establishes `NO_GO`.
