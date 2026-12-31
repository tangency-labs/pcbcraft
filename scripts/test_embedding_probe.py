"""Failure-path checks for the isolated embedding runner; no GPU required."""

import importlib.util
from contextlib import redirect_stdout
import io
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock


SPEC = importlib.util.spec_from_file_location("embedding_probe", Path(__file__).with_name("embedding-probe.py"))
probe = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(probe)


def guest_script(marker):
    """Publish a complete PID only after the guest has installed its signal handler."""
    return (
        "import os,pathlib,signal,time; signal.signal(signal.SIGTERM, signal.SIG_IGN); "
        f"marker=pathlib.Path({str(marker)!r}); "
        "pending=marker.with_suffix('.tmp'); pending.write_text(str(os.getpid())); "
        "pending.replace(marker); time.sleep(30)"
    )


class ProbeTests(unittest.TestCase):
    def test_failed_and_timed_out_gpu_tests_print_retained_diagnostics(self):
        failures = [
            subprocess.CalledProcessError(7, ["cargo"], output="GPU assertion\n", stderr="driver diagnostic\n"),
            subprocess.TimeoutExpired(["cargo"], 120, output=b"GPU assertion\n", stderr=b"driver diagnostic\n"),
        ]
        for failure in failures:
            output = io.StringIO()
            with mock.patch.object(probe, "run", side_effect=failure), redirect_stdout(output):
                with self.assertRaises(type(failure)) as raised:
                    probe.gpu_tests(Path.cwd())
            self.assertIs(raised.exception, failure)
            self.assertIn("GPU assertion", output.getvalue())
            self.assertIn("driver diagnostic", output.getvalue())

    def test_no_adapter_and_partially_skipped_suites_are_not_qualified(self):
        for output in ["test result: ok. 10 passed", "host GPU: hardware\nskipped: no Vulkan adapter"]:
            with self.assertRaisesRegex(RuntimeError, "not a qualified run"):
                probe.require_gpu_run(output)
        probe.require_gpu_run("host GPU: hardware\ntest result: ok. 10 passed")

    def test_existing_output_is_never_modified(self):
        with tempfile.TemporaryDirectory() as directory:
            output = Path(directory)
            sentinel = output / "unique.txt"
            sentinel.write_text("preserve me")
            with self.assertRaisesRegex(ValueError, "already exists"):
                probe.prepare(output, output)
            self.assertEqual(sentinel.read_text(), "preserve me")
            self.assertEqual(list(output.iterdir()), [sentinel])

    def test_command_failure_retains_exit_status_and_output(self):
        with self.assertRaises(subprocess.CalledProcessError) as failure:
            probe.run([sys.executable, "-c", "print('diagnostic'); raise SystemExit(7)"], Path.cwd(), capture_output=True, text=True)
        self.assertEqual(failure.exception.returncode, 7)
        self.assertIn("diagnostic", failure.exception.output)

    @unittest.skipUnless(sys.platform == "linux", "this process-group assertion uses Linux /proc")
    @unittest.skipUnless(os.name == "posix", "process-group cleanup is POSIX")
    def test_normal_host_exit_does_not_leave_its_guest_running(self):
        with tempfile.TemporaryDirectory() as directory:
            marker = Path(directory) / "normal-guest.pid"
            descendant = guest_script(marker)
            parent = (
                "import pathlib,subprocess,sys,time; "
                f"subprocess.Popen([sys.executable,'-c',{descendant!r}]); "
                f"marker=pathlib.Path({str(marker)!r}); "
                "deadline=time.monotonic()+5; "
                "exec('while not marker.exists():\\n if time.monotonic()>deadline: raise RuntimeError(\"guest did not start\")\\n time.sleep(.01)')"
            )
            probe.run([sys.executable, "-c", parent], Path(directory), timeout=10)
            pid = int(marker.read_text())
            deadline = time.monotonic() + 3
            while True:
                try:
                    status = Path(f"/proc/{pid}/status").read_text()
                except FileNotFoundError:
                    break
                if "State:\tZ" in status:
                    break
                self.assertLess(time.monotonic(), deadline, "guest survived normal host exit")
                time.sleep(.01)

    @unittest.skipUnless(sys.platform == "linux", "this process-group assertion uses Linux /proc")
    def test_timeout_stops_term_ignoring_descendant_and_preserves_peer(self):
        with tempfile.TemporaryDirectory() as directory:
            marker = Path(directory) / "guest.pid"
            parent_ready = Path(directory) / "parent.ready"
            descendant = guest_script(marker)
            parent = (
                "import pathlib,subprocess,sys,time; "
                f"p=subprocess.Popen([sys.executable,'-c',{descendant!r}]); "
                f"pathlib.Path({str(parent_ready)!r}).write_text('ready'); time.sleep(30)"
            )
            original_popen = subprocess.Popen

            def launch_ready(*args, **kwargs):
                child = original_popen(*args, **kwargs)
                deadline = time.monotonic() + 5
                try:
                    while not (marker.exists() and parent_ready.exists()):
                        if child.poll() is not None or time.monotonic() >= deadline:
                            self.fail("cleanup fixture did not become ready within its startup deadline")
                        time.sleep(0.01)
                    return child
                except BaseException:
                    try:
                        os.killpg(child.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                    child.wait(timeout=3)
                    raise

            peer = subprocess.Popen([sys.executable, "-c", "import time; time.sleep(30)"], start_new_session=True)
            try:
                # run's short communicate deadline starts only after Popen
                # returns a fixture whose parent and signal handler are ready.
                with mock.patch.object(probe.subprocess, "Popen", side_effect=launch_ready):
                    with self.assertRaises(subprocess.TimeoutExpired):
                        probe.run([sys.executable, "-c", parent], Path(directory), timeout=0.1)
                self.assertIsNone(peer.poll())
                pid = int(marker.read_text())
                status = Path(f"/proc/{pid}/status")
                # A just-killed orphan may await init's reaping; it must no
                # longer be a running process or retain the guest's resources.
                deadline = time.monotonic() + 1
                while True:
                    try:
                        state = status.read_text()
                    except FileNotFoundError:
                        break
                    if "\nState:\tZ" in state:
                        break
                    if time.monotonic() >= deadline:
                        self.fail("timed-out descendant is still running")
                    time.sleep(0.01)
            finally:
                peer.terminate()
                peer.wait(timeout=3)


if __name__ == "__main__":
    unittest.main()
