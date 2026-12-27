# Allocator and memory behaviour

The [Linux spike decision](diapason-allocator-decision.md) retains the current
selection. The guarded ACP fixture completed at 1, 10 and 50 agents. The host
denied per-agent PSS measurement.

## Which allocator is the baseline?

The [packaging workflow](../../.github/workflows/build-linux-windows.yml)
selects `allocator-jemalloc` for Linux GNU. Linux musl and Windows packages use
the mimalloc default. The [binary selector](../../src/allocator.rs) gives
profiling precedence over both. Exclude profiling from timing runs. A local
default build on Linux does not reproduce the GNU release settings.

At revision `c800fb384` the lockfile selects tikv-jemallocator 0.6.1. Its sys
crate configures the prefix `_rjem_` by default. The Linux binary exports an
unprefixed `malloc_conf` containing profiling options. Verify the actual
symbols, environment variable and effective settings on each linked artefact
before drawing conclusions. In particular, support for background threads does
not establish that a thread runs or purges pages.

## Historical macOS observations

The report first recorded resident set size (RSS) at `998f101e2` and throughput
at `e5f4b3d6d` on 9 July 2026. Those commits identify the reports. The exact
measured revisions, hardware, allocator settings, worker counts and raw samples
are unavailable in the report. Its Linux extrapolation came from an
[external workload](https://pranitha.dev/posts/rust-and-memory-allocators/). No
Linux Diapason comparison can be inferred from it.

The historical throughput run used the `release-fast` profile on macOS.

| Benchmark                     | mimalloc | jemalloc | Delta                 |
| ----------------------------- | -------- | -------- | --------------------- |
| `alloc_free_64B` (200k iters) | 583 us   | 2.65 ms  | jemalloc ~4.7x slower |
| `alloc_free_4KB` (20k iters)  | 763 us   | 881 us   | jemalloc ~17% slower  |
| `event_burst` 200x1000        | 23.0 ms  | 30.0 ms  | jemalloc ~30% slower  |

The historical burst control ran two bursts of 20 events with 200 tasks per
event and two seconds of requested idle time. The old sampler could delay the
immediate reading by up to 60 seconds.

| Allocator | Baseline MB | Final MB | Retained |
| --------- | ----------- | -------- | -------- |
| mimalloc  | 25.2        | 55.0     | +118%    |
| jemalloc  | 24.8        | 44.9     | +81%     |

## Reproducing the controls

Run both controls against the same revision, toolchain, build profile and
worker budget. These commands select the Linux GNU allocator feature.

```sh
cargo run --locked --release --bin diapason --features allocator-jemalloc -- bench-allocator
cargo bench --locked --bench allocator_throughput --features allocator-jemalloc
```

The offline burst control needs no API key. Its 25 ms sampler runs only while
the burst future is active. It reads process memory on the scheduler thread and
may perturb the workload or miss short peaks. The immediate reading precedes
the idle timer. Missing RSS or a failed task invalidates the run. The
throughput control uses the same selector and rejects profiling.

RSS includes shared pages and live session state. A single peak or idle reading
cannot distinguish allocator retention from live allocations. The
[allocator spike](../rfcs/rfc-0005-diapason-allocator-spike.md) requires paired
realistic ACP replays, per-agent proportional set size, semantic equivalence
and resource and latency checks before changing defaults.
