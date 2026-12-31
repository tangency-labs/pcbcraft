# Round track corners

Part of [#910](https://github.com/tangency-labs/pcbcraft/issues/910). Rounding
turns the sharp corners of routed tracks into tangent
[native arcs](circular-copper-records.md). A
[differential pair](route-planning.md#differential-pairs) can also be routed with
rounded corners from the start, and so can
[single tracks](route-planning.md#rounded-corners).

## In PCB Layout

Select tracks that meet at a corner. The Properties panel shows
**Corner radius** as `0` (sharp); it is hidden when the selected tracks have no
sharp corner between them, such as after rounding. Type a radius and press Enter: each corner where two selected
segments meet becomes an arc of that radius, in one undo step. If any
selected track or via is locked, the field is read-only. A refused radius
leaves the board unchanged, and the status names the corner.

Rounding adds arcs to the board. The rest of the board can still be edited, and
footprints can still be moved, unless an arc ends on one of their pads. See
[editing circular tracks](circular-copper-records.md#editing-circular-tracks-in-pcb-layout)
for the few edits a board with arcs refuses. Undo removes the arcs again.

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
- It is a corner of a differential pair and the matching corner on the other
  selected conductor stays sharp (`pair_partner`).

Collinear joints are not corners. If no corner remains, the request is
refused with reason `no_corners`.

Each arc is tangent to both segments, which are shortened to its tangent
points. When three consecutive selected segments on one layer with equal width
form a convex chamfer (a mitre segment between two non-collinear legs, with no
branch, arc or via at either joint) and the requested tangent arc about their
virtual apex spans the mitre segment, the command replaces the mitre directly
with one tangent arc, removes the mitre segment, and lists it in `removed` (and
as `mitre` on that corner's report row). A segment that shrinks to nothing is
also removed and listed in `removed`. Arc ends are on whole nanometres within
the record's 1 nm end-on-circle tolerance. Clearance, edge clearance, keepouts
and connectivity are checked against the original mitred geometry.

## Differential pairs

A selection can hold both conductors of a [differential pair](../formats/net-registry-storage.md).
Where they bend in parallel at a constant pitch, both get arcs around one
centre. The inner conductor gets the requested radius and the outer one
that radius plus the pitch, so the gap stays the same through the bend.
Arc ends are whole nanometres; on a pair they round away from the partner,
so neither the arcs nor the legs between bends come closer than the sharp
pair did, and a pair at exactly the clearance still passes the design check.
When several corners could match, the pairing that keeps the farthest partners
closest together is used. The radius does not change the pairing: when it does not
fit those partners, the request is refused with `radius_does_not_fit`. If one
corner of a bend stays sharp, such as at a via, the other one does too.
Selecting only one conductor rounds it alone. If both conductors have
selected corners and one of them has no parallel partner, the request is
refused with `pair_corner_unmatched`.

## Report

The reply carries `revision` and `round_track_corners`:

- `radius`: the request as given.
- `corners`: one row per arc, with `at`, `layer`, `tracks`, `width_nm`,
  `radius_nm`, `deflection_deg`, the arc's `center`, `start`, `end` and
  `direction`, and `length_nm`. It also gives `replaced_length_nm` (the two
  tangent lengths the arc replaces, with what was left of a segment too short
  to keep) and `length_change_nm`.
- `pairs`: per pair `pair`, `name`, `bends` and the pair's total
  `positive_minus_negative_change_nm`: how much rounding lengthens the positive
  conductor relative to the negative one. Each bend gives `inner_at`,
  `outer_at`, `outer` (`positive` or `negative`), `pitch_nm`, `gap_nm`,
  `inner_radius_nm` and `outer_radius_nm`. `skew_nm` is the outer arc length
  minus the inner one, and `sharp_skew_nm` is the same difference for the
  sharp corner it replaced. `positive_minus_negative_change_nm` is the bend's part
  of the total.
- `skipped`: each joint left alone, with `at`, `layer` and `reason`.
- `removed` (the segments the arcs consumed), `dry_run`, and `added` (the new arc UUIDs, empty on a
  dry run).

[Route length](route-length.md) counts each arc by its swept length, so a net's
total changes by exactly the corners' `length_change_nm`.

## Refusals

A refusal changes nothing. It is `invalid_params` with a stable `reason` and
a message that names the corner in nanometres:

| Reason | When |
| --- | --- |
| `radius_does_not_fit` | A segment is too short for the tangent lengths of its corners. The message gives the largest radius that fits there; for a pair that is the inner radius. |
| `radius_too_small` | The radius is below half the track width. |
| `corner_clearance` | An arc, or a segment whose shortened end left its line, would come closer to other copper than the clearance rule allows, where the sharp corner did not. It is measured as stored, with whole-nanometre ends, so even a fraction of a nanometre inside the rule is refused and an accepted rounding passes the design check. The board and net-class clearance rules apply. |
| `corner_edge_clearance` | An arc, or a segment whose shortened end left its line, would come closer to the board edge or a cutout than the edge clearance allows, where the sharp corner did not. Each edge is compared with itself. |
| `corner_keepout` | An arc would enter a footprint area that forbids tracks. |
| `arc_too_short` | The corner turns so little that the arc's ends would be less than 2 µm apart, which Gerber export refuses. The message gives a rough radius that would be long enough when one is within the limits; the segments may not have room for it. |
| `corner_disconnects` | Rounding would drop a contact, such as a pad under the corner or a via beside a segment the arc replaces. |
| `too_many_corners` | The selection has too many corners to compare: over 262,144 segment pairs or parallel corner pairs, or over 4,194,304 tests between the conductors of its pairs. Round fewer tracks at a time. |
| `pair_corner_unmatched` | A pair corner has no parallel partner, or the partner does not share its bend centre. |

Locked or unknown tracks, boards with teardrops, and edits that would short
nets are refused as in other track commands.
