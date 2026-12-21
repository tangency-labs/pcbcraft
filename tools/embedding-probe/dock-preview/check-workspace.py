"""Verify the native workspace through the SolidCraft and PCBcraft local control endpoints."""
import json
import os
from pathlib import Path
import socket
import sys
import time

preview = Path(__file__).resolve().parent
diagnostics = preview / "diagnostics"
host_token = Path(os.environ.get("ELECTRONICS_TEST_TOKEN_FILE", diagnostics / "host-token")).read_text().strip()
host_port = int(os.environ.get("ELECTRONICS_TEST_PORT", "47864"))
guest_file = Path(os.environ.get("PCBCRAFT_EMBED_GUEST_CONNECTION", diagnostics / "workspace-guest.json"))


def call(port, token, method, params):
    request = {"id": 1, "method": method, "params": params, "token": token}
    with socket.create_connection(("127.0.0.1", port), timeout=2) as stream:
        stream.settimeout(3)
        stream.sendall((json.dumps(request) + "\n").encode())
        reply = json.loads(stream.makefile("rb").readline(24 * 1024 * 1024))
        if reply.get("ok") is False or "error" in reply:
            raise RuntimeError(reply.get("error", reply))
        return reply.get("result", reply)


def host(method, params=None):
    return call(host_port, host_token, method, params or {})


def guest(method, params=None):
    connection = json.loads(guest_file.read_text())
    return call(connection["port"], connection["token"], method, params or {})


def command(name, params=None):
    return host("engine.execute", {"command": name, "params": params or {}})


def wait(probe, name, timeout=10):
    deadline = time.monotonic() + timeout
    error = None
    while time.monotonic() < deadline:
        try:
            if result := probe():
                return result
        except (OSError, RuntimeError, json.JSONDecodeError) as problem:
            error = problem
        time.sleep(.15)
    raise RuntimeError(f"Timed out waiting for {name}: {error}")


def handle(name):
    result = host("ui.handles", {"prefix": name})
    rows = result["handles"] if isinstance(result, dict) else result
    return next((item for item in rows if item["name"] == name), None)


def click(name, button="left"):
    item = wait(lambda: handle(name), name)
    host("ui.click", {"x": item["x"], "y": item["y"], "button": button})
