# Projects and navigation capabilities

## Projects

### Available

- Compact Home cards start a New Schematic or New PCB in the chosen workspace.
- New Project opens Untitled at once and a desktop first save names it after its folder/archive.
- [New from Template…](../editor-guide.md#new-project-from-a-template) starts an independent project from any
  saved one on desktop.
- rename, open, save/save-as folders or `.pc`.
- `pcbcraft-cli merge` combines two edited copies of a project from their common base, by hand or
  as a Git merge driver for `.pc` packages. It lists conflicts and can settle them for one side. See
  [Merge two copies of a project](../automation/command-line-merge.md).
- Desktop `pcbcraft <path>` opens a project folder, `project.json` or `.pc` at startup and a failed
  open keeps Home usable.
- Home shows populated board previews for Sensor node, Dual LED flasher and STM32 LED Controller.
  Each [example](../../examples/README.md) opens as a fresh, unsaved copy on desktop and in the
  browser. The first Save asks for a destination.
- Desktop Home remembers 12 recent projects with compact project cards with previews
  sized to the card width and reopen/remove/clear actions across restarts.
- Save/Don't Save/Cancel before closing, New or Open replaces unsaved work.
- Desktop [recovery recording and snapshot
  requests](../formats/native-project-storage.md#recovery-snapshots-and-timed-saves) in the recovery store, off
  by default or at 1, 5 or 10 minute intervals, with bounded retention and documented I/O failure
  limits.
- [Startup and headless recovery
  decisions](../formats/native-project-storage.md#opening-abandoned-work) open an unsaved copy or
  explicitly discard an abandoned entry.
- Browser [recovery of unsaved
  work](../formats/native-project-storage.md#browser-recovery-of-unsaved-work): each tab keeps a copy
  of its unsaved project in browser storage, and the next start offers Recover or Discard. A
  download does not remove it; a full or unavailable store, or a browser without Web Locks, stops
  recording with one notice.
- Desktop [saved-version
  history](../formats/native-project-storage.md#local-history-of-saved-versions) with headless list,
  restore and export.
- Desktop Version History has a Local History tab, which lists the saved versions above without Git
  and restores one as a separate copy, and a Git History tab, which lists the Git commits and tags
  that changed the project and restores one as an undoable edit, also [without a
  window](../automation/headless-mcp.md#restore-a-version-from-git).
- Live and [headless MCP](../automation/headless-mcp.md#restore-a-version-from-local-history) list the
  local saved versions and write one as a separate copy, in its stored format or as a project folder.
- Opt-in timed Save for a dirty project with a destination (off by default).
- Shared undo/redo.
- Supported split document schemas remain readable under the [current project
  layout](../formats/native-project-storage.md#compatibility-and-fixtures). Each split JSON
  document can be up to 18 MiB in a project folder or `.pc` archive.
- When a rectangular array would exceed the footprint `pads` or symbol `terminals` limit,
  the editor reports the inclusive maximum and the requested total, including existing items.
  Ball grids and circular pad arrays also report the full pad total. Other operations, such as
  via arrays and wire healing, may report only the limit or the step that failed. For individual
  JSON `document_bytes` refusals on bounded reads, the count can be the observed prefix rather
  than the full file size. A refused edit does not publish a partial project or change its revision.
- Explicit CLI conversion copies the previous split layout to a new folder or package without
  changing the source.
- [stable single-use sheet occurrences](../formats/sheet-occurrence-storage.md) survive hierarchy edits,
  first-board creation, undo and save/reopen.

## Navigation

The opt-in [hosted pane experiment](../testing/hosted-pane-adapter.md) adds an
original mock surface and a contribution-based View-ribbon action. A separate
[cross-process runner](../testing/cross-process-pane.md) hosts upstream MockCAE
through the prototype transport. Both are separate
from default builds; external SolidCraft/FieldCraft guests and a packaged plugin
workspace/ribbon API remain unimplemented.

### Available

- Dockable Layers, Properties and Selection filters with header dragging, edge stacking, per-view
  local arrangements and live MCP positioning, and a Floating/Compact panel style that joins the
  ribbon, Browser and docked cards to the window edge in Compact.
- Per-view selection filters for symbols (including power/ground), wires, labels/sheets, footprints
  and board graphics, with All items/Reset, collapse and disabled unsupported categories.
- Zoom (one shared manual range up to 1024× across all four editors), middle-button drag pan or drag
  up/down zoom, optional right-button drag pan, Fit, Zoom to selection for schematic and board
  selections, Zoom in/out steps (+/− on a sheet), a bottom navigation bar on each schematic and
  PCB canvas with those zoom actions (Zoom in/out and Fit on the symbol/footprint, Manufacturing
  and 3D canvases), floating Browser/Net Inspector cards, Parts
  Catalog with cross-library/MPN search, a dense expanded list, independent symbol/package zoom
  previews, remembered window/divider sizing and a compact dock/float presentation, once/repeat part
  and power placement, theme/scale/navigation preferences.
- Per-view schematic and PCB grid spacing and grid snapping with separate remembered preferences
  and presets, and shared opacity.
- PCB grid hidden by default, with Off/Dots/Lines in Preferences.
- Mil/mm display units with a pointer coordinate readout and unit-aware spacing entry.

### Remaining scope

- Remaining footprint/wire geometry property fields with the inspector
  [#50](https://github.com/tangency-labs/pcbcraft/issues/50) under
  [#75](https://github.com/tangency-labs/pcbcraft/issues/75).

## Cross-probing and views

### Available

- Saved layouts under File → Layouts, per-layout activation and management, naming dialogs,
  confirmation before deletion and user-local save/reopen restoration, a Browser that follows
  the focused pane’s workspace and preserves each tree’s fold state.
- Schematic sheets, symbols and nets in Schematic, and boards, footprints, pad-connected
  nets and layers in PCB Layout. Double-click a symbol, schematic net or footprint to
  frame it, or choose Zoom to Selection in its context menu.
- Shared tree-row metrics and disclosure controls in Symbol/Footprint editors, and a closable,
  draggable header per split or detached pane, with no document tab strip in the main single view.
- Drag-out creates a window in the same running instance, with same-window pane reordering that
  retains dividers/cameras/cached documents, source shading, animated destination previews, a
  visible Dock button on detached headers and window drop targets anchored beside the grabbed header
  on every platform.
- Drag-in docks beside a destination pane, with direct cross-window drops when positions are
  available.
- Schematic and PCB inspection targets in per-window split layouts.
- Multiple native editor windows with the integrated title bar, window dragging, maximize and
  restore, and edge and corner resizing, including while project dialogs block editing. On macOS
  the system's own close, minimize and zoom buttons sit at the left end of the title bar.
- Splitting inside them, tab placement/close actions, independent cameras and selections, shared
  edits/undo/save, bidirectional component counterpart highlights and [optional directed following
  across schematic sheets](../design/board-workspace-plan.md#correspondence-and-cross-probing) for PCB
  footprint selections. The workspace picker opens a target here, beside the current view or
  directly in another window. Any window can close while others remain.
- a survivor takes over project controls. Last-window Close or explicit Quit prompts once. Live MCP
  drives the same view, workspace, arrangement, window and panel actions by ID, including footprint
  selection.
- Headless/live MCP can look up the supported pin/pad mapping.

### Remaining scope

- Editable-board acceptance [#54](https://github.com/tangency-labs/pcbcraft/issues/54),
  missing-mapping feedback [#65](https://github.com/tangency-labs/pcbcraft/issues/65), multiboard
  storage/assignment [#122](https://github.com/tangency-labs/pcbcraft/issues/122), portable
  arrangement export, full multi-monitor restoration, outside-client drag previews, provider view
  payloads.

## Interchange

### Available

- [KiCad schematic import](../schematic/kicad-import.md) of one self-contained KiCad 6–10
  `.kicad_sch` through `project.import_kicad_schematic` in headless MCP and
  `pcbcraft-cli import-kicad`: symbols, units, pins, references, values, fields, power symbols,
  wires, labels and no-connects.
- Headless MCP imports a KiCad project with its companions, a root schematic with its child
  sheets or a standalone board from disk with
  [`file.import_kicad`](../automation/headless-mcp.md#import-a-kicad-project), with the
  conversion report in the reply.
- The import is exact or refused with reasons (including KiCad 10 jumper pin groups and parts
  shown in another body style than the normal one), checked against the nets the file describes.

- Desktop and CLI [KiCad project import](../schematic/kicad-import.md) open schematic
  hierarchies, projects with matching boards, and standalone routed boards.
- [EasyEDA Pro board import](../formats/easyeda-pro-reader.md) reads `.epru` row
  databases and `.epro2` archives through `pcbcraft-cli import-easyeda` and the desktop
  Home and File import actions. The CLI writes to an unused destination and directs a
  caller to verify or recover a destination left by a failed write, or choose a new path.
  File imports accept up to 64 MiB. Headless MCP (`project.import_easyeda_board`) accepts
  `.epru` UTF-8 text or a base64 `.epro2` archive up to 8 MiB, and the live window command
  `file.import_easyeda` starts the desktop import. Supported
  pads, routed copper, outline, silkscreen and process artwork import as a standalone
  native board with explicit reporting or refusal for unsupported data. A file with only
  schematic pages imports as one sheet per page (symbols, wires, power symbols).

### Remaining scope

- Schematic bus support is tracked in [#43](https://github.com/tangency-labs/pcbcraft/issues/43).
- IPC-2581/ODB++/EDIF in [#119](https://github.com/tangency-labs/pcbcraft/issues/119).

## Sharing

### Available

- Native folder/archive storage.
- a routed USB-C STM32G0/BME280 sensor-node fixture and a secondary transistor flasher, with
  command-built generators and offline dependencies.
- Source builds for desktop/web.

### Remaining scope

- Polished demo and preview artifacts [#91](https://github.com/tangency-labs/pcbcraft/issues/91).
- User/contributor onboarding [#90](https://github.com/tangency-labs/pcbcraft/issues/90).

## Implementation notes

Desktop saves write to the chosen folder/archive. App version 0.1.0 uses
`project.json` entry points and container-v3 `.pc` ZIP packages, intentionally
breaking older project layouts (see [release notes](../../CHANGELOG.md)).
Browser uploads use current archives; downloads produce `.pc` and do not clear the dirty state
because the browser cannot confirm a durable write, so the page's leave warning
and the tab's recovery copy stay until the project is replaced. Browser recovery
copies live in one browser profile's local storage, typically about 5 MB per site;
they are not shared between browsers or devices, and clearing site data removes
them. Recovery needs the Web Locks API, which browsers offer only on HTTPS or
`localhost` pages. The desktop Assistant and
local MCP listener are not available in the browser build.

Preferences → Appearance works the same in the browser build as on the desktop: the same theme
cards, filters and previews, live switching with Cancel, Apply and OK, and theme file import and
removal. The browser keeps the choice and the imported themes in the profile's local storage for
the site, so they return after a reload. **System** follows the browser's light or dark setting.
A theme or color scheme file that is too large is refused with the same message in both.

The board walkthrough, polished demo and fresh-user onboarding acceptance in [#90](https://github.com/tangency-labs/pcbcraft/issues/90)
remain pending their dependencies. Documentation command checks and automated UI
tests do not substitute for a new person's end-to-end acceptance run.

Schematic, PCB layout, symbol and footprint editors share manual zoom up to
102400%, with pointer-anchored wheel/pinch navigation and content-specific Fit.

Home thumbnails prefer an available 3D board preview, then populated PCB layout,
then schematic. Browser Home thumbnails still use layout and schematic previews
even when the 3D workspace is available. Preview preparation uses the existing bounded cache. Desktop 3D images are also
cached in the user’s OS cache directory across app restarts. Changed document
content or preview recipes regenerate the image. The disk cache keeps up to
128 images and never writes into the project.
