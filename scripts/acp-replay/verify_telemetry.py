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
        if mode == "stream":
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
        elif mode == "stream":
            env["DIAPASON_TRUST_WORKSPACE"] = "full-auto"
            command = ["exec", "--json", "Give a short greeting to PROMPT_CANARY."]
        else:
            command = ["ask", "Reply briefly to PROMPT_CANARY."]
        result = subprocess.run(
            [
                binary,
                "--provider",
                "openai",
                "--model",
                "gpt-5.6-sol" if mode == "stream" else "gpt-4",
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
        if result.returncode or not result.stdout.strip():
            raise RuntimeError(f"invocation failed: {result.stderr[:500]!r}")
        routes = sorted(path for path, _ in server.records)
        expected = ["/v1/metrics", "/v1/traces"] if mode == "trusted" else []
        if mode == "probe":
            expected = ["/v1/logs", "/v1/metrics", "/v1/traces"]
            if json.loads(result.stdout)["export_health"] != "accepted" or any(
                b"diapason.telemetry.test" not in body for _, body in server.records
            ):
                raise RuntimeError("missing diagnostic record or acknowledgement")
        if mode == "stream":
            events = [json.loads(line) for line in result.stdout.splitlines()]
            if not any(event.get("type") == "turn.completed" for event in events):
                raise RuntimeError("no completed stream")
            if set(routes) != {"/v1/logs", "/v1/metrics", "/v1/traces"}:
                raise RuntimeError(f"missing stream signals: {routes!r}")
            records = dict(server.records)
            if (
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
        for _, body in server.records:
            if any(
                value in body
                for value in (
                    b"PROMPT_CANARY",
                    b"offline-fixture",
                    b"Hello. The task is complete.",
                    directory.encode(),
                )
            ):
                raise RuntimeError("content found in OTLP payload")
        print(f"{mode} passed ({len(routes)} requests)")


def main():
    """Check export and veto behaviour against a local collector."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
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
        finally:
            server.shutdown()
            thread.join(5)


if __name__ == "__main__":
    main()
