# SolidCraft v0.61.0 consolidation checks

This directory records the intermediate v0.61 qualification. The current pin's
[v0.62 follow-up evidence](../solidcraft-062/README.md) is retained separately.

This migration replaces the UI/kernel split with SolidCraft release `v0.61.0`,
commit `4779e45a4dc7e81bded1b43a708281fc55cd3988`. The before geometry state is
PCBcraft `d29f70128c16e116c93d046485b9f81f670ad5d4`; the after state is the source
in the commit introducing this directory. `samples.json` fingerprints the
relevant after sources and the retained raw evidence at `after_measured_revision`.
Later review fixes retain these measured fingerprints rather than relabelling
the original samples. The source audit found one
SolidCraft Git revision, no duplicate SolidCraft package names and no imported
SolidCraft application/document engine. No crates.io package version changed.

## Saved STEP replay

The existing `every_fixture_round_trips_within_one_micrometre` test reads every
saved original STEP fixture, checks body/placement counts and bounding boxes,
writes placed bodies, and reads them back within the existing one-micrometre
oracle. Both states passed one warmup and three measured processes, using the
same fixture hashes, compiler and `ci` profile. Compilation is outside the
measurements; process startup and writing the small raw log are included.

Before samples were 0.441, 0.444 and 0.423 seconds; after samples were 0.133,
0.134 and 0.134 seconds. This is a small shared-host observation with concurrent
work and uncontrolled load/cache conditions. It does not isolate a particular
kernel improvement, establish tail latency or qualify large-project, allocation,
editor-input, browser-rendering, compositor or endurance performance.

`before.json.gz` and `after.json.gz` retain the original records and fixture
hashes; `before-step-*.log.gz` and `after-step-*.log.gz` retain each oracle result.
To replay, use separate clean worktrees for the base and after commits. Keep
this runner in the after checkout, so switching the base cannot remove it:

```sh
python /path/to/after/tools/performance/baselines/solidcraft-061/replay.py \
  --project /path/to/before --output /path/to/evidence-before
python /path/to/after/tools/performance/baselines/solidcraft-061/replay.py \
  --project /path/to/after --output /path/to/evidence-after
```

Use the same compiler/profile, shared cache configuration and available job
budget for both. Compare the saved fixture hashes before interpreting samples.
The output directories must not already exist; the runner preserves all samples
and requires exactly one passing oracle in each process.
Before building the oracle, it asks Cargo to run a fresh, dependency-free
compiler-version probe from the project directory. This honors Cargo's compiler
configuration and environment overrides without parsing them in the runner.
The probe sources and `compiler.log` are retained with the output; its work is
outside the measurements.

## Renderer and menus

The existing ignored `ray_traces_board_copper_and_substrate` test passed on the
NVIDIA RTX 4070 Ti Vulkan adapter before and after, checking copper, substrate,
transparency and the finished-board scene at overview and grazing poses. The
before executable is retained from `32e9c2d7854b2284d12f0f11d9206729cbfb3d63`:
its scene/renderer source and saved fixture agree with the migration base, but
unrelated engine/storage changes intervened. These GPU timings include shader
cache effects and are contextual, not an isolated before/after speed claim.
The raw GPU logs and executable hashes are retained separately.

The diagnostic File and overflow menus were rendered with the standard
`egui_kittest/wgpu` feature and inspected in both themes. These are composed
control specimens, not screenshots of a user's project. The overflow flyout
keeps host icons, shortcut alignment, disabled rows and live command aliases;
a click-driven chrome regression checks dispatch outside the ribbon's clip.

| Theme | File | Ribbon overflow |
| --- | --- | --- |
| Dark | [capture](file-dark.png) | [capture](overflow-dark.png) |
| Light | [capture](file-light.png) | [capture](overflow-light.png) |

Geometry (100), saved STEP cases (19), chrome (143), engine (3,680) and app
(2,465) tests passed locally on Linux. Existing 3D-view goldens passed without
rewrites. Workspace all-target Clippy, app performance-harness all-target
Clippy, browser compilation without/with the geometry kernel, and dependency
license/source/ban checks passed. Raw suite logs are retained here. Windows and
macOS require hosted verification. A short native check cannot resolve the
recorded Wayland endurance stall or establish compositor presentation latency.

The opt-in native window lifecycle check passed on private X11/Xvnc with DRI3
disabled and the lavapipe adapter selected. Its previous timing assumptions
could advance the test before a parent frame pruned a closed child, before OS
creation/destruction notifications arrived, or before a queued root Close
reached the next input. The test now waits at those completion boundaries,
retaining its exact eight-window count, cancellation checks and 30-second
deadline. No production window-lifetime code was changed. Intermediate failure
logs are retained, including the unrelated Xvnc/NVIDIA DRI3 server crash; that
failed hardware window run is not relabelled as a software pass. The separate
hardware offscreen render test passed as described above.
