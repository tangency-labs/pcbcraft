<p align="center">
  <img src="assets/branding/pcbcraft.svg" width="120" height="120" alt="PCBcraft logo" />
</p>

<h1 align="center">PCBCraft</h1>

<p align="center">
  <strong>Open-source electronics design for people and AI agents.</strong><br />
  Draw schematics, edit PCB layouts and work alongside an agent in the same editor,<br />
  with shared commands and undo history. Built in Rust for desktop and browser.
</p>

<div align="center">

[![Download for Windows][badge-windows]][windows-zip]
[![Download for macOS][badge-macos]][macos-dmg]
[![Download for Linux][badge-linux]][linux-appimage]
[![Try it in your browser][badge-web]][web-app]

</div>

<p align="center">
  <a href="https://github.com/tangency-labs/pcbcraft/releases/latest">Download</a> ·
  <a href="https://app.pcbcraft.io">Try it in the browser</a> ·
  <a href="docs/quickstart.md">Quickstart</a> ·
  <a href="docs/README.md">Documentation</a> ·
  <a href="docs/capabilities.md">Capabilities</a> ·
  <a href="CONTRIBUTING.md">Contributing</a> ·
  <a href="VISION.md">Vision</a>
</p>

<p align="center">
  <a href="https://github.com/tangency-labs/pcbcraft/actions/workflows/ci.yml?query=branch%3Amain+event%3Apush"><img src="https://raw.githubusercontent.com/tangency-labs/pcbcraft/ci-badge/ci.svg" alt="CI on main" /></a>
  <a href="https://github.com/tangency-labs/pcbcraft/releases/latest"><img src="https://img.shields.io/github/v/release/tangency-labs/pcbcraft?label=release" alt="Latest release" /></a>
  <a href="https://github.com/tangency-labs/pcbcraft/releases"><img src="https://img.shields.io/github/downloads/tangency-labs/pcbcraft/total?label=downloads" alt="Downloads" /></a>
  <a href="https://github.com/tangency-labs/pcbcraft/milestone/1"><img src="https://img.shields.io/badge/status-early_development-d97706" alt="Status: early development" /></a>
  <a href="#license"><img src="https://img.shields.io/badge/license-MIT%20OR%20Apache--2.0-blue" alt="License: MIT OR Apache-2.0" /></a>
  <a href="https://github.com/tangency-labs/pcbcraft"><img src="https://img.shields.io/github/stars/tangency-labs/pcbcraft?style=flat" alt="Stars" /></a>
</p>

<p align="center">
  <picture><source media="(prefers-reduced-motion: reduce)" srcset="docs/media/readme/mcp-live-edits-still.webp" /><img src="docs/media/readme/mcp-live-edits.webp" width="100%" alt="A live MCP client works on the Sensor node example in a PCB layout and 3D render split: it highlights the +3V3 net, orbits the populated board with its USB-C connector, flips both views to the underside, adds a QR code and a line of text on the back silkscreen, runs DRC with no findings and switches the render to ray tracing." /></picture>
  <br />
  <sub>An MCP client works on the bundled Sensor node example in the open editor. Its edits appear in the layout and the 3D render at once; each view command moves the pane it names.</sub>
</p>

## Download

- **Windows:** the [portable zip][windows-zip] (x64). Unzip it and run `pcbcraft.exe`.
- **macOS:** the [disk image][macos-dmg] (Intel and Apple silicon, macOS 11 or later).
- **Linux:** the [AppImage][linux-appimage], a [.deb][linux-deb] or [.rpm][linux-rpm] package,
  or a [portable archive][linux-tar] (x86_64).
- **Web:** [try it in your browser][web-app], no install.

