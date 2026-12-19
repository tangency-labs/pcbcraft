# Desktop embedding compatibility probe

This isolated experiment builds the upstream `craft-embed` prototype against
PCBcraft's existing egui/eframe/winit patches and wgpu 30.0.1. It produces two
mock apps that open each other inside a panel and a two-process GPU test binary.
It does not add an embedded pane to the PCBcraft editor, open native projects or
change the application's dependency graph. The [embedding RFC](../RFC/desktop-embedding.md)
describes the later adapter work.

## Prepare and build

Use Python 3.12 or later, Rust 1.95 or later and an existing SolidCraft Git
checkout. Fetch only the pinned public revision into that checkout; do not
switch its working branch. The script reads only `crates/craft-embed` and the
MIT/Apache license texts from it. Keep the generated workspace and build outputs
on disk, outside `/tmp`.

```sh
git -C /path/to/solidcraft fetch origin e58290896d382104135a7dac1c67c860f14a9cd3
python -B scripts/embedding-probe.py prepare \
  --source-repository /path/to/solidcraft \
  --output /path/to/new-probe-directory
export CARGO_TARGET_DIR=/path/to/PCBcraft/main/target
python -B scripts/embedding-probe.py build --output /path/to/new-probe-directory
python -B scripts/embedding-probe.py test --output /path/to/new-probe-directory
python -B scripts/embedding-probe.py run --output /path/to/new-probe-directory
```

`prepare` refuses an existing destination. It records original source hashes,
revisions and adaptations in `preparation.json`, retains the upstream license
texts and supplies a standalone Cargo workspace. The only source adaptation is
three fields in a test's `RenderState` initializer required by PCBcraft's pinned
renderer. The upstream runtime and examples are unchanged. The seeded PCBcraft
lockfile is updated for the isolated workspace on the first build, then locked
for tests and launch. Builds are offline and require cached dependencies; a
missing dependency must be fetched deliberately rather than silently upgrading
the application pins.

The tests need GPU/device access and permission to spawn children and use local
Unix sockets. Check their output: upstream can report a skipped case as a passing
test when no suitable adapter exists. The runner rejects output with skips or
without an adapter report. A valid GPU run demonstrates the child paths, not
just Cargo's final count. The runner caps the
test invocation at 120 seconds. Windowed launch is explicit, runs in the
foreground and is capped at ten minutes; close the host normally when finished.

## Current limits

The prototype revision is `e58290896d382104135a7dac1c67c860f14a9cd3` from
[SolidCraft draft PR #30800](https://github.com/tangency-labs/solidcraft/pull/30800).
Its own README documents early texture return before host GPU completion,
missing formal Vulkan external-queue ownership transfer, blocking GPU waits,
incomplete input/platform features and insecure global IOSurface IDs on macOS.
Inspection also finds synchronous socket writes from host operations and a
blocking child-process shutdown in `Host::drop`. Passing the short tests does
not resolve those correctness or responsiveness gaps.

Keep this experiment separate from the editor until texture lifetime and
queue ownership are correct and the adapter can keep IPC waits/shutdown off the
UI thread. The prototype is useful for dependency compatibility and observing
the transport; it is not a qualified writable guest or production host.
Windows/macOS support, physical presentation latency and Wayland endurance need
their own evidence. No CPU-copy fallback or new wire protocol is introduced.

Source: SolidCraft contributors, MIT OR Apache-2.0; see
[ATTRIBUTION.md](../../ATTRIBUTION.md#desktop-embedding-compatibility-probe).

## Recorded Linux result

The December 11, 2026 [evidence record](../../tools/embedding-probe/evidence/README.md)
contains the source preparation hashes and raw two-process test output. All ten
tests passed on an NVIDIA GeForce RTX 4070 Ti using Vulkan, with no adapter skips.
The windowed mock host and guest also ran; their diagnostic counters were near
60 frames/s on this display. These are a short compatibility/transport smoke
run and self-reported counters, not a latency, endurance or correctness
qualification for the known GPU ownership gaps. Both demo processes were stopped.
