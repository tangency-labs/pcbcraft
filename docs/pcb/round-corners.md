# Round track corners

Part of [#910](https://github.com/tangency-labs/pcbcraft/issues/910). Rounding
turns the sharp corners of routed tracks into tangent
[native arcs](circular-copper-records.md). Arc mode while routing is not
available yet.

## In PCB Layout

Select tracks that meet at a corner. The Properties panel shows
**Corner radius** as `0` (sharp); it is hidden when the selected tracks have no
sharp corner between them, such as after rounding. Type a radius and press Enter: each corner where two selected
segments meet becomes an arc of that radius, in one undo step. If any
selected track or via is locked, the field is read-only. A refused radius
leaves the board unchanged, and the status names the corner.

Rounding adds arcs to the board. Straight tracks and vias beside them can
still be edited, but footprints can't be moved on a board with arcs yet.
Selecting and editing the arcs themselves on the canvas is
[#779](https://github.com/tangency-labs/pcbcraft/issues/779). Undo removes
the arcs again.

## Command

`pcb.round_track_corners` uses the same engine command over live and
headless MCP. It takes these parameters:

| Parameter | Meaning |
| --- | --- |
| `board` | Board UUID; optional on single-board projects. |
| `expected_revision` | Required revision check. |
| `tracks` | The selected straight segment UUIDs. |
| `radius_nm` | Centerline radius in nanometres, 1 to 100,000,000. |
| `radius_widths` | Radius as a multiple of each corner's track width, above 0 and at most 100. |
| `dry_run` | Validate and report without changing the board, revision or history. |

Give exactly one of `radius_nm` and `radius_widths`.

A corner is a point where exactly two selected segments of equal width meet
on one layer. The command leaves some joints alone and lists them in
`skipped`:

- A third track or an arc ends there (`branch`).
- A via sits there (`via`).
- The widths differ (`width_change`).
- The path turns back on itself (`reversal`).

Collinear joints are not corners. If no corner remains, the request is
refused with reason `no_corners`.

Each arc is tangent to both segments, which are shortened to its tangent
points. A segment that shrinks to nothing is removed and listed in
`removed`. Arc ends are on whole nanometres within the record's
1 nm end-on-circle tolerance.

## Differential pairs

A selection can hold both conductors of a [differential pair](../formats/net-registry-storage.md).
Where they bend in parallel at a constant pitch, both get arcs around one
centre. The inner conductor gets the requested radius and the outer one
that radius plus the pitch, so the gap stays the same through the bend.
Selecting only one conductor rounds it alone. If both conductors have
selected corners and one of them has no parallel partner, the request is
refused with `pair_corner_unmatched`.

## Report

The reply carries `revision` and `round_track_corners`:

- `radius`: the request as given.
- `corners`: one row per arc, with `at`, `layer`, `tracks`, `width_nm`,
  `radius_nm`, `deflection_deg`, the arc's `center`, `start`, `end` and
  `direction`, and `length_nm`. It also gives `replaced_length_nm` (the two
  tangent lengths the arc replaces) and `length_change_nm`.
- `pairs`: per pair `pair`, `name`, `bends` and the pair's total
  `positive_minus_negative_nm` from rounding. Each bend gives `inner_at`,
  `outer_at`, `outer` (`positive` or `negative`), `pitch_nm`, `gap_nm`,
  `inner_radius_nm` and `outer_radius_nm`. `skew_nm` is the outer arc length
  minus the inner one, and `sharp_skew_nm` is the same difference for the
  sharp corner it replaced.
- `skipped`, `removed`, `dry_run`, and `added` (the new arc UUIDs, empty on a
  dry run).

[Route length](route-length.md) counts each arc by its swept length, so a net's
total changes by exactly the corners' `length_change_nm`.

## Refusals

A refusal changes nothing. It is `invalid_params` with a stable `reason` and
a message that names the corner in nanometres:

| Reason | When |
| --- | --- |
| `radius_does_not_fit` | A segment is too short for the tangent lengths of its corners. The message gives the largest radius that fits there. |
| `radius_too_small` | The radius is below half the track width. |
| `corner_clearance` | An arc would come closer to other copper than the clearance rule allows, where the sharp corner did not. The board and net-class clearance rules apply. |
| `corner_disconnects` | Cutting a corner tip would drop a contact, such as a pad under the corner. |
| `pair_corner_unmatched` | A pair corner has no parallel partner, or the partner does not share its bend centre. |

Locked or unknown tracks, boards with teardrops, and edits that would short
nets are refused as in other track commands.
