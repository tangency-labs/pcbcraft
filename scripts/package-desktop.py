#!/usr/bin/env python3
"""Package native PCBcraft release binaries for an explicitly supported preview host."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import tomllib

ROOT = Path(__file__).resolve().parents[1]
MAC_TARGETS = ("aarch64-apple-darwin", "x86_64-apple-darwin")
TARGETS = {
    "linux-x86_64": "x86_64-unknown-linux-gnu",
    "linux-aarch64": "aarch64-unknown-linux-gnu",
    "windows-x64": "x86_64-pc-windows-msvc",
    "macos-universal": "macos-universal",
}
# nFPM takes Go architecture names and writes each package format's own name for them.
LINUX_PACKAGE_ARCHITECTURES = {"linux-x86_64": "amd64", "linux-aarch64": "arm64"}
PROGRAMS = ("pcbcraft", "pcbcraft-cli")
NOTICE_PREFIXES = ("LICENSE", "LICENCE", "COPYING", "NOTICE", "UNLICENSE", "COPYRIGHT", "OFL")
REPO_NOTICES = (
    "LICENSE-APACHE",
    "LICENSE-MIT",
    "ATTRIBUTION.md",
    "crates/geometry/SOLIDCORE-NOTICE",
    "crates/chrome/assets/shared-ui/SOLIDCRAFT-UI-LICENSE",
    "crates/chrome/assets/ribbon/SOLIDCRAFT-NOTICE",
)
# A function of each shipped Linux binary that its separate symbols must resolve to its source line.
KNOWN_FRAMES = {
    "pcbcraft": ("pcbcraft::main", ROOT / "apps/pcbcraft/src/main.rs"),
    "pcbcraft-cli": ("pcbcraft_cli::main", ROOT / "apps/pcbcraft-cli/src/bin/pcbcraft-cli.rs"),
    "pcbcraft-cli-bundle": ("pcbcraft_cli_bundle::main", ROOT / "apps/pcbcraft-cli-bundle/src/main.rs"),
}


def command(*args, capture=False, env=None, timeout=None):
    return subprocess.run(args, cwd=ROOT, check=True, text=True, capture_output=capture, env=env, timeout=timeout).stdout


def native_dependencies(target, programs=PROGRAMS):
    """Select the desktop and CLI dependency closure from the locked platform metadata."""
    if target == "macos-universal":
        packages = {p["id"]: p for triple in MAC_TARGETS for p in native_dependencies(triple, programs)}
        return sorted(packages.values(), key=lambda p: (p["name"], p["version"], p["id"]))
    metadata = json.loads(command("cargo", "metadata", "--locked", "--format-version", "1", "--filter-platform", target, capture=True))
    packages = {package["id"]: package for package in metadata["packages"]}
    nodes = {node["id"]: node for node in metadata["resolve"]["nodes"]}
    workspace = set(metadata["workspace_members"])
    pending = [key for key in workspace if packages[key]["name"] in programs]
    seen = set()
    while pending:
        key = pending.pop()
        if key in seen:
            continue
        seen.add(key)
        pending.extend(dep["pkg"] for dep in nodes[key]["deps"] if any(kind["kind"] is None for kind in dep["dep_kinds"]))
    return sorted((packages[key] for key in seen - workspace), key=lambda p: (p["name"], p["version"], p["id"]))


def dependency_notices(target, programs=(*PROGRAMS, "pcbcraft-cli-bundle")):
    """Collect license texts and notices as shipped by the resolved dependency packages."""
    inventory = []
    notices = {}
    missing = []
    for package in native_dependencies(target, programs):
        name = f"{package['name']} {package['version']}"
        declared = package.get("license")
        inventory.append(f"{name} ({declared or 'license file'})")
        directory = Path(package["manifest_path"]).parent
        paths = {p for p in directory.iterdir() if p.is_file() and p.name.upper().startswith(NOTICE_PREFIXES)}
        if package.get("license_file"):
            paths.add(directory / package["license_file"])
        # Some crates bundle fonts or retain license texts in an immediate LICENSES directory.
        licenses = directory / "LICENSES"
        if licenses.is_dir():
            paths.update(p for p in licenses.iterdir() if p.is_file())
        if package["name"] == "epaint_default_fonts":
            paths.update((directory / "fonts").glob("*.txt"))
        if not paths:
            if not declared:
                raise ValueError(f"Missing license declaration and notice files for {name}")
            missing.append(f"{name}: {declared}")
        for path in sorted(paths):
            content = path.read_text(encoding="utf-8-sig").strip()
            if content:
                notices.setdefault(content, set()).add(f"{name} / {path.name}")
    sections = ["PCBcraft desktop and CLI dependency notices", *inventory]
    for content, names in sorted(notices.items(), key=lambda entry: sorted(entry[1])):
        sections.append("\n" + "\n".join(sorted(names)) + "\n\n" + content)
    if missing:
        sections.extend(["\nPackages declaring a license without a separate license file:", *missing])
    return "\n".join(sections) + "\n"


def stage_resources(destination, target):
    """Stage the build metadata and notices that accompany the native preview."""
    destination.mkdir(parents=True)
    for path in REPO_NOTICES:
        shutil.copy2(ROOT / path, destination)
    for path in sorted(ROOT.glob("crates/chrome/assets/fonts/*/OFL.txt")):
        shutil.copy2(path, destination / f"{path.parent.name}-OFL.txt")
    (destination / "THIRD-PARTY-LICENSES.txt").write_text(dependency_notices(target), encoding="utf-8")
    revision = command("git", "rev-parse", "HEAD", capture=True).strip()
    compiler = command("rustc", "--version", capture=True).strip()
    (destination / "BUILD.txt").write_text(f"Revision: {revision}\nTarget: {target}\nCompiler: {compiler}\n", encoding="utf-8")


def smoke_cli(cli, version, work):
    """Check argument forwarding, exit codes and both directions of MCP without opening a window."""
    def run(*args, data=b""):
        return subprocess.run([cli, *args], cwd=work, input=data, capture_output=True, timeout=30)

    actual = run("--version")
    actual.check_returncode()
    if actual.stdout.decode().strip() != f"pcbcraft-cli {version}":
        raise ValueError(f"Unexpected version from {cli}: {actual.stdout!r}")
    invalid = run("--invalid-option")
    if invalid.returncode != 2 or invalid.stdout or b"Usage: pcbcraft-cli" not in invalid.stderr:
        raise ValueError(f"CLI usage error was not forwarded by {cli}: {invalid}")
    request = {"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2024-11-05"}}
    rpc = run("mcp", "--read-only", "--project", ROOT / "examples/sensor-node.pc",
              data=(json.dumps(request) + "\n").encode())
    rpc.check_returncode()
    reply = json.loads(rpc.stdout)
    if reply.get("id") != 1 or "serverInfo" not in reply.get("result", {}):
        raise ValueError(f"Unexpected MCP reply from {cli}: {reply}")


def smoke_cancellation(cli, work):
    """Kill only the launcher while MCP is active. An orphan would keep stdout open."""
    with subprocess.Popen([cli, "mcp"], cwd=work, stdin=subprocess.PIPE, stdout=subprocess.PIPE) as process:
        ready = threading.Event()
        closed = threading.Event()

        def read_session():
            line = process.stdout.readline()
            if b'"serverInfo"' in line:
                ready.set()
            if not process.stdout.read():
                closed.set()

        reader = threading.Thread(target=read_session, daemon=True)
        reader.start()
        try:
            process.stdin.write(b'{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05"}}\n')
            process.stdin.flush()
            if not ready.wait(30) or process.poll() is not None:
                raise ValueError(f"Could not start an interactive MCP session through {cli}")
            process.kill()
            process.wait(timeout=10)
            if not closed.wait(10):
                raise ValueError("MCP output stayed open after terminating the launcher")
        finally:
            # Keep stdin open through the assertion. EOF would otherwise stop an orphan too.
            process.kill()
            process.stdin.close()
            reader.join(timeout=10)


def package_macos(work, artifacts, resources, target_root):
    """Stage both Rust target trees for the existing universal packager."""
    target_dir = work / "macos"
    for triple in MAC_TARGETS:
        binaries = target_dir / triple / "release"
        binaries.mkdir(parents=True)
        for name in ("pcbcraft", "pcbcraft-cli-bundle"):
            (binaries / name).symlink_to(target_root / triple / "release" / name)
    env = dict(os.environ, CARGO_TARGET_DIR=str(target_dir), DIST=str(artifacts), PCBCRAFT_PACKAGE_RESOURCES=str(resources))
    command("bash", "packaging/macos/package.sh", "--arch", "universal", "--skip-build", env=env)
    return target_dir / "macos-package/dmg/PCBCraft.app/Contents/MacOS/pcbcraft-cli"


def optional_macos_cli(work, artifacts, resources, target_root, standalone, version):
    """Publish only the accepted standalone ZIP. Its failure must leave the verified DMG intact."""
    if os.environ.get("MACOS_SIGN_IDENTITY", "-") in ("", "-") or not all(
        os.environ.get(key) for key in ("APPLE_ID", "APPLE_PASSWORD", "APPLE_TEAM_ID")
    ):
        return
    try:
        shutil.copytree(resources, standalone)
        cli = standalone / "pcbcraft-cli"
        command("lipo", "-create", "-output", cli, *(target_root / triple / "release/pcbcraft-cli" for triple in MAC_TARGETS))
        command("lipo", cli, "-verify_arch", "arm64", "x86_64")
        archive = work / (standalone.name + ".zip")
        command("bash", "packaging/macos/package-cli.sh", standalone, archive, timeout=360)
        smoke_cli(standalone / cli.name, version, work)
        archive.rename(artifacts / archive.name)
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        print(f"Warning: omitting optional macOS CLI archive. {error}", file=sys.stderr)


def build_id(binary):
    """Return the GNU build ID that identifies one Linux build of a binary, stripped or not."""
    found = re.search(r"Build ID: ([0-9a-f]+)", command("readelf", "--notes", binary, capture=True))
    if not found:
        raise ValueError(f"{binary.name} has no GNU build ID")
    return found.group(1)


def debug_path(symbols, identifier):
    """Place a debug file where GDB and other debuggers look it up by build ID."""
    return symbols / ".build-id" / identifier[:2] / f"{identifier[2:]}.debug"


def keep_linux_symbols(binary, symbols):
    """Copy the symbols and line tables of an unstripped binary into the build ID tree.

    Refuse a binary without line tables, since its symbols could not resolve frames to source lines.
    """
    sections = command("readelf", "--section-headers", "--wide", binary, capture=True)
    if not re.search(r"\s\.debug_line\s", sections):
        raise ValueError(f"{binary.name} has no source line information; "
                         "build Linux packages with CARGO_PROFILE_RELEASE_DEBUG=line-tables-only")
    identifier = build_id(binary)
    destination = debug_path(symbols, identifier)
    destination.parent.mkdir(parents=True, exist_ok=True)
    command("objcopy", "--only-keep-debug", binary, destination)
    return identifier


def strip_linux(symbols, *pairs):
    """Strip packaged copies after keeping their originals' symbols, then resolve a known frame of each.

    Each pair is an unstripped original and its packaged copy. Return one build ID line per copy.
    Without a symbols directory, only strip the copies and return no lines.
    """
    if symbols is None:
        command("strip", "--strip-all", *(copy for _, copy in pairs))
        return []
    for original, copy in pairs:
        keep_linux_symbols(original, symbols)
    command("strip", "--strip-all", *(copy for _, copy in pairs))
    lines = []
    for original, copy in pairs:
        verify_known_frame(copy, symbols, *KNOWN_FRAMES[original.name])
        lines.append(f"{copy.relative_to(copy.parent.parent)} ({original.name}): {build_id(copy)}")
    return lines


def verify_known_frame(binary, symbols, function, source):
    """Resolve a function's address in a stripped binary through the symbols of its build ID.

    Return the function, source file and line. Raise a ValueError naming the build ID when the
    symbols are missing or belong to another build, and when the frame resolves elsewhere.
    """
    identifier = build_id(binary)
    debug = debug_path(symbols, identifier)
    if not debug.is_file():
        raise ValueError(f"No symbols for {binary.name} with build ID {identifier}")
    found = build_id(debug)
    if found != identifier:
        raise ValueError(f"Symbols for {binary.name} have build ID {found}, not {identifier}")
    names = command("nm", "--defined-only", "--demangle", debug, capture=True)
    # Link-time optimization can make the function local to its binary (type t rather than T).
    rows = (line.split(maxsplit=2) for line in names.splitlines())
    address = next((row[0] for row in rows if row[1:] in (["T", function], ["t", function])), None)
    if address is None:
        raise ValueError(f"Symbols for {binary.name} do not define {function}")
    name, _, where = command("addr2line", "--functions", "--demangle", "--exe", debug, f"0x{address}", capture=True).partition("\n")
    location = re.match(r"(.+):(\d+)", where)
    if name != function or not location or Path(location[1]) != source:
        raise ValueError(f"{function} resolved to {name} at {where.strip()}, expected {source}")
    return name, source, int(location[2])


def package_linux(platform, artifacts, resources, portable, version):
    """Package the same Linux binaries as a DEB and RPM for the platform's processor, with runtime dependencies."""
    glibc_versions = []
    for program in PROGRAMS:
        requirements = command("readelf", "--version-info", portable / program, capture=True)
        glibc_versions.extend(re.findall(r"\bGLIBC_(\d+(?:\.\d+)+)\b", requirements))
    if not glibc_versions:
        raise ValueError("Could not determine the Linux binaries' glibc requirement")
    glibc_minimum = max(glibc_versions, key=lambda value: tuple(map(int, value.split("."))))
    env = dict(
        os.environ,
        PCBCRAFT_GLIBC_MIN=glibc_minimum,
        PCBCRAFT_PACKAGE_ARCH=LINUX_PACKAGE_ARCHITECTURES[platform],
        PCBCRAFT_PACKAGE_VERSION=version,
        PCBCRAFT_PACKAGE_RELEASE=os.environ.get("PCBCRAFT_PACKAGE_RELEASE", "1"),
        PCBCRAFT_PACKAGE_BIN=str(portable),
        PCBCRAFT_PACKAGE_RESOURCES=str(resources),
    )
    for packager in ("deb", "rpm"):
        destination = artifacts / f"{portable.name}.{packager}"
        command("nfpm", "package", "--config", "packaging/linux/nfpm.yaml",
                "--packager", packager, "--target", destination, env=env)


