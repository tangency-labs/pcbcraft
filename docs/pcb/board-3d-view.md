# 3D board views and headless snapshots

The [3D render workspace](../pcb-layout-workflow.md#preview-the-board-in-3d)
renders the substrate, copper, solder mask and silkscreen in the browser and on
desktop. Both viewers render embedded STEP components. `pcbcraft-cli snapshot` and
headless MCP `pcb.render_snapshot` use the bare board surfaces and CPU software
rasterizer (`crates/app/src/render_workspace/`) without a window or GPU. They
read the project without editing its native files, adding undo steps or changing
its revision.

## Component models

The browser shows the board first, then adds components. When you change
layer visibility, a worker reuses unchanged board geometry from the current
project snapshot. It releases that snapshot after a minute of inactivity.

PCBcraft stores up to 64 MiB of component triangles in the browser's
IndexedDB for repeat visits. The cache uses the embedded file's content
hash, so a changed model gets a new mesh. Clearing site data removes the
cache. If browser storage is unavailable, the viewer still builds meshes
from embedded files. Up to two workers process missing meshes in parallel.
To measure other limits on your own machine, see
[Browser STEP import limit](../testing/performance-testing.md#browser-step-import-limit).

The browser skips external links, individual files over 16 MiB and models
exceeding the preview triangle budget. If the STEP worker fails, the bare
board remains available.

If the browser cannot create the 3D renderer, the pane shows **3D rendering is
unavailable in this browser** and starts no preview worker. PCB Layout and the
other workspaces keep working, and the pane tries again after the next board
edit or visibility change. A preview worker that cannot start reports its
reason in the pane the same way.

The desktop preview and ray tracer use the same neutral-shaded component
geometry. **Visibility filters → Components** starts enabled. Each occurrence
uses the pinned package's [alignment and mounting side](../design/3d-model-records.md#component-pose).
Linked files come from installed libraries. Embedded models travel with the
project and work offline. The renderer never opens the source locator.

### World-pose inspection and alignment helpers

Select one placed footprint to see its model binding and, when available,
source frame, alignment and world pose in **Properties**. The origin uses the
current display unit; the X and Z axis vectors are unitless. MCP footprint
inspection also reports the model record’s `source` and `license`. Neither
inspection path reads STEP geometry bytes.

The pose maps file coordinates into the 3D view’s `board/1` frame: X follows
layout X, Y runs opposite layout Y, and Z is zero at the finished top surface.
For a package model, a linked footprint default or a single visible resolved
imported body, read `model.world_pose` (`translation_nm`, `axes`, `matrix_mm`).
With multiple imported bodies, read `model.bodies[].world_pose` instead; each
body has its own transform, including any scale. Bottom-side poses require a
finished thickness in Board Setup. Without it, inspection omits the poses and
reports `model.pose_unavailable_reason`.

Because inspection does not read the model, `model.binding` (the **Model
binding** row in Properties) is not the verified [model state](../design/3d-model-records.md#model-states).
For package bindings and linked footprint defaults, it is `no_body`, `unbound`,
`record_missing`, `geometry_unavailable` or `hash_mismatch` when metadata alone
already decides that state, with the same meaning and reason as
`pcb.inspect_model_states`. An embedded package model the project does not
carry, carries with the wrong size, or rejected on open is reported that way.
Otherwise it is `resolved`: the binding and record resolve, but the bytes were
not read. Run `pcb.inspect_model_states` for the verified state, including
`bound`.

Visible imported (KiCad) STEP bodies are reported as `imported`, which is not a
model state. Inspection lists visible STEP bodies with embedded bytes or linked
bytes verified in the current session. Linked bytes are not saved in the project.
An unavailable visible STEP asset gives a `reason` and, if no body remains
available, a `geometry_unavailable` binding.
`pcb.inspect_model_states` checks only package bindings and linked footprint
defaults, so it lists such a footprint as `unbound`.

Authoring sessions also expose three commands that calculate an alignment
and, unless `dry_run: true`, apply it to a **returned editor draft**:

- `model.align_face`: seats a chosen model face (`model_min_z`, `model_max_z`,
  `{pick: [nx, ny, nz]}`, or explicit `point_nm` and `normal`) onto the board
  plane or target point. Supply `normal` only without `face`. Use `point_nm`
  with `normal` or `{pick: ...}`, not with either Z extremum. Without
  `target_point_nm` the alignment’s X and Y offsets are zero.
  `in_plane_rotation_mdeg` spins about the axis opposite
  the outward `target_normal` (positive Z for the default downward normal),
  preserving the chosen face direction. For oblique `{pick: [nx, ny, nz]}` without `point_nm`,
  the supporting plane is derived from bound STEP geometry; when only
  axis-aligned `model_bounds` are supplied, provide `point_nm`.
- `model.align_two_points`: registers two model points onto two target points
  or footprint pads. Supply either `target_points` or `pads`, not both. The
  command refuses span mismatches beyond `tolerance_nm`. For spans with an XY
  heading it turns about Z before correcting the difference in elevation.
- `model.align_auto`: centres and seats a model on its footprint bounds,
  choosing the quarter turn that best matches the footprint aspect ratio.
  Supply `model_pin1_nm` to break ties between equally good orientations.
  The target is `footprint_pin1_nm` if supplied; otherwise a placed footprint
  uses the pad named by `orientation.pin_1`, then pad `1` or `A1` in that order.
  Without a target the first matching quarter turn wins.

Pad targets use the selected placement’s Pad Properties overrides in local
footprint coordinates. Named pads and the pin-one landmark use the centre of
the rotated mounting copper bounds for surface-mount pads and the drill or slot
centre for through-hole pads. Automatic bounds use mounting copper contours, or the hole extents when
through-hole mounting copper is omitted. A surface-mount pad without mounting
copper supplies neither bounds nor a landmark and is refused as a named target.
Pad overrides are not copied into the library draft.

Use `dry_run: true` to preview a different `source_frame` or, for automatic
alignment, a different `model`. Applying an alignment changes neither field,
so supplied values must match the footprint’s bound model record.
For a draft, supply `footprint` and `expected_revision`. `applied: true`
means the returned `draft` contains the edit, not that the board changed.
For `kind: part`, `draft.record` is a part authoring record with the named
`draft.package` updated. For `kind: footprint`, `draft.item` is a Footprint
Editor item with its default STEP alignment updated. Review and publish the
draft as a new library revision, then adopt it explicitly. Neither operation
is automatic: the project revision, undo history and pinned definitions are
unchanged. A dry run returns only the preview, without a draft.
All three commands are refused in read-only sessions (`out_of_scope`). In live
desktop sessions, `model.align_face` and `model.align_auto` run on the
background worker so reading, verifying and parsing STEP geometry never blocks
the editor frame.

While STEP models load, you can orbit the board and inspect components as they
appear. The desktop viewer stores triangles and colors in `step-meshes` under
PCBcraft’s per-user cache directory. On Linux this defaults to
`~/.cache/pcbcraft/step-meshes` unless you set `XDG_CACHE_HOME`. These files
can retain component geometry after you close a project. You can delete the
directory while PCBcraft is closed and the viewer will rebuild it as needed.

The viewer checks the source before reusing a mesh. It skips caching entries
larger than 16 MiB and prunes older entries toward a 256 MiB target. On the next use it also checks for interrupted writes and removes abandoned staging files older than an hour.

This two-sided board uses one embedded STEP model for eight resistors.
Press `0` for the isometric view and `2` to inspect the two parts underneath.

[![Six resistors on the top face of a routed board](../book/images/board-3d-components.png)](../book/images/board-3d-components.png)
[![R7 and R8 on the underside of the same board](../book/images/board-3d-components-bottom.png)](../book/images/board-3d-components-bottom.png)

To check how quickly a large populated board appears and rotates, see the
[3D board view diagnostics](../testing/performance-testing.md#3d-board-view-diagnostics).
The offscreen probe times the first complete frame and camera orbit. A separate
CPU report breaks down the work before upload.

Unbound parts and packages marked as having no body leave the board visible.
Use `pcb.inspect_model_states` to check missing records, unavailable files,
hash mismatches or STEP reader failures. To bound memory, the viewer limits
each model to 500,000 triangles and all placed models to 1,000,000 triangles.
If a placement exceeds the remaining budget, the viewer skips that whole
occurrence. Models assigned to a package come first, so footprint defaults are
left out before them. Headless snapshots still show the bare board.

On desktop, use [**File → Export STEP…**](step-export.md) to take the board and
its parts to a mechanical CAD program. Exported models keep their pose from this
view and use their reference designators. Browser builds cannot export STEP.

On desktop, **Recent projects** includes the primary board’s embedded STEP
models in the thumbnail. Home skips linked models so that browsing recent files
doesn’t open external libraries. If the board exceeds 32 distinct embedded
model records, 8 MiB of combined STEP input or the thumbnail raster budget,
Home tries a bare board preview before falling back to the layout.

## Named-view keyboard shortcuts

When a desktop 3D render pane has focus (and no dialog, popup, Assistant chat or
text field owns keyboard input), unmodified keys select the matching
`StandardView` orientation or fit the board:

| Key | Action | `StandardView` |
| --- | --- | --- |
| `1` | Top view | `StandardView::Top` |
| `2` | Bottom view | `StandardView::Bottom` |
| `3` | Front view | `StandardView::Front` |
| `4` | Back view | `StandardView::Back` |
| `5` | Left view | `StandardView::Left` |
| `6` | Right view | `StandardView::Right` |
| `0` | Isometric view | `StandardView::Iso` |
| `F` | Fit board to viewport | Preserves current orientation |

Live MCP clients control the same 3D render pane through
`view.set_render_orientation`, `view.fit`, `view.zoom_to_selection`,
`view.set_render_card`, `view.set_render_visibility` and `view.set_layer`.

## Finding a component on desktop

In the 3D **Browser**, expand **Components** and search by reference, value
or manufacturer part number. The search ignores case and lists placements
on the displayed board. Choose a result to frame its body or visible pads
in the current orientation. If PCB Layout is open for the same board, the
result also selects its footprint subject to the layout's selection filters.

Live clients can discover `render:components`, `field:Search 3D components`
and visible results such as `render:component:footprint-5` with `ui.handles`.

## Net Inspector and opacity

On desktop, hover over an exposed pad in the focused 3D pane and press
**Backtick** to highlight its net across views. Press it over empty space
to clear the highlight. If a component covers the land, hide **Components**
in the visibility filters first. Clicking a part still selects its footprint.

Open the [Sensor Node example](../../examples/sensor-node.pc) and display
**3D render** beside the schematic and PCB Layout. In the 3D **Browser**,
open **Net Inspector**, search for **SCL** and click its name. You can also
start from the schematic by pressing **Backtick** over the SCL wire at pin 30.

[![SCL highlighted at PB6/SCL on the schematic, in red and blue on the PCB, and in gold through the vias in 3D.](../book/images/board-3d-net-inspector.png)](../book/images/board-3d-net-inspector.png)

Follow the gold path from the pad on the left. At each via, compare the
change in height with the change in trace color in PCB Layout. The rest
of the assembly fades while the net is highlighted. Inner copper layers
appear temporarily unless you explicitly set their visibility. Choose
**Clear** in the 3D Browser to restore the normal view.

If the board has unsupported copper such as teardrops, the inspector can show
**3D net highlighting unavailable** beside the requested net. The preview
keeps your opacity settings and shows the board without net emphasis.

In **Layers** and **Visibility filters**, click the half-filled circle to open
the opacity slider or type a percentage. Click the percentage to reopen the
control. If the row is hidden, show it before editing its opacity.
Use **Reset** for one row or **Reset all opacity** in either panel menu.
Each pane keeps its own values. A track at 50% on a layer at 40% has 20%
opacity before any inspection fading. The eye and checkbox controls hide
geometry without changing those percentages. These effects use the interactive
preview and pause ray tracing. They do not change exported geometry. Blind
and buried via lands follow their layer spans, but the preview does not yet
model their physical barrel walls.

## Selection and Zoom to Selection

A desktop 3D render pane shares its board's selection with PCB Layout:

- Click a part to select its footprint in a PCB Layout pane of the same board.
  Shift adds the part to the PCB Layout selection and Ctrl or Command toggles it.
  These clicks start from the selected footprints, not the parts highlighted
  by a schematic or report. A plain click on empty space clears the selection;
  a modified click there leaves it unchanged. Dragging still orbits the camera.
- PCB Layout skips filtered objects when looking for a hit. The 3D view picks
  a part first, then checks the PCB Layout pane's selection filters. If the
  pane rejects the pick (for example, a locked part with **Locked objects**
  off), your previous selection stays unchanged. The 3D view doesn't look
  for another part behind it.
- The pane outlines the parts that PCB Layout selects on its board. A schematic
  selection outlines its placed parts, and a report row that highlights parts in
  PCB Layout outlines the same parts. Selections on another board are ignored.
- **Preferences → Views → Follow selection** also applies to 3D. With **All views**,
  selecting an off-screen part in PCB Layout or the schematic pans the 3D view
  once, keeping zoom, orientation and focus. **Highlight only** leaves the camera
  alone. The directional settings use the same primary pane as the other views.
  Inspecting a pin or pad does not pan back to a previously selected part.
- **Zoom to Selection** on the navigation bar, and `view.zoom_to_selection`
  addressed to the pane, frame the outlined parts in the current orientation.
  The button is disabled if there are no visible bodies or lands to frame.
  If a preview update temporarily hides the selected parts after you request
  a zoom, the view waits for them to appear. If the completed preview still
  shows none of them, you get a message instead of a zoom.
- `view.select_footprints` addressed to the pane selects in PCB Layout as a
  click does, with the same selection checks. Reference selection
  (`element: "reference"`) needs a PCB view.
- `inspect_editor` reports the footprints highlighted in the pane as
  `selected_footprints`, even before the preview has geometry to outline or
  frame (check `status: "ready"` first). A current report highlight takes
  precedence over the PCB Layout selection or schematic cross-probe without
  changing the PCB Layout edit selection.

Picking uses each part's 3D body. A part with no displayed body, because it has
no model, its model could not be read or **Components** is hidden, is picked by
its visible copper pad lands on the displayed frame (respecting pad visibility
filters, visible copper layers, per-layer padstack overrides and drill or slot
openings). The substrate hides parts and pads behind it unless **Substrate** is
hidden; cut-outs in the outline don't let a click through. Selection is view
state only: it doesn't change the project or add an undo step. To select from
3D, open a PCB Layout pane for the same board.

## Model coverage

In the desktop app, **Check models** in the 3D ribbon opens the **Models** panel under the Browser
and reports the [3D model state](../design/3d-model-records.md#model-states) of
each placed footprint on the shown board. The check runs
`pcb.inspect_model_states` on a background worker, so reading library bytes and
STEP files never blocks the editor. The panel counts footprints by state and
lists each one without a usable body. When the check knows why, the reason
appears on hover; `no_body` and `unbound` need none. An edit marks the result as
changed since the check until **Check again**. The panel is hidden until opened,
and Close gives its space back to the canvas and stops a check still running;
reopening it shows the last result without checking again. The browser build does not offer the panel.

Live MCP clients open it through the `toolbar:Models:Check models` target, check
again with `render_models:check` and close it with `panel:Models:close`.
`view.set_render_card` with `models` collapses it, and the render inspection
reports `models_open`. Headless clients call `pcb.inspect_model_states` directly.

## Headless CLI and MCP snapshots

Headless snapshots reuse `crates/app/src/render_workspace/scene.rs` and the CPU
software rasterizer in `crates/app/src/render_workspace/thumbnail.rs` with
`solidcraft_viewport::{Camera, StandardView}`, so headless runs and CI produce
deterministic pixels for the same board, view and size. A board without a
declared finished thickness is drawn 1.6 mm thick and reported as nominal
(`thickness nominal` on the CLI, `nominal_thickness: true` in MCP metadata).

Copper pours appear in snapshots as they do in the desktop 3D view. Fills are
derived and never saved, so a snapshot reuses the board's completed fill or, when
none has completed yet (as after opening a saved project), makes the same fill
calculation the desktop runs, without changing the project. Pours removed with
**Remove pours** stay removed until **Pour copper**. If the fill cannot be
calculated, the snapshot is drawn without pours and says why (a line on the CLI,
`copper_pours: "unavailable"` with `copper_pours_message` in MCP metadata).

```sh
pcbcraft-cli snapshot board.pc iso iso.png --size 800x600
```

Supported view names are `top`, `bottom`, `front`, `back`, `left`, `right`,
`iso` and `isometric`.

`pcbcraft-cli snapshot` opens the project as a preview, without a lock, and
writes an 8-bit RGBA PNG to a new file. It refuses an existing output path
without changing it. Give a filename, not a directory path ending in a separator
or `/.`. For a split project, choose a destination outside the project folder
even when opening it through its `project.json` entry point. Snapshot retains
the folder it read and checks the selected destination against that identity
again before creating the PNG. Windows pins the destination and project
ancestors against concurrent renames, preventing creation inside the project
folder. On Unix, POSIX provides no unprivileged directory-move lock across
`openat`, no atomic "create only outside an excluded ancestor" call and no
atomic conditional `unlinkat`; snapshot therefore enforces fail-closed detection
at bounded verification points rather than atomic prevention of concurrent
external renames. Specifically, snapshot verifies the open destination's path
and upward `..` ancestry (re-confirming every climbed directory's immediate `..`
parent top-down after reaching root so a move during the upward walk still fails
closed) before creation, immediately after creation (before writing PNG bytes),
and after writing. Moves detected before creation create no file. Because each
`..` confirmation step is a separate POSIX syscall, an intermediate ancestor
renamed after its own `..` confirmation step (before the remaining descendant
confirmations finish) is not re-observed within that same check: in the
pre-create check (or between it and `openat`) an empty file can still be created
and is caught by the immediate post-create check before any PNG bytes are
written; in the post-create check (or between it and writing) bytes can be
written and are caught by the final post-write check. On any post-create failure
(write failure on any platform, or post-create/post-write move on Unix),
snapshot leaves the created entry in place rather than unlinking it by name
(avoiding a check-to-removal race that could delete a replacement file placed by
another process) and reports that cleanup limitation in the error. In the final
post-write check, a concurrent rename of an ancestor after its own `..`
confirmation step (between confirmation steps) or any move after the last
confirmation syscall is unprotected and may return success, because creation and
writing already completed while that ancestor was verified outside the project —
which on POSIX is indistinguishable from moving the directory into the project
after `pcbcraft-cli snapshot` exits. Each side may be 1 to 4096 pixels; the
default is 800 × 600.

In headless MCP (`pcbcraft-cli mcp`, including `--read-only`), the read-only
`pcb.render_snapshot` command takes `view` plus optional `board`, `width` and
`height` (1–4096, default 800 × 600) and returns MCP `image/png` content with
structured metadata (`view`, `board`, `width`, `height`, `thickness_nm`,
`nominal_thickness`, and `copper_pours`: `none`, `filled`, `removed` or
`unavailable`). Use `--read-only` when startup must not take a writer lock
or recover an interrupted split-project save; editable `pcbcraft-cli mcp --project`
startup opens through the in-place reader first. Live `ui.screenshot` continues
to refuse 3D render panes.

## Golden PNG regression tests

The committed goldens in `crates/app/tests/snapshots/board_3d/` are 240 × 160
snapshots of a command-built asymmetric two-layer fixture across all seven named
views (`top`, `bottom`, `front`, `back`, `left`, `right`, `iso`). A snapshot
matches its golden when no channel differs by more than 8 of 255 and at most
0.5% of pixels differ at all. Run the tests with `UPDATE_SNAPSHOTS=1` to
regenerate the goldens after an intended change to the renderer.

## Measuring and sectioning meshes

In `pcbcraft-cli mcp --read-only --project PROJECT`, use `execute` with either
command below. Both accept an optional `board` UUID and use board/1 coordinates
(+Y opposite layout Y, finished top at Z = 0). Neither edits the project.

- `pcb.measure_drills` with `{}` lists sorted `centres_nm`. Pass, for example,
  `{"indices":[0,1,2]}` to measure from the first centre through the second to
  the third. Indices are zero-based in this snapshot; list them again after
  edits. The result includes the chosen points, leg lengths and total in nm
  and six-decimal mm labels. Paths accept 2–4096 indices; the listing limit
  is 100,000 centres.
- `pcb.section_board` with `{"axis":"z","offset_nm":-800000,"keep":"negative","tilt_deg":0}`
  cuts halfway through a 1.6 mm board. Axis is `x`, `y` or `z`; tilt defaults
  to zero. `bodies[0]` is the substrate; subsequent bodies are available model
  occurrences numbered within this reply, rounded to nm after placement.
  Each reports unordered `segments_nm` and `has_kept_vertices`: whether any
  vertex is on the plane or on the chosen `positive` or `negative` side.
  Changing sides does not change the intersection. The reply includes thickness
  and whether it is nominal. More than 32,768 segments or 8,192 bodies is refused.
  Headless inspection uses the model bytes available in the snapshot, not
  external libraries. Missing or unbound models may be absent; `skipped_models`
  counts attempted placements skipped by the renderer, not all missing bindings.

The read-only `pcbcraft_board_solid` library exposes `round_drills` for through via,
circular pad and non-plated hole centres before tessellation. `depth_drills` lists
the holes of blind and buried vias with the depths they run between, and
`copper_depths_nm` the depth of each copper layer below the top face, which the 3D
view and the exported board share. Use the returned
board/1 XY coordinates with Z = 0 for the top face. `measure::Distance` reports
the length between two points in nanometres or formatted millimetres (for
example `20.000000 mm`). `measure::Path` reports individual legs and the total.

Pass the mesh from `display_board` or a component mesh already placed in the
same frame to `section::segments`. A `section::Plane` crosses X, Y or Z at a
specified offset in nanometres. Tilt it up to ±89° about the next axis (X about
Y, Y about Z, Z about X). `Plane::keeps` tests the selected half-space. The cut
segments approximate the mesh intersection, not exact solid edges. These are
inspection commands, not viewport controls or collision or clearance checks.
