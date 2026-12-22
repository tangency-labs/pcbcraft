# Author board reference planes

In the native editor, use **Board Setup → Reference planes** to save board-local expectations. They are separate from physical copper and can be used on any copper role. The browser preserves these records when opening and saving projects, but does not show the reference-authoring page.

- **Plane defaults** name one active registered net per selected copper layer; they are authored through the setup command and MCP. A stackup role or a default never creates a zone, changes zone options, or establishes electrical continuity. A stackup role or a default never creates a zone, changes zone options, or establishes electrical continuity.
- **Reference profiles** save named above/below layer and net choices for selected signal layers. Above means toward front and below means toward back, not necessarily the nearest layer. Names can change without changing identity. Saving a profile here does not assign it to signal nets, differential pairs or groups in the schematic, and does not check copper.
- Review and reaffirm an affected binding after a meaningful net split even if its ID survived. Review applies only to the selected binding and current branch resolution. Historical reviews from a different branch or without exact evidence do not authorize it. If a selected net is inactive, replace or clear it. When removing a layer, revise its affected references in the same Board Setup transaction.

A saved profile also feeds the [reference copper check](reference-copper-check.md): select a straight track and choose the profile instead of a manual layer and net, and the check reports against the profile's saved sides. A side whose saved binding needs review reports that review state instead of coverage evidence; other sides of the same profile still check.

Use `pcb.set_board_setup` with `reference_intent` to author or clear the records through MCP; omitted preserves the saved intent and an empty object clears it. `pcb.preview_board_setup` inspects the proposed change and never saves it. `review_reference_bindings` explicitly reaffirms only the listed bindings after reviewing their current net branches. See [native project storage](../formats/native-project-storage.md#reference-intent) for the persisted records.

## Generate a full-board zone

In **Board setup → Reference planes → Create zone**, pick a copper layer and a plane net, then **Preview whole-board zone**. A saved, reviewed plane default on the layer prefills the net; no default is required to generate. MCP callers can pass the `net` of `pcb.preview_plane_zone` directly, or omit it to use the layer's reviewed default. The proposal is a fixed rectangular envelope of the current resolved, closed board stock. Review normal zone settings before creating it; the preview lists them, including the minimum copper width (0.15 mm in a new zone). Changing an option requires another preview. Normal fill clips the zone to stock, cutouts, edge clearances, keepouts and other copper. Expanding stock does not resize the generated zone. Edit it directly in Layout if the desired envelope changes.

Generation refuses to create on a layer with existing zones. When the same rectangle, net and options already exist, it can confirm without editing. Boards with circular tracks are supported. Any unresolved zone net on the selected layer blocks even this confirmation until reviewed in Properties. For mixed or split planes, use ordinary zones with the intended boundaries and holes. Generation neither rewrites existing zones nor creates priority exceptions.

Confirmation does not fill copper or certify connectivity. The editor follows its usual automatic fill policy; after **Remove pours**, use **Pour copper** to resume. The setup edit and actual zone creation are separate Undo steps. An unchanged confirmation does not add an Undo step.

For automation use `pcb.preview_plane_zone`, then `pcb.apply_plane_zone` with the same board, layer, options and expected revision plus the returned acceptance value. The review is tied to the current opening and source; it is not reusable across sessions or revisions. See [ordinary zones](copper-zone-outlines.md) for editing and refill.
