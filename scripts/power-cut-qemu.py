#!/usr/bin/env python3
"""Opt-in PCBCraft guest power-cut experiment. Never run in routine checks."""

import argparse
import base64
import contextlib
import json
from pathlib import Path
import secrets
import socket
import subprocess
import tempfile
import time


MARKER = "/run/pcbcraft-power-cut-ready"
PHASES = {
    "folder": ("staged", "journal", "completed"),
    "snapshot": ("before-pc", "after-pc", "before-journal", "after-journal"),
}


class AgentError(RuntimeError):
    """A guest-agent command returned an error response."""


class Guest:
    """Only the QEMU process launched by this harness; no external VM IDs or disks."""

    def __init__(self, process, endpoint):
        self.process = process
        self.endpoint = endpoint

    @staticmethod
    def _sync(conn):
        """Discard stale bytes up to this connection's delimited guest-agent echo."""
        token = secrets.randbits(63)  # QGA uses a signed 64-bit integer.
        sync = {"execute": "guest-sync-delimited", "arguments": {"id": token}}
        conn.sendall(b"\xff" + json.dumps(sync).encode() + b"\n")
        deadline = time.monotonic() + 5
        pending = bytearray()
        budget = 1 << 20
        while budget:
            remaining = deadline - time.monotonic()
            if remaining <= 0:
                raise TimeoutError("Guest agent synchronization timed out")
            conn.settimeout(remaining)
            chunk = conn.recv(min(budget, 8192))
            if not chunk:
                raise ConnectionError("Guest agent disconnected during synchronization")
            budget -= len(chunk)
            pending.extend(chunk)
            if b"\n" not in chunk:
                continue
            lines = pending.split(b"\n")
            pending = lines.pop()
            for line in lines:
                # A sentinel resets the parser even in the middle of a partial reply.
                _, sentinel, payload = line.rpartition(b"\xff")
                if not sentinel:
                    continue
                try:
                    reply = json.loads(payload)
                except ValueError:
                    continue
                if isinstance(reply, dict) and type(reply.get("return")) is int and reply["return"] == token:
                    return
        raise ValueError("Guest agent synchronization exceeded the response limit")

    def request(self, command, **arguments):
        """Send one synchronous, bounded local guest-agent request."""
        if self.process.poll() is not None:
            raise RuntimeError(f"QEMU exited unexpectedly ({self.process.returncode})")
        with socket.socket(socket.AF_UNIX) as conn:
            conn.settimeout(5)
            conn.connect(str(self.endpoint))
            self._sync(conn)
            conn.settimeout(5)
            request = json.dumps({"execute": command, "arguments": arguments}).encode() + b"\n"
            conn.sendall(request)
            with conn.makefile("rb") as reader:
                line = reader.readline(1 << 20)
            result = json.loads(line)
        if "error" in result:
            raise AgentError(f"{command}: {result['error']}")
        return result["return"]

    def booted(self):
        """Wait only for the disposable guest to boot, never for an arbitrary endpoint."""
        deadline = time.monotonic() + 120
        while time.monotonic() < deadline:
            try:
                self.request("guest-ping")
                return
            except (OSError, AgentError, ValueError):
                time.sleep(0.25)
        raise RuntimeError("Guest agent did not become ready")

    def start(self, path, args, env):
        """Run a known guest executable without passing arguments through a shell."""
        return self.request("guest-exec", path=path, arg=args, env=env, **{"capture-output": True})["pid"]

    def status(self, pid):
        return self.request("guest-exec-status", pid=pid)

    @staticmethod
    def output(result):
        return "\n".join(base64.b64decode(result.get(key, "")).decode(errors="replace") for key in ("out-data", "err-data"))

    def complete(self, pid, *, fixture=False):
        """Require seed, flush or verification to exit successfully within a fixed budget."""
        deadline = time.monotonic() + 60
        while time.monotonic() < deadline:
            status = self.status(pid)
            if status["exited"]:
                output = self.output(status)
                if status.get("exitcode") != 0:
                    raise RuntimeError(f"Guest program failed: {output}")
                if fixture and "test result: ok. 1 passed;" not in output:
                    raise RuntimeError(f"The exact ignored fixture did not run: {output}")
                return
            time.sleep(0.10)
        raise RuntimeError("Guest program did not finish")

    def wait_for_cut(self, pid, phase):
        """Do not cut a boot or failed save. Require the exact marker from this guest run."""
        deadline = time.monotonic() + 40
        while time.monotonic() < deadline:
            status = self.status(pid)
            if status["exited"]:
                raise RuntimeError(f"Writer exited before its cut: {self.output(status)}")
            try:
                handle = self.request("guest-file-open", path=MARKER, mode="r")
            except AgentError:
                time.sleep(0.10)
                continue
            try:
                data = self.request("guest-file-read", handle=handle, count=256)
            finally:
                self.request("guest-file-close", handle=handle)
            if base64.b64decode(data.get("buf-b64", "")) == phase.encode():
                status = self.status(pid)
                if status["exited"]:
                    raise RuntimeError(f"Writer exited before its cut: {self.output(status)}")
                return
            time.sleep(0.10)
        raise RuntimeError(f"Guest never reached exact checkpoint {phase}")

    def cut(self):
        """Force-stop only the child process whose creation this driver supervised."""
        if self.process.poll() is not None:
            raise RuntimeError("Guest already stopped before the power cut")
        self.process.kill()
        self.process.wait(timeout=10)


