#!/usr/bin/env python3
"""Prepare, build and run isolated PCBcraft host and guest experiments.

The main application's dependency graph stays unchanged. This deliberately uses
an unqualified Vulkan prototype and must not be presented as shipping support.
"""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import shutil

SPEC = importlib.util.spec_from_file_location("probe", Path(__file__).with_name("embedding-probe.py"))
probe = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(probe)
ROOT = probe.ROOT
MARKER = "pcbcraft-cross-process-pane-v1"


def replace_once(path, old, new):
    """Refuse to patch a prototype whose expected source no longer matches."""
    source = path.read_text()
    if source.count(old) != 1:
        raise ValueError(f"expected one patch anchor in {path.name}")
    path.write_text(source.replace(old, new))



def source_hashes(output):
    """Fingerprint prepared source/manifests without traversing Cargo build caches."""
    paths = [output / 'Cargo.toml', output / 'Cargo.lock']
    for directory in [output / 'crates/craft-embed', output / 'pane-host']:
        paths.extend(p for p in directory.rglob('*') if p.is_file() and p.suffix in ['.rs', '.toml'])
    return {str(p.relative_to(output)): probe.digest(p) for p in sorted(paths) if p.is_file()}


def app_hashes():
    """Record the branch-local app inputs used by either side of the experiment."""
    app = ROOT / 'crates/app'
    paths = [app / 'Cargo.toml', *sorted((app / 'src').rglob('*.rs'))]
    return {str(path.relative_to(ROOT)): probe.digest(path) for path in paths}


def prepare(source, output):
    """Keep the original probe intact and record every experimental adaptation."""
    probe.prepare(source, output)
    package = output / "crates/craft-embed"
    replace_once(package / "src/host.rs", "    pub fn is_connected(&self) -> bool {", "    /// Diagnostic identity of this host's own guest, for scoped lifecycle tests.\n    pub fn child_pid(&self) -> u32 { self.child.id() }\n\n    pub fn is_connected(&self) -> bool {")
    replace_once(package / "src/channel.rs", "        let reader = ours.try_clone()?;", "        // Experimental host: bound synchronous writes and teardown off the UI.\n        ours.set_write_timeout(Some(std::time::Duration::from_millis(200)))?;\n        let reader = ours.try_clone()?;")
    replace_once(
        package / "examples/mock-cad.rs",
        "    if let Err(e) = craft_embed::app::run(app, partner) {",
        "    let partner = std::env::var_os(\"PCBCRAFT_EMBED_GUEST\").map_or(partner, |executable| Some(Partner {\n"
        "        label: \"PCBcraft\".to_owned(), executable: executable.into(), tool_sets: Vec::new(), open_at_start: true,\n"
        "    }));\n"
        "    if let Err(e) = craft_embed::app::run(app, partner) {",
    )
    replace_once(
        package / "src/app.rs",
        "    let mut options = eframe::NativeOptions::default();",
        "    let mut options = eframe::NativeOptions::default();\n"
        "    if std::env::var_os(\"PCBCRAFT_EMBED_GUEST\").is_some() {\n"
        "        options.viewport = options.viewport.with_inner_size([1600.0, 900.0]);\n"
        "        options.persist_window = false;\n"
        "    }",
    )
    runner = output / "pane-host"
    shutil.copytree(ROOT / "tools/embedding-probe/pane-host", runner)
    (runner / "Cargo.toml").write_text("\n".join([
        '[package]', 'name = "pcbcraft-embedding-pane-probe"', 'version = "0.1.0"',
        'edition = "2024"', 'license = "MIT OR Apache-2.0"', 'publish = false',
        '[dependencies]', 'craft-embed = { path = "../crates/craft-embed" }',
        f'pcbcraft-app = {{ path = {json.dumps(str(ROOT / "crates/app"))}, features = ["experimental-host-pane"] }}',
        f'pcbcraft-engine = {{ path = {json.dumps(str(ROOT / "crates/engine"))} }}',
        'tempfile = "=3.27.0"',
        'eframe = { workspace = true, features = ["wgpu", "x11", "wayland"] }',
        'egui = { workspace = true }', 'egui-wgpu = { workspace = true }', '',
    ]))
    manifest = (output / "Cargo.toml").read_text().replace('members = ["crates/craft-embed"]', 'members = ["crates/craft-embed", "pane-host"]')
    root = (ROOT / "Cargo.toml").read_text()
    profiles = root[root.index('[profile.ci]'):root.index('[patch.crates-io]')]
    (output / "Cargo.toml").write_text(manifest + '\n' + profiles)
    (output / ".pcbcraft-pane-experiment").write_text(MARKER + '\n')
    record = json.loads((output / 'preparation.json').read_text())
    adaptations = record['adaptations']
    adaptations[adaptations.index('Upstream runtime source and windowed examples are unchanged.')] = 'Only MockCAE remains unchanged among the two windowed examples. The prepared runtime and MockCAD are adapted.'
    record['adaptations'] += [
        'Isolated runner depends on the branch-local PCBcraft app; root dependency/lockfiles unchanged.',
        'Host child_pid diagnostic accessor; Unix host write timeout 200 ms.',
        'MockCAD can open the explicitly prepared PCBcraft guest instead of MockCAE.',
        'Provider GPU-copies each imported frame to an immutable host-owned texture, waits up to 2 s before another upstream poll/release, and publishes a renderer lease.',
        'No CPU pixel transfer; formal Vulkan external layout/queue ownership remains unresolved.',
    ]
    record['adapted_files_sha256'] = source_hashes(output)
    (output / 'preparation.json').write_text(json.dumps(record, indent=2)+'\n')


