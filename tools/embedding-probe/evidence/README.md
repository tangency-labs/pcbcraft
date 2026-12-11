# Linux Vulkan compatibility evidence

December 11, 2026. Upstream SolidCraft prototype
`e58290896d382104135a7dac1c67c860f14a9cd3`, built with PCBcraft's renderer
patches at `03a952f08b556e2bc46c10de3e546f7b5b9cc0c4` (unchanged in RFC commit
`b7e7418b4b431562ede0a69201ca25ba2f2231c9`). Preparation is recorded in
[preparation.json](preparation.json); the
[raw GPU test output](linux-vulkan-tests.log) records all ten passing tests and
the NVIDIA GeForce RTX 4070 Ti Vulkan adapter. No cases were skipped.

The first compile of the unadapted upstream tests failed because PCBcraft's
pinned RenderState has three extra fields. Supplying test-only neutral values
fixed that compatibility error. Runtime source was unchanged. The upstream
examples built, and MockCAD hosted MockCAE in a native Wayland window. Diagnostic
counters were near 60 frames/s; they do not establish physical presentation
latency or safety of upstream's incomplete texture ownership. The desktop
screenshot API denied the capture, so no screenshot or visual acceptance is
claimed. Both demo processes were stopped and checked absent after interruption.

Environment: Fedora Linux `7.3.8-200.fc44.x86_64`, Wayland, NVIDIA driver
620.85.02, Rust 1.100.0, Python 3.14.10, local hardware Vulkan adapter as printed
by each test. Generated builds use the dev profile with
debug information disabled; this is compatibility evidence, not a matched
before/after performance baseline. The maintained editor's rendering/input
paths and dependency graph were not changed.

The isolated workspace also passed cargo-deny 0.20.2 license, source and ban
checks under PCBcraft's deny.toml. Unused allowance warnings reflect the smaller
dependency graph. Windows, macOS, writable guest recovery and Wayland endurance
were not qualified. See the [probe guide](../../../docs/testing/embedding-probe.md)
for reproduction and the remaining blockers before editor integration.
