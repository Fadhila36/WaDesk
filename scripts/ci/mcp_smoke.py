#!/usr/bin/env python3
"""Start an installed headless WaDesk server, check `initialize`, and stop it.

Uses an empty HOME, talks only to 127.0.0.1, and never prints the token.
"""

from __future__ import annotations

import argparse
import json
import os
import signal
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request
from pathlib import Path
from urllib.parse import urlsplit

START_SECONDS = 30
STOP_SECONDS = 10


def post(url: str, token: str | None) -> tuple[int, bytes]:
    body = {
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": "2024-11-05",
            "capabilities": {},
            "clientInfo": {"name": "wadesk-ci", "version": "1"},
        },
    }
    headers = {"Content-Type": "application/json"}
    if token:
        headers["Authorization"] = f"Bearer {token}"
    request = urllib.request.Request(url, json.dumps(body).encode(), headers)
    # No proxy: the request must stay on this machine.
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    try:
        with opener.open(request, timeout=10) as response:
            return response.status, response.read()
    except urllib.error.HTTPError as error:
        return error.code, error.read()


def wait_for_discovery(path: Path, server: subprocess.Popen) -> dict:
    deadline = time.monotonic() + START_SECONDS
    while time.monotonic() < deadline:
        if server.poll() is not None:
            raise SystemExit(f"ERROR: the server exited with code {server.returncode}")
        try:
            return json.loads(path.read_text("utf-8"))
        except (FileNotFoundError, json.JSONDecodeError):
            time.sleep(0.2)
    raise SystemExit(f"ERROR: no mcp.json after {START_SECONDS} seconds")


def check(endpoint: dict, version: str) -> None:
    url, token = endpoint["url"], endpoint["token"]
    if urlsplit(url).hostname != "127.0.0.1":
        raise SystemExit("ERROR: the server does not listen on 127.0.0.1")
    status, _ = post(url, None)
    if status != 401:
        raise SystemExit(f"ERROR: a request without a token returned {status}, expected 401")
    status, body = post(url, token)
    if status != 200:
        raise SystemExit(f"ERROR: initialize returned HTTP {status}")
    reply = json.loads(body)
    server = reply.get("result", {}).get("serverInfo", {})
    if reply.get("id") != 1 or server != {"name": "wadesk", "version": version}:
        raise SystemExit(f"ERROR: expected wadesk {version}, initialize returned {server}")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--binary", type=Path, required=True)
    parser.add_argument("--version", required=True)
    args = parser.parse_args()

    with tempfile.TemporaryDirectory() as home, tempfile.TemporaryFile() as log:
        env = {key: value for key, value in os.environ.items() if key != "APPDATA"}
        env["HOME"] = home
        server = subprocess.Popen(
            [args.binary.resolve()], cwd=home, env=env, stdout=log, stderr=subprocess.STDOUT
        )
        token = ""
        try:
            endpoint = wait_for_discovery(Path(home, ".config", "WaDesk", "mcp.json"), server)
            token = endpoint["token"]
            check(endpoint, args.version)
            server.send_signal(signal.SIGINT)
            try:
                code = server.wait(STOP_SECONDS)
            except subprocess.TimeoutExpired:
                raise SystemExit("ERROR: the server did not stop after Ctrl+C") from None
            if code:
                raise SystemExit(f"ERROR: the server stopped with code {code}")
        finally:
            if server.poll() is None:
                server.kill()
                server.wait()
            log.seek(0)
            output = log.read().decode("utf-8", "replace")
            print(output.replace(token, "[token]") if token else "(server output withheld: token unknown)")
        if token in output:
            raise SystemExit("ERROR: the server printed its token")
    print(f"MCP initialize answered by WaDesk {args.version}; server stopped cleanly.")


if __name__ == "__main__":
    main()
