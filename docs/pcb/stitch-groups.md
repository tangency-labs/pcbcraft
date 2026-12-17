# Stitch groups

A stitch group records which vias were placed together, so they can be removed
together later. `pcb.set_via_stitch_group` puts addressed vias into one group (a
UUID the caller chooses) or takes them out with `clear: true`;
`pcb.remove_stitch_group` deletes every via of one group in one undo step and leaves
all other copper alone. The group is saved with each via in `pcbcraft-board/86`,
a header above the newest board format of releases without stitch groups, so those
releases report a grouped board as saved by a newer release. Format 86 also carries
every format 85 record, such as a
[drawing with circular-arc edges](../formats/native-project-storage.md#curved-board-drawings),
a driving [placement dimension](placement-dimensions.md#storage), an
[unconnected-island area limit](copper-zone-outlines.md#storage-and-limits) or
[reference intent](../formats/native-project-storage.md#reference-intent).
A board that never had a stitch group keeps its existing format. When the last
group is cleared or removed, the next save writes the format the remaining records
need, such as 85 for a drawing with circular-arc edges, 83 for reference intent,
80 for a driving dimension, 72 for solder mask entries or 70 for a copper zone on
several layers. Copies and pastes leave it behind. **Cut** refuses a selection with a grouped via, because the cut would
lose its group; use **Move** to relocate grouped vias. Locked vias refuse group
changes. While the board stores circular copper or teardrops, both commands are unavailable, as other via edits are. There
is no editor control for stitch groups yet; use the commands.
