# Copper zones

[Zone authoring #231](https://github.com/tangency-labs/pcbcraft/issues/231) creates
editable, net-addressed outlines on one or more copper layers. [Fill #232](https://github.com/tangency-labs/pcbcraft/issues/232)
derives conductive material inside a closed Board Outline, with clearance holes,
thermal or solid pad connections, priority and minimum island area. Short diagonal
boundary hatching continues to identify the authored outline. [Fabrication output #233](https://github.com/tangency-labs/pcbcraft/issues/233)
writes the poured copper into each copper layer's Gerber file.

## Finding a zone

In PCB Layout, the **Zones** folder appears under **Browser → Boards → your board**
when the board has at least one zone. Expand it to see each outline listed once
with its net and copper layers, including zones that have no fill.
Hover over a row to see its boundary on visible layers and its priority and
fill status in the tooltip.

Click a row to select the zone and see its settings in **Properties**.
Double-click it or choose **Zoom to Selection** from its context menu to
frame the outline. Selecting a zone on the canvas also marks its Browser row.
To select a zone, show at least one of its layers and enable **Zones** in
**Selection filters**.

## Drawing and editing

In PCB Layout, activate a visible copper layer and choose **Layout → Place → Zone**.
Choose a current net in **New Zone**. Leave **Rectangle** unchecked for a polygon,
or check it to draw a rectangle with two opposite corners, then choose **Draw**.
A polygon finishes by clicking its first vertex, double-clicking after at least
three vertices, or pressing Enter. Backspace removes its last draft vertex, and
Escape cancels unfinished geometry before leaving the tool. The chooser and
preview do not edit the project. Completing a valid outline creates one undo step,
including promotion of a previously derived net to a persistent identity.
An unrelated project edit expires the chosen net even before the first point;
accepted repeated zone creations retain the same choice until another edit occurs.

Click an edge to select a zone. Drag a corner to reshape it or drag an edge
to shift that side parallel to its original direction. Drag inside the selected
zone or press M and click a destination to move the whole outline. Right-click
a selected edge and choose **Add vertex**, or right-click a corner and choose
**Remove vertex**. The outline must keep at least three vertices.
To divide, cut, join or copy whole zones, see
[Splitting, merging and copying](#splitting-merging-and-copying).

While drawing or moving a corner, a guide shows horizontal or vertical alignment
when the pointer is close to an adjacent corner's coordinate. Hold Alt to bypass
axis alignment. Delete removes the selected zone, and each completed edit is
one undo step. Hiding all its layers or turning off
**Selection filters → Zones** prevents picking it and cancels pending edits.
Zone outlines use the Board Outline gesture implementation, while their shared
commands store zone intent rather than graphics or tracks.
Ctrl/Command-click toggles individual zones and Shift-click adds them to the
selection. A left-to-right box contains whole outlines; a right-to-left box
crosses their edges. Zones can join a mixed board selection, and Delete removes
the complete selection in one undo step. Hatch marks are short diagonal strokes
along the boundary, leaving the interior clear.
With multiple board objects selected, M picks up the complete group, including
zones, graphics, footprints, tracks and vias. Click places it in one undo step;
Escape or right-click cancels without changing the selection or document. Explicitly
selected tracks translate once; unselected track ends on moved pads follow the
existing footprint movement policy.

With a zone selected, **Properties** edits its net, copper layers, priority,
clearance override, thermal gap, spoke width, connection style and
[island removal](#island-removal). When a plane zone is tied to the Board
Outline, **Properties** also shows its **Outline pullback** and a **Break
outline tie** action. While tied, an accepted Board Outline edit regenerates the zone
with the same pullback in the same undo step. An edit the zone cannot follow is
[refused in full](reference-planes.md#generate-a-full-board-zone). Direct edits to the
zone's outline or independent moves are refused until you break the tie. Breaking the
tie is one undoable edit (`pcb.set_zone` with `outline_tie: null`), after which
the zone behaves like an ordinary fixed polygon and future outline edits leave
it unchanged. Lengths use the selected display units and accept explicit unit suffixes.
Island area is shown in mm². Each committed change is one undoable transaction;
the resulting fill is recalculated from the new saved intent.

### Several copper layers

**Layers** in zone Properties lists every copper layer of the board in stack
order. Check more than one to fill the same outline on each of them, for example
a ground plane on the top, bottom and inner layers. The zone keeps one outline,
net, priority and settings, so editing any of them, moving the outline or
deleting the zone changes every layer at once, in one undo step. Each layer is
filled independently: clearances, thermal spokes, islands and priority are
worked out from that layer's own copper, keepouts and zones. A zone always keeps
at least one layer; clearing the last one is ignored. A new zone starts on the
active layer. The outline is drawn on the first of its layers, in stack order,
that is not hidden, and the zone is hidden only when all its layers are hidden.
**Split zone by layer** in the canvas menu turns it into one zone for each layer.

### Splitting, merging and copying

Right-click a selected zone for these edits. Each one is a single undo step, and
the resulting zones keep the net and settings of the zone they came from.

- **Split zone**: draw a line across the zone, then double-click or press Enter.
  Start and end the line outside the zone or on its edge; it can bend in between.
  Cutouts are divided too.
- **Subtract shape from zone**: draw the shape to remove, then click its first
  corner or press Enter. A shape inside the zone becomes a cutout. A shape that
  cuts through the zone leaves several zones.
- **Split zone by layer**: for a zone on several copper layers, make one zone
  with the same outline for each layer.
- **Copy zone to layer**: add a zone with the same outline, net and settings on
  another copper layer.
- **Merge zones**: with two or more zones selected, join them into one outline.
  They must touch along an edge or overlap, and be on the same net and the same
  copper layers. If their settings differ, the menu lists the choices, such as
  **Keep priority 3**, and the merged zone gets the chosen zone's settings.

When a zone is divided, its largest piece keeps its identity. Pieces of a split
zone lie edge to edge on the same net. Run DRC afterwards to check that the
filled copper still connects the way you want.
The outlines are stored in whole nanometres, so a corner made on a slanted edge
can lie up to 1 nm beside that edge.
For an outline-tied plane, **Split zone**, **Subtract shape from zone** and
**Merge zones** require breaking the outline tie first; **Split zone by layer**
and **Copy zone to layer** keep the outline tie on each resulting layer.

The stored net UUID follows the existing registry's anchored continuation after
a split. When an edit merges the zone's net into a fresh identity, or an
ambiguity resolution retires the zone's provisional branch, the zone moves to
the single successor that the registry records, in the same undoable edit. If the
identity becomes ambiguous, or is retired without a successor, the zone keeps it,
and Properties, inspection and DRC report that state; an ambiguous finding names
the candidate nets. A zone never switches to one of several branches or to a net
chosen by name. Choose another current net explicitly when that is the desired edit.

With a zone, track, via or pad selected, choose **Net color…** in **Properties**
to set the color for its active persistent net. The color follows that net's outlines and pours across
copper layers, as well as surface-mount pads and tracks with an unambiguous
physical connection to the net. Via rings and plated through-hole pads retain
their usual display colors. Choose **Use layer color** to clear the override,
or turn off **Net colors** in **Layers** to see layer colors in the current view.
Undo and Redo restore net and layer colors in the same order as other editor
edits. The colors stay in local app settings, so changing them leaves the board
file and project revision unchanged.

## Filling and checking

Fill runs automatically after committed board or electrical edits. **Layout →
Board → Pour copper** explicitly recalculates it. Circular tracks participate
as curved copper on their own layer. The status bar shows active
work or a calculation failure, while zone Properties shows whether current fill
is ready. Pending or failed fill contributes no copper; a previous revision's
material is never displayed as current. A closed Board Outline is required.
Curved closed Board Outlines, including curved cut-outs, are filled: each arc
is replaced by chords that stay within 1 µm of the true curve, and fill keeps
the board-edge clearance plus that 1 µm from the chords, so the clearance holds
from the authored curve. For edge rules below 1 µm, including zero, the chords
stay within 498 nm and fill keeps a further 500 nm from them, so the
approximation adds no stock outside the board. That 500 nm is removed together
with the clearance in one step, which keeps the pour outline in lines and arcs
around round cut-outs.
A cut-out is a void of the board, and fill keeps the same clearance around it.
Before a curved-board pour becomes available, each retained island is checked
against the original lines and circular arcs, including the edges of cut-outs
and open Board Outline paths.
Even at zero clearance the pour keeps 1 nm for the containment check. If the
check fails, the fill is unavailable. DRC and fabrication export measure zone
copper against those original edges too, not against the chords. Open Board
Outline paths keep the same board-edge clearance in fill, DRC and Gerber pour
export on straight and curved boards alike. The authored
and manufacturing outlines keep their arcs. A curved outline needing more than
4096 chord points in total makes fill unavailable with that reason rather than
a coarser pour.
Curved artwork on other layers does not affect fill.
**Layout → Board → Remove pours** removes the actual derived copper while
retaining zone outlines, so affected airwires
return. It stays unfilled across edits and DRC until **Pour copper** is used again.
B pours; Ctrl+B (Command+B on macOS) removes pours. These actions apply to all
zones on the addressed board, each on every copper layer it is assigned to.
An explicit pour shows the completed-zone count and elapsed time. Zones can
take different amounts of time to fill. **Cancel** or Escape retires the job
and leaves zone outlines available for editing. Automatic
refills run in the background and offer **Cancel pour** in the board status bar.
After cancellation, use **Pour copper** to resume pouring.
Multiple closed outlines use the board checker's existing union interpretation
for fill and DRC; Gerber pour export refuses a curved board whose closed Board
Outline drawings meet or cross because the Profile file keeps the individual
loops.

A [net class](../formats/net-classes.md) on the zone's net can ask for more room
with `edge_clearance_nm`. Fill resolves the clearance for each net on its own:
every zone keeps the larger of the board rule and the class rules of its own
net from the Board Outline, its cut-outs and open paths. DRC holds each zone's
copper to the same value and reports copper that lies nearer the board edge
than the current value as a board-edge finding. An older pour that already
keeps that distance is accepted. Refill the zones after changing the class rule
or its assignment.

Foreign and unknown copper is cleared by the larger applicable board, object
class or zone minimum, with a 2 nm numerical reserve. Higher-priority zones are
filled first; equal-priority foreign zones clear each other's authored outlines.
Thermal connections use up to four board-axis spokes, retaining only spokes that
reach the remaining material. Beyond its own pad's gap, a spoke ends where it enters
another pad's thermal gap, so it leaves no stub there and does not connect to that
pad. Inside its own pad's gap a spoke keeps its full width, also where the gap of a
closely spaced pad overlaps it. A pad whose smaller gap lies wholly inside a
neighbor's gap can therefore still be crossed by that neighbor's spoke.

A spoke that ends at copper of another net or at the pour's edge is left out, so a pad
with such a neighbor has fewer spokes and no dead-end stub. The minimum copper width
below counts here: a spoke with only narrower copper beside its end is left out too.
The stub stays only where it touches a track, via or pad of the zone's net that does
not touch the pad itself, and it does not count as a spoke then. Only the copper right
around the spoke's end decides. A spoke into a pocket that is wide enough for the
minimum width stays and counts, even if the pocket has no other way out.

Solid connects pads directly; None leaves gaps.

A spoke counts toward its pad only when one unbroken piece of it touches the pad
and reaches past the thermal gap into copper that survives minimum-area removal.
A pad that one spoke reaches still joins the zone, and DRC reports it as
`thermal_spokes` with the found and required counts. A pad that no spoke reaches
gets no copper from the zone, and its airwire stays. Retired or ambiguous
net identities produce no conductive fill and remain explicit findings.

### Reading the 2D copper warnings

Desktop and browser use the same canvas legend. It lists only warnings on
shown pours. These marks describe **retained** material, not islands in the
removal report. They do not change the pour, airwires, design checks or Gerbers.

- **Plain copper** reaches the reference group for that net.
- **Crosshatch — Floating copper**: no same-net pad or via is reachable,
  even through other pours, tracks or arcs. A track stub alone is not an anchor.
- **Diagonal stripes — Split / unanchored**: a pad or via is reachable but
  the reference group is not. A net without a pad reference has no connected
  group; its via-bearing groups are unanchored.
- **Dots — Unknown connection**: missing or conflicting membership prevents
  a reliable classification.

The reference is the physical group with the most distinct same-net pad
terminals across the board, including pads outside pours. Count each
(footprint ID, pad number) once. Equal counts favor the group with the
lexicographically first such pair. Only unambiguous groups can be references.
This models connectivity, not a guarantee of ground or a return path.

![Two views of the same split pour: plain, crosshatched and striped copper](retained-copper.svg)

To see this example in either app, put two same-net pads on opposite sides
of a board. Extend a solid zone beyond the board outline. Cut two parallel
slots in its interior between the pads, running past both board edges. Keep
unconnected islands and pour. The empty middle patch is crosshatched and
one pad's patch is striped. Add a same-net zone overlapping all three outside
the pads: after refill the warnings disappear, even though the middle patch
still has no direct pad or via contact. Hide the layer or remove pours to hide
its warnings. These display patterns follow the actual copper triangles, so
holes and openings in a hatched pour stay empty.

### Minimum copper width

**Minimum copper width** in zone Properties (`min_width_nm`, 0.15 mm in a new zone) removes
every part of the fill narrower than that width. Each island is shrunk by half
the width and grown back by the same distance. For complex islands, the
engine checks the offset curves against the original boundaries and verifies
that the result stays within the island. If those checks are inconclusive,
it uses the general offset calculation and clips the result to the island.
Necks, slivers and spikes narrower than the width disappear, which also removes
the narrow strips and near-folded corners that fabrication export refuses
(see below). A removed neck can split an island in two. Between two rounded
clearances only slightly closer together than the width, shrinking and growing
would leave a thinner neck, or two ends that almost touch. The engine cuts such
a place with a slot 0.1 mm wide, or as wide as the minimum width if that is less,
so the copper there is either wide enough or clearly separated. Where copper only
a few micrometres narrower than the width passes the corner of a clearance, with
wider copper beyond the corner, shrinking and growing would leave two rounded ends
meeting in a point a few micrometres from that corner, with edges too short or too
close to write. The engine puts the copper back up to the corner when the rounded
ends overlap at least as wide as a neck it keeps, so the corner stays as it was
without the minimum width. An island with no
part that wide is removed with reason
`minimum_width`. Convex corners of the fill become arcs of half the width;
wider copper and inside corners are unchanged. Thermal spokes are never drawn
narrower than the minimum width: a spoke width from the zone, a net class, or a
pad or footprint override that is narrower is raised to the minimum width, so
the trim does not remove a pad's thermal connection.
Copper exactly as wide as the minimum width is kept; at an odd width in
nanometres, copper 1 nm narrower is kept too. Where such copper leaves
the geometry kernel too thin a core to work with, that part of the island is
trimmed with a radius up to 3 µm smaller, so copper up to 6 µm narrower than
the width can also stay there. Holes far enough apart not to
affect each other are handled separately, so a large island with many holes can
be trimmed as long as each part is within the geometry kernel's limits. An
island that cannot be divided this way is trimmed as a whole, under the same limits.
A thermal zone whose minimum width exceeds its spoke width is still accepted,
but Properties shows a warning beside the field and fill inspection lists it
under the zone's `warnings` with reason `min_width_exceeds_spoke_width`, saying
that its spokes are drawn at the minimum width. The warning compares the zone's
own spoke width; pad and footprint overrides are raised the same way without a
warning, and an override wider than the minimum width keeps its own width.
A zone on several copper layers applies its minimum width to each layer's fill
separately, so a neck on any of its layers is removed there.
A value of 0, also in zones saved without the setting, keeps every part of the fill.

### Hatched fill

**Fill** in zone Properties is **Solid** by default. **Hatched** fills the zone with a grid of lines,
as flexible circuits and touch sensors need. Two sets of parallel lines cross at right angles and
leave square openings:

- **Hatch line width** is the width of each line. It cannot be below the zone's own **Minimum copper width**.
  A new grid, or a changed one, cannot be below the board's minimum track width either. Lines that
  are narrower anyway, from an imported zone or a later rule change, stay until the grid is edited,
  and DRC reports them as a track width finding on the zone.
- **Hatch gap** is the side of one opening.
- **Hatch angle** turns the grid counterclockwise, from 0 to under 90 degrees.

A solid border one line wide, or up to 3 µm wider, follows the edge of the zone and every clearance in it, and surrounds the
zone's own pads and vias, so no line ends free. An opening that a border leaves with less than 15% of
its area is filled. One that the border leaves with an edge too short for a Gerber file is cut up to
0.04 mm smaller on each side, or filled. Hatching only removes copper from a finished solid fill and never divides an
island, so the same pads and vias stay connected. The grid starts at the board's zero point, so
neighbouring zones with the same settings line up. Other zones treat a hatched zone as its solid
outline and do not pour into the openings.

DRC, connectivity, the 3D view and the Gerber files use the hatched copper. Minimum island areas count
the copper left after hatching. One island can have up to 6000 openings. A finer grid leaves the
board's copper unpoured, with a message that names the limit; DRC reports it on that zone. **Cancel**
also stops a hatched pour while its grid is being laid out, before any opening is cut. The [reference copper check](reference-copper-check.md) does not
judge a hatched zone, and the [impedance estimate](impedance.md) gives no value for a track over one. The
[voltage drop analysis](voltage-drop.md) joins everything on an island without resistance, which is
less accurate for a grid than for solid copper.

### Island removal

A zone has three island settings in Properties, all off by default:

- **Minimum island area** removes every island smaller than the area, connected
  or not. DRC reports pads that lose their copper this way.
- **Remove unconnected islands** removes every island that touches no pad, via
  or track of the zone's net, whatever its size.
- **Unconnected island area limit** removes only unconnected islands smaller
  than the area. Connected islands are kept whatever their size. The field is
  hidden while **Remove unconnected islands** is on, and turning that option on
  clears the limit in the same edit.

Areas are shown in mm². Fill inspection lists every removed island with its
reason (`minimum_area`, `unconnected` or `minimum_width`), area and bounds. An island removed by
either unconnected-island setting has the reason `unconnected`.

Connectivity and airwires use actual retained islands, so disconnected pieces of
one zone do not become electrically joined merely by sharing its UUID. This holds
across layers too: the fills of a multi-layer zone connect through vias,
through-hole pads and other copper they touch, not through the shared zone. DRC uses
the same analytic material; stricter diagnostic thresholds check that material
without silently refilling it under different rules. Display triangles have no
electrical authority. An explicitly net-assigned via connects wherever its land
touches retained fill on a layer it spans.

Net classes can set the connection, thermal gap and spoke width for pads of their
nets; see [class thermal settings](../formats/net-classes.md#class-thermal-settings).
For each setting a pad's own override wins, then its footprint's, then the classes
bound to the zone's net, then the zone's own setting. When classes disagree on a
setting, the zone's own setting applies. Class thermal settings never change a
zone's outline or clearance. Zone **Properties** lists, below the zone's fields, each
setting a class supplies or contests and the class names, and shows the minimum-width
warning when a class spoke width causes it. Required and prohibited pour policy is
tracked in [#304](https://github.com/tangency-labs/pcbcraft/issues/304).

Walkaround and track shove check authored copper and mechanical openings. After
a route commits, fill is recomputed for the new tracks and any displaced copper.
A shove or drag keeps a via that touches retained fill of its own net in place;
see [route planning on filled copper](route-planning.md#filled-copper).
Repeated pad clearance profiles and unchanged thermal neighborhoods can reuse
their analytic cuts. A neighborhood includes every interacting pad and the
foreign copper that can affect its spokes. The fill still checks the resulting
plane's islands and connectivity before publishing it for the new board.
During the preview, the existing pour still describes the board before the edit.
A non-plated hole gets clearance on every copper layer. Circular tracks
participate in zone clearance and connectivity on their copper layer. Active
teardrops still make fill unavailable.

Fill uses the layer's copper envelopes to select nearby clearance shapes. It
checks each thermal spoke against the local cutouts it can reach. After clipping
the zone boundary, enclosed clearance groups can be assembled as analytic holes
and retained copper islands. Groups with separated source contours stay independent
when their aggregate bounds overlap. The fill subtracts boundary cuts separately
and assigns the enclosed holes to the material faces left by that cut. It uses a
local SolidCore Boolean for nested shapes within one group. An expanded higher-priority
zone can absorb an enclosed clearance cut when it covers the cut's full envelope.
Any cut that may extend beyond the expanded material still goes through the
normal Boolean path. A fill that exceeds
the applicable geometry budget reports unavailable material. The pad count alone
does not determine that budget. A failed fill names the zone and says what the
geometry kernel refused: a result with more boundary segments than one profile
may hold, or a boundary loop that does not close, with the gap's size in
nanometres and its position in millimetres. A combined clearance cut that leaves such a gap is
retried one cut at a time before the fill is reported unavailable. When clearance
boundaries touch or nearly touch, for example a via's clearance exactly tangent to a
pad's, and the kernel cannot relate them, the fill retries with every clearance cut
grown by 20 nm, then by 100 nm. The retried fill keeps at least the requested
clearance and lies at most 100 nm further from the copper. Retrying stops at the
first attempt that succeeds. The fill is reported unavailable when both retries
fail, when the kernel refuses to grow a cut, or when a retry fails with a
different error; that error is reported with the original refusal.

Native calculation uses the bounded snapshot worker pool. Independent work
on equal-priority zones, clearance expansions and thermal spokes can run
concurrently in a shared pool of up to 32 workers, limited by the logical CPUs
available to the process. The engine collects results in fill order before
processing lower priorities. If the pool is unavailable, it runs the same
operations sequentially.

Browser fill and analytic zone checking use disposable same-build Web Workers,
with cancellation, a 30-second timeout and no foreground geometry fallback.
Worker failure leaves fill unavailable until another edit or explicit refill.
These bounds do not promise a maximum duration for an individual native kernel
operation.

## Fabrication output

**Manufacture › Fabrication › Output Setup** and `pcb.export_fabrication` write the
current fill, the same material DRC checks, into the copper Gerber file of each
layer the zone is on. Export never pours copper itself in an edit session: while the fill for the
current board is still being calculated it is refused with a message naming
**Pour copper**. A `--read-only` MCP session, which cannot pour copper, has
`pcb.export_fabrication` pour a fill that has not been calculated in memory
first, like `pcb.check_design`, without changing the revision, Undo history or
project files. Both refuse after **Remove pours**, when the
fill failed, or when a zone has no fill because its net is not active. A zone whose fill completed
without keeping any island, for example because **Remove unconnected islands**
removed them all, writes no copper and does not block the export.

Fill, DRC, and fabrication group closed Board Outline drawings whose boundaries
meet and apply even-odd nesting to those components. An enclosed cutout
excludes copper, and a closed outline inside a cutout adds board material
again. Fill applies the board edge clearance around each cutout. Fabrication
also checks the current fill against the cutouts before writing files.

Each filled island is one dark region (`G36`/`G37`) tagged `.AperFunction,Conductor`
and carrying its zone's net as `.N`, the same name its pads carry. Every outer
boundary and hole of the island is one contour; holes join their outer boundary by
cut-ins, pairs of coincident segments, as the Gerber specification requires
(§4.10), so no clear polarity is written. Cut-ins are horizontal; when one would
meet a circular edge tangentially, which the specification forbids, or would leave
an arc piece that cannot be written within tolerance, all cut-ins of that contour
turn to another direction. When no direction suits every hole, the cut-ins that would be
refused start up to 0.256 mm beside their hole's corner instead. Circular boundary pieces stay
circular arcs (`G75` with `G02`/`G03`), split at quarter turns. Every vertex and arc
centre is rounded once to the file's 1 nm resolution, so lines and the arcs that
stay arcs lie within about 2 nm of the fill. Arcs whose end points are less than
about 2.4 µm apart are written as lines, so the processing tolerance of the Gerber
specification (±0.5 µm per coordinate, §4.14.2) cannot turn one into a nearly full
circle. Such an arc that bulges into copper becomes its chord; one that bulges into
a clearance becomes two lines through the point where its end tangents meet, so the
written copper never enters the clearance. These lines may lie further from the
fill, up to the 100 nm limit below.
Export never changes the fill: a zone that cannot be written within 100 nm of it,
such as a tiny clearance circle that would become a square, or whose edges come
within about 2.4 µm of each other without meeting, such as a copper strip that
narrow between two clearances or a notch whose sides are joined by a short floor,
is refused. A boundary that touches itself after rounding is also refused. The
refusal names the zone's UUID, net and layer, the rule that failed and a board
location in millimetres (board coordinates, Y down): the offending feature when
the check finds one, otherwise the middle of the island's bounds, which need not
lie on the problem.
DRC checks Gerber conversion for every retained island in the placement
origin's frame and reports refusals as `zone_fabrication` findings. An export
setup that specifies a different origin can shift rounding at half-nanometre
ties. While the zone's **Minimum copper width** is 0, both the refusal and the finding
suggest setting it, which removes such strips and corners from the fill.
Changing the zone or moving nearby copper can remove them too. Processing may move
each coordinate by 0.5 µm and must still leave 1 µm between edges that do not
meet (§4.14.2); a coordinate moved by 0.5 µm on both axes travels up to 0.71 µm,
so two edges need 1 + 2 × 0.71 = 2.41 µm. Only edges that share an end point,
a cut-in and the edge it lands on, and edges of one boundary joined by less
than 2.41 µm of that boundary that turns by at most a right angle are exempt. The
drill files and boards without zones are unchanged. The Manufacturing review draws
pour regions; it flattens arcs to within 1 µm for display only.

## Shared commands

`pcb.add_zone` takes `points`, exactly one of `layer` (one copper layer UUID) or
`layers` (a list of 1–64 distinct copper layer UUIDs), and either a registered `net` UUID
or a structured `target`. A target uses the same scoped persistent/derived address as
net-class assignments: a derived target is `{"kind":"derived","anchor":...}`,
using an exact anchor from net-registry inspection. Promotion and zone creation
publish together. Names shown in the picker do not identify a net. The result
names the new zone as `zone_id`.

`pcb.set_zone` takes `zone` and any changed `layer` or `layers`, `points`,
`net`/`target`, or `options`. `layer` or `layers` replaces the zone's whole layer
set; giving neither keeps the current layers. The published parameter schemas
state these selectors: a top-level `oneOf` on `pcb.add_zone` and a `not` on
`pcb.set_zone`. Adding them raised the command API version to 3; see
[command API version 3](../automation/command-api.md#version-3). Giving both
`layer` and `layers`, an empty or repeated list, or a layer
that is not copper on the addressed board is refused. The order of `layers`
does not matter; the zone stores them in ascending UUID order, so the same set
is a no-op. Project and region inspection report each zone's `layers` list; a
one-layer zone also keeps its `layer` field for existing clients, and a zone on
several layers has no `layer` field. Project inspection also reports each zone's
`effective_thermal`: the `connection`, `thermal_gap_nm` and `spoke_width_nm` pads
without their own override receive, `sources` naming each one's origin (`zone`,
`class` with the agreeing `classes`, or `class_conflict` with the disagreeing ones),
and, when a class bound to the zone's net has thermal settings, the class `resolution`. `options` replaces the complete settings object; omitting it retains
the current settings. `pcb.delete_zones` takes a nonempty list of distinct existing
UUIDs in `zones`. All three take `expected_revision` and an optional explicit
`board` target, and run through the same GUI, live and headless MCP transaction
path. Unknown/foreign targets, malformed geometry and stale requests leave the
snapshot and history unchanged.

Four more commands change whole outlines, with the same `expected_revision` and
optional `board`:

| Command | Parameters |
| --- | --- |
| `pcb.split_zone` | `zone`, and either `line` (2–64 points) or `by_layer: true` |
| `pcb.subtract_from_zone` | `zone` and `points`, the corners of the shape to remove |
| `pcb.copy_zone` | `zone` and `layers`, the copper layers to add a copy on |
| `pcb.merge_zones` | `zones`, and `keep` when their settings differ |

Each reply has `zones` with the `changed`, `created` and `removed` zone UUIDs.
`keep` names the merged zone whose identity and settings stay; without it the
first zone in the list is kept, and zones with different settings are refused
with the names of those settings. A line or shape that does not divide or
overlap the zone, or a shape that covers all of it, is also refused.

Options contain `priority`, optional `clearance_nm`, `thermal_gap_nm`,
`spoke_width_nm`, `connection` (`thermal`, `solid`, `none`),
`min_island_area_nm2`, optional `remove_unconnected_islands` and optional
`min_unconnected_island_area_nm2` (0 to 10^18 nm², 0 meaning off) and optional
`min_width_nm` (0, or 10000–10000000 nm) and optional `hatch` (`line_width_nm` and `gap_nm`,
each 10000–10000000 nm, and optional `angle_mdeg`, 0 to 89999). The commands refuse a nonzero
`min_unconnected_island_area_nm2` together with
`remove_unconnected_islands: true`. Omitted options on creation use priority 0,
inherited clearance, 0.3 mm gap/spoke width, thermal connections, zero minimum
area, no unconnected island removal and a 0.15 mm minimum width. An options object without
`min_width_nm` means 0.
An omitted `clearance_nm` within a replacement options object restores inherited
clearance. Explicit stored null is not an alternate encoding.

`pcb.unfill_zones` removes derived copper until the next explicit pour, without
deleting zone records. `pcb.refill_zones` accepts an optional explicit `board` and replaces only derived
fill. Headless execution completes synchronously; the live editor schedules work
and returns its pending state. `pcb.inspect_zone_fill` reports pending, ready, unfilled or
unavailable without starting work; it is a query, so a read-only
[headless session](../automation/headless-mcp.md) can run it. A ready result lists, for each zone
and each of its layers, `id`, `net`, `layer`, `priority`, its
retained island count (`islands`), `dropped` count, `coverage_percent` (exact filled area
divided by the on-board outline area, clamped to 0–100), `stitching_vias` (distinct net-filtered
vias whose copper annulus touches a retained island) and `removed` islands (`reason`,
`area_nm2`, `bounds_nm` as minimum x, minimum y, maximum x, maximum y). A zone
whose settings, with class thermal settings applied, are valid but probably unintended also lists `warnings`, each with
a stable `reason` and a `message`; the list is omitted when empty. Neither command dirties native files or adds
a document undo entry.

In PCB Layout, **View → Panels → Pours** opens the read-only **Pour Inspector** panel displaying a
board overview above a table of each copper pour's net, layer, priority, pieces, coverage
percentage and stitching via count from the same fill summary. The overview shows the board
outline and pours across all copper layers. It outlines the selected pour in its layer color and
marks the visible canvas region with a dashed rectangle when zoomed in. Filled copper appears
when available and within the overview's mesh budget. Large pours that exceed the budget still
show their outlines. Click a row or use Up or Down to
highlight a pour on the canvas and in the overview without panning. Click the overview to center
the canvas on that pour at the current zoom. If its layer is hidden, only the highlighted pour is
temporarily shown. Stepping to another pour or closing the inspector clears that preview without
changing layer visibility or the board.

The Pour Inspector has its own panel, so Properties stays visible while it is open. It docks on
the right above Selection filters by default, and can dock left or float. Drag its edge to
make it wider, or float it and drag its edges to resize it; the overview grows with the panel.

### Reviewing disconnected islands

Below the whole-pour table, the Pour Inspector shows counts and an expandable read-only
**Island review** built from the exact current-fill connectivity classification used to mark
retained copper on the 2D canvas. It never recalculates connectivity from zone outlines,
direct contact counts or mesh proximity.

- **Classification & contacts**: Lists **Floating**, **Split**, **Unanchored** and **Unknown**
  retained patches with their net, copper layer, pour label, status, plain-English reason,
  area in mm², a verified coordinate strictly on retained copper (never the center of a cutout
  or void, disclosing **location unavailable** and omitting the point marker if no verified
  interior point exists), and direct versus indirect pad/via contact counts. Retained patches that reach the
  net's reference group indirectly through tracks, arcs or overlapping copper are distinguished
  from genuinely isolated material and are not flagged.
- **Deterministic order, incomplete fills & virtualization**: Rows are ordered deterministically by copper stack
  layer, pour priority and UUID, and island position, and rendered through a virtualized scroll
  area so long lists remain bounded. When a completed fill skips one or more zones (for example
  because a zone's net is unavailable or ambiguous), both the Pour Inspector and DRC supplemental
  section report an incomplete fill rather than claiming zero islands while still listing valid
  flagged patches. Each island target is bound to its exact fill result;
  pending, failed, stale, canceled or removed fills, same-revision refills, edits, undo, redo
  and board switches invalidate prior targets rather than jumping to stale geometry or implying
  zero problems.
- **Framing, stepping & keyboard behavior**: Click or keyboard-activate any island row, or use
  **Previous** / **Next** (or Up/Down while an island review control has focus), to step once
  through every affected patch in either direction before wrapping. Whole-pour Up/Down stepping
  stays unchanged when stepping the pour table. Activation switches the active copper layer and
  frames and highlights just that single patch—including in mirrored **Bottom view** and narrow
  viewports (where a deferred frame queues with a clear cue until panels clear)—without editing
  the board, changing selection or unhiding hidden layers (a hidden-layer cue is shown instead).
  Keys are never intercepted while another field, popup or canvas tool owns input, leaving you
  free to place stitching vias manually.
- **Optional DRC card warnings**: Inside the **DRC** card, **Pour island warnings (supplemental)**
  is off by default. Opting in shows the current count and the same review list alongside a DRC
  check only when the board, revision and fill authority match. The section is clearly labeled
  as supplemental review, not a native DRC violation, and leaves the DRC report schema, native
  counts, pass status, filters, cursors, waivers, ordinary finding shortcuts and ratsnest
  unchanged.

#### Walkthrough: review disconnected islands from DRC and Pour Inspector

1. **Fill the board.** Start with a zone that retains disconnected copper, such as the
   [split pour](#reading-the-2d-copper-warnings). Choose **Layout → Board → Pour copper**
   and wait for the fill to finish.
2. **Find the warnings.** Choose **Analyze → Checks → DRC**. In the DRC card, turn on
   **Pour island warnings (supplemental)**. Look for the warning count above the list.
   These are not DRC violations. If the card says the fill no longer matches the check,
   run DRC again after the fill finishes.
3. **Select a patch.** Click a warning or focus it and press **Enter**. The Pour Inspector
   opens, expands **Island review** and focuses that patch. To start without DRC, choose
   **View → Panels → Pours**, expand **Island review** and select a row.
4. **Compare the patch with the board.** Below the list, check the net, layer, pour, status
   and reason. Compare the displayed area in mm² and the pad and via contacts with the
   highlighted patch. The area is rounded; very small patches can show **< 0.01 mm²**.
   The marker points to retained copper, not the center of a cutout. If the details say
   **Copper point: unavailable**, there is no point marker.
5. **Step through the remaining patches.** Use **Previous** or **Next**. The active layer
   follows the patch. A hidden layer stays hidden; look for the layer cue. If the view is too
   narrow to frame the patch, close a panel or widen the window. Reviewing a patch makes no
   edits. If you add a stitching via yourself, refill and run DRC again to check the result.

For the [PCBcraft walkthrough captures in PR #2252](https://github.com/tangency-labs/pcbcraft/pull/2252),
we use an unsaved copy of **Sensor node** with unconnected island removal off. The example
pour is a 6 × 4 mm rectangle with a 3 × 2 mm cutout, away from pads and vias on both layers.
Look for two **Floating** warnings. The first patch has **18.00 mm²** of copper, not the
24 mm² of its outer rectangle. **Next** takes you to the same shape on the other layer.

![Layout illustration: Pour Inspector in wide and narrow windows](island-review-layouts.svg)

### Fill geometry

Pass `geometry: true` to `pcb.inspect_zone_fill` to read where the copper is.
Without it the reply is unchanged. A ready result then also carries a
`geometry` object, built from the same fill the counts describe; pending,
unfilled and unavailable results carry none. The inspection still never starts
a pour and leaves the revision, files and undo unchanged.

`geometry.zones` lists each zone with returned copper as `id`, `net`, `layer`
and `islands`. A zone on several layers has one entry per layer, each with that
layer's copper. Each island gives `index` (its position among the zone's retained
islands), `bounds_nm`, `outer` (one loop) and `holes` (a list of loops). A loop
is a list of pieces in board nanometres; each starts where the previous one
ends, and the last closes on the first. A straight piece is `{start_nm}`; an
arc is `{start_nm, center_nm, radius_nm, sweep_rad}`. The fill stores circular
edges as exact arcs, so they are returned as arcs, not flattened into points.
A positive sweep turns from +x toward +y. Outer loops turn the same way as a
positive sweep and holes the opposite way. Coordinates are the fill's own
values and need not be whole nanometres.

These options apply only with `geometry: true`; without it they are refused:

- `zones`: 1–256 zone UUIDs. A UUID that is not a zone on the addressed board
  is refused. The counts still list every zone.
- `region`: `{min_x_nm, min_y_nm, max_x_nm, max_y_nm}`. Only islands whose
  bounds touch the box, edges included, are returned. Islands are returned
  whole, not clipped.
- `max_points`: the most vertices to return, from 1 to 65,536 (default 16,384).
  Each piece counts as one vertex.

Zones come in fill order (higher priority first, then UUID) and islands in
retained order. Selected islands are returned whole until the next one would
exceed `max_points`; that island and every later selected island are omitted.
`geometry` reports `max_points`, the returned `points`, `truncated` and
`omitted_islands`, so a truncated reply is the same prefix every time. Narrowing
`zones` or `region`, or raising `max_points`, often returns more, but not always:
an island inside a hole of another island of the same zone is selected only
together with it, and an island with more than 65,536 vertices never fits. Such
islands can stay unreadable through this command even at the largest budget;
`omitted_islands` counts them.

`max_points` bounds the vertices, not the whole reply: island bounds and the
status diagnostics add to it. The live editor checks the complete reply against
its 16 MiB frame limit before sending it. An inspection over the limit is refused
as `cap_exceeded` and changes nothing; lower `max_points` or narrow `zones` or
`region` and ask again. Headless MCP replies have no frame limit.

## Holes in a zone outline

Import preserves enclosed holes in a KiCad zone outline. The canvas shows their
boundaries and keeps the outline hatch on the surrounding material. Movement
translates the exterior and holes together. To set or clear holes through MCP,
pass the optional `holes` array to `pcb.add_zone` or `pcb.set_zone`. Each entry
is a polygon in board coordinates. Pass an empty array to clear existing holes.
Holes must lie strictly inside the exterior and must not cross or touch each
other or the zone edge; an edit that breaks this is refused in those terms.

## Storage and limits

Current board files use [formats 59–73, 75, 76 and 79–82](../formats/native-project-storage.md#current-board-records)
(59 by default, 60 with pad overrides, 61 with board-only footprints, 62 with filled silkscreen polygons, 63 with zone holes, 64 with copper-pour keepouts, 65 with standalone silkscreen text, 66 with local nets, 67 with windowed paste openings, 68 with via protection, 69 with a zone minimum width, 70 with a zone on several copper layers, 71 with length-matching groups, 72 with solder mask entries, 73 with an unconnected-island area limit, 75 with a zone minimum width together with a zone on several copper layers, length-matching groups or a solder mask entry, 76 with drawing arcs, 79 with a zone on several copper layers together with length-matching groups or a solder mask entry, 80 with a driving placement dimension, 81 with an unconnected-island area limit and a zone on several copper layers, or 82 with that limit and a zone minimum width or driving placement dimension).
A board with drawing arcs uses 76, which accepts every other record; otherwise,
when a board has several of these features, the format that accepts all of
them applies (82 first, then 81, 73, 80, then 75 before 79, then 72, 71, 70, 69 and the lower numbers). For
example, a board with via protection and drawing arcs uses 76, because 68
rejects drawing arcs. A one-layer zone stores
`layer`; a zone on several layers stores `layers` instead, so projects whose
zones each have one layer save with unchanged bytes. Releases that predate
format 70 refuse such a board as newer.
Each zone is one JSON line in UUID order and contains only authored intent,
including whether to remove unconnected islands. Older boards load with that
option off. A board with an unconnected-island area limit on any zone saves as
format 73, or format 81 when the board also has a zone on several copper layers.
A board with an unconnected-island area limit and either a zone minimum width
or a driving placement dimension saves as format 82. A board with drawing arcs
keeps format 85, which accepts the limit too. A board with
[via stitch groups](stitch-groups.md) saves as format 86, which carries each of
these zone records. Each field is omitted when
its option is off, so other boards keep their format and bytes.
Removing the final zone omits the array. Historical format 20 requires a
nonempty `zones` array. Folder and archive codecs, recovery, and Undo/Redo
use the authored records. Fill and preview are derived in memory.

A board allows 256 zones, 1,024 zone layers in total (each zone counts once per
layer) and 8,192 total vertices, with 3–256 distinct bounded
vertices per zone. Closure is implicit, the outline and each hole must enclose
at least 1 µm², and edges must not self-intersect or touch. The 1 µm² minimum applies to
outlines and holes an edit adds or changes: a board saved with smaller ones opens
unchanged, so they can be corrected or deleted. KiCad import fills in a smaller hole,
with a note in the report, and keeps the zone or keepout around it. Priority is 0–1000.
Clearance overrides, thermal gaps
and spoke widths are 10 µm–10 mm, and both island area limits are 0–1 m². Layer UUIDs
must name copper on the owning board, up to 64 per zone, and net UUIDs must exist in its registry.
Zone clipboard copying and duplication remain outside this slice; a selection
containing zones is refused as a whole rather than copying or cutting a subset.
