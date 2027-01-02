# Length tuning

`pcb.tune_track_length` lengthens one net by replacing one straight track segment with a
meander: bumps that end in half circles, or rectangular ones with 45° corners. It is the first single-ended tuning slice of
[#85](https://github.com/tangency-labs/pcbcraft/issues/85). To lengthen a differential pair,
meander both of its tracks together with [`pcb.tune_pair_length`](#differential-pairs). The
edit goes through
[`pcb.replace_track_path`](../automation/headless-mcp.md), so it is one undo step, with the
same short, lock, contact and rule-area checks. It works headless and in the live editor and
keeps its report with `inspect: false`. In the live editor it is a prepared copper edit:
planning, the clearance checks and the replacement run on the background worker, so the
window keeps responding, and a request that expires or is cancelled before its result is
published changes nothing. In PCB Layout, [Route › Tune length](#tune-length-tool) runs both
commands from the canvas.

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

- `track` is one straight segment, not locked. Arc tracks elsewhere on the board are checked as
  other copper. It is required, except when tuning a signal path member of a matching group,
  where it may be left out to tune the path's default segment (see
  [Tuning to a matching group](#tuning-to-a-matching-group)).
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
  segment's centerline to the bump top's centerline. Chamfered bumps have a least height, see
  [Geometry](#geometry). Round bumps can be as low as 10 µm.
- `at_most: true`, with `add_length_nm` only, makes the length a cap: the meander adds the most
  it can up to that length instead of being refused. Where the segment (or the `from_nm` to
  `to_nm` range) cannot hold it within `amplitude_max_nm`, that is as many bumps as fit, each
  `amplitude_max_nm` high. Where the length falls between two bump counts, it is the lower
  count at full height. The report's `requested_added_nm` is then that capped length. With a target or a group it is
  refused, since they set the length; the command's parameter schema says so too, and
  `at_most: false` is accepted with every form.
- `layout` is `spread` (default), `packed` or `fit`, which `near_nm` goes with; see [Geometry](#geometry).
- `spacing_nm` is the edge-to-edge gap between parallel parts of the meander. Omitted, it is
  the larger of the clearance the rules require between the track's net and itself and three
  track widths. Legs only one clearance apart couple to each other, so a signal partly
  crosses between them and the meander adds less delay than its length suggests. Three widths
  is a common rule of thumb against that, not a guarantee; check critical nets with a field
  solver or simulation. An explicit `spacing_nm` always wins.
- `corners` is `chamfer` (default) for rectangular bumps with 45° corners, or `round` for bumps
  that end in half circles; see [Geometry](#geometry). The canvas tool uses `round`. A board with
  saved teardrops takes no `round` bumps, and its canvas takes no tools until the teardrops are
  removed, so there only the commands tune, with `chamfer`.
- `chamfer_nm`, with `corners: "chamfer"` only, is the length of each 45° corner cut along the two legs it joins, from 1 nm to
  half of width plus spacing. Omitted, it is half.
- `bump_pitch_nm` is the distance from one bump to the next along the segment. With it the bumps
  are placed that far apart in the middle of the segment or range, in either layout. Less than the
  width and spacing allow, twice the reply's `pitch_nm`, is refused with the least that works.
  Omitted, packed bumps are that close and spread ones are spaced evenly.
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
  segment's length. The straight track kept at each end of the segment (see [Geometry](#geometry)) still
  applies, so the bumps use the part of the range that lies between those two pieces.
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
pads; a `pair` member is refused (see below). The group is evaluated exactly as
[`pcb.matching_group_report`](../formats/matching-groups.md#evaluating-groups) evaluates it,
so the target is the longest member for an `absolute` tolerance and the reference for
`relative_to_reference`. The length added is the target less the member's current length:
for a net, its routed path between its two pads; for a path, the whole path through its series
parts. The track must lie on that measured path, on any of a path's segments. Afterwards the
report measures the member at the target, within the tuner's error.

For a `path` member, `track` may be left out. The tuner then meanders the path's default
segment, the one the [group report](../formats/matching-groups.md#evaluating-groups) names in
the member's `tuning.track`: the longest straight track on the path that is not locked, that no
other member of the group uses, and that other copper joins only at its two ends. A member that
is not measured lists no route on a net it could not measure, so every track on that net counts
as used by it and is skipped; for a path whose series parts are ambiguous, such as two resistors
in parallel, that is every net on any of its possible chains. Equal lengths go to the track nearest the `from` pad. The whole
path, series parts included, is brought to the target, so the bumps go on one net while the
length counted is the path's. The reply's `track_source` is `longest_path_segment`; it is
`request` when `track` is given. Name a track to tune another segment, for example when the
default one has no room for the bumps.

```json
{"command": "pcb.tune_track_length", "params": {
  "expected_revision": 43,
  "group": "<matching group uuid>",
  "member": {"kind": "path", "from": {"footprint": "footprint-2", "pad": "1"}, "to": {"footprint": "footprint-7", "pad": "3"}},
  "amplitude_max_nm": 850000}}
```

Delay targets and package pin delays are not part of the target yet.

It is refused, with the board unchanged, when one of these holds. After the command's
parameter checks (so `amplitude_max_nm` is still required), they are checked in this order and
before the meander is planned, so the first refusal names the most basic problem:

- `add_length_nm`, `target_length_nm`, `target`, `from` or `to` is given as well, or `group`
  without `member`;
- the group UUID is unknown, or `member` is not one of its members;
- the member is a differential `pair`: one side alone would add skew and only half its length
  to the pair's mean, so tune both tracks together with
  [`pcb.tune_pair_length`](#differential-pairs);
- the member is not `measured`; the refusal gives its status and reasons;
- `track` is left out and the member is a net, or a path with no track that qualifies as its
  default segment;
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

With `corners: "round"`, each bump rises perpendicular to the segment and turns back in a half
circle whose diameter is the pitch: the width plus the spacing, centerline to centerline. So
`spacing_nm` alone sets the curves, and no corner radius is involved. A quarter circle of the
same radius `r` leads in and out, and neighbouring bumps one pitch apart on the same side join
in the same half circle. One bump adds `2A − 4r(2 − π/2)` and takes two pitches of track.
A bump lower than one pitch has no room for the half circle and becomes a wave: arcs of the same
radius that turn by less than a quarter circle, `t` with `cos t = 1 − A/2r`. It adds `4r(t − sin t)` and
takes `4r sin t` of track. Without `amplitude_min_nm` the command prefers bumps of at least one pitch
and uses lower ones where the length or `amplitude_max_nm` calls for them. The arcs become circular tracks in the same undo step. An odd pitch is rounded up a nanometre, so the spacing
is never undercut. A board with teardrops refuses `round`, as every arc edit does.

With `corners: "chamfer"`, each bump rises perpendicular to the segment, runs across its top and returns to the line.
With amplitude `A` and corner cut `c`, one bump adds `2A − 4c(2 − √2)`: two legs of `A`, less
what four 45° cuts save over square corners. Neighbouring legs are one pitch plus two corner
cuts apart, centerline to centerline, where the pitch is the width plus the spacing. The
amplitude is at least one pitch plus one corner cut. Together these keep every part of the
meander at least the spacing, edge to edge, from any part more than two segments away along
it. At least one pitch of straight track stays at each end of the segment. Round bumps keep only
what the copper joined there calls for, at most one pitch: nothing where the route goes straight on
or bends away from the bumps, and at a pad, a via or a bend toward the bumps enough for the nearest
leg to stay the spacing away from it. A track without a net always keeps one pitch. Every bump lies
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

With `layout: "fit"` the command finds the height and the place itself. It packs the bumps as above
at each height that adds exactly the length, from half circles (for a pair or `corners: "chamfer"`,
bumps two corner cuts high) upwards to `amplitude_max_nm`, then at lower ones. At each height it
centres the bumps on `near_nm`, a distance along the segment from its start (for a pair, along the
positive track; by default the middle), or as close to it as they fit, and moves them along the
segment both ways, in steps of a pitch or a fortieth of the free length. It takes the first that
clears other copper and the board edge. If none does, the refusal is that of the lowest bumps at the
first place. `near_nm` goes with `fit` only. `fit` needs an exact length, so it does not go with `at_most`.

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

- `track`, `track_source` (`request`, or `longest_path_segment` for a path member's default
  segment), `side`, `dry_run`, and `segment` with the tuned segment's `start` and `end`;
- `layout`, `bumps`, `amplitude_nm` (`min`, `max`), `pitch_nm` (leg to leg within a bump),
  `bump_pitch_nm` (bump to bump, `null` for one bump),
  `spacing_nm` and `spacing_from` (`clearance_rule`, `three_widths` or
  `spacing_nm`);
- `segment_length_nm`, `from_nm` and `to_nm` (the range used; defaults filled in),
  `requested_added_nm`, `added_nm` and `error_nm` (added minus
  requested);
- `corners`, with `chamfer_nm` for `chamfer` and `radius_nm` for `round`, the other being `null`;
- `points`, the new path from the segment's start to its end, as the replacement places it, and
  `arcs`, its curved pieces: `{"segment", "center", "direction"}` makes the piece from the point
  at `segment` (counting from 0) to the next one a circular arc. The other pieces are straight;
- `length`, for a `target_length_nm` or `group` request: `scope` (`net`, `path` or
  `group_member`), `before_nm`, `target_nm`, `after_nm` and `error_nm` (after minus target);
  for a group also `matching_group` with `group`, `member`, `basis` (`longest_member` or
  `reference`) and `tolerance_nm`; otherwise `null`;
- `replace_track_path`, the nested replacement report with the `removed` and `added` IDs.

## Differential pairs

`pcb.tune_pair_length` meanders both tracks of one straight run of a saved
[differential pair](route-planning.md#differential-pairs) together, so a pair can be matched
to other pairs, for example the lanes of a MIPI CSI or DSI link, LVDS, HDMI or PCIe. Both
tracks are replaced in one undo step and keep the pair's gap through every bump.

```json
{"command": "pcb.tune_pair_length", "params": {
  "expected_revision": 42,
  "pair": "<pair uuid>",
  "positive_track": "<track uuid>",
  "negative_track": "<track uuid>",
  "group": "<matching group uuid>",
  "member": {"kind": "pair", "pair": "<pair uuid>"},
  "amplitude_max_nm": 3000000,
  "side": "right"}}
```

- `positive_track` and `negative_track` are straight segments of the pair's positive and
  negative nets, unlocked, on one layer and at one width, parallel (both ends of the negative
  track within 2 nm of one distance from the positive track's line), and side by side over some
  stretch. The pair's gap is what the two tracks already have: the mean distance of the negative
  track's ends from the positive track's line, less the width. Tracks under 1 nm apart edge to
  edge touch and are refused, and a gap wider than four track widths or 1 mm, whichever is
  larger, is not a coupled pair and is refused. Only the stretch where both run side by side is meandered; each
  track's part beyond it stays straight.
- Give exactly one of:
  - `add_length_nm`: the length to add to each track;
  - `target_length_nm`: the pair's mean length to reach. Each side is measured between its two
    pads as a [matching group](../formats/matching-groups.md#evaluating-groups) measures a pair
    member, and both tracks must lie wholly on their sides' measured paths;
  - `group` with `member`: the pair's own `{"kind": "pair", "pair": <uuid>}` member of that
    group, tuned to the group's target with the same checks and refusals as
    [a net or path member](#tuning-to-a-matching-group).
- `amplitude_max_nm`, `amplitude_min_nm`, `at_most`, `corners`, `chamfer_nm`, `layout` and `near_nm` work as for one
  track, on the pair's centerline and its side-by-side stretch. The pair counts as one track as wide as its copper, two widths plus the
  gap, so the minimum amplitude of chamfered bumps is that width plus the spacing plus one corner cut,
  and the half circle of a round bump is that width plus the spacing across, on the centerline.
- `spacing_nm` is the edge-to-edge gap between neighbouring legs of the meander, from the outer
  track of one leg to the outer track of the next, which are always tracks of the same net.
  Omitted, it is the larger, over the pair's two nets, of the clearance rule between the net and
  itself and three track widths. The pair's own two tracks keep the gap and are never checked
  against each other.
- `side` is seen looking along the positive track from its start point to its end point.
- `dry_run` plans, checks and reports without editing.

The meander is planned on the centerline between the two tracks. Each track follows it at half
the pitch to its side, with every corner at the mitre point of its two offset lines, so the
inner and the outer track of each 45° corner stay exactly one pitch apart. With `corners: "round"`
both tracks follow the centerline's arcs around the same centers, one with a larger and one with a
smaller radius; the inner radius is half the track width plus half the spacing. Offset vertices
round to whole nanometres away from the centerline. Where rounding at other angles would still
tilt a segment toward the other track, the negative track moves out a whole nanometre at a time,
so the two tracks are never closer, centre to centre, than the original tracks' distance rounded
down to a whole nanometre. Each track leaves its unchanged ends along its own line, without a
short kink. Every bump turns left as often as right, so
both tracks gain the same length as the centerline and the pair gains no skew; the report gives
the small difference that rounding leaves.

The command refuses, with the board, revision and history unchanged, when the pair is unknown
or needs review, a track is unknown, locked or not on its role's net, the two tracks do not form
one coupled run (the refusal says whether the layer, the width, the direction, the distance or
the overlap is wrong; a side-by-side stretch too short for one bump is named as such), or for any [refusal](#refusals) of a single track, with the object named
and prefixed by the track it would reach from.

The reply carries `revision` and `tune_pair_length`: `pair`, `name`, `layer`, `width_nm`,
`gap_nm`, `side`, `layout`, `bumps`, `amplitude_nm`, `pitch_nm`, `bump_pitch_nm`, `corners`, `chamfer_nm` or `radius_nm` (the centerline's), `spacing_nm`,
`spacing_from`, the meandered `run` on the centerline (`start`, `end`, `length_nm`),
`requested_added_nm`, `added_nm` (the mean of both tracks) and `error_nm`, `positive` and
`negative` with each `track`, its `added_nm` and its new path as `points` and `arcs`, `skew_added_nm` (positive minus negative), and
`length` for a target or group: `scope` (`pair` or `group_member`), the mean's `before_nm`,
`target_nm`, `after_nm` and `error_nm`, each side's `before_nm` and `after_nm`, and `skew_nm`
`before` and `after`, with `matching_group` for a group. The mean's `after_nm` is the mean of
the two sides' `after_nm` rounded down, as a matching group measures a pair member. `replace_track_path` holds one report
per track under `runs`.

## Tune length tool

**Route › Tune length**, in the Layout ribbon's Route menu next to Pair and Track group, adds a
meander from the canvas. It runs the same two commands, so the result is what an MCP client
gets, in one undo step.

1. Start the tool with **7** or from the menu, and give it a track:
   - The straight track selected before the tool starts is the target; so are the two selected
     side-by-side tracks of a pair.
   - Otherwise, with **7** over a straight track, that track is.
   - Otherwise the tool waits. The straight track on the active layer under the pointer is
     outlined and named, and a click picks it. Nothing is previewed before that, so tracks crossed
     on the way don't matter. A locked track is refused with the reason.

   On a saved [differential pair](route-planning.md#differential-pairs), the track of the other
   net that runs beside it along at least a quarter of its length and that
   `pcb.tune_pair_length` accepts as a coupled run with it (same layer and width, parallel, apart
   by a gap of at least 1 nm and no more than the widest coupled gap, measured from the positive
   track's line as described below), is picked too, and both are tuned together. A short stub
   of the other net beside one end, or a track touching the picked one, does not count. Without such a track the picked track
   is tuned by itself, as for skew matching within the pair. The target stays, whatever the
   pointer passes over, until the meander is placed, **Esc** lets it go or another layer becomes
   active.
2. Point to one side of the track. The meander is previewed on that side; within a track width of
   the track it stays on the side it was on. Tuned to a matching group, it sits where
   you point along the track, or slides to the nearest place that is free, and takes the height that
   reaches the target there, however far from the track the pointer is. Without a group its height is the pointer's distance from the track (for a pair, from
   its centerline), in steps of 10 µm.
   The preview takes the place of the straight track it replaces.
3. Click to add it, as one undo step. The meander placed is the one for the pointer's position
   at the click, once its check has passed; while that check runs, a meander previewed for an
   earlier position is not shown. The tool then waits for the next track. **Esc** lets the target go, and without a target
   leaves the tool.

A label at the pointer shows the net or pair, its length before and after, and what remains to
the target, for example `RXD2 41.20 → 46.20 mm` and `group RX 0.00 mm left` (or `over`, past
the target). If the meander does not fit, the label gives the reason in red, lengths in the
display unit, such as the track that is too close, and no meander is previewed; a click does
nothing. The last meander or reason stays while a newer position is planned. Common reasons say what to do: move further out for taller bumps, lower the spacing,
or tune a longer stretch. The status bar shows the same text in place of the tool's prompt. Long reasons wrap beside the
pointer inside the canvas.

- **Target.** When the net or pair is a member of a
  [matching group](../formats/matching-groups.md), the group's target sets the length: the tool
  sends `group` and `member` with `layout: "fit"` and the pointer's place along the track as `near_nm`. When it is in several groups, **G** (or **Next matching group** in the canvas menu)
  switches between them. Signal-path members are not offered; tune them with the command.
  Otherwise the meander fills the segment with bumps of the pointer's height (`add_length_nm`
  with `at_most`), and the label shows the length added, such as `CLK +5.00 mm`.
  A last line gives the bumps' height and, with several, their pitch.
- **Options**, in the ribbon in place of the track and via sizes, under **Layer & tuning**:
  **Spacing**, the meander's
  `spacing_nm` (**Auto** follows the rules as the command's default does); **Min height**, the least a bump may
  have, also with the pointer closer to the track (`amplitude_min_nm`); **Max height**, which
  no bump exceeds however far out the pointer is (**Auto** is 20 mm for a group's target and has no
  limit otherwise); **Pitch**, the distance
  from one bump to the next (`bump_pitch_nm`); and **Bumps**, on
  **One side** (the pointer's) or alternating on **Both sides**.

Each preview is a `dry_run` on the view's copper worker, and the click submits the same request
with `expected_revision`, as the pair tool does; an edit made since the preview refuses it. The
tool and its options are live MCP targets: `toolbar:Route:menu:Tune length`,
`routing_size:{view}:tune_spacing`, `…:tune_min_height`, `…:tune_max_height`, `…:tune_pitch`,
`routing_size:{view}:tune_sides` with its rows
`…:tune_sides:one` and `…:tune_sides:both`, and the `canvas_menu:{view}:route_tune:…` rows.
`inspect_editor` reports the armed tool as `board.route_tool: "tune"`.

## Not yet

Tuning several
segments at once, skew tuning within a pair, editing or removing a meander afterwards, and
crosstalk rules between a meander and other signals are later slices. Matching a signal path by
delay, including package pin delays, rather than by length is also later work.
