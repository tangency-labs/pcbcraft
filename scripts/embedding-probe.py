#!/usr/bin/env python3
"""Build the pinned upstream embedding experiment with PCBcraft's renderer pins.

Only the prototype crate, examples, tests and license texts are extracted. The
generated workspace lives outside the source checkout, has no PCB document, and
does not change PCBcraft's dependency graph. Its source must not be treated as a
shipping host adapter: upstream still documents GPU-lifetime/ownership defects.
"""

import argparse
import hashlib
import json
import os
from pathlib import Path
import signal
import shutil
import subprocess
import tarfile
import tempfile
import tomllib


UPSTREAM = "e58290896d382104135a7dac1c67c860f14a9cd3"
ROOT = Path(__file__).resolve().parents[1]
MARKER = "pcbcraft-craft-embed-probe-v1"


def run(args, cwd, timeout=600, **kwargs):
    """Bound a task's lifetime and end its child group on timeout or interruption."""
    if kwargs.pop("capture_output", False):
        kwargs.update(stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    with subprocess.Popen(args, cwd=cwd, start_new_session=os.name == "posix", **kwargs) as child:
        try:
            stdout, stderr = child.communicate(timeout=timeout)
        except (subprocess.TimeoutExpired, KeyboardInterrupt):
            if os.name == "posix":
                try:
                    os.killpg(child.pid, signal.SIGTERM)
                except ProcessLookupError:
                    pass
            else:
                child.terminate()
            try:
                child.wait(timeout=3)
            except subprocess.TimeoutExpired:
                if os.name != "posix":
                    child.kill()
            finally:
                # The group can outlive its parent (for example a guest that
                # ignores TERM). Reap the parent and end any remaining members.
                if os.name == "posix":
                    try:
                        os.killpg(child.pid, signal.SIGKILL)
                    except ProcessLookupError:
                        pass
                child.wait()
            raise
        # A host can exit before its detached provider finishes closing a guest.
        # This session belongs only to this launch; do not leave descendants on
        # either a successful or failed foreground exit.
        if os.name == "posix":
            try:
                os.killpg(child.pid, signal.SIGKILL)
            except ProcessLookupError:
                pass
        result = subprocess.CompletedProcess(args, child.returncode, stdout, stderr)
        result.check_returncode()
        return result


def digest(path):
    """Fingerprint one source or lockfile without exposing local credentials."""
    return hashlib.sha256(path.read_bytes()).hexdigest()


def require_gpu_run(output):
    """Reject upstream's successful-but-skipped test outcome without an adapter."""
    if "skipped:" in output or "host GPU:" not in output:
        raise RuntimeError("GPU tests were skipped or no adapter was reported; this is not a qualified run")


def gpu_tests(output):
    """Retain GPU diagnostics on failure and reject successful-but-skipped suites."""
    try:
        result = run(["cargo", "test", "--offline", "--locked", "-p", "craft-embed", "--test", "paths", "--", "--nocapture", "--test-threads=1"], output, timeout=120, capture_output=True, text=True)
    except (subprocess.CalledProcessError, subprocess.TimeoutExpired) as failure:
        for stream in [failure.output, failure.stderr]:
            if stream:
                print(stream.decode(errors="replace") if isinstance(stream, bytes) else stream, end="", flush=True)
        raise
    report = result.stdout + result.stderr
    print(report, end="")
    require_gpu_run(report)


def manifest():
    """Supply inherited dependencies using this checkout's pinned patches."""
    patches = tomllib.loads((ROOT / "Cargo.toml").read_text())["patch"]["crates-io"]
    rows = [
        '[workspace]', 'resolver = "3"', 'members = ["crates/craft-embed"]',
        '[workspace.dependencies]',
        'eframe = { version = "=0.37.0", default-features = false, features = ["persistence", "default_fonts"] }',
        'egui = "=0.37.0"', 'egui-wgpu = "=0.37.0"',
        'wgpu = { version = "=30.0.1", default-features = false, features = ["std", "wgsl"] }',
        'pollster = "0.4"', 'log = "0.4"',
        'serde = { version = "1", features = ["derive"] }', 'serde_json = "1"',
        '[profile.dev]', 'debug = 0', '[patch.crates-io]',
    ]
    for name, original in patches.items():
        fields = dict(original)
        if "path" in fields:
            fields["path"] = str((ROOT / fields["path"]).resolve())
        values = ", ".join(f"{key} = {json.dumps(value)}" for key, value in fields.items())
        rows.append(f"{name} = {{ {values} }}")
    return "\n".join(rows) + "\n"


def prepare(source, output):
    """Extract the exact revision into a new, explicitly owned scratch directory."""
    if output.exists():
        raise ValueError(f"output already exists; choose a new directory: {output}")
    if not source.is_dir():
        raise ValueError("--source-repository must name an existing SolidCraft Git checkout")
    run(["git", "cat-file", "-e", f"{UPSTREAM}^{{commit}}"], source)
    output.mkdir(parents=True)
    (output / ".pcbcraft-embedding-probe").write_text(MARKER + "\n")
    with tempfile.TemporaryFile() as archive:
        run(["git", "archive", UPSTREAM, "crates/craft-embed", "LICENSE-MIT", "LICENSE-APACHE"], source, stdout=archive)
        archive.seek(0)
        with tarfile.open(fileobj=archive) as contents:
            contents.extractall(output, filter="data")
    package = output / "crates/craft-embed"
    originals = {
        str(path.relative_to(output)): digest(path)
        for path in sorted(output.rglob("*"))
        if path.is_file() and path.name != ".pcbcraft-embedding-probe"
    }
    cargo = package / "Cargo.toml"
    text = cargo.read_text()
    for old, new in [
        ('version.workspace = true', 'version = "0.61.0"'),
        ('edition.workspace = true', 'edition = "2024"'),
        ('license.workspace = true', 'license = "MIT OR Apache-2.0"'),
    ]:
        if text.count(old) != 1:
            raise ValueError(f"upstream manifest changed unexpectedly: {old}")
        text = text.replace(old, new)
    cargo.write_text(text)
    test = package / "tests/paths.rs"
    text = test.read_text()
    needle = "target_format: craft_embed::surface::FORMAT,"
    if text.count(needle) != 1:
        raise ValueError("upstream test renderer initializer changed unexpectedly")
    text = text.replace(needle, needle + "\n            msaa_samples: 1,\n            msaa_supported: vec![1],\n            device_lost: Default::default(),")
    test.write_text(text)
    (output / "Cargo.toml").write_text(manifest())
    shutil.copyfile(ROOT / "Cargo.lock", output / "Cargo.lock")
    revision = run(["git", "rev-parse", "HEAD"], ROOT, capture_output=True, text=True).stdout.strip()
    record = {
        "upstream_revision": UPSTREAM, "pcbcraft_revision": revision,
        "pcbcraft_lock_sha256": digest(ROOT / "Cargo.lock"),
        "original_files_sha256": originals,
        "adaptations": [
            "Standalone manifest inherits PCBcraft's existing egui/eframe/winit patches and locked registry versions.",
            "Test-only RenderState initializer supplies PCBcraft's three additional fields.",
            "Upstream runtime source and windowed examples are unchanged.",
        ],
    }
    (output / "preparation.json").write_text(json.dumps(record, indent=2) + "\n")
    print(f"Prepared {output}; no Cargo manifest in PCBcraft was changed.")


def main():
    """Prepare/build/test the probe, or explicitly launch its disposable mock apps."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["prepare", "build", "test", "run"])
    parser.add_argument("--output", required=True, type=Path)
    parser.add_argument("--source-repository", type=Path)
    args = parser.parse_args()
    output = args.output.resolve()
    if args.action == "prepare":
        if args.source_repository is None:
            parser.error("prepare requires --source-repository")
        prepare(args.source_repository.resolve(), output)
        return
    marker = output / ".pcbcraft-embedding-probe"
    if not marker.is_file() or marker.read_text().strip() != MARKER:
        parser.error("output is not a workspace prepared by this script")
    if args.action == "build":
        # The seeded lock keeps yanked-but-already-pinned registry versions. Cargo
        # updates its workspace package list on this first isolated build only.
        run(["cargo", "test", "--offline", "-p", "craft-embed", "--test", "paths", "--no-run"], output)
        run(["cargo", "build", "--offline", "--locked", "-p", "craft-embed", "--examples"], output)
    elif args.action == "test":
        gpu_tests(output)
    else:
        # Explicit foreground launch; the script never auto-opens or edits a project.
        run(["cargo", "run", "--offline", "--locked", "-p", "craft-embed", "--example", "mock-cad", "--", "--open"], output, timeout=600)


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        raise SystemExit(130)
