"""Launch a disposable Sensor node session using matching Linux desktop builds."""
import argparse
import os
from pathlib import Path
import runpy
import secrets
import shutil
import signal
import socket
import subprocess
import sys
import tempfile
import time
import json

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
TOOLS = HERE / "craftx-guest"


def prepare(folder, env):
    """Build the sample assembly through the same bridge the relay uses for updates."""
    source = ROOT / "examples/sensor-node.pc"
    exact = folder / "exact-input.pc"
    shutil.copyfile(source, exact)
    exchange = folder / "board.craftx"
    bridge = runpy.run_path(str(ROOT / "scripts/parametric-outline-bridge.py"))
    assembly = runpy.run_path(str(TOOLS / "fast-assembly.py"))
    from types import SimpleNamespace
    bridge = SimpleNamespace(**bridge)
    bridge.publish(exact, exchange, TOOLS / "snapshot-tool", TOOLS / "solidcraft-cli", TOOLS / "visual-tool")
    _, parts = bridge.read_exchange(exchange)
    occurrences = assembly["prepare"](bridge, folder, parts, TOOLS / "solidcraft-cli")
    (folder / "placement-occurrences.json").write_text(json.dumps(occurrences) + "\n")
    (folder / "placement-status").write_text("current")
    env.update(PCBCRAFT_CRAFTX_PROOF=str(folder), PCBCRAFT_CRAFTX_SNAPSHOT=str(folder / "live.pc"),
               PCBCRAFT_CRAFTX_SOURCE=str(source))


def launch(folder, bins, check):
    """Confine the host, guest and private control files to this run."""
    token = secrets.token_hex(32)
    with tempfile.TemporaryDirectory(dir=folder) as private:
        connection = Path(private)
        (connection / "token").write_text(token)
        with socket.socket() as probe:
            probe.bind(("127.0.0.1", 0))
            port = probe.getsockname()[1]
        env = dict(os.environ, SOLIDCRAFT_CONTROL_TOKEN=token, ELECTRONICS_TEST_TOKEN_FILE=str(connection / "token"),
                   ELECTRONICS_TEST_PORT=str(port), PCBCRAFT_EMBED_GUEST_CONNECTION=str(connection / "guest.json"),
                   SOLIDCRAFT_SETTINGS_DIR=str(connection / "settings"), SOLIDCRAFT_RECOVERY_DIR=str(folder / "recovery"),
                   SOLIDCRAFT_PCBCRAFT_PREVIEW=str(bins / "pcbcraft-dock-guest"), SOLIDCRAFT_WINDOW_RUNNER="eframe",
                   SOLIDCRAFT_PCBCRAFT_DIMENSIONS="1", PCBCRAFT_DOCK_PREVIEW="1",
                   SOLIDCRAFT_WATCHDOG="0", WGPU_BACKEND="vulkan")
        (connection / "settings").mkdir()
        env.pop("WAYLAND_DISPLAY", None)
        env.pop("WAYLAND_SOCKET", None)
        env.pop("PCBCRAFT_PREVIEW_OPEN_COPY", None)
        prepare(folder, env)
        args = [bins / "solidcraft", "--new-instance", "--read-only", "--control", str(port), folder / "assembly.sc"]
        with (folder / "host.log").open("w") as log:
            host = subprocess.Popen(args, env=env, stdout=log, stderr=subprocess.STDOUT, start_new_session=True)
            try:
                for _ in range(150):
                    if host.poll() is not None:
                        raise RuntimeError("SolidCraft exited during startup. See host.log.")
                    try:
                        with socket.create_connection(("127.0.0.1", port), timeout=.2):
                            break
                    except OSError:
                        time.sleep(.2)
                else:
                    raise TimeoutError("SolidCraft did not start. See host.log.")
                env["PCBCRAFT_PREVIEW_HOST_PID"] = str(host.pid)
                mode = "craftx" if check else "craftx-preview"
                subprocess.run([sys.executable, "-B", TOOLS / "verify.py", mode], env=env, check=True)
            finally:
                if host.poll() is None:
                    os.killpg(host.pid, signal.SIGTERM)
                host.wait(timeout=10)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("bins", type=Path, help="shared Cargo target directory's ci subdirectory")
    parser.add_argument("--check", action="store_true", help="run native checks and exit")
    args = parser.parse_args()
    bins = args.bins.resolve()
    for name in ("solidcraft", "pcbcraft-dock-guest", "pcbcraft-cli", "examples/parametric_outline", "export-reference-joined"):
        if not (bins / name).is_file():
            parser.error(f"Missing {bins / name}")
    os.environ["PCBCRAFT_PREVIEW_BIN_DIR"] = str(bins)
    folder = Path(tempfile.mkdtemp(prefix="pcbcraft-dock-", dir=bins.parent))
    print(f"Preview files: {folder}", flush=True)
    launch(folder, bins, args.check)
