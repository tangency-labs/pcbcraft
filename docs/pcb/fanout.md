## Fan out pads to planes

`pcb.fanout_pads` connects surface pads to their inner-layer planes. For each
pad it adds one straight stub on the pad's layer, from the pad centre to a new
through via, in one Undo step. PCB Layout and live and headless MCP use the
same command.

In PCB Layout, select pads or one footprint, right-click the canvas and choose
**Fan out to planes**. The dry run shows the proposed stubs and vias on the
board and lists the pads it could not connect. Move the dialog aside to see
the copper. **Cancel** discards the preview. **Apply** validates the proposal
again and adds the proposed copper only if the board and proposal still match.
Refill and check connectivity afterwards: placement checks zone outlines,
not filled islands.

In the live editor the command runs in the background copper-edit job. It plans
one candidate via spot per work unit, so cancelling a long request stops between
candidates instead of after every pad. When the plane check needs a zone fill
and the board has none cached, the request computes one inside a work unit;
cancelling stops that fill between zones, and the cancelled request changes
nothing.

Address the pads in one of two ways:

- `pads`: a list of `{"footprint":"footprint-7","pad":"2"}` addresses, handled
  in order.
- `footprint`: every pad of that footprint whose net has a zone on an inner
  copper layer, in the footprint's pad order. Its other pads (no copper land,
  no single net, or no inner-layer zone on their net) are skipped and not
  listed in the reply. Add `nets` (a list of net names) to take only the pads
  on those nets instead; those pads are then reported, refused or fanned, like
  listed pads.

