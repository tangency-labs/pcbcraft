# Circular guide and numeric-radius routing

**PCB Layout → Layout → Route → Follow circle** routes alongside a circular hole
or a circular footprint graphic. Set the guide-to-copper-edge clearance and sweep
in Router Settings, close the panel if it obscures the board, then select the
circle's circumference, then pick the track start. Moving the pointer sweeps a
concentric arc to its angular position on the offset circle; a free endpoint has
no straight exit tail. Clicking places that section and continues from its end
with the same guide. Snapping to existing copper instead creates a tangent
connection and returns to picking a start on the selected guide. Each placement
is one Undo step. Track width and copper layer use the ordinary routing controls.

A physical hole supports outside routing only, and its effective clearance cannot
weaken the board-edge minimum. A graphic supports inside or outside offsets from
its nominal circle centerline, independent of its ink width. The arc centerline
radius accounts for half the track width, preserving the requested copper-edge
spacing as width changes. Native integer rounding is within 1 nm and the report
uses the represented radius and clearance. The clearance describes the concentric
arc; its tangent leads extend to the selected endpoints and are checked separately
against board geometry and copper. A snapped copper endpoint inside the offset
circle cannot have a tangent connection and produces a blocked preview. A free
pointer can move inside or outside the circle because it controls the endpoint's
angle rather than its radius.

The first guide sources are native circular non-plated footprint holes without
post-machining operations and exact circular footprint artwork, including rotated
and bottom placements. Arbitrary polygonal holes are not fitted to circles.
Exact circular Board Outline drawings and cutouts are also supported. Plated holes, slots, partial arcs and multi-edge guide chains are
not selectable in this slice. Group routing and coupled differential pairs remain
separate work. The tool checks collisions; it does not shove neighboring copper.

Escape backs out of the destination, guide selection, then tool. Right-click opens
the routing context menu.
Source edits, guide deletion, project replacement and active-layer changes revoke
the captured draft. Hiding a selected graphic's layer also cancels its draft.
Accepted copper is independent of the source guide and does not move when the
source later changes. Existing arc selection/editing remains tracked by #779.

## Switching during a normal route

While using Track, right-click and choose **Follow circle**, or choose it from
Layout → Route. The clicked vertices and any layer changes stay in the draft.
Select the circle, then click where the route should enter its offset curve. The
ordinary planner previews that approach using the route's existing collision
policy; a successful click places the prefix and approach together. Continue
clicking to place concentric arc sections.

Press **X** (Track), click Track in the ribbon, or choose **Route normally** from
the circular routing context menu to continue from the last placed arc endpoint.
An unplaced preview is discarded. Switching back before placing the approach
restores the ordinary draft. Escape backs out of guide selection and returns to
that draft. Each published approach, arc section and finished normal continuation
has its own Undo step; changing shape alone does not create a history entry.

Temporary automatic following is enabled by default and can be disabled with
**Follow circles with Alt** in Router Settings. While routing, hold **Alt** alone
to select the nearest eligible visible circular guide. Pickup does not require hugging its edge. The arc begins at the
last clicked route endpoint and keeps that endpoint's distance from the guide's
center; the mouse controls the swept angle. The captured guide stays selected
until release. The current offset is displayed read-only while Alt is held;
manual Follow circle retains its explicit clearance control. A physical edge's
forced material side does not overwrite the graphic-side preference.

Click once to place the normal prefix and arc together in one Undo transaction.
An ordinary finished route also retains a current-revision endpoint, allowing Alt
pickup after finishing the preceding segment. Release Alt to resume normal
routing from the last placed point; hovering and releasing do not place copper.
Escape or an explicit Track command suppresses recapture until physical Alt
release. Ctrl keeps free positioning, and Ctrl/Alt or Shift/Alt combinations do
not activate following. The option is view-local.

## Guided command

`pcb.circular_guides` takes an explicit `board` and returns `revision` and
`circular_guides`, each with an `address`, world-space center/radius and source
kind. An address identifies either a board drawing UUID or a footprint and its
revision-local hole/artwork subpath. A footprint subpath index is not a permanent
subobject ID. Retain its reported revision for routing.

`pcb.route_circular_guide` takes `board`, `expected_revision`, `guide` (the returned
address), `layer`, `from`, `to`, `clearance_nm` and `width_nm`. Optional `inside`
defaults to false. Omit `clockwise` to choose the shorter feasible tangent construction,
or set it explicitly for a fixed sweep in board coordinates. This posture choice
does not walk around copper obstacles. Viewing
the bottom mirrors screen direction. `dry_run: true` runs the same validation
without authored changes or history. The `guide_route` reply contains the resolved
guide, native `arc`, tangent `tracks`, represented radius/clearance and nearby
obstacle gap when a standalone preflight evaluates it. An optional `prefix` uses
the ordinary `pcb.add_tracks` parameters without board, revision or dry-run fields.
It must end at `from` on the arc's layer. Prefix widths, vias and replacements
are validated with the arc against the original source and published atomically;
`prefix_copper_ids` identifies the changed prefix copper. UUIDs are newly allocated
per request. GUI and MCP use the same
coalesced copper worker and revision-checked one-step transaction.

