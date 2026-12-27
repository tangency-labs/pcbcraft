# Route quality report

`pcb.route_quality_report` says whether routed copper is reasonable, not only
whether it is legal. A route can loop around a connector, double back, or hop
to another layer through two vias with nothing in the way, and still pass
[`pcb.check_design`](../pcb-layout-workflow.md). This report lists those
problems per net, each with the track, arc or via IDs and a board location, so
an agent can rip up and retry those objects. A finding lists at most 32 IDs
whatever `limit` is; when `item_total` is larger, read the net's copper back
before removing all of it.

The report is read-only: it never changes the project, its revision or Undo.
It works headless and in the live editor, gives the same reply on both, and
keeps its result with `inspect: false`.

## Request

| Parameter | Meaning |
| --- | --- |
| `board` | The board to report; optional while the project has one board. |
| `target` | Optional scoped net target, persistent or derived, as for [track capacity](track-capacity.md). Omitted reports every routed net. |
| `region` | Optional `{min_x_nm, min_y_nm, max_x_nm, max_y_nm}` box. Only findings whose location lies inside are kept; net rows, including their per-net `findings` count, still cover the whole net. |
| `limit` | The most findings and net rows listed, 1 to 500 (default 100). |

## Reply

This example was requested with `limit: 1`:

```json
{"revision": 12, "route_quality": {
  "version": 1, "board": {...}, "target": null, "region": null,
  "nets": [{"name": "Net-(R1-1)", "net_index": 0, "pads": 3, "tracks": 12, "arcs": 0, "vias": 2,
            "routed_length_nm": 29304000, "airwire_length_nm": 16000000,
            "detour_ratio": 1.832, "status": "complete", "findings": 5}],
  "net_total": 2, "nets_omitted": 1,
  "findings": [{"kind": "loop", "net": "Net-(R1-1)", "net_index": 0, "at": {"x_nm": 8000000, "y_nm": -1000000},
                "items": ["<track>", "<track>", "<track>", "<track>"], "item_total": 4,
                "detail": {"length_nm": 7000000}}],
  "finding_total": 5, "findings_omitted": 4,
  "counts": {"loop": 1, "detour": 1, "via_pair": 1, "single_layer_via": 0,
             "acute_corner": 0, "off_angle_corner": 1, "dangling_end": 1},
  "unassigned_objects": 0, "conventions": {...}}}
```

Net rows are sorted by name, then `net_index`. `net_index` is the board's
snapshot-local net membership index: it tells apart two nets that share a
display name and ties findings to rows, but it is valid only for the reported
`revision`; address a net in a later request with a scoped `target`.

A row's `status` is decided in this order: `fewer_than_two_pads` when the net
has fewer than two pads, else `zone` when the net has a copper zone, else
`complete` when routed copper joins every pad of the net, else `incomplete`.
`detour_ratio` is reported only for complete nets.

Findings are sorted by kind in the order of `counts`, then by net name, then by
location. Each lists at most 32 objects, with `item_total` giving the full
count. `finding_total` and `counts` cover every finding after the region
filter, including those past `limit`. Objects on copper islands without one
unambiguous net are counted in `unassigned_objects` and not analyzed.

## Findings

| Kind | Reported when | `items` | `detail` |
| --- | --- | --- | --- |
| `loop` | The net's track graph has a cycle. One finding per independent cycle. | The cycle's tracks and arcs | `length_nm` of the cycle |
| `detour` | Routed track and arc length exceeds 1.5 times the minimum spanning tree of the net's pad centres. Complete nets without zones only. | All of the net's tracks and arcs; located at the pad with the least x, then y | `ratio`, `routed_length_nm`, `airwire_length_nm` |
| `via_pair` | Two vias are joined by a plain run on another layer, and each has one other track on a shared layer, so the run could stay on that layer. Obstacles are not checked. | Both vias, then the run; located at the via with the least x, then y | `hop_layer`, `stay_layer`, `hop_length_nm` |
| `single_layer_via` | A via's tracks all lie on one layer, or it carries none. Not assessed on nets with zones, where a via may stitch to a plane. | The via and its tracks | `tracks`, `layers` |
| `acute_corner` | Two straight tracks meet at an interior angle under 89.5° (90° less the 0.5° tolerance, so a right angle with rounding noise is not reported). | The two tracks | `interior_deg`, `bend_deg` |
| `off_angle_corner` | Two straight tracks bend by an angle more than 0.5° from a multiple of 45°. | The two tracks | `interior_deg`, `bend_deg` |
| `dangling_end` | A track or arc end reaches no other copper, pad or via. | The stub's tracks back to the first junction, pad or via | `stub_length_nm` |

For a two-pad net the tree is the straight pad-to-pad distance. A branched
route on a net with three or more pads can be up to about 13% shorter than the
tree, so a ratio a little under 1 is possible there.

## How copper is joined

Nets are grouped from routed tracks, arcs, vias and pads only, so a filled
zone never changes which net a track joins or whether a net is complete. The
graph is built per net. A track or arc end joins a via or a pad land on its
layer when its round end cap, half the copper's width around the end point,
touches that copper. This is the contact test copper connectivity and the
ratsnest use, applied to the same lands: per-layer pad overrides, polygon
strokes and analytic pad material count, and so does a pad's plated barrel on
a layer that omits its land. An end whose cap connectivity joins to a pad is
therefore never reported as dangling. An end also joins other copper ending at
the same point on its layer. An end that lies on the interior of another
straight track on its layer, within half that track's width, splits it into a
T-junction; so does a via whose pad touches a track's interior. The split
pieces keep the trunk's centreline, so lengths and corner angles follow the
trunk, not the branch end.

Corners are checked only where exactly two straight tracks meet away from pads
and vias; arc ends, pads, vias and junctions of three or more tracks are not
checked. Zones and pours, tracks crossing pads, overlapping collinear copper
and differential pairs are not modelled; the reply's `conventions` block lists
these limits. A board with teardrops is refused as unavailable, like the other
copper analyses.

Thresholds are fixed defaults in this version. Net-class thresholds and
differential-pair checks (spacing variation and uncoupled length) are not
implemented yet; see [#970](https://github.com/tangency-labs/pcbcraft/issues/970).
