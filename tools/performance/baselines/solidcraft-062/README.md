# SolidCraft v0.62.0 follow-up

The shared UI, renderer and kernel use release `v0.62.0`, commit
`dd93d97dabb9425838c3523bcd2a2a827ea37c09`. `source-audit.json.gz` records
the 52 shared packages and their licences. They resolve from one source revision,
with no duplicate shared package names, imported SolidCraft application/document
engine, or crates.io version changes. The Brand Licence is unchanged, and the
artwork exception is restricted to `solidcraft-look` 0.62.0.

## Checks

Linux checks passed: 100 geometry, 19 STEP fixture, 143 chrome, 2,465 app and
eight keymap tests (2,735 total), plus the standalone board STEP diagnostic.
Existing 3D snapshots were not rewritten. The hardware Vulkan board-rendering
oracle passed on an NVIDIA RTX 4070 Ti. Strict workspace/all-target Clippy,
the normal browser build, geometry's optional WebAssembly kernel build,
dependency policy, formatting and documentation links passed. The normal
browser build retained its eight existing warnings.

File and overflow menus were rendered and inspected in both themes; all four
captures match the corresponding v0.61 specimens byte-for-byte. To reproduce
the captures, temporarily copy `capture.rs` into
`crates/app/examples/migration_capture.rs`, then run:

```sh
cargo run --locked --profile ci -j5 -p pcbcraft-app --example migration_capture \
  --features egui_kittest/wgpu -- /path/to/captures
```

Remove the temporary example afterward; its GPU-only renderer is not enabled
in ordinary all-target builds. The capture is a control specimen, not a complete
native editor interaction or performance replay.

The v0.61 [consolidation evidence](../solidcraft-061/README.md) remains historical.
Its engine, performance-harness and isolated native-window checks were not rerun
for this follow-up. The vendored egui/winit source trees are byte-identical
between the two releases; the existing local clipboard/window patches remain.
Windows/macOS verification and Wayland endurance remain outstanding. No browser
runtime or compositor-latency result is implied by compilation or GPU readback.

## STEP replay

The same original fixtures and one-micrometre round-trip oracle passed one
warmup and three measured processes in each state. The before binary was
retained from PCBcraft `df62560`, the v0.61 consolidation; later review commits
changed replay tooling and a vendor doc comment. The after sources are
fingerprinted in `samples.json`. Both used the same compiler and `ci` profile.
Compilation was excluded; process startup and writing the raw log were included.

Before samples were 0.349, 0.822 and 0.700 seconds; after samples were 0.138,
0.145 and 0.147 seconds. CPU load and cache conditions were uncontrolled on
this shared host, so these observations do not establish an isolated speedup,
tail latency or allocation behavior. Hardware-rendering timings are contextual,
not a controlled comparison. Raw samples and fixture hashes are retained in
`before.json.gz`, `after.json.gz` and the per-process logs. Replay instructions
and the runner are in the [v0.61 evidence](../solidcraft-061/README.md#saved-step-replay).

The first optional-kernel attempt ended while queued on the shared build cache;
another queued attempt was stopped before compilation so the check could use an
isolated cache. The successful isolated check and the interrupted queue logs
are retained separately. The isolated cache was disposable; shared build caches
and the user's running local v0.61 app were preserved.
