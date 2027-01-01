# Choose test points

**Manufacture → Fabrication → Test Points** in PCB Layout marks existing pads and vias
as test points, so that each net can be probed. It never adds or moves copper. Agents use
`pcb.choose_test_points`. To mark or clear a single
pad or via, use [Properties or the context menu](#mark-a-single-pad-or-via), or
[`pcb.set_test_point`](../automation/board-commands.md#test-point-marks).

## In the editor

Say whether the assembled or the bare board is tested and from which side, and enter the
limits. The fields start with common values for spring probes; take the real ones from your
test house. If parts were selected, **Nets** offers only their nets.

The form shows how many points it would mark and rings them on the canvas with dashes. Points
that are already marked for the same test have a solid ring; marks for the other test are hidden
while the form is open. **Marked nets** counts the kept and the new points of each net, and the
list below it shows each net that stays short with the reasons. **Mark Test Points** marks them in
one undo step. If the form says that nets stay short, try the other side next: points that are
already marked count.
The controls have live MCP targets (`test_points:VIEW_ID:…`).

A request that takes [too much work](#the-report) is refused and marks nothing, and the form
shows the reason and only the next steps that can help. The engine resolves the nets, so on a
board with one connected net **All with two or more pads** is a request for one net.

- **Fewer nets**, when the request covers several. The form has no list of nets: set **Nets** to
  the nets of the selected parts when those are some of the nets of the request and not all
  of them, or cancel, select parts that reach fewer nets and open the form again. If no selection is small enough, name the nets
  in `pcb.choose_test_points` over MCP.
- **Fewer points**, when choosing the points ran out of work after the first pick round, and
  **Points per net** is above 1: lower it. Every request needs that first round, which looks
  for the first point of each net.
- **By hand**, always: set **Test point** in
  [Properties](#mark-a-single-pad-or-via) on single pads and vias. It has the test and the side
  the form asked for. **Mark as Test Point** in the context menu does not: it marks for the
  assembled board only.

## See the marked points

Each marked pad and via has a ring in every PCB Layout view. A ring shows while the outer copper
layer of a marked side is visible, so hiding the top copper hides the marks on the top. Rings do
not tell assembled-board marks from bare-board marks; Properties does.

**View → Display → Show test points** turns the rings on or off in the focused view. The choice
is kept with the view's other display settings and in [view presets](view-presets.md), and never
enters the project or undo. Live MCP sets it with `view.set_test_point_visibility` (`view`,
`visible`), and `inspect_editor` reports `board.test_points_visible`.

## Mark a single pad or via

Right-click a pad or via and choose **Mark as Test Point**. It is marked for testing the
assembled board, on a side where the solder mask leaves its copper open. If both sides are open,
the side of the active layer is used, or the bottom. If the solder mask covers both, as on a tented
via, the mark still goes on a side with copper, and Properties says that it has no open copper.
**Remove Test Point** clears the mark; a
pad or via marked for both tests has one Remove row for each.
The context menu never marks for the bare board: use Properties for that.

To choose the test and the side, select one via, or one pad with the **Pads** selection filter
on. **Test point** in Properties then has a side for **Assembled board** and for **Bare board**.
It offers the sides where the pad or via has copper. Properties says so when a marked side has
no open copper, because a probe cannot reach it there and the form does not count it.

Each change is one undo step and also works on locked parts and vias. Later runs of the form
keep marks set by hand. A mark you remove can be chosen again by a later run.

The live targets are `canvas_menu:VIEW_ID:board:test_point:mark` and `…:remove`
(`…:remove_assembly` and `…:remove_fabrication` with both marks), and in Properties
`test_point:VIEW_ID:FOOTPRINT_ID:PAD:PURPOSE` or `test_point:VIEW_ID:VIA_ID:PURPOSE`, with the
choices `:none`, `:top`, `:bottom` and `:both`.

## The command

```json
{"purpose":"assembly","side":"bottom","spacing_nm":1900000,"land_nm":800000,
 "part_clearance_nm":500000,"edge_clearance_nm":3000000,"expected_revision":42,"dry_run":true}
```

Take the distances from your test house. With `dry_run: true` you get the report
without an edit; run it again without `dry_run` to mark all points in one undo
step.

## What can be chosen

A pad or via is chosen only if all of this holds on the probed `side`:

- It has copper there that the solder mask leaves open. A tented via does not
  count; see [via protection](via-protection.md).
- A circle of diameter `land_nm` round its center fits on the open copper. The
  drilled hole is not subtracted.
- For `assembly`, no part on that side covers it or is closer than
  `part_clearance_nm`, measured from the edge of the copper to the courtyard. A
  part without a courtyard counts by one rectangle round all its pads, so a
  point in the gap between two distant pads of that part is near it too. Pads
  of a part on the probed side are never used, unless the part is a single pad,
  such as a test pad.
  `fabrication` tests the bare board, so parts are ignored.
- The copper is inside the board outline and at least `edge_clearance_nm` from it.
  This is not checked while the board has no closed outline, so draw one first.
  The exception is a footprint with outline paths or a cutout that cannot be
  combined with the board outline, either because the result is not valid or
  because the board outline has arcs: then otherwise eligible pads and vias are
  refused as `near_edge`.
- Its center is at least `spacing_nm` from every other test point of the same
  purpose on that side, including points on nets outside the request.
- Its pad number is used once in the footprint, because a mark names the number.

Test pads are preferred, then through-hole pads, vias and surface pads. Larger
lands come first within each kind.

## Which nets

By default every net with two or more pads gets one point. `nets` limits the
choice to the named nets, and `per_net` asks for more points on each. Points that
are already marked stay marked. Only marks of the requested `purpose` count. Such a mark
counts, on either side, when the solder mask leaves copper open on a side it
covers; a pad whose mask opening is moved off its copper does not count. On a
via tented on one side, only a mark that covers the open side counts. To use both
sides, run the command for one side and then for the other: the second run only
fills the nets that the first one left short.

## The report

`test_points` in the reply contains:

| Field | Meaning |
| --- | --- |
| `nets`, `per_net` | Nets covered and points wanted on each |
| `kept` | Marks of the requested purpose that were already there and count: the solder mask leaves copper open on a side they cover |
| `added` | For each new point: the `net`, the `target` as `pcb.set_test_point` takes it, its center `at` and the diameter `land_nm` of its open copper |
| `marked` | For each net with points: the `net`, its `kept` marks and the number of points `added` |
| `short` | Each net that has fewer points than wanted, with how many it `has` and `refused`: how many of its pads and vias failed, by `reason` |

The reasons are `covered` (solder mask, or no copper on that side),
`shared_number`, `land_too_small`, `under_own_part`, `near_part`, `near_edge` and
`near_test_point`. Each pad or via is counted once, under the first one that
applies. A net with no refusals has no more pads or vias to offer.

Nets with few choices are served first, and a chosen point moves to another pad
or via of its net if that makes room for a net that would otherwise get none.
The result is not guaranteed to be the largest possible set. Running the same
request again adds nothing.

A request whose report would be longer than 8 MiB is refused and marks nothing; name
fewer nets in `nets`.

The work of a request grows with the pads and vias of its nets times the points
it chooses. The command counts each comparison of a pad or via with a part, a
mark or a chosen point while it surveys the board and picks. A closed board
outline is measured edge by edge for each pad or via that no part refuses, and
each edge counts as 50 comparisons, so an outline drawn with many short
segments takes much more work than one drawn with a few lines and arcs. A
request that needs more than 30 million comparisons is refused with
`cap_exceeded` at that moment and marks nothing. The message says which step
ran out:

- **The survey of several nets.** Name fewer nets in `nets`. Fewer points with
  `per_net` do not help, because the survey does not depend on it.
- **The survey of one net.** The automatic choice is not available for that net
  under the current limits, and neither `nets` nor `per_net` can make the request
  smaller. Its pads and vias can still be
  [marked one at a time](#mark-a-single-pad-or-via): `pcb.set_test_point` with the
  `purpose` and `sides` of the request, or **Test point** in Properties.
- **The pick.** Name fewer nets in `nets` when the request covers more than one.
  Ask for fewer points with `per_net` only when it is above 1 and the pick ran out
  after its first round: every request needs that round, which looks for the first
  point of each net. The
  first point of one net cannot be made smaller: the automatic choice is not
  available for that net, and its pads and vias can still be marked one at a time.

Like other `pcb.*` edits, the command is refused on boards with stored circular
tracks or via teardrops.
