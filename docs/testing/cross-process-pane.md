# Cross-process pane experiment

The branch-local runner connects PCBcraft's contributed pane to the pinned
upstream MockCAE executable through `craft-embed`. MockCAE is a stand-in UI with
a load slider and a decorative stress plot; it does not run FieldCraft solvers.
For the newer desktop Electronics experiment, see [Craft Dock](#craft-dock).

This is an explicit Linux/Vulkan experiment. The upstream prototype still lacks
formal Vulkan external layout/queue ownership transfer. The bridge completes a
GPU-to-GPU copy into an immutable host-owned texture before polling upstream
again, which may return the source to the guest. Presentation does not copy pixels through CPU
memory. This prevents the pane from sampling a guest texture after its release;
it does not resolve or qualify the underlying external-memory implementation.

## Prepare and run

Use an allowed SolidCraft Git checkout containing revision
`e58290896d382104135a7dac1c67c860f14a9cd3`. Choose a new on-disk output directory,
not a build tree under RAM-backed `/tmp`:

```sh
python3 scripts/embedding-pane.py prepare \
  --source-repository /path/to/solidcraft --output /path/to/pane-experiment
CARGO_TARGET_DIR=/path/to/shared-target python3 scripts/embedding-pane.py build \
  --output /path/to/pane-experiment
CARGO_TARGET_DIR=/path/to/shared-target python3 scripts/embedding-pane.py run \
  --output /path/to/pane-experiment
```

The generated workspace depends on the current branch's app source and copies
the runner source on build. Build and run must use the same target directory.
Preparation/build records retain upstream, adapted and host source hashes.
PCBcraft's normal Cargo manifest and lockfile receive no transport dependency.
Both experiment launchers use the existing desktop window-chrome helper and
enable PCBcraft's integrated title-bar controls. The runner opens the bundled
sensor-node project through the normal startup
worker, using its own application settings. A project cannot select an executable.
Only explicit launch starts the known prepared mock.

Start the pane to launch a guest. Its controls receive pane-local pointer and
keyboard input over the private channel. Stop closes and reaps that guest on the
provider thread; Start creates another generation. Hide pauses requests for new
frames while retaining the session. Show resumes them. A guest exit leaves the
pane stopped so it can be started again; a provider/GPU failure cancels the port.
A failed port requires a fresh registration or a fresh experiment launch.

The pane's stable handles have prefix `hosted:pcbcraft:cross-process-mock:` and
suffixes `start`, `stop`, `hide`, `surface`, `toggle`. The mock's internal controls
are pixels inside the imported surface, not host named widgets. Discover the
surface rect through live inspection and send input in window-local coordinates.
The example's explicit `PCBCRAFT_HOST_PANE_CONNECTION` option enables the usual
private live connection file; never include its credentials in evidence.

## Run PCBcraft as the guest

Prepare a fresh workspace with the same command above. Then build the guest
and launch MockCAD with the same target directory:

```sh
CARGO_TARGET_DIR=/path/to/shared-target python3 scripts/embedding-pane.py build-guest \
  --output /path/to/guest-experiment
CARGO_TARGET_DIR=/path/to/shared-target python3 scripts/embedding-pane.py run-guest \
  --output /path/to/guest-experiment
```

MockCAD opens the real PCBcraft editor beside its mock mechanical view.
PCBcraft starts in PCB Layout with a fresh in-memory Sensor node project.
The guest picker offers PCB Layout and Schematic, with one project and Undo
history across both. Close the guest from MockCAD to discard the session.
Reopening starts a fresh example.

Use the bundled example for this experiment. Guest close has no save
negotiation, companion windows are disabled, and the guest runs without
desktop settings, recovery or a native 3D renderer. The upstream test host
also retains the draft GPU texture hand-back behavior. File dialogs,
clipboard, hidden-pane work and platform output still need qualification.
The host for this run is MockCAD. Integration into SolidCraft's application
shell and transfer of any board or mechanical geometry are separate work.

## Lifetime and failure boundaries

The provider owns the upstream host, process and synchronous methods. It uses
bounded app mailboxes, a 200 ms Unix host write timeout and a two-second wait for
each GPU copy. Lifecycle completions retry for up to five seconds off the UI;
presentation events can be coalesced. Each published renderer registration owns
its immutable local texture until its last lease is dropped. Deregistration does
not wait for the GPU; wgpu retains submitted resources through ordinary renderer
lifetime handling. The launcher owns the process group and removes remaining
descendants after normal exit, failure, timeout or interruption.

The original isolated probe is preserved. The prepared workspace adds a
diagnostic child PID accessor, the write timeout and a configurable PCBcraft
partner for MockCAD.
Foreground controls, Home and native host ownership remain PCBcraft input policy;
providers do not gain electronics commands, project authority or plugin grants.

This is not zero-copy presentation: it adds one GPU copy per published frame.
No platform parity, foreign-GPU correctness, presentation latency or endurance
qualification follows from a successful demonstration. Minimized/occluded pacing,
IME, clipboard platform output and runtime guest theme changes remain unqualified.
See the [host adapter](hosted-pane-adapter.md) and
[upstream compatibility probe](embedding-probe.md) for the adjacent boundaries.

The retained [native evidence](../../tools/embedding-probe/cross-process/README.md)
contains source fingerprints, test/lint logs, the guest Solve/crash/restart checks,
both-theme captures and the ordinary-editor replay with its baseline mapping.

## Craft Dock

The separate `pcbcraft-dock-guest` target uses SolidCraft's desktop
`craft-dock` runner at `6ebf930e57638b7fc6b53d6da2dc590fc2ed7a80`.
Build it from this checkout with a matching local SolidCraft source tree and
a new on-disk build directory.

```sh
python3 -B scripts/dock-guest.py /path/to/solidcraft /path/to/guest-build
```

Cargo writes the binary under `guest-build/target/ci` unless
`CARGO_TARGET_DIR` overrides that directory. The preview requires a host
with the experimental Electronics view. The upstream Simulation workspace
expects FieldCraft. The PCBcraft guest refuses a standalone launch.

The host chooses `board` or `schematic` through tool sets and sends
`pcb.dimension.reference` or `pcb.dimension.driving` through the commands
channel. Undocking moves the same canvas into a native window. The host's
**Dock PCBcraft** button returns it. The guest opens a disposable Sensor node
session. Its optional snapshot publisher supplies the local CraftX relay
independently of docking. Host document saving, shared custom keymaps,
imported themes, and web docking are outside this experiment.
