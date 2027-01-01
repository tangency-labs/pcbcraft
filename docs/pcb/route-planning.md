# Route planning

For circular guide and fixed-radius copper tools and their shared commands, see
[circular routing](radius-routing.md). The solver below plans straight
H/V/45° routes; it can avoid existing arcs but does not generate curved corners.

`board::route::walkaround` is the engine's first routing solver for
[#246](https://github.com/tangency-labs/pcbcraft/issues/246). It plans one route on
one copper layer around existing copper and returns points; it never edits the
board. The PCB route tool uses it for its single-layer preview and vertex targets. Agents reach it through the
read-only `pcb.plan_route` command.

## What a plan does

A plan runs from a head point toward a target in the 45° posture (one straight
leg and one exact diagonal) or the 90° posture (horizontal and vertical legs).
Where a leg would break clearance, the head follows the blocking copper's hull,
an octagon (or rectangle for 90°) grown by the copper's radius, half the route
width and the pair's clearance, round the cheaper side until the elbow to the
target is clear. Copper met while following a hull joins it. When the walk blocks
further on, it returns to the most recent obstacle and goes round its other side;
a route that blocks either way reports its first try, up to that try's nearest point
to the target. Final passes replace runs of corners with elbows where they are legal,
drop loops and retraced legs, and cut corners that turn by more than 90° where the
cut is legal. A loop whose diagonal legs cross between whole nanometres stays, because
the crossing has no exact point. All coordinates stay
whole nanometres and every leg stays in the posture.

Every kept leg is confirmed with the captured [snapshot copper query](copper-clearance-query.md):
the exact `probe` decisions with per-pair, class-aware clearances, and the Board
Outline containment and edge-clearance predicates that DRC uses, so a route cannot
start inside a board cut-out, and a cut-out edge stops it like the outer edge. Hulls only
guide the search. In the default walkaround mode, existing pads, tracks and vias
are fixed obstacles, locked or not.

Copper the head touches lends the route its intended membership and physical
island, so the route may start on and run over it. Copper of the route's single
resolved net is exempt as in DRC. All other copper, including copper of unknown
membership, keeps its clearance during search. Before returning a new or reused
path, the planner combines all of its physical contacts and rechecks every leg
with the resulting membership, width minimum and clearance rules. A failure trims
the path to a legal prefix and recomputes its contacts; it cannot certify a route
that joins distinct nets on different legs.

## Results

| Outcome | Points |
| --- | --- |
| `reached` | From the head to the target |
| `blocked` | From the head to `last_legal`, the nearest point to the target that the reported try reached; `blocker` names the copper it was going round or toward there, absent for the board edge; the walk itself may have stopped later, at other copper. When the head itself breaks clearance, the head alone |
| `incomplete` | The head alone: the probe budget or a search bound ran out first |
| `canceled` | The head alone: the caller's cancellation flag was raised |
| `stale` | None: the query no longer describes the session's current board |

Fewer than two points mean there is nothing to add. Reached or blocked points
feed `pcb.add_tracks` (or its preparation job) with the same `layer` and
`width_nm`; the edit checks its input and publication guards, refuses a stale
revision when supplied, and adds the whole route in one undo step. The solver
adds no saved data and needs no format change.

A straight walkaround approach through a gap between two opposing pads can use
one narrower middle leg rather than detour, after checking the route head and
reusing any still-legal `previous` path. Both shoulders keep the requested
width up to the last legal whole-nanometre point at each end. The middle uses
an applicable minimum width (the largest of the board minimum, `MIN_WIDTH_NM`,
and the minimum of the net class contacted by the route or its joined fixed
prefix) only if all three new legs pass the ordinary width, clearance,
connectivity and board-edge checks together, and each joined fixed-prefix
segment meets the resulting minimum width and same-layer chain spacing with
those legs. This attempt does not check fixed-prefix copper against obstacles
or the board edge. The attempt is capped at one eighth of the remaining
probe budget (at most 128 probes) and is skipped when its worst-case probes do
not fit that allowance, leaving at least seven eighths of the remaining budget
for ordinary walkaround if it fails. If those checks fail, walkaround tries its
usual detour; it never reduces clearance. This does not apply to bent
approaches, single obstacles, area rules or shove.

A narrowed result reports `narrowed: {"index": 1, "width_nm": 200000}` (example).
`index` addresses the leg from `points[index]` to `points[index + 1]`. To commit,
pass the returned points and one `segment_widths_nm` value per point pair to
`pcb.add_tracks`, using the reported narrower width at that index and the plan's
`width_nm` elsewhere. This optional array overrides the uniform width and
requires the revision used for the plan as `expected_revision`. The planner
certifies clearance for its reported geometry on the captured board; a matching
revision guards against edits to that board, but does not prove submitted points
and widths came from the planner. An ordinary `pcb.add_tracks` edit without
replacements checks path and layer validity, dimension limits, and shorts. It
does not rerun the solver's ordinary-track clearance/edge checks; run DRC to
check independently submitted copper. Displacement edits have separate checks.

If the first approach stops before a legal target, the planner makes one bounded
attempt from the target back toward the head. It retains the original pickup’s
net/island intent and shares the same global probe budget. Only a fully reached,
validated reverse path is returned in the original direction; an obstructed target
cannot lend its net to the route. This avoids false stops in concave pockets such
as a legal gap between pads. If the local walk still cannot resolve a legal goal,
walkaround can search a small visibility graph of up to 32 hull-corner portals
from at most 32 nearby objects, including one bounded ring of neighbors along
their full extents so an attached pad can guide a detour. Its edges are exact-checked posture elbows; only
a complete, connected-path-validated route is adopted. These bounded alternatives
share the original probe budget and contact authority, and do not guarantee a
global shortest path or completeness on arbitrary boards.

When a walkaround cursor is inside copper clearance, the planner can approach a
nearby legal boundary instead of stopping at an earlier obstacle. It projects
onto grown hull edges from at most four blocking objects, includes intersections
between their edges for inside corners, and tries at most four legal nearby
endpoints after at most 64 point checks. A new approach tries endpoints nearest
the cursor; an existing path or fixed bend ranks them through its last endpoint
to keep the continuation on its current side. The searches share the same probe
budget and original pickup intent. Every returned approach is fully validated and remains `blocked` at the requested
cursor. Its optional `adjusted_target` identifies the certified endpoint. Clicking
fixes that visible endpoint after ordinary command preparation; it does not join
copper under the blocked cursor or automatically finish on it. Explicit finishing
still works, and via placement keeps its separate target validation. A fully
validated partial walkaround path also certifies its visible endpoint when no
closer approach succeeds. Invalid starts and canceled, stale or incomplete results
do not grant placement authority. Normal preparation checks the edit and its
widths; the planner supplies walkaround clearance and edge certification.

While routing, a primary-button release can fix a vertex even if pointer movement
exceeded the canvas's ordinary click tolerance. The release position and modifiers
are captured before later pointer motion, and the clicked target stays owned until
its matching full-path preparation completes. Enter arriving during that work is
retained, including when the pointer has left the canvas. Older prepared geometry
cannot validate a newer target generation.

The search is deterministic: the same board, request and budget give the same
plan. Its work is bounded by a probe budget (default 4,096, at most 65,536 exact
probes; a leg already confirmed costs nothing), at most 24 blocking obstacles per
walk, eight returns to an earlier obstacle's other side, six merges per hull and
256 points. `probes` reports the work charged and
never exceeds the budget. Index traversal and exact candidate checks for the
straight gap attempt can suspend within a probe. The native worker and browser
frame queue keep the pending search private and can discard it when superseded.
A caller passing `previous`, the last plan of the same
gesture, keeps that plan unchanged while it is still legal and has the same
ends; otherwise the walk prefers the previous side of the head-to-target line
unless the other side is more than 10% shorter, so nearly equivalent routes do
not alternate.

`Session::plan_route` returns `stale` without probing when the query's authority
is not current. A caller adopting a plan later must check the authority again;
`pcb.add_tracks` still checks `expected_revision` at commit.

## Command

`pcb.plan_route` takes `from`, `to` and a copper `layer` UUID, with optional
`board`, `width_nm`, `posture` (`diagonal` or `orthogonal`), `flipped` (the elbow's
other leg first), `previous`, `trace` (see [Trace mode](#trace-mode)), `budget` and
`expected_revision`. An omitted width
uses the head contact's net-class preference or the board's preferred width; an
explicit width must satisfy board and applicable class minimums. A given
`expected_revision` that is not current answers `stale`. `execute` returns
`route_plan` with the resolved width and the plan, also with `inspect: false`;
the revision, history and saved bytes do not change.

The command is in the engine catalog, so headless MCP discovers it. The live
editor forwards engine commands to its session like other read-only queries.

## Follow a straight board edge

Follow Board Edge is available in the desktop editor and through the native headless
command. The browser (WebAssembly) build does not offer preview or placement for
this tool: its copper validation requires an isolated worker. Ordinary board
routing is unchanged.

On a visible copper layer in the desktop editor, open **Route → Follow Board Edge**. Choose a closed Board
Outline and one straight edge. The zero-based edge index is its start vertex; the
last index addresses the closing edge. On mixed outlines the dialog defaults to the
first straight edge without renumbering vertices. For example, a semicircle’s
straight diameter is eligible, but an arc cannot be followed as a chord. Outlines
made entirely of arcs are omitted. The dialog lists the edge’s authored endpoints.
Set the start and end along that edge (in thousandths, rounded to the nearest
whole nanometre on each axis), the width, the side and the copper-to-edge gap. Left and right are
as seen looking along the edge in its stored vertex order from the top view (with y growing down),
independent of start/end order or a flipped view: a segment from (0, 0) to (10 mm, 0) runs left to
right across the screen, so `left` is above it (toward negative y) and `right` is below it (toward
positive y).
Preview shows the exact centerline before placement. Cancel leaves no copper behind.

The command `pcb.plan_edge_route` takes a current `board` UUID and
`expected_revision`, the outline `drawing` UUID and `edge_index`, distinct on-edge
`from` and `to` points, `side` (`left` or `right`), a copper `layer` UUID,
`width_nm` and `offset_nm`. Supply `board` even for a single-board project. The edge
index must be an integer from 0 through 255 that identifies an existing edge;
JSON numbers `0` and `0.0` both select the first edge. Width, gap, extent coordinates and
revision likewise accept integer-valued JSON numbers, not numeric strings or fractional values.
At or above 2^53 (9,007,199,254,740,992), send the revision as an integer token without a
decimal point or exponent. Decimal and exponent forms in that range are refused even when
their parsed value matches the current revision, because neighboring integers can round to it.
For example, a 200,000 nm wide track at a 500,000 nm
copper gap follows a horizontal edge with its centerline 600,000 nm away. For
non-cardinal edges or odd widths the common translation rounds outward to whole
nanometres; `achieved_offset_nm` is the conservative distance to the selected
edge’s supporting line at the closer endpoint, excluding half the track width.
Each integer extent must project inside the segment and its one-nanometre grid cell
must intersect the line. The two projections must differ: distinct grid cells at
the same position along the edge do not define a route. This allows inset routes even when a diagonal edge has no
interior integer lattice point. Both extents receive the same outward translation.

A blocked stroke gives an error and no placement; the tool does not silently move,
shorten or reroute it. The compound copper validator checks clearance to existing
copper and the **entire** physical outline at the effective rules, including the
other edges near a corner. A too-small gap, wrong side, unsupported layer, moved
source or stale revision can refuse the placement. For placed layer-specific
plated pads and placed pad overrides, validation checks the resolved copper
contour on each copper layer. Preview and Place schedule clearance checks; editing
the draft or canceling it discards pending work. Submit `edge_route_plan.placement`
unchanged to `pcb.add_tracks`; it contains the exact width and points, captured
revision, empty replacements to request full validation, and `endpoint_contacts: true`
so genuine copper contact at either endpoint on the addressed layer is validated
symmetrically without loosening mid-span clearance or ordinary compound routing. Placement uses one
normal undo step and the existing native track format. Open and non-outline
graphics, curved edges and joining several edges are outside this straight-edge tool.

## Trace mode

In trace mode the route follows the path a pointer traced instead of the shortest
elbow to the target. Pass the recorded pointer samples between `from` and `to` as
`trace` (at most 256 points; `from` and `to` are the first and last samples).
`board::route::trace` and `Session::plan_trace` take the same samples directly.

The samples become a guide in whole nanometres:

1. Repeated and forward-collinear samples merge (preserving reversals so excursions
   are not erased), and Douglas–Peucker reduction drops samples within a quarter of
   the track width of their chord, so pointer jitter is not copied as zigzags.
2. Each remaining chord becomes a 45° elbow. A chord whose elbow corner lies more
   than half a track width from it is halved until it does not. Each elbow picks the
   sense that avoids a 180° fold and minimizes the turn against adjacent legs.
3. Tiny interior legs at sharp corners are absorbed within tolerance, and every
   corner of 90° or more is mitred with a 45° (or axis) leg cut at most an eighth of
   the track width back along each side, and never more than a third of either leg.
   A 135° corner takes two passes.

The guide keeps the trace's first and last points, every leg is horizontal,
vertical or exactly diagonal, no corner turns by more than 45°, and the guide stays
within 0.95 track widths of the trace both ways. A guide that would need more than
256 vertices, or whose folds or corners cannot be represented within those
invariants, gives `incomplete` without probing; decimate the samples or split the
stroke.

The planner then follows the guide with the same exact probes as walkaround. A leg
that is clear is kept as traced. Where the trace crosses other copper or the board
edge clearance, the route walks round from the last kept point to the next guide
vertex that is clear in itself, at the effective clearance, and follows the trace
again from there. It tries at most four such vertices per obstruction; when none is
reached, the route is `blocked` at the first try's nearest point to that vertex and names the
blocking copper. The whole path is confirmed with its complete membership, like a
walkaround plan. A trace that loops back within its own track spacing keeps its
longest prefix that a track path may carry and is `blocked` there without a
blocker. Blocked plans with drawable copper report `adjusted_target`.

Trace mode uses `mode: "walkaround"` and the `diagonal` posture only, and does not
combine with `previous`; `flipped` does not apply because the trace chooses every
elbow. Other modes, the `orthogonal` posture or a non-empty `previous` are invalid
parameters. The same samples, board revision, width and budget give the same
points on every platform: the guide uses exact integer tests and ranks candidate
samples only with correctly rounded floating-point operations. A reached plan
commits through `pcb.add_tracks` as one undo step, exactly like a walkaround plan.

## Interactive routing

X starts the existing route tool. Pointer requests capture the view, board, revision,
layer, width, posture and fixed vertices. They coalesce into one current search;
a previous legal path stays visible while a replacement is being solved. An exhausted
or blocked result with no drawable leg keeps that preview for display. A current
reached result can authorize a vertex. Walkaround can also place a vertex at the
certified adjusted endpoint of a blocked result. Copper
snapping has an 8-pixel pickup radius and a 12-pixel release radius, so nearby
contacts do not alternate at the pickup boundary.

A click freezes its exact target until its plan and the ordinary full-path copper
validation finish. The pointer cannot replace that clicked target. An incomplete
plan or a blocked result without a certified adjustment fixes no new vertex. The full route, including
through vias, publishes through the existing prepared `pcb.add_tracks` transaction
with one undo entry. Escape, focus/view release, hidden or changed active layers,
size changes, shared edits and project replacement revoke pending adoption.

The canvas draws a narrowed leg at its planned width and reports that width in
the route status. Backspace removes the generated split vertices together with
the clicked vertex that introduced them. Editor requests in every mode, including
walkaround, now pass the gesture's adopted segments and vias as `fixed` copper,
each segment at its captured width, so a continuation is planned against an
earlier narrowed leg.

When the current preview shows two or more unconfirmed sections, **Place next
section** (**Shift+Left Click**, the status-bar button, or the routing context
menu) fixes only the first previewed section—from the last placed vertex
to the end of the first previewed leg—after running the same single-section plan
and `pcb.add_tracks` preparation checks (clearance, shove displacements for that
section alone, shorts and rule limits). Routing stays active at the end of that
section and the preview recomputes from there to the cursor; holding **Shift**
while clicking repeatedly steps section by section without double-click finish,
**Ctrl+Shift+Click** bypasses the routing grid while placing only the first
section, and releasing **Shift** returns normal left click to placing every
previewed section at once. While **Shift** is held during active routing—or while
hovering the **Place next section** button—the unconfirmed tail sections after
section 1, their clearance bands, and any trailing previewed via after section 1
drop to reduced opacity (~32%) while already-placed segments and section 1 stay
at full preview visibility. With exactly one previewed section, **Place next
section** matches a click (including finishing on a contacted pad or track); with
no valid preview it does nothing and reports the refusal in the status bar.
**Backspace** undoes the single placed section in one step, and the finished route
remains one shared Undo step. Because route previews plan one copper layer at a
time and through vias are added only by explicit **V** / **PgUp** / **PgDn**
actions, **Place next section** never inserts a via or layer change after the
first section.

Validation extends the fixed vertices with the current eligible plan and checks a
pending via at the last adopted point. Returning to the fixed head can produce a
one-point plan while an older, longer preview remains visible; that preview is
display-only and does not determine the validated path or via location.

`Session::route_planning` captures a reusable `PlanningContext` without projecting
pads. `prepare_route_plan` returns a read-only `PlanningJob`. Hosts check its source
and their input generation before adopting a result. Contact projection yields
in ranges of at most 32 footprints or the supplied contact-pair budget. Search
retains its continuation rather than rerunning earlier probes, advancing at most
eight probe/contact suspension boundaries per call. Final contour, class-policy
and index construction remain bounded by supported model limits rather than a
strict wall-clock slice. Native work uses the existing two-worker limit; browsers
use the existing frame-batch queue. Dropping or canceling a job changes no project.

The synchronous command and resumable editor search run the same solver; existing
MCP clients can continue to plan and submit points with the captured revision.
Neither the query nor a displayed ghost grants authority to bypass final validation.

The route keeps its starting membership while the head advances through fixed
vertices or vias. `Request::origin` carries that original contact and copper
layer for editor requests; a standalone request uses its head. An unconnected
pad has no resolved net to lend, so crossing named copper cannot silently assign
it that net. Contact unions still govern whole-path short and class checks, but
only the starting contact's single resolved net grants a same-net clearance
exemption.

Completed read-only plans are consumed before painting, while final actions stay
after input so cancellation wins over publication. For an already prepared query,
a new pointer request may advance at most eight search suspension units during
its input frame. Cold projection and unfinished searches stay in the existing
queue; a busy query lock yields without waiting. The same continuation moves to
the worker without restarting its completed probes. The
[responsiveness evidence](../../tools/performance/baselines/issue246/responsiveness/README.md)
separates frame feedback from CPU service cost and physical presentation latency.

## Limits

The solver plans one copper layer at a time. The editor retains its existing through-via
and layer-change gesture, validating each proposed via with the entire path before
changing layer. A placed via that breaks clearance stops the route in every mode, naming
the copper it is too close to. In **Shove** modes, an unlocked track near the via is pushed
clear instead (in **Shove through vias**, also an unlocked via). The solver does not
search for a multilayer route or choose via locations.
On a board with [copper zones](copper-zone-outlines.md), routing checks authored
copper and mechanical openings. Filled copper is not a blocking obstacle: a pour
of another net is derived from the committed copper, so the refill clears around
a committed route or displaced copper with the same effective rules the design
check applies. A preview does not use the plane as a pickup target. See
[Filled copper](#filled-copper) for the plane connections routing keeps.
Differential pairs and length tuning are outside this solver.
On a board with [circular copper records](circular-copper-records.md), walkaround
and shove treat each arc as fixed copper on its own layer
([#780](https://github.com/tangency-labs/pcbcraft/issues/780)). The arc's hull is
grown from its endpoints and the circle's extreme points inside the sweep in the
eight routing directions, so it encloses the whole curve. Kept legs are confirmed
against the exact sweep with the shared arc clearance predicates, where a gap
within the documented contact tolerance of the rule counts as equal. Shove never
moves an arc; it can displace unlocked straight tracks round one, and a push
that only fits by moving copper into an arc's clearance is blocked with the arc
as `blocker`. Route contacts (`pcb.route_rules`) and the `pcb.add_tracks`
transaction, including shove `replacements` and `via_moves`, check the stored
arcs too. On a board with arcs, obstacle preparation projects footprints in
batches of 32 and advances the mixed pad, track, via and arc island walk by the
job's budget, so the host can repaint and cancel between batches. The
`pcb.add_tracks` job builds the candidate's arc-aware contacts the same way and
reuses them for its short, net-tie, class-rule, via-hole and requested via
inspection checks. When a board relation names a placed footprint, its island
check reuses those contacts too, instead of walking the board's copper a second
time. Some stages are still input-sized single steps: validating
the arcs and land materials when projection ends, grouping the finished islands
with direct pad contacts, projecting the final obstacle query or candidate
geometry, and the checks that run on it. Routes are still
made of straight legs; numeric-radius route creation is tracked in
[#261](https://github.com/tangency-labs/pcbcraft/issues/261).

## Track shove

On the **Layout** ribbon, select **Router Settings** beside **Track** and **Via**. **Routing new tracks** sets the
policy for new routes, and **Dragging existing tracks** independently sets how
connected copper moves. **Highlight collisions** is the default for dragging.
Grab a track with the mouse, or point at it and press **D**. On a horizontal,
vertical or 45° run, ordinary corners can slide along the adjoining tracks.
When a corner runs out of room or a pad or via holds an end, the preview can
add a return bend that keeps the moved span under the pickup. As you move back,
the preview rebuilds from the original copper, so an unnecessary bend disappears.
An adjoining track drawn at another angle can keep its original direction at the
far end. The canvas dims the surrounding board. Grabbing a member of a connected,
same-layer selection moves the group together and reshapes its attached legs.
Segments that form a continuous forward bend can share a clearance envelope. When the selected policy blocks
a drop, the editor searches back along the drag for a verified position and
eases the track back there. A drop with no room to move leaves the original
copper in place.

Router Settings apply to the current PCB pane. The panel can stay open while
you work, either floating or docked on either side. You can switch **Routing new
tracks** (including **Shove through vias**) mid-route from **Router Settings** or
the route context menu; fixed vertices, layer changes and widths stay in place
for the remaining legs, while already-adopted shove displacements are carried
forward (previously moved vias and their attached track chains remain frozen,
while ordinary displaced tracks may move again if a later Shove leg meets them),
and everything finishes together in one undo step. Finish or cancel a held drag
or active edit before changing **Merge same-net copper** or **Dragging existing
tracks**.

- **Highlight collisions** marks existing tracks, pads and vias that block the
  proposal. Clearance warnings allow placement while the copper is still
  separate. Overlapping copper blocks placement.
- **Free drag** follows the pointer off-grid and permits overlaps with other
  copper, including shorts between nets.
- **Stop at clearance** follows the pointer off-grid and keeps the track on the
  clear side of neighboring copper as you drag. The obstacle highlights while
  it limits movement. Pull away to keep dragging or release to place at the
  verified boundary. If an existing gap is already below its rule, you can drag
  in a direction that opens it.
- **Walkaround** detours the proposed copper around fixed obstacles. For a drag,
  it can replace a dragged leg with a path between the same proposed endpoints.
- **Shove** displaces eligible unlocked tracks. **Shove through vias** also lets
  the gesture displace eligible through vias and carry their attached ends.
  The grabbed track, its connected legs and the copper they push update together
  when the solver finds a clear position. They hold that shape while it checks
  the next pointer position. If fixed copper limits the move, the obstacle
  highlights. Release there to place the displayed bend.

Release a held drag on the canvas or click to finish a **D** drag. Holding Ctrl
at release bypasses the grid and measures the move from the original pointer
position. When a lock or fixed connection prevents placement, the drag
ends and the status bar reports the reason. Each placement is one undo step.
Esc cancels, and **M** translates the selection.

Every drag policy runs with pours enabled. An eligible signal via and its
attached tracks can move through a foreign-net pour, which refills at the new
revision. A via touching a pour of its own net stays fixed to keep its plane
connection; see [Filled copper](#filled-copper).
When a drag fails and the router identifies blocking copper, the canvas
highlights that obstacle.

The routing context menu offers **Shove tracks** alongside **Walk around
obstacles**. Shove searches on a disposable overlay, displacing unlocked tracks
while pads, vias and locked tracks stay fixed. Uniform-width, same-layer and
same-membership tracks form open chains through unambiguous degree-two joins.
The captured topology splits runs at contacts made when a trace returns to its
own copper. Free ends, branch contacts, pad/via/lock contacts and width/layer
transitions stay fixed. Ordinary bends are soft hints that can move with their
neighbors when obstructed. Closed or longer-than-255-segment components retain
per-segment anchors in this slice.

The solver starts with the requested elbow. If its cascade blocks, it can try
displaced intervals from their other ends or with a different elbow. When several
runs hit by one approach get in each other's way, a fresh cascade can reserve
ordered lanes and stagger their returns around the cursor. Neighboring runs can
join as those lanes push into their clearance. If a return remains blocked, the
solver can try moving the group farther ahead. Each edit widens across ordinary
bends only as needed and is checked against the same clearance rules and
protected contacts. In diagonal mode, displaced tracks can also retry with square
turns. The solver can continue a previously displayed guide to the new cursor or
change the incoming elbow.

When a connected drag reaches another trace, Shove first tries sliding the
struck trace's nearby legs along their existing directions. For parallel tracks
it can calculate how far the neighbor needs to move from their widths and
required spacing, including when a fixed track bounds the far side. The motion comes
from the leg that hits the neighbor, so a follower pivot at the other end of a
selection does not determine the push. A nearby trace can move in turn. Fixed
contacts and clearance still govern the result, and Shove tries its ordinary
walkaround displacements when a local slide cannot clear the channel. If a
fixed pad, via or locked trace blocks the grabbed span, Shove can bend that
span around it and push neighboring tracks along the detour. When a return can
meet the new lane directly, Shove checks that shorter connection before keeping
an extra corner. The proposed endpoints still need room for their copper and
clearance.

During a slide or pivot, a single pointer movement can carry a span past another
same-layer track. Shove checks whether that track cleared the area swept by the
span. If it still blocks the move, the solver searches for a nearer landing.

Each candidate runs from the same head to the requested target and shares the
original pickup, fixed gesture copper and probe budget. A previously displayed
guide must be certified again before it can influence placement, including
checking that it stays clear of its own earlier legs on the same layer.

The original pickup is checked against the original copper before any movable
bodies are hidden. A free start inside an existing clearance band is refused,
while a valid contact retains its captured membership through later vertices.

When the board edge blocks the cursor, shove can approach the edge clearance
with an adjusted endpoint. The complete path and its displacements must pass
the same checks as a route that reaches the cursor. A click can fix the adjusted
vertex.

When propagation cannot complete, it discards every replacement and returns a
head-only blocked or incomplete result. Fixed pads, vias and locked tracks guide
the initial walkaround approach. The editor can display the last valid shove
preview during a blocked search. Only a certified result for the current cursor
can authorize placement.

**Merge same-net copper** defaults off. Displaced source tracks that were
originally separated must retain clearance, even if they already belong to one
net or are joined through another branch. Existing direct contacts retain a
local exemption around their junctions. The shove search holds each displaced
leg to that same exemption: a push that would bring a track into new contact
with copper of its own net, or inside its clearance away from their original
junction, is blocked and names that copper instead of returning a plan that
placement refuses. Enabling the option also permits new
contact within the original resolved net or physical island. With merging off,
a displaced track entering a neighbor’s clearance queues that neighbor immediately,
even on the same net; the incoming route need not reach it first. It never permits
joining different nets, moving locked copper or losing an existing connection.
The setting is captured with the gesture and cannot change after fixing a
vertex; it does not rewrite a saved board preference.

`pcb.plan_route` accepts `mode: "shove"`, optional `merge_same_net`, bounded
`fixed` segment/via geometry for an existing gesture prefix, and optional prior
`replacements` and `via_moves` carried from earlier legs when switching routing
modes mid-route. Walkaround and Highlight project those prior displacements so
subsequent legs avoid moved copper without colliding with stale positions and
keep the displacements for final publication; Shove and Shove through vias keep
fixed prefix copper and prior via moves in place while planning further legs.
The result includes source-addressed `replacements` and `shove` work counters. A refused shove's
`blocker` names the copper the user must move: an obstacle that never moves
when the route meets one directly, or the pad, via, arc or locked track met
while trying to displace a pushed track. When no such obstacle was met, for
example when only the board edge or a keepout stopped the displacement, it
names the pushed track. Submit the returned
paths with the incoming route through `pcb.add_tracks`, retaining the same
`merge_same_net` choice and captured revision. The fixed prefix and continuation
share the 256-point placement limit. Each replacement retains its
original width, layer and first segment UUID; additional segments receive new
UUIDs. The compound command independently checks original membership, contact
preservation, clearance, widths and board edges before publishing one Undo/Redo
entry. GUI and command clients use this same transaction.

Trace topology is prepared cooperatively and cached on the immutable source query.
Coalesced requests retain the preparation's progress; a busy cache never blocks a
worker or UI caller. Geometry replacements receive a fresh cache, and query teardown
drops incomplete work without a reference cycle. GUI and direct commands independently
reconstruct replacement chains before accepting their original-contact exemptions.
They preserve protected contact stations, reject centerline crossings and enforce
spacing between returning, originally separate runs. Non-returning corners form a
continuous stroke; existing direct-contact exemptions remain valid. Same-net merging
can relax spacing but cannot authorize a trace self-crossing or lost protected contact.
Unchanged source portions keep their original geometry and IDs; moved bends repartition
only the affected source span, and each original record retains its width and layer.

The counters include the number of attempts within the probe budget and combined collision
and queue work. Geometry payload estimates report the larger attempt, excluding
the captured query/index and allocator overhead; they are not process memory measurements.

Propagation follows the order in which each incoming route piece meets its obstacles,
with source identity breaking ties. Each displaced track stays on the forward side
of its original line; that direction follows the first colliding piece through
cascades and fixed vertices. Interior contact anchors are reserved before moving
any neighbor, so an earlier displacement cannot occupy a later branch junction.
When a local displacement walk fails, the engine tries parallel runs derived
from individual obstacle hulls, retaining forward guide intervals in proportion
to the remaining probe budget while streaming indexed neighbors. Overlapping intervals at the same offset coalesce;
separate intervals remain separate so distant copper does not force a long plateau.
Every body remains in the exact collision checks. These
alternatives share the existing probe budget, cancellation and exact leg/path
validation; they cannot relax a narrow channel’s spacing or move a locked item.

A reached displacement can first try a more compact parallel alternative, spending
at most 128 additional probes within the same gesture budget. Candidate ordering
minimizes swept distance from the original source line, then path length. Only a
complete, exact-confirmed path with lower swept distance replaces the certified
fallback; optional search exhaustion keeps the fallback. This preference changes
the geometry search, not clearance, membership or contact requirements.

A reached displacement with a long backward return can also try up to two local
hull shortcuts, capped at 128 probes within the same gesture budget. A shortcut
must shorten the path, lower its length/backtracking cost and pass full connected
path validation. This cleanup preserves the source interval's fixed contacts,
membership and forward half-plane. If its optional search runs out of work, it
keeps the already-certified path; remaining propagation still needs to finish
within the gesture budget.

The number of displaced segments is bounded by the board's track capacity and
the probe budget. A replacement can contain at most 256 points and a trace
chain preserves at most 128 protected anchors. Shove has a default budget of
65,536 probes, and at most one eighth of that work per cascade is allocated to
optional bend refinement. Nested walks and propagation share that budget.
Cancellation or stale ownership cannot publish partial work, and
the preview hides displaced originals only while their replacement paths are
displayed. A rejected first click inside clearance releases the draft while
leaving the routing tool armed.

### Through vias and connected segment drags

Choose **Shove tracks and vias** in the Route context menu to let an incoming
route move an unlocked through via. The solver tries the nearest exits from
the incoming copper’s clearance hull along eight routing directions and checks
each candidate against exact copper geometry. A segment
ending at the via center follows it, keeping its other end, width, layer and
identity. The solver checks the via and its followers on every layer they occupy.
A locked follower on an inner layer pins the via. Pads, mid-segment via contacts
and contacts with another via also pin it. The track solver can still route
around pinned copper. **Shove tracks** keeps vias fixed.

In **Layout → Router Settings**, choose **Shove** or **Shove through vias** under
**Dragging existing tracks**, then press **D** over a segment and drag it.
The selected segment and its stretching neighbors act as the incoming copper.
The solver pushes obstructing tracks and, with **Shove through vias**, can
move obstructing vias. A click commits the complete validated drag in one
revision. Escape discards the preview. The command refuses a drag that would
drop a protected connection or move locked copper.

For MCP, use `pcb.plan_route` with `mode: "shove_vias"`. Pass both the returned
`replacements` and `via_moves` to `pcb.add_tracks` with the captured
`expected_revision`. Each via move names the existing `via` UUID and its new
`at` point. The replacement paths include the tracks that follow the via.
`pcb.reshape_tracks` accepts `mode: "highlight"`, `"walkaround"`, `"shove"`, or `"shove_vias"` and requires
`expected_revision` in every mode. Supply the new ends of the connected
segments being dragged in `tracks`, starting with the selected segment. An optional
`bends` array lists intermediate points in order from `start` to `end`.
The command plans the neighboring displacements during its normal copper
preparation and validates them before publication.
With `mode: "highlight"`, `allow_clearance_violations: true` places the
requested reshape when copper clearance is the only violation. To also allow
overlapping copper, including shorts, set `allow_copper_collisions: true`. Both
overrides require Highlight mode. To inspect the violations an edit creates,
run `pcb.check_design` against the board’s authored rules after placement.

This slice covers through vias hit by the incoming geometry and up to 256
directly dragged segments on one layer. For MCP, `pcb.unfill_zones` and
`pcb.refill_zones` provide the same controls as **Remove pours** and **Pour copper**.

### Filled copper

Routing reads the current fill from the same cache the design check uses, without
starting or waiting for a pour ([#612](https://github.com/tangency-labs/pcbcraft/issues/612)).
A through via that touches a retained island of its own net stays fixed when a
new route or a drag would otherwise move it, so a shove never drops a plane
connection. The fill's own island-contact test decides, on the via's layers. An
island removed for its area or as unconnected does not hold a via. While the
pour is pending or unavailable, the zone outline stands in for it; retained fill
lies inside its outline, so this is never less strict. With pours removed, no
via is held.

`pcb.add_tracks` and `pcb.reshape_tracks` apply the same test to every submitted
via move and refuse a move that would leave its own pour, without editing the
board. A preview or prepared edit belongs to the pour it was captured with.
**Pour copper**, **Remove pours**, a zone edit and an effective-rule change each
supersede it: the editor withdraws the preview, `pcb.plan_route` over an old
capture reports `stale`, and placement is refused without changing copper,
revision or Undo history. The design check after placement pours the new
revision around the placed copper.

Filled copper does not yet act as a pickup target, and routing does not predict
islands that a new route would cut below the zone's minimum area or thermal
spokes it would remove; the design check reports those after placement.

## Differential pairs

`pcb.route_pair` routes both tracks of a saved
[differential pair](../formats/net-registry-storage.md#differential-pair-records) along one
centerline you give, in one undo step. It does not search for a path: the centerline is the
route, and the command turns it into two coupled tracks and checks them.

```json
{"command": "pcb.route_pair", "params": {
  "pair": "<pair UUID>", "layer": "<copper layer UUID>",
  "centerline": [{"x_nm": 7000000, "y_nm": 6000000}, {"x_nm": 23000000, "y_nm": 6000000}],
  "width_nm": 200000, "gap_nm": 200000,
  "start_positive": {"footprint": "footprint-1", "pad": "2"},
  "start_negative": {"footprint": "footprint-2", "pad": "2"},
  "end_positive": {"footprint": "footprint-3", "pad": "1"},
  "end_negative": {"footprint": "footprint-4", "pad": "1"},
  "dry_run": true, "expected_revision": 12
}}
```

- **Coupled run.** The centerline runs between the two tracks, horizontally, vertically or at
  45°, and turns by 45° or 90° at a vertex. Each track is offset half a pitch
  (`width_nm + gap_nm`, centre to centre) to one side. At a bend the track vertex is the mitre
  point of its two offset lines, so both the inner and the outer track stay exactly one pitch
  apart on every segment; a 90° bend made of two 45° corners keeps the gap constant. Offset
  vertices round to whole nanometres away from the centerline, never closer. A centerline point
  that the line runs straight through, without a layer change, changes nothing.
- **Corner radius.** `corner_radius_nm` rounds the bends of the coupled run. The inner track of a
  bend gets an arc of that centreline radius and the outer track one about the same centre, a
  pitch larger, so the gap stays constant through the bend. Arc centres and ends are whole
  nanometres, so a rounded pair runs 6 nm further apart than asked and never inside its clearance.
  Pad and via steps can use smaller arcs or stay sharp when space or clearance is limited.
  Pair-side convergence keeps the pad fan sharp. Without a radius every corner is sharp.
  To round tracks that are already routed, use
  [Round Corners](round-corners.md).
- **Sideways steps.** `sideways_steps` marks centerline segments that shift the route and keep its
  direction, as `{"at": 1}` for the segment from point 1 to point 2. That segment may have any
  angle: point 2 is how far ahead and how far sideways the route goes. With a corner radius the
  step is two opposite arcs with the full radius. A small step turns by less than 45°, so it needs
  no smaller radius; a large one has a straight 45° part. Without a radius it is a 45° leg. The
  step is taken right before the second point, or right after the first with `"early": true`. If the
  second point is too near, the refusal names the distance ahead that the step needs. A step at the
  first point runs along the axis on which it moves most, whatever follows it.
- **Sides.** The positive track takes the side that keeps both fans shortest;
  `positive_side` reports it, looking along the centerline from its first point on screen.
- **Fan-in and fan-out.** Each track leaves its start pad straight along the centerline until it
  is clear of the pad, steps onto its line at 45°, and the pair runs at its gap from there. With a
  corner radius the step normally uses two opposite arcs. A transition stays sharp when convergence is set to `"pair"` or a rounded escape cannot clear adjacent copper.
  Where the centerline starts between the pads, the coupled run starts later to make room for
  that; on a short first segment the straight part shrinks, then the step is taken inside the
  pad. With
  `end_positive` and `end_negative` (both or neither) the tracks fan out to those pads the same
  way. Without them the tracks end beside the centerline's last point, half a pitch to each
  side; the last entry of each member's `points` is where to continue. Where a
  footprint has several lands with the same number on the route's layer, add `at` to the pad, a
  point on the copper of the land you mean: `{"footprint": "footprint-1", "pad": "2", "at":
  {"x_nm": 5525000, "y_nm": 5000000}}`. Without it, preview and commit refuse the number and list
  a point for each of the first eight lands. On the canvas, the land you click is the one used. Where lands
  with the same number overlap, click copper that only the one you mean has.
- **Layer changes.** `layer_changes` lists centerline vertices, after the first and in
  increasing order, where both tracks change copper layer, in the same `{"at", "layer"}` form
  as [`pcb.add_tracks`](#command): the route starts on `layer` and continues on each change's
  layer. At each change a through via pair sits on the vertex, one via per member, symmetric
  about the centerline and on its perpendicular. Each track steps out at 45° to its via, so the
  vias are at least a via diameter plus the clearance between the nets apart centre to centre,
  and the run on the new layer starts the same distance past the vertex with the tracks stepping
  back in. The centerline must run straight on or turn straight back at a via pair; turn after
  it. Turning back, each track leaves its via on the side it came from, so the run on the new
  layer lies under the one before it and the tracks do not cross. A change at
  the last vertex ends both tracks on their vias, ready to continue on that layer, and cannot be
  combined with end pads. Start pads need copper on `layer`, end pads on the last change's
  layer. `via_diameter_nm` and `via_drill_nm` set the via size; omitted, they come from the net
  class at the start pads: the larger of the two members' preferences, adjusted where needed to the
  limits that both share. Without a class it is the board's preferred via.
  The board models through vias only, which span every copper layer; blind, buried and micro
  vias are not offered yet.
- **Where the tracks converge.** A fan either turns towards its partner next to the pad and
  then runs out with it (`pads`), or leaves the pad straight and turns in next to the coupled
  run (`pair`). `start_converge` and `end_converge` choose one for each end. Without them the
  command takes `pads` unless that fan, or the straight step out past the pad that comes before
  it, comes within clearance of other copper, so close pads of a small part leave straight and
  converge farther out.

The command refuses, with the board, revision and history unchanged:

- a pad that is missing, has no copper on `layer`, or is not on its member's net (the
  parameter, pad, part reference and both nets are named);
- `gap_nm` below the clearance between the pair's two nets, as DRC resolves it from the board
  rules and net classes;
- a centerline segment off the 45° grid, a turn sharper than 90°, a centerline that crosses
  itself, or a bend too tight for the pitch (the segment and the centerline length it needs);
- a corner radius below half the track width or too large for a bend (the largest that fits is
  named), and any corner radius on a board with teardrops;
- a misplaced layer change, a change to a layer no via spans (not a copper layer of the board,
  or the layer the route is already on), a change where the centerline turns, a change at the
  last vertex together with end pads, and a via pair without enough straight centerline either
  side for its via pitch (the vertex, segment, pitch and via size are named);
- end pads in the opposite lane order to the start pads, so the two tracks would have to cross
  (the side each track arrives on and the side its end pad lies on are named). Moving the
  centerline cannot fix this: check the end pads, route to the pads at the other end of the pair,
  or leave the end pads out and add the crossover by hand. Pads that do not sit clearly side by
  side across the route at either end are not checked for order;
- a fan that would turn back into the coupled run, or tracks and vias of the two members that
  come within their clearance of each other;
- a new via drill that would overlap or touch an existing hole, of any net, or come closer
  to it than the board's hole-to-hole rule when one is set (the new via and the hole are named);
- any track or via coming within clearance of other copper or the board edge (its net class's
  edge clearance when one applies), naming the obstacle as `pcb.tune_track_length` does, and
  copper that would join two nets.

The tracks and vias are then validated together with the same copper job as `pcb.add_tracks`:
contacts, shorts, net-class track widths and footprint rule areas. The reply's `route_pair`
report gives each member's `points` (the whole path through the via centres), its `sections`
(`layer` and `points` per run), the `arcs` of rounded corners (the sharp `corner`, `center`, `start`, `end`, `direction` and
`layer`), total `length_nm`, `barrel_nm` (the via barrels between the
layers each via joins, from the stackup, `null` where a stratum has no thickness; a via
counts between the outermost layers where it meets a pad, via, track or arc, the
route's own tracks included: a via reached on L2 that also meets tracks on L1 and L3 counts
from L1 to L3),
`with_vias_nm`, `coupled_nm`, `fan_in_nm` at the start and end, the new `track_ids`, `arc_ids`
and `via_ids` (empty on a dry run) and `routed`: the net's routed length with and without barrels
and, with end pads, the pad-to-pad path as [`pcb.measure_routes`](route-length.md) measures it
on the routed board. `points` and `sections` keep the sharp corners; `length_nm` and `coupled_nm`
follow the arcs; the measured path leaves out track
copper inside a pad or via land, so through a via pair it is shorter by the steps out to the
vias. `vias` lists each via pair: its vertex `at`, `from_layer` and `to_layer`,
its `span` (`kind: "through"` and the first and last copper layer), `pitch_nm`, `barrel_nm` from
the one layer to the other and each member's via centre and ID. `coupled.gap_nm` is the measured edge-to-edge gap of the
coupled runs. `skew_nm` is the positive minus the negative length. It includes via barrels
when both lengths are known and uses planar lengths for both members otherwise. `end_layer` is the layer the route ends
on. `dry_run` runs every check and changes nothing.

To see which bends of a routed pair add skew, measure it with
[`pcb.measure_routes`](route-length.md#pair-bend-skew) and its `pair`: each bend both tracks take
together reports its inner and outer length and the skew it adds, signed to the positive track,
so mirrored bends cancel in the total.

Live MCP calls plan and validate on the copper worker, like `pcb.tune_track_length`.
Not yet covered: blind and buried via pairs, routing around obstacles, and skew tuning between
the members. To lengthen the whole pair, meander both tracks together with
[`pcb.tune_pair_length`](length-tuning.md#differential-pairs).

### Interactive pair routing

**Route › Pair** in the Layout ribbon's Route menu, or **6** as in KiCad, arms the pair tool on
the active copper layer. It is the canvas client of `pcb.route_pair`: every preview is the
command run as a `dry_run` on the view's copper worker, and finishing submits the same command
with `expected_revision`, so the canvas and MCP add the same tracks in one undo step.

1. Click a pad of either member of a saved pair. The tool finds the partner pad: the pad on the
   other member's net, with copper on the active layer, nearest to the clicked pad. Pads of the
   same footprint come first; otherwise the nearest such pad anywhere on the board is used. If
   two partner pads are exactly as near, the start is refused as ambiguous; start from the other
   member's pad instead. A pad on no saved pair, or on a pair awaiting review, is refused with a
   status-bar message.
2. Until the next click, the pair starts at the pointer and each track fans out from its pad
   to it. **/** switches whether the tracks converge next to the pads or next to the pair
   (`start_converge`). Click where the coupled pair should reach: the pair ends at the click, and
   the join, where the tracks start running together, lies one pitch before it towards the pads,
   so the next leg can turn at the click. With a corner radius that stub is longer by two radii,
   so the turns at both of its ends fit. With less room between the pads and the click, the stub
   takes half of it; a click with no room at all places nothing and says so.
3. From there the centerline follows the pointer in the single-track posture: a straight leg
   and a 45° leg, swapped with **/**. **Ctrl+/** switches to a horizontal and a vertical leg,
   with 90° corners, and back, as for single tracks. A leg that would turn back on the route by
   more than 90° takes the other order. Click to fix the vertices up to the pointer;
   **Backspace** removes the last one, the join with its stub last of all. Free points snap to the view's
   grid laid from the midpoint between the points where tracks meet the two pads, normally
   their centres, not from the board origin, so a pair leaves pads whose midpoint is off the
   grid in whole grid steps. A leg whose 45° or straight part would be shorter than half the
   pair pitch runs without it; at end pads the fans take up that offset. With a corner radius,
   a leg that would bend at the last fixed vertex where the arcs have no room runs straight on
   from it first and bends later. **O** switches to a sideways offset: the route keeps its
   direction and steps over to the pointer's line, early or late with **/**. If the pointer is
   too near for the two bends, the route runs straight on to the point level with the pointer
   and steps over once the pointer is far enough ahead; a pointer less than a quarter of the
   pitch beside the route's line also runs straight on. **O** again
   turns towards the pointer as before. Near the midpoint between a pair of pads the route can
   end on, a free point snaps to it, and near the horizontal or vertical line through that
   midpoint it snaps onto the line, which is drawn dashed to the midpoint, so the pair runs straight
   into its end pads. The horizontal and vertical lines through the midpoint of the start pads
   snap the same way, so the pair can leave them straight. **Ctrl** turns this snapping off along
   with the grid, and so does **Snap to grid** off in the Grid menu.
4. Click a pad of the pair, other than the start pads, to finish on it and its partner (found by
   the same rule): the centerline turns to come in centred on the pads, square to the line between
   them, and splits before them, so each track leaves the coupled run with a 45° leg where the
   pads lie wider than the pair and runs straight into its pad, as it leaves the start pads. Where
   there is no room for that, or the pads lie at an odd angle, the centerline runs to their
   midpoint and the tracks fan out from there.
   Clicked before the join, the centerline runs from the start pads' midpoint instead.
   The pads the pair can end on are outlined while you route. On a pad of another net the pointer
   says which net it is, and a click there is refused instead of fixing a vertex.
   Where both tracks of the pair already end side by side in the open on the active layer, the two
   ends are marked as well. Near them the route runs straight into them, and a click finishes
   there, so a pair can be routed from both sides and meet in the middle. A sideways step absorbs up to
   half the pair pitch of offset without moving a fixed vertex. The ends have to lie about as far apart as
   the new tracks and have matching lane order. The editor skips this snap on very fragmented nets that exceed its search budget.
   **Enter** or **End** finishes at the fixed vertices without end pads; a double-click on a free
   point past the join's stub fixes that point first and finishes there. A double-click on the
   join or its stub, with nothing routed after it yet, finishes nothing.
   **Esc** drops the unfinished route without editing; a second **Esc** disarms the tool.
5. To change layers, press **V** (or **PgUp**/**PgDn** for the front or back copper, as for a
   single track), as in KiCad's pair router: the pointer's centerline point becomes a fixed
   vertex with a via pair on it, the view's active layer follows and the route continues on the
   other layer. **V** again at the same point takes the pair back. **Backspace** removes the
   last vertex together with any via pair on it. The preview chooses the leg order that keeps
   the centerline straight through the vias, even with sharp corners, or straight back to run
   under the route on the other layer. If neither order works, a free point ahead of the via pair
   or behind it moves onto the line. For a destination pad that requires an immediate turn, click
   once straight ahead or back first, then route to the pad. The line arrives diagonally when its
   45° leg comes last: press **/** before **V** to bend first and reach the vias on the straight
   leg.

The preview draws both tracks in their layers' colours, the via pairs, their clearance halo,
the centerline and markers on the pads. The route ends at the pointer and never runs past it:
where a step or corner has no room before the pointer, the route stops short of it, and a click
places exactly what the preview shows.
While a validated preview is current, and after finishing a pair until the next edit, undo, new
pair start or leaving the tool, the status bar shows the pair's uncoupled length at each end for
both members (`—` at the end when routing without end pads), its coupled length and its skew in
the view's display units, read from the same `pcb.route_pair` report MCP clients receive. Stale
or refused previews do not show outdated lengths. Length and skew readouts report routed copper
geometry only and are not proof of controlled impedance or signal integrity.
When the command refuses the current centerline, its reason is shown in the status bar and the
last accepted preview stays dimmed. A clicked vertex stays pending until its check passes.
**Backspace** cancels a pending click without removing an earlier vertex. A result for an older
pointer position or revision is not drawn as current, and an edit from another client drops the
draft. The right-click menu offers **Finish pair**, **Remove last vertex**, **Switch layer**
(the via pair at the menu's opening point), **Flip pair posture** (**Switch where the tracks
converge** before the join), **90° corners**, **Step sideways** or **Turn towards the pointer**,
the two corner radius steps and **Cancel**.

**Pair width** and **Pair gap** take the place of the track and via sizes in the ribbon while the
tool is armed. At each start they
take the wider class track width and the larger class clearance of the two start pads, otherwise
the board's preferred track width and clearance; a typed value is kept for this view until the
board or its rules change. Once you place a vertex beyond the join, use **Backspace** to return
to the join before changing either size. There is no pair width or gap rule yet (#302). **Corner radius** next
to them is the command's `corner_radius_nm`; 0 keeps sharp corners. The preview draws the arcs.
While routing, **.** and **,** make the radius larger and smaller, and so does the wheel over the
canvas with **Alt** held; the plain wheel still zooms. The steps are round numbers in the display unit, finer
for small radii. One step below half the track width gives sharp corners, and a step up from there
a radius again. The radius applies to every corner of the route, also those already fixed.

Changing the active layer any other way drops an unfinished pair route with a message. Via
sizes come from the command's defaults (net class at the start pads, else the board's preferred
via); there is no pair via-size field yet. The tool and its fields are live MCP targets: `toolbar:Route:menu:Pair`, `routing_size:{view}:pair_width`,
`routing_size:{view}:pair_gap`, `routing_size:{view}:pair_radius` and the `canvas_menu:{view}:route_pair:…` rows.
`inspect_editor` reports the armed routing tool of each PCB view as `board.route_tool`:
`track`, `via`, `pair`, `track_group`, `tune` ([Route › Tune length](length-tuning.md#tune-length-tool)), `follow_circle`, `radius` or null.

## Rounded corners

`pcb.add_tracks` with `corner_radius_nm` adds an arc at each corner of the path, tangent to both
segments, in the same undo step. The radius is that of the centerline. A corner gets less when there
is no room for it, so a lack of room never refuses the route. The rounded route must still
pass every board check, which includes the limit of 4,096 arcs on a board:

- Two corners that share a segment too short for both give up the same part of their radii. The
  first and the last segment keep half a track width, so the track leaves a pad straight.
- An arc lies inside its corner. Where it would come too near other copper or the board edge, or
  enter an area that forbids tracks, the router samples smaller radii from largest to smallest
  and refines the first clear result. A narrow gap between obstacles can fall between samples.
  A distance that the sharp corner already fell short of does not count against the arc. One the
  sharp corner kept counts even by a fraction of a nanometre, measured on the arc and its legs as
  stored, so a rounded route passes the design check.
- An arc never cuts away a joint: a via, a pad centre or the end of another track on a leg stays
  on the track.
- A corner stays sharp where the width changes, where the path doubles back, where other copper ends
  on it, and where no radius of at least half the track width fits. A vertex with a layer change has
  its via and is not a corner.

The reply has the new arcs in `arc_ids` and, in `reduced_corners`, each corner `vertex` (zero-based index into `points`) and position `at` where the radius
is smaller than requested, with the `radius_nm` it got, 0 for a sharp one. `track_ids` leaves out a
segment that the arcs at both its ends use up. `replacements` and `via_moves` work as without a
radius and are checked against the arcs. A `dry_run` also lists `reduced_corners`. `remove_loops`
uses the rounded path and keeps its new arcs. With `round_joints: true` as well, the places where the
route meets the track it continues get an arc too, once the replaced copper is gone: a joint counts
when exactly one track is left there, straight, unlocked, as wide as the route and not moved aside by
it. That track is shortened, the arc comes first or last in `arc_ids`, and one with a smaller radius
is in `reduced_corners` as vertex 0 or the last vertex. A joint at a pad, a via or a branch, and one
without room, stays sharp and is not listed. A board with teardrops refuses a corner radius on a route with a corner
to round, as it does every arc edit; a straight route is added as drawn. A circular guide accepts `prefix.corner_radius_nm` for the tracks leading into its arc.

In the editor the **Corner radius** field of the route tool gives the radius. The preview draws the
arcs at once; a corner that other copper leaves less room settles when the candidate has been
checked. To round corners of tracks already on the board, use
[`pcb.round_track_corners`](round-corners.md).

## Several nets side by side

`pcb.route_bundle` routes 2 to 32 nets next to each other along one centerline you give, in
one undo step: a memory, display or connector bus. Like the pair router it does not search for
a path.

```json
{"command": "pcb.route_bundle", "params": {
  "layer": "<copper layer UUID>",
  "starts": [
    {"footprint": "footprint-1", "pad": "1"},
    {"via": "<via UUID>"},
    {"track": "<track UUID>", "at": "end"}
  ],
  "centerline": [{"x_nm": 7000000, "y_nm": 6000000}, {"x_nm": 23000000, "y_nm": 6000000}],
  "gap_nm": 200000,
  "dry_run": true, "expected_revision": 12
}}
```

- **Starts and ends.** Each start is a pad, a via or one end of a track, on a net of its own.
  `ends`, when given, lists one place for each start in the same order and on the same net.
  Without it the tracks stop beside the centerline's last point.
- **Order.** The tracks take their places from the left of the centerline to its right in the
  order their starts lie across its first segment, so no two have to cross. `lane` in the
  report counts them from 0. If the ends lie in another order, the command names two nets that
  would cross and refuses. It does not choose another order or change pin assignments.
- **Spacing.** Neighbouring tracks are `gap_nm` apart, edge to edge, along the whole
  centerline, through 45° and 90° turns too. The bundle is centred on the centerline. Positions round to whole
  nanometres, which can widen a gap by a few nanometres and never narrows one.
- **Differential pairs.** With `pair_gap_nm` the two nets of each saved differential pair in the bundle
  lie that far apart, and `gap_nm` separates the pairs and the single nets from each other. The gap
  within a pair sets its impedance, so it stays the same when you widen `gap_nm`. Pairs and single
  nets can be mixed, and a pair with one net in the bundle is an ordinary track. The starts of a pair must
  lie next to each other: with another net between them, or for a pair that needs review, the command
  refuses and names the pair. Each gap must keep the clearance between its own two nets.
  `coupled_pairs` in the report lists the pairs and their lanes. Without
  `pair_gap_nm` every gap is `gap_nm`, also within pairs.
- **Wider gap around chosen nets.** `wide_starts` lists the nets to lay farther from the others, such as a
  clock or strobe, by their index in `starts` counted from 0. They get `wide_gap_nm` on both sides in place of
  `gap_nm`; the two parameters go together. With `pair_gap_nm`, either net of a differential pair stands for
  the pair: the wide gap goes around it, and the gap within stays `pair_gap_nm`.
- **Spacing of the starts.** With `keep_start_spacing` neighbouring tracks stay as far apart as their
  starts, measured across the first segment of the centerline, until they close up in front of their ends.
  Without it they close up to `gap_nm` right after the starts. Starts closer together than the gap asked
  for spread to that gap. A pair with `pair_gap_nm` closes up to it about its middle, and the tracks beside it
  keep their places. `lane_gaps_nm` in the report lists the gaps between the lanes from left to right.
- **Width.** `width_nm` applies to every track. Without it each net uses its preferred width
  from its net classes or the board rules, so widths can differ within a bundle.
- **Fans.** Each track joins its start, and its end, in at most two segments: a 45° leg and a
  straight one. The 45° legs go next to the pads, or next to the bundle when the pads are closer
  together than the tracks. Where a 45° leg would cross the pad beside it, as on a fine-pitch chip,
  the tracks first run straight to the end of the longest pad. Where the pads do not leave room for `gap_nm`, the fans come closer
  than that, but never within clearance.
- **Rounded bends.** `corner_radius_nm` turns every bend of the bundle into one arc per track about
  the same centre. The innermost track gets this radius and each other track as much more as it lies
  further out, so the gaps hold through the bend; they are 6 nm wider than `gap_nm`, so rounding to
  whole nanometres never takes them below your clearance. A radius without room is refused with the
  largest one that fits. The bends of a single track beside its pad get the same radius or the largest
  that fits, and stay sharp where there is no room. Boards with teardrops refuse a radius.
- **Sideways steps.** `sideways_steps` marks centerline segments that shift the bundle and keep its
  direction, exactly as [for a pair](#differential-pairs). The second point must lie far enough ahead
  for the bends of the whole bundle; the refusal names the distance.

For a row of pads, start the centerline in the middle of the row or in front of it and run it away
from the pads. The tracks join the bundle as soon as their 45° legs have brought them there. A
centerline that runs along the row has every start at the same place across the route, and is
usually refused because the tracks would cross neighbouring pads.

The command refuses, with the board, revision and history unchanged, when a start is on no net,
two starts share a net, `gap_nm`, `pair_gap_nm` or `wide_gap_nm` is below the clearance between two neighbours, a bend is too
short for the width of the bundle, or a track would come within clearance of another track, of
other copper or of the board edge. The command also refuses when separate sections of the coupled run
would bring neighbours closer than the requested gap. The message names the nets, the segment or the obstacle. The
tracks then pass the same checks as `pcb.add_tracks`, and `dry_run` runs all of them without
changing anything.

`length_spread_nm` is the difference between the longest and the shortest track; even it out
with [Length tuning](length-tuning.md). Not yet covered: layer changes within
the bundle. To route one differential pair on its own, or with via pairs, use
[`pcb.route_pair`](#differential-pairs).

### Select a bus for routing

`pcb.resolve_bus_connections` resolves a schematic bus label (for example `D[0..7]` or
`D[7..0]`) to its board member connections (airwires) and pads in written bus order without
editing the project. Pass `bus: {"name": "D[0..7]"}` (with optional `sheet` when the same bus
name appears on more than one sheet) or `bus: {"sheet": "<sheet UUID>", "label": "net-label-N"}`.
Each member entry reports `name`, `schematic_net`, `board_net`, `status`
(`matched`, `pending_update`, `unavailable`, or `no_net`), `connections`
(`{from, to}` with `{footprint, pad, at}`), and `pads` (`{footprint, pad}`). Only the bus's
own members are returned; nets outside the bus are never included.

Because `pcb.route_bundle` pad joints accept only `{"footprint", "pad"}` and reject extra fields
such as `at`, do not pass raw `from`/`to` objects verbatim. Use `at` (or footprint identity) to
orient each chosen airwire consistently so every member's start lies on the start side and its
end lies on the far side, then project each chosen endpoint to `{"footprint": endpoint.footprint,
"pad": endpoint.pad}` for `pcb.route_bundle`'s `starts` and `ends` (or pick `{footprint, pad}`
entries from `pads` in the same start/end order).

### Interactive group routing

Try [Route a track group](track-group-spacing.md) on a six-resistor practice board to compare track and pair spacing.

**Route › Track group** in the Layout ribbon's Route menu, or **Shift+X**, arms the canvas client of
`pcb.route_bundle` on the active copper layer. As for a pair, every preview is the command's `dry_run`
on the view's copper worker, and finishing is one undo step.

1. Click the pads to route from, one per net, or drag a box around them. A second click takes a pad out
   again. A net with several pads in the box is left out with a message; click the pad you mean.
2. With two or more pads the tracks follow the pointer. Click beside the pads to fix the first vertex;
   the group then stays as it is. The centerline starts in the middle of the pads and takes the same
   keys as [a pair](#interactive-pair-routing): **/** flips the posture, **Ctrl+/** switches 45° and 90°
   corners, **O** steps sideways, and **.**, **,** or the wheel
   over the canvas with **Alt** held change the corner radius. **Alt+.** and **Alt+,**, or the wheel
   with **Alt** and **Shift** held, make the track gap larger and smaller in round numbers, down to the
   clearance of the picked nets. They never change the gap within a differential pair. As for a pair, the route ends at the
   pointer and stops short of it where a step has no room. A vertex is fixed only once the dry run
   for that click passes; a refused click, such as one back along the last run, keeps the route as it
   was and shows why.
3. Click another pad of one of the nets to finish there. Every other net ends on its pad nearest to the
   clicked one, on the same footprint if it has one there. The pads of these nets are outlined once the
   route has left its start, and a click on a pad of another net is refused with the name of its net.
   Near the horizontal or vertical line through the middle of the row of these pads nearest the pointer, a free
   point snaps onto the line, which is drawn dashed to that middle, so the group runs straight into the row.
   **Ctrl** turns this off along with the grid, and so does **Snap to grid** off in the Grid menu. **Enter**, **End** or a double-click finishes
   at the last vertex without end pads.
4. To route a group from both sides, finish the first half beside its last vertex and start the second
   at the other pads. Where tracks of all the nets end in the open side by side on this layer, their ends
   are marked. Near them the route runs to them, in line with the old tracks, and a click finishes there.
   Where the old tracks lie about as far apart as the **Track gap**, and the **Pair gap** within pairs, would lay the new ones, the new ones
   take the old half's gaps and run straight into them. Others close up or spread to them, up to three
   times their own width across. For up to 64 combinations per starting end, the router chooses the tightest group
   across the row. Above that limit it takes the nearest end of each net to the starting end. The nets have to lie in the same order in both halves. Rounded bends
   lay three or more tracks a few nanometres wider apart than the gap, so they cannot meet tracks that
   lie at the clearance; the pointer then says so, and sharp corners meet them.

To keep the tracks as far apart as their start pads until they close up for the end pads, right-click the
canvas and choose **Keep pad spacing**. It stays on for later groups in this view until you choose it again.
Pads closer together than **Track gap** spread to that gap. Tracks that their pads keep farther apart than the
gaps also close up to the open ends of an earlier half.

To give a clock or strobe more room, right-click its start pad and choose **Wider gap around this net**. The
gap goes on both sides of that net, and of the whole pair for a net of a picked differential pair. A second
time takes it back.

**Backspace** takes back the last vertex, then the last pad. **Esc** drops the group, and a second
**Esc** the tool. A group stays on one layer: **V** says so, and changing the active layer drops the
unfinished tracks. Vias and track ends can be starts in the command, not yet on the canvas, and neither
can vias be ends.

**Track width**, **Track gap** and **Corner radius** take the place of the track and via sizes in the
ribbon. Each net keeps the width of its own rules until you enter one; the field reads *By net* while
they differ. The gap starts as the largest clearance of the picked nets. That is the closest the rules
allow; single-ended buses usually want more room against crosstalk. A chosen gap is kept for later
groups in this view until the board or its rules change.

While both nets of a saved differential pair are picked, **Pair gap** joins the fields. It is the gap
within every picked pair and starts as for [the pair tool](#interactive-pair-routing): the larger clearance of
the two nets, or the largest one over several pairs. **Track gap** is then the space between the pairs
and other tracks. The tool sends the two as `pair_gap_nm` and `gap_nm`.

While a net has the wider gap, **Wide gap** joins the fields. It is twice the **Track gap**, also when that
changes, until you enter one, and never less than the **Track gap**. **Alt+.** and **Alt+,** step the
**Track gap** only.

The live MCP targets are
`toolbar:Route:menu:Track group`, `routing_size:{view}:group_width`, `group_gap`, `group_pair_gap` (with a
complete pair only), `group_wide_gap` (with a wider gap only) and `group_radius`, and the `canvas_menu:{view}:route_bundle:…` rows.

## Measurement

`board_perf walkaround ARTIFACT ENVIRONMENT_JSON ITERATIONS REPORT` times complete
plans over one captured query: the fixture's first six airwires, a free-space route
along the channel recipe's corridor and one across the crowded diagonal region.
Every iteration must reproduce the first iteration's plans exactly, and each first
plan with at least two points is committed through `pcb.add_tracks` and checked
against the exhaustive pair reference outside the timed boundary. These are solver service costs, not editor
preview or commit latency. The [#246 evidence](../../tools/performance/baselines/issue246/README.md)
records the first measurements, and the [PR #376 follow-up](../../tools/performance/baselines/issue246/review376/README.md)
records the connected-path validation cost and corrected search-limit outcomes.

The [review follow-up](../../tools/performance/baselines/issue246/review376-followup/README.md)
records bounded previous hints and obstacle avoidance when reusing a plan.

`board_perf walkaround_jobs ARTIFACT ENVIRONMENT_JSON ITERATIONS REPORT` adds
capture, maximum individual preparation/search batches, complete validation,
atomic publication, pointer replacement and cancellation acknowledgement costs.
Every batched plan must equal the synchronous result, and the existing exhaustive
copper oracle checks new geometry outside timed intervals.

The browser export is `run_walkaround_jobs(artifact_json, environment_json, iterations)`.
Its first two arguments are JSON contents, rather than the native command's file
paths; `iterations` is the unsigned 32-bit iteration count, from 1 through 1,000.
The synchronous export returns the report as a JSON string and
does not accept or write a `REPORT` path. These service measurements and rendered
replay readbacks do not certify physical input-to-visible preview latency.
