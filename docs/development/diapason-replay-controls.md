# ACP and allocator experiment controls

## Qualification boundary

This is the preregistration for deciding trials. Earlier debug runs exercise
correctness only. Release evidence remains outstanding. Do not mix runs from
before and after changes to the feature graph or runtime.

Use the shared build queue and cache. Start from
`66bf0116d58be29b1cba11aa6526215c835cd8a9` on `x86_64-unknown-linux-gnu` with
Rust 1.93.0. Pin the following SHA-256 digests.

- The lockfile at that revision has digest
  `a6134eb9c1337040024bf6212c7f7c3ccdb2a4f3d9b8cd44c397bb2148fa875a`.
- The fixture archive from
  `git archive 66bf0116d58be29b1cba11aa6526215c835cd8a9 scripts/acp-replay` has
  digest `37a55449d90f9c728a073eb9844deb1aab63da29be94960933d24966e0c195f4`.

Use the GNU release job's
`--locked --profile release-fast --target
x86_64-unknown-linux-gnu --features allocator-jemalloc --jobs 4`
settings. Keep WebMCP, profiling and telemetry off. Record the executable
digest, compiler identity, affinity, quota, load, environment digest, provider
version, session fixtures and checkpoint counts with every trial. One change to
the input list invalidates a pair except for its designated variable.

## Resource and acceptance limits

The qualification host runs Linux 6.6.87.2 under WSL2 on a Threadripper PRO
3955WX with 32 logical CPUs. Require 24 GiB available before each trial. Stop
if total trial RSS exceeds 12 GiB, available memory drops below 12 GiB, or
sustained trial CPU exceeds 24 logical CPUs for ten seconds. RSS is a
conservative stop counter only. Never use its sum to claim physical savings.
Exclude compilation from timing. Require one-minute load below eight at launch,
unchanged CPU affinity and matching cgroup limits. Abort stalled requests at 30
seconds and shutdown at five seconds. Keep failed trials. Stop after two hours
of unattended benchmark time or eight active hours including allocator
investigation and implementation, whichever binds first.

Use a
[dedicated scope](../../scripts/acp-replay/README.md#guard-a-linux-replay-trial)
and `--guarded` to apply the launch and pressure limits to each trial. Monitor
the cumulative time budget separately across trials. Retain partial records on
a rejected launch. The first guard check recorded load 8.79 and stopped before
provider launch.

Start at one process, then ten, then fifty. Use five fresh pairs per density in
alternating order, starting with the control. Compare default Tokio workers
with one and two workers independently using the same allocator. Fix the
deployed worker budget for allocator runs. Report paired medians and p95
values, absolute differences and uncertainty at the run level. Require
identical semantic traces, approvals, durable records, cancellation and
recovery. A scheduler change needs a repeatable 15% gain in the target metric
with at most 5% unaffected p95 regression.

For the allocator, compare the deployed GNU setting with one configuration of
the same binary using background reclamation and 1,000 ms dirty and muzzy
decay. No second candidate. Validate the actual prefix and query effective
settings before timing. The locked tikv-jemalloc-sys build script adds
`background_thread:true` for the enabled feature on supported targets and
normally passes `--with-jemalloc-prefix=_rjem_`. The Linux binary exports
`malloc_conf`. Source inspection cannot establish that the linked allocator
reads that symbol or identify the effective runtime settings.

Require both 15% and 8 MiB median per-agent PSS savings at ten agents after 30
seconds idle. Check the immediate, 1, 5, 30 and 60 second samples and a resumed
turn. Reject contradictory 60-second or intended-density results. Forwarding,
first useful output, tool and resumed-turn p95 latency, CPU and process-tree
peak memory may regress by at most 5%. Apply the
[paired analysis](../../scripts/allocator-spike/README.md) gates, including
thread growth and idle CPU review. Missing PSS, effective settings, private
memory, children or semantic checks makes a switch inconclusive.

## Readiness record

The [subsequent guarded controls](diapason-allocator-decision.md) captured
child-inclusive cgroup peaks at all three densities. Per-agent PSS remained
unavailable. The comparison stopped with an inconclusive result.

The debug control completed at all three densities. The one-worker fifty
process trial recorded permission error 13 for `smaps_rollup`. It lacked a
dedicated child-inclusive memory measurement. The host's one-minute load was
15.79 during the build. Neither that trial nor the synthetic analyser fixture
qualifies. Keep the production selection unchanged. Reverting an experimental
configuration means removing its pre-launch override and using the recorded GNU
release binary, with no in-process allocator replacement.
