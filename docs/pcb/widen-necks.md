# Widen necked tracks

A track often narrows to pass between pins and then stays narrow long after it
has passed them. `pcb.widen_necks` finds straight track segments narrower than
their net's preferred width and returns them to that width where the full width
fits. It has no menu item yet; agents use it through the
[command's parameters](../automation/headless-mcp.md).

## What widens

The preferred width is the net class's when a class gives the net dimensions,
and the board's otherwise. Each narrow segment is a section. A section widens
only to the full preferred width, around its own centerline, and only when the
wider copper:

- keeps the clearance to other copper and holes, with the rule for each pair of
  net classes;
- keeps the net's edge clearance to the board edge;
- stays out of footprint rule areas that forbid tracks;
- touches no copper that the track does not touch already, so connectivity stays
  the same.

When the wider copper reaches a zone, the zones are filled with it as a check.
If pads or vias that the zones joined would come apart, or pads and vias they
kept apart would join through a zone, every widening section
near a zone stays narrow, with `zone_connectivity` as its limit. Two sections
that only clash with each other are taken in track-ID order: the first widens.

Wider tracks are never narrowed and nothing moves. A section that has room along
part of its length only stays as it is and is reported as limited; splitting it
is not part of this command.

## Limits

A section that stays narrow has a `limit`:

| Kind | Meaning |
| --- | --- |
| `clearance` | The `object` (`object_kind` `pad`, `track`, `via`, `hole` or `other`, and its `net`) would be `gap_nm` from the wider copper, less than `required_nm` |
| `new_contact` | The wider copper would touch the `object`, of its own net, which the track does not touch now |
| `rule_area` | The named footprint rule `area` forbids tracks there |
| `board_edge` | The wider copper would be closer to the board edge than `required_nm` |
| `zone_connectivity` | With the wider copper, the zones would no longer join every pad and via they join now, or would join pads and vias they keep apart |

## What is left alone

| Reason | Tracks |
| --- | --- |
| `locked` | Locked tracks |
| `differential_pair` | Tracks of a net in a differential pair |
| `length_matched` | Tracks of a net in a matching group, also as part of a signal path |
| `no_net` | Tracks that belong to no known net |
| `conflicting_nets` | Tracks whose copper joins more than one net |
| `unresolved_width` | Tracks whose net classes disagree about their widths |

These are listed only when they are narrower than the preferred width. A net
tuned by hand without a matching group has nothing that says its geometry
matters; lock its tracks before widening.

## Review, then apply

1. Inspect the project for its current revision, then preview with
   `dry_run: true` and that `expected_revision`, for the whole board, for
   listed `tracks` or for one `target` net. The reply's `revision` is the
   preview's revision.
   `sections` lists each narrow track with its `net`, `layer`, ends,
   `length_nm`, `width_nm`, `preferred_width_nm`, `widens` and `limit`;
   `widened` lists the tracks that would take their preferred width.
2. Apply with `tracks` set to the reviewed tracks, normally `widened`, and
   `expected_revision` set to the preview's revision. The tracks are planned
   again on the current board.

A stale revision is refused before anything is planned. If any listed track no
longer widens, the whole edit is refused with each track and its reason, and
nothing changes; preview again. Listed tracks already at their preferred width
are left as they are. The edit is one undo step, and running it again changes
nothing.

Boards with teardrops are refused, as for other copper edits that cannot
regenerate them. Minimum neck width and maximum neck length rules can follow
separately.
