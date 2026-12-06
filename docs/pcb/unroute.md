## Unroute one connection

`pcb.unroute_connection` takes two pads on the same intended net. Choose `from`
on the arm to remove and `to` on the side to keep. For a T-shaped route, this
removes the chosen arm and leaves the trunk serving the other pads, including
when the arm meets the interior of a track. Floating tracks and automatic vias
severed by the cut are removed together, unless a locked object or explicitly
assigned via anchors the group. An explicitly assigned via on the arm itself is
kept with the copper beyond it; the cut stops before it. Already isolated
copper is unchanged.

For pads with different lands by layer, contact follows the resolved copper on
each layer. A plated barrel still connects layers where the pad has no land.

Use `dry_run` to preview the same removal and its effect on ratsnest edges
from authored copper without making an edit. After a commit, zone fill can
reconnect those pads. Locked tracks and vias skipped on the arm or during
orphan cleanup are listed in `kept`. The command can remove unlocked copper
even if locks still join the pads; then `unrouted` is empty. A nonempty apply
is one Undo step and changes no storage format; a report with no deletions
creates no Undo step. The command still refuses requests without an exclusive
arm, when the pad to detach overlaps another pad, or when overlapping pads
elsewhere would keep the two sides joined. It is available in headless and live
MCP, not as a canvas tool or net-wide removal.

## Unroute a part

`pcb.unroute_part` starts at the assigned pads of one placed footprint. It
removes the routed arms it can reach from those pads without cutting the
paths between other pads, locked copper, and explicitly assigned vias. Copper
on a separate island, even on the same net, is untouched. If an arm could be
part of an alternate path between retained contacts, the command leaves that
branch alone. Automatic vias that still touch retained routing stay, including
vias at a retained junction. An island with overlapping pads or conflicting net
intent is left alone rather than guessing which pieces belong to the selected pad.

Preview with `dry_run: true`. The result lists removed track and via IDs by
current net membership. `kept` lists only locked items that would be removed
if the copper were unlocked. Locks on shared paths are not listed. A nonempty
deletion on any number of nets is one Undo step; a report without deletions
leaves the board and Undo history unchanged. The command refuses boards with
layer-specific plated pads, per-instance pad overrides, or pad-owned copper
artwork, and like `pcb.unroute_connection` refuses non-linear copper such as
circular arcs or teardrops, without modifying the board.
