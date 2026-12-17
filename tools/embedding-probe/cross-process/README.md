# PCBcraft / MockCAE native experiment

December 11, 2026. The real PCBcraft pane hosted the upstream MockCAE stand-in
through the pinned `craft-embed` transport on Linux/X11 (XWayland), Vulkan,
NVIDIA RTX 4070 Ti, driver 620.85.02. Both final native executables used the CI
profile. This is not a FieldCraft solver or the SolidCraft CAD guest.

The [reproduction guide](../../../docs/testing/cross-process-pane.md) explains
the GPU-copy bridge and unresolved Vulkan external ownership. Preparation records
upstream `e58290896d382104135a7dac1c67c860f14a9cd3`, original/adapted source hashes,
the built snapshot and the checked snapshot. Native captures precede three
semantically equivalent Clippy simplifications (collapsed conditions and the
frame-counter divisibility check); the checked snapshot records the final source.
No application manifest/lockfile change or CPU pixel transfer was introduced.

Thirteen focused tests and 83 existing editor regressions passed. App/chrome
all-targets Clippy and the isolated runner's Clippy passed. The Python runner
suites separately passed six process/failure checks and two preparation checks.
Earlier attempts exposed a test fixture that needed a second egui sizing pass,
socket restrictions in the sandbox and Clippy style findings; these were corrected
and the relevant checks rerun. One intervening lint invocation terminated with
143 while waiting on the shared cache; only completed final checks are claimed.

Native named controls exercised Start, Hide/Show, narrow resize, Stop and restart.
A surface-relative click on the observed guest Solve button produced the
`Solved` state and colored mock beam in `cross-guest-solved.png`. An earlier
absolute-coordinate click completed but did not reach Solve; it is not counted
as guest input success. A verified task-owned guest was killed, the host returned
to Stopped, and Start launched a replacement. Project inspection stayed unchanged.
The ordinary Quit shortcut closed the host, with no mock process left running.
Captures show PCBcraft's integrated title bar and both host themes. The guest
keeps its initial theme; runtime theme synchronization remains unqualified.

The no-pane ordinary-editor replay reuses the exact `c06c8f016` runtime baseline
from [the previous adapter evidence](../host-adapter/host-after.json).
`cross-baseline-record.json` explains that mapping; `cross-source-hashes.json`
records the new runtime sources. The same fixture, one iteration, CI profile,
native Wayland Vulkan renderer and hardware were used. The comparator passed
report validation and comparability checks; it does not check latency thresholds.
Shared-host timings cannot establish an improvement, pane workload overhead,
tail latency, physical presentation latency or endurance.

Failure-path tests cover visibility on restart, per-event pointer ownership,
foreground controls, Home, frame-lease disposal, stale generations and queue
congestion. Reading the bridge additionally checked copy completion before the
next upstream poll/release, coalesced frame disposal, bounded lifecycle retry,
Unix host-write timeout, provider cancellation and off-UI child teardown. The
upstream reader queue and external Vulkan memory model are not qualified for
arbitrary or untrusted guests by this experiment.
