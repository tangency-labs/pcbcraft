import os
from pathlib import Path
import subprocess
import tomllib


lock = tomllib.loads(Path("Cargo.lock").read_text(encoding="utf-8"))
solidcraft_source = "git+https://github.com/tangency-labs/solidcraft.git"
packages = sorted(
    {
        package["name"]
        for package in lock["package"]
        if package.get("source", "").partition("?")[0].partition("#")[0] == solidcraft_source
    }
)
if not packages:
    raise SystemExit("Cargo.lock does not contain any pinned SolidCraft packages")

cargo_home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo")).absolute()
path_suffix = ".exe" if os.name == "nt" else ""
wrapper = Path(os.environ["RUNNER_TEMP"]) / f"cache-rustc{path_suffix}"
wrapper_source = Path(__file__).with_name("cache_rustc.rs")
subprocess.run(["rustc", "--edition", "2024", "-D", "warnings", str(wrapper_source), "-o", str(wrapper)], check=True)

print("SolidCraft Git packages selected for compiler caching", *packages)
with open(os.environ["GITHUB_ENV"], "a", encoding="utf-8") as env:
    print(f"RUSTC_WRAPPER={wrapper}", file=env)
    print(f"PCBCRAFT_COMPILER_CACHE_PACKAGES={' '.join(packages)}", file=env)
    print(f"PCBCRAFT_CARGO_GIT_CHECKOUTS={cargo_home / 'git' / 'checkouts'}", file=env)
