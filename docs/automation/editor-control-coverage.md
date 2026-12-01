# Editor-control automation coverage

This checklist tracks [#413](https://github.com/tangency-labs/pcbcraft/issues/413).
A control is covered when `ui.handles` publishes its visible target and
`ui.at` resolves it by a unique name. Tests use the published targets through
the ordinary input queue. Check disabled state, clipping, and changes to layout
tokens where the control’s presentation can change.

| Editor area | Current coverage and remaining checks |
| --- | --- |
| File actions | File commands, saved layout submenus, app-owned Open and Save As choices, Archive Folder, and unsaved-change actions have scoped names. Tests exercise layout activation, Save As cancellation, and Rename Project. Rename and Close Project report disabled on Home without a project. |
| Ribbon, overflow, and context menus | Ribbon tools, quick actions, group menus, tabs, the horizontal command scroll area, and the workspace picker have named targets. The refill regression uses both the Board toolbar and its menu. Main board, schematic, and routing canvas menus, schematic net label, text and hierarchy menus, definition vertex actions, and split/detached pane menus have scoped names. The regression verifies symbol Rotate and route Cancel, including disabled Finish. |
| Browser rows | Named rows and disclosures cover project, sheet, board, and selectable object rows. The project Browser collapse control uses the active view's scope. Regressions cover collapsing, folding, symbol selection, and sheet-scoped context actions, including an unavailable Delete and the Paper submenu. |
| Parts Catalog | Named search, library filters, rows, package and manufacturer choices, and Place are exercised in both presentations. Dock controls, density and position choices, and existing-unit entries are named. The Preferences filter form uses native category and parameter identities and named confirmation controls. |
| Properties | Footprint pose, pad geometry, layer and aperture overrides, copper fields, and zone settings have scoped names. Regressions verify Apply, draft isolation, and exact Undo. Schematic symbol, text and net label forms include stable view and object scopes. Paper and frame selectors and sheet and project parameter fields use the active view and sheet identity. The sheet regression checks collapse, independent Revision fields, and a single paper change. Audit the remaining appearance, hierarchy and definition inspectors. |
| Layers | Named targets cover physical-layer activation, visibility and color, group disclosures, and toolbar actions. The regression folds a group, opens a swatch, and restores visibility. |
| Selection filters | Category, All items, and Reset targets are scoped to the current view. The board regression exercises category changes, an unavailable category, and a collapsed card. |
| App-owned editing dialogs | Board Setup page navigation, copper count, layer names and use toggles, and footer actions have handles. The regression verifies draft cancellation, disabled layer toggles, and Apply. Track and via size controls expose presets and custom dimensions. The regression checks a preset and a custom via size without changing the project. Via net search and choices use typed net identities, with disabled confirmation tested after filtering. New Zone exposes net and shape choices. Physical stackup and silkscreen fields have names. The stackup regression checks invalid thickness and a single undoable Apply. Technical layer creation, Materials drafts and revisions, and Profiles controls have scoped handles. A regression stages a technical layer and material, verifies profile entry, then applies once and checks Undo. Board defaults use scoped rule keys and retain disabled built-in fields and invalid Apply. Net Classes pages, definitions, assignments, and voltage requirements have named controls. The regression saves and assigns a class and checks the voltage declaration gate. Audit other dialogs. |

The board layer and selection-filter regression covers normal and compact
window widths in light and dark themes. The existing automation suite covers
stale layout rejection and the distinction between naming a widget and
projecting a point onto an editor canvas.

Scope exclusions are native OS dialogs, connection and permission consent,
and features the app has yet to implement. Shared semantic commands remain
available for direct document edits.
