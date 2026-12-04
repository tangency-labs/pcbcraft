# Editor-control automation coverage

This checklist tracks [#413](https://github.com/tangency-labs/pcbcraft/issues/413).
A control is covered when `ui.handles` publishes its visible target and
`ui.at` resolves it by a unique name. Tests use the published targets through
the ordinary input queue. Check disabled state, clipping, and changes to layout
tokens where the control’s presentation can change.

| Editor area | Current coverage and remaining checks |
| --- | --- |
| File actions | File commands, saved layout submenus, app-owned Open and Save As choices, Archive Folder, unsaved-change actions, and definition document actions have scoped names. Tests exercise layout activation, Save As cancellation, and Rename Project. Rename and Close Project report disabled on Home without a project. |
| Ribbon, overflow, and context menus | Ribbon tools, quick actions, group menus, tabs, the horizontal command scroll area, and the workspace picker have named targets. The refill regression uses both the Board toolbar and its menu. Main board, schematic, and routing canvas menus, schematic net label, text and hierarchy menus, definition vertex actions, and split/detached pane menus have scoped names. The regression verifies symbol Rotate and route Cancel, including disabled Finish. The Symbol Editor's View toggle `toolbar:View:Pin types` is switched off and on through named input. |
| Browser rows | Named rows and disclosures cover project, sheet, board, and selectable object rows. The project Browser collapse control uses the active view's scope. Definition Browser rows use the authoring view, unit and primitive identity. Regressions cover collapsing, folding, symbol selection, and sheet-scoped context actions, including an unavailable Delete and the Paper submenu. |
| Parts Catalog | Named search, library filters, rows, package and manufacturer choices, and Place are exercised in both presentations. Dock controls, density and position choices, and existing-unit entries are named. The Preferences filter form uses native category and parameter identities and named confirmation controls. |
| Properties | Footprint pose, pad geometry, layer and aperture overrides, copper fields, and zone settings have scoped names. Regressions verify Apply, draft isolation, and exact Undo. Schematic symbol, text and net label forms include stable view and object scopes. Symbol field appearance uses the field ID, and wire appearance and bulk assignments use typed net selections. Paper and frame selectors and sheet and project parameters use the active view and sheet identity. Definition forms expose unit and primitive fields, pad stacks and courtyard vertices. Regressions exercise sheet and project Revision fields, one paper change, wire appearance Apply and deselection, and a definition edit. |
| Layers | Named targets cover physical-layer activation, visibility and color, group disclosures, and toolbar actions. Layer and net color dialogs expose Hex, Apply, Reset and Cancel under the color target. The shared Craft picker supplies named format, channel, saturation/value, hue, copy, and recent color controls. Regressions cover format changes, popup dismissal and hidden channel targets. |
| DRC results | Each listed finding publishes `board_drc:{view}:finding:{index}`, scoped to the view that owns the card and the row's position in the displayed report. Out-of-date rows stay listed with disabled targets. The regression clicks a track-width finding through named input, then checks the selection, framing and an unchanged project, and that an edit disables the target. |
| Selection filters | Category, All items, and Reset targets are scoped to the current view. The board regression exercises category changes, an unavailable category, and a collapsed card. |
| App-owned editing dialogs | Board Setup page navigation, copper count, layer names and use toggles, and footer actions have handles. The regression verifies draft cancellation, disabled layer toggles, and Apply. Track and via sizes, via net search, New Zone, physical stackup, silkscreen, technical layers, Materials, Profiles, Board Defaults, and Net Classes have named controls. Sheet and hierarchy edits, Move to New Sheet, Clean Up Wires, annotation, Update PCB and Output Setup expose their fields and actions. Review rows are scoped to the captured report. Footprint assignment uses pinned revisions and terminal and pad keys. Definition publishing uses library source IDs. Pin-table staging, remap and courtyard generation use the active definition document. The pin table names each cell by row and column (`library_pin_list:pin-{row}:{column}`), each choice option, Add pin, row deletion, Unit, the CSV actions and its footer. Regressions create a board and close its review, select and assign a pinned footprint, and stage a pin table through named input. Another edits a pin name and type, deletes and adds a pin, and applies the pin table as one library edit through named input. |

The board layer and selection-filter regression covers normal and compact
window widths in light and dark themes. The existing automation suite covers
stale layout rejection and the distinction between naming a widget and
projecting a point onto an editor canvas.

Scope exclusions are native OS dialogs, connection and permission consent,
and features the app has yet to implement. Shared semantic commands remain
available for direct document edits.
