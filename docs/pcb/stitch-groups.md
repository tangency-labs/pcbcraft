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
changes. While the board stores teardrops, both commands are unavailable. There
is no editor control for stitch groups yet; use the commands.

`pcb.stitch_zones` fills the overlapping retained copper of same-net zones on different
layers with stitching vias in one group. Vias are placed on a grid at the requested pitch,
only where the whole via lies inside every zone's filled copper. A site whose via would add
a design-check finding is skipped and reported, so the stitched vias keep the check clean.
The placement report lists only the vias placed by that request, whereas
`pcb.remove_stitch_group` deletes every via on the board carrying that `group` UUID,
including earlier vias already assigned to it. Choose a fresh group UUID that no existing
via carries if you want `pcb.remove_stitch_group` to remove only that batch, or use
**Undo** to revert only that placement step. Pour copper first if pours were removed.
Both placed and skipped sites are reported row by row (increasing Y, then X).
With `dry_run: true`, each proposed via has only its position (`at`). Applying the same
request at the same revision returns those positions with the new via IDs (`id`).

`pcb.fence_route` places one or two rows of ordinary grouped shielding vias along a routed
track chain (straight segments and/or circular arcs) or an active differential pair at exact
centerline offset (`offset_nm`) and row-measured pitch (`pitch_nm`). For a differential pair,
rows are placed strictly on the outward sides of the coupled legs, never between them. Every
surviving batch is checked by the shared incremental design check (including circular copper
and zone fill when zones are present) so placed vias never join different nets or add findings.
A board with fewer than two copper layers, such as a
[single-copper metal-base board](board-materials.md#single-copper-metal-base), is refused.
Skipped sites are reported with their rule, `dry_run` previews without editing, and the whole
fence can be removed at once with `pcb.remove_stitch_group`.