def package_appimage(work, artifacts, resources, portable, packager, version, target):
    """Build the AppImage for the Rust target and smoke-test its extracted CLI through the shipped launcher."""
    appdir = work / "PCBcraft.AppDir"
    binaries = appdir / "usr" / "bin"
    binaries.mkdir(parents=True)
    for program in PROGRAMS:
        shutil.copy2(portable / program, binaries / program)
    notices = appdir / "usr" / "share" / "doc" / "pcbcraft"
    shutil.copytree(resources, notices)
    (notices / "THIRD-PARTY-LICENSES.txt").write_text(
        dependency_notices(target, (*PROGRAMS, "pcbcraft-appimage")), encoding="utf-8",
    )
    shutil.copy2(ROOT / "packaging/linux/io.tangencylabs.pcbcraft.desktop", appdir)
    # The desktop entry's Icon= names this file; AppImage tools look for it beside the entry.
    icon = ROOT / "crates/app/assets/icon/io.tangencylabs.pcbcraft.svg"
    shutil.copy2(icon, appdir / icon.name)
    bitmap = ROOT / "crates/app/assets/icon/io.tangencylabs.pcbcraft-256.png"
    shutil.copy2(bitmap, appdir / ".DirIcon")
    # Desktop integration tools install the menu icon from the AppDir's icon theme folders.
    for folder, source, name in (("scalable", icon, icon.name), ("256x256", bitmap, "io.tangencylabs.pcbcraft.png")):
        themed = appdir / "usr/share/icons/hicolor" / folder / "apps"
        themed.mkdir(parents=True)
        shutil.copy2(source, themed / name)
    shutil.copy2(ROOT / "packaging/linux/AppRun", appdir / "AppRun")
    (appdir / "AppRun").chmod(0o755)
    image = artifacts / f"{portable.name}.AppImage"
    env = dict(os.environ, TMPDIR=str(work))
    # The packer carries no type marker: a launcher's image selector would start that image instead of packing.
    env.pop("TARGET_APPIMAGE", None)
    command(packager, "pack", appdir, image, env=env)
    actual = command(image, "--cli", "--version", env=env, capture=True).strip()
    if actual != f"pcbcraft-cli {version}":
        raise ValueError(f"Expected AppImage CLI version {version}, got {actual}")
    subprocess.run(
        [image, "--cli", "mcp", "--read-only", "--project", ROOT / "examples/sensor-node.pc"],
        cwd=work,
        env=env,
        input=b"",
        timeout=90,
        check=True,
    )


