"""Observe a dedicated Linux cgroup during an offline ACP trial."""

from __future__ import annotations

import asyncio
import hashlib
import json
import os
import time
from contextlib import asynccontextmanager
from dataclasses import asdict, dataclass
from pathlib import Path

GIB = 1024**3


@dataclass(frozen=True)
class Sample:
    """Scope totals include the driver, mock, agents and tool children."""

    ns: int
    available: int
    rss_sum: int
    cpu_us: int
    peak: int
    processes: int
    load: float


@dataclass
class Limits:
    """Apply preregistered thresholds using actual elapsed sampling intervals."""

    previous: Sample | None = None
    busy_since: int | None = None

    def check(self, current: Sample) -> None:
        """Fail on an ineligible launch or sustained resource pressure."""
        previous = self.previous
        if not previous and (current.load >= 8 or current.available < 24 * GIB):
            raise RuntimeError("launch requires load below 8 and 24 GiB available")
        if current.available < 12 * GIB or current.rss_sum > 12 * GIB:
            raise RuntimeError("trial memory limit reached")
        if previous:
            elapsed = current.ns - previous.ns
            cpu = (current.cpu_us - previous.cpu_us) * 1000
            if elapsed <= 0 or cpu < 0:
                raise RuntimeError("non-monotonic trial counters")
            if cpu <= 24 * elapsed:
                self.busy_since = None
            elif self.busy_since is None:
                self.busy_since = previous.ns
            if self.busy_since is not None and current.ns - self.busy_since >= 10**10:
                raise RuntimeError("trial exceeded 24 CPUs for ten seconds")
        self.previous = current


def scope() -> Path:
    """Require a fresh named systemd scope and unified cgroup accounting."""
    entry = Path("/proc/self/cgroup").read_text().strip()
    if not entry.startswith("0::/") or "\n" in entry:
        raise RuntimeError("unified cgroup required")
    group = Path("/sys/fs/cgroup") / entry[4:]
    if not group.match("diapason-replay-*.scope") or members(group) != {os.getpid()}:
        raise RuntimeError("run in a dedicated diapason-replay-*.scope")
    return group


def members(group: Path) -> set[int]:
    """Include delegated child cgroups if a tool creates one."""
    pids = set()
    for procs in group.rglob("cgroup.procs"):
        try:
            pids.update(map(int, procs.read_text().split()))
        except FileNotFoundError:
            if procs.parent == group:
                raise
    if os.getpid() not in pids:
        raise RuntimeError("trial left the measurement scope")
    return pids


def counter(path: Path, name: str) -> int:
    """Read a required named integer from procfs or cgroup v2."""
    for line in path.read_text().splitlines():
        key, value, *_ = line.split()
        if key == name:
            return int(value)
    raise RuntimeError(f"missing {name} in {path}")


def sample(group: Path) -> Sample:
    """Read charged peak separately from the conservative RSS stop counter."""
    pids = members(group)
    rss = 0
    for pid in pids:
        try:
            fields = (
                (Path("/proc") / str(pid) / "stat")
                .read_text()
                .rsplit(")", 1)[1]
                .split()
            )
            rss += int(fields[21]) * os.sysconf("SC_PAGE_SIZE")
        except (FileNotFoundError, ProcessLookupError):
            continue
    return Sample(
        time.monotonic_ns(),
        counter(Path("/proc/meminfo"), "MemAvailable:") * 1024,
        rss,
        counter(group / "cpu.stat", "usage_usec"),
        int((group / "memory.peak").read_text()),
        len(pids),
        os.getloadavg()[0],
    )


def resources(group: Path) -> dict:
    """Pin affinity and inherited quotas including ancestor limits."""
    quotas = {}
    for path in (group, *group.parents):
        if path == Path("/sys/fs/cgroup"):
            break
        quotas[str(path)] = {
            name: (path / name).read_text().strip()
            for name in ("cpu.max", "memory.max")
            if (path / name).exists()
        }
    return {
        "affinity": sorted(os.sched_getaffinity(0)),
        "limits": quotas,
    }


def identity(binary: Path, group: Path) -> dict:
    """Pin the executable without exporting environment values."""
    with binary.open("rb") as stream:
        digest = hashlib.file_digest(stream, "sha256").hexdigest()
    return {"binary_sha256": digest, "resources": resources(group)}


@asynccontextmanager
async def watch(binary: Path, output: Path):
    """Cancel agent work on breach and retain incomplete trial evidence."""
    group = scope()
    limits = Limits()
    stopped = asyncio.Event()
    with (output / "scope.jsonl").open("x") as evidence:

        def record(current: Sample) -> None:
            """Persist every observation before checking the stop criteria."""
            print(json.dumps(asdict(current)), file=evidence, flush=True)
            limits.check(current)

        async def monitor() -> None:
            """Sample without blocking ACP reads on procfs access."""
            while not stopped.is_set():
                try:
                    await asyncio.wait_for(stopped.wait(), timeout=0.25)
                except TimeoutError:
                    record(await asyncio.to_thread(sample, group))

        start = identity(binary, group)
        print(json.dumps(start), file=evidence, flush=True)
        record(sample(group))
        async with asyncio.TaskGroup() as tasks:
            tasks.create_task(monitor())
            try:
                yield
            finally:
                stopped.set()
        record(sample(group))
        if resources(group) != start["resources"]:
            raise RuntimeError("CPU affinity or scope limits changed during replay")
        print(json.dumps({"kind": "complete"}), file=evidence)
