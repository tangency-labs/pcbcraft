# Route length

`pcb.measure_routes` reports how long one net's routed copper is, per copper
layer and between two of its pads. It is the measurement that length matching
and tuning ([#85](https://github.com/tangency-labs/pcbcraft/issues/85)) start
from. A path through series parts
([#909](https://github.com/tangency-labs/pcbcraft/issues/909)) is measured by
`pcb.measure_signal_path`; see
[signal paths](#signal-paths-through-series-parts). The command is read-only:
it changes no revision, history or saved bytes, works headless and in the live editor, and keeps its report with
`inspect: false`. There is no PCB Layout panel for it yet.

## Request

```json
{"command": "pcb.measure_routes", "params": {
  "board": "<board uuid>",
  "target": {"kind": "persistent", "project": "<project uuid>", "scope": {"kind": "board", "id": "<board uuid>"}, "net": "<net uuid>"},
  "from": {"footprint": "footprint-2", "pad": "1"},
  "to": {"footprint": "footprint-7", "pad": "3"}}}
```

- `target` addresses one net, persistent or derived, exactly as for
  [track current capacity](track-capacity.md) and [DC voltage drop](voltage-drop.md).
- `board` is optional while the project has one board.
- `from` and `to` are optional, but come together. Without them the report
  has net totals only. A pad that is not on the net is refused with
  `not_found`, and a lone `from` or `to` with `invalid_params`.
- `pair` is optional: the UUID of a saved differential pair. It adds the
  [pair bend skew](#pair-bend-skew) to the report. With `pair`, `target` may be
  omitted and then addresses the pair's positive net, or its negative net when
  the positive one is retired or cannot be resolved, so the `pair` section
  still reports each side's status. An unknown pair is
  refused with `not_found`, and a request with neither `target` nor `pair`
  with `invalid_params`.

## Report

The reply carries `revision` and `route_length` with `version` 1, `board`,
`net` (the target and its name), `totals`, `path` (`null` without pads) and
`conventions`.

`totals` covers every track, arc and via on the net:

| Field | Meaning |
| --- | --- |
| `length_nm` | Routed track and arc length, rounded to the nanometre. Arcs count by swept length, so [rounding corners](round-corners.md) changes it by exactly the reported `length_change_nm`. |
| `layers` | One row per copper layer in stackup order, top first: `layer`, `name`, `length_nm`, `tracks`, `arcs`. |
| `tracks`, `arcs`, `vias` | Counts on the net. |
| `via_barrels` | One row per contacted layer pair: `layers` (upper, lower), `vias`, `length_nm`. Each via counts once, between its outermost contacted layers. |
| `unspanned_vias` | Vias contacted on fewer than two layers, so no barrel is in use. Not reliable when `reasons` names the copper-object cap or a refused contact, because via contacts are then unresolved. |
| `barrel_length_nm`, `with_vias_nm` | Barrel total and track length plus barrels; `null` when a distance is unknown or via contacts are unresolved. |
| `reasons` | Why a barrel length is `null`: an unspecified stackup distance, the copper-object cap, or a contact the copper model refuses. |
| `notes` | Facts that did not stop the measurement. |

`path` has a `status`:

- `measured`: the only copper route between the pads. It reports `length_nm`,
  `layers` (as above, for the path only), `vias` (each crossed via with the
  `layers` it is entered and left on, and its barrel `length_nm` between
  those two layers, including the copper of inner layers it passes, whatever
  other copper touches the via there), `barrel_length_nm`, `with_vias_nm`, `objects` (track, arc and via IDs in
  order from `from` to `to`, up to 1000, with `object_total`) and `stubs`.
- `not_connected`: no routed copper joins the pads, and the copper at one of
  them, or the pad itself, touches no same-net zone.
- `ambiguous`: the length is not unique. Copper outside the path joins two of
  its points (a second route, or a duplicated or overlapping collinear segment), or the path, a stub,
  a branch from an end pad or the pads touch a same-net zone, or no
  routed copper joins the pads but the copper at both of them touches a
  same-net zone, so a pour may join them. See [Zone contact](#zone-contact).
- `unsupported`: the copper model refuses a contact it cannot place, such as a
  track crossing an arc twice or two arcs overlapping along one circle, or the
  net has more than 4096 copper objects.

Every status other than `measured` carries `reasons` and no lengths.

A path that is not measured also says where, when that is known, in `fault`:

- `kind`: `gap`, `parallel` or `zone`.
- `points`: board positions. For a gap, the two nearest copper ends, one from each pad's
  side, at least one of them an open end when there is one (a pad without copper counts as its centre). Two equal points on different layers
  mean a missing via. For parallel copper, the points where it meets the path.
- `objects`: the extra tracks, arcs and vias, or the ones the zone touches (up to 1000).
- `pads`: a pad without copper at a gap, or the pads the zone touches.

Each member of `pcb.matching_group_report` lists the same entries in `faults`, one per
unmeasured net or pair side, and the matching-group DRC finding for an unmeasured member
points at the first one.

Each stub is copper that leaves the path at an interior junction: `offset_nm`
(distance along the path from `from` to the junction: track and arc length plus the heights of known via barrels crossed before it, unlike the path's barrel-free `length_nm`; an unknown barrel counts zero), `length_nm`, `barrel_length_nm` (each via in the stub
spans the outermost layers the stub uses it between),
`pads` it reaches, and `objects` (up to 32, with `object_total`). Up to 100
stubs are listed, with `stub_total` and `stubs_omitted`.

## Conventions

- **Pad entry.** A track or arc that ends inside a pad or via is measured from
  its own end. The pad centre is never used, and the land's own copper is not
  counted: only the drawn track copper is. Track pieces drawn wholly inside a
  pad or via on the way to the route's end count too, so a route split into
  short pieces there measures the same as one track: the path reaches the land
  at the free end of those pieces. A piece inside both a pad and a via in that
  pad counts once. A track that ends on the middle of a piece inside a land
  reaches the land along both halves of it, so that path is `ambiguous`, and so
  does a track that crosses the middle of such a piece without ending inside the
  land. A route that passes straight through a land, with copper arriving on
  both sides and no free end inside, reaches it at the point of its copper
  nearest the land's centre, along a straight track or around an arc's curve,
  however its tracks and arcs are split. A track end counts
  as inside a land when the track's copper around it reaches the land, so a
  joint drawn on or just past a pad's edge measures like one just inside it.
- **Junctions.** Tracks split where another track meets them, so a T-junction
  counts each side once, and the branch is a stub.
- **Arcs** count their swept centerline length (radius times sweep).
- **Via barrels** are not routed length. They are reported separately from the
  stackup distance between the contacted copper layers, and `with_vias_nm`
  adds them. Copper thickness of the outer layers and pad barrels are not
  included. A distance is `null` when a stratum between the layers has no
  thickness in Board Setup, and `reasons` says so; the shortest-path search
  then weighs that barrel as zero.
- **Branches at the end pads** are other connections of the net, not stubs, and
  are not listed in `path`; they count in `totals`.
- **Zones** have no routed length; see `ambiguous` above.

Lengths are geometric: no propagation delay is computed, and skew only for a
`pair`; see [Pair bend skew](#pair-bend-skew).
[Length-matching groups](../formats/matching-groups.md#evaluating-groups) are
evaluated by `pcb.matching_group_report`, which measures each member net as
`path` here. A differential pair member measures both of its nets this way and
reports their mean as its length, with the skew between them; see
[pair members](../formats/matching-groups.md#pair-members). Straight track records in project inspection also carry
`length_nm`, so a caller can sum a selection without this command; see
[board commands](../automation/board-commands.md#footprint-moves-and-dragged-tracks).

## Pair bend skew

With `pair`, the report adds a `pair` section that shows where a routed
differential pair's skew comes from. Each conductor of a bend is a different
length: the outer one goes further round. The section lists each bend both
conductors take together and the skew it adds, so a tuner or a designer can see
which bends cause the mismatch and whether later bends cancel it.

```json
{"command": "pcb.measure_routes", "params": {"pair": "<pair uuid>"}}
```

Each side is measured between its net's only two pads, exactly as a
[matching-group pair member](../formats/matching-groups.md#pair-members) is.
Only the stretch of each track or arc that the path walks counts, so a path
that joins a track partway along, at a T-junction, bends where it joins and
leaves the rest of the track out. A stub that meets a track or arc partway
along the path does not split it: the arc is still one bend.
The section has `pair` (the UUID), `name`, `status`, `reasons`, and:

| Field | Meaning |
| --- | --- |
| `skew_nm` | The positive side's routed path length minus the negative side's; `null` unless both are measured. |
| `bend_skew_nm` | The skew all coupled bends add together, including any beyond the 1000 listed in `bends`, summed before rounding; `null` unless `measured`. |
| `other_skew_nm` | `skew_nm` minus the unrounded `bend_skew_nm`: what uncoupled bends (such as the steps at the pads and via pairs) and straight runs of different length add; `null` unless `measured`. |
| `positive`, `negative` | Each side's `net`, `net_name`, `status`, `length_nm`, `bends` (all its bends) and `uncoupled_bends` (bends that pair with no bend of the other side). |
| `bends` | The bends the pair takes together, in order from the positive side's first pad, up to 1000, with `bend_total` and `bends_omitted`. |

Each entry of `bends` has `index`, `kind` (`corner` or `arc`), `layer`, `at`
(the centerline corner, midway between the two conductors' corners, or the
arcs' common centre), `angle_deg` (how far the route turns), `inner`
(`positive` or `negative`), `pitch_nm` (centre to centre through the bend),
`inner_length_nm`, `outer_length_nm` and `skew_nm`: the positive conductor's
length through the bend minus the negative one's, so it is positive where the
positive conductor runs outside.

- **Arcs.** Two concentric arcs that start on one radius are one bend. Each
  conductor's length through it is its arc's swept length, so a 90° bend adds
  `(π/2) × pitch`.
- **Corners.** Two sharp corners on one bisector, the conductors parallel
  before and after at one pitch, are one bend when the cross-sections through
  the inner corner, square to each leg, land on the outer conductor's legs.
  Corners on aligned lines whose conductors never run beside each other stay
  uncoupled. The lengths are measured between those cross-sections: zero for
  the inner conductor and `2 × pitch × tan(angle / 2)` for the outer one, so a
  45° corner adds
  `0.83 × pitch` and a 90° corner `2 × pitch`. A 90° turn chamfered into two
  45° corners adds `1.66 × pitch`.
- **Pairing.** A bend of one conductor pairs with a bend of the other when both
  are on one layer and turn by the same angle from parallel legs. The negative
  side is walked from the end nearer the positive side's first pad, so the two
  may be routed in opposite directions. Bends that pair with nothing, such as
  the steps from the pads onto the pair and to a via pair, are counted in
  `uncoupled_bends`, and their skew is in `other_skew_nm`.

`status` is:

- `measured`: both sides are measured and the bends pair up.
- `unmatched`: both sides are measured, but the bends cannot be paired without
  guessing. A bend pairs with more than one bend of the other side, the paired
  bends come in a different order on the two sides, or one conductor bends on
  its own between two paired bends with no via between them, so the conductors
  do not run side by side there. `skew_nm` is still reported; the bend fields
  are `null` and `bends` is empty. The reason names where.
- a side's status, positive side first, when it is not measured
  (`not_connected`, `ambiguous`, `unsupported` or `unavailable`), with that
  side's reasons prefixed by `positive:` or `negative:`.

A pair that needs review is still measured, and `reasons` says so. The report
changes nothing, and the `conventions` gain a `pair_bends` entry stating these
rules.

## Signal paths through series parts

`pcb.measure_signal_path` measures one signal path whose two ends are on
different nets, joined by two-terminal series parts such as a termination
resistor, a series capacitor or a ferrite. Two ends on one net give a single
segment and no series parts, unless `through` names parts: those parts would go
unused, so the path is `unsupported`. Like `pcb.measure_routes` it is
read-only, works headless and live, and keeps its report with `inspect: false`.

```json
{"command": "pcb.measure_signal_path", "params": {
  "board": "<board uuid>",
  "from": {"footprint": "footprint-2", "pad": "1"},
  "to": {"footprint": "footprint-7", "pad": "3"},
  "through": ["footprint-4"]}}
```

- `from` and `to` are required, must differ and must each be on a net. An
  unplaced pad is refused with `not_found`, and a pad on no net with
  `invalid_params`.
- `through` is optional: the placed footprint IDs of the series parts, in any
  order. The command orders them by walking from `from`. An unplaced footprint
  is refused with `not_found`.
- Footprints pending removal by a board update are never series parts, whether
  named in `through` or found.
- Without `through`, the series parts are found: the only chain of two-pad
  parts between the two nets. A series part is a footprint with exactly two
  pads, each on a net, the nets different. Parts with more than two pads and
  the footprints that carry `from` or `to` are never followed. The chain must
  be the only one, whatever the lengths: two shunt capacitors joined through a
  ground net are a shorter chain than three series parts, and routing them
  makes them look like a path. So a second chain of any length, including a
  detour through supply nets, makes the result `ambiguous`, and the parts must
  be named in `through`. Each net the only chain crosses between two of its
  parts must also join only those two pads; otherwise it may be a shunt, and
  the result is `ambiguous` too. A second chain exists exactly when some part
  of the shortest chain is not a bridge (its nets stay joined without it), so
  one bridge search over the parts decides it, and one more search names the
  other chain; the cost grows with the number of parts, not with the number of
  parts times the chain length.

The reply carries `revision` and `signal_path` with `version` 1, `board`,
`from`, `to`, `series_selection` (`explicit` or `automatic`), `status`,
`reasons`, `candidates`, `segments`, `series_parts`, `length_nm`,
`barrel_length_nm`, `with_vias_nm` and `conventions`.

Each segment is one net crossed, measured between the pad the path enters it on
and the pad it leaves it by, exactly as `pcb.measure_routes` measures `path`
(see [Report](#report)): its `status`, `reasons`, `length_nm`, `layers`, `vias`,
`barrel_length_nm`, `with_vias_nm`, `objects` and `stubs`, plus `index`, `net`
(`name` and its persistent `target`, `null` for a board-local net), `from` and
`to`. Copper that branches off a segment, such as a routed strap divider, is a
stub of that segment and is not added to the path.

Each entry of `series_parts` has `footprint`, `reference`, `from` and `to` (the
pad the path enters and leaves it by) and `span_nm`.

`status` is:

- `measured`: every segment is measured. `length_nm` is the segments' routed
  length plus the series spans; `barrel_length_nm` adds the segments' via
  barrels, and `with_vias_nm` both, `null` with a reason when a barrel distance
  is unknown.
- `not_connected`: a segment is unrouted. The other segments keep their own
  lengths, so the open segment's share can be read off; the totals are `null`.
- `ambiguous`: two or more chains with the fewest parts join the nets
  (`candidates` lists the parts on any of them, up to 16); one chain has the
  fewest parts but another chain of any length also joins the nets
  (`candidates` lists the parts of both, the shorter first); the only chain
  crosses a net that joins other pads too, so it may be a shunt (`candidates`
  lists the chain's parts); or a segment is ambiguous. For competing chains,
  name the parts in `through` to choose;
  `through` does not choose copper within a segment, so for an ambiguous
  segment read its `reasons` and see [Report](#report).
- `unsupported`: a `through` part has a number of pads other than two, a pad
  on no net, both pads on one net, carries an end pad or is pending removal;
  the `through` parts branch (two continue from one net), do not reach `to`,
  return to a net or are left unused; no two-pad chain joins the nets; or a
  segment is unsupported, including a segment whose net awaits a board update
  or whose end pad has no copper. The other segments are still measured.

A segment status outranks in the order `unsupported`, `ambiguous`,
`not_connected`. Each `reasons` entry for a segment names its index, net and
pads. When the chain cannot be chosen, `segments` and `series_parts` are empty.

**Series span convention.** A series part adds the straight distance between
its two pad centres, whatever its side or rotation. Copper inside its pads is
not counted, and segment copper ending inside the pad is measured from its own
end, as for `pcb.measure_routes`. Pin and package delays and tuning are not part of this command. A
[matching group](../formats/matching-groups.md) can store a signal path as a
`path` member; `pcb.matching_group_report` measures it with this command's
automatic chain, lists each segment's length, and names the segment
[`pcb.tune_track_length`](length-tuning.md#tuning-to-a-matching-group) meanders to bring the
whole path to the group's target.

## How it is computed

The measurement shares the copper connectivity of the
[DC voltage drop](voltage-drop.md) analysis: the same contact walk, track
splitting at junctions, arc handling and via-layer contacts, without the
resistance model and without zones. The path is the shortest route by length
through that graph. It is reported only when no other copper joins two of its
points, so a reported path length never depends on which of two routes was
picked.

### Zone contact

Zones never add routed length; they only decide whether the copper they touch
makes a path `ambiguous`. When the board has a completed, current fill, the
contact is the fill's own: a pad, track, arc or via of the net that a retained
island of a same-net zone touches on that island's layer. While no fill is
current (pending after an edit, failed, or removed with **Remove pours**), each
same-net zone's authored outline, with its cutouts, stands in for its copper
on each of the zone's layers and is tested with the same contact predicate.
You do not need to refill zones before measuring.

Retained fill always lies inside its outline, so the fallback only errs towards
`ambiguous`. Copper that touches the outline where the fill leaves a gap
(clearance to other copper or the board edge, a thermal-relief gap, or an
island removed for its area or for touching nothing) is `ambiguous` while no
fill is current and can become `measured` once the zones are poured. A path
that touches no outline is `measured` in both states, and one whose copper the
fill touches is `ambiguous` in both.