The desktop downloads include `pcbcraft-cli`, the command-line tool and MCP server. Checksums,
release notes and earlier versions are on the [releases page](https://github.com/tangency-labs/pcbcraft/releases).
The [Nightly](https://github.com/tangency-labs/pcbcraft/releases/tag/nightly) pre-release is
built from `main` for testing the newest changes.

The Windows files are unsigned and the macOS app is not notarized yet. On Windows, SmartScreen
may warn: choose **More info**, then **Run anyway**. On macOS, if the first launch is blocked,
choose **Open Anyway** in System Settings > Privacy & Security (System Preferences > Security &
Privacy on macOS 11 and 12).

## See it

<table>
  <tr>
    <td width="50%"><a href="docs/quickstart.md"><img src="docs/book/images/sensor-node-schematic.png" alt="The Sensor node schematic in the schematic editor: USB-C input, ESD protection, regulator, STM32 microcontroller, BME280 sensor, LEDs and headers." /></a><br /><sub>Schematic editor with the Sensor node example. <a href="docs/quickstart.md">Quickstart</a></sub></td>
    <td width="50%"><a href="docs/pcb-layout-workflow.md#bring-the-schematic-onto-the-board"><img src="docs/book/images/update-pcb.png" alt="Update PCB from Schematic dialog with its list of changes." /></a><br /><sub>Review schematic changes before they reach the board. <a href="docs/pcb-layout-workflow.md#bring-the-schematic-onto-the-board">Layout guide</a></sub></td>
  </tr>
  <tr>
    <td><a href="docs/pcb-layout-workflow.md#draw-the-outline-and-route-copper"><img src="docs/book/images/sensor-node-route-preview.png" alt="Track tool on the Sensor node routing PA2 from header J3 toward the STM32, with a 45-degree route preview and its unrouted connection." /></a><br /><sub>Track tool with a live route preview. <a href="docs/pcb-layout-workflow.md#draw-the-outline-and-route-copper">Routing</a></sub></td>
    <td><a href="docs/pcb-layout-workflow.md#check-the-board"><img src="docs/book/images/sensor-node-drc.png" alt="DRC panel reporting the unrouted PA2 connection on the Sensor node board." /></a><br /><sub>DRC marks an unrouted connection on the board. <a href="docs/pcb-layout-workflow.md#check-the-board">Checks</a></sub></td>
  </tr>
  <tr>
    <td><a href="docs/pcb-layout-workflow.md#export-and-review-fabrication-files"><img src="docs/book/images/sensor-node-manufacturing.png" alt="Manufacturing workspace reviewing the Sensor node fabrication ZIP: top copper with its ground pour, mask openings and silkscreen, beside layer toggles and drill tools." /></a><br /><sub>Review an exported Gerber and drill ZIP. <a href="docs/pcb-layout-workflow.md#export-and-review-fabrication-files">Fabrication output</a></sub></td>
    <td><a href="docs/pcb-layout-workflow.md#preview-the-board-in-3d"><img src="docs/book/images/sensor-node-3d.png" alt="Ray-traced 3D render of the populated Sensor node example, with its USB-C connector facing the camera." /></a><br /><sub>3D render workspace with the populated, ray-traced Sensor node. <a href="docs/pcb-layout-workflow.md#preview-the-board-in-3d">3D preview</a></sub></td>
  </tr>
  <tr>
    <td><a href="docs/libraries/library-workspace.md"><img src="docs/book/images/sensor-node-parts-library.png" alt="Parts Library listing the Sensor node's generic parts with the references that use them; the selected USB-C part previews its symbol, its USB4105 footprint and its STEP model seated on the footprint pads." /></a><br /><sub>Parts Library: a part's symbol, footprint and 3D model together. <a href="docs/libraries/library-workspace.md">Libraries</a></sub></td>
    <td><a href="docs/libraries/properties-and-library-editors.md#authoring-basics"><img src="docs/book/images/usb4105-footprint-editor.png" alt="Footprint Editor with an editable copy of the USB4105 USB-C footprint, its pads listed in the Browser." /></a><br /><sub>Footprint Editor on a copy of the USB4105 USB-C footprint. <a href="docs/libraries/properties-and-library-editors.md#authoring-basics">Library editors</a></sub></td>
  </tr>
</table>

## What you can do today

PCBCraft is in early development, with schematic and PCB editing on desktop and
in the browser.

| Area | What works | Guide |
| --- | --- | --- |
| Schematics | Place parts from the Parts Catalog, draw and reshape orthogonal wires, buses and bus entries, mark unused pins, name nets with labels and power symbols, add text notes, lines and rectangles, use flat or hierarchical sheets and run an on-demand ERC report | [Editor guide](docs/editor-guide.md) |
| PCB layout | Assign pinned footprints, review changes before applying them, draw a Board Outline, move, rotate and flip footprints, place tracks and through vias, route around fixed copper, [route differential pairs over MCP](docs/pcb/route-planning.md#differential-pairs), round track corners into arcs, draw copper zones with derived pours, add QR codes on silkscreen, route a group of tracks side by side, [tune track and pair lengths over MCP](docs/pcb/length-tuning.md), import SVG or DXF artwork and outlines, highlight nets | [Layout guide](docs/pcb-layout-workflow.md) |
| Checks | DRC for shorts, copper clearance, track width, via annular rings, unrouted connections, board edges and courtyard overlap, plus optional [hole spacing, solder mask sliver and parallel-run limits](docs/pcb/board-rules.md) | [Check the board](docs/pcb-layout-workflow.md#check-the-board) |
| Simulation | A desktop Simulation workspace on the schematic: DC operating point, DC sweep, AC response and transient analyses, with probes on the drawn circuit and bundled source, diode and transistor models | [Simulation](docs/schematic/simulation.md) |
| Outputs | Gerber X2 copper (including poured zones), mask, paste, silkscreen and outline layers; plated and non-plated Excellon drill files with straight slots; optional Gerber X3 assembly layers and an IPC-D-356A test netlist, all in one archive; Specctra DSN export for external autorouters; vector PDF assembly drawings; a [schematic PDF](docs/manufacturing/schematic-pdf.md) from **File → Export Schematic PDF…**; a BOM and placement CSV from **Analyze → Reports → BOM**, with assembly variants from **Analyze → Reports → Variants** | [Manufacturing](docs/capabilities/manufacturing.md) |
| Views | Workspace tabs in the title bar, with panes in columns, rows or a grid, or several desktop windows on one project session | [Quickstart](docs/quickstart.md) |
| 3D preview | The board with its copper, pours, solder mask and silkscreen, and placed parts from their pinned STEP models, in the desktop 3D render workspace; GPU ray tracing; PNG snapshots from the CLI and headless MCP; the board and its parts as one [STEP assembly](docs/pcb/step-export.md) from **File → Export STEP…**, the CLI and headless MCP | [3D preview](docs/pcb-layout-workflow.md#preview-the-board-in-3d) |
| Libraries | Browse built-in, project-pinned and registered native libraries; see a part's symbol, footprint and STEP model together and import STEP models; author symbols and footprints, with plated slots, non-plated holes and separate pad mask and paste openings (non-plated slots over MCP), and publish revisions on desktop | [Libraries](docs/capabilities/libraries.md) |
| Projects | Git-friendly project folder or a shareable `.pc` archive; KiCad 6 to 10 schematic import, desktop and CLI KiCad project import, and EasyEDA Pro `.epru`/`.epro2` board import | [Projects](docs/capabilities/projects.md) |
| AI tools | Desktop Assistant with an installed agent or model endpoint, a live MCP connection to the open editor, or a headless MCP session | [AI and MCP](docs/mcp.md) |

**Not there yet**

- Full ERC and DRC coverage, the remaining copper-zone output and advanced routing
  remain in development.
- The Outline Gerber carries the board outline only, not slot contours.
- Specctra DSN export skips pads with curved edges outside the basic shapes, openings or several
  copper regions.
- The current checks and exporters do not establish manufacturing readiness.

The [capability inventory](docs/capabilities.md) separates available features from
remaining work. The [MVP milestone](https://github.com/tangency-labs/pcbcraft/milestone/1)
tracks the first collaboration-ready preview; [VISION.md](VISION.md) explains
the longer-term direction, including familiar KiCad controls and links with SolidCraft.

## Watch it work

### Place a part and wire it

A 10k resistor is chosen in the Parts Catalog and placed on the dual LED schematic, then the Wire tool joins it to the COL_B net and the ground rail.

<p align="center">
  <picture><source media="(prefers-reduced-motion: reduce)" srcset="docs/media/readme/schematic-place-and-wire-still.webp" /><img src="docs/media/readme/schematic-place-and-wire.webp" width="100%" alt="Choosing a resistor in the Parts Catalog, placing it as R5 on the dual LED schematic and drawing two wires with the Wire tool." /></picture>
</p>

### Route a track

On the dual LED board, the Track tool routes the open COL_B connection on the bottom layer from J2 to the via beside Q2, and Unrouted drops from 1 to 0.

<p align="center">
  <picture><source media="(prefers-reduced-motion: reduce)" srcset="docs/media/readme/pcb-route-track-still.webp" /><img src="docs/media/readme/pcb-route-track.webp" width="100%" alt="Routing a bottom-layer track with the Track tool from connector J2 to the via beside transistor Q2 on the dual LED board." /></picture>
</p>

### Simulate a multivibrator

This demo uses a separate two-transistor multivibrator built with modeled transistors and a
simulation voltage source. During transient playback at 1×, current markers flow along the
branches, the probe readouts update, and the cursor sweeps the collector waveform as Q1 and Q2
take turns.

<p align="center">
  <picture><source media="(prefers-reduced-motion: reduce)" srcset="docs/media/readme/simulation-transient-still.webp" /><img src="docs/media/readme/simulation-transient.webp" width="100%" alt="The Simulation workspace playing back a 6 ms transient result of an astable multivibrator beside its settings panel: current markers flow along the wires, fastest through the conducting collector branch, two collector voltage readouts change, and a cursor sweeps the square-wave collector voltage in the Waveforms pane." /></picture>
</p>

### An agent edits through MCP

The header animation shows a live MCP client driving the open editor: `view.highlight_net`,
`ui.drag` to orbit the 3D render, `view.set_board_flipped` and `view.set_render_orientation`,
`pcb.add_drawing` for a silkscreen QR code and text, `pcb.check_design`, and `app.board_image`
for GPU ray tracing. Its edits run through the editor's commands and share the undo history
with your own. See [AI assistants and MCP](#ai-assistants-and-mcp) to connect one.

## How it fits together

An authored edit belongs in the engine, and the GUI calls it through the same command path MCP
uses, so a person and an agent edit one project model.

<p align="center">
  <img src="docs/media/readme/architecture.svg" width="100%" alt="PCBCraft crates: the desktop, web and CLI launchers feed the app and mcp crates, which send commands to the engine; storage, geometry, units and kicad sit around the engine">
</p>

| Crate | Role |
| --- | --- |
| `crates/engine` | Project model, commands and undo/redo, with no UI |
| `crates/app` | Desktop and browser composition, canvas tools |
| `crates/chrome` | Shared presentation primitives |
| `crates/mcp` | Tool discovery and dispatch over the engine: a restricted live adapter and a separate headless session |
| `crates/simulation` | Schematic circuit simulation and result mapping |
| `crates/craft-control` | Bounded framing and authenticated local transport |
| `crates/craft-agents` | Coding agents and model endpoints for the Assistant chat |
| `crates/storage` | Native folder and archive I/O and publication |
| `crates/geometry` · `crates/units` | Regions, solids and STEP behind a kernel-neutral API; units |
| `crates/text` | Document text formatting and variable-token recognition |
| `crates/board-solid` | Read-only board substrate geometry and the STEP assembly writer |
| `crates/kicad` · `crates/altium-ascii` · `crates/easyeda` | KiCad schematic reader; read-only Altium ASCII schematic reader; read-only EasyEDA Pro board reader |
| `crates/appimage` | Packs and launches the Linux AppImage |
| `apps/` | Thin desktop, CLI and web launchers |

The [code map in CONTRIBUTING.md](CONTRIBUTING.md#build-and-find-your-way-around) has the details.

## Get started

For a release or Nightly build, see [Download](#download). To **build from source**, use the
latest stable Rust (1.101 or later). With [rustup](https://rustup.rs/) installed,
run these commands from the repository root to update Rust, build the desktop
app and its companion CLI, and launch the editor.

```sh
rustup update stable
cargo build --locked -p pcbcraft -p pcbcraft-cli
cargo run --locked -p pcbcraft
```

Linux on AArch64 has no published download yet. It builds from source with the same commands;
see [Linux on AArch64](docs/testing/desktop-builds-and-releases.md#linux-on-aarch64) for its packages.

The [quickstart](docs/quickstart.md) covers opening a project, schematic editing
and saving, with PCB tools described in the [editor guide](docs/editor-guide.md).
The [sensor node example](examples/README.md) includes a small MCU, an I²C sensor,
status LEDs and a routed board; a transistor flasher is available as a second
demo. Both have shareable archives.

<details>
<summary><strong>Install on Arch Linux</strong></summary>

From a checkout, `make pkg` builds and installs a local package with `pcbcraft` and
`pcbcraft-cli` (it runs `makepkg -si`). The package version starts with the
workspace version and identifies development checkouts by Git revision, with
`.dirty` when tracked files have uncommitted edits. A clean checkout at its
matching release tag uses the plain version. Build output goes to
`~/.cache/pcbcraft-target` (set `PCBCRAFT_TARGET_DIR` to change it), not the source tree.
`make install PREFIX=/usr/local` copies the binaries without a package. Its build
directory can be set with `PCBCRAFT_TARGET_DIR` or `CARGO_TARGET_DIR`.

</details>

<details>
<summary><strong>Run the browser app locally</strong></summary>

Install the WebAssembly target and [Trunk](https://trunkrs.dev), then serve the app:

```sh
rustup target add wasm32-unknown-unknown
cargo install --locked trunk --version 0.21.14
cd apps/pcbcraft-web
trunk serve --locked
```

Open [localhost:8781](http://127.0.0.1:8781). The browser uploads projects and
downloads `.pc` archives; the Assistant and live MCP connection are desktop features.
Build prerequisites and troubleshooting are in [CONTRIBUTING.md](CONTRIBUTING.md#build-and-find-your-way-around).

</details>

## AI assistants and MCP

<img src="docs/book/images/assistant.png" width="240" align="right" alt="The Assistant panel before an agent is connected." />

Open **Assistant** beside Preferences in the desktop app to connect an installed
coding agent or a compatible model endpoint. Edits run through the editor's
commands, appear on the canvas and share its undo history.

For an external MCP client, choose **Help (?) → Connect AI assistants… → Enable
local connection** and copy the configuration. For a separate headless session:

```sh
cargo run --locked -p pcbcraft-cli -- mcp
```

Native live MCP also supports [UI automation](docs/automation/ui-automation.md): locate named
controls and send clicks, drags, keys, text and scrolling through ordinary editor
input, in the main window, its split panes and detached editor windows;
headless sessions operate separately from the open editor.

The [AI and MCP guide](docs/mcp.md) covers agent setup, permissions, live
connections and command examples.

<br clear="right" />

## Documentation

The [documentation map](docs/README.md) groups user guides, implementation
references, architecture plans and verification records, with reading paths for
contributors and agents.

| Guide | Contents |
| --- | --- |
| [Quickstart](docs/quickstart.md) · [Example project](examples/README.md) | First editing session |
| [Editor guide](docs/editor-guide.md) | Tools, shortcuts, wiring, views and project files |
| [Capabilities](docs/capabilities.md) | Current support, limits and planned work |
| [AI assistants and MCP](docs/mcp.md) · [UI automation](docs/automation/ui-automation.md) | Agent connections, shared commands and native UI input |
| [Contributing](CONTRIBUTING.md) · [Agent instructions](AGENTS.md) | Repository workflow, architecture and checks |
| [Reference and formats](docs/README.md#reference-and-formats) | Project storage, library schemas, nets, rules and shared geometry |

## Contributing

[CONTRIBUTING.md](CONTRIBUTING.md) covers the build, code map, required checks
and source rules. Find a bounded task in
[GitHub issues](https://github.com/tangency-labs/pcbcraft/issues), check for
existing claims and open PRs, and leave a **`claimed`** comment on the issue
before starting. The first claimant gets merge priority under the
[issue claim policy](CONTRIBUTING.md#claim-the-issue-before-starting).

PCBCraft is an independent application in the Craft family. Development follows
the [clean-room contribution rules](AGENTS.md): published specifications and
black-box observations are permitted; KiCad and other GPL EDA implementation
sources are excluded.

## Sponsors

[![CI powered by Blacksmith](docs/sponsors/blacksmith-ci-powered.png)](https://www.blacksmith.sh/)

Blacksmith provides runners for PCBcraft's desktop previews, Nightly builds, and releases.

## License

MIT OR Apache-2.0, at your option. See [LICENSE-MIT](LICENSE-MIT),
[LICENSE-APACHE](LICENSE-APACHE) and [ATTRIBUTION.md](ATTRIBUTION.md) for the
project licenses and third-party notices. Library data, fonts and other assets
retain their documented licenses.

[badge-windows]: https://img.shields.io/badge/Windows-Download-0078D6?style=for-the-badge
[badge-macos]: https://img.shields.io/badge/macOS-Download-333333?style=for-the-badge&logo=apple&logoColor=white
[badge-linux]: https://img.shields.io/badge/Linux-AppImage-E95420?style=for-the-badge&logo=linux&logoColor=white
[badge-web]: https://img.shields.io/badge/Web-Try_in_browser-2EA44F?style=for-the-badge&logo=webassembly&logoColor=white
[windows-zip]: https://github.com/tangency-labs/pcbcraft/releases/latest/download/pcbcraft-windows-x64.zip
[macos-dmg]: https://github.com/tangency-labs/pcbcraft/releases/latest/download/pcbcraft-macos-universal.dmg
[linux-appimage]: https://github.com/tangency-labs/pcbcraft/releases/latest/download/pcbcraft-linux-x86_64.AppImage
[linux-deb]: https://github.com/tangency-labs/pcbcraft/releases/latest/download/pcbcraft-linux-x86_64.deb
[linux-rpm]: https://github.com/tangency-labs/pcbcraft/releases/latest/download/pcbcraft-linux-x86_64.rpm
[linux-tar]: https://github.com/tangency-labs/pcbcraft/releases/latest/download/pcbcraft-linux-x86_64.tar.gz
[web-app]: https://app.pcbcraft.io
