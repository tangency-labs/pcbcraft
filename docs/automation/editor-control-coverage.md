# Editor-control automation coverage

This checklist tracks [#413](https://github.com/tangency-labs/pcbcraft/issues/413).
A control is covered when `ui.handles` publishes its visible target and
`ui.at` resolves it by a unique name. Tests use the published targets through
the ordinary input queue. Check disabled state, clipping, and changes to layout
tokens where the control’s presentation can change.

| Editor area | Current coverage and remaining checks |
| --- | --- |
| File actions | Shared menu targets exist. Audit File actions across project states and verify navigation through the menu by name. |
| Ribbon, overflow, and context menus | Ribbon tools, group menu triggers, and tabs have shared targets. The refill regression uses both the Board toolbar and its menu. Audit overflow and context rows, including repeated actions and disabled entries. |
| Browser rows | Named rows and disclosures cover project, sheet, board, and selectable object rows. The regression tests folding and symbol selection. Audit row context menus and panel header actions. |
| Parts Catalog | Named search, library filters, rows, package and manufacturer choices, and Place are exercised in both presentations. Named dock controls and existing-unit entries are available. Verify density, popup position choices, and the filter form. |
| Properties | The footprint modal exposes pose fields and Apply. The regression verifies a draft side change and commit. Pad modal actions are named. Audit remaining fields and inspectors, including track, via, and zone properties. |
| Layers | Named targets cover physical-layer activation and visibility, Board setup, and the ratsnest toggle. Group disclosures, swatches, and the rest of the toolbar still need verification. |
| Selection filters | Category, All items, and Reset targets are scoped to the current view. The board regression exercises category changes, an unavailable category, and a collapsed card. |
| App-owned editing dialogs | Audit app-owned dialog fields and actions, including board setup, track/via, and zone editing. |

The board layer and selection-filter regression covers normal and compact
window widths in light and dark themes. The existing automation suite covers
stale layout rejection and the distinction between naming a widget and
projecting a point onto an editor canvas.

Scope exclusions are native OS dialogs, connection and permission consent,
and features the app has yet to implement. Shared semantic commands remain
available for direct document edits.
