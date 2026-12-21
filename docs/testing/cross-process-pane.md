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

The [SolidCraft preview](https://github.com/travle1/solidcraft/tree/travle1/pcbcraft-dock-preview)
adds Electronics alongside Model and keeps Simulation available for FieldCraft.
Use host commit `deab64b67ad0518819d02b0777b48cda2cbafeb2`. It builds on
the desktop `craft-dock` runner at `6d77184d8be74d18c41d3d90f426e9c4c559778f`.
PCBcraft runs in a separate process and owns the editing session. Its isolated
guest build also produces the visual exporter used by the CraftX relay.

Use a Linux desktop with X11 or XWayland, Vulkan, Python 3.11 or newer and
both projects' Rust toolchains and native build dependencies. From an empty
directory on disk, build the two checkouts into a shared target directory.

```sh
git clone --single-branch --branch travle1/pcbcraft-dock-preview https://github.com/travle1/solidcraft.git solidcraft-dock
git clone --single-branch --branch travle1/craft-embed-integration https://github.com/tangency-labs/pcbcraft.git pcbcraft-dock
cd pcbcraft-dock
export CARGO_TARGET_DIR="$PWD/target"
(cd ../solidcraft-dock && cargo build --locked --profile ci -p solidcraft --no-default-features --features solidcore)
cargo build --locked --profile ci -p pcbcraft-cli --bin pcbcraft-cli -p pcbcraft-board-solid --example parametric_outline
python3 -B scripts/dock-guest.py ../solidcraft-dock "$CARGO_TARGET_DIR/dock-guest"
python3 -B tools/embedding-probe/dock-preview/run.py "$CARGO_TARGET_DIR/ci" --check
python3 -B tools/embedding-probe/dock-preview/run.py "$CARGO_TARGET_DIR/ci"
```

The check drives a visible window, captures both Electronics tabs and exits.
It checks that board tools disappear when Schematic is selected and that
switching back restores the layout tools. The last command opens a fresh
Sensor node sample with Model and Electronics side by side. Move a header or
edit a track in PCB Layout and watch the model after committing the edit.
The SolidCraft tab strip switches between **PCB Layout** and **Schematic**.
Layout groups placement and routing tools alongside reference and driving
dimensions. **Measure** checks a distance without creating a dimension.
Schematic groups wiring and labels alongside symbol editing. Click a group
caption to open its menu. Use **Undock PCBcraft** and **Dock PCBcraft** at
the right end of the tab strip to move the same editor between windows.
Closing the host ends the demo. Each
run prints the directory containing its disposable project files and log.

The host selects board or schematic tools and sends dimension commands to the
guest. The separate CraftX relay updates the mechanical preview from PCBcraft
snapshots. Component shapes are illustrative. Reverse mechanical edits, host
document saving, shared custom keymaps, imported themes and web docking are
outside this experiment.

The preview pins the original 15-part Sensor node from PCBcraft commit
`d5b3a940e8` in `tools/embedding-probe/dock-preview/sensor-node.pc`.
The placement test reads back the two pins of J1, and the track test edits
a specific 33.5 mm rail. The newer USB-C project on Home has different
connectors and routing, so the guest and relay both use the pinned copy.
