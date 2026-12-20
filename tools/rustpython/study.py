"""Run in a disposable directory, not in the application checkout."""

import collections
import difflib
import hashlib
import json
import os
from pathlib import Path
import re
import shlex
import shutil
import subprocess
import sys
import tomllib

HERE = Path(__file__).resolve().parent
RULES = HERE.parents[1] / 'deny.toml'
REV = 'b2626c56dedfbd7d6f516e53f2fc392a514a0b31'
WASM = 'wasm32-unknown-unknown'
HOST = 'x86_64-unknown-linux-gnu'
WORKSPACES = ('baseline', 'patched', 'guest', 'meter')
FEATURES = ['--no-default-features', '--features', 'stdlib,stdio,importlib,host_env,threading']
SNIPPETS = '''builtin_int builtin_float builtin_bin builtin_hex builtin_divmod builtin_pow
              builtin_round builtin_complex builtin_format operator_arithmetic operator_div
              operator_comparison index_overflow cli_int_max_str_digits'''.split()


def run(*args, cwd='.', log=None, check=True, env=None):
    print(f'[{cwd}] {shlex.join(map(str, args))}', flush=True)
    result = subprocess.run(args, cwd=cwd, env=env, text=True,
                            stdout=subprocess.PIPE if log else None)
    if log:
        Path(log).write_text(result.stdout)
    if check:
        result.check_returncode()
    return result


