# Author board reference planes

In the native editor, use **Board Setup → Reference planes** to save board-local expectations. They are separate from physical copper and can be used on any copper role. The browser preserves these records when opening and saving projects, but does not show the reference-authoring page.

- **Plane defaults** name one active registered net per selected copper layer. If ordinary zones on that layer specify a different net, Setup warns without changing those zones. A stackup role or a default never creates a zone, changes zone options, or establishes electrical continuity.
- **Reference profiles** save named above/below layer and net choices for selected signal layers. Above means toward front and below means toward back, not necessarily the nearest layer. Names can change without changing identity. Saving a profile here does not assign it to signal nets, differential pairs or groups in the schematic, and does not check copper.
- Review and reaffirm an affected binding after a meaningful net split even if its ID survived. Review applies only to the selected binding and current branch resolution. Historical reviews from a different branch or without exact evidence do not authorize it. If a selected net is inactive, replace or clear it. When removing a layer, revise its affected references in the same Board Setup transaction.

A saved profile also feeds the [reference copper check](reference-copper-check.md): select a straight track and choose the profile instead of a manual layer and net, and the check reports against the profile's saved sides. A side whose saved binding needs review reports that review state instead of coverage evidence; other sides of the same profile still check.

Use `pcb.set_board_setup` (or `pcb.preview_board_setup`) with `reference_intent` to author or clear the records through MCP; omitted preserves the saved intent and an empty object clears it. `review_reference_bindings` explicitly reaffirms only the listed bindings after reviewing their current net branches. See [native project storage](../formats/native-project-storage.md#reference-intent) for the persisted records.
