## Unroute one connection

`pcb.unroute_connection` takes two pads on the same intended net. Choose `from`
on the arm to remove and `to` on the side to keep. For a T-shaped route, this
removes the chosen arm and leaves the trunk serving the other pads, including
when the arm meets the interior of a track. Floating tracks and automatic vias
severed by the cut are removed together, unless a locked or explicitly assigned
via anchors the group. An explicitly assigned via on the arm itself is kept
with the copper beyond it; the cut stops before it. Already isolated copper is
unchanged.

For pads with different lands by layer, contact follows the resolved copper on
each layer. A plated barrel still connects layers where the pad has no land.

Use `dry_run` to preview the removal and its effect on ratsnest edges from
authored copper without making an edit. After a commit, zone fill can reconnect
those pads. Applying the removal is one Undo step and changes no storage format. If a locked object would have
to be removed, or there is no exclusive arm that safely separates the pads,
the command refuses the whole request. It also refuses when the pad to detach
overlaps another pad, or when overlapping pads elsewhere would keep the two
sides joined. This is a shared command available in
headless and live MCP, not a canvas tool or a net-wide removal.

## Unroute a part

`pcb.unroute_part` starts at the assigned pads of one placed footprint. It
removes the routed arms it can reach from those pads without cutting the
paths between other pads, locked copper, and explicitly assigned vias. Copper
on a separate island, even on the same net, is untouched. Other branches that
meet the selected part's arm only at a retained pad or retained trunk junction
(such as another part's fan-out stub and automatic via) stay and are listed in
`kept_by_net`; an unlocked stub tapped mid-track by the selected arm (with no
lock, assigned via, or other retained pad anchoring it) is removed with that
arm. If an arm could be part of an alternate path between retained contacts,
the command leaves that branch alone. Automatic vias that still touch retained
routing stay, including vias at a retained junction. An island with overlapping
pads or conflicting net intent is kept intact. Preview and apply report its
tracks and vias once in `kept_by_net` under the first selected pad's net,
without reassigning copper.

For pads with different lands by layer or per-instance overrides, contact
follows the resolved copper on each layer, and a plated barrel connects layers
where a land is omitted.

Preview with `dry_run: true`. The result groups both removed and kept track and
via IDs from the islands reached from the footprint's assigned pads
by the board's current net membership (`removed_by_net` and `kept_by_net`);
unrelated islands are untouched and omitted. When locked copper prevents fully
detaching one or more selected pads, `lock_blocked` calls out each affected
group with its net, selected `pads`, blocking `locked_tracks` and
`locked_vias`, and any other `connected_pads` that remain joined to them. A
nonempty apply on any number of nets is one Undo step; an empty removal leaves
the board and Undo history unchanged. Like `pcb.unroute_connection`, the
command refuses boards with non-linear copper such as circular arcs or
teardrops without modifying the board.

To leave room for the revision and live MCP reply wrapper, both preview and
apply check the compact JSON report with `dry_run: false`, before adding the
revision. If it exceeds 15 MiB, both return `cap_exceeded` without changing
copper, revision, or Undo history. Escaped names count each time they appear.
