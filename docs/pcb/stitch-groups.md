# Stitch groups

A stitch group records which vias were placed together, so they can be removed
together later. `pcb.set_via_stitch_group` puts addressed vias into one group (a
UUID the caller chooses) or takes them out with `clear: true`;
`pcb.remove_stitch_group` deletes every via of one group in one undo step and leaves
all other copper alone. The group is saved with each via in `pcbcraft-board/77`,
or in `pcbcraft-board/80` when the board also has a driving
[placement dimension](placement-dimensions.md#storage), or in `pcbcraft-board/82`
when a zone also sets an
[unconnected-island area limit](copper-zone-outlines.md#storage-and-limits).
A board that never had a stitch group keeps its existing format. When the last
group of a format 77 board is cleared or removed, the next save writes the lowest
format that still holds the remaining records, such as 72 for solder mask entries,
71 for length-matching groups or 70 for a copper zone on several layers. Copies and pastes leave
it behind. **Cut** refuses a selection with a grouped via, because the cut would
lose its group; use **Move** to relocate grouped vias. Locked vias refuse group
changes. While the board stores circular copper or teardrops, both commands are unavailable, as other via edits are. There
is no editor control for stitch groups yet; use the commands.
