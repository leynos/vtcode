"""Offline inference fixture for ACP replay and allocator controls."""

from __future__ import annotations

import contextlib
import http.client
import json
import os
import shutil
import socket
import subprocess
import tempfile
import time
from collections.abc import Iterator
from dataclasses import dataclass
from pathlib import Path


@dataclass(frozen=True)
class Provider:
    """Loopback-only test provider. Bypass HTTP proxies even for health probes."""

    port: int

    @property
    def base_url(self) -> str:
        """Return the loopback API root used by the isolated agent."""
        return f"http://127.0.0.1:{self.port}/v1"

    @contextlib.contextmanager
    def request(
        self, body: dict | None = None, **headers: str
    ) -> Iterator[http.client.HTTPResponse]:
        """Close the HTTP connection even when a streaming assertion fails."""
        connection = http.client.HTTPConnection("127.0.0.1", self.port, timeout=5)
        try:
            if body is None:
                connection.request("GET", "/health")
            else:
                connection.request(
                    "POST",
                    "/v1/chat/completions",
                    json.dumps({"model": "gpt-4", **body}),
                    {"Content-Type": "application/json", **headers},
                )
            with connection.getresponse() as response:
                if response.status != 200:
                    raise RuntimeError(f"VidaiMock returned HTTP {response.status}")
                yield response
        finally:
            connection.close()


@contextlib.contextmanager
def local_provider(*, config_dir: Path | None = None) -> Iterator[Provider]:
    """Start an isolated VidaiMock 0.4.0 process and always reap it."""
    binary = shutil.which("vidaimock")
    if binary is None:
        raise RuntimeError("Install VidaiMock 0.4.0 for offline replay")
    binary = str(Path(binary).resolve())
    version = subprocess.check_output([binary, "--version"], timeout=5, text=True)
    if version.strip() != "vidaimock 0.4.0":
        raise RuntimeError(f"Unexpected VidaiMock version: {version.strip()}")

    with socket.socket() as reservation:
        reservation.bind(("127.0.0.1", 0))
        provider = Provider(reservation.getsockname()[1])
    with tempfile.TemporaryDirectory() as directory:
        process = subprocess.Popen(
            [
                binary,
                *(
                    ["--isolated", "--config-dir", str(config_dir.resolve(strict=True))]
                    if config_dir
                    else []
                ),
                "--host",
                "127.0.0.1",
                "--port",
                str(provider.port),
                "--workers",
                "1",
                "--latency",
                "0",
            ],
            cwd=directory,
            env={"HOME": directory, "PATH": os.defpath},
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        try:
            deadline = time.monotonic() + 10
            while process.poll() is None and time.monotonic() < deadline:
                try:
                    with provider.request() as response:
                        if (
                            json.load(response).get("status") == "ok"
                            and process.poll() is None
                        ):
                            break
                except ConnectionRefusedError:
                    time.sleep(0.025)
            else:
                raise RuntimeError("VidaiMock did not become ready")
            yield provider
        finally:
            process.terminate()
            try:
                process.wait(timeout=3)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait()
