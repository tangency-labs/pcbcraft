# Length tuning

`pcb.tune_track_length` lengthens one net by replacing one straight track segment with a
meander: rectangular bumps with 45° corners. It is the first single-ended tuning slice of
[#85](https://github.com/tangency-labs/pcbcraft/issues/85). Differential-pair and skew tuning
are not part of it. The edit goes through
[`pcb.replace_track_path`](../automation/headless-mcp.md), so it is one undo step, with the
same short, lock, contact and rule-area checks. It works headless and in the live editor and
keeps its report with `inspect: false`. In the live editor it is a prepared copper edit:
planning, the clearance checks and the replacement run on the background worker, so the
window keeps responding, and a request that expires or is cancelled before its result is
published changes nothing. There is no PCB Layout tool for it yet.

## Request

```json
{"command": "pcb.tune_track_length", "params": {
  "expected_revision": 42,
  "track": "<track uuid>",
  "target_length_nm": 46200000,
  "target": {"kind": "persistent", "project": "<project uuid>", "scope": {"kind": "board", "id": "<board uuid>"}, "net": "<net uuid>"},
  "from": {"footprint": "footprint-2", "pad": "1"},
  "to": {"footprint": "footprint-7", "pad": "3"},
  "amplitude_max_nm": 850000,
  "side": "right"}}
```

- `track` is one straight segment, not locked, on a board without arc tracks.
- Give exactly one of:
  - `add_length_nm`: the centerline length to add;
  - `target_length_nm` with a net `target`: the routed length to reach, measured as
    [`pcb.measure_routes`](route-length.md) measures it. With `from` and `to` pads, the
    target is the routed path between them; without them, the net's total routed length.
    The track must be routed copper of that net and, for a path, lie on the path with other
    copper joining it only at its two ends, so that the whole segment is on the path. A path that
    is `ambiguous`, `not_connected` or `unsupported`, or a target at or below the current
    length, is refused. Via barrels are not counted.
  - `group` with `member`: tune one member of a
    [length-matching group](../formats/matching-groups.md) to the group's target. See
    [Tuning to a matching group](#tuning-to-a-matching-group).
- `amplitude_max_nm` (required) and `amplitude_min_nm` bound the bump height, from the
  segment's centerline to the bump top's centerline.
- `layout` is `spread` (default) or `packed`; see [Geometry](#geometry).
- `spacing_nm` is the edge-to-edge gap between parallel parts of the meander. Omitted, it is
  the larger of the clearance the rules require between the track's net and itself and three
  track widths. Legs only one clearance apart couple to each other, so a signal partly
  crosses between them and the meander adds less delay than its length suggests. Three widths
  is a common rule of thumb against that, not a guarantee; check critical nets with a field
  solver or simulation. An explicit `spacing_nm` always wins.
- `chamfer_nm` is the length of each 45° corner cut along the two legs it joins, from 1 nm to
  half of width plus spacing. Omitted, it is half.
- `side` is `left` (default), `right`, or `both` (alternating, starting left). Left and
  right are as seen looking along the segment from its start point to its end point on
  screen, board from the top, with y growing down. For example, a segment from (0, 0) to
  (10 mm, 0) runs left to right across the screen, so `left` bumps rise toward negative y
  (above the line) and `right` bumps toward positive y. A segment from (0, 0) to (0, 10 mm)
  runs down the screen, so `left` is toward positive x. Reversing a segment's start and end
  swaps the sides; the reply's `segment` gives both points.
- `from_nm` and `to_nm` are distances along the segment, measured from its start point, that
  every bump must lie between, for example to keep a meander away from a crowded stretch.
  Omitted, they are 0 and the segment's length. They need `0 <= from_nm < to_nm <=` the
  segment's length. The straight lead-in of one pitch at each end of the segment still
  applies, so bumps use from the larger of `from_nm` and one pitch to the smaller of `to_nm`
  and the length less one pitch.
- `dry_run` plans, checks and reports without editing.

## Tuning to a matching group

```json
{"command": "pcb.tune_track_length", "params": {
  "expected_revision": 42,
  "track": "<track uuid>",
  "group": "<matching group uuid>",
  "member": {"kind": "path", "from": {"footprint": "footprint-2", "pad": "1"}, "to": {"footprint": "footprint-7", "pad": "3"}},
  "amplitude_max_nm": 850000}}
```

`group` is the group's UUID, never its name. `member` is one of its stored members, written as
`matching_groups.inspect` shows it: `{"kind": "net", "net": <uuid>}` or a `path` with its two
pads. The group is evaluated exactly as
[`pcb.matching_group_report`](../formats/matching-groups.md#evaluating-groups) evaluates it,
so the target is the longest member for an `absolute` tolerance and the reference for
`relative_to_reference`. The length added is the target less the member's current length:
for a net, its routed path between its two pads; for a path, the whole path through its series
parts. The track must lie on that measured path, on any of a path's segments. Afterwards the
report measures the member at the target, within the tuner's error.

It is refused, with the board unchanged, when one of these holds. After the command's
parameter checks (so `amplitude_max_nm` is still required), they are checked in this order and
before the meander is planned, so the first refusal names the most basic problem:

- `add_length_nm`, `target_length_nm`, `target`, `from` or `to` is given as well, or `group`
  without `member`;
- the group UUID is unknown, or `member` is not one of its members;
- the member is not `measured`; the refusal gives its status and reasons;
- the track is not on the member's measured path, or other copper meets it partway along,
  so that the path may use only part of it;
- the group has no target: its reference is not measured, or an `absolute` group has an
  unmeasured member, so its longest member is not known;
- the member is already within the group's tolerance of the target: nothing needs to change;
- the member is longer than the target by more than the tolerance. A meander only adds length,
  so shorten that member or tune the others;
- the track is also on a longer member that decides the target, as when a path runs through a net
  of the same group. Both would grow by the same amount, so tune a track that only this member
  uses.

## Geometry

Each bump rises perpendicular to the segment, runs across its top and returns to the line.
With amplitude `A` and corner cut `c`, one bump adds `2A − 4c(2 − √2)`: two legs of `A`, less
what four 45° cuts save over square corners. Neighbouring legs are one pitch plus two corner
cuts apart, centerline to centerline, where the pitch is the width plus the spacing. The
amplitude is at least one pitch plus one corner cut. Together these keep every part of the
meander at least the spacing, edge to edge, from any part more than two segments away along
it. At least one pitch of straight track stays at each end of the segment, and every bump lies
within `from_nm` to `to_nm` when they are given.

With `layout: "spread"` (the default) the command uses the most equal bumps the segment
(or range) holds whose amplitude still reaches the minimum. That is the lowest amplitude that reaches
the length, so the meander takes less area and stays further from neighbouring signals.
`amplitude_max_nm` is then only a cap. The bumps are spaced with equal gaps along the
segment or range, with half a gap beyond the lead-in or range limit at each end. When that
equal gap would be less than one pitch, the bumps are placed as in the packed layout instead:
one pitch apart, centred in the segment or range, so the gaps at the ends differ from the gap
between bumps. Bumps are never closer together than in the packed layout. With `layout: "packed"` it uses the fewest bumps that reach the length
within `amplitude_max_nm` and packs them at the minimum gap in the middle of the segment or range.
Heights are whole nanometres and differ by at most 1 nm, so on a horizontal or vertical
segment the added length is within 1 nm of the request. At other angles each vertex is
rounded to the nanometre grid; the result stays well within 1 µm. A path holds at most 256
points, so at most 31 bumps.

## Refusals

Each refusal names the limit or object and leaves the board, revision and history unchanged:

- the segment, or the `from_nm` to `to_nm` range within it, is too short for one bump with
  its straight ends, or the range is negative, empty, inverted or past the segment's end;
- the addition needs more bumps than the segment holds at `amplitude_max_nm`, is smaller than
  one bump of the minimum amplitude adds, or falls between two bump counts when the amplitude
  range is narrow;
- `amplitude_min_nm` is below the floor above, or the range is inverted;
- a bump would come within the pair clearance of another net's copper, within `spacing_nm` of
  same-net copper the segment did not already touch. The refusal names the object by kind and
  net, such as `track <uuid> (net SDA)`, `via <uuid> (no net)` or `pad 3 of U2 (net GND)`; a
  non-plated opening is named without a net, as `opening <name>`. It
  gives the real edge-to-edge gap and the required clearance or spacing in nanometres, or says
  the bump would overlap it;
- a bump would reach into a pad or via the segment already joins, such as its end pad. The
  route would join the bump there and bypass part of the meander, so the length would not
  grow as planned. The refusal names the pad or via;
- a bump would touch a track the segment already joins away from that joint, such as a spur
  or arc leaving the segment's end that a bump crosses farther along; an arc's contacts are
  measured on the arc. The contact would add a
  second route between the two junctions. A contact within one track width of the joint is
  the same junction and is allowed. The refusal names the track;
- a bump would leave the board or come within the edge clearance of the board outline. This
  refusal gives only the required edge clearance in nanometres;
- any check of [`pcb.replace_track_path`](../automation/headless-mcp.md) fails.

Only the bumps are checked against other copper. Zone fills are not obstacles: in the editor a
zone with a pour refills around the new path, and the design check covers the result. A
headless tuning edit leaves the fill pending, and fabrication export refuses a pending fill,
so run `pcb.refill_zones` before exporting. Zones whose pours
were removed with **Remove pours** stay unfilled through the tuning and later design checks
until **Pour copper** runs again. The straight parts lie on the original
segment, so a clearance problem the board already had there is left to the design check.

## Report

The reply carries `revision` and `tune_track_length`:

- `track`, `side`, `dry_run`, and `segment` with the tuned segment's `start` and `end`;
- `layout`, `bumps`, `amplitude_nm` (`min`, `max`), `pitch_nm` (leg to leg within a bump),
  `chamfer_nm`, `spacing_nm` and `spacing_from` (`clearance_rule`, `three_widths` or
  `spacing_nm`);
- `segment_length_nm`, `from_nm` and `to_nm` (the range used; defaults filled in),
  `requested_added_nm`, `added_nm` and `error_nm` (added minus
  requested);
- `length`, for a `target_length_nm` or `group` request: `scope` (`net`, `path` or
  `group_member`), `before_nm`, `target_nm`, `after_nm` and `error_nm` (after minus target);
  for a group also `matching_group` with `group`, `member`, `basis` (`longest_member` or
  `reference`) and `tolerance_nm`; otherwise `null`;
- `replace_track_path`, the nested replacement report with the `removed` and `added` IDs.

## Not yet

Rounded (arc) corners wait for curved copper in replacements; `pcb.replace_track_path`
refuses boards with arc tracks. Tuning several segments at once, differential pairs and skew,
crosstalk rules between a meander and other signals, and an interactive tool are later
slices.