A pad qualifies when it has a single persistent net and that net has a zone
outline on an inner copper layer; a [zone on several layers](copper-zone-outlines.md#several-copper-layers)
qualifies through its inner layers, and only its fill on those layers counts for
`already_connected`. A pad already joined to its plane only through
a pour (zone fill) is not treated as connected: it still gets its own stub and
via, because `already_connected` looks only at tracks, vias and pads. A via or
through-hole pad on the pad's copper counts only when its centre lies inside an
inner-layer zone outline of the net and its copper touches that zone's poured
fill. A pad whose only via lands outside the plane, or in a gap of the fill such
as a higher-priority zone or a keepout, is still fanned out. The fill is the
current one, or the one a pour would produce when the board is unfilled. The via uses the net class's via size, or the
board's routing preference, unless `via_diameter_nm` and `via_drill_nm` are
given; the stub width works the same way with `width_nm`.

### Where the via goes

The first candidate sits just clear of the pad: the via edge is one clearance
from the pad edge. Further candidates step out by 0.05 mm, up to `max_reach_nm`
past the first one (1 mm by default, at most 5 mm). Centres are rounded to 1 µm.

`direction` chooses the directions to try:

- `auto` (the default): away from the footprint origin along the larger axis of
  the pad's offset, then the two sideways directions, then the two outward
  diagonals. A pad at the footprint origin tries +X, +Y, −X, −Y and then the four
  diagonals.
- `outward`, `left` (−X), `right` (+X), `up` (−Y) or `down` (+Y): only that
  direction.

Each direction is tried at increasing distance before the next direction. The
order is fixed, so the same board and request always give the same result.

### Checks

Each candidate is checked in this order, and the first spot that passes is used:

1. The stub touches the pad's own copper, so a pad whose land does not cover
   its centre is not left with a disconnected stub.
2. The via, then the stub, is inside the Board Outline and at least the edge
   clearance from it; a stub may not cross a cut-out.
3. The via centre is inside a zone outline of the pad's net on an inner layer.
4. The via and stub stay out of footprint rule areas that forbid vias or tracks.
5. The via (on every copper layer) and the stub (on the pad's layer) keep the
   clearance from other nets' pads, tracks, vias and holes, including stubs and
   vias planned earlier in the same request.

The plane check uses the zone outline, not its filled copper, so a via near a
cutout or an island edge can still end up unconnected after a refill.

After planning, the edit goes through the same contact and net-class checks as
`pcb.add_tracks`, so it never joins two nets.

### Result

`execute` returns `revision` and `fanout`, even with project inspection
disabled:

- `proposal_hash`: the SHA-256 digest shown in the canvas review. It covers the
  board ID, all-or-nothing policy, ordered placements without created IDs, and
  refused pad addresses, net IDs and reasons. It excludes transient obstacle
  IDs, so the same proposal has the same digest on preview and apply.
- `fanned`: one row per pad with its `pad`, `net`, `net_id`, `direction`,
  `via` (`at`, `diameter_nm`, `drill_nm`) and `stub` (`layer`, `start`, `end`,
  `width_nm`). When the edit is applied, each row also has `via_id` and
  `track_ids`.
- `refused`: one row per pad that was not fanned out, with `pad`, `net` and
  `net_id` (null when the pad has none), `reason` and `message`. Reasons are
  `no_copper`, `through_hole`, `no_net`, `no_plane` (the net has no zone on an
  inner copper layer), `already_connected` (before the request, the pad already reaches, through
  tracks, vias or pads, a via or through-hole pad whose centre lies inside an
  inner-layer zone of its net and that touches the zone's fill; stubs and vias planned by the same request do not
  count), `net_class` (its net-class
  sizes conflict), `plane_out_of_reach` (the net has an inner-layer zone, but no
  candidate within `max_reach_nm` lies inside it) and `no_free_spot`. When at
  least one candidate was tested, a `no_free_spot` row has `blocked` (it is
  absent when no direction applies, such as `outward` for a pad at the
  footprint origin): the `rule`, the `other_object`, the
  candidate `at` and, for spacing rules, `required_nm` and `actual_nm`. It
  describes only the first candidate tried, the nearest spot in the first
  direction; later candidates may have been blocked by other objects or rules.
- `applied`, `dry_run` and `all_or_nothing`.

Refused pads do not stop the others. With `all_or_nothing: true`, any refused
pad leaves the board unchanged and `applied` is false. With `dry_run: true` the
reply shows the same placement, without IDs, and the project, revision and Undo
do not change.

The board needs a closed Board Outline and at least one inner copper layer. An
unknown footprint or pad is refused as `not_found` before anything is planned.

Enabled hole-to-copper and hole-to-hole rules apply to existing drills and to
the vias of earlier pads in the same request, as Check design measures them. A
blind or buried via's hole counts only on the layers it passes.

Not covered yet: via grids inside exposed pads, and checking that the via lands
in filled plane copper.

## Escape picked signal pads

Use `pcb.escape_pads` in the live editor command interface or headless MCP to
start signal routes rather than connect to planes. Supply individual addresses,
not a footprint or a net filter. For example, preview two balls in this order
using your board UUID and current revision:

```json
{
  "board": "12345678-1234-4234-8234-123456789abc",
  "expected_revision": 42,
  "pads": [{"footprint":"footprint-7","pad":"B16"}, {"footprint":"footprint-7","pad":"A20"}],
  "dry_run": true,
  "via_diameter_nm": 400000,
  "via_drill_nm": 200000
}
```

Each pick needs its own signal assignment, which can be a board-local net.
A no-connect marker or unused package land without a local assignment is
reported as `unconnected`; other picks without a net are `unassigned`.
Neither reserves space. Enabled hole-to-copper and hole-to-hole rules apply
to existing drills and earlier escapes as well as to the new route.

The planner first tries to get beyond the pad array on the pad layer. If
blocked, it tries a stub and through via with a short exit track on another
copper layer. Neither exit uses a layer marked `plane`. Each accepted route
occupies space before the next pick is planned. The planner also checks and
reserves one track width of onward travel for later picks in this batch. This
extra clearance probe is not drawn. Supplied via dimensions must always be in
range. The drill-to-diameter and design-rule checks run only when the planner
tries a via. The planner reserves track and via slots, board file bytes and
project document bytes in pick order. If a candidate exceeds a byte limit,
the planner tries alternatives before reporting `capacity` for that pick.
A refused pick leaves the remaining space available to later picks.
`direction`, `max_reach_nm`,
`width_nm` and via sizes work as above; reach limits the extra distance to
leave the array or place the via, not the exit track. Surface reach is measured
along the chosen direction from the last copper contact to the pad array’s
bounding box. A flush exit needs zero reach. There is no package-wide
optimization or guarantee of a complete route to the destination.

Review `escape.escaped` and `escape.refused`. For each success, `exit_layer`
and `endpoint` identify the last track end; use them as `layer` and the first
point of `pcb.add_tracks`. A refusal names the pad and reason, with the first
blocking rule when available. If no surface direction fits `max_reach_nm`
and no other routing layer is available, `beyond_reach` reports the minimum
reach needed to leave the array. For an earlier pick, `blocked.other_object`
names its footprint and pad and distinguishes a planned track or via from a
reserved continuation. That continuation protects space to route onward;
it is not copper added to the board. Existing obstacles retain their board
identifiers. Resubmit the same parameters at the **same**
revision with `dry_run: false` to apply the successful rows in one Undo step.
An intervening edit requires a fresh review. Set `all_or_nothing: true` for
both calls to prevent applying a partial batch.
