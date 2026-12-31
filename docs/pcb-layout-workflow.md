# PCB layout editing workflow

Workflow and plan first recorded November 9, 2026; board-rule and net-class
status updated November 14, 2026. Related work:
[#54](https://github.com/tangency-labs/pcbcraft/issues/54) (board workspace), [#56](https://github.com/tangency-labs/pcbcraft/issues/56) (tracks, vias and interactive routing),
[#57](https://github.com/tangency-labs/pcbcraft/issues/57) (copper zones), [#58](https://github.com/tangency-labs/pcbcraft/issues/58) (DRC), [#59](https://github.com/tangency-labs/pcbcraft/issues/59) (fabrication outputs),
[#77](https://github.com/tangency-labs/pcbcraft/issues/77) (net classes and rules) and [#95](https://github.com/tangency-labs/pcbcraft/issues/95) (two-layer track and via editing).

This guide follows a board from placed footprints to fabrication files.
See the [PCB layout design plan](design/pcb-layout-gaps.md) for staged work
and the [capability inventory](capabilities.md) for current limits.

## The workflow today

When a project has no board, PCB Layout shows **Create board** and **Open
schematic**, along with the sequence for board setup, adding schematic footprints
through Update PCB, and drawing the outline and routing. Opening the workspace
or returning to the schematic does not create a board. **Create board** opens
Board setup as a draft. Cancel returns to the empty state without changing the
project; **Apply board setup** creates the board and saves its settings together
as one undoable edit. Board defaults and net classes become available after creation.

The PCB ribbon separates Layout, Draw, Analyze, Manufacture, Libraries and
View. Layout groups placement, Route, clipboard, selection edits and board
setup/synchronization; alignment is available in Modify's menu. Draw operates
on the active layer, while layer, width and via settings stay visible across
tabs. Analyze holds checks and inspection; Manufacture holds outputs.
Planned tools remain disabled in their task's menu. Every edit below uses a
revision-checked engine command that the GUI, live MCP and headless MCP share.
Each edit is one undo step.

Select a layer and use **Color…** beside **Active layer** to open its color
picker. The swatches in **Layers** open the same picker for individual layers.
Front and back solder mask default to green, and a color override applies to
both PCB Layout and the 3D viewer for that layer.

| Step | What works | Where |
| --- | --- | --- |
| Set up | Copper count, stackup and materials, silkscreen settings | Layout › Board › Setup |
| Place | Assign packages, place, move (M or drag), rotate (R), flip to the bottom side (F), exact X/Y/rotation/side in Properties, align and distribute | Layout › Place / Modify, Properties |
| Draw | Active-layer lines and rectangles, circles and arcs on any layer except copper, corner rounds and chamfers, numeric dimensions and [silkscreen QR codes](pcb/qr-codes.md) | Draw, Properties |
| Route | Tracks with an explicit width and clearance-aware 45° walkaround, **Shift+Left Click** or **Place next section** (with dimmed-tail preview while holding **Shift** or hovering the button, and **Ctrl+Shift+Click** for off-grid placement) to commit only the first previewed leg. Stable snapping to pads, track ends, circular arc ends and midpoints, and vias. Through vias with V or PgUp/PgDn mid-route, plus standalone vias | Layout › Route |
| Modify | Click, box and U (connected) selection. Selection filters for tracks and vias. M and selection moves, held track drags and D with the [active router policy](pcb/route-planning.md#track-shove), width and via size in Properties, per-track/via locks, Delete. [Circular arcs](pcb/circular-copper-records.md#editing-circular-tracks-in-pcb-layout) are selected, moved, rotated, deleted and given a width or layer the same way | Layout › Modify, Properties |
| Inspect | Net highlight (`), ruler (Ctrl+Shift+M), DRC with canvas markers, [DC voltage drop](pcb/voltage-drop.md#check-a-routed-net-in-pcb-layout) for a selected track's network, board summary when nothing is selected | Analyze, Properties |
| Output | Gerber X2 copper with net and pin attributes, mask, paste, silkscreen and outline layers, plus separate [Excellon drill files](manufacturing/drill-files.md#fabrication-drill-files) in one archive | Manufacture › Fabrication › Output Setup |
| View | Mirrored bottom view, layer visibility and colors, [placement dimensions and relations](pcb/placement-dimensions.md#on-the-canvas), [test points](pcb/test-points.md#see-the-marked-points) | View › Navigate › Flip view, View › Display, Layers |

When items overlap, hover over them and press **Shift+Space** to cycle through
the selectable items at that point. A click on overlapping tracks starts with
the active copper layer. Layer visibility and selection filters also apply when
cycling. Tracks and vias in the gaps between footprint pads can be clicked
directly.

On a straight-sided Board Outline, drag an edge to move it parallel to
itself or drag a corner to reshape it. Right-click an edge to add a vertex.
To move the entire outline, select it and press **M**.

Choose **Draw → Corners → Round** for a tangent arc or **Chamfer** for a flat
cut. Both commands also appear in Properties. Right-click a selected outline’s
sharp corner to target just that corner. In the dialog you can select several
corners or the whole outline. Enter the **Fillet** radius or **Chamfer** distance, check
[the live preview](book/images/outline-round-preview.png), and click **Apply**. One Undo restores the previous outline.

Click a rounded corner on the canvas and edit its [**R** measurement](book/images/outline-round-radius.png) to move
both tangent points along the adjoining straight edges. Leave some straight
length between neighboring rounds. A round that crosses another edge or
cuts away an opening is refused. Curved edges export as native Gerber arcs
but still prevent generating a whole-board zone. The [zone editing guide](pcb/copper-zone-outlines.md#drawing-and-editing)
describes the shared axis alignment and vertex controls.

With **Board Outline** active, choose a tool on **Draw**. For a single
**Line**, click both endpoints and press **Enter**. For a **Circle**, click
the center and a point on the rim. For an **Arc**, click the center, the
start and then the end direction. The shorter sweep is used. Click the
length, diameter or radius to edit it. A line keeps its first endpoint and
direction. A circle keeps its center, and an arc keeps its center and sweep.
Drag the rim of a circle or a standalone arc to resize it. To move the
whole shape, select it and drag its center handle or press **M**.
For an open chain, click a segment to edit its length. Its second point
moves along the segment and the next segment shares that point. Separate
drawings do not stay connected when you resize them.

**Circle** and **Arc** work the same way on every visible layer except copper,
including silkscreen, mechanical, fabrication and user layers. The new shape uses
the current line width and stays selected, so you can click its diameter or radius
or drag its rim straight away. Unlike a Board Outline cut-out, a technical drawing
may cross the board edge or another graphic. It does not change the board edge,
clearance to the edge or copper zones. On a copper or hidden layer both tools are unavailable, and
switching to one cancels an unfinished shape.

**Track / line width** sets the stroke for new drawings. To change an
existing path, select it and edit **Properties → Line width**. This changes
every segment's stroke without moving the board edge. A hairline has no
physical stroke width. Use the button beside **Hairline** to apply the
current width before editing it.

Select a closed outline to see its overall width and height.
Click an edge to show its length, or a corner to show X and Y. Click a value
on the canvas and type a length or expression in the board's units. The preview
shows what will move. Press **Enter** to apply it in one undo step or **Escape**
to cancel. Double-click a corner to chamfer it. Width and height also remain
available in **Properties**.

Width and height also work for a board with rounded corners. The straight edges
between the corners change length and every radius stays. Dragging an outer straight
edge does the same and keeps the opposite side in place. A size the corners don't
fit in is refused, with the smallest one that works.

Drag a dimension line or its value to reposition it in the current view.
The arrows flip when space gets tight. Click the rim of a circular cutout
made from two semicircles to see its diameter. Measurement
positions are temporary and leave the saved board and undo history alone.

Width keeps the left side (right in a flipped view) and moves vertices past
the midpoint on the other side. Height keeps the top and moves vertices below
the midpoint. Changing an edge length moves only its second corner along the
edge, so the adjoining edge may change angle. An edit that crosses the outline,
collapses an edge, or touches, crosses or swallows another outline or cutout
leaves the board unchanged. The project saves the resulting geometry. These
edits do not constrain later drags.

Copper connectivity is derived from overlap on shared layers. Track edits and
footprint transforms refuse new shorts in the copper they touch. DRC separately
reports existing islands that contain conflicting intended nets, including direct
pad contact and via-mediated connections. It uses accepted board connectivity when
available and otherwise the project-wide logical graph; names are display text,
not the identity used to compare memberships. DRC checks the board without editing
it. A `pcb.check_design` request can override the fixed defaults for that run. Short
findings include sorted copper references and the involved component-terminal keys,
grouped by snapshot-local net index. Unconnected findings carry the same `nets` entry
for their one net, and the message names it, such as "Unrouted connection on net GND".
Those indices must not be used as saved bindings.

### Set up the board

In **Layout → Setup**, select the copper count and the board layers you need.
Use **Physical stackup** to review the construction. When the settings are
ready, choose **Apply board setup**.

[![Board setup showing the two copper layers, Board Outline, physical stackup navigation, and Apply board setup.](book/images/board-settings.png)](book/images/board-settings.png)

### Bring the schematic onto the board

Use **Update PCB** to review the parts and connections that will transfer. In
this two-resistor example, Update PCB is waiting for a footprint for R2. Choose
**Assign footprint to R2** to resolve the error, then review the mappings and
connections before applying the update. If **Place new footprints after updating**
is checked, the new footprints follow the pointer until you click to place them.

[![Update PCB from Schematic lists the proposed footprint and net changes and offers Assign footprint to R2 beside the missing-package error.](book/images/update-pcb.png)](book/images/update-pcb.png)

[![After applying the update, both resistor footprints are attached to the pointer and ready to place as a group.](book/images/place-footprints.png)](book/images/place-footprints.png)

### Draw the outline and route copper

Set **Board Outline** as the active layer, then choose **Draw → Rectangle** and
click opposite corners to create a closed outline. On the routed LED flasher
example, the outline is the white rectangle around the footprints and copper.

[![Drawing a rectangle on the Board Outline layer, with the second corner previewed before clicking.](book/images/outline-preview.png)](book/images/outline-preview.png)

[![PCB Layout with the LED flasher's rectangular Board Outline, Top and Bottom layers, and footprint, track, via and unrouted counts.](book/images/board-view.png)](book/images/board-view.png)

Select a copper layer and choose **Layout → Track** (or press **X**). Start on a
pad, then move toward another pad or copper on the same net. The router
highlights that net and previews the new copper before you commit. To
practice on a copy of the flasher, remove a short track segment first to
make an airwire visible. **V** inserts a through via during routing.

[![Route preview on the LED flasher highlights the top-layer net and shows the repair from R1's pad toward the existing track.](book/images/route-preview.png)](book/images/route-preview.png)

### Customize a placed pad

Double-click a footprint or choose **Footprint Properties…** from its context
menu to open the Footprint Properties dialog. Enable **Pads** in Selection
Filters to target pads, then double-click a pad or choose **Pad Properties…**
from its context menu. Each dialog shows a live 2D preview of your draft.
In **Pad Properties**, choose the copper layer or mask or paste opening you
want to change. A copper layer inherits the shared land unless you give it
custom geometry or omit the land. On a plated through-hole pad the drill
remains the same across the stack. Choose **Apply** to change this placement's
pad. **Reset to footprint** stages its pinned footprint defaults. **Cancel**
discards the draft.
Use Pad Properties in the Footprint Editor to change defaults for reusable
footprints.

### Check the board

Choose **Analyze → DRC**. The DRC card lists findings and the canvas shows where
they occur. Select a finding to select and frame its objects, then run the
check again after editing; an out-of-date finding does not navigate. The removed track from the routing exercise produces the unrouted
connection in this example.

[![DRC reports one unrouted connection on the LED flasher and marks it on the board.](book/images/drc-unrouted.png)](book/images/drc-unrouted.png)

### Export and review fabrication files

After checking the board, open **Manufacture → Fabrication → Output Setup**.
Choose which Gerber layers and drill files to include, and tick **Gerber X3
assembly layers** to add the component outlines and pin flashes of each side to
the same package. Select **Generate ZIP**
and save the package. Open the **Manufacturing** workspace and choose **Open ZIP**
to inspect the package you saved. Toggle layers separately to review copper,
silkscreen, the board outline, drill hits and the assembly layers.

For a bare-board panel, leave assembly layers off and choose **Repeat board in a panel**.
Set rows, columns and gap, then expand **Copy rotations** for clockwise quarter turns
in reading order. **Rails and registration** adds edge strips, top-side fiducials
and non-plated tooling holes. Measure their centres right and down from the panel's
top left. Include Board Outline, top copper, top mask and drill to see all these features.
Check the displayed minimum gap before generating. **Save recipe** records the layout
as one undoable project edit. Reopening the recipe and generating again uses the
current board, not a frozen copy. The profile contains closed contours; it does not
add breakaway tabs or scoring. **Check connectivity** in Manufacturing reports a panel
of several copies as unsupported.

[![Manufacturing preview of the LED flasher ZIP showing the verified package, preflight, layer toggles, and plated drill sizes and counts.](book/images/manufacturing-review.png)](book/images/manufacturing-review.png)

## Preview the board in 3D

Choose **3D render** from the workspace picker. Open it beside
PCB Layout to watch outline and hole changes as you edit or undo. The left
**Browser** lists the project's boards and highlights the one shown in this pane.

You can orbit the board while its components load. In the browser, the
preview uses STEP models embedded in the project. A Web Worker builds the
board first, then adds the components. Turn off **Visibility filters →
Components** to inspect the bare board.

On desktop, PCBcraft also reads linked models and supports ray tracing. It caches component
geometry locally between launches and checks the STEP source before reusing it.
If a linked model is missing or has changed, the preview omits it. Ray tracing
waits for the preview to finish loading.

[![The 3D renderer showing the LED flasher with the Browser on the left and Layers and Visibility filters below the compass.](book/images/board-3d.png)](book/images/board-3d.png)

Drag to orbit past either face, middle-drag to pan, and scroll to zoom.
Select **Flip board view** at the upper right of the compass to see the
opposite side while keeping the same zoom and center. Use the compass or the
number keys (`1` Top, `2` Bottom, `3` Front, `4` Back, `5` Left, `6` Right, `0`
Isometric) to look along a board axis or return to the isometric view. **Fit**
(`F`) frames the board and any STEP reference in the current orientation, above the navigation bar at
the bottom of the view, whose **Zoom out**, **Zoom in** and **Fit** buttons act
on this view only. See [3D board views and headless snapshots](pcb/board-3d-view.md)
for CLI and headless MCP snapshot usage.

On desktop, selection is shared with PCB Layout. Click a part in 3D to select its
footprint in PCB Layout, so Properties and the schematic follow it as they do
for a click on the board. Shift adds the part to the selection, Ctrl (Command
on macOS) adds or removes it, and a click on empty space clears the selection.
Parts selected in PCB Layout, or symbols selected in the schematic, are outlined
in the 3D view of the same board, and they stay outlined after a move or an
undo. Set **Preferences → Views → Follow selection** to **All views**, then
change the selection in PCB Layout or the schematic to the offscreen part you
want to see. The selection change, not the preference change, pans the 3D view
without changing the zoom or orientation.
Use **Zoom to Selection** in the navigation bar to frame the selected parts.
Selecting is view state: it doesn't change the project or add an undo step.
A part is picked by its 3D body, or by its pads when it shows no body. The board
hides parts on the far side, so turn the board over (or hide **Substrate**) to
pick a part on the back. Selecting from 3D needs PCB Layout for that board open
in a pane.

**Ray tracing** toggles live GPU path tracing. Orbit, pan, zoom and Fit work
in both modes. The raster preview follows the camera during navigation.
When the camera has been still for 650 ms, the viewer starts a new ray-traced
frame at the pane’s pixel resolution up to a 4K image budget. Smaller panes
use supersampling to smooth fine edges when the GPU can accommodate it. The
canvas shows progress while the renderer prepares shaders, builds the board
scene, or traces the frame. Ray tracing needs a compatible hardware Vulkan or
Metal adapter.

The preview shows the substrate from a closed Board Outline, including cutouts
and supported round through holes. It uses the declared finished stackup
thickness or displays a nominal 1.6 mm when no thickness is specified.
The board faces show straight and circular exterior tracks, footprint pads and through-via
rings. Completed copper pours appear on their assigned layers, with clearance gaps and
physical drill openings. The 3D view follows **Pour copper** and **Remove pours** in PCB Layout.
Round plated pad and via holes show copper on their inner walls.
Toggle the **Board substrate**, copper, solder mask and silkscreen layers independently in
**Layers** below the compass. The front and back solder mask show pad openings and authored
mask artwork. Covered exterior tracks, vias and pours subtly warm the mask color
on their side of the board. Silkscreen shows footprint references, footprint artwork, board drawings
and board text on their assigned face. Hide the substrate and exterior layers to inspect inner copper at evenly
spaced preview depths. **Visibility filters** controls tracks, copper pours, surface-mount pads, through-hole
pads, vias, plating and components. These controls apply to the current pane and keep its
camera in place. Mask and silkscreen use their PCB Layout layer colors.
Click a swatch in **Layers** to edit that layer's color. The picker shares the
palette with PCB Layout. Copper starts with a metallic finish, and applying a
copper color from the 3D viewer turns on **Use layout colors for copper** in
that pane.

Placed parts appear in **3D render** when their selected package has a
[STEP model](libraries/library-workspace.md#how-to-import-a-3d-model) pinned
in the project and its bytes are available. Turn off **Components** in
**Visibility filters** to inspect the pads beneath them. Moving, rotating or
flipping a footprint updates its model, including after Undo and Redo.

On desktop, open **STM32 LED Controller** under **Example projects** on Home to see
the colors stored in the embedded STEP models. Both the interactive view and
ray tracing use face colors where present, then body colors, then the default
component material. Surfaces are opaque and repeated placements share colors.

![STM32 LED Controller with a gold header, STM32 and three LEDs in the desktop ray tracer](book/images/stm32-led-controller.png)

The 10-layer BGA example shows the [finished board](book/images/board-3d-bga-finished.png),
the [L3 ground pour in isolation](book/images/board-3d-bga-ground-plane.png), and
[outer copper and a bottom pour with the layer controls visible](book/images/board-3d-bga-layer-inspection.png).

The preview and the [STEP assembly builder](design/geometry-kernel.md#board-assembly)
use the same board/1 frame, with Z = 0 at the finished top surface. The builder
accepts component models and footprint bindings from its caller. The
[3D model record and frame contract](design/3d-model-records.md) describes
model transforms and persistent bindings. The remaining desktop model
workflow is tracked in [#86](https://github.com/tangency-labs/pcbcraft/issues/86),
and blind and buried via spans are tracked in [#254](https://github.com/tangency-labs/pcbcraft/issues/254).

On desktop, compare the board with an enclosure using **Preview STEP…** for a file already
in the board/1 frame, or **Preview Y-up STEP…** to turn the file's +Y to board
+Z about +X. Both keep the origin at board zero and use the units declared in
the STEP file. The reference is rendered in both 3D modes. It is temporary:
document edits, undo/redo and layer toggles keep the reference and any pending
import. Restoring a version of the same project counts as an edit while the
pane still targets the same board and that board exists. **Clear STEP**, switching
or removing the target board, leaving and reopening 3D, or opening another
project removes the reference and cancels any pending import. Only one STEP preview decode runs at a time; wait for an open file picker
to close or a cancelling decode worker to exit before starting another preview. If a cancelled worker is still in filesystem I/O (not yet decoding), it is atomically prevented from entering decoding and moved to a bounded stalled-read pool (at most 4 threads) so another pane can preview an unrelated file; once 4 abandoned reads remain stalled in the OS, new previews are refused until one ends. Cancelled background
threads stop between 64 KiB file read chunks, between bodies or occurrences,
and in 1,024-triangle validation batches (an active STEP parse,
per-body B-rep decode, or per-body tessellation call finishes before the thread
exits). The reference is not saved, linked, or included in electrical data,
fabrication or export. This is a visual reference, not a clearance check or
face mating tool. It fades with the rest of the assembly while a net is
highlighted. Live MCP clients use `app.preview_step` with an absolute `.step` or
`.stp` path, `app.inspect_step` to poll the pane's compact status, and
`app.clear_step`. `app.preview_step` returns a top-level `step_reference`
acknowledgment (`view`, `request_id`, `pending: true`), even with `inspect: false`
or when an oversized editor inspection is omitted (`inspection_omitted: true`);
match that `request_id` against `app.inspect_step` (with `inspect: false` for a
compact reply, or `render.step_reference.request_id` in `inspect_editor`) before
using the result. A changed or missing ID means that request no longer owns the
pane's result. See [live commands](mcp.md).

The preview reads boundary solids and surface models from AP203, AP214 or AP242
files. An edge with no exact curve on its face is fitted within the accuracy the
file states, as in the component views. The whole file is refused, with examples
of the refused items, if a solid can't be read or the reader finds unsupported
geometry such as a tessellated or extruded solid, or a shell or face outside any
body. It checks bare trimmed surfaces and triangle sets only when listed in a
non-construction representation in the product structure, directly or through a
geometric set. This avoids counting loose annotation geometry. A tessellation
linked to exact geometry in the same file is skipped. Curves, points and
unbounded surfaces are ignored. The preview can't report a geometry type it
doesn't recognize, or a product with no geometry in this file, such as a part
kept in another file. On narrow panes
the notice truncates to fit and hovering it shows the full detail. Files are limited
to 8 MiB and 128 bodies or assembly occurrences, enforced before full B-rep
decoding and placement expansion. Display meshes are limited to 150,000 triangles
across all occurrences, enforced during tessellation after placement transforms,
with checks before and after mesh welding. The preview uses one reference color,
not the file's materials.

To refresh a linked SolidCraft assembly after
saving an outline edit, see the [parametric outline exchange prototype](RFC/parametric-outline-prototype.md)
from [PR #594](https://github.com/tangency-labs/pcbcraft/pull/594). The prototype
publishes the exact substrate from the saved archive. Both viewport modes
use the open board geometry, including edits before Save.

## PCB operations

- <a name="unroute-one-connection"></a>[Unroute one connection](pcb/unroute.md)
- <a name="set-pitch-distribution"></a>[Set-pitch distribution](pcb/set-pitch-distribution.md)
- <a name="align-to-a-reference-footprint"></a>[Align to a reference footprint](pcb/align-to-reference-footprint.md)
- <a name="match-repeated-blocks"></a>[Match repeated blocks](pcb/match-repeated-blocks.md)
- <a name="tidy-reference-text"></a>[Tidy reference text](pcb/tidy-reference-text.md)
- <a name="bulk-reference-text"></a>[Edit the reference text of several footprints](pcb/bulk-reference-text.md)
- <a name="placed-footprint-locks"></a>[Placed-footprint locks](pcb/locks.md#placed-footprint-locks) and
  <a name="fixed-tracks-and-vias"></a>[fixed tracks and vias](pcb/locks.md#fixed-tracks-and-vias)
- <a name="fabrication-drill-files"></a>[Fabrication drill files](manufacturing/drill-files.md)
- [Circular copper records, transforms and clipboard](pcb/circular-copper-records.md)

## Place a footprint array

Select 1–64 unlocked footprints linked to schematic parts, then choose **Modify › Place Array…**.
The original selection occupies the first slot. Choose 2–256 slots and add at most 512 footprints
in total. For example, one footprint in a 2 × 3 grid adds five new parts.

- **Grid:** Choose the corner occupied by the original selection. Enter rows and columns,
  then set the row and column pitch. A repeated axis needs a nonzero pitch. Copies keep their orientation.
- **Circular:** Enter the count and center relative to board zero or the saved placement origin.
  Choose the direction and either even spacing or an angle step. Copies rotate with the step by
  default; change **Copy rotation** to keep the original orientation instead.

Check the preview and courtyard warnings. **Cancel** leaves the project unchanged. **Place**
adds the footprints and their new schematic counterparts with new references. Undo once to
remove both sets of copies.

## Place a via array

Through headless or live MCP, `pcb.add_via_array` places a row or ring of new
standalone plated through vias in one undo step. Give the first center and a signed `step` vector
for a row, or give the circle center and `radius_nm` for a ring. Both use
`origin`, `count`, `via_diameter_nm`, `via_drill_nm`, and `expected_revision`.
For a 20 mm diameter ring use `radius_nm: 10000000`. The first circular position
is on +X and the array advances toward +Y. Non-cardinal coordinates round to the
nearest integer nanometer, with half ties away from zero.

The array follows the normal copper contact rules. It is refused as a whole for
out-of-range or coincident centers, a new short, or exceeding the board limit of
16,384 vias. This command creates vias, not footprints or schematic part instances.

## Format changes at a glance

| Slice | Stored formats | Stored |
| --- | --- | --- |
| 1. Footprint moves carry copper | none | — |
| 2. Board rules (implemented) | board/59–/73, /75, /79–/102 | Board-scoped rule records |
| 2. Net classes (implemented) | project/20 for definitions; project/21 with bindings; instances/3 for board-owned bindings | Project class definitions and assignments to persistent net IDs; consumers add no saved vocabulary |
| 3. Clearance while routing | none | — |
| 4. Zones | board/59–/73, /75, /79–/102 | Zone outlines and island-removal settings; fills are not stored |
| 5. Push-and-shove | none | — |
| Placed-footprint lock metadata | [board/59–/73, /75, /79–/102](formats/native-project-storage.md#placed-footprint-lock-metadata) | Optional placement lock flags |
| Named layer groups | [board/59–/73, /75, /79–/102](formats/native-project-storage.md#named-layer-groups) | Authored named groups |
| Via stitch groups | [board/86–/95, /97–/102](formats/native-project-storage.md#via-stitch-groups) | Optional stitch group UUID on each via |

Current saves use board/59–/73, /75 or /79–/102 according to board features (59 by default, 60 with pad overrides, 61 with board-only footprints, 62 with filled silkscreen polygons, 63 with zone holes, 64 with copper-pour keepouts, 65 with standalone silkscreen text, 66 with local nets, 67 with windowed paste openings, 68 with via protection, 69 with a zone minimum width, 70 with a zone on several copper layers, 71 with length-matching groups, 72 with solder mask entries, 73 with a zone's nonzero `min_unconnected_island_area_nm2`, 75 with a zone minimum width together with a zone on several copper layers, length-matching groups or a solder mask entry, 79 with a multi-layer zone and length-matching groups or solder mask entries, 80 with a driving placement dimension, 81 with a multi-layer zone and an island area limit, 82 with an island area limit and a minimum width or driving dimension, 83 with reference intent, 84 with exact reference review lineage, 85 with drawing arcs, 86 with via stitch groups, 87 with a dimension on a slanted edge, 88 with a solder mask rule, 89 with a matching-group path member, 90 with Keep layout, 91 with a QR code, 92 with a parallel run limit, 93 with a pair member or pair skew limit, 94 with non-default `silkscreen.text_readability`, 95 with a hatched zone, 96 with reference-only dimensions, 97 with waived findings, 98 with drill or slot limits or their waivers, 99 with a blind or buried via, 100 with a jumper waiver, 101 with an outline-tied plane, or 102 with a non-default Update PCB removal limit), even when no zone uses connection-based island removal. Board/43 and earlier supported boards load with the option off and
adopt the current format for their contents on Save. Subsequent no-op saves preserve current bytes. See the
[native board format](formats/native-project-storage.md#current-board-records).

Standalone vias can retain an explicit net through placement and Properties; see
[via net assignments](pcb/via-net-assignments.md) for automatic inheritance, physical
connectivity and unresolved-target behavior.
