# Attribution

PCBCraft's own code is MIT OR Apache-2.0. This file lists what came from elsewhere. Add to it in the same PR whenever you bring something in: source, revision, license, and what changed.

## Browser board viewport

The browser's board shaders and render passes in `crates/app/src/native_viewport/`
adapt the plain triangle lighting, vertex layout, depth bias and supersampling
resolve from SolidCraft's `crates/viewport-gpu/shaders/viewport.wgsl` and
`crates/viewport-gpu/src/view.rs` at `dd93d97dabb9425838c3523bcd2a2a827ea37c09`
(MIT OR Apache-2.0). The browser draws the shared board mesh without preparing
the studio lighting tables used for material finishes.

## Electronics icons

The five SVGs in `crates/chrome/assets/electronics` are original artwork by
@travle1 and Codex for the [Electronics preview](https://github.com/travle1/solidcraft/blob/deab64b67ad0518819d02b0777b48cda2cbafeb2/attribution/pending/electronics-preview.md)
(MIT OR Apache-2.0). PCBcraft registers the unchanged workspace and copper tool
masters from `crates/look/icons/design/svg/{workspace,model}` through the pinned
toolkit's icon extension because its standard set lacks these electronics symbols.

## Split view presentation

The focused canvas, compact view label and inset peer cards adapt the layout
in SolidCraft's `crates/ui-egui/src/view_tiles.rs` at `dd93d97dabb9425838c3523bcd2a2a827ea37c09`
(MIT OR Apache-2.0). PCBcraft uses its existing view identities, canvas grids,
panel placement and window transfer logic with the shared toolkit's panel surfaces.

## SolidCraft v0.62.0 library consolidation

The shared UI, viewport/rendering, vendored egui/winit patches and six direct
SolidCore dependencies use [SolidCraft v0.62.0](https://github.com/tangency-labs/solidcraft/releases/tag/v0.62.0),
commit `dd93d97dabb9425838c3523bcd2a2a827ea37c09`. This replaces the split
`de3c68956eebed3aa0ac0ba26e91492fa6adaea8` UI and
`f8c2d0d9db0c64e53e885526fed3247143da1c09` kernel dependency pins. Historical
source ports and independently copied assets below retain their recorded revisions.

Board outline dimensions use the unmodified `solidcraft-sketch` (MIT OR Apache-2.0) and
`cad-values` (Apache-2.0) libraries at the same revision. PCBcraft
maps board geometry to sketch dimension frames and paints the resulting
lines, arrows and labels with the board theme. The sketch dependency uses
no default features. Corner rounds use the same revision’s unmodified
`cad-geom` (Apache-2.0) sketch corner construction through the planar adapter.
The sketch solver maintains tangent joins during radius edits.

The release's Rust UI code, theme tokens and icon parser are MIT OR Apache-2.0;
SolidCore retains its Apache-2.0 NVIDIA notices. `solidcraft-look` includes MIT/Apache
code, interface SVG artwork under `LicenseRef-SolidCraft-Brand`, and IBM Plex fonts
under OFL-1.1. The exact [Brand Licence](https://github.com/tangency-labs/solidcraft/blob/v0.62.0/LICENSE-BRAND)
is retained in `crates/chrome/assets/shared-ui/SOLIDCRAFT-BRAND-LICENSE` and shown
in About alongside the previous shared-UI licence and font notices. PCBcraft's
locally authorized official Tangency Labs adoption, recorded below, continues to
apply; the unanswered external request #14690 is not described as a grant.
PCBcraft keeps its own branding. No SolidCraft executable or mechanical document
engine becomes a prerequisite for PCB editing.

The local egui-winit patch also carries the release's macOS
`TitlebarButtonsHidden` viewport-command handler from
`vendor/egui/crates/egui-winit/src/lib.rs` (MIT OR Apache-2.0). Its original empty
clipboard completion and test seams are retained. PCBcraft's narrative update
log composes the shared list frame and scroll area because the release's
`report_list` owns table columns. Ribbon overflow adapts the shared `Item` model
while keeping host command identities and icon painters.

## Pan, Orbit & Zoom navigation modes

The toggleable pointer-motion Pan, Orbit, and Zoom navigation modes in
`crates/app/src/nav_mode.rs`, their shortcut and `Escape` dispatch in
`crates/app/src/lib.rs`, their per-view toggle state on `EditorView`, their
2D/3D camera integration in `crates/app/src/canvas_camera.rs` and
`crates/app/src/render_workspace/native.rs`, their `view.pan_mode`,
`view.orbit_mode`, and `view.zoom_mode` window commands in
`crates/app/src/window_commands.rs`, and their headless test coverage in
`crates/app/tests/nav_modes.rs` are ported from
[SolidCraft](https://github.com/tangency-labs/solidcraft) PR `#17749` (merge
`5289c54ad9c645cd8babc68cdd191de520ed05a7`, unchanged at
`03d0ab931e0c443e036e8c33328d01dd95cb34a1`, Copyright (c) 2026 SolidCraft
contributors, MIT OR Apache-2.0). PCBCraft adapts the modes across Schematic,
PCB Layout, Symbol/Footprint Library Editor, Fabrication/Manufacturing preview,
and 3D Render panes, honors PCBCraft's `Preferences::navigation` zoom
direction, speed, and anchor settings, keeps Orbit Mode a no-op on 2D canvases,
leaves all default shortcuts unassigned, and copies no `LICENSE-BRAND` artwork
or SVGs.

## Centralized keyboard shortcut registry and editor UI

The keymap core and interactive Preferences → Shortcuts editor in
`crates/app/src/keymap.rs` (sparse override model, `MAX_KEYS` cap, canonical
chord parsing and formatting, Windows AltGr normalization, workspace-scoped
conflict rules, reserved-key guards, binding mutations, sparse JSON persistence,
`Recorder` click-to-record state machine, and grouped `keymap::page` UI) and
its Preferences snapshot/footer lifecycle in `crates/app/src/preferences.rs`
are ported from [SolidCraft](https://github.com/tangency-labs/solidcraft)
(`crates/ui-egui/src/keymap.rs` and `crates/ui-egui/src/prefs.rs`) at commit
`7cfef2ea6af42414ab48dc1e182523439ec364c3` (Copyright (c) 2026 SolidCraft
contributors, MIT OR Apache-2.0), using the already-pinned `solidcraft-ui-kit`
exports (now the v0.62.0 release pin above,
`dd93d97dabb9425838c3523bcd2a2a827ea37c09`) through
`crates/chrome/src/shortcuts.rs`. PCBCraft adapts the scopes to `Everywhere`,
`Schematic`, `Board`, and `LibraryEditor`, supplies its own shortcut catalog
and `pcbcraft.shortcuts` storage key, omits SolidCraft's CAD keyboard profiles,
profile import/export, and CAD-only options, and copies no `LICENSE-BRAND`
artwork or SVGs.

## Blacksmith sponsorship banner

The README uses the unmodified [Blacksmith sponsorship banner from SolidCraft](https://github.com/tangency-labs/solidcraft/blob/66951921a15d8b184251416b96c3262ae7c2c133/docs/sponsors/blacksmith-ci-powered.png).
The banner is used to recognize PCBcraft's CI sponsorship. The Blacksmith logo
and brand remain Blacksmith's.

## Bottom-right frame-rate counter and frame-time details

The bottom-right FPS readout, EWMA smoothing, zero-wake idle repaint discipline,
pane-avoidance layout (`beside_panes`), 240-frame bar graph and 9-bucket
frame-time histogram in `crates/chrome/src/frame_rate.rs` are ported from
[SolidCraft](https://github.com/tangency-labs/solidcraft) at revision
`7cfef2ea6af42414ab48dc1e182523439ec364c3` (`crates/ui-egui/src/frame_rate.rs`,
MIT OR Apache-2.0, copyright 2026 SolidCraft contributors), alongside the
`show_frame_rate` and `frame_rate_details` preference semantics from
`crates/ui-egui/src/prefs/fields/graphics.rs` and `crates/ui-egui/src/prefs/graphics.rs`.
PCBCraft adapts the module to `crates/chrome` with explicit workspace, card,
navigation-bar and telemetry inputs; removes SolidCraft's 3D triangle,
line-segment, draw-call and scene-build rows; wires Preferences under
Appearance; and publishes PCBCraft UI automation handles (`viewport:frame_rate`,
`viewport:frame_details`, `prefs:show_frame_rate`, `prefs:frame_rate_details`).
No SolidCraft brand assets, icons or dependency pin changes were imported.

## Planar copper intersections

PCBcraft uses the segment intersection, spatial index and parallel offset APIs of [Cavalier Contours 0.9.0](https://github.com/jbuckmccready/cavalier_contours) (MIT OR Apache-2.0) to intersect and offset straight lines and circular arcs. PCBcraft owns the material classification, contour assembly and SolidCore fallback in its geometry adapter.

Native copper fills use [Rayon 1.12.0](https://github.com/rayon-rs/rayon) (MIT OR Apache-2.0) to share a bounded worker pool across independent geometry calculations.

## STEP length units of a read body

The rule in `crates/geometry/src/kernel.rs` that finds which representation
context a read STEP body takes its length unit from (`representation` and
`length_units`) follows the private item index of the STEP reader in
[SolidCraft](https://github.com/tangency-labs/solidcraft)
(`solidcore/crates/solidcore-step/src/topology.rs`) at the pinned commit
`dd93d97dabb9425838c3523bcd2a2a827ea37c09` (Copyright (c) 2026 SolidCraft
contributors, MIT OR Apache-2.0), so the unit PCBcraft reports is the unit that
reader applied. The unit factor itself comes from the reader's public
`units::context`.

## Mouse drag navigation

The optional middle-button drag zoom and right-button drag pan in
`crates/app/src/canvas_camera.rs`, their Preferences options and their Shortcuts
entries adapt the canvas navigation in Coline `crates/ui-egui/src/canvas.rs` at
revision `bdd89dfb371e622f9ba94f368190c8c086d170d6` (MIT OR Apache-2.0, Rogier
Colijn). PCBcraft applies the gestures to its own camera, wheel-transition,
mirrored-view, selection and settings code: dragging up with the middle button
zooms in about the press point, dragging down zooms out, and an optionally
enabled right-button drag pans. The existing middle-button pan and right-button
selection remain the defaults, a right-click still opens menus, and the zoom
speed and reverse-direction settings also apply. No Coline UI, camera,
dependency or saved-format code was imported.

## PCB layout empty state

The boardless workspace introduction is original PCBcraft composition requested
by @travle1. It reuses the qualified pinned Craft feature surface, typography,
buttons and theme tokens through `crates/chrome`. The pinned toolkit has no
workspace onboarding component, so chrome composes those primitives into a
bounded, scrollable introduction. First-board setup stages physical settings until
Apply; the original shared creation command adopts validated settings and board
ownership in one edit. Its setup navigation reuses the existing shared disabled
controls before board-local rules are available. No dependency, artwork or native format changed.

## Sheet paper

The ISO A paper sizes and the landscape/portrait size rule in
`crates/engine/src/sheets/page.rs` are ported from Coline
(`crates/format/src/sheet.rs`, `PaperFormat` and `SheetSize`) at revision
`bdd89dfb371e622f9ba94f368190c8c086d170d6`, MIT OR Apache-2.0. PCBcraft's version
uses Y down, places the paper by its top-left corner, stores JSON rather than
Coline's format, and adds adoption around existing drawings. The paper backdrop,
palette scopes and Browser Paper menu are original PCBcraft work built on the
shared Craft menu rows. No other code was copied.

## Sheet and project parameters

The parameter naming rule, list limits, `@scope.Name` reference parser, nested
resolver and the `parameter.set`/`parameter.list`/`parameter.resolve` command shapes
in `crates/engine/src/parameters.rs` are ported from Coline
(`crates/format/src/parameter.rs`, `crates/model/src/params.rs` and
`crates/engine/src/commands/parameters.rs`) at revision
`bdd89dfb371e622f9ba94f368190c8c086d170d6`, MIT OR Apache-2.0. PCBcraft's version
keeps only the project, sheet and instance scopes, adds standard sheet values that
default to the project's, refuses writes to built-ins, matches names without case
when editing, and stores JSON in project/22 and sheet/9. The Properties table is
original PCBcraft work built on the shared form fields, including the pinned
Craft text field's inherited-value hint, context menu and focus behavior.

## Sheet templates

The Default template's title block in
`libraries/basic-frames/templates/default.r1.json` (a 120 × 28 mm block with four
7 mm rows, a split 70 mm from its left edge, and the Title, Project, Sheet,
Company, Page, Drawn by, Rev and Date fields with their parameter references) and
the template validation limits in `crates/engine/src/sheets/template.rs` are ported
from Coline (`crates/sheet/src/template.rs` and
`crates/format/src/library/template.rs`) at revision
`bdd89dfb371e622f9ba94f368190c8c086d170d6`, MIT OR Apache-2.0. PCBcraft's version
uses Y down, places items from a paper corner so one template fits every paper
size, stores JSON, and fixes the value columns instead of measuring label widths.
The zone band, its markers, the frame renderer and the Browser Frame menu are
original PCBcraft work.

## QR code encoding

[QR code drawings](docs/pcb/qr-codes.md) are encoded with `qrcodegen` 1.8.0 (MIT, Project Nayuki),
an unmodified crates.io dependency pinned by Cargo.lock. It has no dependencies of its own. The
merging of squares into printed rectangles is original PCBcraft work.

## Layer-aware spatial queries

The #244 implementation uses `geo-index` 0.4.0 (MIT OR Apache-2.0), pinned by
Cargo.lock, for immutable packed Hilbert R-trees. Its published API documentation
at https://docs.rs/geo-index/0.4.0/geo_index/rtree/ was consulted; no source was
copied. `rstar` 0.14.0 (MIT OR Apache-2.0) is a benchmark-only alternative, using
its published bulk-loading API. Both packages are unmodified and retain their
upstream package notices. Dependency source/license/ban checks qualify their
locked dependency closure under deny.toml.

The layer grouping, bounded session cache, disposable overlay and original
BVH/grid comparison prototypes are PCBcraft work under MIT OR Apache-2.0.
The curve/diagonal stress generator uses original analytic geometry and synthetic
intent tags; its output is not an imported EDA design or native curve contract.
Algorithm background was read in Flatbush's published README
(https://github.com/mourner/flatbush) and Box2D's dynamic-tree documentation
(https://box2d.org/documentation/group__tree.html); neither implementation was
copied or linked. No EDA implementation, artwork or project-format change is added.

## Intentional no-connect markers

Logical terminal and wire-end intent, captured electrical-type evidence, shared
commands, bounded diagnostic inspection and project/19 plus sheet/8 storage are original MIT OR
Apache-2.0 PCBcraft work for #285. The attachment-centered X, larger X cursor and lead-and-cross ribbon
glyph are original geometry; the pinned Craft kit has no electronics no-connect
command glyph, so
the host draws that mark and its selection outline while reusing existing
ribbon, menu, modal, filter checkbox and control adapters. Stable marker
selection and atomic intent deletion are original PCBcraft work; the blue mark
color is a separate host canvas token. The shared immutable no-connect attachment
policy and magnetic-target suppression are original engine/view-cache changes;
no external implementation or dependency was introduced. Wire-end X dragging
reuses the existing junction reshape/departure path and shared move command;
placement selection cleanup reuses view-owned selection/counterpart routing.
Selected-wire and multi-item M pickup reuse the existing bounded group translation
command, revision/filter guards and preview rather than adding another movement transaction.
The explicit disconnected group candidate partitions only selection-boundary contacts
through the existing wire allocator; G and held group dragging retain connected movement.
Interaction follows the published
[KiCad schematic editor manual](https://docs.kicad.org/10.0/en/eeschema/eeschema.html),
consulted November 12, 2026. Tests use shared commands, original starter/native
example definitions and production codecs; no external EDA implementation,
artwork, fixture, dependency or library data was incorporated.

## Schematic overlap visibility

The drawing-bound warnings, view-owned candidate cache and stacked-symbol context
chooser are original PCBcraft code using the existing Craft menu rows, fonts,
tokens and semantic state badge. The canvas badge adapter uses the pinned kit's
warning presentation and leaves positioning and overlap counts in PCBcraft.
The public [KiCad 9 schematic editor manual](https://docs.kicad.org/9.0/en/eeschema/eeschema.html)
was consulted for its selection-clarification workflow; no implementation source,
artwork or library asset was used. Regression schematics use shared native commands.
No dependency, saved-format or electrical connectivity rule was added.

## Component fields and text placement

Component metadata, population/exclusion intent, per-unit field appearance and
independent canvas text dragging are original PCBcraft work under MIT OR
Apache-2.0, built on the existing shared property command, Craft controls and
egui text painting. Travis Lowe's supplied Symbol Properties screenshot and
reported behavior informed the scope. No KiCad implementation, library data,
icons or artwork were used. Generic resistor/capacitor revision 3 changes only
the original starter definitions' default values; revisions 1 and 2 remain
available for existing projects. No dependency was added. The consolidated General form, shared fixed action footer,
power-marker inspector and per-marker net-name appearance are original extensions
of the same code, informed by Travis's usability feedback and supplied screenshots.
Physical text sizing uses the existing camera and nanometre model; no external
implementation or artwork was consulted for these fixes.

## Pane dragging between native windows

The pane-header drag gesture, instance-local drop targets and explicit destination
docking are original PCBcraft work under MIT OR Apache-2.0, using the existing
egui input, viewport and Craft chrome APIs. The user's supplied screenshot informed
which header receives the gesture; no image assets, external implementation or
dependencies were imported. Project documents and history remain owned by the
existing application session. The animated docking regions and highlighted
destination rows are original Craft chrome presentation,
using the same instance-local gesture and command handlers. The leading header
Dock button and press-anchored destinations address the user-reported partially
off-screen host layout; they introduce no external artwork or source. Pane-slot
reordering and revision-checked `view.reorder` are original presentation code.

## Selection filters

The right-hand Selection filters card follows Travis Lowe's original FigCraft
exports `01-schematic-overview.png` (SHA-256
`ae02dbd7b0d9f60c535a4755f7930ef318b4deead1e6c30f463a86dee18ec4ba`)
and `03-layout-top.png` (SHA-256
`e86739bdbffbbff0ea5bd47995642fb4febc750e84fe7841615968f8221663a7`)
in `designs/exports/workspaces-2026-10-30/`, reviewed November 7, 2026.
The implementation is original MIT OR Apache-2.0 work using existing Craft
cards, theme roles and egui input/accessibility primitives. No design files or external assets are
imported. Unsupported selection categories remain disabled; the live controls
and local arrangement state are independent of electrical documents.

The contextual-card docking primitive is original MIT OR Apache-2.0 work,
following the existing Parts library's qualified drag-to-float, edge snapping
and position-menu interaction. It reuses the Craft frame, palette, typography
and popup controls. Panel positions are presentation data; no project format,
external dependency or artwork is added.

## Board Outline drawings

The layer-addressed drawing model, commands, native board version 9 codec, canvas
tools and ribbon glyphs are original PCBcraft work under MIT OR Apache-2.0.
The earlier local rectangle codec remains for read compatibility. Layer-based
board-boundary terminology was checked against the published [KiCad 10 PCB Editor
manual](https://docs.kicad.org/10.0/en/pcbnew/pcbnew.html#board_outlines_edge_cuts),
consulted November 7, 2026. No KiCad implementation, fixtures, icons or artwork
were used.

The subsequent Board Outline terminology update is original PCBcraft work over
these existing tools and commands. Earlier default layer names remain saved as
authored and display as Board Outline in the canvas controls; custom layer names
remain unchanged. When that display mapping would give distinct layers the same
label, the controls retain their saved names so each choice remains identifiable.
No external source, asset, dependency or native-format change was introduced for
this update.

PCBcraft Next's original workspace documentation and the existing FigCraft exports
`03-layout-top.png` and `pcb-workspace.png` were reviewed as visual references
for grouped Layers and canvas drawing. No board geometry, project fixtures or
implementation code was imported from those references. The hosted Next demo
could not be opened in this environment; that review is limited to the local
documentation and exported visuals. This slice implements straight paths and
rectangles without closure, edge-clearance or manufacturing validation.

## Copper layer membership and personal colors

The engine's resolved pad-layer contract, local board/layer color settings and
GUI/live-control integration are original PCBcraft work under MIT OR Apache-2.0.
The form uses the existing Craft modal, typography, fields and action buttons,
with egui 0.36.2's color picker through its public API. No new dependency or
external artwork is imported. Front/back colors retain the shared board palette;
the alternate internal-layer green is an original palette extension. Color
choices are presentation settings and make no material/manufacturing claim.

Copper selection reuses PCBcraft's existing layer-color emphasis helper for
tracks and through vias, matching footprint pads without accent outlines. This
is original PCBcraft drawing work; no new controls, artwork or dependencies were added.

## Layer controls

The active-layer selector, full-row activation, active arrow and independent
visibility behavior were checked against the published [KiCad 10 PCB Editor
manual](https://docs.kicad.org/10.0/en/pcbnew/pcbnew.html#layer_controls) and
[Altium Designer's layer-view documentation](https://www.altium.com/documentation/altium-designer/pcb/your-view-of-the-board),
consulted November 7, 2026. These are behavioral references only; no implementation,
icons or artwork were copied. The controls reuse PCBcraft's existing themed
choice field, Browser tree rows, cards, typography and palette.

The layer-key patch in the ribbon and its popup uses the existing themed combo
control with reserved label space and shared palette keys. Technical-layer
color overrides extend the same local board/layer settings as copper. The keyboard
bindings were checked only against the published [KiCad 10 PCB Editor manual](https://docs.kicad.org/10.0/en/pcbnew/pcbnew.html#actions_reference),
consulted November 7, 2026: +/− for next/previous and PgUp/PgDn for front/back copper.
Picker-order traversal and shared view dispatch are original PCBcraft work. An
incidental excluded search result and the user's subsequent manual-only approval
are recorded in [the source-boundary note](docs/source-boundaries/2026-11-07-layer-shortcut-search.md);
that result was not used as an implementation reference.

The per-layer eye at the right follows Travis Lowe's original FigCraft rendering
in `designs/pcb-workspace.png` and the eye construction in
`designs/grouped_pcb_layers.py` (SHA-256
`d213a6c0eb8ef4995225715c5af3f458339f4696bd7e04a9498751c716e7bfe2`),
reviewed November 7, 2026. The outline stays visible, a pupil indicates shown and
a slash indicates hidden. Its original vector geometry is adapted to the app's
existing theme roles and metrics; the design files remain unchanged.

## Named nets and power markers

The local/global/power/ground model, engine commands, sheet/3 records and chrome
vector drawings are original PCBcraft work. Scope, value-based supply names and
L/Ctrl+L/P controls were checked against the published
[KiCad 10 Schematic Editor user manual](https://docs.kicad.org/10.0/en/eeschema/eeschema.html)
(Labels, Power symbols and Actions reference, consulted November 7, 2026).
No KiCad implementation, symbol library data, icons or artwork was read or copied.
This slice adds no third-party dependencies or bundled assets.

The additional flat-bar power drawing, its catalog preset and the direct Ground
ribbon action/glyph are original PCBcraft work using the same named-net model
and Craft painters. The existing qualified Power ribbon icon informed the requested
flat-bar treatment; no external source, artwork or dependency was added.

## Adapted from SolidCraft

[SolidCraft](https://github.com/tangency-labs/solidcraft), revision `a43cd99e554de879e2abd548f67ca963919823b0`. Copyright (c) 2026 SolidCraft contributors. MIT OR Apache-2.0, the same texts as [LICENSE-MIT](LICENSE-MIT) and [LICENSE-APACHE](LICENSE-APACHE).

| PCBCraft file | SolidCraft source | What changed |
|---|---|---|
| `crates/chrome/src/theme.rs` | `assets/styles/ui/palettes.rs`, `crates/ui-egui/src/theme.rs` | Kept the core palette values, token names and widget styling. Dropped theme files and color vision modes. Added canvas and error tokens. |
| `crates/chrome/src/fonts.rs` | `crates/ui-egui/src/fonts.rs` | Kept the Plex setup, at two weights. Dropped language fallbacks and overrides. |
| `crates/chrome/src/menu.rs` | `crates/ui-egui/src/ui_kit/menu.rs` | Kept the popup surface and row layout. Dropped icons, flyouts, checks and translation. |
| `crates/mcp/src/server.rs` | `crates/mcp/src/server.rs` | Kept the JSON-RPC framing and MCP lifecycle. Replaced the instructions and resources. Dropped file path scoping, since no tool touches files yet. |
| `crates/mcp/src/backend.rs`, `crates/mcp/src/tools.rs` | same paths | Kept the `Backend` seam and tool annotations. Wrote new tools over PCBCraft's commands. |
| `apps/pcbcraft-web/` | `apps/solidcraft-web/` | Kept the Trunk setup, page layout and web runner start. Dropped offline use, installing, files and URL launch options. |
| `apps/pcbcraft-web/index.html` loading screen, `dismiss_loading` in `apps/pcbcraft-web/src/main.rs` | `assets/styles/web/loading.css`, `dismiss_loading` in `apps/solidcraft-web/src/main.rs` at `de3c68956eebed3aa0ac0ba26e91492fa6adaea8` | Kept the fade-out class, the minimum time before dismissal and the timed removal. Inlined PCBCraft's own animated logo; SolidCraft's artwork is not used. |
| `crates/engine/src/board/dxf/writer.rs` | `crates/io/src/dxf_out.rs` at `dd93d97dabb9425838c3523bcd2a2a827ea37c09` | Kept the AutoCAD 2000 file skeleton: classes, symbol tables, blocks and objects. Entities, layers, units and number formatting are PCBCraft's own. |
| `.github/workflows/`, `deny.toml`, `rustfmt.toml`, `clippy.toml` | same paths | Cut down to what PCBCraft needs. `deny.toml` adds the license allow list. |
| `crates/storage/src/recovery.rs` | `crates/engine/src/recovery.rs` at `73bdb6cdd39efc3899fb54e7217289a630a89efe` | Kept the per-user recovery folder rules, the override variable and the `<id>` entry with its held lock. Added the edit journal; dropped the legacy folder copy and reopen marker. |

The sheet stage in `crates/chrome/src/paper.rs` (`stage_and_paper`, `stand_off`,
`toward`, `lightness` and `STAND_OFF`) ports SolidCraft's drawing sheet colours in
`crates/ui-egui/src/drawing_sheet_page.rs` at revision
`de3c68956eebed3aa0ac0ba26e91492fa6adaea8` (MIT OR Apache-2.0, copyright 2026
SolidCraft contributors). Kept the lightness measure, the stand-off distance and
the order in which the stage, then the paper, moves. PCBcraft applies it to a
shared theme's sheet paper and viewport when it builds its drawing tokens, and
draws its own offset shadow instead of the toolkit's popup shadow.

The Floating and Compact **Panel style** in `crates/chrome/src/workspace.rs`,
`crates/chrome/src/workspace/panels.rs` and
`crates/chrome/src/workspace/catalog.rs` adapts SolidCraft's Panel style
preference in `crates/ui-egui/src/prefs/interface.rs` and the shared
floating/compact container selection in `crates/ui-kit/src/panel_host.rs` and
`crates/ui-kit/src/container.rs` at revision
`73bdb6cdd39efc3899fb54e7217289a630a89efe` (MIT OR Apache-2.0, copyright (c)
2026 SolidCraft contributors). Kept the Floating/Compact labels, the Floating
default and the shared container choice. PCBcraft owns the persisted setting,
publishes it as the toolkit's `LayoutMode`, retains its own panel placement,
drag, resize and collapse behavior, and applies the style to the ribbon,
workspace tile and edge-anchored cards; SolidCraft's application panel runtime
and saved workspace layouts are not imported. The toolkit revision was already a dependency, so this adds no
package or third-party content.

The canvas navigation bar in `crates/chrome/src/canvas_navigation.rs` (#773)
follows SolidCraft's bottom navigation bar in `crates/ui-kit/src/nav_bar.rs` and
its catalogue in `crates/ui-egui/src/navigation_slots.rs` at revision
`de3c68956eebed3aa0ac0ba26e91492fa6adaea8` (MIT OR Apache-2.0, copyright (c)
2026 SolidCraft contributors). It measures the bar with the pinned toolkit's
`nav_bar_layout::measure` and draws its surface, buttons and More menu with the
toolkit's navigation components. PCBcraft adapts the hover delay and placement
from `crates/ui-kit/src/navigation_menu.rs` and uses the standard toolkit tooltip
frame. The per-slot loop gives disabled buttons the proper input state. PCBcraft supplies its own four
zoom slots and leaves out the customisable bar and its context menu. The
`zoom_in`, `zoom_out` and `zoom_selection` masters in
`crates/chrome/assets/navigation/` keep the magnifier of SolidCraft's
`crates/look/icons/design/svg/flat/zoom.svg` at the same revision and add a
plus, a minus or a filled square. The toolkit and look revision was already a
dependency, so this adds no package.

The theme picker in `crates/chrome/src/theme_picker.rs` (#1035) follows the
host composition of SolidCraft's Appearance theme browser in
`crates/ui-egui/src/prefs/theme_picker.rs` and its import handling in
`crates/ui-egui/src/prefs.rs` (`import_theme`, `remove_theme`) at revision
`de3c68956eebed3aa0ac0ba26e91492fa6adaea8` (MIT OR Apache-2.0, copyright (c)
2026 SolidCraft contributors). Kept: cards drawn from each theme's resolved
tokens, the 20:1 high-contrast mark, revealing the theme in use when the picker
comes back into view, importing through `theme_files::parse` and `add`, and an
imported theme's removal handing over to its base. PCBcraft offers System, Dark
and Light as cards, leaves out the Day/Night slots, filters, carousel, export,
paste, drop, follow and theme options, and keeps its own canvas and layer
colours. The built-in theme files and the picker parts come from the pinned
`solidcraft-look` and `solidcraft-ui-kit`, already dependencies under the
licence recorded in [the shared UI migration notes](docs/design/shared-ui-migration.md#source-and-licence-record),
so this adds no package.

The theme-matched PCB canvas schemes in `crates/chrome/src/canvas_scheme_themes.rs`
(#1074) copy no colours into PCBcraft's source. At first use they read the
built-in theme files of the pinned `solidcraft-look`
(`solidcraft_look::themes::BUILTIN`, same revision and licence as above) and map
named theme colours to canvas items; the scheme names and IDs are the themes'.
No theme file, palette or other asset is added.

`crates/craft-agents/` recreates SolidCraft's agent chat core from
`crates/ui-egui/src/agent_chat/` at `c553365a2197a689e749389a6fbf707a38df9b61`
(MIT OR Apache-2.0, copyright (c) 2026 SolidCraft contributors) until SolidCraft
extracts it as a shared library:

| PCBCraft file | SolidCraft source | What changed |
|---|---|---|
| `acp.rs`, `acp_client.rs`, `api_client.rs`, `backend.rs`, `discover.rs`, `markdown.rs`, `process.rs` | same names in `agent_chat/` | Client, bridge and tool names, token variable and system note are PCBCraft's. The MCP bridge runs `pcbcraft-cli mcp --connect PORT --token-file FILE --wait SECONDS`, with the live endpoint's credential in a private file as SolidCraft's token file keeps it, not in its environment. |
| `agents.rs` | `agent_chat/agents.rs` | Agent settings are an `AgentPrefs` value instead of SolidCraft's window state and preferences; `short_command` moved here from `panel.rs`. |
| `i18n.rs`, `lib.rs` | `i18n.rs`; `agent_chat/mod.rs` | English messages for the keys these modules use; the model id limits and a small `ControlRequest`. |

The Assistant in `crates/app/src/assistant.rs` and `assistant/` is a lighter rewrite of
SolidCraft's chat panel, state and gate at the same revision: `chat.rs` follows
`agent_chat/mod.rs` and `gate.rs` (conversation items, permission questions and holding tool calls
for Allow, Always allow or Deny under the Ask, Edits and All modes), and `settings.rs` follows
`agent_chat/settings.rs` (agents found, added and not installed, Test, default and per-agent
modes). The gate's rules are PCBCraft's own command namespaces, and the UI uses PCBCraft's chrome.
`assistant/host.rs` adapts SolidCraft's `agent_http` and `Keychain` from `apps/solidcraft/src/main.rs`
at the same revision: HTTPS through `ureq` and `rustls` with the platform's certificates, no
redirects, a bounded response, and keys in the system keychain through `keyring`.
The chat's token file (`write_token_file` and `restrict_to_user` in `assistant/chat.rs`) adapts
`write_token_file_with` and `restrict_to_user` from SolidCraft's `crates/engine/src/control_auth.rs`
at the same revision: an owner-only file on Unix, and on Windows `icacls` replacing the empty file's
inherited permissions before the secret goes in. PCBCraft calls `icacls` by its full path, keeps the
file in its own temporary folder, and writes no token when `icacls` fails or times out.

The local transport in `crates/craft-control/` follows the first-request token
and loopback design in SolidCraft's
[`control_server.rs`](https://github.com/tangency-labs/solidcraft/blob/ffc84dbe2e35af7d2eae302d42953271ef7a72b7/apps/solidcraft/src/control_server.rs)
and [control protocol](https://github.com/tangency-labs/solidcraft/blob/ffc84dbe2e35af7d2eae302d42953271ef7a72b7/docs/control-protocol.md)
at `ffc84dbe2e35af7d2eae302d42953271ef7a72b7`, copyright (c) 2026 SolidCraft
contributors, MIT OR Apache-2.0. The crate reuses PCBCraft's stdio framing
and leaves token distribution, discovery, and command dispatch to its callers.

The `ui.screenshot` queue in `crates/app/src/ui_automation/screenshot.rs` follows
the timing of `Shots` in SolidCraft's
[`crates/control-egui/src/screenshot.rs`](https://github.com/tangency-labs/solidcraft/blob/ec363a78f39eb341e27e6a25d32a25fc31c239c9/crates/control-egui/src/screenshot.rs)
at `ec363a78f39eb341e27e6a25d32a25fc31c239c9`, copyright (c) 2026 SolidCraft
contributors, MIT OR Apache-2.0: a frame is asked of the window no sooner than
150 ms and three paints after the request, a view still moving is taken half a
second later, and a request with no frame by its deadline is answered with why
(eight seconds there, four here). PCBCraft captures the main editor window only,
fixes the crop and model mapping from the same paint's geometry, crops, scales
and encodes off the editor thread, and returns the PNG inline instead of saving
it to a path.

The desktop live MCP setup follows the explicit per-window connection and
copyable configuration in PCBcraft Next's `docs/mcp.md` at the revision below.
PCBCraft's adapter dispatches directly through the shared editor session and
the window's own view and window handlers.


The integrated Linux title bar and ribbon dimensions follow SolidCraft's
`crates/ui-egui/src/titlebar.rs` and `crates/ui-egui/src/toolbar.rs` at
`796b7c40d380e22f00a0e45a0a48292b1756620d` (MIT OR Apache-2.0,
copyright (c) 2026 SolidCraft contributors). PCBCraft uses its own compact
window controls and schematic tool groups.
The unsaved-changes question in `crates/app/src/unsaved.rs` follows SolidCraft's
close prompt in `crates/ui-egui/src/documents.rs` and `apps/solidcraft/src/main.rs`
at `c553365a2197a689e749389a6fbf707a38df9b61` (MIT OR Apache-2.0, copyright (c)
2026 SolidCraft contributors): the "Save changes to {name}?" wording, the
Save/Don't Save/Cancel answers, and cancelling the window's close request until
the question is answered. PCBCraft asks about its one open project, waits for
a running file operation, and also asks before New Project and Open.
The filled Save and Report a bug glyphs use the shapes from
`assets/icons/ui/design/svg/flat/save.svg` and `flat/bug_report.svg` at the
same revision, drawn with the active theme colors.

The in-app Assistant follows SolidCraft's desktop chat workflow from
`docs/agent-chat.md` at `bd3053f57be8b862abccc4691156e1865138f490`
(MIT OR Apache-2.0). The header, agent switcher, connection actions,
dock drag preview, keyboard shortcuts and native pop-out adapt
`crates/ui-egui/src/agent_chat/panel.rs` at the same revision. The app bar
entry follows its launcher beside Preferences. The AI preferences page and
Add agent dialog adapt the availability, agents, panel, and startup sections
of `crates/ui-egui/src/agent_chat/settings.rs` at that revision. PCBcraft
profiles use its Codex and Claude Code CLI connections. The status pill, pinned composer and user bubble
adapt the presentation primitives from `crates/ui-egui/src/ui_kit/assistant.rs` to PCBCraft's theme.
Copyright (c) 2026 SolidCraft contributors. The bottom-right drawer and explicit Apply and Discard
follow PCBcraft Next's `docs/assistant.md` at the revision below. The launcher
draws a simplified, theme-colored version of SolidCraft's
`assets/icons/ui/design/svg/flat/assistant.svg` at
`c553365a2197a689e749389a6fbf707a38df9b61` (MIT OR Apache-2.0), as used in
the PCBcraft Next launcher. The Codex and Claude Code process adapters are
implemented in PCBCraft.

The panic guard in `crates/geometry/src/guard.rs` adapts SolidCraft's `guard` in
`crates/kernel/src/lib.rs` at `73bdb6cdd39efc3899fb54e7217289a630a89efe` (MIT OR
Apache-2.0, copyright (c) 2026 SolidCraft contributors). It keeps the
catch-and-report structure and the panic message, returns PCBcraft's
`kernel_internal` error code and drops the per-thread depth that SolidCraft's
crash reports use. The geometry crate's kernel-neutral API follows the same
boundary rule as SolidCraft's `solidcraft-kernel`: no kernel type in the public
API. The kernel dependency itself is described under
[Solid geometry kernel](#solid-geometry-kernel).

The board test `crates/geometry/tests/step_board.rs` adapts SolidCraft's
`crates/kernel/examples/step_board_fixture.rs` at
`73bdb6cdd39efc3899fb54e7217289a630a89efe` (MIT OR Apache-2.0, copyright (c)
2026 SolidCraft contributors). It keeps the package and pin dimensions, the pin
layout, the grid and the size set through environment variables. It defaults to
2 components instead of 500 so a test run stays short, calls `solidcore-ops` and
`solidcore-step` directly, leaves the package edges sharp, and reads the file
back to report the read time and peak memory. The STEP fixtures in
`crates/geometry/tests/fixtures/step` and their generator
`scripts/generate-step-fixtures.py` are original.

## Adapted from PCBcraft Next

PCBcraft Next, revision `568cd495397a91563e563e7163efb226d84fa83a`, MIT OR Apache-2.0. This is the independent prototype.

| PCBCraft file | PCBcraft Next source | What changed |
|---|---|---|
| `crates/engine/src/wire.rs`, `crates/engine/src/schematic/wiring.rs`, `crates/app/src/schematic_canvas/wires.rs`, `crates/app/src/lib.rs` | `docs/wire-editing.md`, `docs/desktop-guide.md` (behavior only) | Followed free-space route starts, orthogonal corners, elbow flipping, cancellation and placement/hover rotation. The explicit endpoint graph, format 3 codec and shared commands are new implementation; no prototype implementation was copied for this change. |
| `libraries/basic-components/symbols/led.json`, `crates/engine/src/schematic.rs` | `src/document.rs`, `src/definitions.rs`, `src/desktop/canvas.rs` | Adapted the original generic LED definition and drawing to the shared placement command. Preserved numbered terminals and identified their polarity in inspection. The drawing now lives in the starter library as nanometer strokes. |
| `libraries/basic-components/symbols/capacitor.json`, `libraries/basic-components/symbols/connector.json` | `src/document.rs`, `src/desktop/canvas.rs` | Added the original generic capacitor and two-pin connector with their names, reference prefixes and default values. Converted their point drawings to nanometer strokes in the starter library. |
| `crates/engine/src/lib.rs`, `crates/app/src/schematic_canvas.rs`, `crates/app/src/lib.rs` | `docs/implementation-status.md` (behavior only) | Followed the prototype's select, rotate, delete and reference/value editing behavior with new engine commands, a format 2 schema and canvas code. No prototype implementation was copied. |
| `crates/app/src/project_browser.rs`, `crates/chrome/src/workspace.rs`, `crates/app/src/lib.rs` | `docs/sheet-workflows.md`, `docs/desktop-guide.md`, `docs/ui-audit.md` (behavior only) | Followed the prototype's Browser tree (Project › Sheets › sheet › Symbols / Nets), with fold arrows separate from row clicks, sheet-local item lists that select without opening a drawer, and Capture/View ribbon tabs where tab changes never edit the project. The tree, tab strip, row glyphs and pick-to-center are new code; no prototype implementation was copied. Sheet creation and hierarchy now have independent upstream implementations. |
| `crates/app/src/parts_browser.rs`, `crates/chrome/src/workspace.rs` | `docs/implementation-status.md` (behavior only) | Followed the prototype's searchable parts browser with Small/Medium/Large/List views, click-to-place and drag-to-sheet placement. The card, thumbnails and drag handling are new code over the existing canvas painter; floating and snapping the panel are not ported. |
| `crates/engine/src/schematic/wiring.rs`, `crates/engine/src/lib.rs` | `src/document.rs`, `src/netlist.rs` | Adapted explicit terminal references and net traversal to the existing command session. This slice supports direct pin links on one schematic. |
| `crates/engine/src/schematic.rs`, `crates/engine/src/lib.rs`, `libraries/basic-components/symbols/resistor.json` | `src/document.rs`, `src/definitions.rs`, `src/session.rs` | Adapted nanometer coordinates, distinct component and symbol identities, and the procedural resistor definition to the existing session and command history. The resistor drawing now lives in the starter library. |
| `crates/app/src/schematic_canvas.rs` | `src/desktop/canvas.rs` | Adapted the schematic grid and resistor zigzag for the shared desktop and browser canvas. Pin endpoints come from the engine and drawing metrics live in `crates/chrome`. |
| `crates/app/src/schematic_canvas/camera.rs`, `crates/app/src/schematic_canvas.rs` | `src/desktop/canvas.rs`, `src/desktop/page.rs` | Adapted the viewport transform, pointer-anchored zoom, middle-button pan, and fit behavior to Tangency’s canvas and chrome. |
| `crates/app/src/schematic_canvas/wires.rs`, `crates/app/src/lib.rs` | `src/desktop/canvas.rs`, `src/desktop/mod.rs`, `src/desktop/wire_geometry.rs` | Adapted pin hit testing, the Wire tool shortcut, the cancelable preview, and a symmetric subset of the orthogonal display routes. Completed routes now dispatch through the shared `schematic.draw_wire` command. |
| `crates/app/src/net_inspector.rs`, `crates/app/src/lib.rs` | `src/desktop/nets.rs` | Adapted the revision-aware connectivity view to Tangency’s existing inspection output. The docked inspector shows connected groups and unconnected pins by symbol reference. |
| `crates/chrome/src/workspace.rs`, `crates/app/src/lib.rs` | `docs/specs/workspace-ui.md`, `docs/screenshots/schematic.png`, `assets/original/place-symbol.svg`, `assets/original/wire.svg` | Followed the schematic workspace layout and adapted the original Place Symbol and Wire paths for theme-colored egui drawing. |
| `crates/engine/src/persistence.rs`, `crates/app/src/project_files/` | `docs/specs/persistence.md`, `src/persistence.rs`, `src/desktop/mod.rs` | Adapted the bounded snapshot and file worker patterns. The Tangency codec uses a new schema and validates its own symbol, wire, and footprint references. |

The workspace ribbon and inspector card also reference SolidCraft's
`crates/ui-egui/src/toolbar.rs` and `crates/ui-egui/src/ui_kit/panel.rs` at
`c553365a2197a689e749389a6fbf707a38df9b61`, copyright (c) 2026 SolidCraft
contributors, MIT OR Apache-2.0. PCBCraft implements these controls in its own
chrome crate with the existing family theme tokens. The Schematic tile uses
the drawing glyph from `assets/icons/ui/design/svg/workspace/ws_drawing.svg`
at that same revision, rendered with theme colors in `crates/chrome/src/workspace.rs`.

The application bar follows the brand, quick actions and document title in
PCBcraft Next's `src/desktop/mod.rs` at the revision above. The former title-bar
mark adapted its original `assets/original/pcbcraft.svg`. The current logo in
`assets/branding/pcbcraft.svg` is original PCBcraft vector artwork selected by
@travle1 on December 7, 2026, under MIT OR Apache-2.0. It depicts three rounded
green/gold boards without traces. The title bar embeds that master; the desktop
SVG, 256 px PNG, macOS ICNS and Windows ICO are generated from it. No external artwork or
SolidCraft brand mark is included. See [the asset guide](assets/branding/README.md).
The right-side utilities follow SolidCraft's `toolbar.rs::app_bar`. The File
popup follows PCBcraft Next's `src/desktop/controls.rs` and `src/desktop/mod.rs`.
The glyphs in `crates/chrome/src/menu/icons.rs` are simplified,
theme-colored drawings based on SolidCraft's `assets/icons/ui/design/svg/`
masters `model/new.svg`, `model/open.svg`, `flat/save.svg`,
`flat/export_tray.svg`, `model/rename.svg`, and `flat/close.svg` at
`c553365a2197a689e749389a6fbf707a38df9b61`, copyright (c) 2026 SolidCraft
contributors, MIT OR Apache-2.0. The download arrow points into the tray.
The history arrows follow the family `flat/undo.svg` and `flat/redo.svg` at
the same revision.

The Home page follows SolidCraft's start page in `crates/ui-egui/src/home.rs`
and its surfaces in `crates/ui-egui/src/ui_kit/file_view.rs` at
`c553365a2197a689e749389a6fbf707a38df9b61`, copyright (c) 2026 SolidCraft
contributors, MIT OR Apache-2.0. `crates/chrome/src/home.rs` keeps the
navigation rail, back row, navigation rows, separators, tile grid and action
tile layout, and the `file_*` sizes come from `assets/styles/ui/palettes.rs`
at that revision. The `file_*` colours are derived from PCBCraft's palette the
way SolidCraft's `crates/ui-egui/src/theme_files.rs` fills them in for theme
files that leave them out, with a deeper hover on the light rail. PCBCraft omits
samples, recovery and export, stacks the rail above the
content at narrow widths, and wires the rows to its own project dialogs and
commands. The house glyph in `crates/chrome/src/menu/icons.rs` is a simplified,
theme-colored drawing of `assets/icons/ui/design/svg/flat/home.svg` at the same
revision.

The Help menu under the ? button (`crates/chrome/src/menu.rs::help`,
`crates/app/src/lib.rs::help_menu`) follows the rows and order of SolidCraft's
`crates/ui-egui/src/help.rs` at `c553365a2197a689e749389a6fbf707a38df9b61`
(MIT OR Apache-2.0, copyright (c) 2026 SolidCraft contributors), keeping the
rows PCBCraft has: About, Keyboard Shortcuts, Report an Issue and Connect AI
assistants, which opens PCBCraft's own local connection dialog.

The Preferences window in `crates/chrome/src/settings.rs` follows SolidCraft's
paged window and page sidebar in `crates/ui-egui/src/ui_kit/panel.rs`, its
footer order in `ui_kit/actions.rs`, its settings heading, section and row
layout in `ui_kit/preferences.rs` and `ui_kit/layout.rs`, and its search in
`crates/ui-egui/src/prefs_search.rs` at
`c553365a2197a689e749389a6fbf707a38df9b61`, copyright (c) 2026 SolidCraft
contributors, MIT OR Apache-2.0. Kept: the sidebar and body geometry, OK and
Cancel with Apply between them, Restore page defaults, Cancel restoring the
settings from when the window opened, and search matching a row by its label,
section, page or keywords at a prefix, a word start or a run of three letters,
ignoring accents. The `form_*` and `dialog_*` sizes come from
`assets/styles/ui/palettes.rs`, and their colours are derived from PCBCraft's
palette. PCBCraft's pages, settings, page glyphs and search glyph are its own,
and its search counts matches without drawing them, then draws only the rows
that match.

The sheet-path tabs in `crates/app/src/editor_view.rs` and
`crates/chrome/src/editor.rs` follow the breadcrumb and occurrence-path behavior
described in PCBcraft Next's `docs/sheet-workflows.md` at
`568cd495397a91563e563e7163efb226d84fa83a` (MIT OR Apache-2.0). Next lists sheet
tabs as unfinished. These tabs are new upstream code over its current single-sheet
model; no prototype tab or hierarchy implementation was copied.
The single-view layout in `crates/app/src/editor_workspace.rs` restores the existing
`crates/chrome/src/workspace.rs::sheet_heading` canvas overlay, following Next's
`src/desktop/canvas.rs` and `src/desktop/panels.rs` at the same revision. Its path
and count share the canvas with the floating Browser; tab strips and their panel
clearance are reserved for split views. Heading insets remain in chrome.

The recent-project cards in `crates/chrome/src/home.rs` and their preview
and inset tokens in `crates/chrome/src/theme.rs` adapt SolidCraft's
`crates/ui-egui/src/ui_kit/file_view.rs::{sample_grid, sample_card_with_height, thumbnail}`
at revision `c553365a2197a689e749389a6fbf707a38df9b61` (MIT OR Apache-2.0,
copyright (c) 2026 SolidCraft contributors): a responsive card grid, image
region, inset, title/description placement and hover/focus treatment. PCBCraft replaces
the original 84-point preview height with a bounded aspect ratio based on the
card's actual width, caps the card width, and adds
a separate remove control, path-qualified accessibility labels and a clipped
app-supplied drawing callback. Middle elision of long paths adapts
`crates/ui-egui/src/ui_kit/text.rs::ellipsize_middle` at that revision.
The 12-entry bound and promote/forget behavior follow `home.rs::HomeState`.
`crates/chrome/src/preview.rs` adapts the bounded scheduling, retained worker slots
and stale-result rejection pattern in `crates/ui-egui/src/render_workspace_thumbnails.rs::Cache`:
it accepts generic keys and callbacks, permits two workers, and retains no
SolidCraft document, scene, cancellation or renderer types. The cache and card
interfaces have no PCBcraft engine dependency and can move to shared Craft UI.

`crates/app/src/recent_projects.rs`, `home.rs` and `project_files.rs` implement
application-storage history and reopen through upstream's file worker and
unsaved-changes controller. `schematic_canvas/thumbnail.rs` prepares saved geometry
and reuses upstream's symbol painter and engine wire paths, rendered by egui;
no new rasterizer, SolidCraft mechanical session or project model is included.
`crates/storage` adds bounded, read-only preview reads that neither recover
interrupted saves nor create locks or write project files. Preview pictures and
cache state remain outside native project documents.

## Native library source loading

The native source snapshot/catalog in `crates/engine/src/library/sources.rs`,
folder adapter in `crates/storage/src/library.rs`, source management UI and
bundle packager are original PCBcraft code under MIT OR Apache-2.0. They reuse
the existing upstream symbol/footprint validators and command path, without
external EDA implementation or prototype source. The Workshop example in
`examples/native-library` adapts this repository's original starter resistor
symbol and 0603 footprint from `57ee1e76f047f542c52d16bf3c0db7c119c47a8a`
retaining MIT OR Apache-2.0 and
the footprint's existing dimensional provenance. Its library identity and
display names are changed to demonstrate native source loading. No third-party
asset or new dependency is introduced.

## Bundled fonts

| File | Source | License |
|---|---|---|
| `crates/chrome/assets/fonts/ibm-plex-sans/IBMPlexSans-Variable.ttf` | IBM Plex Sans, IBM Corp., unmodified, by way of SolidCraft at the revision above | SIL OFL 1.1, text alongside |
| `crates/chrome/assets/fonts/ibm-plex-mono/IBMPlexMono-Regular.ttf` | IBM Plex Mono, IBM Corp., unmodified, by way of SolidCraft at the revision above | SIL OFL 1.1, text alongside |

## Dependencies

The staged PR approval policy, CI profile and separation of Windows build/native-window smoke jobs follow
SolidCraft's `Cargo.toml` and `.github/workflows/ci.yml` at revision
`0f5a5e22d22492416af6009f59cd39facce2de75` (MIT OR Apache-2.0, SolidCraft
contributors). PCBcraft follows the quick/approved-native/full-event staging,
including deferred platform checks, with its own Cargo-metadata consumer selection.
Its selection policy, Windows suite definitions, artifact
staging, timeout/result checks and policy regressions are independently authored
for this repository. The workflow retains existing pinned actions and adds the
same pinned GitHub artifact upload/download actions used by that reference.

`Cargo.lock` lists them, and `deny.toml` is the list of licenses allowed. `epaint_default_fonts`, which egui bundles as its fallback, is `(MIT OR Apache-2.0) AND OFL-1.1 AND Ubuntu-font-1.0`. The desktop preview packager generates `THIRD-PARTY-LICENSES.txt` from the platform-specific Cargo metadata and dependency license files. `webpki-root-certs`, the Mozilla root-certificate list that the desktop Assistant's HTTPS uses, is CDLA-Permissive-2.0 data. It allows use, changes and redistribution, places no conditions on PCBCraft's own code, and asks only that its license text ship with the data, so the packager includes its license text when the platform dependency graph contains that crate.

The circuit simulation library uses Dune v0.8.3, derived from Berkeley
SPICE3f5 and portions of ngspice. The Dune package's LICENSE and NOTICE record
its upstream attributions. This build uses the BSD engine without the optional
BSIM3 and BSIM4 models. The pinned `dune-core` package declares ECL-2.0 alongside
BSD-3-Clause, and its scoped allowlist entry reflects the published metadata.
No manufacturer models are bundled.

The workspace picker on the ribbon's workspace tile (`crates/chrome/src/workspace.rs`,
`picker` and `workspace_row`) follows SolidCraft's `workspace_menu` in
`crates/ui-egui/src/ui_kit/menu.rs` at `c553365a2197a689e749389a6fbf707a38df9b61`
(MIT OR Apache-2.0, copyright (c) 2026 SolidCraft contributors): its width, row
heights, accent bar, icon tile, badges and footer. The tile's caret, the entries'
wording and the keyboard handling follow PCBcraft Next's `src/desktop/workspace.rs`
at `568cd495397a91563e563e7163efb226d84fa83a` (MIT OR Apache-2.0), itself adapted
from the same SolidCraft revision. The workspace icons are drawn with the theme's
icon colour roles (`icon_ink`, `icon_face_*`, `icon_active_*` in
`crates/chrome/src/theme.rs`), whose light and dark values come from SolidCraft's
icon palette as carried in PCBcraft Next's `assets/family/icon-palette.toml`. The
schematic sheet and render sphere follow SolidCraft's `workspace-schematic.svg`
and `workspace-render.svg` from the same file set; the PCB layout and simulation
glyphs follow PCBcraft Next's original `assets/original/workspace-layout.svg` and
`simulate.svg`. The Current badge uses the Home rail's accent pair, which keeps
its small text readable.

The Browser rows (`crates/chrome/src/workspace.rs`, `tree_row`) adapt the row
layout of SolidCraft's `crates/ui-egui/src/ui_kit/tree.rs` at
`c553365a2197a689e749389a6fbf707a38df9b61` (MIT OR Apache-2.0, copyright (c) 2026
SolidCraft contributors): a stable ID per row, a disclosure arrow that folds
without clicking the row, and the selected fill with a semibold, ellipsized
label. Eyes, radios, badges, actions, drag handling and translation are left out,
and the arrow is its own accessible button.

The ribbon groups (`crates/chrome/src/workspace.rs`, `ribbon_group`, `tool_button`
and `ribbon_separator`) follow PCBcraft Next's `tool_group`, `tool_button` and
`group_separator` in `src/desktop/ribbon.rs` and its `RibbonMetrics` in
`src/desktop/theme.rs` at `568cd495397a91563e563e7163efb226d84fa83a`: 56 by 52
point buttons 2 points apart, the glyph and label placement, group padding, the
separator slot, and a caption with a caret 10 points under the buttons that opens
a menu of the group's actions, and the 5 point gutter under the groups. The
menu's check marks for toggles
(`crates/chrome/src/menu.rs`) follow Next's `src/desktop/controls.rs` `MenuItem`.
The original group renderer remains upstream code; the qualified toolbar port below now includes Next's planned tools as disabled controls.

The floating Browser card, its collapsing header, the row metrics (26 point rows,
16 point indent, 18 point arrow target, 15 point glyph, label 25 points in), the
"R1  1k" item labels and the breadcrumb with its sheet count drawn on the canvas
follow PCBcraft Next's `src/desktop/panels.rs`, `src/desktop/controls.rs` and
`src/desktop/canvas.rs` at the revision above; the code is new. The ribbon and
Browser glyphs are drawn in two colour roles, with the new `icon_line` token
taking its light and dark values from PCBcraft Next's
`assets/family/icon-palette.toml`. Symbol, Wire and the sheet glyph redraw PCBcraft
Next's original `assets/original/place-symbol.svg`, `wire.svg` and `sheet.svg`.
The folder and Fit glyphs redraw SolidCraft's
`assets/icons/ui/design/svg/flat/folder.svg` and `fit.svg` at
`60488a0837affcee79832bdb7bf6e860e84b10f2` (MIT OR Apache-2.0, copyright (c) 2026
SolidCraft contributors), as carried in PCBcraft Next's `assets/family/icons/`.

The floating Parts library in `crates/app/src/parts_browser.rs` and
`crates/chrome/src/workspace/catalog.rs` adapts PCBcraft Next's
`src/desktop/library.rs`, `panels.rs`, `controls.rs` and `theme.rs` at
`568cd495397a91563e563e7163efb226d84fa83a` (MIT OR Apache-2.0). It keeps the
260-point card, drag grip, edge snapping, position menu, compact list, view
controls and preview/name/value tile layout. The catalog preview extent and
stroke weight in `crates/app/src/schematic_canvas.rs` and chrome theme metrics
follow `src/desktop/canvas.rs` at the same revision, retaining upstream symbol
definitions and their shorter leads. Familiar starter parts lead in the
prototype’s order. Presentation lives in chrome;
search and revision-checked placement use the upstream library and commands.
Clicking a part retains upstream's placement command and leaves the card open;
the header's Close button and View toggle hide it without losing its state. Camera clearance
uses the actual visible cards, including a library moved into the canvas.
The Parts collapse control uses the chevron and accessible naming of the
collapsing card header in Next's `src/desktop/panels.rs` at the same revision.
Applying that control to the Parts card, preserving its search/view/position,
and expanding it on **A** are upstream additions.

## Windows executable icon

`apps/pcbcraft/build.rs` follows SolidCraft's `apps/solidcraft/build.rs` at revision
`dd93d97dabb9425838c3523bcd2a2a827ea37c09` (MIT OR Apache-2.0, SolidCraft contributors):
it writes a one-line `.rc` naming the icon and compiles it into the desktop executable
with the `embed-resource` build dependency (MIT), only for Windows targets. The icon is
PCBcraft's own logo; no SolidCraft artwork, stack size or version resource is included.

## Box selection and group editing

The drag-selection behavior in `crates/app/src/schematic_canvas/selection.rs`,
its integration in `crates/app/src/lib.rs` and `project_browser.rs`, and the
marquee painter in `crates/chrome/src/selection.rs` adapt PCBcraft Next's
`src/desktop/interaction.rs`, `canvas.rs` and `docs/selection-and-text.md` at
`568cd495397a91563e563e7163efb226d84fa83a` (MIT OR Apache-2.0). Both mouse buttons,
window/crossing direction, modifier selection, solid/dashed outlines and hit counts
follow that reference. Hit testing uses upstream symbol bodies and actual wire
paths. `crates/engine/src/selection.rs` implements new atomic group commands over
upstream snapshots; it does not reuse Next's session or document model.

## PCB inspection workspace visual reference

Travis Lowe's FigCraft exports, supplied as visual references on November 6,
2026, guide the Browser-above-Layers arrangement, grouped layer list, compact
right-side Properties and copper palette in `crates/app/src/board_panels.rs`
and `crates/chrome/src/board.rs`. The locally supplied artifacts are
`designs/exports/workspaces-2026-10-30/03-layout-top.png` (SHA-256
`e86739bdbffbbff0ea5bd47995642fb4febc750e84fe7841615968f8221663a7`) and
`04-layout-bottom.png` (SHA-256
`9353adae0c1da3392752818e751e44e13c69258b9de8579fd29f35a260ec3e6b`).
These exports are not bundled assets. No depicted circuit geometry, library data
or external implementation was copied; the example is generated from original
starter definitions through shared engine commands. The current slice omits the
reference's routing tools, selection filters, Flip view and fabrication geometry.
It extends the existing chrome card primitives; their provenance is recorded above.

## Existing-footprint transform slice

Movement and quarter-turn orientation in `crates/engine/src/board/transform.rs`,
`board.rs`, `board/view.rs` and the board canvas are original upstream code over
the existing session, view identity, camera and persistence contracts. Control
behavior was checked against the published [KiCad 9 PCB Editor manual](https://docs.kicad.org/9.0/en/pcbnew/pcbnew.html)
(Move and Rotate operations); no KiCad implementation source or library assets
were used. The Move and Rotate ribbon glyphs are original vector drawings using
the existing shared chrome palette. Legacy pad-center markers remain inspection
proxies; the later SMD geometry and its dimensional references are recorded below.

## Eframe native window lifecycle patch

`vendor/eframe/` contains the crates.io eframe 0.37.0 package from egui revision
`3c6eb8261c3293ad9c7ea1ed58487e038860ebef`, copyright (c) 2018-2021 Emil Ernerfeldt,
MIT OR Apache-2.0. Both license texts are retained alongside it. Local changes add
an opt-in WGPU root-window retirement request so a surviving editor keeps its
native window when the original closes. The patch boundary and upgrade procedure
are recorded in [vendor/eframe/PATCH.md](vendor/eframe/PATCH.md). Document/session
ownership and the close/save policy remain in PCBcraft.

## macOS Metal presentation

PCBcraft's `surface_config` helper in `apps/pcbcraft/src/main.rs` comes from
Warmbird's `apps/solidcraft/src/main.rs` change in SolidCraft at revision
`28300caeab1a11ab2914a112ac33405e151c33dc` (MIT OR Apache-2.0). PCBcraft calls
it when constructing its desktop window options, selecting the high-throughput
surface preset on macOS and the low-latency preset on Windows and Linux.
[SolidCraft PR #20572](https://github.com/tangency-labs/solidcraft/pull/20572)

## Wire endpoint attachment

Endpoint drops in `crates/app/src/schematic_canvas/wires.rs` and
`crates/app/src/schematic_canvas.rs` follow the interaction described in PCBcraft
Next's `docs/wire-editing.md` and implemented by the junction-drop path and
`attachment_target` in `src/desktop/canvas.rs` at
`568cd495397a91563e563e7163efb226d84fa83a` (MIT OR Apache-2.0). The new upstream
implementation reuses its drawing tool's pin/junction hit test, rejects ambiguous
targets and previews the connection before release. `crates/engine/src/wire/heal.rs`
and `wire.rs` adapt the bounded split/merge, positive-overlap detection, path
simplification and degree-two collapse workflow from Next's `src/wiring.rs`
(`resolve`, `heal_overlaps`, `cut_pair`, `merge_endpoints`, `deduplicate_paths`,
`collapse_runs`) at the same revision. Upstream retains its own snapshots, command
catalog, numeric identity allocation, format limits and revision checks; straight
junction collapse preserves intentional corners, and automatic routes are only
materialized when normalization changes them. Next's document/session model and
net-name machinery are not imported.

Pin contact on part/group moves, two-pin insertion into straight wires, the explicit
Heal command and the Capture → Wire edits group are new upstream implementations.
Shortening U-shaped returns by sliding a shared junction along its existing straight
run in `crates/engine/src/wire/heal.rs` is also original upstream logic; it preserves
endpoint identities and does not connect unrelated crossings.
Self-intersection erasure and removal of branch-free alternative routes in
`crates/engine/src/wire/heal/loops.rs`, plus the remembered Auto-heal preference,
are original upstream implementations as well.
The active drawing preview now shares the same self-route normalization, with
reversible corner checkpoints; this is new upstream code over those helpers.
Folded-transit tail cleanup in `crates/engine/src/wire/heal/tails.rs` is also new
upstream logic. It distinguishes obsolete split points from original free ends,
pins and branches, retaining that protection through endpoint merges.
Active-route preference during loop cleanup, direct node starts and the larger
magnetic hit targets are new upstream behavior. The plain crosshair and target ring
in `crates/chrome/src/cursor.rs` are original vector drawings using the shared
theme; no KiCad cursor artwork or implementation was used.
The per-view connection-target cache and edited-wire overlap scan are new upstream
optimizations. Target identities remain revision-bound, projected geometry is rebuilt
after navigation or viewport changes, and automatic starts exclude occupied nodes;
W explicitly begins at the pointer without changing the model until completion.
The Slice, Break, Heal and Delete glyphs in `crates/chrome/src/workspace.rs` are
original drawings using the existing shared icon palette and ribbon metrics.
The horizontal ribbon scrollbar uses Next's five-point `scroll_gutter` from
`src/desktop/theme.rs` at the same revision; upstream places it below the captions
so the additional wire actions remain usable at compact window widths.

The schematic **M** shortcut in `crates/app/src/lib.rs` dispatches the existing
Disconnect and Move preview and engine command. Its selected-symbol priority and
leave-wiring-in-place behavior follow the published [KiCad 9 Schematic Editor manual](https://docs.kicad.org/9.0/en/eeschema/eeschema.html#moving-symbols).
The shortcut routing and tests are original upstream code; no KiCad
implementation source or artwork was used.

## Chip land pattern presets

`libraries/land-pattern-presets/chip.json` is original data under MIT OR Apache-2.0.
Its dimension limits are facts read from two manufacturer documents:
Panasonic's *Fixed Resistors* products catalog, 2026.12 (printed page 7: ERJ2G, ERJ3G
and ERJ6G; page 43: ERJP08), and Yageo's X5R 4 V to 50 V general purpose and high
capacitance data sheet, V.32, September 16, 2026 (page 3, Table 1: dimension codes CB, DB,
EA and FB). Each preset records its document, edition, page and table row. No
manufacturer artwork or PDF, EDA library value or IPC dimension table was used; the
manufacturers' documents retain their own rights.

## Original starter SMD footprints and NPN symbol

`libraries/basic-components/footprints/*.json`, `libraries/basic-components/symbols/npn.json`,
their engine definition/validation/persistence code and physical pad rendering
are original upstream work under MIT OR Apache-2.0. The regenerated Dual LED
example pins these definitions through shared engine commands.

Dimensional references are Vishay's [D/CRCW e3](https://www.vishay.com/docs/20035/dcrcwe3.pdf)
(14-Apr-2026, p. 11, 0402/0603 reflow lands),
[Kyocera's MLCC mounting guide](https://ele.kyocera.com/en/product/capacitor/ceramic/mlcc-handling/mounting-01/)
(original capacitor lands selected within its nominal ranges, consulted 7-Nov-2026),
[Kingbright APG1005CGC-T](https://www.kingbrightusa.com/images/catalog/spec/apg1005cgc-t.pdf)
(DSAM9856 V11B, 12-Mar-2025, p. 1, 0402 LED lands and polarity), and
[Nexperia SOT23](https://assets.nexperia.com/documents/outline-drawing/SOT23.pdf)
(12-Oct-2022, body and same-side pin pitch). SOT-23 copper lands, courtyards and
silkscreen are original demo choices, not vendor-qualified manufacturing data.
NPN terminal naming follows [Nexperia PMBT3904](https://assets.nexperia.com/documents/data-sheet/PMBT3904.pdf)
(16-Feb-2024); the symbol's vector drawing is original. The definition metadata
and [footprint contract](docs/libraries/footprint-library.md) record exact dimensions.
No manufacturer artwork, PDF, third-party footprint asset or GPL implementation
source was incorporated. The manufacturers' documents retain their own rights;
only dimensional facts informed these original definitions.

The follow-up rendering revision uses the user's supplied PCB screenshots as a
visual reference for copper contrast, rounded lands and pad labels. It imports
no screenshot assets or external implementation. Starter SMD revision 2 adds
original rounded corners (25% of the shorter land dimension) and removes the
misleading closed silkscreen strips between passive pads. The original
`header-1x02-254` definition uses chosen demo dimensions: 2.54 mm pitch, 1.70 mm
lands and 1.00 mm plated drills. Its drawing and geometry are MIT OR Apache-2.0,
without a third-party library asset or a vendor qualification claim.

The initial physical silkscreen slice adds original `pcbcraft-stroke-1` monoline
lettering in `crates/engine/src/board/silkscreen.rs`, original centerline outlines
and polarity marks, and original conservative pad-clearance clipping. No font,
KiCad drawing data or external implementation was copied. The starting print
style follows dimensional guidance in
[JLCPCB ordering instructions](https://jlcpcb.com/help/article/instructions-for-ordering)
and [character design specifications](https://jlcpcb.com/blog/character-design-specifications),
consulted 7-Nov-2026: 1 mm text, 0.15 mm lines and 0.25 mm chosen pad clearance.
The board's editable settings and original font/path data are MIT OR Apache-2.0;
the linked manufacturer guidance retains its own rights and is not bundled.


## PCBcraft Technical stroke font

`crates/engine/assets/fonts/pcbcraft-technical/strokes.json` is a converted,
renamed font-data derivative of [Relief SingleLine SVG Regular](https://github.com/isdat-type/Relief-SingleLine),
revision `01dfc5779ec1e9e4b288d96c6c96c23bfccbaf9d`, copyright 2022 The Relief
SingleLine Project Authors (François Chastanet, Noëlie Dayma and Élisa Garzelli,
with contributors retained in the asset notices). This font data remains
**OFL-1.1**, independently of the project's code license. The asset directory
retains OFL.txt, AUTHORS.txt and CONTRIBUTORS.txt, plus the exact source hash
and [conversion recipe](crates/engine/assets/fonts/pcbcraft-technical/README.md).
The original converter flattens Bézier centerlines and preserves proportional
advances; runtime spacing and reference placement are original upstream code.
No external implementation, KiCad font data or artwork was incorporated. The
prior original font remains a distinct compatibility identity.

The hierarchical sheet model, commands, UI, native sheet/2 records and Sheet/Label
ribbon glyphs are original PCBcraft work. Control names and connection scope were
checked against the published [KiCad schematic editor manual](https://docs.kicad.org/10.0/en/eeschema/eeschema.html),
without consulting implementation source or copying icons. PCBcraft synchronizes
parent pins directly from child label identities; repeated sheet instances are
not included in this feature.


## PCBcraft Next toolbar port

The Capture, Analyze, Libraries, Manage and View tab composition in
`crates/app/src/ribbon.rs` adapts the UI tables and button/menu dispatch in
PCBcraft Next's `src/desktop/ribbon.rs` at
`568cd495397a91563e563e7163efb226d84fa83a` (MIT OR Apache-2.0, copyright
2026 Travis Lowe and contributors). This port retains the Place, Sheets, Connect,
Modify, Inspect and Design groups, routes implemented actions through upstream's
existing session/view handlers, and leaves unavailable tools disabled. Compact
layouts retain those unavailable controls in caption menus. Upstream's existing
Fit, Net Inspector, split/window controls and saved View-tab index are preserved.
No prototype document/session backend, importer or dependency lockfile is ported.

`crates/chrome/src/ribbon_icons.rs` adapts the embedded SVG consumer and two-stage
palette substitution in Next's `src/desktop/icons.rs` at the same revision. It
uses upstream chrome tokens and a palette-keyed egui image cache; only the SVG
loader is enabled, with no file or HTTP loader. The original SVG masters are
unchanged. `crates/chrome/assets/ribbon/provenance.json` records every source path,
revision and SHA-256, including the separate SolidCraft provenance of the five
family icons. Those family masters were carried in Next's `assets/family/icons/`
from SolidCraft revisions `60488a0837affcee79832bdb7bf6e860e84b10f2` (`spin.svg`)
and `c553365a2197a689e749389a6fbf707a38df9b61` (`move.svg`, `mirror.svg`,
`list.svg`, `configuration_table.svg`), MIT OR Apache-2.0, copyright 2026 SolidCraft
contributors. Both projects' license texts and SolidCraft's NOTICE are retained
beside the assets, included in About's Toolbar licenses, and copied into the web
build's `ribbon-notices/` directory. `mirror-vertical.svg` is a derivative of
`mirror.svg` made in this repository, its path coordinates transposed so the
pair mirrors across a horizontal axis for Mirror Y; it keeps the same licence and
is recorded in `provenance.json`. Save, Undo and Redo remain in upstream's app bar with their existing menu glyphs. This is a bounded UI/artwork adaptation; the chrome module remains
replaceable by the shared Craft UI layer.

SVG rendering adds `egui_extras` 0.36.2 with only its `svg` feature, using
`resvg`/`usvg` 0.45.1 and `tiny-skia` 0.11.4. The exact dependency closure is pinned
in `Cargo.lock` and checked by cargo-deny. These packages and their added
transitive dependencies use MIT, Apache-2.0, BSD-2-Clause or BSD-3-Clause licenses;
no GPL-family, file-fetching or HTTP dependency is introduced by this feature.


The subsequent toolbar cleanup gives each schematic action one tab owner:
Capture contains drawing/editing and hierarchical interfaces; Analyze contains
checks/reports; Libraries contains source management; Manage contains independent
sheet creation and project operations; View retains panels and layout. The
hierarchical-label command is named **Hierarchical label**, replacing the
prototype's broader **Port** label. The imported SVG master retains its original
`port.svg` filename and recorded hash. Move now dispatches upstream's existing
M/Disconnect and Move handler, and redundant Save/Undo/Redo ribbon actions were
removed in favor of the existing app bar. These layout/label changes are
original upstream adaptation code and do not import further prototype sources.


## Compact and expanded selection properties

The compact inspector and expanded component/placement form follow PCBcraft
Next's `src/desktop/inspector.rs` at
`568cd495397a91563e563e7163efb226d84fa83a` (MIT OR Apache-2.0, copyright
2026 Travis Lowe and contributors). Travis's FigCraft export
`designs/exports/workspaces-2026-10-30/02-schematic-properties.png`
(2026-10-30; SHA-256
`641c84e6d2569dc27d62459c34f1aec7b8d6d29ff9c130a2e88d5d3c0983c497`)
was a design reference for the compact card and expanded form composition only;
no artwork was copied from that export. The upstream implementation retains its own
view identities, revision checks, command transactions, field validation and
physical board painter. No prototype model, session or file format is imported.
The new package preview projects native definitions through existing chrome
primitives. Published manual observations and deliberate differences are recorded
in [the properties/editor notes](docs/libraries/properties-and-library-editors.md); no EDA
implementation source, external drawings, icons or example assets were used.


## Native library authoring workspaces

`crates/engine/src/authoring.rs`, `crates/app/src/library_editors*` and
`crates/chrome/src/authoring.rs` are original upstream code. Their workspace
composition uses the already qualified Craft chrome and properties primitives
above. The feature comparisons in `docs/properties-and-library-editors.md`
reference only published KiCad/Altium manuals; no implementation code, artwork,
external component definitions or examples were imported. Built-in definition
fork tests use this repository's original starter library data. The native
Close regression adds a direct development dependency on the already locked
winit 0.30.13 crate (Apache-2.0), already used by the desktop lifecycle tests;
no new dependency version or asset is introduced.

The shared picker integration, authoring ribbon groups and Select/Pin/Pad/Line/Rectangle/Circle
vector glyphs are original upstream code and artwork using the existing Craft
palette. Workspace identity and focus remain separate from project view targets;
no additional external source or asset was introduced.

Definition views now use the existing upstream pane/window layout and native
close controller. Per-pane authoring presentation, shared-session routing and
closed-pane field recovery are original upstream code; no external source,
asset or dependency was added for the layout integration.

The authoring usability expansion adds original integrated pin geometry, editable
technical artwork, oval pads, group transforms, duplication/arrays and clipboard
transactions. Published KiCad 10 and Altium user manuals were consulted for the
behavior comparison recorded in the properties/editor notes; no vendor code,
icons, library data or fixtures were used. Parameterized text and pin labels reuse
the existing qualified PCBcraft Technical stroke font, with its existing notices.
No new dependency or third-party asset was added.


## Parts Catalog and net inspection forms

The large Parts Catalog in `crates/app/src/parts_browser.rs` and
`crates/chrome/src/catalog.rs` is original upstream code using the existing
Craft source-manager form composition, palette and typography. It replaces the
floating Parts card described above while retaining the qualified catalog tiles,
starter ordering and native placement path. Library identity, revision checks,
source management and custom power names use the upstream session interfaces.
The Net Inspector now reuses the Browser's card/tree primitives, and net-label
properties reuse the shared aligned fields. The published [KiCad 10 Schematic Editor manual](https://docs.kicad.org/10.0/en/eeschema/eeschema.html)
informed the library-selection, preview and confirmation workflow;
no KiCad implementation source, artwork, library data or fixtures were used.
No dependency or third-party asset was added for this UI revision.


The optional compact Parts Catalog restores the already qualified floating-card,
edge docking and collapse implementation in `crates/chrome/src/workspace/catalog.rs`.
Its new Expand glyph, large-form Dock control and shared presentation state are
original upstream code. Both forms use the same native source catalog and typed
placement paths, with original regression fixtures and no new dependencies or
external assets. Compact layout persistence is user-local presentation data;
project document encodings are unchanged by this UI revision.


Direct named-anchor dragging, physical-contact pin feedback and the shared catalog
Repeat placement control are original upstream code. They reuse existing native
label/part commands, geometry queries and Craft controls; no outside implementation,
artwork, fixture or dependency was introduced. Regression circuits are constructed
through the existing engine commands.


The Board setup editor in `crates/app/src/board_setup/` and shared chrome uses
PCBcraft's existing Craft settings/catalog form surfaces and original presentation
code. Layer-count selection, editor-layer membership and dielectric thickness fitting
were compared with the published [KiCad 10 PCB Editor manual](https://docs.kicad.org/10.0/en/pcbnew/pcbnew.html#configuring-board-stackup-and-physical-parameters).
No KiCad implementation source, icons or artwork was consulted or incorporated.
The material UI exposes the existing project-local sourced-report and construction
contracts; it imports no supplier data and makes no qualification claim.


Named-net anchor group selection and PCB footprint marquees extend the existing upstream
selection model, engine transactions and qualified chrome painter with original PCBcraft code.
The regression fixtures are created through native commands. No external implementation,
library data, artwork or dependency was added for this fix.

The subsequent Board setup polish, generic material-family templates and portable
setup-profile implementation are original upstream code. Warm copper and textured
dielectric preview bands are original painter geometry, independent of canvas layer
colors. The chosen 1.6 mm starting laminate and generic material families contain no
supplier qualification or measured Tg/Dk/Df data. Nominal 1 oz/35 µm copper follows
the convention in [Rogers RO4003C material information](https://www.rogerscorp.com/advanced-electronics-solutions/ro4000-series-laminates/ro4003c-laminates),
consulted 7-Nov-2026; no manufacturer document or asset is bundled.

Silkscreen page organization was compared with the published [KiCad 10 PCB Editor manual](https://docs.kicad.org/10.0/en/pcbnew/pcbnew.html#configuring_text_and_graphics)
and Altium's [silkscreen preparation](https://www.altium.com/documentation/altium-designer/pcb/preparing-silkscreen)
and [manufacturing-rule documentation](https://www.altium.com/documentation/altium-designer/pcb/design-rule-types/manufacturing),
consulted 7-Nov-2026. Only user-facing behavior informed this adaptation; no vendor
implementation, screenshots, icons, source-derived examples or library data were
used. The preview reuses PCBcraft's already qualified Technical stroke-font data
and its existing OFL notices. No dependency or external asset was added.

The symbol-property presentation, independent field rotation, HTTP(S) field links,
double-click input routing and footprint browser are original PCBcraft code built on the existing Craft chrome and native footprint
painter. Library browsing, pin-count/text filtering and footprint-preview behavior
were compared with the published [KiCad 10 Schematic Editor manual](https://docs.kicad.org/10.0/en/eeschema/eeschema.html),
consulted 8-Nov-2026. Only documented user-facing behavior informed this work;
no KiCad implementation, icons, artwork, library data or source-derived fixtures
were used. The chooser uses existing qualified starter and project-pinned native
definitions; no dependency or external asset was added.

Independent field rotation and the D datasheet action follow the user's requested
interaction, implemented through the existing native field-layout command and
eframe/egui host URL output respectively. No external shortcut implementation or
source-derived behavior was used.

Power/ground name picking, independent text previews and related property actions
are original PCBcraft code using the existing saved net-name appearance and shared
revision-checked commands. Property form sections and footer actions now reuse the
already attributed Preferences chrome. Additional link fields reuse native component
metadata, and the Library tab opens existing source-manager/copy-authoring workflows;
no definition-replacement behavior, new dependency, native format or external asset
was introduced. The pick-and-place flag description was checked against the published
KiCad Schematic Editor manual linked above, consulted 8-Nov-2026.


The in-place schematic text editor is original PCBcraft code. Its canvas-local drafts
use the existing symbol-field and named-net commands, with view/opening/revision checks
and shared live-command input ownership. No external implementation, asset, dependency
or native-format change was used for this interaction.

Press-based part placement, persistent wire mode and canvas tool menus are original
PCBcraft code using the existing engine commands and Craft menu controls. The user's
context-menu screenshot informed action grouping only; no KiCad implementation,
icons or artwork was incorporated. No dependency, asset or native-format change
was introduced.

Wire handle pickup and connected G/context-menu symbol movement extend the existing
native reshape/move commands with original PCBcraft hit testing and gesture state.
Fixtures use shared commands. No external implementation, artwork, library data,
dependency or saved format was added.


## Schematic-to-PCB update flow

The compact update report, direct assignment return and disposable group-placement
preview are original PCBcraft work over the existing engine commands and Craft
form/canvas controls. Travis Lowe's supplied update-dialog screenshot and requested
workflow informed the change. Update confirmation followed by cursor placement
was checked against the published [KiCad 10 Getting Started guide](https://docs.kicad.org/10.0/en/getting_started_in_kicad/getting_started_in_kicad.html)
and [PCB Editor manual](https://docs.kicad.org/10.0/en/pcbnew/pcbnew.html),
consulted November 8, 2026. No KiCad implementation, tests, source-derived fixtures,
icons, artwork or library data were consulted or copied. Geometry and regression
circuits use existing original pinned packages. No dependency or native-format
change is introduced.

The report-style revision follows Travis's supplied KiCad Update PCB screenshot
(November 8, 2026) for the options/report/filter/footer organization. The report,
counts, corrective actions, clipboard export and placement toggle are original
PCBcraft code using existing Craft controls. No screenshot assets, vendor icons
or implementation source are included; unavailable synchronization options are
not represented as operational controls.

The editable footprint-mapping defaults are original PCBcraft code and library
data. `libraries/basic-components/footprint-mapping-defaults.json` records the exact
starter LED symbol revisions 1/2 and footprint revision 4 pairing, using their
already qualified terminal and pad polarity contracts documented in
`docs/footprint-library.md`. Generic number matching uses stable terminal/pad IDs;
no display-name, geometry or array-order inference is introduced. Travis's
chooser screenshot and request informed the default-selection behavior. No
external source, dependency or native project-format change is added.

The chooser's pin-mapping section now reuses the existing Preferences section
heading, rule, control height and secondary action treatment. Its aligned
symbol-terminal / footprint-pad columns and responsive dropdowns are original
PCBcraft presentation code prompted by Travis's supplied chooser screenshot;
no additional source, asset, dependency or electrical mapping change is used.

Schematic-only package assignment and the bounded project/13 save extension are
original PCBcraft code over the existing exact package/mapping contracts. They
reuse this repository's already qualified pinned definitions and Craft chooser;
no external implementation, data, dependency or asset was added. Board creation
adopts existing package intent without creating physical placements.

The standalone-via shortcut follows KiCad 10's documented Ctrl+Shift+X binding
(https://docs.kicad.org/10.0/en/pcbnew/pcbnew.html). The original local eframe
0.36.2 input patch preserves this key before egui-winit's Cut conversion when
no widget owns keyboard input. See vendor/eframe/PATCH.md; upstream MIT/Apache
licenses remain unchanged. No KiCad implementation or artwork was consulted.

## Bundled Default and Power native libraries

The original PCBcraft power-marker geometry is represented as native symbol
files under `libraries/power`, under MIT OR Apache-2.0. Default retains the
existing `starter` identity and original definitions. Embedded-source delivery,
electrical-role metadata, instance defaults and the common placement path are
original PCBcraft work using the existing native loader, authoring model and
engine transactions. No external implementation, library data, artwork or
dependency was introduced. Test circuits are constructed through shared commands.

The separate Power/Ground annotation styles and marker-only text tools have been
removed. Native power Home-preview and shared field-tool regressions use original
command-built circuits, production save/load and the existing thumbnail painter.
No external source, asset, dependency or project fixture was introduced.


## Portable schematic clipboard

The versioned native fragment contract, identity remapping, cut/paste transactions,
canvas preview and Paste Options are original PCBcraft work over the existing
engine codecs and Craft controls. Clipboard exchange uses eframe/egui's already
qualified system clipboard events and output; no new dependency, external EDA
implementation, artwork, library data or saved-project format is introduced.
Regression circuits are built through shared native commands.

The existing MIT/Apache-2.0 eframe 0.36.2 patch additionally reports empty native
and browser clipboard reads as completed paste events. The change and upstream
revision are recorded in `vendor/eframe/PATCH.md`; original upstream notices
remain intact. No new dependency or clipboard implementation is introduced.

## Portable PCB clipboard commands

The board fragment contract, typed layer and schematic destination mapping,
component relocation/duplication, cached preview and mixed physical transactions
are original PCBcraft work using the existing native codecs, board update and
copper contact model. Command-built tests use native bundled definitions. No
external implementation, fixture, asset, dependency or saved-format change was
introduced; the separate EDA importer/source boundary remains unchanged.

## PCB clipboard presentation

The view-owned PCB clipboard form/preview, mixed physical selection and shared
platform routing are original PCBcraft work over the portable board engine
contract, independent board renderer and existing Craft controls. Native
regressions extend the existing two-process eframe clipboard harness; fixtures
are created with shared commands. No dependency, external source, artwork,
library data or native saved-format change was introduced.

## Ordinary-text clipboard conversions

The bounded net-name and numeric CSV/TSV conversion commands, editable conversion
form, dimension preview and regression data are original PCBcraft work using
shared native commands and codecs. No external EDA implementation, source-derived
fixture, artwork, library data, parser dependency or saved-format change was
introduced. These explicit text conversions do not use the paused importer.

## Hierarchical clipboard contract

The rooted hierarchy envelope, closed-subtree capture, independent document and
interface remapping, Cut relocation, incident-route preservation and cached
schematic snapshot API are original PCBcraft work over existing native codecs
and commands. The contract creates independent sheets, not repeated instances;
native saved formats are unchanged. The PCB export topology guard compares only
selected terminals and carried global names. Command-built tests introduce no
external EDA source, source-derived fixture, artwork, data or dependency.

## Hierarchical clipboard presentation

The hierarchy context/keyboard actions, per-view cached ghost, explicit Paste
Options and navigation/input separation are original PCBcraft work over the
rooted engine contract and existing Craft controls. Regression fixtures use
shared native commands; the native two-process harness uses eframe's existing
clipboard path. No external EDA implementation, source-derived fixture, asset,
dependency or native saved-format change was introduced.

## Shared Craft UI migration

`solidcraft-ui-kit`, `solidcraft-look` and `solidcraft-theme` are pinned to
SolidCraft revision `de3c68956eebed3aa0ac0ba26e91492fa6adaea8`, copyright
2026 the SolidCraft maintainers, under the SolidCraft Brand and Interface
Licence. They retain that licence independently of PCBcraft's MIT OR Apache-2.0
code. The retained text is
`crates/chrome/assets/shared-ui/SOLIDCRAFT-UI-LICENSE`, SHA-256
`3cabf11ab54508ee3c5a0c2573239a2e34eee715d1802c229188a33bc92dda11`.
Travis Lowe explicitly directed local inclusion on November 10, 2026 as an
official Tangency Labs subproject. The upstream written record is requested in
[SolidCraft #14690](https://github.com/tangency-labs/solidcraft/issues/14690).

The shared look's Plex face bytes match the previously qualified copies in
`crates/chrome/assets/fonts`; their OFL notices are retained. PCBcraft also keeps
the unmodified `NotoEmoji-Regular.ttf` from the original crates.io
`epaint_default_fonts` 0.36.2 package under OFL-1.1, with that package's `OFL.txt`.
The font's SHA-256 is
`415dc6290378574135b64c808dc640c1df7531973290c4970c51fdeb849cb0c5`;
the notice's SHA-256 is
`6a73f9541c2de74158c0e7cf6b0a58ef774f5a780bf191f2d7ec9cc53efe2bf2`.
This preserves the emoji coverage supplied by egui before 0.37 moved it to
platform providers. Fonts are data, and no egui 0.36 code dependency is retained.

The shortcut symbol fallback uses John Slegers’ Emoji Icon Font from
`epaint_default_fonts` 0.37.0 in the pinned SolidCraft revision
`dd93d97dabb9425838c3523bcd2a2a827ea37c09`. The unmodified
`emoji-icon-font.ttf` (SHA-256
`f426bec371f484646d002717e2c555a95cd5145e635d83a48bbef83f3abf18ca`)
is provided by the crate. Its [MIT notice](crates/chrome/assets/fonts/emoji-icon-font-mit-license.txt)
is also available in the About dialog.

Shared Preferences dropdowns draw their chevron from `solidcraft-look`'s
embedded icon set at the same pinned revision, under the licence recorded above.

The shared ribbon reserves icon slots through a registered transparent host
master in the extended icon set. PCBcraft paints its existing qualified
electronics glyphs into those slots, preserving their sources and notices from
the ribbon asset record above. This avoids the toolkit's unknown-icon artwork
without duplicating its command button rendering.

The pinned SolidCraft source also supplies its `egui-wgpu` 0.37.0 patch
(MIT OR Apache-2.0, Emil Ernerfeldt and contributors) and winit 0.30.13 patch
(Apache-2.0, the winit contributors). Their original notices remain in the
dependency packages, and upstream's `vendor/README.md` at the pinned revision
documents the rendering, surface lifecycle and Wayland gesture changes. The
shared renderer and SolidCore library dependency closure is recorded in
[the migration notes](docs/design/shared-ui-migration.md); PCBcraft does not depend on
SolidCraft's executable or mechanical application orchestration.

The task-oriented ribbon regrouping, tab compatibility aliases and compact
header wrapping are original PCBcraft changes using these existing shared
components and qualified glyphs. No external implementation or artwork was
introduced.

## Smooth canvas zoom and adaptive grid

The per-camera timed zoom transition, input cancellation and grid-density fade
are original PCBcraft work under MIT OR Apache-2.0. The wheel-smoothing and direct
pinch behavior in SolidCraft's `crates/ui-egui/src/navigation.rs` at the pinned
`f56114219b2d7f6d16de8dd58700479646948f8a` revision was reviewed as a behavioral
reference (MIT OR Apache-2.0, SolidCraft contributors). No SolidCraft application
engine or camera implementation was imported; the existing shared egui renderer
and PCBcraft's 2D camera remain the rendering path. No dependency or asset was added.

The persistent PCB ribbon controls, Draw tab and physical technical-layer graphics
are original PCBcraft work using the existing shared chrome, drawing and conductive
segment commands. Board format 16 extends the upstream format 15 reference-label
work; no external EDA implementation, asset or dependency was introduced.

The PCB width/via dropdowns, custom-size drafts and local reusable numeric presets
are original PCBcraft code using the already qualified Craft dropdowns and modal
controls. No dependency, external source, asset or project-format change was added.

The contextual-card header spacing reuses the existing compact Parts Catalog
composition. Plain titles use original PCBcraft interaction/rendering code with
the shared grip, fonts and keyboard-focus outline, without hover fills or
duplicate tooltips. This adaptation adds no external source or dependency.

## Explicit previous-layout conversion

The source-preserving split-layout converter is original PCBcraft work using
the existing MIT/Apache native document codecs, bounded ZIP reader and recoverable
folder publication. It introduces no external implementation, dependency, artwork
or library data. Regression inputs are generated through native commands and
encoders. User-provided project copies used for local verification remain outside
the repository and are not distributed with the code.

The project/14 board-folder codec, namespace selection, first-save migration and
save-metadata adoption across Undo/Redo are original PCBcraft work over the
existing native model and journaled publication. Regression circuits use shared
commands and original repository fixtures. No external implementation, data,
dependency or asset was added.

Handle-bound recovery publication is original PCBcraft work using `rustix` 1.1.6,
already present in the qualified dependency graph and now a direct Unix storage
dependency. The crate remains independently licensed `Apache-2.0 WITH
LLVM-exception OR Apache-2.0 OR MIT`, with its package notices retained. Its
[safe descriptor-relative filesystem API](https://docs.rs/rustix/1.1.6/rustix/fs/index.html)
and Microsoft's [CreateFile sharing/reparse-point contract](https://learn.microsoft.com/en-us/windows/win32/api/fileapi/nf-fileapi-createfilew)
were consulted on November 11, 2026. Windows directory handles omit delete sharing
and reject reparse points; no Windows implementation source was copied. No new
crate version, external EDA source or asset was added.

## Native part/category definitions and symbol schemas

The native `pcbcraft-part/1`, `pcbcraft-category/1` and `pcbcraft-symbol/3`
contracts, semantic resolver, exact decimal normalization and schema tooling
are original PCBcraft work based on this repository's library-model document.
`examples/native-parts` derives its resistor, four-pin schematic drawings and
0603 land pattern from the existing original starter definitions at
`0ed4f13986a4b08364b963f8b3dde4303166b6f1`, retaining MIT OR Apache-2.0 and the
footprint's recorded dimensional provenance. The IC example is an original
illustrative definition with no claimed manufacturer qualification. The format-4
dual-amplifier symbol, linked part, illustrative six-pad package and multi-unit
runtime/authoring extension are original PCBcraft work following the repository's
circuit-instance and library contracts. No external
EDA implementation, library data, artwork or new runtime dependency was introduced.

### Native part selections and manufacturer records

The typed requirement comparison, native manufacturer record/schema, project
selection transactions, dependency pinning and presentation in this slice are
original MIT OR Apache-2.0 PCBcraft code. The manufacturer fixture under
`examples/native-parts/manufacturer-parts/` is explicitly synthetic, with no real
vendor product, supplier stock or pricing claim. It links the original example
part and footprint, whose existing provenance remains attached. No KiCad import,
implementation source or external vendor adapter is included.

The single-use sheet occurrence codec, deterministic compatibility UUID roles,
board/schematic ownership transfer and save-history adoption are original
PCBcraft work based on this repository's circuit-instance and storage contracts.
Regression projects use shared commands and original repository fixtures. The
existing qualified `sha2`, `uuid` and native publication dependencies are reused;
no external implementation, library data, artwork or dependency was added.

## Fixed track and via locks

The per-object copper lock flags, board/18 and board-kind clipboard/3 extensions,
shared command, snapshot publication guard and selection property controls are
original MIT OR Apache-2.0 PCBcraft work following #249 and this repository's
layout/storage contracts. The choice control reuses the pinned Craft toolkit
through the existing chrome adapter. Regression boards use shared commands and
original bundled definitions; no external EDA implementation, source-derived
fixtures, artwork, library data or new dependency was introduced.

## Shared copper contours and snapshot clearance query

The contour extraction, conservative candidate query, snapshot authority and
intended-membership evaluation are original PCBcraft work over the existing
rounded-pad DRC and copper-connectivity implementation. Original regression
boards use shared commands and existing qualified native definitions. No external
EDA implementation, fixture, artwork, dependency or native-format change was
introduced. Circular-arc representation remains separate work under #259.

The WASI runner regression compiles original exit-only Rust programs and checks
their statuses through the production Node runner. Exit propagation follows the
published [Node WASI API contract](https://r2.nodejs.org/dist/v22.13.0/docs/api/wasi.html),
consulted November 11, 2026; no Node implementation source or third-party test
fixture was incorporated.

## Sparse persistent net identities

The sparse net registry, canonical anchor-key codec, continuation/split/merge
reconciliation, shared promotion/resolution commands and format-17/instances-2
storage are original MIT OR Apache-2.0 PCBcraft work following this repository's
net-identity and storage contracts. Regression circuits are generated with native
commands and original repository fixtures. The existing qualified UUID, hashing,
serialization and publication dependencies are reused; no external EDA source,
library data, artwork or dependency was added.

## Shared length parsing

`crates/units` extracts the existing original MIT OR Apache-2.0 length parser,
conversion factors, unit type and exact editable formatter from
`crates/chrome/src/units.rs` at `e72f743248e95c9f3af36b3c3aca8211eb39d4aa`.
Chrome retains display formatting and its existing qualified unit button, with
re-exports preserving current callers. The extraction reuses the existing serde
dependency and parser regressions; no external implementation, library data,
artwork or dependency version was introduced.

## Saved board rules

The versioned board-default records, shared effective-rule resolver, GUI/MCP
transactions, DRC/query integration and original regression fixtures are original
MIT OR Apache-2.0 PCBcraft work following #242 and this repository's rule/storage
contracts. The form reuses the pinned Craft toolkit through the existing chrome
settings, field and control adapters. No external EDA implementation, library data,
artwork or new dependency was introduced.

## Quantity prefix range

The atto–exa quantity prefix extension and shared input/display table are original
MIT OR Apache-2.0 PCBcraft work over #291's exact decimal formatter. Prefix names,
symbols and powers follow the published NIST SI prefix table
(https://www.nist.gov/pml/owm/metric-si-prefixes). Boundary and notation regressions
are original test inputs; no dependency, external implementation, library asset
or native storage vocabulary was added.

## Retained part quantities

The `PartInstanceState` internal rename, baseline/3 historical primary quantities,
typed capture/retirement and shared retained-footprint presentation are original
MIT OR Apache-2.0 PCBcraft work following #292. They reuse the exact formatter
from #291 and existing native part/category validation. Regression inputs derive
from original repository library records and shared commands, using production
folder/archive codecs. No external source, artwork, dependency or library data
was introduced.

## Shared quantity and unit model

The shared quantity parser/formatter and standard registry extract original
MIT OR Apache-2.0 PCBcraft code from PR 291's `4b8d82c` quantity implementation.
The immutable metadata registry, validated canonical value, native typed-value
adapter and registry/schema regressions are original PCBcraft work. Existing
serde and shared units dependencies are reused; no external implementation,
asset, dependency version or native saved-format change is introduced.

## Performance fixtures and CPU replay

The opt-in #240 harness, fixed-pattern workload recipes, input traces and evidence
comparison tools are original MIT OR Apache-2.0 PCBcraft work. Fixtures use shared
commands, the production archive encoder and existing qualified bundled definitions.
Editor replay uses PCBcraft's production app and pinned Craft chrome. SHA-256
reuses the already qualified sha2 dependency; no external EDA implementation,
source-derived fixture, artwork or additional dependency version was introduced.

## Rendered performance and resource diagnostics

The native/browser rendered replay, authenticated MCP timing, supported-limit
and branch/channel recipes, process-resource collector and evidence validators
are original MIT OR Apache-2.0 PCBcraft work over the existing #240 harness and
qualified eframe/wgpu renderer. The existing `web-sys` package is referenced
directly only by the opt-in browser diagnostic; no package version or renderer
patch is added. Native callback polling follows wgpu 30.0.1's published
`Device::poll` / `Buffer::map_async` contracts
(https://docs.rs/wgpu/30.0.1/wgpu/struct.Device.html and
https://docs.rs/wgpu/30.0.1/wgpu/struct.Buffer.html). Fixtures use shared commands
and production codecs; no external EDA implementation, asset or project data
was introduced. Valgrind is an optional external diagnostic executable, not a
linked or bundled dependency.

## Bounded snapshot checker jobs

The captured DRC authority, resumable copper contact/checker phases, bounded finding
retention, native worker limits, browser cooperative runner and deferred live MCP
completion are original MIT OR Apache-2.0 PCBcraft work for #243. The progress meter
reuses the pinned Craft toolkit through `crates/chrome`, under its existing retained
licence and notices. Checker diagnostics extend the original #240 fixtures and
runner; no new dependency, external implementation, artwork, library data or saved
project format was introduced.

## Library workspace

The per-pane library browser, nested/flat record views, host source lifecycle and
regressions are original MIT OR Apache-2.0 PCBcraft work for #315. The composition
follows @travle1's original rendered mockups; interface presentation reuses the
already qualified pinned Craft tree, tables, surfaces, controls and icon set,
including its `library` books master. Electronics previews reuse existing original
PCBcraft painters. No new dependency, third-party EDA source, artwork, library data
or native project/library format was introduced.

Library workspace follow-up chrome composes the same qualified panel host and
menu rows for reserved Preview columns and acquisition choices. Native edge
gestures and pane headers remain PCBcraft's existing shared host framework;
these corrections add no assets or dependencies.

Library Preview navigation reuses PCBcraft's original footprint-picker camera and
native geometry painters for symbol and footprint inspection. Floating-card size
controls compose the already qualified pinned Craft panel sashes, surfaces and
menu rows through the shared chrome adapter. It uses the existing shared dependency
family without external model data, artwork or EDA implementation; local arrangement dimensions do not
change native project or library formats.


On November 13, 2026, @travle1 explicitly authorized pinning the latest shared
UI and fixing compatibility. The coupled UI kit, look, theme, registry and text
crates now use SolidCraft 0.41.0 at
`73bdb6cdd39efc3899fb54e7217289a630a89efe`, replacing the initial migration's
`f56114219b2d7f6d16de8dd58700479646948f8a` pin. The egui-wgpu and winit patches
use the same revision; their source directories are unchanged between these pins.
The Brand and Interface licence bytes and retained SHA-256 are unchanged, and
`deny.toml` keeps its exceptions limited to the three covered 0.41.0 packages.
The existing upstream written-record request remains separate from this local
official-project authorization; no release or publication is part of this work.

On November 25, 2026, @travle1 explicitly authorized updating to the latest
shared UI kit. The coupled UI kit, look, theme, registry and text crates, the
viewport, render, GPU and geometry crates, the solidcore kernel crates and the
egui-wgpu and winit patches now use SolidCraft 0.50.0 at
`eeb366c2ff276987a15c043d63b9072b58274703`. SolidCraft vendors egui
0.37 with its own fixes, and its egui-wgpu and toolkit build against that copy, so
`ecolor`, `egui`, `emath`, `epaint` and `epaint_default_fonts` come from the same
revision. The UI kit, look and theme retain the licence text recorded above.
SolidCraft 0.50.0 extracts the icon parser into `solidcraft-icon-svg` under the
same Brand and Interface Licence. Its
[upstream licence text](https://github.com/tangency-labs/solidcraft/blob/eeb366c2ff276987a15c043d63b9072b58274703/crates/icon-svg/LICENSE)
has SHA-256 `9de75c0d4a1dce95fd221514802f7d83ff9a19714ea0fb3ed732c84fee012298`.
`deny.toml` records its own file hash and limits the exception to 0.50.0.

`solidcraft-ui-text` and `solidcraft-ui-registry` retain MIT OR Apache-2.0.
`crates/chrome/assets/shared-ui/en.json` retains the English entries referenced
as literals by the shared kit/look/theme from that revision's
`assets/locales/en.json`. PCBcraft installs this host catalog before shared
controls render, including text-edit context menus. Application/electronics copy
remains host-owned. The extracted shared UI English data follows the same retained
Brand and Interface notice; no new fonts or unrelated application assets were copied.

The #658 pin moves the shared UI and kernel crates to `de3c68956eebed3aa0ac0ba26e91492fa6adaea8`.
The retained Brand and Interface Licence and icon parser hashes are unchanged.
The shared UI kit now also depends on `solidcraft-panel-layout` (MIT OR Apache-2.0).

Generic ribbon commands (#1163), such as Select, Line, Rectangle, Circle,
Chamfer, Delete, Fit, Grid, Settings, Browser, New window, Measure, Align and
Outputs, draw the pinned look's own masters (`select`, `line`, `rect`, `circle`,
`sketch_chamfer`, `delete`, `fit`, `grid`, `settings`, `document_browser`,
`window_other`, `measure`, `align`, `export_tray`) through the toolkit's icon
renderer at the revision above. No artwork was copied into PCBcraft; the
retained Brand and Interface notice continues to apply. EDA-specific glyphs keep
PCBcraft's original artwork.

## UI automation adapter

The native UI automation adapter uses the existing pinned
`solidcraft-ui-registry` target-publication API, originally qualified at SolidCraft
revision `f56114219b2d7f6d16de8dd58700479646948f8a` and now using main's
0.41.0 pin recorded above. It adds PCBcraft-owned enabled,
clipping, window and input-lifecycle metadata around shared toolkit responses;
it does not introduce a toolkit dependency upgrade. SolidCraft's public
`examples/demo/record_ui.sh` and `enclosure_ui_mcp.py` were read as workflow
references on November 13, 2026. Their source was not copied into this adapter.
The existing shared toolkit licence and authorization records above continue
to apply. The pinned registry does not track per-host enabled/covered state or
queue native input; those concrete host responsibilities remain in PCBcraft.

## Compact workspace switcher

The workspace card dimensions follow the already qualified SolidCraft 0.41.0
`crates/ui-egui/src/toolbar.rs` at
`73bdb6cdd39efc3899fb54e7217289a630a89efe`, using the existing shared ribbon
metrics. PCBcraft retains its original electronics glyphs and accessible picker
response, with wrapped titles composed inside the existing Craft card. The
shared toolkit's retained Brand and Interface notice continues to apply; no
source implementation, asset or dependency was added.

## Native library publication

The filesystem-free draft preparation, published-session binding, reserved external
library identities and immutable native-folder publication are original PCBcraft
work for #308 under MIT OR Apache-2.0. They reuse existing native record formats,
original connector/header fixtures, bounded source validation and verified directory
handles. New library and Publish forms compose the pinned Craft property-form,
fields, choices and fixed action footer through `crates/chrome`; authoring actions
reuse the app's menus, ribbon and workspace host. The existing value-only selector has no creation action, so chrome composes the
shared dropdown and aligned menu rows for collection selection and New library.
Save As copies and destination/status presentation follow @travle1's explicit
workflow clarification. No dependency, external EDA implementation, artwork or
library asset was introduced.

The former bundled Default collection is now Basic components, with the native
identity and folder `basic-components`. Its original licensed records and revision
history are retained. Original compatibility code supplies historical `starter`
addresses without rewriting project-pinned copies or adding duplicate browsing
entries; no external library data or dependency was introduced.

## Reusable part documents

The generic/orderable part sessions, exact dependency validation and immutable
publication extension for #309 are original MIT OR Apache-2.0 PCBcraft work over
the existing native schemas and #308 publisher. The workspace form composes the
already qualified Craft fields, choices, table, menus and buttons through
`crates/chrome`; native symbol/pad correspondence highlights use PCBcraft's
original painters. Tests assemble original bundled connector/header definitions
and explicitly synthetic manufacturer metadata. No external EDA implementation,
library data, artwork, new dependency or native format was introduced.

The part-reference chooser follow-up composes the same pinned Craft search field,
selectable table with row reveal, property form, choices and fixed footer. Its
query cache, exact reference transactions and large-catalog tests are original
PCBcraft work over the existing native catalog. The generated scale fixture uses
original authoring primitives, without third-party records or new dependencies.

The optional drawing associations in `pcbcraft-part/2`, retained format-1 codec,
stage-specific schematic-placement validation and original regression records are
PCBcraft work following @travle1's November 14 clarification. Compact part forms
compose the already qualified Craft controls, fields, tables, disclosures and
scroll regions through chrome. The pinned kit has no part-document composition;
the bounded content rail and package/association ownership remain host code.
No dependency, external EDA implementation or library asset was added.

The part-document footer and tabs reuse the pinned Craft `CatalogLayout`, action
footer and `app_bar::tabs` components through chrome. The shared document strip
has no non-closeable navigation tab and does not attach accessible names to its
painted document rows, so the host composes Browse beside it and adds response
metadata without replacing its painting, overflow, menu or drag behavior. Draft
identity, ordering and close protection remain PCBcraft-owned runtime state.
No dependency, external asset or saved native format changed in this follow-up.
The tab adapter binds the kit's scoped panel palette to the workspace text,
selection and hover tokens, since the title-bar palette has different light-mode
contrast. The override is local to painting these tabs and their existing menus.

Per-part removal planning, directory-bound review tokens, reversible native-record
staging and failure regressions are original PCBcraft work. The implementation
reuses the existing publisher lock, handle-bound storage primitives and platform
trash adapters without new dependencies or native formats. Delete part uses the
already qualified Craft ribbon action and confirmation form through chrome;
Preview resizing reuses the existing shared sash and panel surface. No external
EDA sources, records, icons or artwork were consulted or added.

## Project net-class catalog and dimensional resolution

The versioned class catalog, explicit-set dimensional resolver, shared commands,
project/20 storage extension and regression cases are original MIT OR Apache-2.0
PCBcraft work for #300, following the repository's rule and net-identity contracts.
They reuse the delivered board-default vocabulary and existing serialization,
UUID and history infrastructure. Fixtures are authored with native commands and
production folder/archive codecs. No external EDA implementation, library data,
artwork, dependency or toolkit change was introduced.

## Persistent net-class assignments

The #301 assignment vocabulary, reconciliation, scoped shared commands, protected
definition removal, project/21 and instances/3 extensions, consumer refusal and
regressions are original MIT OR Apache-2.0 PCBcraft work. They reuse the existing
sparse registry, class resolver and native publication infrastructure. Test and
CPU fixtures were generated through native commands and production codecs; no
external EDA implementation, asset, library data or dependency was introduced.

## Net-class routing, query and DRC consumers

The #302 contact-policy projection, class-aware copper validation, query/overlay
spacing and DRC provenance are original MIT OR Apache-2.0 PCBcraft work. They
reuse the existing class resolver, sparse net registry, accepted connectivity,
bounded jobs and represented contours. The GUI reuses the qualified Craft
routing halo, ribbon dimensions and existing message surface through chrome;
no new generic control or toolkit gap was required. Command-built tests use
original PCBcraft parts and production codecs. No external EDA implementation,
asset, dependency or toolkit revision was introduced.

## Shared net-class editor

The #303 Rules workflow, current-selection projection and regressions are original
MIT OR Apache-2.0 PCBcraft work. The form composes the pinned Craft settings modal,
segmented tabs, choices, search, checkboxes, fields and footer through existing
`crates/chrome` adapters. Hard/preference grouping, sparse opinions and provenance
remain host domain composition; the toolkit does not provide an electronics rule
editor. No custom generic control, dependency upgrade, external EDA implementation,
library asset or native format change was introduced.

The pinned modal host does not schedule a settling paint after viewport bounds
change. The existing chrome settings-form adapter records those bounds and requests
one extra frame, retaining the shared surface, positioning and input behavior.
Class/net choices use the adapter's existing bounded-width option so browsing can
show useful names and target details. No toolkit dependency was changed.

The Rules layout follow-up composes the same settings section treatment, bounded
fields, checkboxes and semantic warning band through `chrome::rule_form`. The
pinned selectable table always owns a horizontal scroll region and adds row focus
targets; nested in the vertical form, it prevented accessibility reveal from
reaching lower controls. The adapter therefore reserves aligned cells around
shared controls while the form retains one vertical scroll owner. It adds no
custom control painting, model policy, dependency or toolkit revision. Source
names and net references are presentation only; exact identities remain retained
in the expanded details and native commands.

The active-source follow-up adds an original read-only classification over the
existing resolver result, without changing resolution, commands or saved data.
The same qualified form rows distinguish class contributions, saved effective
rules and unsaved assignment previews; technical details identify active,
overridden, less restrictive and conflicting contributions. No dependency,
external source, custom drawing or shared toolkit revision was introduced.

The dimensional illustrations and boundary descriptions in Rules are original
PCBcraft work: copper spacing, board edge spacing, track width, via outer/drill
diameters and radial annular ring. They use existing theme colors and vector
geometry; no KiCad/JLCPCB artwork, external source, asset or dependency was used.
The pinned toolkit has no PCB constraint illustration component. Electronics
geometry stays in the app, while the chrome form adapter reserves its column and
continues to compose shared fields, checkboxes, modal surfaces and scrolling.

Board Setup's Design rules destinations reuse its existing Craft navigation rail
and compact selector to open the same revision-bound board/class editors. Draft
retention and source-view checks remain host behavior; no new generic control,
asset, dependency or toolkit revision was introduced.

The composition follow-up keeps source-view/snapshot collection at the application
orchestration boundary. Draft and selected-net helpers receive explicit immutable
model/selection inputs, and board/class dimensional inputs share one chrome
adapter over the same qualified Craft field. Commands, resolution, source
authority and saved data remain unchanged; no new dependency or toolkit gap.

The embedded Rules follow-up extracts content-only board/class editors and typed
navigation intents for composition inside either Board Setup or the standalone
Rules modal. The shell owns revision-checked commands, retained drafts and native
source-window placement. It reuses the existing Craft page rail/selector, fields,
scroll host and footer; no nested modal, new generic control, dependency or artwork
was introduced.

## Window and pane chrome simplification

The File → Layouts presentation reuses the qualified pinned Craft menu surface,
rows and submenu behavior through chrome; saved view setup identities and storage
remain PCBcraft-owned. Pane tabs retain the same shared tab shape and close
control. Canvas margins reuse PCBcraft's original ribbon grid projection, while
title-bar drag recognition follows the pinned Craft helper's existing threshold
behavior, retaining PCBcraft's foreground hit regions and native-grab recovery.
No dependency, external artwork, EDA implementation or native format was added.


## Expanded bundled symbol set

The default-library refresh requested by @travle1 is original PCBcraft work
under MIT OR Apache-2.0. It adds 24 basic symbol definitions and two ground
variants, redraws the existing connectors and differentiates supply drawings
using native strokes and pin appearance. The PNP drawing adapts PCBcraft's
existing original NPN definition at `d564701`; the new power variants reuse
PCBcraft's existing power defaults and explicit net behavior from that revision.
The previous connector and power revisions remain unchanged for project pinning.
No external symbol library, manufacturer package pinout, EDA implementation,
artwork or dependency was consulted or incorporated. The existing native source
loader and schematic painter render the definitions in both builds; this change
adds no interface controls or toolkit presentation.


## Complete dual LED flasher demo

The replacement Dual LED schematic, symmetric board placement, two-layer routing
plan and command-generated folder/archive are original PCBcraft work under
MIT OR Apache-2.0, requested by @travle1. They reuse the original bundled NPN,
LED, passive, header and Power records, including the refreshed connector and
rectangular resistor. Existing package source notices remain pinned with the
example. The generator composes public schematic, footprint, reference, copper
and checking commands; its modules introduce no alternate project writer or
routing implementation. No external circuit file, EDA implementation, artwork,
library record or dependency was consulted or incorporated. Checker and editing
regressions use the production native codecs and independently stated net sets.


## Symbol drawing feedback and sensor-node demo

The connector pin-one marker removal, wider six-pin rows, semicircular inductor
turns, straight MOSFET leads and capacitor wire clearance follow @travle1's
feedback. These are original native drawings under MIT OR Apache-2.0; previous
symbol revisions remain intact. The example-only command/output helpers extract
PCBcraft's original `indicator_demo` implementation from `557f333` and are reused
by both generators. No alternate project writer, production router or dependency
was introduced.

For the current Sensor node, see the [component drawings and pin assignments](examples/README.md#sources-and-native-library).
The earlier ATtiny402/TMP102 sensor-node circuit, symbol/footprint records, placement and
routing plan are original PCBcraft work under MIT OR Apache-2.0. Factual pinouts
and package dimensions follow Microchip DS40002318A (2021), pp. 13, 17 and
496–498, including C04-2057-SN Rev F lands:
https://ww1.microchip.com/downloads/aemDocuments/documents/MCU08/ProductDocuments/DataSheets/ATtiny202-204-402-404-406-DataSheet-DS40002318A.pdf
and TI SBOS397I (June 2024), p. 3, address table and DRL0006A package/land drawing
4223266/F (November 2024), pp. 30–31:
https://www.ti.com/lit/ds/symlink/tmp102.pdf
The example library records the exact dimension locators; silk, courtyards and
reference lettering are original. The PDFs and manufacturer artwork are not
bundled. No external EDA implementation, symbol/footprint library or firmware
was incorporated. Existing passive/LED/package notices remain with the pinned
records. Project documents and archives are generated through shared native
commands and production codecs; the tests independently state the intended nets.

The revised SOT-23 body outline and the SOT-563 pin-one mark, in the sensor-node
library and in Basic components revision 2, are original PCBcraft silkscreen
drawings under MIT OR Apache-2.0. These revisions retain the previous land
geometry and its source notices.

The ferrite bead redraw follows @travle1's further visual feedback. Its tilted
rectangular outline and leads ending at the body follow the schematic convention
shown in Texas Instruments SLUAAI2 (December 2021), Figure 1-5:
https://www.ti.com/document-viewer/lit/html/sluaai2
The native geometry is independently drawn under MIT OR Apache-2.0; manufacturer
images are not imported or bundled. At @travle1's direction, this unpublished
first draft is replaced in place without a separate discarded revision. Terminal
positions are unchanged, and every visible stroke uses the same physical width.

## Expanded built-in footprints and library discovery controls

The built-in physical catalog now includes original 0805/1206 resistor lands,
SOIC-8, SOT-563, SOT-323, SOD-123 and additional 2.54 mm headers. The SOIC-8,
SOT-563 and three/four-pin header geometry was authored for the sensor demo and
is reused under new `basic-components` identities; project-pinned demo records
remain unchanged. Dimensional references and original land/courtyard choices
are recorded in each native JSON definition and `docs/footprint-library.md`.
No vendor artwork or third-party library assets are included, and demo choices
are not manufacturing qualification.

Library preferences and placement comparisons compose the pinned Craft settings
and property controls through `crates/chrome`. Its `ModalHost` lacks a resize
builder, so the expanded Parts Catalog composes egui's persisted `Resize` region
inside the shared modal surface, header and footer. No toolkit dependency or
external implementation was changed.

The expanded catalog also reuses Craft's dense table and existing preview-column
sash, along with the Library Manager's symbol/footprint navigation. The standalone
Craft footer does not expose its leading content slot publicly, so the adapter
retains its surface and action buttons while composing the shared library button
and Repeat placement checkbox into its unused leading band.

The connector/header follow-up removes internal decorative strokes and superseded
bundled connector/header revisions at @travle1's request. Numbered integrated pins
and attachment positions remain unchanged. Both distributed demos are regenerated
through their original command builders and native codecs with the corrected
definitions. This is original drawing data; no external artwork, source or
dependency was introduced.


## Schematic paper appearance preferences

The uniform default, optional shaded/custom paper and per-theme canvas/sheet
colour overrides follow @travle1's local testing feedback. They are original
PCBcraft presentation state outside project files and Undo. Controls reuse the
pinned Craft settings rows, segmented choices, opaque RGB field with its shared
colour popover, and action buttons through chrome. The thin colour adapter adds
the host's accessible setting name without replacing the toolkit's drawing or
interaction. No new dependency, artwork or external EDA source was introduced.

## Readable net names and copper annotations

The net-owned numbering policy, legacy-number adoption, UTF-8 token encoding,
scoped qualification, accepted display snapshots and view-only copper labels for
#353 are original PCBcraft work under MIT OR Apache-2.0. The toggle reuses the pinned Craft checkbox
through chrome; annotations extend PCBcraft's existing scaled canvas-text and
copper painters. No external EDA source, artwork, library data or dependency was
introduced. Test projects use production commands and native codecs.

## Solid geometry kernel

`crates/geometry` depends on `solidcore`, `solidcore-ops`, `solidcore-record`
and `solidcore-step` from [SolidCraft](https://github.com/tangency-labs/solidcraft) at revision
`de3c68956eebed3aa0ac0ba26e91492fa6adaea8`, the revision already pinned for the
Craft UI crates. Unlike the rest of SolidCraft, which is MIT OR Apache-2.0,
these kernel crates are Apache-2.0 only, copyright (c) 2026 The solidcore
contributors. `solidcore` is a Rust port of the SMLib and SM_API components of
NVIDIA's [USD BRep](https://github.com/NVIDIA-Omniverse/usd-brep) (v1.0.1,
Apache-2.0). Its `NOTICE` is retained unchanged in
`crates/geometry/SOLIDCORE-NOTICE`; Apache-2.0 requires it to ship with
distributed builds, so the release notices file described under
[Dependencies](#dependencies) must include it.

The STEP composition fix from
[SolidCraft #17776](https://github.com/tangency-labs/solidcraft/pull/17776) is part of
that revision, so the earlier local `vendor/solidcore-ops` backport of it has been
removed. The three nested/mapped
STEP fixtures are original PCBcraft test data generated by the existing native
fixture writer, with analytically authored placements and world bounds. No
external CAD file, EDA implementation or artwork was incorporated.

The planar adapter for #232 directly uses `solidcore`, `solidcore-record` and
`solidcore-convert` from that same pin on native and WebAssembly. Its private
call recipes in `crates/geometry/src/planar/kernel.rs` adapt
`solidcore/crates/solidcore-ops/src/prism.rs` (Apache-2.0, solidcore contributors),
keeping the kernel's clipping/offset algorithms and a separate immutable host
API. The host additionally recognizes a successfully completed faceless Boolean
as empty material before the public face query refuses it. No kernel pin,
external EDA implementation or polygon dependency is added.

Repeated planar queries use the same pin's independent-body copy API,
`solidcore::topology::brep::p3::brep_copy` (Apache-2.0, solidcore contributors),
to reuse prepared operands without sharing mutable Boolean operands. The
host's source-owned cache and synchronization are original PCBcraft code.


## Copper-zone outlines

The #231 outline model, exact integer polygon checks, commands and hatching are
original PCBcraft work under MIT OR Apache-2.0. Zone gestures compose the existing
PCBcraft Board Outline editor; net promotion uses the existing sparse registry.
The new-zone chooser and Properties compose pinned Craft dialog, choice, checkbox
and text controls through chrome. No external EDA source, artwork, library asset
or new dependency was incorporated. No toolkit gap required custom interface
presentation; the hatch is original PCB geometry. Fill and zone output remain
separate work.

The boundary-hatch follow-up uses @travle1's supplied KiCad screenshot only as
a black-box appearance reference. Its bounded diagonal scan conversion and
shared modifier/marquee selection integration are independently authored
PCBcraft code; no external implementation or artwork was incorporated.


The mixed-board M follow-up composes PCBcraft's existing physical pad-contact
policy, immutable previews and revision-checked transactions. Its selection-wide
translation is original PCBcraft code, introduced after @travle1 reproduced the
missing group pickup while testing #231. It adds no dependency or artwork.


## Walkaround route planning

The walkaround in `crates/engine/src/board/route/` (`walkaround.rs`, `hull.rs` and
`posture.rs`) is adapted from Sparksmith
(https://github.com/DAmesberger/sparksmith, `crates/editor-core/src/layout/router/walk.rs`,
`hull.rs` and `crates/editor-core/src/layout/posture.rs`, with
`docs/push-and-shove.md`) at revision `cdecce837f0f2651f418a32ae5281afad6e67294`,
MIT OR Apache-2.0. The approach carried over is the walk itself: follow the colliding
obstacle's fixed-direction hull round in the cheaper sense until the posture elbow to
the target leaves it, merge copper met on the way, stop at the last legal point,
then shortcut corner runs. PCBcraft's version was rewritten against its own
interfaces: whole-nanometre integer hulls with even diagonal supports so corners and
45° legs stay exact, every kept leg confirmed by the captured `ClearanceQuery` probe
and the DRC outline predicates, head-island and membership rules from the snapshot
query, a probe budget with incomplete, canceled and stale outcomes, and previous-plan
continuity. No Sparksmith world model, shove, dependency or file format was imported.


## Derived copper-zone fill

The #232 fill orchestration, source-keyed cache, worker transport, thermal-spoke
construction, physical connectivity integration, diagnostics and canvas adapter
are original MIT OR Apache-2.0 PCBcraft work. The geometry wrapper additionally
uses `solidcore-tess` from the same `de3c68956eebed3aa0ac0ba26e91492fa6adaea8`
SolidCraft pin, Apache-2.0 (solidcore contributors), to triangulate analytic
material for display only. Its transitive Spade dependency is MIT OR Apache-2.0;
existing notices and dependency qualification apply. No kernel version, external
EDA implementation, artwork or native file format was added. The existing Craft
Route menu and status surfaces are reused through chrome; no toolkit gap required
custom controls. Worker lifecycle code is independently authored over standard
Web Worker APIs, with the existing native codecs retaining document authority.


The explicit Pour copper/Remove pours commands, B/Ctrl-or-Command+B routing,
shared derived authority and current unfilled-state handling are original
PCBcraft work. Their behavior follows the published KiCad 9 PCB Editor manual's
zone fill/unfill workflow, without consulting implementation sources. They
reuse the existing shared Craft ribbon/menu rows and command host; no artwork,
dependency, saved project vocabulary or custom control was introduced.

## Explicit via net assignments

The optional scoped via target, snapshot-local membership projection and shared
assignment command for #369 are original MIT OR Apache-2.0 PCBcraft work.
Placement and Properties compose the existing Craft search field, table and modal
form through chrome, with bounded result pages and keyboard row reveal. The
chrome table adapter exposes the toolkit's existing reveal behavior. PCBcraft
owns typed net identities, filtering and pagination, which have no domain-specific
toolkit component. Both forms share typed chooser data with zones.
No custom-drawn control, external EDA source,
artwork, library data or dependency was added. Physical island construction,
accepted-board review, the net registry and native codecs retain their ownership.

The interactive walkaround continuation, bounded captured-query projection, view-owned
request adoption and magnetic target hysteresis are original PCBcraft work under
MIT OR Apache-2.0. They compose the existing solver and snapshot/copper scheduler;
the Sparksmith attribution above still applies to the underlying search. Existing
Craft copper, clearance, cursor, status and context-menu presentation is reused.
No new generic control, external source, asset, dependency or native format was added.

The responsiveness follow-up consumes read-only completions before paint and advances
a bounded warm-query search before queuing its continuation. The separate starting
contact used for same-net exemptions follows @travle1's unconnected-pad report;
whole-path contact unions retain their short/class role. These are original PCBcraft
changes with no new dependency, asset, external source or persisted format.


## Pin and pad inspection selection

The #397 runtime view selection and qualified live command are original PCBcraft
work. Browser rows/disclosures, filter checkboxes and Properties labels reuse
the existing chrome adapters and pinned Craft toolkit. The toolkit has no
electronics endpoint inspection primitive, so the host draws original endpoint
rings using the shared accent ink. Pad inspection reuses the existing copper
emphasis and physical shape painter. Pad hit testing reuses the exact copper
contours already used by connectivity; no external implementation, artwork,
dependency or native format was introduced.

## macOS packaging

The scripts in `packaging/env.sh`, `packaging/.shellcheckrc`, and
`packaging/macos/{Info.plist.in,entitlements.plist,import-cert.sh,package.sh}`
are adapted from:

- `tangency-labs/fieldcraft` at commit
  `c1bec5b74f666f40b2fa45db89ff2aeccbe61431` (MIT OR Apache-2.0): shared
  `env.sh` layout, macOS `Info.plist.in` template substitutions, inside-out
  `codesign` + `notarytool` workflow, and `hdiutil` retry loop.
- `UCS-Care-Group/mailcraft` at commit
  `b1e2d1ce0aa9b1e780dcec57e658df261b5bc452` (MIT OR Apache-2.0): minimal
  hardened-runtime `entitlements.plist` and DMG layout hooks.

Changes for PCBCraft: set bundle identifier `io.tangencylabs.pcbcraft`,
adapted desktop/CLI target names (`pcbcraft`, `pcbcraft-cli`) and `.pc`
document association, made `.icns` icon embedding optional until artwork
is added, added absolute `CARGO_TARGET_DIR` resolution, added per-attempt
keychain cleanup in `import-cert.sh`, and added input character validation
for `VERSION` and `PCBCRAFT_BUILD_SHA` before `Info.plist` templating.

## Linux DEB and RPM packaging

The runtime dependency declarations in `packaging/linux/nfpm.yaml` are adapted
from SolidCraft's `packaging/linux/nfpm.yaml` at revision
`ec363a78f` (MIT OR Apache-2.0). PCBcraft declares the glibc version required
by its own binaries and installs its own launcher, binaries, and notices.

## Directional pane splitting

The edge-drop selection, projected split geometry and optional saved orientation
are original PCBcraft work requested by @travle1. They extend the existing host
layout and chrome pane-preview adapters. Above/Below targets use the pinned
Craft kit's standard buttons and existing theme tokens. The extracted toolkit
does not own PCBcraft's view IDs, native-window transfers or saved split trees;
those remain host responsibilities. Split up/down in the pane tab menu uses
PCBcraft's shared Craft menu adapter. The drag list shares its menu surface and
tracks the captured pointer explicitly because ordinary toolkit menu rows
activate on a click originating inside the row. Explicit view copies and full-window
placement reuse the existing view fork and split-tree operations. No dependency, external artwork
or project file format was added.

## Hebrew localization and RTL support

The `CRAFT_FONTS_DIR` build-script probe (`crates/chrome/build.rs`), BCP 47 and
legacy `iw` language-tag normalization / RTL detection (`crates/chrome/src/i18n.rs`),
and desktop system Hebrew font fallback list (`crates/chrome/src/fonts.rs`) are
adapted from:

- `tangency-labs/fieldcraft` (`hrb9/fieldcraft` PR #988 at commit
  `2d546a6b32c061b3d51d29f2d40a5d6f69d4a5f1`, MIT OR Apache-2.0).
- `tangency-labs/solidcraft` at revision
  `73bdb6cdd39efc3899fb54e7217289a630a89efe` (MIT OR Apache-2.0): desktop Hebrew
  fallback candidate paths (`crates/sketch/src/fonts/fallback.rs`) and
  `ttf-parser` glyph coverage validation (`crates/ui-egui/src/fonts.rs`).

Changes for PCBCraft: adapted crate paths and tokens to `pcbcraft-chrome`,
integrated `solidcraft-ui-text` Hebrew catalogs (`crates/chrome/assets/shared-ui/he.json`),
added RTL arrow/label positioning in `controls::collapsing`, and wired language
selection into `crates/app/src/preferences.rs`. No GPL, KiCad, or `pcbcraft-gpl`
source code or binary font assets were copied or added.

## Track shove

The #247 direction-aware propagation, original-contact anchors, disposable routing
projections and compound add/replace validation are original MIT OR Apache-2.0
PCBcraft work. They compose the attributed walkaround solver above; no external
shove implementation was read or imported. The view uses the existing chrome
menu rows, choices and toggle, with existing copper/clearance rendering. No new
generic control, external artwork, library data, dependency or saved format was
added.

The via displacement and connected-drag regression cases for #248 build on
[PCBcraft #446](https://github.com/tangency-labs/pcbcraft/pull/446) at
`72d505db` (MIT OR Apache-2.0). That contribution credits the
[Sparksmith routing notes](https://github.com/DAmesberger/sparksmith/blob/c70dfd5e/docs/push-and-shove.md)
for the eight-direction via displacement approach. The port uses PCBcraft's
existing hulls, track cascade and copper transactions.

The bounded target-side retry, hull-corner visibility fallback and clearance-boundary
projections/intersections for concave walkaround pockets are original PCBcraft work
under MIT OR Apache-2.0. They preserve captured pickup intent and use the existing
planner's budget, cancellation and exact validation. No external implementation
was read or imported for these additions.

The degree-two trace-chain graph, cooperative per-query topology preparation,
soft bend hints, source-preserving path partitioning and independent chain/contact
validation are original PCBcraft work under MIT OR Apache-2.0. No external routing
implementation, dependency or saved-format change was introduced.

## Board substrate preview

The saved-model Parts Library preview reuses the existing qualified STEP reader
and SolidCore display mesher (`solidcore-step` and `solidcore-tess`) at revision
`f8c2d0d9db0c64e53e885526fed3247143da1c09` (Apache-2.0). It uses the SolidCraft
camera and GPU viewport at revision `de3c68956eebed3aa0ac0ba26e91492fa6adaea8`
(MIT OR Apache-2.0).
The pane-local GPU callback is extracted from PCBcraft's existing board preview;
asset verification, worker lifecycle and source-frame conversion are original
PCBcraft work. Header controls use existing Craft chrome buttons and tokens.
The toolkit has no library-asset loader; that read-only boundary belongs to
PCBcraft storage. Regression STEP assets are the repository's original,
script-generated geometry fixtures. No dependency, external model asset,
EDA implementation source or saved format was added.

The desktop 3D render workspace uses the SolidCraft camera, shaded GPU
viewport and egui background painter at
`73bdb6cdd39efc3899fb54e7217289a630a89efe` (MIT OR Apache-2.0, copyright
2026 SolidCraft contributors). The view compass and board picker chrome use
the existing licensed Craft UI toolkit in the same revision. PCBcraft owns
the board-to-triangle conversion, the pane-local egui callback and board
addressing. Separate callbacks are required because the shared egui
callback holds one prepared picture per renderer. No component models or
other external 3D assets are included.

Spade 2.15.1 (MIT OR Apache-2.0), already used by the pinned SolidCore
display tessellator, also triangulates the preview's bounded,
non-intersecting board outlines and drill loops. The board's exact solid
continues to use SolidCore.

The 3D workspace uses the pinned SolidCraft `solidcraft-gpu` hardware
path tracer, `solidcraft-render` image host and `solidcraft-geom` scene types
(MIT OR Apache-2.0). PCBcraft supplies the board geometry, studio lighting,
material settings and render controls.

## Adapted from CircuitCraft

[CircuitCraft](https://github.com/slafebre/circuitcraft), revision
`83532ab648d58de49adc0a73714b5c37594ee4d8`. Copyright (c) 2026 The CircuitCraft
contributors. MIT OR Apache-2.0, the same texts as [LICENSE-MIT](LICENSE-MIT) and
[LICENSE-APACHE](LICENSE-APACHE). CircuitCraft's KiCad readers were written from KiCad's
published file format documentation and from reading schematic and board files of public
designs saved by KiCad (listed in the pull request); no KiCad or other GPL EDA source was
consulted, and none of those files is included here.

| PCBCraft file | CircuitCraft source | What changed |
|---|---|---|
| `crates/kicad/src/sexp.rs` | `crates/import/src/sexp.rs` | Kept the bounded one-item-at-a-time reader and node accessors. Uses this crate's error type. Tests rewritten. |
| `crates/kicad/src/schematic.rs` | `crates/import/src/kicad_sch.rs` | Kept the item dispatch, paper sizes, unit/style naming, pin, label, drawing and text reading, the `extends` resolution and the reference lookup order. Reads one file into a KiCad-shaped model instead of CircuitCraft's schematic model; sheet files are not followed. Tests and fixtures are new. |

The divider fixture in `crates/kicad/tests/fixtures/` is original, written by hand for
PCBCraft. Its KiCad 10 variants were saved and exported by KiCad 10.0.8, run as a black box,
and contributed in the review of #503; the README there gives their provenance.

The embedded board-footprint reader reuses the existing tokenizer. Its record
mapping and hand-written tests were developed from the published
[KiCad Board File Format](https://dev-docs.kicad.org/en/file-formats/sexpr-pcb/)
and [common footprint and pad syntax](https://dev-docs.kicad.org/en/file-formats/sexpr-intro/),
and checked against the project owner’s saved KiCad 10 board. The board is kept
private. No KiCad implementation or implementation-derived fixtures were used.

The per-layer pad example in the board reader tests was independently authored.
Its opposite-side copper fields were checked by resaving an original specimen
with the KiCad 10.0.8 CLI and inspecting the resulting board file.

The native footprint conversion was checked against the project owner's private
board and KiCad's IPC-2581 export. The conversion regressions use an original
board specimen and the existing original divider schematic.

The board-only placement conversion uses the published [footprint attributes](https://dev-docs.kicad.org/en/file-formats/sexpr-intro/)
to identify footprints kept outside the schematic. The mounting hole, fiducial
and logo used in the regression are original PCBcraft fixtures.

The routed copper reader uses the published [KiCad board track syntax](https://dev-docs.kicad.org/en/file-formats/sexpr-pcb/#tracks-section).
The converter was checked against an original routed divider and the project
owner’s private KiCad 10 board. The private board is used for local verification
only.

Board Outline conversion uses the published [KiCad graphical item syntax](https://dev-docs.kicad.org/en/file-formats/sexpr-intro/#graphical-items).
Its outline and cutout fixture is original. The project owner's private board
was used locally to verify a rounded outline.

Physical stackup conversion follows the published [KiCad stackup layer format](https://dev-docs.kicad.org/en/file-formats/sexpr-pcb/#stack-up-layer-settings).
The stack fixture was independently authored. The project owner's private
four-layer board was used for local verification only.

The board silkscreen converter uses the published [graphical polygon format](https://dev-docs.kicad.org/en/file-formats/sexpr-intro/#graphical-polygon).
The regression geometry is original. The private project board was used locally
to verify filled artwork on both faces.

Board zone intent follows the published [KiCad zone format](https://dev-docs.kicad.org/en/file-formats/sexpr-intro/#zone).
The regression fixture was independently authored. The project owner's private
board is used for local import verification.

## Altium ASCII schematic test excerpt

The 5-line `Advanced Schematic ascii` test excerpt in
`crates/altium-ascii/src/framing/tests.rs` (cited in
`docs/formats/altium-ascii-reader.md`) is taken verbatim from 1-based lines 1–5
of [`samples/Altium Designer/Sample Schematic Sheet.SchDoc`](https://github.com/github-linguist/linguist/blob/4e8c36402612d0a9bb83f42fdd5da2c9764fad06/samples/Altium%20Designer/Sample%20Schematic%20Sheet.SchDoc)
in `github-linguist/linguist` at commit
`4e8c36402612d0a9bb83f42fdd5da2c9764fad06`
([PR #4538](https://github.com/github-linguist/linguist/pull/4538), authored by
Jeremy Blum `@sciguy14` in Altium Designer 19, [MIT License](https://github.com/github-linguist/linguist/blob/4e8c36402612d0a9bb83f42fdd5da2c9764fad06/LICENSE)).
Only lines 1–5 (the header and the first four records, 997 bytes with CR LF line
endings) are included; nothing else from that file was copied or imported.

```text
Copyright (c) 2017 GitHub, Inc.

Permission is hereby granted, free of charge, to any person
obtaining a copy of this software and associated documentation
files (the "Software"), to deal in the Software without
restriction, including without limitation the rights to use,
copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the
Software is furnished to do so, subject to the following
conditions:

The above copyright notice and this permission notice shall be
included in all copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES
OF MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND
NONINFRINGEMENT. IN NO EVENT SHALL THE AUTHORS OR COPYRIGHT
HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER LIABILITY,
WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING
FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR
OTHER DEALINGS IN THE SOFTWARE.
```


## Desktop updates and Linux AppImage

The in-app update workflow references the [SolidCraft update guide](https://github.com/tangency-labs/solidcraft/blob/ec363a78f39eb341e27e6a25d32a25fc31c239c9/docs/book/src/guide/updates.md)
and [installer behavior](https://github.com/tangency-labs/solidcraft/blob/ec363a78f39eb341e27e6a25d32a25fc31c239c9/crates/ui-egui/src/update/install.rs),
revision `ec363a78f39eb341e27e6a25d32a25fc31c239c9` (MIT OR Apache-2.0,
SolidCraft contributors). PCBcraft implements the workflow independently
against its own release assets and desktop shell.

The Linux AppImage packager and runtime use [Backhand 0.25.5](https://github.com/wcampbell0x2a/backhand/tree/bf678c7f923799a57d972cf695daf69d8c6ddafb)
(MIT OR Apache-2.0) for the SquashFS payload, with its gzip feature enabled.
The AppImage includes the runtime and app dependency notices in
`usr/share/doc/pcbcraft/THIRD-PARTY-LICENSES.txt`.

## Coated microstrip interpolation

The cover term of the impedance estimate in `crates/engine/src/board/impedance/microstrip.rs`
follows the reference script `coated_microstrip_reference.py` on the data-only branch
[Warmbird/pcbcraft@878bb70f](https://github.com/Warmbird/pcbcraft/blob/878bb70f1c188b90a9f34a998c452634da684a1b/coated_microstrip_reference.py),
posted on [#257](https://github.com/tangency-labs/pcbcraft/issues/257) (a PCBcraft fork,
MIT OR Apache-2.0). PCBcraft reimplements the formula in Rust and uses four rows of that
branch's `GRID.csv` (script and FEM impedances) as test references. The base formulas are
Hammerstad and Jensen (1980), cited in the module.

## Numeric-radius copper routing

The #261 start/tangent/sweep geometry, captured canvas gesture and shared
`pcb.route_radius` command are original PCBcraft work under MIT OR Apache-2.0.
They reuse the existing exact arc contours, routing preparation queue, class
resolver and guarded transaction publication. Controls compose the pinned Craft
length field, action menu and panel adapters in `crates/chrome`; the toolkit has
no electronics radius-routing gesture, so canvas geometry remains in the host.
No external EDA implementation, asset, dependency or native format was added.

The addressed circular-hole/graphic guide resolver, analytic tangent connections and
Follow circle gesture are original PCBcraft MIT OR Apache-2.0 work requested by
@travle1. They reuse native footprint transforms, circular copper, revision-checked
copper preparation and existing Craft menu/field/painter adapters. The demonstration
fixture is built through PCBcraft authoring/library/project commands. No external
EDA implementation, artwork, dependency or native format was added; curved board
drawing authoring reuses the model merged in #1097.

## Desktop embedding compatibility probe

The isolated probe prepared by `scripts/embedding-probe.py` uses
`tangency-labs/solidcraft` at revision
`e58290896d382104135a7dac1c67c860f14a9cd3`, specifically
`crates/craft-embed` (source, examples and tests). Copyright (c) 2026
SolidCraft contributors, MIT OR Apache-2.0. The preparation retains the upstream
`LICENSE-MIT` and `LICENSE-APACHE` texts beside the extracted crate and records
source hashes. Its runtime source is unchanged; the generated manifest supplies
PCBcraft's renderer pins, and a test-only RenderState initializer gains the three
fields those pins require. No upstream crate is added to PCBcraft's application
dependency graph, and the mock apps contain no external PCB library data/assets.
The Python orchestration and documentation are original PCBcraft work.

The opt-in hosted-pane contribution descriptor, bounded provider adapter, original
checkerboard mock, lifecycle/input guards and regressions are original PCBcraft
MIT OR Apache-2.0 work. Their presentation composes the existing chrome split,
Craft panel container, buttons and ribbon fitting. No custom generic control,
external asset or runtime dependency was added. The mock is an in-process worker,
not a port of SolidCraft's host or a cross-process GPU implementation.

The cross-process pane runner and preparation script are original PCBcraft
MIT OR Apache-2.0 work. They prepare the previously inspected SolidCraft prototype
revision noted above, retaining its licenses and recording a diagnostic child
PID accessor and Unix host-write timeout in the extracted runtime. The runner
uses its original MockCAE example unchanged and publishes host-owned GPU copies
through the pane's frame-lease seam. No external EDA source, asset or library data
was used; no upstream embedding crate enters the normal app dependency graph.

## Desktop docking guest

The isolated guest built by `scripts/dock-guest.py` links the desktop
`crates/craft-dock` from the local SolidCraft test checkout based on
`tangency-labs/solidcraft` revision `6d77184d8be74d18c41d3d90f426e9c4c559778f`
(MIT OR Apache-2.0, SolidCraft contributors). Its license texts remain in
that checkout. The preview host adds a panel focus helper for the native
ribbon. The normal PCBcraft workspace does not depend on this crate.

## EasyEDA Pro board reader and import

`crates/easyeda` and `crates/engine/src/easyeda_import.rs` implement the EasyEDA Pro
`.epru` reader and native board conversion from the public EasyEDA Pro format
reference and JSON schemas at <https://prodocs.easyeda.com/en/format/> and from
black-box inspection of a user-supplied `.epro2`/`.epru` sample. No EasyEDA
implementation source, headers, tests or source-derived fixtures were read or
copied. The `.epru` sample is not embedded in the repository. The `zip` crate is
already used by PCBcraft under its MIT/Apache-2.0 license; no new third-party code
was added for this reader beyond that dependency registration. The schematic import
(`crates/easyeda/src/sch.rs`, `crates/engine/src/easyeda_import/schematic.rs`) follows the
same sources, studied black-box on two user-supplied multi-page `.epro2` projects that are
not committed; it reuses PCBcraft's own KiCad-import wire planning and symbol helpers.

## EasyEDA Pro schematic export

`crates/engine/src/easyeda_export.rs` writes EasyEDA Pro `.epru`/`.epro2` schematic
documents from the public format reference at <https://prodocs.easyeda.com/en/format/>
and black-box inspection of user-supplied `.epro2` files (record shapes, units, axes and
pin rotation). No EasyEDA or other EDA implementation source, headers, tests or
source-derived fixtures were read or copied, the samples are not committed, and all test
fixtures are synthetic. No new dependencies were added.

## Shared Craft plugin host

`craft-plugin` and `craft-plugin-wasm` are consumed from
[SolidCraft v0.62.0](https://github.com/tangency-labs/solidcraft/releases/tag/v0.62.0),
release-branch commit `dd93d97dabb9425838c3523bcd2a2a827ea37c09` (tag `v0.62.0`,
the revision `main` already uses for every other SolidCraft crate above; merges
SolidCraft `main` commit `b46c34ecec520f849c120f0b5d47cd61f6e505a7` with an
identical tree `7eafa4c255912d1cc992c3370628103d60691ffa`, descending from
`de3c68956eeb` and `c8d28cfcfd7d`), copyright (c) 2026 SolidCraft contributors,
under `MIT OR Apache-2.0`, used unmodified. They are wired behind the opt-in
`plugins` Cargo feature on `pcbcraft-engine` (`craft-plugin-wasm` on x86-64 and
AArch64 only), with no vendoring.

## Example project component models

[Sensor node](examples/sensor-node.pc), [Dual LED flasher](examples/dual-led.pc)
and [STM32 LED Controller](examples/stm32-led-controller.pc) embed unmodified STEP files from
KiCad's 3D package library. Each file retains its original notice and is
licensed under [CC BY-SA 4.0](https://creativecommons.org/licenses/by-sa/4.0/)
with the [KiCad library exception](#kicad-libraries-license).
The schematics, boards, native part definitions and simplified package bodies
for Sensor node J1, J4, U2 and U4 are original PCBCraft work under MIT OR Apache-2.0.
The table lists each external model once, including models shared by several projects.

| Model and release | Copyright | SHA-256 |
| --- | --- | --- |
| [C_0603_1608Metric](https://gitlab.com/kicad/libraries/kicad-packages3D/-/raw/9.0.0/Capacitor_SMD.3dshapes/C_0603_1608Metric.step)  9.0.0 | Copyright (C) 2017, kicad StepUp | `4857b3dc717675bf1fb22edda622ac3b3ae03cf44d81eefaf3fa3ba3a86d84c1` |
| [LED_0603_1608Metric](https://gitlab.com/kicad/libraries/kicad-packages3D/-/raw/9.0.0/LED_SMD.3dshapes/LED_0603_1608Metric.step)  9.0.0 | Copyright (C) 2018, kicad StepUp | `98343205ec260ec165026ba2d44329a23096779ac36c553ea84aa7b370242e6d` |
| [LQFP-32_7x7mm_P0.8mm](https://gitlab.com/kicad/libraries/kicad-packages3D/-/raw/10.0.0/Package_QFP.3dshapes/LQFP-32_7x7mm_P0.8mm.step)  10.0.0 | Copyright (C) 2025, KiCAD | `be0e412f1c66fee70039b0e109e0cc7c823161dda97593718afa97569bc61ce3` |
| [PinHeader_1x05_P2.54mm_Vertical](https://gitlab.com/kicad/libraries/kicad-packages3D/-/raw/9.0.0/Connector_PinHeader_2.54mm.3dshapes/PinHeader_1x05_P2.54mm_Vertical.step)  9.0.0 | Copyright (C) 2017, kicad StepUp | `f03b716e453f6d4f2a111a227c671d96f92708e72a5a663cd4889296d021f4c3` |
| [R_0603_1608Metric](https://gitlab.com/kicad/libraries/kicad-packages3D/-/raw/9.0.0/Resistor_SMD.3dshapes/R_0603_1608Metric.step)  9.0.0 | Copyright (C) 2018, kicad StepUp | `1875571c326d0d9e96f36b4efeb8094068ef7619f0a449c781caf0b49c2e5861` |
| [SOT-23-5](https://gitlab.com/kicad/libraries/kicad-packages3D/-/raw/10.0.0/Package_TO_SOT_SMD.3dshapes/SOT-23-5.step)  10.0.0 | Copyright (C) 2025, KiCAD | `720a6eab0024069bbee68e7cb4c3ff1149468a34611225cdc852662c5d0ec2b7` |
| [SOT-23](https://gitlab.com/kicad/libraries/kicad-packages3D/-/raw/10.0.0/Package_TO_SOT_SMD.3dshapes/SOT-23.step)  10.0.0 | Copyright (C) 2025, KiCAD | `dd5d1711204e1d8d26cd11490923bd84340820baa69538c385a4300ec2539bc0` |
| [LED_0402_1005Metric](https://gitlab.com/kicad/libraries/kicad-packages3D/-/raw/9.0.0/LED_SMD.3dshapes/LED_0402_1005Metric.step)  9.0.0 | Copyright (C) 2018, kicad StepUp | `401a17c0a337a26edbde24f58dabfc1560d6cb1bfb8c8fc5c31b8692e321eb12` |
| [PinHeader_1x02_P2.54mm_Vertical](https://gitlab.com/kicad/libraries/kicad-packages3D/-/raw/9.0.0/Connector_PinHeader_2.54mm.3dshapes/PinHeader_1x02_P2.54mm_Vertical.step)  9.0.0 | Copyright (C) 2017, kicad StepUp | `ea4d0799007ebdd3945072bf255d673d2fe87eb05fda85fd8d7993ad9397da41` |
| [JST SH SM04B-SRSS-TB](https://gitlab.com/kicad/libraries/kicad-packages3D/-/raw/10.0.0/Connector_JST.3dshapes/JST_SH_SM04B-SRSS-TB_1x04-1MP_P1.00mm_Horizontal.step)  10.0.0 | Copyright (C) 2025, KiCAD | `4b0f89a75d3758add0041ca9e5ded3a780c23ef4e3e99bcc398b41177dff5d0f` |

### KiCad Libraries License

The KiCad libraries are licensed under the [Creative Commons CC-BY-SA 4.0 License](https://creativecommons.org/licenses/by-sa/4.0/legalcode), with the following exception:

---------

_To the extent that the creation of electronic designs that use 'Licensed Material' can be considered to be 'Adapted Material', then the copyright holder waives article 3 of the license with respect to these designs and any generated files which use data provided as part of the 'Licensed Material'._

---------

You can read more about KiCad library licensing [here](http://kicad.org/libraries/license).

**What does this mean?**

KiCad libraries are licensed in such a way to ensure free use of library data for commercial, closed, and non-commercial projects without restriction. KiCad does not wish to exert any control over designs produced using the library data, or force users to reveal proprietary information contained in their designs. Neither do we wish to force users to attribute the KiCad libraries _within their design_.

Use of the library data in a project does not (by itself) require that the design or any files generated from the design are licensed under the CC-BY-SA 4.0 License. You are free to use the library data in your own projects without the obligation to share your project files under this or any other license agreement.

However, if you wish to redistribute the KiCad libraries, or parts thereof (including in modified form) as a collection then the exception above does not apply. Redistributed library collections must be shared under the same license agreement. Under these circumstances, the libraries must also retain attribution information, including the license documents which are distributed with the library files.

----------------------

**Warranty**

The KiCad libraries are provided in the hope that they will be useful, but are provided without warranty of any kind, express or implied.

The KiCad libraries are compiled by the KiCad community - if you find an error in the library data, please help the community and contribute a fix!

## Windows bundled CLI lifetime

The Windows launcher uses [win32job 2.1.0](https://crates.io/crates/win32job/2.1.0)
(MIT OR Apache-2.0) to create a Windows job that terminates the headless editor
when the launcher exits. The crate is used unmodified and only on Windows.
