# /// script
# requires-python = ">=3.11"
# dependencies = ["opentelemetry-proto==1.39.1"]
# ///
"""Check one-shot OTLP export with the installed binary and local VidaiMock."""

from __future__ import annotations

import argparse
import json
import os
import subprocess
import tempfile
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from pathlib import Path

from provider import local_provider


class Collector(BaseHTTPRequestHandler):
    """Accept only bounded OTLP requests and never print their contents."""

    def log_message(self, fmt, *args):
        """Suppress request logging to keep diagnostic data private."""

    def do_POST(self):
        """Validate the OTLP envelope before retaining a bounded test payload."""
        size = int(self.headers.get("Content-Length", "-1"))
        if (
            not 0 < size <= 1048576
            or self.headers.get("Content-Type") != "application/x-protobuf"
            or self.headers.get("x-fixture") != "dummy"
        ):
            self.send_error(400)
            return
        self.connection.settimeout(2)
        body = self.rfile.read(size)
        self.server.records.append((self.path, body))
        self.send_response(200)
        self.send_header("Content-Type", "application/x-protobuf")
        self.send_header("Content-Length", "0")
        self.end_headers()


def check_transcript(stdout: bytes, workspace: Path, *, failed: bool) -> None:
    """Require one balanced attempt on both the pipe and explicit JSONL sink."""
    if stdout != (workspace / "events.jsonl").read_bytes():
        raise RuntimeError("event file differs from stdout")
    if b"PROVIDER_ERROR_CANARY" in stdout or b"\x1b" in stdout:
        raise RuntimeError("diagnostics reached the event stream")
    events = [json.loads(line) for line in stdout.decode("utf-8").splitlines()]
    lifecycle = [
        event["type"]
        for event in events
        if event["type"].startswith(("thread.", "turn."))
    ]
    expected = [
        "thread.started",
        "turn.started",
        "turn.failed" if failed else "turn.completed",
        "thread.completed",
    ]
    if lifecycle != expected or events[-1]["type"] != "thread.completed":
        raise RuntimeError(f"unexpected lifecycle: {lifecycle!r}")
    if events[0]["thread_id"] != events[-1]["thread_id"]:
        raise RuntimeError("thread identity changed")
    state = workspace / ".local/state/diapason/workspaces"
    manifests = list(state.glob("*/sessions/*/manifest.json"))
    if len(manifests) != 1:
        raise RuntimeError("expected one persisted session")
    manifest = json.loads(manifests[0].read_bytes())
    if (
        manifest["session_id"] != events[-1]["session_id"]
        or manifest["status"] != "completed"
    ):
        raise RuntimeError("session remained active or changed identity")
    canonical = manifests[0].with_name("events.jsonl")
    stored = [json.loads(line)["event"] for line in canonical.read_bytes().splitlines()]
    if stored != events:
        raise RuntimeError("canonical events differ from stdout")
    outcome = "error" if failed else "success"
    if events[-1]["outcome_code"] != outcome:
        raise RuntimeError("wrong thread outcome")


