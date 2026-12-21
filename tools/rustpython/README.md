# RustPython 0.6.0 qualification plan · part of #100

**Not an adoption proposal yet.** This is a standalone core-Wasm experiment, not a
plugin. No application dependency, WIT, command, host limit or saved format changes.

| Evidence | Status |
| --- | --- |
| Final lock identities, resolved packages, licenses/sources/bans (including Wizer) | NOT YET EXECUTED |
| Baseline vs patched units and VM snippets: counts, skips, failures, differences | NOT YET EXECUTED |
| Snapshot build, import check, initialized state and equal answers | NOT YET EXECUTED |
| Startup, calculation, JSON and loop fuel and elapsed time, both modes | NOT YET EXECUTED |
| Measured headroom and proposed per-run limit | NOT YET EXECUTED |

## Inputs and hypothesis

[The RustPython team's MIT source](https://github.com/RustPython/RustPython/tree/b2626c56dedfbd7d6f516e53f2fc392a514a0b31)
is the revision recorded in `rustpython-common` 0.6.0's published `.cargo_vcs_info.json`.
Keep its notices. `study.py` pins the source archive, Wizer crate and both seed
locks by SHA-256. It extracts separate upstream and patched test workspaces.
[The numeric patch](numeric.patch) applies only to the latter:

- Replace LGPL-3.0-only Malachite 0.12.0 (`bigint`, `base`, `nz`, `q`) with
  [Rust num](https://github.com/rust-num) `num-bigint` 0.4.8 and `num-rational`
  0.4.2 (MIT OR Apache-2.0). Keep `malachite-bigint` as a Cargo **alias**, not
  a replacement package bearing someone else's name. Select pymath 0.2.0's
  num-bigint feature for the native math module too.
- Divide as a `BigRational` before converting to f64 to avoid overflowing the
  operands separately. Preserve the sign of zero over a negative denominator;
  the VM checks zero divisors and infinite results. Convert finite floats to
  exact numerator/denominator pairs. In complex formatting, the preceding
  nonzero check leaves only signed zero for `is_sign_negative` to distinguish.
- Keep the RustPython Ruff fork's AST, parser, trivia, source file and text size
  at 0.16.5 together; later patch releases changed AST interfaces. The guest
  uses the patched source VM with only `compiler,serde`, no Python standard
  library. Fixed getrandom bytes are for repeatable hash seeds, not real entropy.
- [Bytecode Alliance Wizer](https://github.com/bytecodealliance/wizer) 10.0.0
  (Apache-2.0 WITH LLVM-exception) and Wasmtime 36.0.2 share a native tool
  workspace. Wizer snapshots interpreter and scope at build time, before any
  input is decoded. The same underlying release module is the cold control.

## One isolated run

From the repository root on a disposable x86_64 GNU/Linux lane with Rust 1.100.0
(including rustfmt and `wasm32-unknown-unknown`), cargo-deny 0.20.2 as in CI,
Python 3.11+, curl, GNU tar/patch/coreutils, lscpu, native build tools, and
access to GitHub source archives and crates.io. Use a clean Cargo configuration.
Run under the lane's memory and disk limits. Do not commit the output directory.

```bash
set -o pipefail
study="$PWD/tools/rustpython/study.py"
export RUSTUP_TOOLCHAIN=1.100.0 CARGO_BUILD_JOBS=4 CARGO_PROFILE_DEV_DEBUG=0
run_dir=$(mktemp -d) && cd "$run_dir" || exit 1
printf 'Evidence directory: %s\n' "$run_dir"
timeout --kill-after=30s 2h python3 -u "$study" all 2>&1 | tee study.log
```

For individual stages in that directory, use the same environment and these
commands in order **instead of** `all`. Preparation requires an empty directory.

| Command | Required evidence |
| --- | --- |
| `python3 "$study" prepare` | Verified downloads, separate `baseline`, `patched`, `guest`, `meter` directories, metadata JSON, `locks/*.lock`, input and lock hashes |
| `python3 "$study" formatting` | `cargo fmt --check` for the two study crates |
| `python3 "$study" policy` | Tool version, guest and meter `.tree` files, diagnostics and exit status per target and unfiltered graph |
| `python3 "$study" tests` | Common and VM `.tree` files, `.units`, snippet stdout, `.results` and `differences.txt` for both builds |
| `python3 "$study" snapshot` | `plain.wasm`, `snapshot.wasm`, SHA-256, byte sizes, import count and Wizer time |
| `python3 "$study" fuel` | `fuel.tsv`: workload, snapshot flag, answer, fuel and elapsed microseconds for each pair |

The first `cargo metadata` reconciles the upstream lock with the patch and guest
manifest separately, and Wizer's package lock with the meter manifest. Only this
bootstrap may resolve new transitive versions; the baseline stays locked. Archive
`locks/` with `study.log`, graphs, metadata, test and fuel outputs. For exact replay
set `REPLAY_LOCKS` to the absolute archived locks directory before the same command
in a fresh directory. Compare the four hashes with the log. All builds, trees,
tests and policy checks are locked; each stage verifies its lock copies.

`policy` runs `cargo deny --manifest-path <isolated Cargo.toml> --config <repo/deny.toml>
--target <triple> --locked check licenses sources bans` for the Wasm guest and
native meter (including Wizer), then each without target filtering. Inspect the
metadata license expressions alongside diagnostics: a permissive alternative is
not a rejected license. Any rejected GPL/LGPL/AGPL dependency, other denial or
unresolved graph blocks adoption. No exception is requested. The upstream CLI is
a test control only; neither test CLI is linked into either candidate workspace.

`tests` runs the full common library unit suite and each file in `SNIPPETS` once
per native CLI with stdlib for math and testutils. Large integers are covered by
`builtin_int`, `operator_div` (including powers of ten beyond f64 range),
`operator_comparison` and the digit-limit CLI test. Count files, not assertions;
record ignored units and skipped files separately. A timeout is a failure. The
runner compares named outcomes without duration noise. This is not the full
CPython suite. Independent stages continue after policy or test failure; the
combined command still exits nonzero.

## Interpreting the run

The meter rejects imports before Wizer and on its output. Each row gets a fresh
store and instance; `ready` must distinguish the two initial states. Measure from
instantiation through the integer return, including the readiness probe, Python
compilation, execution and result serialization. Startup evaluates `0`; calculation
uses integer arithmetic; the guest decodes embedded JSON for 16,384 synthetic
tracks and sums lengths on one layer and net; the last script accumulates 1,000
modular updates. Both modes must match independently computed native answers.
Module compilation, fixture generation, snapshot construction and real board,
transport and transaction work are outside per-run measurements. Wall time includes
native dispatch; fuel counts only Wasm work. Single samples are not latency bounds.

After collecting valid pairs, report the maximum snapshot fuel, propose twice
that value for these workloads and show the difference per row. The meter's trap
guard is not that proposal. Decide separately whether the dependency policy,
behavioral differences, deterministic initialization and headroom justify further
integration. Reuse these logs; remeasure if the engine, guest or inputs change.
No browser, component-host or production safety conclusion follows here.
