"""Move portable Cargo source data between the cache archive and Cargo home."""

import argparse
import os
from pathlib import Path
import tarfile


parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("operation", choices=("restore", "pack"))
args = parser.parse_args()
cargo_home = Path(os.environ["CARGO_HOME"])
snapshot = Path(os.environ["GITHUB_WORKSPACE"]) / ".ci-rust-cache" / "cargo-sources.tar"

if args.operation == "restore":
    if snapshot.is_file():
        cargo_home.mkdir(parents=True, exist_ok=True)
        with tarfile.open(snapshot, "r:") as archive:
            archive.extractall(cargo_home, filter="data")
else:
    snapshot.parent.mkdir(parents=True, exist_ok=True)
    with tarfile.open(snapshot, "w") as archive:
        for directory in ("git/db", "registry/index", "registry/cache"):
            source = cargo_home / directory
            if source.is_dir():
                archive.add(source, arcname=directory)