def trial(binary: Path, server, provider, mode: str) -> None:
    """Run one trust or diagnostic scenario in a temporary workspace."""
    with tempfile.TemporaryDirectory() as directory:
        workspace = Path(directory)
        endpoint = f"http://127.0.0.1:{server.server_port}"
        config = "[telemetry.otel]\nenabled=true\n"
        for signal in ("traces", "metrics", "logs"):
            config += (
                f"[telemetry.otel.{signal}]\n"
                'exporter="otlp"\n'
                f'endpoint="{endpoint}/v1/{signal}"\n'
            )
        if mode in {"stream", "stream_failure"}:
            config += (
                '[agent.harness]\norchestration_mode="single"\n'
                'continuation_policy="off"\n[automation.full_auto]\nenabled=true\n'
                'allowed_tools=["list_files"]\n'
            )
        (workspace / "config.toml").write_text(config)
        (workspace / ".env").write_text(
            "OTEL_EXPORTER_OTLP_HEADERS=x-fixture=untrusted\n"
        )
        options = [] if mode == "workspace" else ["-c", "config.toml"]
        if mode == "disabled":
            options.append("--no-otel")
        env = {
            "HOME": directory,
            "USER": "fixture",
            "PATH": os.defpath,
            "OPENAI_API_KEY": "offline-fixture",
            "OPENAI_BASE_URL": provider.base_url,
            "NO_PROXY": "127.0.0.1,localhost",
            "HTTPS_PROXY": "http://127.0.0.1:1",
            "HTTP_PROXY": "http://127.0.0.1:1",
            "NO_COLOR": "1",
            "OTEL_EXPORTER_OTLP_HEADERS": "x-fixture=dummy",
            "TOKIO_WORKER_THREADS": "1",
        }
        server.records.clear()
        if mode == "probe":
            env.pop("OPENAI_API_KEY")
            command = ["telemetry", "doctor", "--send-test"]
        elif mode in {"stream", "stream_failure"}:
            env["DIAPASON_TRUST_WORKSPACE"] = "full-auto"
            command = [
                "exec",
                "--json",
                "--events",
                "events.jsonl",
                "Give a short greeting to PROMPT_CANARY.",
            ]
        else:
            command = ["ask", "Reply briefly to PROMPT_CANARY."]
        result = subprocess.run(
            [
                binary,
                "--provider",
                "openai",
                "--model",
                "gpt-5.6-sol" if mode in {"stream", "stream_failure"} else "gpt-4",
                *options,
                *command,
            ],
            timeout=30,
            cwd=workspace,
            env=env,
            stdin=subprocess.DEVNULL,
            capture_output=True,
            check=False,
        )
        if mode in {"failed", "stream_failure"}:
            if (
                b"\x1b" in result.stderr
                or b"PROVIDER_ERROR_CANARY" not in result.stderr
            ):
                raise RuntimeError("expected a plain provider diagnostic on stderr")
            if mode == "failed" and result.stdout:
                raise RuntimeError("failed ask wrote output")
            if result.returncode == 0:
                raise RuntimeError("failed provider invocation unexpectedly succeeded")
        elif result.returncode or not result.stdout.strip():
            raise RuntimeError(f"invocation failed: {result.stderr[:500]!r}")
        routes = sorted(path for path, _ in server.records)
        expected = (
            ["/v1/metrics", "/v1/traces"] if mode in {"trusted", "failed"} else []
        )
        if mode == "probe":
            expected = ["/v1/logs", "/v1/metrics", "/v1/traces"]
            if json.loads(result.stdout)["export_health"] != "accepted" or any(
                b"diapason.telemetry.test" not in body for _, body in server.records
            ):
                raise RuntimeError("missing diagnostic record or acknowledgement")
        if mode in {"stream", "stream_failure"}:
            check_transcript(result.stdout, workspace, failed=mode == "stream_failure")
            if set(routes) != {"/v1/logs", "/v1/metrics", "/v1/traces"}:
                raise RuntimeError(f"missing stream signals: {routes!r}")
            records = dict(server.records)
            if mode == "stream" and (
                b"gen_ai.client.inference.time_to_first_chunk"
                not in records["/v1/metrics"]
            ):
                raise RuntimeError("missing first output measurement")
            for key in (b"diapason.provider.attempt", b"diapason.agent.attempt.id"):
                if records["/v1/traces"].count(key) != 1:
                    raise RuntimeError(f"missing or duplicate {key!r}")
        elif routes != expected:
            raise RuntimeError(f"{mode}: unexpected OTLP requests {routes!r}")
        if mode == "trusted":
            records = dict(server.records)
            if b"gen_ai.client.inference.duration" not in records["/v1/metrics"]:
                raise RuntimeError("missing logical inference histogram")
            if b"chat gpt-4" not in records["/v1/traces"]:
                raise RuntimeError("missing logical inference span")
            if records["/v1/traces"].count(b"diapason.provider.attempt") != 1:
                raise RuntimeError("expected one physical provider send")
        if mode in {"failed", "stream_failure"}:
            records = dict(server.records)
            metrics = records["/v1/metrics"]
            if (
                b"gen_ai.client.inference.usage.input_tokens" not in metrics
                or b"gen_ai.client.inference.usage.output_tokens" in metrics
                or b"gen_ai.client.inference.operation." in metrics
                or b"diapason.usage.unknown" not in metrics
                or b"partial" not in records["/v1/traces"]
            ):
                raise RuntimeError("missing or fabricated failed-attempt usage")
        if mode in {"stream", "trusted"}:
            measurements = dict(server.records)["/v1/metrics"]
            for direction in ("input", "output"):
                for kind in ("usage", "operation"):
                    instrument = f"gen_ai.client.inference.{kind}.{direction}_tokens"
                    if instrument.encode() not in measurements:
                        raise RuntimeError(f"missing {instrument} in {mode}")
        for _, body in server.records:
            if any(
                value in body
                for value in (
                    b"PROMPT_CANARY",
                    b"PROVIDER_ERROR_CANARY",
                    b"offline-fixture",
                    b"Hello. The task is complete.",
                    directory.encode(),
                )
            ):
                raise RuntimeError("content found in OTLP payload")
        print(f"{mode} passed ({len(routes)} requests)")