def digest(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def verify(path, expected):
    if digest(path) != expected:
        raise ValueError(f'wrong SHA-256: {path}')


def fetch(url, dest, expected):
    run('curl', '-fsSL', '--max-time', '180', url, '-o', dest)
    verify(dest, expected)


def prepare():
    Path('locks').mkdir()
    fetch(f'https://codeload.github.com/RustPython/RustPython/tar.gz/{REV}', 'source.tgz',
          '3bb9e6a673f155299662f3318c4b1291ea0b5422961bffd0cfc023c5acfd17d9')
    fetch('https://static.crates.io/crates/wizer/wizer-10.0.0.crate', 'wizer.crate',
          '3d967949033e09c34784ddf5ff4e78afb0423750635a9d013616f80381eb645b')
    for tree in ('baseline', 'patched'):
        Path(tree).mkdir()
        run('tar', 'xzf', 'source.tgz', '-C', tree, '--strip-components=1')
        verify(f'{tree}/Cargo.lock', '3285540517395763fc290732a69b7b782eee8b6ea950bb686e0e8a0def661522')
    run('patch', '--batch', '--fuzz=0', '-p1', '-i', HERE / 'numeric.patch', cwd='patched')
    for tree in ('guest', 'meter'):
        shutil.copytree(HERE / tree, tree)
        shutil.copyfile(HERE.parents[1] / 'rustfmt.toml', Path(tree) / 'rustfmt.toml')
    shutil.copyfile('baseline/Cargo.lock', 'guest/Cargo.lock')
    run('tar', 'xzf', 'wizer.crate', '-C', 'meter', '--strip-components=1', 'wizer-10.0.0/Cargo.lock')
    verify('meter/Cargo.lock', '311d11720d7934b45ef086cf2815113680db5dd43f8fcc8ffffce65cbba88733')
    tracks = [{'id': i, 'layer': 'FB'[i % 2], 'net': i % 13, 'length': i + 1}
              for i in range(16_384)]
    Path('guest/src/board.json').write_text(json.dumps({'tracks': tracks}, separators=(',', ':')))
    for tree in WORKSPACES:
        lock = Path(tree) / 'Cargo.lock'
        replay = os.environ.get('REPLAY_LOCKS')
        if replay:
            shutil.copyfile(Path(replay) / f'{tree}.lock', lock)
        # Bootstrap only. No build, test or policy command may update the lock.
        flags = ['--locked'] if replay or tree == 'baseline' else []
        run('cargo', 'metadata', '--format-version=1', *flags, cwd=tree, log=f'{tree}.json')
        shutil.copyfile(lock, f'locks/{tree}.lock')
        print(tree, digest(lock))
        packages = tomllib.loads(lock.read_text())['package']
        if tree != 'baseline' and any(p['name'].startswith('malachite-') for p in packages):
            raise ValueError(f'{tree}: unexpected Malachite in lock')
        if tree != 'meter':
            ruff = [(p['name'], p['version']) for p in packages if p['name'].startswith('rustpython-ruff_')]
            if len(ruff) != 5 or any(version != '0.16.5' for _, version in ruff):
                raise ValueError(ruff)
    run('sha256sum', RULES, HERE / 'numeric.patch', 'guest/src/board.json')


def formatting():
    for tree in ('guest', 'meter'):
        run('cargo', 'fmt', '--check', cwd=tree)


def graph(tree, name, *flags):
    text = run('cargo', 'tree', '--locked', '--prefix', 'none', '--format', '{p} {f}',
               *flags, cwd=tree, log=f'{name}.tree').stdout
    if tree == 'baseline':
        required = ['malachite-bigint v0.12.0', 'malachite-q v0.12.0']
    elif tree == 'meter':
        required = ['wizer v10.0.0', 'wasmtime v36.0.2']
    else:
        required = ['num-bigint v0.4.8', 'num-rational v0.4.2']
    if tree != 'baseline' and re.search(r'^malachite-.* v', text, re.M):
        raise ValueError(f'{name}: unexpected Malachite package')
    for package in required:
        if not re.search('^' + re.escape(package) + r'(?:\s|$)', text, re.M):
            raise ValueError(f'{name}: missing {package}')


def policy():
    run('cargo', 'deny', '--version')
    failed = []
    for tree, target in [('guest', WASM), ('meter', HOST)]:
        graph(tree, tree, '--target', target)
        for flags in (['--target', target], []):
            result = run('cargo', 'deny', '--manifest-path', Path(tree, 'Cargo.toml').resolve(),
                         '--config', RULES, *flags, '--locked', 'check',
                         'licenses', 'sources', 'bans', cwd=tree, check=False)
            print('policy', tree, target if flags else 'all targets', 'exit', result.returncode)
            if result.returncode:
                failed.append((tree, flags))
    if failed:
        raise RuntimeError(f'policy failed: {failed}')


def tests():
    outcomes = []
    failed = False
    for tree in ('baseline', 'patched'):
        graph(tree, tree + '-common', '-p', 'rustpython-common')
        graph(tree, tree + '-vm', '-p', 'rustpython', *FEATURES, '--edges', 'normal,build')
        result = run('cargo', 'test', '--locked', '-p', 'rustpython-common', '--lib', '--',
                     '--test-threads=1', cwd=tree, log=f'{tree}.units', check=False)
        units = [s for s in result.stdout.splitlines() if s.startswith('test ')]
        print(tree, *[s for s in units if s.startswith('test result:')])
        failed |= result.returncode != 0 or not any(s.endswith(' ... ok') for s in units)
        cli = run('cargo', 'build', '--locked', '-p', 'rustpython', '--bin', 'rustpython',
                  *FEATURES, cwd=tree, check=False)
        statuses = {}
        for name in SNIPPETS:
            if cli.returncode:
                statuses[name] = 'skipped-build-failed'
                continue
            result = run('timeout', '90', 'target/debug/rustpython', f'extra_tests/snippets/{name}.py',
                         cwd=tree, env=dict(os.environ, RUSTPYTHONPATH=str(Path(tree, 'Lib').resolve())),
                         log=f'{tree}-{name}.out', check=False)
            statuses[name] = 'passed' if not result.returncode else f'failed:{result.returncode}'
        print(tree, 'snippets', dict(collections.Counter(statuses.values())))
        failed |= any(s != 'passed' for s in statuses.values())
        rows = sorted(units + [f'{k} {v}' for k, v in statuses.items()])
        Path(f'{tree}.results').write_text('\n'.join(rows) + '\n')
        outcomes.append([s for s in rows if not s.startswith('test result:')])
    diff = list(difflib.unified_diff(*outcomes, fromfile='baseline', tofile='patched', lineterm=''))
    Path('differences.txt').write_text('\n'.join(diff))
    if failed or diff:
        raise RuntimeError('inspect test logs and differences.txt')


def snapshot():
    run('cargo', 'build', '--release', '--locked', '--target', WASM, cwd='guest',
        env=dict(os.environ, RUSTFLAGS='--cfg getrandom_backend="custom"'))
    shutil.copyfile(f'guest/target/{WASM}/release/study_guest.wasm', 'plain.wasm')
    run('cargo', 'build', '--release', '--locked', cwd='meter')
    run('meter/target/release/study-meter', 'snapshot')
    run('sha256sum', 'plain.wasm', 'snapshot.wasm')


def fuel():
    run('meter/target/release/study-meter', 'fuel', log='fuel.tsv')
    print(Path('fuel.tsv').read_text())


def main(stage):
    for key in ('CARGO_TARGET_DIR', 'CARGO_BUILD_TARGET', 'RUSTFLAGS', 'CARGO_ENCODED_RUSTFLAGS'):
        os.environ.pop(key, None)
    steps = {f.__name__: f for f in (prepare, formatting, policy, tests, snapshot, fuel)}
    if stage == 'all':
        run('uname', '-smr')
        run('lscpu')
        run('rustc', '-vV')
        run('cargo', '-V')
        failures = []
        for name in steps:
            try:
                main(name)
            except (RuntimeError, subprocess.CalledProcessError, ValueError) as error:
                if name == 'prepare':
                    raise
                print(name, error, flush=True)
                failures.append(name)
                if name == 'snapshot':
                    break
        if failures:
            sys.exit(f'failed stages: {failures}')
        return
    if stage != 'prepare':
        for tree in WORKSPACES:
            verify(f'{tree}/Cargo.lock', digest(f'locks/{tree}.lock'))
    steps[stage]()


if __name__ == '__main__':
    main(sys.argv[1])
