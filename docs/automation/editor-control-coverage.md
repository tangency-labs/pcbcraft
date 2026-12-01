# Editor-control automation coverage

This checklist tracks [#413](https://github.com/tangency-labs/pcbcraft/issues/413).
A control is covered when `ui.handles` publishes its visible target and
`ui.at` resolves it by a unique name. Tests use the published targets through
the ordinary input queue. Check disabled state, clipping, and changes to layout
tokens where the control’s presentation can change.

| Editor area | Current coverage and remaining checks |
| --- | --- |
| File actions | Named File and Rename Project open the rename form and commit one edit. Rename and Close Project report disabled on Home without a project. File actions and saved layout submenus have scoped names. The test activates a layout and verifies that the sole layout cannot be deleted. Audit the remaining file workflows. |
| Ribbon, overflow, and context menus | Ribbon tools, group menu triggers, and tabs have shared targets. The refill regression uses both the Board toolbar and its menu. Group menu rows carry the group name and publish disabled actions. Main board, schematic, and routing canvas menus have scoped names. The regression verifies symbol Rotate and route Cancel, including disabled Finish. Audit remaining overflow and specialized menus. |
| Browser rows | Named rows and disclosures cover project, sheet, board, and selectable object rows. Regressions cover folding, symbol selection, and sheet-scoped context actions, including an unavailable Delete and the Paper submenu. Audit panel header actions. |
| Parts Catalog | Named search, library filters, rows, package and manufacturer choices, and Place are exercised in both presentations. Named dock controls and existing-unit entries are available. Density and position choices have names. Audit the filter form. |
| Properties | The footprint modal exposes pose fields and Apply. The regression verifies a draft side change and commit. The pad modal and inline pad inspector name default geometry, layer and aperture overrides, and Apply/Reset. The regression verifies aperture scoping, draft isolation, and exact Undo. Inline footprint transforms and selected copper fields have scoped names. The copper regression verifies that stale selection handles disappear and locking disables Width. Audit other inspectors. Named zone options include net, layer, priority, clearance, thermal settings, and island policy. The priority regression verifies one edit and exact Undo. |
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