def main():
    """Only explicit run launches the app; build prepares its isolated lockfile once."""
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('action', choices=['prepare', 'build', 'run', 'check', 'build-guest', 'run-guest'])
    parser.add_argument('--output', required=True, type=Path)
    parser.add_argument('--source-repository', type=Path)
    args = parser.parse_args()
    output = args.output.resolve()
    if args.action == 'prepare':
        if args.source_repository is None:
            parser.error('prepare requires --source-repository')
        prepare(args.source_repository.resolve(), output)
        return
    marker = output / '.pcbcraft-pane-experiment'
    if not marker.is_file() or marker.read_text().strip() != MARKER:
        parser.error('output is not a workspace prepared by this script')
    env = dict(os.environ, PCBCRAFT_SOURCE_ROOT=str(ROOT))
    # Cargo resolves a relative target directory in the prepared workspace.
    cache = (output / env.get('CARGO_TARGET_DIR', 'target')).resolve()
    env['CARGO_TARGET_DIR'] = str(cache)
    if args.action in ['build', 'check']:
        shutil.copyfile(ROOT / 'tools/embedding-probe/pane-host/src/main.rs', output / 'pane-host/src/main.rs')
    if args.action == 'build':
        probe.run(['cargo', 'build', '--offline', '--profile', 'ci', '--bin', 'pcbcraft-embedding-pane-probe'], output, timeout=600, env=env)
        probe.run(['cargo', 'build', '--offline', '--locked', '--profile', 'ci', '-p', 'craft-embed', '--example', 'mock-cae'], output, timeout=600, env=env)
        record = json.loads((output / 'preparation.json').read_text())
        record['built_files_sha256'] = source_hashes(output)
        record['host_sources_sha256'] = app_hashes()
        (output / 'preparation.json').write_text(json.dumps(record, indent=2)+'\n')
    elif args.action == 'check':
        probe.run(['cargo', 'clippy', '--offline', '--locked', '--profile', 'ci', '-p', 'pcbcraft-embedding-pane-probe', '--', '-D', 'warnings'], output, timeout=300, env=env)
        record = json.loads((output / 'preparation.json').read_text())
        record['checked_files_sha256'] = source_hashes(output)
        (output / 'preparation.json').write_text(json.dumps(record, indent=2)+'\n')
    elif args.action == 'build-guest':
        source = Path('pane-host/src/bin/pcbcraft-embed-guest.rs')
        if not (output / source).is_file():
            parser.error('prepare a fresh output directory for the guest experiment')
        shutil.copyfile(ROOT / 'tools/embedding-probe' / source, output / source)
        snapshot = Path('pane-host/src/craftx_snapshot.rs')
        shutil.copyfile(ROOT / 'tools/embedding-probe' / snapshot, output / snapshot)
        probe.run(['cargo', 'build', '--offline', '--profile', 'ci', '--bin', 'pcbcraft-embed-guest'], output, timeout=600, env=env)
        probe.run(['cargo', 'build', '--offline', '--locked', '--profile', 'ci', '-p', 'craft-embed', '--example', 'mock-cad'], output, timeout=600, env=env)
        record = json.loads((output / 'preparation.json').read_text())
        record['built_guest_files_sha256'] = source_hashes(output)
        record['guest_sources_sha256'] = app_hashes()
        (output / 'preparation.json').write_text(json.dumps(record, indent=2)+'\n')
    elif args.action == 'run-guest':
        record = json.loads((output / 'preparation.json').read_text())
        if 'built_guest_files_sha256' not in record:
            parser.error('build the guest in this prepared directory first')
        env['PCBCRAFT_EMBED_GUEST'] = str(cache / 'ci/pcbcraft-embed-guest')
        probe.run([str(cache / 'ci/examples/mock-cad')], output, timeout=None, env=env)
    else:
        # Only the known, prepared stand-in can be launched by this runner.
        probe.run([str(cache / 'ci/pcbcraft-embedding-pane-probe'), str(cache / 'ci/examples/mock-cae')], output, timeout=600, env=env)


if __name__ == '__main__':
    try:
        main()
    except KeyboardInterrupt:
        raise SystemExit(130)
