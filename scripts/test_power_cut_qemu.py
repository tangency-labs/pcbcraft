"""Exercise the host driver's cut authorization and cleanup without a VM."""

import base64
import contextlib
import importlib.util
import io
import json
from pathlib import Path
import sys
import unittest
from unittest.mock import MagicMock, Mock, call, patch, sentinel


spec = importlib.util.spec_from_file_location("power_cut_qemu", Path(__file__).with_name("power-cut-qemu.py"))
driver = importlib.util.module_from_spec(spec)
spec.loader.exec_module(driver)


def guest_sockets(*connections):
    """Keep the Unix socket family and constructor local to the driver, even on Windows."""
    sockets = [contextlib.nullcontext(conn) for conn in connections]
    return patch.object(driver, "socket", AF_UNIX=sentinel.AF_UNIX, socket=Mock(side_effect=sockets))


class PowerCutDriverTests(unittest.TestCase):
    def test_ping_timeout_resynchronizes_before_retry_and_exec(self):
        guest = driver.Guest(Mock(**{"poll.return_value": None}), Path("unused.sock"))
        first, retry, execute = (MagicMock() for _ in range(3))
        first.recv.return_value = b'\xff{"return": 11}\n'
        first.makefile.return_value.__enter__.return_value.readline.side_effect = TimeoutError()
        retry.recv.side_effect = [
            b'{"return": {}}\n\xff{"return": 11}\n\xffinvalid\n',
            b'\xff{"partial":\xff', b'{"ret', b'urn": 22}\r\n',
        ]
        retry.makefile.return_value = io.BytesIO(b'{"return": {}}\n')
        execute.recv.side_effect = [b'{"return": {}}\n', b'\xff{"return": 33}\n']
        execute.makefile.return_value = io.BytesIO(b'{"return": {"pid": 42}}\n')
        with (
            guest_sockets(first, retry, execute) as transport,
            patch.object(driver.secrets, "randbits", side_effect=[11, 22, 33]),
            patch.object(driver.time, "sleep"),
        ):
            guest.booted()
            self.assertEqual(guest.start("test-binary", [], []), 42)
        self.assertEqual(transport.socket.call_args_list, [call(sentinel.AF_UNIX)] * 3)
        for conn, token, command in [(first, 11, "guest-ping"), (retry, 22, "guest-ping"), (execute, 33, "guest-exec")]:
            sync, request = (entry.args[0] for entry in conn.sendall.call_args_list)
            self.assertTrue(sync.startswith(b"\xff") and sync.endswith(b"\n"))
            self.assertEqual(json.loads(sync[1:]), {"execute": "guest-sync-delimited", "arguments": {"id": token}})
            self.assertEqual(json.loads(request)["execute"], command)
        self.assertEqual(retry.recv.call_count, 4)
        self.assertEqual(execute.recv.call_count, 2)

    def test_no_command_before_matching_delimited_integer(self):
        guest = driver.Guest(Mock(**{"poll.return_value": None}), Path("unused.sock"))
        for failure in (b"", TimeoutError()):
            with self.subTest(failure=failure):
                conn = MagicMock()
                conn.recv.side_effect = [b'{"return": 1}\n\xff{"return": true}\n\xff{"return": 2}\n', failure]
                with (
                    guest_sockets(conn),
                    patch.object(driver.secrets, "randbits", return_value=1),
                    self.assertRaises(OSError),
                ):
                    guest.start("test-binary", [], [])
                conn.sendall.assert_called_once()
                conn.makefile.assert_not_called()

    def test_matching_marker_authorizes_cut_and_reopens_same_overlay(self):
        writer = driver.Guest(Mock(**{"poll.return_value": None}), Path("unused.sock"))
        writer.status = Mock(return_value={"exited": False})
        writer.request = Mock(side_effect=[12, {"buf-b64": base64.b64encode(b"journal")}, {}])
        writer.start = Mock(return_value=20)
        writer.complete = Mock()
        reader = Mock()
        overlay_paths = []

        @contextlib.contextmanager
        def launch(overlay, _endpoint):
            overlay_paths.append(overlay)
            yield writer if len(overlay_paths) == 1 else reader

        scratch = MagicMock()
        scratch.__enter__.return_value = "fake-guest-dir"
        with (
            patch.object(driver, "launch", launch),
            patch.object(driver.tempfile, "TemporaryDirectory", return_value=scratch),
            patch.object(driver.subprocess, "run"),
            contextlib.redirect_stdout(io.StringIO()),
        ):
            driver.run_cut(Path("offline.qcow2"), "test-binary", "folder", "journal")
        self.assertEqual(overlay_paths, [Path("fake-guest-dir/guest.qcow2")] * 2)
        scratch.__exit__.assert_called_once_with(None, None, None)
        self.assertEqual(writer.status.call_args_list, [call(20), call(20)])
        writer.request.assert_has_calls([
            call("guest-file-open", path=driver.MARKER, mode="r"),
            call("guest-file-read", handle=12, count=256),
            call("guest-file-close", handle=12),
        ])
        writer.process.kill.assert_called_once_with()
        self.assertIn("PCBCRAFT_POWER_CUT_ACTION=verify", reader.start.call_args.args[2])
        self.assertIn("PCBCRAFT_POWER_CUT_PHASE=journal", reader.start.call_args.args[2])
        reader.complete.assert_called_once_with(reader.start.return_value, fixture=True)

    def test_wrong_or_missing_marker_or_exited_writer_refuses_cut_and_only_cleans_up_child(self):
        alive, exited = {"exited": False}, {"exited": True, "exitcode": 1}
        checkpoint = {"buf-b64": base64.b64encode(b"journal")}
        for name, replies, statuses, error in [
            ("wrong", [10, {"buf-b64": base64.b64encode(b"staged")}, {}], [alive], "never reached"),
            ("missing", [driver.AgentError("no marker")], [alive], "never reached"),
            ("exited", [], [exited], "exited before its cut"),
            ("exited with marker", [10, checkpoint, {}], [alive, exited], "exited before its cut"),
        ]:
            with self.subTest(name=name):
                child = Mock(**{"poll.return_value": None})
                proc_scope = MagicMock()
                proc_scope.__enter__.return_value = child
                with (
                    patch.object(driver.tempfile, "TemporaryDirectory", return_value=contextlib.nullcontext("fake-guest-dir")),
                    patch.object(driver.Path, "unlink", autospec=True) as remove_endpoint,
                    patch.object(driver.subprocess, "Popen", return_value=proc_scope) as launched,
                    patch.object(driver.subprocess, "run"),
                    patch.object(driver.Guest, "booted"),
                    patch.object(driver.Guest, "start", return_value=20) as start,
                    patch.object(driver.Guest, "complete"),
                    patch.object(driver.Guest, "status", side_effect=statuses),
                    patch.object(driver.Guest, "request", side_effect=replies),
                    patch.object(driver.time, "monotonic", side_effect=[0, 1, 41]),
                    patch.object(driver.time, "sleep"),
                ):
                    with self.assertRaisesRegex(RuntimeError, error):
                        driver.run_cut(Path("offline.qcow2"), "test-binary", "folder", "journal")
                remove_endpoint.assert_called_once_with(Path("fake-guest-dir/ga.sock"), missing_ok=True)
                launched.assert_called_once()
                child.terminate.assert_called_once_with()
                child.wait.assert_called_once_with(timeout=10)
                child.kill.assert_not_called()
                self.assertEqual(start.call_count, 3, "seed, flush and writer only; no verify")

    def test_zero_tests_is_not_successful_guest_verification(self):
        guest = driver.Guest(Mock(), Path("unused.sock"))
        out = base64.b64encode(b"test result: ok. 0 passed; 0 failed;")
        guest.status = Mock(return_value={"exited": True, "exitcode": 0, "out-data": out})
        with self.assertRaisesRegex(RuntimeError, "exact ignored fixture did not run"):
            guest.complete(20, fixture=True)

    def test_explicit_opt_in_is_required_before_starting_any_case(self):
        with (
            patch.object(sys, "argv", ["driver", "--guest-image", "offline.qcow2"]),
            patch.object(driver, "run_cut") as run,
            contextlib.redirect_stderr(io.StringIO()) as stderr,
            self.assertRaises(SystemExit) as stopped,
        ):
            driver.main()
        self.assertEqual(stopped.exception.code, 2)
        self.assertIn("explicit --disposable-guest is required", stderr.getvalue())
        run.assert_not_called()
