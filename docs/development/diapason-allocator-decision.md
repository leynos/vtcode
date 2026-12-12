# Allocator decision on the qualification host

## Retain the current selection

The experiment is **inconclusive**. Keep the GNU package on jemalloc and the
other packages on their existing settings. No allocator change was implemented
or recommended. The [selector and historical evidence](ALLOCATOR_MEMORY.md)
describe the packaging differences. The question was whether changing the
deployed configuration could recover material private memory after real ACP
work without hurting latency or CPU use.

The [registered comparison](diapason-replay-controls.md) requires both 15% and
8 MiB median savings per agent at ten processes after 30 seconds idle. The
operating system denied all 366 reads of `smaps_rollup` across the guarded
runs. The parent cannot measure proportional set size (PSS) or private memory
with this sampler. Preserve the agent's startup hardening. The cgroup peak
includes file cache, the local provider and the driver. Dividing it by process
count would give the wrong quantity.

Stop before deciding trials on this host. No repetition can recover a missing
counter. No candidate was timed. There are no paired confidence intervals,
percentile comparisons or production latency conclusions. Jemalloc's effective
decay, symbol selection, background threads, checkpoint parity and package cost
remain unverified. No candidate override was deployed. Rollback consists of
keeping the published GNU artefact, the `allocator-jemalloc` feature and its
original launcher environment.

## Guarded ACP control

On 12 December 2026, the driver started a fresh systemd scope at each density.
Each agent used a private workspace, a local VidaiMock 0.4.0 provider and one
Tokio worker. The driver checked the tool result and the reconstructed
greeting, waited 60 seconds after turn one, checked a second answer and
required successful exit on closed input. All 61 agents finished both turns.
The selected worker count exercises the fixture only. The production default
remains unchanged.

| Agents | Initial load | Peak charged bytes | Maximum processes observed | Completed turns |
| ------ | ------------ | ------------------ | -------------------------- | --------------- |
| 1      | 5.47         | 99,483,648         | 3                          | 2               |
| 10     | 4.83         | 732,741,632        | 12                         | 20              |
| 50     | 6.17         | 2,679,648,256      | 52                         | 100             |

_Table 1. Debug controls, one run per density._

These are readiness checks. The workspace gate was running separately. The
build used the development profile, default features and mimalloc on Linux GNU
with Rust 1.93.0. The executable defines the mimalloc symbol `mi_free`. It
predates the notice restack. Keep the following identities separate from those
of the preregistered release build.

- The source revision was `7da5cfdb6c3719b0b055a765ff4f207da2c62c12`.
- The executable SHA-256 was
  `84e71c7303d220d4a2a75455f62e4fcc1ba09e2c73f70777cd11e06a78bf5e6f`.
- The lockfile SHA-256 was
  `04579a1acbad7ff69010b09d90fcde88970c50f4d2b07435117f02f568ead25c`.
- The driver at revision `a949299b2` used
  `--guarded --idle --workers 1 --agents N`. See
  [the launch procedure](../../scripts/acp-replay/README.md#guard-a-linux-replay-trial).

## Evidence and effort

The [agent samples](evidence/allocator/agent-samples.csv) preserve the original
monotonic elapsed nanoseconds, zero-based turn, requested delay in seconds,
thread count, CPU ticks and tick frequency, minor and major page faults and the
missing-counter error number. Each file index identifies an agent within its
density. The first turn has five checkpoints. The resumed turn has one.

The [scope samples](evidence/allocator/scope-samples.csv) record monotonic
nanoseconds, host available bytes, summed RSS bytes, cumulative CPU
microseconds, peak charged bytes, process count and one-minute load. The driver
sums RSS only for the safety stop. Each scope contains the driver, provider and
agents. Short-lived children can disappear between samples.

The three guarded controls used about 185 seconds of elapsed time together. An
earlier launch stopped at load 8.79. The elapsed window from the beginning of
this five-RFC session through these checks was under four hours. This is a
conservative upper bound on active allocator effort, including analysis,
benchmark repair and driver work. The allocation-specific budget was eight
hours with two hours of unattended trials. The missing measurement stopped the
comparison before either limit. Keep the
[paired analyser](../../scripts/allocator-spike/README.md) and its synthetic
tests as controls. A synthetic passing record cannot establish a release
decision.
