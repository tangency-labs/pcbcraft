## Fan out pads to planes

`pcb.fanout_pads` connects surface pads to their inner-layer planes. For each
pad it adds one straight stub on the pad's layer, from the pad centre to a new
through via, in one Undo step. It is a shared command, available in headless
and live MCP; there is no canvas tool yet.

Address the pads in one of two ways:

- `pads`: a list of `{"footprint":"footprint-7","pad":"2"}` addresses, handled
  in order.
- `footprint`: every pad of that footprint whose net has a zone on an inner
  copper layer, in the footprint's pad order. Add `nets` (a list of net names)
  to take only the pads on those nets instead.

A pad qualifies when it has a single persistent net and that net has a zone
outline on an inner copper layer. The via uses the net class's via size, or the
board's routing preference, unless `via_diameter_nm` and `via_drill_nm` are
given; the stub width works the same way with `width_nm`.

### Where the via goes

The first candidate sits just clear of the pad: the via edge is one clearance
from the pad edge. Further candidates step out by 0.05 mm, up to `max_reach_nm`
past the first one (1 mm by default). Centres are rounded to 1 µm.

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

1. The via is inside the Board Outline and at least the edge clearance from it.
2. The via centre is inside a zone outline of the pad's net on an inner layer.
3. The via and stub stay out of footprint rule areas that forbid vias or tracks.
4. The via (on every copper layer) and the stub (on the pad's layer) keep the
   clearance from other nets' pads, tracks, vias and holes, including stubs and
   vias planned earlier in the same request.

The plane check uses the zone outline, not its filled copper, so a via near a
cutout or an island edge can still end up unconnected after a refill.

After planning, the edit goes through the same contact and net-class checks as
`pcb.add_tracks`, so it never joins two nets.

### Result

`execute` returns `revision` and `fanout`, even with project inspection
disabled:

- `fanned`: one row per pad with its `pad`, `net`, `net_id`, `direction`,
  `via` (`at`, `diameter_nm`, `drill_nm`) and `stub` (`layer`, `start`, `end`,
  `width_nm`). When the edit is applied, each row also has `via_id` and
  `track_ids`.
- `refused`: one row per pad that was not fanned out, with `pad`, `reason` and
  `message`. Reasons are `no_copper`, `through_hole`, `no_net`, `no_plane`,
  `already_connected` (the pad already reaches a via or a through-hole pad
  through copper), `net_class` (its net-class sizes conflict) and
  `no_free_spot`. A `no_free_spot` row has `blocked`: the `rule`, the
  `other_object`, the candidate `at` and, for spacing rules, `required_nm` and
  `actual_nm`, all for the first candidate tried.
- `applied`, `dry_run` and `all_or_nothing`.

Refused pads do not stop the others. With `all_or_nothing: true`, any refused
pad leaves the board unchanged and `applied` is false. With `dry_run: true` the
reply shows the same placement, without IDs, and the project, revision and Undo
do not change.

The board needs a closed Board Outline and at least one inner copper layer. An
unknown footprint or pad is refused as `not_found` before anything is planned.

Not covered yet: via grids inside exposed pads, checking that the via lands in
filled plane copper, and hole-to-hole spacing beyond the copper clearance.
