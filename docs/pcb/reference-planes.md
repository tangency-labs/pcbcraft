# Reference planes and copper coverage

A layer's **Signal**, **Plane** or **Mixed** role describes its intended use. It does not determine its net, create copper, or establish an electrical connection. A board-local plane default is an explicit whole-layer expectation. Split or mixed layers still use ordinary [editable copper zones](copper-zone-outlines.md) to assign each region. Changing a default does not retarget any existing copper.

## Configure and realize a reference plane

1. Open **Board Setup → Reference planes**. In **Plane defaults**, choose the layer and an active registered net. In **Reference profiles**, name a profile and map the signal layers it supports to an explicit reference layer and expected net above, below, or both. Above means toward front in the physical stack; it does not mean the nearest layer. Apply these authored choices together with other setup edits. Layer and net names are presentation only; their identities are retained on rename.
2. To realize a saved default, use **Generate plane zone** and review the proposed ordinary zone before creating it. The proposal is a fixed rectangular envelope of resolved board stock. Normal fill clips it to the outline, stock cutouts, edge clearance, keepouts, and other copper. If the board expands beyond the envelope, review and resize the editable zone; no constraint silently changes its outline. Generation refuses unresolved stock and competing zones at the same or lower priority. It never rewrites existing zones or their priorities.
3. Check or pour copper in Layout. A successful generation says a zone record exists, not that it is already filled or connected. Generation follows the existing automatic fill policy; if you used **Remove pours**, explicit **Pour copper** is required to resume. Zone additions and setup edits are separate Undo steps.

## Check and locate a gap

On the native desktop select one straight track and open **Analyze → Checks → Reference copper**. Choose a profile and select **Check reference copper**. Use a result row to locate a gap, then edit the route or the ordinary zone and run the check again. The query and the result are read-only. You can also check the same track/profile via headless or native live MCP. The browser does not expose this Layout checker.

The check compares the entire authored track projection (width and rounded ends) against current, retained zone-fill geometry on each requested reference layer. It distinguishes absent expected-net fill, other-net zone fill, and areas with no zone fill within the modeled projection. It does not include every non-zone conductor (for example a routed ground strip) as reference material. Distinct retained components, including islands without a modeled pad/track/via connection, are evidence rather than proof of an adequate return path. A covered result does not connect anything, select a return anchor, or qualify a via transition, impedance or signal integrity. DRC can be clean while the locally expected copper is missing.

No current fill, unresolved identities, geometry refusals and bounded work exhaustion are not passing or failing coverage results. Refill, removing pours, editing and reopening can invalidate a report even if the authored revision hasn't changed. Request a fresh report after a fill change.

## Shared commands

- `pcb.set_board_setup` and `pcb.preview_board_setup` take optional `reference_intent` with `plane_defaults` and `profiles`. Omit it to keep the current board intent; pass `{}` to clear. Inspect board-owned settings via `inspect_project` under the addressed `project.boards[]` entry. Portable setup profiles do not carry these board-local mappings.
- `pcb.preview_plane_zone` accepts `board`, `layer`, `expected_revision` and optional ordinary `options`. `pcb.apply_plane_zone` repeats those inputs plus the exact `acceptance` from the preview. A changed review, setup or opening requires a new preview. The digest confirms the plan, not permission to edit.
- `pcb.check_reference_copper` takes `board`, straight `track` UUID, board-local `profile` UUID and `expected_revision`. It does not schedule a fill. The envelope identifies the checked opening and revision, and the report identifies the fill generation when available. Witness boxes in board nanometres bound the analytic regions; their centers are navigation targets, not an electrical measurement.

Schematic-authored reference requirements can be bound separately when that shared rule authoring path is available. Selecting a board profile for inspection does not persist an implicit signal assignment.
