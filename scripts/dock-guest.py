"""Build the isolated PCBcraft guest against a matching SolidCraft dock checkout."""
import argparse
import json
from pathlib import Path
import runpy
import shutil
import subprocess

ROOT = Path(__file__).resolve().parents[1]
PIN = "6ebf930e57638b7fc6b53d6da2dc590fc2ed7a80"
PREVIEW = "a818911fc819b1f97e0d08de11fa6621be6dfb45"


def prepare(source, output):
    """Keep the guest binary and its lockfile outside the desktop workspace."""
    revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=source, text=True).strip()
    if revision not in (PIN, PREVIEW):
        raise ValueError(f"Expected SolidCraft dock at {PIN} or {PREVIEW}, got {revision}")
    marker = output / "pcbcraft-dock-guest"
    if output.exists() and not marker.is_file():
        raise ValueError("Choose a new build directory")
    output.mkdir(parents=True, exist_ok=True)
    marker.touch()
    probe = runpy.run_path(str(ROOT / "scripts/embedding-probe.py"))
    patches = probe["manifest"]().split("[patch.crates-io]", 1)[1]
    manifest = """[workspace]
resolver = "3"
[profile.dev]
debug = 0
[patch.crates-io]""" + patches
    root = (ROOT / "Cargo.toml").read_text()
    manifest += root[root.index("[profile.ci]"):root.index("[patch.crates-io]")]
    guest = ROOT / "tools/embedding-probe/dock-guest/main.rs"
    manifest += f"""
[package]
name = "pcbcraft-dock-guest"
version = "0.1.0"
edition = "2024"
publish = false

[[bin]]
name = "pcbcraft-dock-guest"
path = {json.dumps(str(guest))}

[dependencies]
craft-dock = {{ path = {json.dumps(str(source / 'crates/craft-dock'))} }}
pcbcraft-app = {{ path = {json.dumps(str(ROOT / 'crates/app'))}, features = ["experimental-host-pane"] }}
pcbcraft-engine = {{ path = {json.dumps(str(ROOT / 'crates/engine'))} }}
tempfile = "=3.27.0"
serde_json = "1"
eframe = {{ version = "=0.37.0", default-features = false, features = ["default_fonts", "persistence", "wgpu", "x11", "wayland"] }}
egui = "=0.37.0"
"""
    (output / "Cargo.toml").write_text(manifest)
    if not (output / "Cargo.lock").exists():
        shutil.copyfile(ROOT / "Cargo.lock", output / "Cargo.lock")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("source", type=Path)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    prepare(args.source.resolve(), args.output.resolve())
    subprocess.run(["cargo", "build", "--profile", "ci"], cwd=args.output, check=True)