def package(platform, bin_dir, output, symbols=None):
    """Publish complete artifacts and checksums only after packaging and CLI smoke checks.

    On Linux, a new symbols directory apart from the output keeps the debug files of the stripped
    binaries; without one, the packaged binaries are only stripped.
    """
    if symbols is not None and (symbols == output or output in symbols.parents or symbols in output.parents):
        raise ValueError(f"Keep the symbols directory apart from the output directory: {symbols}")
    target = TARGETS[platform]
    host = next(line.removeprefix("host: ") for line in command("rustc", "-vV", capture=True).splitlines() if line.startswith("host: "))
    if host not in (MAC_TARGETS if platform == "macos-universal" else (target,)):
        raise ValueError(f"{platform} preview requires a native {target} runner, got {host}")
    version = tomllib.loads((ROOT / "Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    suffix = ".exe" if platform.startswith("windows-") else ""
    desktop, cli = (bin_dir / (program + suffix) for program in PROGRAMS)
    stem = f"pcbcraft-{version}-{platform}"
    output.parent.mkdir(parents=True, exist_ok=True)
    if output.exists():
        raise ValueError(f"Choose a new output directory: {output}")
    linux = platform.startswith("linux-")
    if linux and symbols is not None and symbols.exists():
        raise ValueError(f"Choose a new directory for the Linux symbols: {symbols}")

    with tempfile.TemporaryDirectory(prefix=".pcbcraft-package-", dir=output.parent) as scratch:
        work = Path(scratch)
        artifacts = work / "artifacts"
        artifacts.mkdir()
        resources = work / "resources"
        stage_resources(resources, target)
        launcher = bin_dir / ("pcbcraft-cli-bundle" + suffix)
        standalone = work / (stem + "-cli")
        archive_format = "zip" if suffix else "gztar"
        if platform.startswith("macos-"):
            signed_cli = package_macos(work, artifacts, resources, bin_dir.parent)
            smoke_cli(signed_cli, version, work)
            optional_macos_cli(work, artifacts, resources, bin_dir.parent, standalone, version)
        else:
            shutil.copytree(resources, standalone)
            shutil.copy2(cli, standalone / cli.name)
            if linux:
                debug = work / "symbols" if symbols is not None else None
                identifiers = strip_linux(debug, (cli, standalone / cli.name))
            smoke_cli(standalone / cli.name, version, work)
            shutil.make_archive(str(artifacts / standalone.name), archive_format, work, standalone.name)
            portable = work / stem
            shutil.copytree(resources, portable)
            shutil.copy2(desktop, portable / desktop.name)
            shutil.copy2(launcher, portable / cli.name)
            if linux:
                identifiers += strip_linux(debug, (desktop, portable / desktop.name), (launcher, portable / cli.name))
            smoke_cli(portable / cli.name, version, work)
            smoke_cancellation(portable / cli.name, work)
            shutil.make_archive(str(artifacts / stem), archive_format, work, stem)
            if platform in LINUX_PACKAGE_ARCHITECTURES:
                package_linux(platform, artifacts, resources, portable, version)
                package_appimage(work, artifacts, resources, portable, bin_dir / "pcbcraft-appimage", version, target)

        checksums = []
        for path in sorted(artifacts.iterdir()):
            with path.open("rb") as stream:
                digest = hashlib.file_digest(stream, "sha256").hexdigest()
            checksums.append(f"{digest}  {path.name}")
        (artifacts / "SHA256SUMS.txt").write_text("\n".join(checksums) + "\n", encoding="utf-8", newline="\n")
        if linux and symbols is not None:
            build = (resources / "BUILD.txt").read_text(encoding="utf-8")
            (debug / "BUILD.txt").write_text(build + "".join(f"Build ID {line}\n" for line in identifiers), encoding="utf-8")
            shutil.move(debug, symbols)
        artifacts.rename(output)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("platform", choices=TARGETS)
    parser.add_argument("--bin-dir", type=Path, required=True, help="directory containing the editor, CLI and bundle launcher")
    parser.add_argument("--output", type=Path, required=True, help="new directory for the completed packages")
    parser.add_argument("--symbols", type=Path, help="new directory for the Linux debug files, kept out of the packages")
    args = parser.parse_args()
    try:
        package(args.platform, args.bin_dir.resolve(), args.output.resolve(), args.symbols and args.symbols.resolve())
    except (OSError, ValueError, subprocess.SubprocessError) as error:
        parser.exit(1, f"Desktop packaging failed: {error}\n")


if __name__ == "__main__":
    main()
