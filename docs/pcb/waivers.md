# Waived design check findings

Accept one finding of the design check (DRC) with a reason. It leaves the issue count and stays in
the report under **Waived**, so a clean result means that nothing new was found.

## In the editor

1. Run **Analyze → Checks → DRC** in PCB Layout and click a finding.
2. Choose **Waive…** below it, type the reason and choose **Waive**. The check runs again.

The card lists the waived findings with their reasons below the active ones. Click one to show it on
the board, and choose **Remove waiver** to count it again. Waiving and removing are one Undo step
each, and waivers are [saved with the board](../formats/native-project-storage.md#waivers).

## When a waiver stops applying

A waiver accepts the finding as it was: its kind, the objects it names, the measured value and the
limit, and for thermal spokes the zone layer. The waiver moves to **Stale waivers** when it no
longer covers a finding. A finding that is still on the board then counts again; one that is gone
leaves only the stale waiver, with the status `resolved` or `object_missing`:

| Status | Meaning |
| --- | --- |
| `worse` | The value is further from the limit than was accepted. |
| `limit_changed` | The rule now has another limit. For a parallel run, either the length or the gap. |
| `moved` | A finding without a measured value, such as a courtyard overlap, is in another place. |
| `nets_changed` | The jumper's reported nets, terminals or pad assignments changed, or the old waiver lacks this information. |
| `object_missing` | An object it names is no longer on the board. |
| `resolved` | The board no longer has the finding. |
| `not_checked` | Part of the check could not be done, so the finding may be missing for that reason. An unmeasured matching group member leaves only matching group checks open, so it does not change other waivers from `resolved`. Partial live results (`live_checks`) also report every unmatched waiver whose objects still exist and that has no more specific mismatch as `not_checked`, even in a selected group; run a full check to confirm `resolved`. |

Differences up to 0.0001 mm are rounding. A result closer to the limit stays waived. Waiving a
finding that has a stale waiver for the same objects replaces that waiver and offers its reason
again.

One waiver covers one finding: a second finding of the same kind between the same objects counts.
When several waivers cover a finding, the one that accepted the smallest miss is used, so a more
lenient one stays for a worse finding. A finding that names more than 256 objects cannot be
waived. A
short or an unconnected via island names all copper of its island, so adding copper there makes it
count again. A solder-mask bridge names every opening and exposed copper item of its merged opening
in the same way, and like a courtyard overlap it has no measured value, so it is matched by position. Silkscreen clearance reports the first place where a drawing and a mask opening are too
close, so its value is that of the first place.

A jumper waiver checks the whole accepted net, not just the pins on the jumper. Before the first
PCB update it checks live schematic membership instead; board-only pads use local net IDs.
Changing a remote connection can require fresh approval even if the net name stays the same.
Changing the source from live to accepted or renumbering a net can also require a new review. Waiving a jumper does not allow conflicting copper to be exported.

Saving a jumper waiver requires `pcbcraft-board/100`, `pcbcraft-board/101` when the board also has an outline-tied plane, or `pcbcraft-board/102` when the board also has a non-default Update PCB removal limit. Running DRC alone does not change the board format. To return to a
build that supports format 100, break all outline ties, reset any non-default Update PCB removal limit to 10, and save again; this keeps your jumper
waivers and allows `pcbcraft-board/100`. To return to a build older than format 100, remove **both
active and stale** jumper waivers, break any outline ties, reset any non-default Update PCB removal limit to 10, and save again. The board then uses the
format required by its remaining features, which may still require a newer format.

## What cannot be waived

- Findings that say part of the check could not be done, such as `zone_fill_unavailable` or
  `decoupling_unavailable`.
- [Matching group](../formats/matching-groups.md#design-check-findings) findings. Tune the route
  or change the group's tolerance instead.
- A missing or ambiguous board outline, conflicting net-class rules and unresolved zone or via nets.
- Zone fill that cannot be written to Gerber.
- Spacing of zone copper under stricter rules than it was filled with. It has no measured value;
  refill the zones instead.

Rules, areas and electrical rule check findings cannot be waived.

## Commands

| Command | Parameters | Result |
| --- | --- | --- |
| `pcb.waive_finding` | `board`, `expected_revision`, `finding`, `reason`, optional `replaces` | Waives one finding in one Undo step. `finding` is one entry of `violations` from `pcb.check_design`, unchanged. `replaces` is the UUID of a waiver to remove in the same step. |
| `pcb.remove_waiver` | `board`, `expected_revision`, `waiver` | Removes one waiver in one Undo step. |

`pcb.check_design` leaves waived findings out of `violations`, `counts` and `total`. Every page
lists them in `waived`, with the `waiver` UUID, the `reason` and the `finding`, and lists stale
waivers in `stale_waivers` with their `status`. Both are omitted when empty. Findings that compare a
value with a limit have a `measure` with `value` and `limit` in nanometres, or numbers of spokes for
`thermal_spokes`. A `parallel_run` measure also has the `gap_limit`, a `thermal_spokes` measure
the zone `layer`, and an `edge_clearance` measure `crosses: true` when the copper crosses the Board
Outline. Touching the outline and crossing it both measure zero, so a waiver for contact does not
accept a crossing.

The checks that run while moving, placing or routing ignore waivers.
