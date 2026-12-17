# Choose test points

**Manufacture → Fabrication → Test Points** in PCB Layout marks existing pads and vias
as test points, so that each net can be probed. It never adds or moves copper. Agents use
`pcb.choose_test_points`. To mark or clear a single
pad or via, use
[`pcb.set_test_point`](../automation/board-commands.md#test-point-marks).

## In the editor

Say whether the assembled or the bare board is tested and from which side, and enter the
limits. The fields start with common values for spring probes; take the real ones from your
test house. If parts were selected, **Nets** offers only their nets.

The form shows how many points it would mark, rings them on the canvas and lists each net that
stays short with the reasons. **Mark Test Points** marks them in one undo step. If the form
says that nets stay short, try the other side next: points that are already marked count.
The controls have live MCP targets (`test_points:VIEW_ID:…`).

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

Like other `pcb.*` edits, the command is refused on boards with stored circular
tracks or via teardrops.