def verify_stream_usage(
    records: list[tuple[str, bytes]], *, failed: bool = False
) -> None:
    """Decode the fixed VidaiMock terminal usage and check operation totals."""
    from opentelemetry.proto.collector.metrics.v1.metrics_service_pb2 import (
        ExportMetricsServiceRequest,
    )

    batches = [
        ExportMetricsServiceRequest.FromString(body)
        for path, body in records
        if path == "/v1/metrics"
    ]
    metrics = [
        metric
        for resource in batches[-1].resource_metrics
        for scope in resource.scope_metrics
        for metric in scope.metrics
    ]
    if failed:
        (counter,) = [
            m for m in metrics if m.name == "gen_ai.client.inference.usage.input_tokens"
        ]
        (point,) = counter.sum.data_points
        if point.as_int != 100:
            raise RuntimeError("wrong failed-attempt token count")
        print("decoded failure passed (100 input, unknown output)")
        return
    for direction, expected in (("input", 15), ("output", 6)):
        prefix = "gen_ai.client.inference"
        (counter,) = [
            m for m in metrics if m.name == f"{prefix}.usage.{direction}_tokens"
        ]
        (histogram,) = [
            m for m in metrics if m.name == f"{prefix}.operation.{direction}_tokens"
        ]
        (total,) = counter.sum.data_points
        (operation,) = histogram.histogram.data_points
        if (
            total.as_int != expected
            or operation.sum != expected
            or operation.count != 1
        ):
            raise RuntimeError(f"incorrect {direction} token accounting")
        labels = {kv.key: kv.value.string_value for kv in total.attributes}
        if labels.get("gen_ai.token.modality") != "unknown":
            raise RuntimeError("unsupported modality inference")
    print("decoded stream passed (15 input, 6 output)")


def main():
    """Check export and veto behaviour against a local collector."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument(
        "--decode",
        action="store_true",
        help="verify protobuf usage via the script dependencies",
    )
    args = parser.parse_args()
    with (
        local_provider() as provider,
        ThreadingHTTPServer(("127.0.0.1", 0), Collector) as server,
    ):
        server.records = []
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            for mode in ("probe", "workspace", "disabled", "trusted"):
                trial(args.binary.resolve(strict=True), server, provider, mode)
            with local_provider(
                config_dir=Path(__file__).with_name("webmcp")
            ) as stream:
                trial(args.binary.resolve(strict=True), server, stream, "stream")
                if args.decode:
                    verify_stream_usage(server.records)
            with local_provider(
                config_dir=Path(__file__).with_name("failed")
            ) as failed:
                trial(
                    args.binary.resolve(strict=True), server, failed, "stream_failure"
                )
                if args.decode:
                    verify_stream_usage(server.records, failed=True)
                trial(args.binary.resolve(strict=True), server, failed, "failed")
                if args.decode:
                    verify_stream_usage(server.records, failed=True)
        finally:
            server.shutdown()
            thread.join(5)


if __name__ == "__main__":
    main()