## Optional numeric arc

In **PCB Layout → Layout → Route → Radius track**, enter the copper-centerline
radius in Router Settings. The field accepts the current display unit or an
explicit suffix such as `3 mm` or `100 mil`. Track width and active copper layer
use the ordinary routing controls. Choose clockwise or counterclockwise sweep
in board coordinates; viewing the bottom mirrors its screen appearance.

Pick the start on the canvas, then a point in the outgoing tangent direction.
Move the pointer around the fixed-radius circle and click to place the arc.
The preview's marked endpoint is projected onto the circle; it can differ from
the pointer position. For a tangent join to a straight track, start at its end
and choose the tangent along its continuation. An arbitrary off-circle pad
cannot be reached by changing the radius implicitly.

The tool constructs native circular copper, not a chain of straight segments.
The entered radius is represented within 1 nm because native center and endpoint
coordinates are integer nanometres. Axis-aligned quarter and half circles have
an exact integer radius. Full circles and zero-length sweeps are refused. A
requested centerline radius smaller than half the track width (where the arc's
copper would overlap itself) is blocked, naming the track width, requested
radius and minimum centerline radius, and reporting `invalid_params` with
`details.reason` `radius_too_small` (`width_nm`, `radius_nm`, `min_radius_nm`)
through `pcb.route_radius` and `pcb.route_circular_guide`. Equality is allowed.
Numeric input uses whole nanometres, so its smallest supported value rounds half
an odd width up to the next nanometre. Guide routing compares the offset radius
before rounding to native points, including fractional nanometres. Neither tool
increases a tight radius to make it fit. This limit applies to new routes, not
to existing or imported arcs.

The routing worker checks the entire sweep against copper, applicable class
width/clearance, footprint track keepouts and the board edge. A refused sweep
uses collision ink and a blocked click reports its reason while retaining the
draft. This slice does not shove neighboring copper or change the requested
radius to walk around an obstacle. Escape backs out of the sweep, then the
start, then the tool; right-click does the same. Each accepted arc is one Undo
step. Source edits, project replacement and layer changes invalidate the draft
and its pending validation. The tool stays armed after placement. Contacts away from the picked endpoints
are refused, including incidental joins to other same-net copper. Boards with
active via-teardrop intents retain their existing circular-copper refusal.

## Numeric command

`pcb.route_radius` uses the same geometry, validation and transaction as the
canvas. Supply `board`, `expected_revision`, `layer`, `start`, `tangent`,
`toward`, `radius_nm` and `width_nm`. `clockwise` defaults to `true`.
`dry_run: true` performs the same checks and returns the proposed arc without
changing revision, history or authored bytes.

The reply contains `revision` and `radius_route`, including the native `arc`,
requested `radius_nm`, swept `length_nm`, `dry_run`, and `nearest_gap_nm` among
the nearby obstacles evaluated by the clearance probe. That last value is not
a global nearest-object measurement. The arc's stable UUID is allocated by the
engine; separate dry-run and apply requests may allocate different UUIDs.

Existing [circular copper records](circular-copper-records.md) provide persistence,
connectivity, DRC, fill and Gerber output. Canvas selection/editing of existing
arcs remains tracked separately in #779. General curved guide chains (#260), continuous rounded-corner routing (#910),
differential pairs and rounded
serpentine tuning (#85) are separate from this first slice of #261.

## Curved-board routing demo

The `circular_guide_demo` engine example writes a new project through the native
codec and refuses to overwrite an existing file:

```sh
cargo run --release -p pcbcraft-engine --example circular_guide_demo -- /path/to/new-demo.pc
```

The demo contains a true circular outer Board Outline, a separate circular board
cutout, a circular silkscreen drawing and four starter tracks. These are independent
board objects. Full circles use two antipodal semicircles and are selected by their
drawing UUID. The canvas draws and frames these circles from their analytic geometry.
Physical outer edges force routing inside; holes force routing outside. Partial or
mixed curved guide chains and general curved-drawing editing remain separate.

Curved Board Outlines export as native Gerber arcs. Restrictions on exact STEP
substrates and whole-board zone generation still apply; see [the editor guide](../editor-guide.md#pcb-layout).
The routing demo does not make those outputs release-ready. Older application
versions can refuse the project's curved-drawing format.

Ordinary straight-track and via editing remains enabled when arcs are present,
using mixed-copper contacts and the existing operation policies. The board-wide
canvas restriction has been removed. Direct arc picking and reshaping remain
tracked by #779, and other unsupported operations refuse their own command.
