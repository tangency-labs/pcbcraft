# Parts Library workspace scope (#315)

[![Parts Library with the built-in source selected, search filtered to resistor 0603, and its footprint preview.](../book/images/parts-library.png)](../book/images/parts-library.png)

The implementation follows the browse and orderable-parts renders supplied by
@travle1 in [#315](https://github.com/tangency-labs/pcbcraft/issues/315). Their
composition is the reference; the running application's pinned Craft controls,
type, colors, spacing and interaction states define the visual treatment.

| Region | Delivery in #315 |
| --- | --- |
| Shell | Fifth available workspace, shared workspace picker and ribbon, Browser, Preview, pane headers and native window actions. It opens without a project and supports mixed splits with definition editors. |
| Sources ribbon | Add library (native folder or bundle), Add connection (persistent provider connections; desktop starts with Git), Refresh, Relocate, Remove/Disconnect and Delete, with availability derived from the selected source and platform. A disabled source action names its reason in its tooltip. A folder that did not load cannot be deleted; Remove takes it off the list, and a remembered folder can also be relocated. Existing Sources and Manage libraries actions navigate here. The old management modal is removed. |
| Browser | Built-in and Libraries groups, each listing its sources by shown name (case-insensitive); source icon, name, count, read-only mark and exceptional status; four child rows: Symbols, Footprints, Generic parts and Orderable parts. The Browser header menu expands or collapses all branches. Missing and failed registrations remain visible with diagnostics. |
| Library list | Search and Type choice, selected source name/location/license, count, selectable rows, Type, Category, Packages, Orderable and revision columns. Generic parts expand to show their orderable parts and counts. Category records remain dependency metadata rather than a fifth tree row. |
| Orderable list | Flat view of the same manufacturer records, with Manufacturer, Part number, Generic part, Package, Value, Datasheet and Rev columns. Search includes manufacturer and part number. |
| Preview | Actual native symbol/footprint geometry or a record summary, identity and revision, license and provenance, category/units, packages and pin mappings, orderable parts/specifications, the authored description, keywords and labeled links of generic parts, available revisions and exact dependencies. Missing dependencies and quarantined conflicts remain explicit. |
| Compact layout | Shared controls and surfaces, bounded scroll regions, accessible Browser/Items/Preview choices when three usable columns cannot fit. Long names/paths truncate with full text available. |
| Desktop lifecycle | Remember folders, reload at startup, refresh/relocate, validate and install bundles into unused folders, reject fully redundant bundles before writing, forget registrations on Remove, and confirmed system-trash deletion of writable folders with no unpublished editor changes. |
| Browser lifecycle | One-time folder or bundle reads under native limits; remember names without disk handles or contents; reload shows Needs reopening and supplies no items until reopened. Remove forgets the entry; Delete is unavailable. |
| Shared state | Per-pane browsing state and existing view placement/lifecycle. Live MCP can choose and inspect Library. Browsing and source changes preserve project bytes, revision, dirty state and undo history. |

### Choosing a 3D model

**Basic components** and individual project libraries containing generic parts
open on **Generic part**. Choose **All** to see every record in the library.

Each built-in 0402, 0603, 0805 and
1206 resistor and capacitor includes a symbol, a mapped footprint and a STEP
model. In the schematic's Parts Catalog, choose the size you need and enter
the resistance or capacitance. You can still choose the plain symbol if the
package is undecided.

The 0402 LED and the 2.54 mm pin headers (1x02, 1x03, 1x04, 1x06, 1x08 and
2x03) come as complete parts in the same way. Choose **LED 0402 (1005 metric)**
or, for example, **Pin header 1x04, 2.54 mm** to get the body along with the
symbol and footprint. A symbol you placed earlier without a part keeps its
footprint and stays without a body. The LED body carries no polarity mark, so
check its direction on the silkscreen: the bar is at the cathode.

Set **Type** to **3D model** to browse the individual bodies. These models use nominal
dimensions. For enclosure clearance, check the exact part height against its
datasheet or import the manufacturer's STEP file.

On desktop, right-click a footprint or generic part and choose **Edit 3D model…**.
For a read-only item, **3D model on copy…** opens a separate draft. Selecting
a generic part shows its package model in Preview. An embedded model remains
available when the original source library is offline.

In the Footprint Editor, select **Definition** and use **3D model › Browse…**
to set a linked default, adjust its position and rotation, or choose **No default**.
Apply records the change in the footprint's undo history. The board viewer
uses that default when the package has neither its own model nor an explicit
**No body** setting. A linked default requires its library and exact revision
to remain available.

Rotation turns the model about X, then Y, then Z. The preview matches the
board for compound turns, such as a connector stood up and then turned. For
the stored angles and the order of each axis, see
[imported footprint bodies](../design/3d-model-records.md#imported-footprint-bodies).

### How to import a 3D model

1. Open **Parts Library** and make sure a writable folder library is listed
   (**New › Library** creates one). Without one, the tool is disabled.
2. Click **New › 3D model** ("Import 3D model…") and pick a `.step` or `.stp`
   file of at most 64 MiB.
3. In **Import 3D model**, choose the **Library**, check the **Name** (it starts
   as the file name), enter the **License**, choose **Redistribution**
   (Allowed, Not allowed or Unknown; there is no default) and say where the file
   came from in **Source**. Only the file name is recorded, never its folder.
4. Click **Import**. The file is read and checked off the editor loop; the
   library notice says "Saved <name> to the library." or why it was refused.
   A refusal before the read starts stays in the form.
5. The model is listed in the library with the type **3D model**, under the
   library's **3D models** branch in the Browser, and with **Type › 3D model**.

If a picked filename contains non-UTF-8 bytes, the form shows escaped bytes
(such as `\xff`) and asks you to rename the file and pick it again on Import.

Selecting a saved model on desktop displays its geometry in **Preview**, fitted
to the pane. Drag with the left button to orbit, drag with the middle button to
pan, and use the wheel or **− / +** to zoom. **Fit** frames the model again.
Each pane keeps its own camera. The selected revision, license and provenance
remain available alongside the preview.

![Saved STEP box in the desktop Parts Library Preview.](../book/images/parts-library-step-preview.png)

The preview reads the library's saved asset, verifies its recorded size and hash,
and applies its source-frame correction. Moving the original import file does
not break it. Missing, changed or unsupported geometry shows a reason in Preview;
metadata and library navigation remain available. **Retry** reloads the selected
asset after it has been restored. Geometry loads off the editor loop, with one
load running at a time; obsolete selections cannot replace the current picture.
Browser builds show a desktop-renderer notice instead of a STEP viewport.

Package bindings are authored by the part model control described in the
[3D model records contract](../design/3d-model-records.md#delivery-order).
The [desktop board view](../pcb/board-3d-view.md#component-models) uses the
project's pinned package and resolves linked or embedded STEP geometry.
The form runs the same `app.library_import_model` command an agent uses; see
[importing a 3D model](native-library-sources.md#importing-a-3d-model).

The mockups also illustrate later work. New library, New symbol, New footprint,
New generic part, Edit, Edit copy and the part form belong to #308/#309. Category/Package/Manufacturer/Value filtering and Compare to
#311; update availability and adoption to #312. Descriptive part metadata
(#314) is implemented. Generic parts can carry a description, keywords
and labeled HTTP(S) links, the part form and Preview show them, and Parts
Library search matches description and keyword text (not link text). See
[descriptive metadata](part-schema.md#descriptive-metadata-and-search) for the
contract. Git and remote
source examples belong to #93/#94. Planned controls may remain visible with the shared disabled treatment, as requested by @travle1; they do not execute actions. Invented sample records do not enter the catalog. The Parts Catalog placement picker remains
its existing workflow.

The pinned toolkit already provides tree rows with disclosure/count/status slots,
selectable tables with shared columns, ribbon groups, panel surfaces, search,
choices and confirmations. Adapters belong in `crates/chrome`; the host owns
source identities, filtering, selection, commands and filesystem work. Native
symbol and footprint geometry reuses PCBcraft's qualified preview painters.
Any presentation gap discovered during implementation must be recorded here.

Verification targets the source lifecycle and the new workspace: project-state
invariance, late/stale worker completion, no-clobber installation, redundant
installation refusal, dirty editor protection, browser reopening, source
diagnostics, real selection/filter input, mixed panes and MCP inspection. Visual
QA compares wide dark and compact light renders with the reference composition
and existing app. This work makes no presentation-latency or Wayland endurance
claim and does not require repeating unrelated routing/DRC benchmarks.

The pinned kit has the upright-books `library` master, which the workspace uses.
It has no standalone source-refresh master or folder Add/Relocate/Remove variants.
Those ribbon actions compose its existing folder with original action marks;
the refresh loop is original chrome geometry using the kit's icon weight and
palette. Native drawings remain separate from these generic interface graphics.
Preview uses the existing draggable/collapsible panel host and docking menu.
Its default right dock reserves a full-height column aligned with Browser and
Items; only an explicit Float choice or header drag overlays the table. The
shared panel adapter supports exact dock slots while preserving the existing
canvas-card spacing elsewhere. Runtime drag ownership remains with the pane
between frames. Shared pane headers are clipped separately from workspace
content, and every workspace uses the same native-window resize epilogue.
Add library opens a trigger-anchored Craft menu with full-width action rows for
native folders and bundles. The **+** beside **Sources** in the Library Browser
and **Add connection** on the ribbon open the same provider menu. Choose **Git**,
paste a URL and test it or browse to a local repository. Preview the default
branch's library or choose a revision and library by name and path. **Connect**
validates the selected records and saves the offline snapshot.


Preview navigation is presentation state owned by each pane. Symbol and footprint
canvases share the footprint picker's pointer-centred wheel zoom and drag-to-pan,
with independent cameras, Fit and zoom buttons; double-click also fits. Selecting
another item or revision resets both cameras. Wheel input over geometry zooms
that canvas, while wheel input over metadata continues scrolling the inspector.

A floating Preview uses the pinned toolkit's accessible width and height sashes,
with arrow-key adjustment after focus. Its position menu provides Expand and
Reset size. Dimensions survive docking and saved local arrangements; older
arrangements without dimensions retain the default size. Escape or focus loss
cancels an active resize. Expanding the Preview changes only its host layout,
never a library record or project document. The pinned kit's workspace card supplies side anchoring and an inner width rail.
Free positioning, independent height and full-host expansion are composed in the
existing shared `Panel` adapter using the kit's accessible sash controls.

Desktop Preview renders saved STEP models with a separate 3D camera, alongside
the existing 2D symbol and footprint previews. It shows STEP face colors
over body colors and uses gray for surfaces without a supported color.
When a package has a footprint, Preview generates a green sample board from
its pads, holes and slots. The board and pad thicknesses are illustrative and
do not affect saved alignment or fabrication output. Standalone STEP models
appear without a board.

Live clients use `app.library_browse` with `preview: "symbol"` or `"footprint"`
and `fit`, `zoom_percent`, or paired `pan_x`/`pan_y` values in logical canvas
points. Inspection reports both independent cameras. The existing
`view.set_panel_position` accepts `panel: "preview"` in a Library pane, with
paired `width`/`height` for floating placement. Invalid compound requests leave
both browsing and navigation unchanged. These commands share the GUI's camera
and panel state without editing project data.


The picker orders Schematic, PCB Layout and Parts Library before the definition
editors. All five working workspaces use the shared chooser's fixed wide tile
or fixed compact button at one breakpoint. A title's length and extra ribbon
control rows do not change that chooser's dimensions. The display name is Parts
Library; its stable command/layout key remains `library`.

## Part documents (#309)

The New generic part action and Edit/Edit copy for generic and orderable records
open session documents inside this workspace. Browser keeps its source/project
navigation; Items shows the association form, while Preview shows the selected
symbol unit and package footprint. The Browse tab returns to browsing without
discarding the form. Choosing another source in Browser also returns to Browse.
The mapping table and document controls compose the pinned Craft table, choices,
fields and buttons through `crates/chrome`; correspondence highlights reuse
original electronics geometry. This composition needs no new generic control or
external asset. The form and Preview follow the contract in
[descriptive metadata](part-schema.md#descriptive-metadata-and-search). See the [part document workflow](native-library-sources.md#generic-and-orderable-part-documents)
for publication, close protection and shared commands.

Part association fields show their selected item and a Browse action. The chooser
uses catalog search, a library filter, native preview and explicit exact revision
selection, with 50 results per page. It does not expand every installed record
into a field dropdown. Matching metadata is rebuilt only when the query, filter
or source generation changes. The shared table's explicit row-reveal API keeps
keyboard selection visible; narrow hosts use Results/Preview choices inside the
same bounded chooser and fixed Choose/Cancel footer.

Part documents keep their fields on a bounded reading rail when Items is expanded.
Symbol is optional and can be cleared. The Footprints section has an **Add
footprint…** action that opens the searchable chooser; choosing creates one package
and cancellation leaves the document unchanged. A symbol-less part previews its
footprint without a blank symbol column. Pin mapping appears only when both a
symbol and footprint are present.

Named part-document tabs remain visible while browsing. The shared tab strip
shows unsaved dots, keeps the selected document visible through overflow, and
supports ordering and close protection. Selecting a draft returns compact hosts
to Items; Browse and source-tree navigation retain the open session document.
The part form keeps its primary Publish action in a fixed footer outside the
scrolling fields. A single footprint needs no package selector. Package details holds its name,
and **3D model** appears below the footprint. **Browse…** on the 3D model
row chooses an exact [model record](../design/3d-model-records.md), **No body**
marks a package that has no body on purpose, and **Clear** leaves it unbound.
On desktop, **Import STEP…** saves a new model to a writable folder library
and links it to the selected package if the draft is unchanged. Preview shows the model against the footprint pads as you
edit the alignment. Rotate the model about X and Y to seat it, then about Z
to match pin 1. Adjust the offsets in millimetres and click **Apply alignment**
to keep the changes in the draft.

Right-click a Parts Library row to copy its reference or edit a copy of a part,
symbol, or footprint. Writable sources also offer Edit and Delete. A copy of a
project part can preview embedded models and choose pinned definitions while
the project is open. Publishing still requires the original dependencies to
be available in the library catalog.

From a placed symbol or footprint, **Edit package 3D model…** opens the part
draft or starts an independent copy when the original is read-only. Publishing
a revision leaves existing placements pinned until you update them.

A bound model shows its alignment: offsets in millimetres and rotations in
degrees, which stay pending until **Apply alignment**, like supply ranges.
Pending alignment stays with its package while another package is shown, and
is dropped only when that package is removed or loses its model.

The docked Preview width is limited by the available workspace rather than a
fixed 640-point cap. Its sash leaves at least 360 logical points for Items and
the Browser's current width; narrower hosts still use the existing compact
Browser/Items/Preview choices. `app.library_browse preview_width` accepts a
preferred width from 240 through 65535 logical points, clamped to the current
viewport during rendering. Browser width and project contents are unaffected.

**Item › Delete part** removes the selected generic/orderable identity's revisions
from a writable external folder, after review and dependency checks.
**Item › Delete symbol** does the same for a selected symbol, and **Item › Delete
footprint** for a selected footprint; parts in loaded libraries that use the
symbol, or have a package using the footprint, block removal (#707). When a
delete tool is disabled, its tooltip names the reason. **Delete
library** remains a separate source action. See the [source guide](native-library-sources.md)
for trash recovery and platform limits.

**Share › Export** (#310) is available: it writes the library selected in Browser
to one bundle file that Add library can install, and is disabled for project
pins. See the [source guide](native-library-sources.md) for the file, dependency
report and browser download.

**Share › Import › From KiCad…** (#338) opens a window on desktop that searches a
KiCad symbol library, previews its symbols and imports chosen ones into a
writable library; see
[importing symbols from KiCad](kicad-symbol-libraries.md#importing-symbols-from-kicad).
In the browser the tool is disabled.
