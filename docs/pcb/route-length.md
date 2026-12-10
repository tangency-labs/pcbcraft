# Route length

`pcb.measure_routes` reports how long one net's routed copper is, per copper
layer and between two of its pads. It is the measurement that length matching,
tuning ([#85](https://github.com/tangency-labs/pcbcraft/issues/85)) and paths
through series parts ([#909](https://github.com/tangency-labs/pcbcraft/issues/909))
start from; [`pcb.tune_track_length`](length-tuning.md) uses it for its targets.
`pcb.measure_routes` is read-only: it changes no revision, history or saved
bytes, works headless and in the live editor, and keeps its report with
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

## Report

The reply carries `revision` and `route_length` with `version` 1, `board`,
`net` (the target and its name), `totals`, `path` (`null` without pads) and
`conventions`.

`totals` covers every track, arc and via on the net:

| Field | Meaning |
| --- | --- |
| `length_nm` | Routed track and arc length, rounded to the nanometre. |
| `layers` | One row per copper layer in stackup order, top first: `layer`, `name`, `length_nm`, `tracks`, `arcs`. |
| `tracks`, `arcs`, `vias` | Counts on the net. |
| `via_barrels` | One row per contacted layer pair: `layers` (upper, lower), `vias`, `length_nm`. Each via counts once, between its outermost contacted layers. |
| `unspanned_vias` | Vias contacted on fewer than two layers, so no barrel is in use. Not reliable when `reasons` names the copper-object cap or a refused contact, because via contacts are then unresolved. |
| `barrel_length_nm`, `with_vias_nm` | Barrel total and track length plus barrels; `null` when a distance is unknown or via contacts are unresolved. |
| `reasons` | Why a barrel length is `null`: an unspecified stackup distance, the copper-object cap, or a contact the copper model refuses. |
| `notes` | Facts that did not stop the measurement, such as unfilled zones. |

`path` has a `status`:

- `measured`: the only copper route between the pads. It reports `length_nm`,
  `layers` (as above, for the path only), `vias` (each crossed via with the
  `layers` it is entered and left on, and its barrel `length_nm`),
  `barrel_length_nm`, `with_vias_nm`, `objects` (track, arc and via IDs in
  order from `from` to `to`, up to 1000, with `object_total`) and `stubs`.
- `not_connected`: no routed copper joins the pads, and the copper at one of
  them, or the pad itself, touches no filled zone.
- `ambiguous`: the length is not unique. Copper outside the path joins two of
  its points (a second route, or a duplicated or overlapping collinear segment), or the path, a stub,
  a branch from an end pad or the pads touch a filled same-net zone, or no
  routed copper joins the pads but the copper at both of them touches a filled
  zone, so a pour may join them.
- `unsupported`: the copper model refuses a contact it cannot place, such as a
  track crossing an arc twice or two arcs overlapping along one circle, or the
  net has more than 4096 copper objects.

Every status other than `measured` carries `reasons` and no lengths.

Each stub is copper that leaves the path at an interior junction: `offset_nm`
(distance along the path from `from` to the junction: track and arc length plus the heights of known via barrels crossed before it, unlike the path's barrel-free `length_nm`; an unknown barrel counts zero), `length_nm`, `barrel_length_nm`,
`pads` it reaches, and `objects` (up to 32, with `object_total`). Up to 100
stubs are listed, with `stub_total` and `stubs_omitted`.

## Conventions

- **Pad entry.** A track or arc that ends inside a pad or via is measured from
  its own end. The pad centre is never used, and the land's own copper is not
  counted: only the drawn track copper is.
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

Lengths are geometric: no propagation delay or skew is computed.
[Length-matching groups](../formats/matching-groups.md#evaluating-groups) are
evaluated by `pcb.matching_group_report`, which measures each member net as
`path` here. Straight track records in project inspection also carry
`length_nm`, so a caller can sum a selection without this command; see
[board commands](../automation/board-commands.md#footprint-moves-and-dragged-tracks).

## How it is computed

The measurement shares the copper connectivity of the
[DC voltage drop](voltage-drop.md) analysis: the same contact walk, track
splitting at junctions, arc handling and via-layer contacts, without the
resistance model and without zones. The path is the shortest route by length
through that graph. It is reported only when no other copper joins two of its
points, so a reported path length never depends on which of two routes was
picked.
