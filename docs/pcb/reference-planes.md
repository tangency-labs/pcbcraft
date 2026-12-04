# Author board reference planes and inspect retained fill

In the native editor, use **Board Setup → Reference planes** to save board-local expectations. They are separate from physical copper and can be used on any copper role. The browser preserves these records when opening and saving projects, but does not show the reference-authoring page or its generation controls.

- **Plane defaults** name one active registered net per selected copper layer. If ordinary zones on that layer specify a different net, Setup warns without changing those zones. A stackup role or a default never creates a zone, changes zone options, or establishes electrical continuity.
- **Reference profiles** save named above/below layer and net choices for selected signal layers. Above means toward front and below means toward back, not necessarily the nearest layer. Names can change without changing identity. Saving a profile here does not assign it to signal nets, differential pairs or groups in the schematic, and does not check copper.
- Review and reaffirm an affected binding after a meaningful net split even if its ID survived. Review applies only to the selected binding and current branch resolution. Historical reviews from a different branch or without exact evidence do not authorize it. If a selected net is inactive, replace or clear it. When removing a layer, revise its affected references in the same Board Setup transaction.

## Generate an ordinary zone

After saving a plane default, select its layer and **Preview** under **Generate plane zone**. The proposal is a fixed rectangular envelope of the current resolved, closed board stock. Review normal zone settings before creating it; changing an option requires another preview. Normal fill clips the zone to stock, cutouts, edge clearances, keepouts and other copper. Expanding stock does not resize the saved zone. Edit it directly in Layout if the desired envelope changes.

Generation refuses to create on a layer with existing zones. When the same rectangle, net and options already exist, it can confirm without editing, even on a board with circular tracks. Any unresolved zone net on the selected layer blocks even this confirmation until reviewed in Properties. For mixed or split planes, use ordinary zones with the intended boundaries and holes. Generation neither rewrites existing zones nor creates priority exceptions.

Confirmation does not fill copper or certify connectivity. The editor follows its usual automatic fill policy; after **Remove pours**, use **Pour copper** to resume. The setup edit and actual zone creation are separate Undo steps. An unchanged confirmation does not add an Undo step.

For automation use `pcb.preview_plane_zone`, then `pcb.apply_plane_zone` with the same board, layer, options and expected revision plus the returned acceptance value. The review is tied to the current opening and source; it is not reusable across sessions or revisions. See [native project storage](../formats/native-project-storage.md#current-board-records) for the persisted records and [ordinary zones](copper-zone-outlines.md) for editing and refill.

## Inspect retained zones in Layout or through MCP

In the native editor, select one straight track and open **Layout → Analyze → Reference copper**. Choose a saved profile or a temporary layer and net, then **Check reference copper**. Reveal a reported range on the selected reference layer without changing the selected track. After a board edit or repour, run the check again before relying on its earlier evidence.

Use `pcb.check_reference_copper` in native live or headless MCP with the board ID, a straight track ID, the expected revision, and exactly one of a saved `profile` or explicit `references` with `above`, `below`, or both. An explicit side is an object with `layer` and `net` IDs. The only supported method is `zone_fill`, also the default.

An evaluated row projects the track footprint onto the named layer. A known zone-free layer needs no refill; a layer with zones requires current retained fill. Pending describes the observed state, not a future verdict. Suppressed, failed, or unresolved fill is not evidence that copper is absent. Reported bounds and component witnesses describe the modeled retained regions, not terminal continuity or high-frequency return. The browser does not provide this inspection card or its native worker. The check does not analyze finished openings or transitions.
