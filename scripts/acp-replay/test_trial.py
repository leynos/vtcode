"""Boundary tests for the replay controller without host load assumptions."""

import asyncio
import json
import tempfile
import unittest
from builtins import ExceptionGroup
from dataclasses import replace
from pathlib import Path
from unittest.mock import patch

from trial import GIB, Limits, Sample, watch

START = Sample(0, 24 * GIB, 0, 0, 0, 1, 7.99)


class TrialTests(unittest.TestCase):
    """Test inclusive limits, transient spikes and unavailable accounting."""

    def test_admission(self):
        """Refuse at the load threshold or below the memory floor."""
        for value in (replace(START, load=8), replace(START, available=24 * GIB - 1)):
            with (
                self.subTest(value=value),
                self.assertRaisesRegex(RuntimeError, "launch"),
            ):
                Limits().check(value)

    def test_pressure(self):
        """Check each memory constraint independently during the trial."""
        limit = Limits()
        limit.check(START)
        at_limit = replace(START, ns=1, available=12 * GIB, rss_sum=12 * GIB)
        limit.check(at_limit)
        for value in (
            replace(at_limit, ns=2, available=12 * GIB - 1),
            replace(at_limit, ns=2, rss_sum=12 * GIB + 1),
        ):
            with self.assertRaisesRegex(RuntimeError, "memory"):
                limit.check(value)

    def test_cpu(self):
        """A single cool interval resets the busy period even at 24 CPUs."""
        limit = Limits()
        limit.check(START)
        cpu = 0
        for second in range(1, 20):
            cpu += (24 if second == 10 else 25) * 10**6
            limit.check(replace(START, ns=second * 10**9, cpu_us=cpu))
        with self.assertRaisesRegex(RuntimeError, "24 CPUs"):
            limit.check(replace(START, ns=20 * 10**9, cpu_us=cpu + 25 * 10**6))

    def test_counters(self):
        """Reject clock or CPU counter regression."""
        for value in (START, replace(START, ns=1, cpu_us=-1)):
            with self.assertRaisesRegex(RuntimeError, "non-monotonic"):
                Limits(previous=START).check(value)


class MonitorTests(unittest.IsolatedAsyncioTestCase):
    """Verify that failed evidence cannot be mistaken for a clean shutdown."""

    async def test_abort(self):
        """A sample over budget must cancel the workload and keep the breach."""
        high = replace(START, ns=1, rss_sum=13 * GIB)
        with (
            tempfile.TemporaryDirectory() as directory,
            patch("trial.scope"),
            patch("trial.identity", return_value={"resources": {}}),
            patch("trial.resources", return_value={}),
            patch("trial.sample", side_effect=[START, high]),
        ):
            root = Path(directory)
            with self.assertRaises(ExceptionGroup) as errors:
                async with watch(Path("unused"), root):
                    await asyncio.wait_for(asyncio.Event().wait(), timeout=3)
            self.assertRegex(str(errors.exception.exceptions[0]), "memory limit")
            records = (root / "scope.jsonl").read_text().splitlines()
            self.assertEqual(json.loads(records[-1])["rss_sum"], high.rss_sum)

    async def test_clean_exit(self):
        """Record a final observation and completion even for short runs."""
        with (
            tempfile.TemporaryDirectory() as directory,
            patch("trial.scope"),
            patch("trial.identity", return_value={"resources": {}}),
            patch("trial.resources", return_value={}),
            patch("trial.sample", side_effect=[START, replace(START, ns=1)]),
        ):
            root = Path(directory)
            async with watch(Path("unused"), root):
                pass
            records = (root / "scope.jsonl").read_text().splitlines()
            self.assertEqual(json.loads(records[-2])["ns"], 1)
            self.assertEqual(json.loads(records[-1]), {"kind": "complete"})
