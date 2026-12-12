#!/usr/bin/env python3
"""Build and replay the saved STEP round-trip oracle, preserving raw process samples."""
import argparse
import hashlib
import json
import platform
from pathlib import Path
import subprocess
import time


def project_compiler(root, output):
    """Ask Cargo to select the compiler using the project's cwd and configuration.

    A fresh, dependency-free crate prevents Cargo from caching away the version
    query. Keep its sources and diagnostics outside the measured oracle build.
    """
    probe = output / "compiler-probe"
    probe.mkdir()
    (probe / "Cargo.toml").write_text('[package]\nname = "pcbcraft-compiler-probe"\nversion = "0.0.0"\nedition = "2021"\n[workspace]\n')
    (probe / "src").mkdir()
    (probe / "src/main.rs").write_text("fn main() {}\n")
    command = ["cargo", "rustc", "--offline", "--manifest-path", str(probe / "Cargo.toml"), "--target-dir", str(probe / "target"), "--bin", "pcbcraft-compiler-probe", "--", "--version"]
    result = subprocess.run(command, cwd=root, capture_output=True, text=True)
    (output / "compiler.log").write_text(result.stdout + result.stderr)
    result.check_returncode()
    compiler = result.stdout.strip()
    if not compiler:
        raise RuntimeError("Cargo compiler probe returned no version; see compiler.log")
    return compiler


def main():
    """Keep compilation outside timings and require one passing oracle per process."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--project", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    root, output = args.project.resolve(), args.output.resolve()
    output.mkdir(parents=True, exist_ok=False)
    compiler = project_compiler(root, output)
    build = ["cargo", "test", "--locked", "--profile", "ci", "-j", "5", "-p", "pcbcraft-geometry", "--test", "step_fixtures", "--no-run", "--message-format=json"]
    result = subprocess.run(build, cwd=root, capture_output=True, text=True)
    (output / "build.jsonl").write_text(result.stdout)
    (output / "build.log").write_text(result.stderr)
    result.check_returncode()
    artifacts = [json.loads(line) for line in result.stdout.splitlines() if line.startswith("{")]
    binary = next(item["executable"] for item in artifacts if item.get("executable") and item["target"]["name"] == "step_fixtures")
    command = [binary, "--exact", "every_fixture_round_trips_within_one_micrometre", "--test-threads=1"]
    samples = []
    for index in range(4):
        started = time.perf_counter()
        result = subprocess.run(command, cwd=root / "crates/geometry", capture_output=True, text=True)
        (output / f"step-{index}.log").write_text(result.stdout + result.stderr)
        elapsed = time.perf_counter() - started
        result.check_returncode()
        if "test result: ok. 1 passed; 0 failed;" not in result.stdout:
            raise RuntimeError("STEP oracle did not run exactly once")
        if index:
            samples.append(elapsed)
    report = {
        "revision": subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=root, text=True).strip(),
        "platform": platform.platform(),
        "compiler": compiler,
        "profile": "ci",
        "command": command,
        "fixture_sha256": {str(path.relative_to(root)): hashlib.sha256(path.read_bytes()).hexdigest() for path in sorted((root / "crates/geometry/tests/fixtures/step").iterdir())},
        "samples_s": samples,
        "warmups": 1,
        "measurement": "Process elapsed time plus raw log write; compilation excluded.",
    }
    (output / "samples.json").write_text(json.dumps(report, indent=2) + "\n")
    print(json.dumps(report))


if __name__ == "__main__":
    main()
