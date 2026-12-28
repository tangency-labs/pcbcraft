# Shared Craft UI migration

The current pin is [SolidCraft v0.62.0](https://github.com/tangency-labs/solidcraft/releases/tag/v0.62.0),
revision `dd93d97dabb9425838c3523bcd2a2a827ea37c09`. The UI kit, look, theme,
registry, text, viewport/renderer, egui/winit patches and direct kernel crates
use the same release. Local eframe and egui-winit patches remain explicit
exceptions, with their source and behavior recorded in `vendor/*/PATCH.md`.
The geometry worker's compatibility fingerprint also names this release.

This replaces the split `de3c6895` UI and `f8c2d0d9` geometry pins. It includes
the tree badge and fractional-scale table fixes previously used by the Parts
Library. The sections below retain the history and host boundaries of the
initial migration; they do not assert that every later toolkit capability has
been adopted by PCBcraft.

## Initial migration

The initial migration adopted SolidCraft's extracted interface crates at
`f56114219b2d7f6d16de8dd58700479646948f8a`. The migration began at PCBcraft
`16e7bab` and was rebased onto upstream main `0e81115` on November 11, 2026.
The first slice establishes dependencies, fonts and toolkit
compatibility. The shared kit also draws menus and Preferences choices through
`pcbcraft-chrome`.

The component migration is complete at this pinned revision: shared chrome
adapters cover dialogs, command controls, choices, common text fields,
disclosures, ribbon groups, panel surfaces and Assistant presentation. The
adoption boundary below records the native editing and host responsibilities
that remain in PCBcraft.

## Dependency boundary

The workspace pins `solidcraft-ui-kit`, `solidcraft-theme` and `solidcraft-look`
to the same Git revision. Consuming crates opt in with workspace dependencies.
The application/session, electronics engine, document commands, saved project
formats and window/view ownership stay in PCBcraft. The shared universal panel
runtime in SolidCraft's application/engine is not part of this migration.

### Navigation bar available for reuse

The already pinned toolkit includes the bottom navigation bar shown in
SolidCraft. `nav_bar::show` renders host-supplied slots and menus and returns
`NavAction` values for the host to handle. `nav_bar_layout::measure` provides
the canvas-relative bounds, dropping menu values and labels before moving
overflow into More. `navigation_bar::Catalogue` describes PCBcraft's own command
slots, while `NavigationBar` holds presentation settings. These APIs support
compact/regular sizing, top/bottom placement, horizontal alignment, tooltips,
accessibility and idle appearance without importing SolidCraft's application.

At this pinned revision, `SlotView.enabled = false` fades a slot in the bar,
while More does not apply that flag and shows the overflow row as enabled.
Either surface can still emit `NavAction::Slot`, so the host must reject
actions for disabled or unavailable slots before dispatching commands. A host
adapter must also account for the overflow's misleading enabled appearance.

The implementation is in the pinned toolkit's
[`nav_bar.rs`](https://github.com/tangency-labs/solidcraft/blob/f56114219b2d7f6d16de8dd58700479646948f8a/crates/ui-kit/src/nav_bar.rs),
[`nav_bar_layout.rs`](https://github.com/tangency-labs/solidcraft/blob/f56114219b2d7f6d16de8dd58700479646948f8a/crates/ui-kit/src/nav_bar_layout.rs)
and [`navigation_bar.rs`](https://github.com/tangency-labs/solidcraft/blob/f56114219b2d7f6d16de8dd58700479646948f8a/crates/ui-kit/src/navigation_bar.rs).
`crates/chrome/src/canvas_navigation.rs` adapts these components for the
fixed bar on schematic, PCB, symbol/footprint, Manufacturing and 3D canvases
(#773); canvases without a selection to frame leave out Zoom to selection. It
installs a four-slot catalogue, measures the bar with `nav_bar_layout::measure` and draws it with
`navigation_surface`, `navigation_button` and a `NavigationMenuRow` More menu.
The navigation-specific tooltip uses an inverted palette, so the adapter anchors
the toolkit's standard tooltip surface above each trigger and includes the shortcut
where available. The adapter also outlines keyboard focus in More. It does not
call `nav_bar::show`, which always offers Customise, Hide, Reset and Remove, or `nav_bar::paint_slots`, whose
disabled slots still hover, click and read as enabled. The proposed
Search/Checks/Messages drawer is not settled.
The bar returns actions, while the host owns results, drawer visibility and
canvas input. Shared panel surfaces and resize sashes are available in
`panel_host` for a later drawer composition. The existing toolkit licence and
qualification recorded in `ATTRIBUTION.md` continue to apply.

The current kit's blur support also reaches the shared viewport renderer and
SolidCore's record/tessellation libraries, including the independent SolidCore
kernel. Those are ordinary library dependencies; SolidCraft's executable,
document orchestration and mechanical application engine are absent from this
dependency graph. This is a larger dependency closure than the form controls
alone. A future upstream feature split could make renderer-dependent effects
optional, but this branch uses the existing published crate boundary.

Cargo fetches the source repository and builds the selected dependency graph.
It does not make SolidCraft a member of PCBcraft's workspace. The consumer's root
manifest explicitly selects the pinned `egui-wgpu` fixes required by the kit's
renderer code. It also selects SolidCraft's optional winit patch for Wayland
trackpad gestures. Cargo does not inherit patch settings from a Git
dependency's workspace root.

## Compatibility slice

PCBcraft's egui, eframe, egui_extras and egui_kittest versions move together to
0.37.0. The local eframe patch is rebased onto the original crates.io 0.37.0
package, retaining root-window retirement/recreation, native canvas shortcut
routing and clipboard read completion. Its source boundary is recorded in
[the patch notes](../../vendor/eframe/PATCH.md).

The font facade now uses `solidcraft-look`'s Plex definitions and the UI kit's
interface weight names. The Plex source bytes match PCBcraft's existing faces.
The OFL Noto Emoji fallback previously bundled by egui 0.36.2 is retained as
unmodified font data, preserving portable glyph coverage for project names and
metadata in headless tests as well as desktop/browser hosts.

PCBcraft's theme facade synchronizes the shared dark/light state while retaining
its existing schematic and material tokens. It also installs the look's
built-in theme files (`solidcraft_look::themes::install`) before preferences are
read, and Preferences › Appearance composes the kit's theme browser parts
(`theme_toolbar`, `theme_import_button`, `theme_segments`, `theme_empty`,
`theme_browser`, `theme_card`) in `crates/chrome/src/theme_picker.rs`, with
the Light/Dark, Standard/High contrast and Imported filters and their counts
above the cards. A chosen theme file is resolved by
`solidcraft_ui_kit::theme_files` and set as the shared toolkit's custom palette
(`solidcraft_theme::set_custom`), and PCBcraft's chrome tokens take its
interface colours (`Tokens::themed`), including the workspace backdrop behind
the panels and around a schematic sheet, which takes the theme's viewport colour
(`Tokens::backdrop`). Selected table rows draw their text in an ink that reads on
the theme's selection (`theme::row_ink`). The app bar keeps the theme's bar colour
with the body inks when body text reads on it at 4.5:1. Otherwise, when the theme's
`app_bar_text` reads there (SolidCraft 95's white on navy), the bar's own contents
draw in the theme's app bar inks and translucent hovers, as SolidCraft's bar does
(`Tokens::app_bar_ink`); failing both, the bar uses the panel header colour. The
bar tags its `Ui` tree so its widgets pick these inks up (`Tokens::for_ui`); menus,
dropdown lists and tooltips opened from it are separate egui root `Ui`s and keep
the body palette. The PCB canvas, footprint editor and
board thumbnails draw with a PCBcraft canvas colour scheme
(`crates/chrome/src/canvas_scheme.rs`), not `Tokens`: under **Follow interface
theme** it is the scheme made for the theme in use (Nord's for Nord, for
example, from `canvas_scheme_themes.rs`), else Classic or Light for the theme's
dark or light base. The schematic and symbol drawing
colours follow the interface theme (`Tokens::with_themed_drawing`): the canvas
is the theme's opaque sheet paper for its base (`paper_white` or `paper_dark`),
symbol and frame ink its sheet ink, and the backdrop around the sheet the
viewport colour, moved off the paper until the page edge shows
(`paper::stage_and_paper`, ported from SolidCraft's drawing sheet page). The
schematic paper and the Parts Library symbol preview draw as that sheet with a
soft shadow (`paper::card`); the symbol editor fills its canvas with it. The
optional shaded paper is the field colour, and wires, no-connects and
highlights take the theme colours with those roles. Each ink is mixed toward
black or white until it reads at 3:1 on the canvas and paper; when no mix does
on every surface, the better of plain black or white is used, so 3:1 is a
best-effort target rather than a guarantee. The symbol body is the paper tinted
toward the theme's warning colour, tinted further when it sits too close to the
canvas or paper by RGB distance, with no contrast check. Icons take the
theme's icon palette. Generic ribbon commands (Select, Line, Delete, Fit, Grid,
Settings, Measure, Align and similar) draw the pinned look's shared masters
through the toolkit's icon renderer (`ribbon_icons::shared_master`), so their
faces and accents follow the palette as SolidCraft's commands do. EDA commands
keep PCBcraft's SVG masters, recoloured by role, or native glyphs drawn in the
palette's line and accent roles; disabled commands fade all three the same way.
Stackup material colours stay PCBcraft's own for the theme's dark or light base. Imported
files go through `theme_files::parse` and `theme_files::add` and are saved in
their `solidcraft-theme/1` form in preferences. Per-tab surfaces keyed by
SolidCraft tab names are left out, as the toolkit allows. Not adopted yet: the
Day/Night slots for System, theme options and overlays in the picker,
export, accent colours and colour-vision modes. Control adapters migrate
inside that facade rather than putting toolkit-specific state in document
models. Accessibility role/identity APIs and scroll fixtures follow egui 0.37;
previously unnamed controls receive explicit accessible names.

Workspace picker identity includes its native viewport. A pane or window keeps
its own navigation, camera, selection and pending input authority. Clipboard
image events complete captured text reads without creating project data or
leaving a delayed paste destination active.

## Shared menus

The chrome menu adapter uses the kit's popup frame and menu row widget in
File, Help, context menus, submenus and ribbon dropdowns. The kit measures rows,
paints labels, shortcuts and check marks, and reports their accessible state.
PCBcraft supplies its command glyphs, popup placement and action handlers.
Canvas context menu rows show the same glyph as the ribbon command they repeat.
Rows that remove work, such as Delete, use the kit's danger row style
(`MenuItem::danger`): the label and shortcut take the error ink. A glyph drawn
from a shared master, such as Delete's, uses the kit's danger finish
(`icons::paint_danger`); PCBcraft's own glyphs are drawn in the error ink.
The application clears the shared widget geometry registry at the start of
each frame before drawing the primary and detached views.

## Shared Preferences

Appearance and Navigation use the kit's segmented choices, Views uses its
dropdown, and Schematic uses its checkbox for Auto-heal wires. The chrome adapter
maps widget indices back to PCBcraft's typed settings. Segmented choices use the
toolkit's named dropdown when the setting column is too narrow. The app installs
the shared icon set so those dropdowns can draw their indicators.

The window itself is the kit's Preferences window (`prefs_window::show`) behind
the thin `chrome::settings::window` adapter. It draws the page list grouped as
SolidCraft's is (Look: Appearance, Views; Work: Schematic, Libraries, Saving;
Input: Navigation, Shortcuts; Extend: AI, Updates), each page with its own kit
icon and a heading line saying what it covers. Search sits in the title bar:
Ctrl+F (Cmd+F on macOS) focuses it, typing anywhere outside a field goes to it,
the arrow keys move through the results and Enter opens one. PCBcraft's rows
take part in that search through the kit's `settings_search` gates, and keep
their keywords. Apply, Cancel and page defaults stay with PCBcraft: the window
keeps no snapshot, and Cancel applies the app's own theme and scheme rules.

Like SolidCraft's, the window is movable and not modal: a click outside it no
longer cancels, and the app behind it stays usable, including the panes'
navigation bars. Cancel keeps a setting
changed outside the window meanwhile (a status bar or ribbon control), and
opening Preferences again shows the requested page in the open window, so its
draft survives. Another dialog opened meanwhile (such as About) takes its place
and cancels the draft. It stays above floating
readouts such as the frame-time graph. Restore page defaults is always offered;
on a page without defaults (Shortcuts, AI) it does nothing, and during a
search it resets the page shown before the search. The automation
handles keep their names (`preferences:ok`, `preferences:page:Views`,
`preferences:search`). Narrow pages stack their labels above controls so a wide
field cannot expand the window past the viewport.
Interface scale previews its value in the slider while the pointer is held.
The app applies the scale on release or when a typed value is confirmed, so
the slider stays in place while it is being edited.

## Shared Home components

Home uses the kit's file page, navigation rail, headings and action tiles.
PCBcraft supplies the project actions, enabled states and schematic and PCB
glyphs. The page retains its compact card sizes and puts navigation above the
tiles at narrow widths. Recent projects still use PCBcraft's vector preview
cards, whose painters receive the current theme and card bounds. The kit's
recent list accepts texture previews.

## Browser and Selection filters

Browser branches use the kit's disclosure button as a separate keyboard and
pointer target. PCBcraft's row still handles navigation, context menus and the
PCB layer color control. Selection filters use the kit's checkboxes, including
the mixed state for All items. The filters stay local to each editor view, and
All items applies only to categories supported by that view.

## Parts Catalog controls

The expanded chooser and compact dock share the toolkit's search field and
Repeat placement checkbox. Density choices use its segmented control, while
short result panes use List and retain the selected expanded density. The Library
selector uses the shared dropdown through PCBcraft's labelled choice adapter,
which also serves property forms. The app owns query changes, library keys,
selected definitions, focus and placement authority.

The expanded catalog uses the shared modal frame, named close control, Dock
button and action footer. Manage libraries occupies the footer's independent
left action slot, including when Place is disabled. The bounded browsing area
hosts the catalog's toolbar and responsive panes, and the app handles Enter
confirmation and switching between expanded and docked presentations.

Library source management now lives in the Library workspace. Its Browser adapts
the pinned tree rows, with qualified host electronics icons in reserved slots;
its item tables use the pinned selectable table/cell primitives. Panel surfaces,
search, Type, compact region choices and source-action confirmations retain the
shared controls. PCBcraft supplies per-pane source navigation, exact native
previews and background source lifecycle. The old management modal is removed.

The project and definition Browsers use the same pinned tree rows: selected rows
take the workspace tint and the toolkit's lit-item bar, which keeps them visible
under 1-bit themes whose tint is the panel colour. PCBcraft paints its glyphs in
the reserved icon slot and keeps a labelled disclosure target over the toolkit's
arrow. The Browser card header uses the shared grip, a semibold title and the
toolkit disclosure; movable panel headers draw their position menu with the
toolkit's dots icon. Layers and the Net Inspector still use PCBcraft's row
painter, which provides the separate Layers color swatch target.

## Shared property dialogs

Symbol Properties and the net label forms use the kit's modal host, window
header, scrolling body and fixed action footer. PCBcraft handles field-level
Enter actions, validation and document changes. Escape, Cancel and backdrop
clicks dismiss the draft. An open dropdown handles Escape before the dialog
does. The scrolling body reserves room for its scrollbar beside the fields, and
a reopened dialog starts scrolled to the top.

Board Setup uses the shared modal host, header and action footer around a
bounded page editor. Its navigation and validation message sit outside the
page's scrolling fields. The primary action follows the draft's validation and
profile-loading state, and dropdowns handle Escape before the enclosing modal.

Assign Footprint uses the shared modal frame, title text, close control and
footer actions around its responsive browser panes. Place on board occupies
the footer's left action slot and has its own enabled state. The header close
control is named Close Assign Footprint so it remains distinguishable from the
footer's Close button. Each pane controls its scrolling and preview input.

Update PCB from Schematic uses the shared modal frame and action footer, with
the same title and close adapter as Assign Footprint. Its report uses the
toolkit's bounded list, checkboxes and action buttons. The All filter displays
a mixed state when some categories are hidden, while warning and error totals
count the complete report. The application controls review validity, update
approval and placement handoffs.

## Unsaved changes

The project save prompt uses the shared modal frame, title close control and
confirmation footer. Don't Save remains available when Save is disabled during
a file operation or omitted in the browser. Header close, Cancel, Escape and
backdrop dismissal retain the pending project. The app continues to own save
completion, failures, edits made during a save and subsequent close/open actions.

## Other dialogs

The common chrome dialog adapter uses the shared modal frame and named title
close control. Naming, hierarchy, arrangement, file-location, clipboard, layer
colour, library-editor and Assistant configuration dialogs inherit this host.
Long bodies scroll within the viewport below the fixed title. Each caller
retains its validation, focus, actions and document or connection lifecycle.

### Moving dialogs

Every dialog drawn through these chrome adapters can be moved by dragging its
title bar (#1031). The title bar is the card's top `kit::header_height()` band,
which each shared header fills. A press that starts on a header control, such as
the close button, does not move the card, and fields and buttons in the body keep
their own presses. The card stays inside the window, including after the window
shrinks; a card larger than the window on one axis keeps the host's leading-edge
placement there. The position is kept per dialog for the session and is not
saved, so a reopened dialog returns where it was left.

The pinned `ModalHost` anchors egui's modal area at the viewport centre and
exposes neither the area nor a position, and the toolkit's movable `Window` is
not modal. `crates/chrome/src/movable_modal.rs` therefore gives the host a
frameless body that spans the viewport and draws the dialog's frame inside it at
the dragged offset. Because the host's area always covers the viewport, its
centred anchor resolves to the viewport origin and the card's position depends
only on the card. The host keeps drawing the backdrop and owns focus, Escape and
input shielding. A click outside the card is reported as a backdrop click. When
the card's measured size changes, the pass is discarded so the card is redrawn
at its settled position. Widgets keep their real screen positions, so
`ui.handles` targets stay correct after a move. A position option on `ModalHost`
upstream would let the adapter drop the full-viewport body.

Matching groups uses the shared settings form, labelled choices, length fields
and the differential pair editor's choosers. Its group and member lists use
`rule_form::table`, a thin adapter over the pinned selectable table: plain
label cells that leave clicks to the row, a named live target per row and no
scroll area of its own. Each of the window's two columns is one
`rule_form::scroll_column`, which reserves the scrollbar's width beside the
controls and starts at the top when the window opens. The setup's inputs sit
in `rule_form::fields`, the toolkit's form scope (`kit::scope`), so text and
length inputs get the form's control fill and border; the settings form body
otherwise restores the host style, whose light-theme field fill matches the
dialog body. The group name uses `rule_form::text_field`, the interface-font
input the length fields use, rather than the kit's monospace plain-text field.

Ordinary command buttons and checkboxes use the shared toolkit through the
chrome control adapter, including Assistant permissions/configuration, library
authoring, Board Setup and clipboard options. Enabled and sized action layouts
retain their caller-owned availability. Net Inspector uses the shared search
field while keeping connectivity resolution and filtering in the app.

The remaining choice fields use the shared bounded dropdown, including board
materials/stackup, pin mapping, field appearance, library authoring and Assistant
model/mode selection. Typed option values remain with their existing callers.
The active-layer selector retains its colour swatch and full accessible value
while using shared dropdown chrome. Escape closes a dropdown before its modal.

## Workspace panels and Assistant

Floating workspace cards and ribbon cards use shared container frames. Panel
titles, grips, disclosure controls and catalog header actions use toolkit
presentation with PCBcraft-owned placement and drag state. Editor tabs use the
shared tab surface and close control while retaining pane focus and native
window commands. A panel whose content overflows keeps the theme's floating
scrollbar and reserves room for it beside the content. Assistant uses the shared
drawer frame, status badges, composer and message bubbles. Its protocol,
permissions, input limits and save/close lifecycle remain in PCBcraft.

Ribbon command groups use the shared ribbon renderer and its button metrics;
PCBcraft supplies qualified electronics glyphs, enabled/selected state and menu
actions. The command row no longer scrolls: the chrome adapter hands every
group of the tab to the toolkit's adaptive row (`ribbon::show`, which fits
with `ribbon::fit`), as described under [Adaptive command row](#adaptive-command-row).
The host retains per-workspace tab contents.
Inline ribbon fields align with the shared group height. App-bar quick actions
use shared button presentation within PCBcraft's existing native title-bar
placement; saved layout actions use shared menu rows under File.

Ribbon buttons are measured from their labels by the toolkit (54 to 76 points),
wrapping longer labels onto two lines. A group grows evenly when its caption
needs more room. The toolkit draws the separators between groups and centers a
single action such as Update PCB within its group.

### Adaptive command row

Each tab's groups are fitted to the room beside, or above, the persistent
fields, in the toolkit's order of small steps: buttons narrow to their minimum
width, groups hand their trailing buttons to their drop-down one at a time and
collapse to one button, and the last groups move into the **»** menu. Command
order never changes, and every command stays reachable at every width. A
group's caption, and a collapsed group's button, open the group's drop-down,
which lists all of its commands with their glyphs, shortcuts and check marks.
The **»** menu lists the folded groups with the same rows. Menus use the shared
popup surface and menu rows, keyboard navigation, disabled rows, Escape and
click-outside dismissal. The Symbol and Footprint editors' inline fields are
placed like groups; folded away, they open in their group's drop-down.

The adapter (`crates/chrome/src/workspace/fitting.rs`) keeps the hosts'
immediate-mode group calls: the tab's commands run once to describe the groups
to the toolkit and once more to receive what was chosen. Commands keep the same
live MCP name in every layout; see
[UI automation](../automation/ui-automation.md#locate-a-control). The toolkit's
ribbon customization (dragging commands between groups) and search reveal
highlight are not used.

Common labelled plain-text fields and property tabs use shared field and
segmented controls. Layer groups, text appearance and Assistant tool details
use shared disclosures over native persisted collapse state. Compact command
actions and source-category choices also use shared controls.
Each disclosure has its own identity scope, so sections can coexist and retain
independent collapse state without widget-ID collisions.

## Adoption boundary

Reusable UI presentation is supplied through the shared kit and chrome adapters.
PCBcraft retains its electrical canvases, previews, window/view identities,
pane and panel placement, input routing and document/connection lifecycles.
The app bar and ribbon compose shared controls around those host contracts.
They do not adopt SolidCraft's application-level panel runtime.

Native egui primitives remain where PCBcraft needs builder features absent from
the pinned standalone kit: password/length-limited text, cursor-controlled
inline edits, multiline clipboard input, coordinate tables, radio choices and
the opaque colour picker. Numeric parsing, snapping and delayed scale application
remain PCBcraft behavior. These are intentional adapter boundaries rather than
replacement copies of shared dialog or command-control components.

Status-bar unit/grid actions, filter reset, setup page navigation and bounded
footprint actions also use shared controls. Native selection rows remain inside
the shared menus and domain-specific preview lists.
The status bar accommodates the shared controls' minimum height so its grid
and unit targets stay below the canvas, including at larger interface scales.

## Ribbon tasks

PCB tabs are Layout, Draw, Analyze, Manufacture, Libraries and View. Layout
contains placement, routing, clipboard and selection edits; alignment actions
are in Modify's menu. Draw provides Line and Rectangle on the active layer.
The active-layer, Track / line width and Via pad / drill fields remain outside
the tab's fitted commands, fixed at the right on wide windows
and wrapping below them on narrow windows. These fields retain their identities
and values across all PCB tabs. Routing's working and planned subtools remain
in its Layout group. Analysis, fabrication, libraries and View retain their
respective commands.

Saved slots retain View=1, Analyze=2, Libraries=3, Sheets=4 and Manufacture=6.
Draw uses slot 7. Old Route slot 5 restores Layout; live `route` also aliases
Layout, while `manage` remains an alias for Sheets. Tabs unavailable in the
target workspace are refused before changing its state.

Copper drawing uses the existing atomic conductive-segment commands, so its
linework participates in connectivity, short checks, DRC and copper fabrication.
Non-copper graphics carry a physical stroke width in board format 16, retaining
format 15's reference text/position overrides. Earlier hairline outlines retain
their existing bytes. Explicit board artwork on silkscreen, mask and paste is
included in its matching fabrication surface; documentation layers stay in the
native board. Clipboard version 2 preserves graphic widths.

## Ribbon background

The outer ribbon strip is transparent, exposing each top pane's grid through
the margins around the workspace and ribbon cards. A deferred paint slot uses
the cameras after this frame's navigation, including independent split and
definition views. The background uses the same spacing, origin, opacity and
board grid style as the corresponding canvas. Drawing and selection operate
within the editor panes below the ribbon.

This follows the visual composition of SolidCraft's floating shell at the
pinned revision, whose viewport is painted before its ribbon cards. This slice
extends PCBcraft's grid background into those margins.

Both project workspaces expose a Grid toggle on the View ribbon and its Display
menu. Schematic and PCB visibility are saved independently, including through
the live preference interface, while opacity and the PCB's dot/line style are
retained when hidden. Showing a grid from older opacity-zero settings restores
default opacity for that workspace; showing a PCB grid set to Off starts with
dots. The renderer applies these choices to the canvas and ribbon margins.
Preferences shows Off when the PCB grid is hidden; selecting Dots or Lines also
turns its visibility back on, including when it was hidden from the ribbon.

## Smooth canvas navigation

Wheel input now drives a short (140 ms) camera transition through intermediate
logarithmic scales, with a fixed pointer or center anchor. Each camera owns its
pending movement; it is excluded from saved arrangements and split views.
Reversing direction replaces the old target immediately. Pinches and pan gestures
stay direct, while clicks, focus/host changes, blocked canvas input, Fit and
explicit centering discard outstanding motion. The camera advances once per
native viewport frame and requests repaint only until the target is reached.

Schematic, PCB layout, symbol and footprint editors share one manual zoom range,
up to 102400%, across wheel/pinch, live commands and saved camera validation.
Initial framing, Fit and snap grids remain appropriate to each document's content.
A workspace-specific manual ceiling needs a concrete constraint; none currently
requires an exception.

Dots and line grids fade their fine marks as their density limit approaches.
Every fifth mark stays visible, matching the next coarser grid at the transition.
Canvas and ribbon backgrounds use the same geometry and fade; actual snap spacing
and all authored dimensions remain unchanged.

## Canvas text during zoom

The pinned 0.41 toolkit supplies interface text painting and shared font definitions,
but no adapter for continuously scaled document text with bounded raster sizes.
`crates/chrome/src/canvas_text.rs` composes those installed fonts with egui's
existing text-mesh transform. Canvas text layouts share a small set of raster
sizes while their meshes and visual hit bounds scale continuously. This avoids
repeated glyph rasterization during smooth camera animation; interface controls
keep the toolkit's ordinary pixel-aligned text. Schematic fields, pin/body text,
net labels and PCB pad annotations use the adapter for both painting and bounds.
At sizes above the largest raster bucket, the same mesh continues scaling.

## Source and licence record

At v0.62.0, the shared UI kit and theme code are MIT OR Apache-2.0.
The look bundles separately licensed interface artwork under
`LicenseRef-SolidCraft-Brand` and fonts under OFL-1.1, alongside its MIT/Apache
code. The local migration was explicitly authorized by @travle1 on
November 10, 2026, identifying PCBcraft as an official Tangency Labs subproject
and directing inclusion of these crates. The request for an upstream written
record remains [SolidCraft #14690](https://github.com/tangency-labs/solidcraft/issues/14690);
that unanswered request is not itself a grant.

`deny.toml` limits the custom artwork licence exception to `solidcraft-look`
0.62.0. The previous Brand and Interface licence remains retained for historical
material, and the release's root Brand Licence is retained separately. Both
appear in About with the font notices. Git sources remain limited to the
SolidCraft repository with explicit revisions. Exact provenance and the
separate licences are recorded in [ATTRIBUTION.md](../../ATTRIBUTION.md).

## Validation

### v0.62.0 follow-up

The release update passed 143 chrome, 100 geometry, 19 STEP fixture, 2,465 app
and eight keymap tests, plus the board STEP diagnostic and hardware rendering
oracle. Strict workspace/all-target Clippy, browser compilation and the optional
WebAssembly kernel check passed. File and overflow captures in both themes
match the v0.61 control specimens byte-for-byte. The earlier consolidation
results remain versioned below; the
[v0.62 evidence](../../tools/performance/baselines/solidcraft-062/README.md)
records the fresh checks and their limits.

### v0.61.0 consolidation

The release consolidation passed 100 geometry, 19 STEP fixture, 143 chrome,
3,680 engine and 2,465 app tests on Linux. Existing 3D-view goldens required no
rewrite. Both normal and performance-harness all-target Clippy passed, as did
the browser build and geometry's optional WebAssembly kernel build. Standard
`egui_kittest/wgpu` rendered File and overflow menus in both themes. The hardware
ray-tracing oracle and isolated software-X11 native window lifecycle check also
passed. Windows and macOS still need hosted verification; these short checks
do not resolve the recorded Wayland endurance issue. See the
[raw evidence and replay limits](../../tools/performance/baselines/solidcraft-061/README.md).

### Earlier migration checks

The smooth-navigation follow-up passed 1,297 workspace tests with eight ignored,
formatting, Clippy with warnings denied, WebAssembly compilation, Trunk packaging
and dependency license/source/ban checks. Tests sample intermediate camera scales
at 30/60/144 Hz, pointer/center anchoring, reversal, bounds, transient-state
isolation, immediate pinch input and cancellation on input-owner changes. Dot
and line grid tests cover fading and continuity at density boundaries. Native
wheel replays captured intermediate frames in both workspaces, and browser
wheel replays were checked in dark/light themes without captured console errors
or uncaught exceptions. These checks verify the implemented motion behavior,
not a comparative frame-rate benchmark against SolidCraft.

The task-oriented ribbon follow-up passed 1,291 workspace tests with eight
ignored, formatting, Clippy with warnings denied, WebAssembly compilation,
Trunk packaging and dependency license/source/ban checks. Tests exercise task
ownership, wide/compact headers, existing editing commands, live tab selection
and refusals, saved task restoration and workspace fallback. Desktop captures
cover the PCB task tabs and compact headers; packaged-browser captures cover
both workspaces in dark mode and compact Sheets in light mode. The browser
also opened and cancelled the New sheet form, with no captured console errors
or uncaught exceptions.

The ribbon alignment and disclosure follow-up passed 1,289 workspace tests
with eight ignored, formatting, Clippy with warnings denied, WebAssembly
compilation and dependency license/source/ban checks. Regression tests cover
single-button group centering, matching View button sizes at wide and compact
widths in both workspaces, and independent Layers section toggles. Native
captures were inspected in dark/light themes, including a compact window,
schematic Update PCB and a configured two-copper-layer board without ID warnings.

After rebasing onto `6895130`, the same formatting, Clippy, WebAssembly and
dependency checks passed again, and the workspace suite passed 1,286 tests with
eight ignored. All 18 migration patches replayed unchanged, preserving their
author and co-author records.

The completion pass on November 11, 2026 passed formatting, workspace Clippy
with warnings denied, all 1,284 workspace tests (eight ignored), WebAssembly
compilation and dependency license/source/ban checks. The opt-in native window
lifecycle regression also passed on isolated X11, covering root retirement,
recreation, cancelled close and final-child shutdown. Desktop screenshots cover
wide/compact schematic and PCB ribbons, Assistant and property controls in both
themes. A packaged development web build from `trunk build --locked` was tested
in isolated headless Chrome: Home, both workspaces, grid toggles, compact layout
and Preferences theme changes rendered without observed JavaScript exceptions
or console errors. Windows, macOS and direct Wayland remain untested here.

On November 10, 2026, this slice passed `cargo fmt --all --check`,
`cargo clippy --locked --workspace --all-targets -- -D warnings`,
`cargo test --locked --workspace`,
`cargo check --locked -p pcbcraft-web --target wasm32-unknown-unknown` and
`cargo deny --locked check licenses sources bans`. The workspace run passed
1,240 tests, with eight opt-in or helper tests ignored. The split-editor,
detached-editor, clipboard and library-editor regressions exercise shared
history and per-view input; the image-only clipboard regression covers the new
egui event path. Detached menu tests deliver the child's requested paint after
egui 0.37's hidden sizing pass, because the headless harness settles root
repaints only.

The ignored `native_window_lifecycle` regression also passed separately on an
isolated nested X11 display. It destroyed the original OS window while retaining
the child's identity, recreated a root, cancelled close, and exited after
removing the final child. Creation/destruction notifications may trail a
software-rendered frame, so the driver waits for them while retaining its exact
identity/count assertions and deadline. The actual desktop app was rendered and
inspected at 1280×800 in dark mode and 800×600 in light mode, including Home,
the schematic editor and the wide workspace picker. These runs used temporary
settings and an isolated display.

The failure-path review followed root retirement, deferred commands, texture
updates without a root surface, stale window events and clipboard completion
through their callers. Tests cover root recreation, cancelled shutdown, final
child removal, stale view input and unsupported clipboard images. The eframe
comparison against the original 0.37.0 package confirmed that only the recorded
local patch files and manifest differ. Direct Wayland, Windows, macOS and a
packaged browser interaction run remain outside this slice's verification;
the wasm result establishes compilation only.

After migrating the menus, the workspace suite, Clippy, WebAssembly compilation
and dependency policy checks passed again. File menus were inspected on the
desktop at 1280×800 in dark mode and 800×600 in light mode. The ribbon body,
dialog layouts and panels still use PCBcraft's own presentation code.

After migrating the Browser disclosures and Selection filters, the workspace
suite passed 1,279 tests with eight ignored. Formatting, Clippy and WebAssembly
compilation also passed. An isolated X11 run verified the mixed checkbox and
branch folding at 1280×800 in dark mode, with a layout check at 800×650 in
light mode.

The property dialog and Board Setup migrations passed the same workspace,
formatting, Clippy and WebAssembly checks. The net label regression exercises
Escape with a dropdown open, Escape from the draft, and backdrop dismissal over
Home at both widths. Board Setup's compact regression checks that Escape closes
the page chooser before the draft. Its desktop layout was inspected at
1280×800 in dark mode and 760×520 in light mode, with the action footer visible
below the scrolling page editor. Dependency license, source and ban checks
also passed.

After rebasing onto main `0e81115`, the persistent PCB controls and active-layer
drawing slice passed formatting, Clippy with warnings denied, all 1,328 workspace
tests (eight ignored), and dependency license/source/ban checks. A packaged
WebAssembly development build also passed. Isolated native X11 and headless
Chrome runs covered the wide and compact ribbons; Chrome also exercised
single-click typed width entry with no observed JavaScript or console errors.
The regressions check physical graphic save/load, undo, clipboard widths and
fabrication layers alongside copper drawing and persistent control identities.
Windows, macOS and direct Wayland remain untested here.

PCB width and via dimensions now use shared Craft dropdowns with built-in choices
and Custom forms. Via pad/drill values are selected and validated together.
Custom values accept explicit units and can be remembered in local app settings,
independently of Board Setup profiles. Shareable and project-pinned routing
profiles remain unimplemented. Captions are centered on the actual dropdown
bounds with a short gap; the plain Layer & sizes section caption has no menu.
Movable card headers reuse the compact catalog's grip spacing without a title
hover fill. Plain title rendering retains shared grip and keyboard-focus
primitives; collapsible Browser headers show one action tooltip.

This follow-up passed all 1,332 workspace tests (eight ignored), formatting,
Clippy with warnings denied and the packaged WebAssembly build. Focused
regressions cover caption centering/spacing, the noninteractive section caption,
custom size validation and cancellation, stale view authority, local preset
restoration and neutral header hover/grip geometry. Isolated X11 and Chrome
checks covered both ribbon widths; Chrome confirmed that a custom width remained
available after an immediate reload, with no observed JavaScript or console errors.

The persistent section now uses the toolkit's caption font, row center and pixel
rounding, matching the Board caption baseline. The Board command group retains
its natural width beside Modify, with the two buttons centered inside it; spare
window width stays outside the group. Compact ribbons retain natural sizing.
Focused regressions cover the shared baseline and compact group sizing. The
later [adaptive command row](#adaptive-command-row) replaced the scrolling.

The alignment follow-up passed the focused app/chrome ribbon regressions,
formatting, Clippy and a packaged WebAssembly build. Native X11 screenshots
verified the full ribbon at 1920×850 and its compact controls at 760×650.

Board Setup dropdowns use their available field column rather than the default
narrow combo width. Copper-count rows show only numbers under the Copper layers
label. The stackup prompt and built-in preset names are checked for truncation
in both wide and compact forms.

The panel-tooltip and setup-choice follow-up passed all 1,335 workspace tests
(eight ignored), formatting, Clippy and the packaged WebAssembly build. The
native desktop check showed a single Collapse Browser tooltip with no title
hover fill. Rendered-galley regressions verified that the stackup prompt and
built-in preset names are not elided at 1200- and 700-point viewport widths.

The compact Board-group correction passed the focused app/chrome ribbon tests,
formatting, Clippy and WebAssembly compilation. Native X11 captures checked
1920×850 and 760×650 layouts. The wide-window regression verifies that Board's
button positions remain unchanged as the viewport grows from 1700 to 2600 points.


## November 13 compatibility update

The 0.41.0 kit retains the chrome adapters' control APIs. Its host-installed text
catalog is now installed explicitly, so shared menu/disclosure text renders as
English rather than stable message IDs. The retained English subset and licence
record are in `ATTRIBUTION.md`; source and licence checks accompany the new pin.
The local eframe native-root lifetime patch remains in place. Although the git
revision for egui-wgpu and winit advances with the kit, those patch directories
are unchanged between the two pins.

Inspected additions include the toast component and text-edit menu improvements.
The documented universal panel runtime still belongs to SolidCraft's application
and engine rather than these extracted libraries. PCBcraft retains its shared
host layout, native window routing and ownership. The toolkit's workspace card
supports side anchoring and an inner width rail; free floating in two dimensions,
height resizing and full-host expansion remain composed in PCBcraft's existing
shared Panel adapter using the toolkit's accessible sashes, surfaces and menus.
This update does not import SolidCraft's application or modelling session.

## Panel style

Preferences → Appearance → **Panel style** adapts SolidCraft's Floating and
Compact panel presentation to PCBcraft's existing card placement. The choice is
saved with the person's other settings and shared with live commands through
`panel_style` on `app.set_preferences`.

The chrome adapter publishes the choice each frame as the toolkit's own
`LayoutMode` (`Floating` or `Docked`), so every shared container built with
`Container::new` sees it, including `panel_host_frame(ctx, false)` and the
adaptive `Chrome` surface. Floating keeps the rounded cards, shadows and gaps
PCBcraft already used: 8/6 points around the ribbon and 12 points around
edge-anchored cards. Compact matches SolidCraft's joined shell. The ribbon and
workspace tile drop their margin and the gap between them, and the Browser, Net
Inspector, DRC, Properties, Layers, Selection filters and docked Parts Catalog
meet their canvas edge and each other in the toolkit's square, unshadowed
compact container with a tighter content inset. The Parts Library's Browser,
Items and Preview columns likewise drop their window margin and column gaps.
Cards docked in the same column
stack directly beneath the card drawn above them instead of taking a fixed share
of the column. A card a person dragged over the canvas keeps the floating frame
in either style.

The toolkit's compact container outlines every side and relies on a negative
outer margin to merge neighbouring outlines, which `panel_host_frame` resets.
Adjoining cards would therefore show doubled lines against each other and the
window edge. The chrome adapter keeps the compact container's fill, corners and
shadow but drops its stroke, and paints one theme-border divider only where a
surface meets the canvas or a neighbour: the ribbon's bottom, the workspace
tile's right edge, each docked card's canvas-facing side and bottom, and the
Parts Library Browser's edge beside Items. The choice changes presentation only: each view retains
its own dock side, floating coordinates and size, while project data and
history are untouched.

The toolkit has no host-side preference boundary of its own, so PCBcraft owns
the saved `floating`/`compact` names, the preference UI and the per-frame
publish. This composes `panel_host.rs`, `container.rs` and the `LayoutMode`
handoff from the pinned 0.41.0 toolkit; it does not adopt SolidCraft's
application panel runtime, its `Cards` geometry or its saved layouts.

## Compact workspace card

The workspace card uses SolidCraft 0.41.0's 88-point width and shared ribbon
height metrics as a minimum. Both cards
share the ribbon's measured outer height, including wrapped tabs and PCB fields,
and the shell reserves the resulting space above the canvas. Long workspace titles
wrap within the card. The pinned `app_bar::switcher` accepts a named kit icon
and returns only a click boolean; it cannot draw the host's electronics glyphs
or return the response needed by the existing accessible popup. The chrome
adapter therefore retains its shared card, theme and font composition and
viewport-scoped popup rather than replacing that interaction.

## Window and pane chrome

Saved project layouts now use File's shared menu surface and aligned rows instead
of persistent title-bar tabs. The project title uses the available bar width,
truncating only when the utility controls and drag space need the room. Pane headers retain the pinned Craft tab shape and
close control, with the host extending each canvas palette/grid behind unused
header space. Headers consume their exact height without trailing widget spacing,
so the canvas meets the tab edge without an unpainted band. Tab surfaces and selection ink use the workspace palette so labels
remain readable over either canvas in both themes. The existing background projection
serves ribbon margins and pane headers after camera navigation. Title-bar movement
follows the pinned Craft helper's drag threshold, keeping ordinary clicks in the
app for double-click maximization. PCBcraft retains
separate foreground hit regions for its title/brand/gap placement and native controls
above modals; its existing native-grab recovery still covers consumed drag releases.
No toolkit version or dependency changes are required.

## November 26 update to 0.50.0

The pin moves from 0.41.0 to the SolidCraft 0.50.0 release, together with the
viewport, render, GPU, geometry and solidcore crates from the same revision.
SolidCraft now vendors egui 0.37 with its own fixes, and its egui-wgpu and
toolkit build against that copy, so the workspace patches `ecolor`, `egui`,
`emath`, `epaint` and `epaint_default_fonts` to the same revision. The local
eframe and egui-winit patches stay; egui-winit names SolidCraft's new
`ViewportBuilder::native_owner` field the way SolidCraft's copy does.

The adapters keep their existing behaviour through the API changes:

- The Part document tab strip sets the kit's new multi-view fields (views,
  layouts, switcher, tear-off) off, so part documents stay plain tabs.
- `panel_host_sash` takes a separate drawn rectangle, a `SashAxis` and a keyboard
  flag. The adapters draw the grab area, map their horizontal/vertical flag to
  the axis, and stay Tab stops as before.
- The ribbon's new `planned` flag is off, and the 3D compass passes no Turn
  Around label, so it shows no Turn Around chip.
- The 3D render frame fills the renderer's new fields with their neutral values:
  no section planes or hatching, no hovered or moving bodies, and the still-picture
  edge width.
- The planar adapter passes its kernel's zone tolerance to the kernel's
  `check_regions`, and the board mesh reports the tessellator's new vertex-limit
  error.

The earlier local `solidcore-ops` STEP composition backport is removed: the
pinned revision includes the upstream fix (SolidCraft #17776).
