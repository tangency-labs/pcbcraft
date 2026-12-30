"""Configure CI caches and select the Git libraries passed through sccache."""

from datetime import datetime, timezone
from hashlib import sha256
import os
from pathlib import Path
import subprocess
import tomllib


workspace = Path(os.environ["GITHUB_WORKSPACE"])
cache_root = workspace / ".ci-rust-cache"
runner_temp = Path(os.environ["RUNNER_TEMP"])
# Cargo must find Git dependency workspaces independently of PCBcraft's workspace.
cargo_home = Path(os.environ.get("PCBCRAFT_PERSISTENT_CARGO_HOME") or runner_temp / "pcbcraft-cargo")
wrapper = runner_temp / ("cache-rustc.exe" if os.name == "nt" else "cache-rustc")
rustc = subprocess.check_output(["rustc", "-vV"])
toolchain = sha256(rustc).hexdigest()[:16]
lock = tomllib.loads((workspace / "Cargo.lock").read_text(encoding="utf-8"))
solidcraft = "git+https://github.com/tangency-labs/solidcraft.git"
git_packages = [
    package
    for package in lock["package"]
    if package.get("source", "").split("?", 1)[0].split("#", 1)[0] == solidcraft
]
packages = sorted({package["name"] for package in git_packages})
pins = "\n".join(sorted({package["source"] for package in git_packages}))
pin_digest = sha256(pins.encode()).hexdigest()[:16]
source_week = datetime.now(timezone.utc).isocalendar()

subprocess.run(
    ["rustc", "--edition", "2024", "-D", "warnings", str(Path(__file__).with_name("cache_rustc.rs")), "-o", str(wrapper)],
    check=True,
)
print("SolidCraft Git packages selected for compiler caching", *packages)

with open(os.environ["GITHUB_ENV"], "a", encoding="utf-8") as env:
    print(f"CARGO_HOME={cargo_home}", file=env)
    print(f"SCCACHE_DIR={cache_root / 'compiler'}", file=env)
    print("SCCACHE_CACHE_SIZE=1G", file=env)
    print("SCCACHE_IDLE_TIMEOUT=9000", file=env)
    print("SCCACHE_IGNORE_SERVER_IO_ERROR=1", file=env)
    print(f"PCBCRAFT_COMPILER_CACHE_PACKAGES={' '.join(packages)}", file=env)
    print(f"PCBCRAFT_CARGO_GIT_CHECKOUTS={cargo_home / 'git' / 'checkouts'}", file=env)

with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as outputs:
    print(f"source-week={source_week.year}-W{source_week.week:02}", file=outputs)
    print(f"toolchain={toolchain}", file=outputs)
    print(f"solidcraft-pins={pin_digest}", file=outputs)
    print(f"wrapper={wrapper}", file=outputs)