@contextlib.contextmanager
def launch(overlay, endpoint):
    """Launch an isolated guest with one disposable writable overlay and no network."""
    endpoint.unlink(missing_ok=True)
    block = json.dumps({
        "driver": "qcow2", "node-name": "guest-disk",
        "file": {"driver": "file", "filename": str(overlay)},
    })
    command = [
        "qemu-system-x86_64", "-machine", "q35", "-m", "1024", "-smp", "1",
        "-display", "none", "-monitor", "none", "-serial", "none", "-nic", "none", "-no-reboot",
        "-blockdev", block, "-device", "virtio-blk-pci,drive=guest-disk",
        "-device", "virtio-serial-pci", "-chardev", f"socket,path={endpoint},server=on,wait=off,id=guest-agent",
        "-device", "virtserialport,chardev=guest-agent,name=org.qemu.guest_agent.0",
    ]
    with subprocess.Popen(command, stdin=subprocess.DEVNULL) as process:
        guest = Guest(process, endpoint)
        try:
            guest.booted()
            yield guest
        finally:
            if process.poll() is None:
                process.terminate()
                try:
                    process.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait(timeout=10)


def invoke(guest, binary, action, mode, phase):
    """Select only the ignored guest fixture in the preinstalled Rust test binary."""
    env = [
        "PCBCRAFT_POWER_CUT_GUEST=disposable-qemu-guest", f"PCBCRAFT_POWER_CUT_ACTION={action}",
        f"PCBCRAFT_POWER_CUT_MODE={mode}", f"PCBCRAFT_POWER_CUT_PHASE={phase}",
    ]
    return guest.start(binary, ["--ignored", "--exact", "power_cut_guest::power_cut_fixture"], env)


def run_cut(image, binary, mode, phase):
    """Seed and cut a fresh overlay, then reopen the very same disk in a new guest process."""
    with tempfile.TemporaryDirectory(prefix="pcbcraft-power-cut-", dir=Path.cwd()) as directory:
        root = Path(directory)
        overlay, endpoint = root / "guest.qcow2", root / "ga.sock"
        if len(str(endpoint).encode()) > 100 or "," in str(endpoint):
            raise ValueError("Run from a short directory path without commas (QEMU socket limit)")
        subprocess.run(["qemu-img", "create", "-f", "qcow2", "-F", "qcow2", "-b", str(image), str(overlay)], check=True, timeout=30)
        with launch(overlay, endpoint) as guest:
            guest.complete(invoke(guest, binary, "seed", mode, phase), fixture=True)
            guest.complete(guest.start("/usr/bin/sync", [], []))
            writer = invoke(guest, binary, "cut", mode, phase)
            guest.wait_for_cut(writer, phase)
            guest.cut()
        with launch(overlay, endpoint) as guest:
            guest.complete(invoke(guest, binary, "verify", mode, phase), fixture=True)
    print(f"Verified recovery after guest cut: {mode}/{phase}")


def main():
    """Require explicit opt-in and an offline guest disk, then run the bounded matrix once."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--disposable-guest", action="store_true", help="confirm the input is an offline synthetic test image")
    parser.add_argument("--guest-image", required=True, type=Path)
    parser.add_argument("--guest-test", default="/usr/local/bin/pcbcraft-storage-tests")
    parser.add_argument("--mode", choices=PHASES)
    args = parser.parse_args()
    if not args.disposable_guest:
        parser.error("explicit --disposable-guest is required")
    image = args.guest_image.resolve(strict=True)
    if not image.is_file():
        parser.error("--guest-image must name a local regular qcow2 image")
    for mode in (args.mode,) if args.mode else PHASES:
        for phase in PHASES[mode]:
            run_cut(image, args.guest_test, mode, phase)


if __name__ == "__main__":
    main()
