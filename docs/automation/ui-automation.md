# UI automation

The native live MCP connection can locate named controls and send pointer,
keyboard and text input through the editor's ordinary egui event handling, and
can [take screenshots](#take-a-screenshot) of what the main window presents. This
supports repeatable demonstrations, interaction tests and visual checks. It does
not move the operating system's pointer or record video. Headless sessions and the browser
build do not expose this native input endpoint.

Input targets one native window by its ID: the original window (`window: 0`),
including its split panes, or a detached editor window. Named lookup, layout
tokens and coordinates are window-scoped, and input requires that window's
focus. Window 0 receives input through eframe's raw-input hook. Detached windows
are immediate viewports that eframe renders without that hook, so their input
enters through egui's plugin input hook, which runs before the window's pass
processes input. Both apply the same checks and cancellation rules. Where the
platform embeds detached editors in the main window, input to them is refused;
send it to window 0 instead.

Enable the connection through **Help → Connect AI assistants…**, as described in
[the MCP guide](../mcp.md#live-mcp-in-the-desktop-editor). Use `inspect_editor` to
find the intended window ID, then `list_commands` with `filter: "ui."` to discover
the schemas. These commands run through the existing MCP `execute` tool and
require the existing local connection token. Geometry is collected only after a
UI query opts in; if the first call reports that geometry is not ready, wait for
the window to paint and retry the query.

When a document or window command is refused because a dialog is open, its error
`details.dialog` and `inspect_editor`'s `dialog` give the dialog's `kind`, `window`
and, for dialogs that publish one, a `dismiss` target. Click that target in that
window to close the dialog without applying it, or locate the dialog's own controls
with `ui.handles`, then retry the command. Every dialog has a dismiss target except
the Add library action menu, which Escape (`ui.key` in its window) closes, and a KiCad
import while it loads: UI input waits for the file job, so stop it with `file.abandon`
and the reported `abandon_operation`. A finished import report also gives `close_command`
(`file.close_import_report`), which closes it without UI input when the window lacks focus. Simple dialogs scope their buttons
by kind, such as `dialog:rename_project:ok` and `dialog:rename_project:cancel`, so
`ui.handles` with prefix `dialog:<kind>:` lists them; dialogs bound to a view or
document name their Cancel from that identity. See
[the MCP guide](../mcp.md#live-mcp-in-the-desktop-editor) for the fields.

## Locate a control

```json
{"name":"execute","arguments":{"command":"ui.handles","params":{"window":0,"prefix":"toolbar:Connect:"}}}
```

The response contains this window's visible named targets, their enabled state,
center coordinates and clipped rectangles. Responses identify the contract as
`schema: "pcbcraft-ui/1"`. The `layout` value changes when the
published geometry or input destination changes. An optional matching `layout`
on an input call rejects coordinates obtained from an older layout.

Names currently cover ribbon actions (`toolbar:Connect:Wire`,
`toolbar:Connect:Bus`, `toolbar:Connect:Bus entry`), ribbon group
menus (`toolbar:Connect:menu`), ribbon tabs
(`tab:View`), menu triggers/rows (`menu:File`), common button and checkbox adapters
(`button:OK`, `checkbox:…`), named search/property fields (`field:…`) and the
uncovered region of each project canvas (`canvas:VIEW_ID`); use `ui.project` for
points inside a canvas. Names are explicit
host aliases, not image recognition or persisted electronics identities. Some
specialized controls do not yet publish names; use the returned list rather than
assuming every visible widget has one. Closed popups and scrolled-out controls
are absent. Fully covered targets are excluded, and disabled targets remain
inspectable but cannot be selected by name.

### Folded ribbon commands

The ribbon fits its commands to the window's width. On a narrow window a group
can show fewer buttons, collapse to a single button, or move into the **»**
menu at the end of the row. A command keeps its name, such as
`toolbar:Board:Pour copper`, in every layout. While it has no button on the
row, `ui.handles` lists it under `folded` rather than `handles`, with its
enabled state and the visible control that reveals it:

```json
{"handles":[…],"folded":[{"name":"toolbar:Board:Pour copper","enabled":true,"reveal":"toolbar:Board:menu"}]}
```

`reveal` is the group's caption (`toolbar:GROUP:menu`) or, for a group in the
**»** menu, `toolbar:more`. A collapsed group's button is
`toolbar:GROUP:collapsed`; it opens the same drop-down as the caption.

`ui.click` on a folded name reveals and clicks it in one operation: the editor
opens the group's drop-down (for a group in **»**, the drop-down opens at the
**»** button) and then clicks the command's row once a paint shows it. The
operation completes like any other click: poll `ui.inspect` until its ticket
reports `completed` or `cancelled` before sending the next input. A folded
command that is disabled is refused, as a disabled button is. `ui.at` and the
other input commands do not reveal; their error names the control to open
first. While a drop-down or the **»** flyout is open, each command row is
`toolbar:GROUP:menu:ACTION`; a folded command's row also carries the command's
own name. A command whose button is still on the ribbon keeps that name on the
button, so select its row by the menu name. A group with an inline control, such
as a grid field, is one row in **»** named `toolbar:GROUP:menu` (labelled
`GROUP…`); clicking it opens that group's drop-down with the control.

`ui.at` takes `window` and `handle`, returning the enabled target's `x`, `y` and
`layout`. Missing or duplicate names produce errors. Identical names in separate
windows are independent; duplicate names within one window are ambiguous.

Selection filter handles use `selection_filter:VIEW_ID:KEY`. Use the view ID
from `inspect_editor` and a key such as `tracks`, `symbols`, `all` or
`reset`. Unavailable categories such as board `dimensions` are reported as
disabled. Collapsing the card removes its controls from the target list.

Each pane's navigation bar publishes `canvas_navigation:VIEW_ID:ACTION`, where
`ACTION` is `zoom_out`, `zoom_in`, `fit` or `zoom_selection`; a button folded
into **More** keeps its name and appears once **More**
(`canvas_navigation:VIEW_ID:more`) is open. **Zoom to selection** exists only on
schematic, PCB and 3D Render canvases and is reported as disabled while the view
has no selection; a 3D Render pane counts the parts it outlines. A click acts on that view's camera without focusing its pane.

In PCB Layout, `board_layer:VIEW_ID:LAYER_ID:activate` sets the active layer,
`board_layer:VIEW_ID:LAYER_ID:visibility` toggles its visibility, and
`board_layer:VIEW_ID:LAYER_ID:color` opens its color editor.
Use the physical layer ID from board inspection, including when two layers
have similar display names. The Layers card also publishes
`board_layers:VIEW_ID:setup`, `net_names`, `net_colors`, `show_all`,
`isolate_active`, `dim_inactive`, and `ratsnest` and `force_vectors` when accepted
connectivity is available.
Groups expose `board_layers:VIEW_ID:group:KEY`, for example `group:copper`.

In Board Setup, use `board_setup:page:KEY` to open a page. Open
`board_setup:page` first when the compact chooser is present. On Layers or
Physical stackup, open `board_setup:copper_count` and choose a number with
`board_setup:copper_count:4`, for example. Catalog rows use
`board_setup:layer:LAYER_ID:name` and `board_setup:layer:LAYER_ID:use`.
The footer exposes `button:Apply board setup` and `button:Cancel`. Other
pages can have a different primary action, such as `button:Apply board defaults`.

On Physical stackup, copper rows use
`board_setup:stackup:copper:LAYER_ID` and dielectric rows use
`board_setup:stackup:dielectric:STRATUM_ID`. Append `:select` to open row
details or `:thickness` to edit the thickness. The selected row exposes
`:tolerance` for copper or dielectric thickness tolerance. Finished board values use
`board_setup:stackup:finished_thickness` and `board_setup:stackup:finished_tolerance`.
Layer memberships use
`board_setup:stackup:group:GROUP_ID:member:LAYER_ID`. Silkscreen fields use
`board_setup:silkscreen:text_height`, `stroke_width`, and `pad_clearance`.

The technical layer form uses `board_setup:new_layer:name`, `purpose`,
`side`, and `add` under the same prefix. Open the choosers for keys such as
`purpose:mechanical` and `side:back`. Profiles publishes
`board_setup:profiles:name`, `import`, and `export`, plus
`board_setup:profiles:ipc2581:name`, `import`, `export`, `discard` (while
an IPC-2581 preview is staged) and `refresh` (when that review is stale). These handles reach the profile and IPC-2581
controls in PCBcraft. The file picker belongs to the OS.

On Materials, use `board_setup:materials:add` or choose a named starter
family such as `board_setup:materials:starter:fr4`. Saved material actions
are scoped to `board_setup:materials:MATERIAL_ID:REVISION`, and a material
draft uses `board_setup:materials:edit:MATERIAL_ID:REVISION`. Open
`technical` and then `conditions` to discover their draft fields. Use
`button:Save material to draft` before applying the board setup.

Board Defaults fields use `board_rules:VIEW_ID:BOARD_ID:PROPERTY`, with
the same property keys as the rule command, such as `clearance_nm`. The
same prefix exposes `builtin` and `revert` when available. Built-in values
remain visible as disabled fields.

Net Classes pages use `net_classes:VIEW_ID:page:KEY`, with `classes`,
`net`, and `voltage` as page keys. If the page chooser is used, open
`net_classes:VIEW_ID:page` first. Class definitions are scoped to their
class ID or `new` while drafting. Zone connection rows add
`net_classes:VIEW_ID:definition:CLASS:thermal:SETTING:enabled` and `:value`,
with `connection`, `thermal_gap_nm` and `spoke_width_nm` as settings; open the
connection value to reach `:value:thermal`, `:value:solid` and `:value:none`.
Net and voltage choices use their
electrical identities. Discover the exact handles with `ui.handles` after
opening each chooser. `net_classes:VIEW_ID:class:delete` deletes the chosen class; when
nets use it, `class:rebind` with `class:rebind:CLASS_ID` rows, `class:delete:confirm` and
`class:delete:cancel` appear under the same prefix. The standalone Rules window is resized with
`dialog:rules:resize:left`, `right`, `bottom`, `bottom_left` and `bottom_right`, and
`dialog:rules:cancel` is its Cancel button, or Close when nothing is unsaved.
From the standalone Rules modal, `net_classes:VIEW_ID:pairs`
opens Differential pairs, which exposes `differential_pairs:VIEW_ID:filter`,
`pair`, `new`, `remove`, `mark_reviewed`, `name`, `positive`, `negative`, and
`discard`, with chooser rows keyed by pair or persistent net UUID.

Matching groups opens from `toolbar:Checks:Matching Groups` on the PCB Analyze
tab, or `net_classes:VIEW_ID:matching_groups` in Rules. It exposes
`matching_groups:VIEW_ID:group:GROUP_ID` rows, `new`, `remove`, `name`,
`filter`, `add_net`, `add_pair`, `member:MEMBER_KEY` rows of the selected
members, `remove_member`, `tolerance`, `basis`, `reference`, `skew:enabled`,
`skew`, `discard` and the report's `report:MEMBER_KEY` rows, plus
`dialog:matching_groups:primary` (Apply) and `dialog:matching_groups:cancel`.
`reference` is drawn only on the reference basis or while the draft names a
reference, and `skew:enabled` and `skew` only while the draft lists a pair.
Member keys are `net:UUID`, `pair:UUID` or
`path:FOOTPRINT:PAD:FOOTPRINT:PAD`; `add_net:NET_UUID` and `add_pair:PAIR_UUID`
are the chooser rows, `basis:longest` and `basis:reference` the basis choices,
and `reference:none` or `reference:MEMBER_KEY` the reference choices.
The group rows, `new`, `remove` and the `report:` rows are in the left column
and the setup controls in the right; each column scrolls on its own, so a
`ui.scroll` reveals a control only when its target is in the same column. The
window opens scrolled to the top.

Routing sizes use `routing_size:VIEW_ID:width` and
`routing_size:VIEW_ID:via` in the Layout ribbon, and while the route tool is armed
the text field `routing_size:VIEW_ID:corner_radius`. Open the two sizes to discover
`preset:WIDTH_NM` or `preset:PAD_NM:DRILL_NM` choices and the `custom` action.
The custom form exposes `value` for width, or `pad` and `drill` for a via.
It also exposes `save_preset`, `use`, and `cancel` under the same prefix.

The via net picker opens from `field:Via placement net` while placing vias,
or `field:Via net` for a selection. Use `via_net:search`,
`via_net:automatic`, and the visible `via_net:net:NET_KEY` rows.
A net key is its saved UUID or its JSON derived target. Choose
`button:Use net` to confirm. With no choice selected, the action is disabled.

On desktop, Follow Board Edge opens from `toolbar:Route:menu` and
`toolbar:Route:menu:Follow Board Edge`. The browser keeps this item disabled;
`pcb.plan_edge_route` is unavailable there. The desktop dialog exposes
`board_edge_route:outline` with `board_edge_route:outline:DRAWING_ID`
choices, `board_edge_route:edge`, `board_edge_route:side:left`,
`board_edge_route:side:right`, `board_edge_route:from`,
`board_edge_route:to`, `board_edge_route:width`, `board_edge_route:offset`,
and the `button:Preview edge route`, `button:Place edge route`, and
`button:Cancel` actions. Place remains disabled until a current preview
succeeds.

New Zone exposes `new_zone:net` with choices under `new_zone:net:NET_KEY`,
`new_zone:rectangle`, and `new_zone:draw`. Selected zones use
`zone_properties:VIEW_ID:ZONE_ID:KEY`. Discover visible fields with
`ui.handles`. Examples include `priority`, `layers`, `connection`,
`clearance_override`, `remove_unconnected_islands`, and
`unconnected_island_area_limit`, which is listed only while
`remove_unconnected_islands` is off. The `layers` multi-select lists one checkbox per copper
layer as `zone_properties:VIEW_ID:ZONE_ID:layers:LAYER_ID`, in stack order; each
toggle commits one edit while the list stays open. A zone keeps at least one layer:
clicking its only checked layer changes nothing and does not advance the revision,
so check the new layer before clearing the old one. Text edits follow the same commit and cancel rules
as manual input.

For zone refill in PCB Layout, use `toolbar:Board:Pour copper` in the Layout
tab, or open `toolbar:Board:menu` and choose `toolbar:Board:menu:Pour copper`.
Ribbon group menus use `toolbar:GROUP:menu:ACTION` for their rows. Saved output
recipes in the Fabrication menu use `toolbar:Fabrication:menu:recipe:RECIPE_ID`
so recipe display names stay independent of menu identity; folded, a recipe's
command name is `toolbar:Fabrication:recipe:RECIPE_ID`.
On a narrow window, `toolbar:Board:Pour copper` may be
[folded](#folded-ribbon-commands); clicking that name still runs it.
Open `toolbar:workspace` to discover workspace rows by workspace ID,
including beside and window actions where offered.

Canvas context menus use `canvas_menu:VIEW_ID:CONTEXT:ACTION`. Open the
menu with a right click on a projected point or the canvas. Contexts include
`board`, `route`, `schematic`, and `schematic_tool`. Schematic symbol and wire
menus include the object ID, and wire menus also include the segment index.
Use `ui.handles` to discover the current menu actions and their availability.
A multi-object schematic selection with two or more symbols adds the
`canvas_menu:VIEW_ID:schematic:Align` submenu; open it to reach rows named
after the Modify menu choices, such as
`canvas_menu:VIEW_ID:schematic:Align:Align to Left`.
Over a pad, copper or airwire with a persistent net, the `board` menu also has
`ratsnest:hide` or `ratsnest:show`, `ratsnest:only` and `ratsnest:all`, for
example `canvas_menu:VIEW_ID:board:ratsnest:only`; `all` is disabled while the
view's filter is in its default state, with no net hidden and no show-only choice.
Over a pad or via it has `test_point:mark`, or `test_point:remove` for one that is
[marked](../pcb/test-points.md#mark-a-single-pad-or-via).
In PCB Layout the Net Inspector publishes `net_inspector:VIEW_ID:net:NET` for each
row and, once the board has accepted connectivity, `net_inspector:VIEW_ID:ratsnest:NET`
for its ratsnest eye, keyed by persistent net UUID, and
`net_inspector:VIEW_ID:ratsnest:all` while the filter is not in its default state.
The Comments card publishes `comments:VIEW_ID:comment:COMMENT` for each listed comment,
`filter:open`, `filter:resolved`, `filter:all`, `markers` and `add` under the same
`comments:VIEW_ID:` prefix, `new_text`, `author`, `create` and `cancel` while a comment is
written, and `reply_text`, `reply`, `resolve` and `delete` for the chosen thread. A bubble on
the canvas is `comment_marker:VIEW_ID:COMMENT`. When several comments are on one point, their bubble
is `comment_markers:VIEW_ID:COMMENT`, named after the oldest, and its menu rows have the
`comment_marker` names.
Net labels, text, and hierarchy objects expose the same view and object
scoping. Hierarchy menus use `canvas_menu:VIEW_ID:schematic:hierarchy:OBJECT`,
where `OBJECT` is `sheet-symbol-N`, or `label-N` for a hierarchical label and
for the parent sheet pin it exposes; a sheet pin's menu offers only `Move`. Split and detached view headers use `pane:VIEW_ID`, with
`:close`, `:dock`, and context menu entries where available.

In schematic Properties, use `properties:VIEW_ID:KIND:OBJECT_ID` to discover
fields for a symbol, text note, net label, or sheet. Sheet parameter fields
include `:parameter:sheet:value:NAME` or `:parameter:project:value:NAME`
under the sheet prefix.
Dismissible workspace cards publish `panel:TITLE:close` on the header ×, including
when collapsed. Use the displayed title, such as `panel:Browser:close` or
`panel:Net Inspector:close`. This leaves existing body actions available when expanded.
Shared workspace card headers have `panel:TITLE:collapse`,
`:position`, and `:drag` targets. Open Position to discover its docking actions.
Browser uses these controls and retains `browser:VIEW_ID:collapse` for compatibility.
Net Inspector, Comments and Pour Inspector use these too. Pour Inspector
collapses through `panel:Pour Inspector:collapse` or the legacy
`pour_inspector:VIEW_ID:collapse` handle and keeps its rows, overview
and close under `pour_inspector:VIEW_ID:`. Resizable panels add `:expand` and
`:reset_size` to the Position menu where they apply.
Wire appearance and bulk class edits use `net_properties:VIEW_ID:` followed
by the typed net selection. Discover the current prefix with `ui.handles`
after selecting the nets. Definition editors use
`definition_browser:VIEW_ID:UNIT` for object selection and
`definition_properties:VIEW_ID:UNIT:OBJECT` for fields. The root
metadata uses `definition` as the object key.

In **Analyze → ERC**, `erc_report:report:REVISION:label:INDEX:show` navigates to the
first placement of a visible, unwaived label-name finding. `INDEX` is zero-based
within `result.label_names.findings` for that report. `erc_report:lone_global_label`
selects the lone global label severity for the next run through
`erc_report:lone_global_label:ignore`, `erc_report:lone_global_label:warning`, or
`erc_report:lone_global_label:error`; the choice applies on `erc_report:run_again`.

Review footers have `board_update:primary`, `board_update:close`,
`annotation_review:primary`, and `annotation_review:close` targets.
Update PCB report actions include the current report identity. Report group
headings use `REPORT:group:errors`, `:warnings`, `:changes` and `:details`.
Rows use `REPORT:row:INDEX:choice`, `REPORT:row:INDEX:probe` and
`REPORT:row:INDEX:action`. The `REPORT:copy` target copies all groups.
Output Setup
recipe fields and actions use `output_setup:VIEW_ID:BOARD_ID:RECIPE_ID`,
with `new` for the unsaved recipe.
Footprint assignment exposes `footprint_assignment:assign`,
`footprint_assignment:close`, and `footprint_assignment:place` when offered.
Component fields include the view and component IDs, and result handles
include the footprint's library, definition ID, and pinned revision.
Terminal mapping options include the pad key. Layer and net color dialogs
expose their Hex field and actions under `board_color:VIEW_ID:BOARD_ID`.
The shared color picker publishes subcontrols under the active color
target's `:picker:` prefix, including `format:hex`, `hex`, and `hue`.

Use `menu:Library` in the definition editor to discover
`definition_library:` actions. The Publish form's destination and mode
use `library_publish:DOCUMENT_ID`. Pin-table and pin-remap fields use
`pin_table:DOCUMENT_ID` and `pin_remap:DOCUMENT_ID`. A pin table's
mapping options use the table's zero-based source column index.

Part documents use `part_document:DOCUMENT_ID`. Reference rows add
`:symbol`, `:category` or `:generic_part`, then `:browse` or `:clear`.
A package's controls use `:package:PACKAGE_ID`, with `:footprint:browse`
and `:details`. Each pad's terminal menu adds `:pad:PAD`; open it to discover
its choices as `:pad:PAD:option:KEY`, where `KEY` is the terminal ID,
`unassigned` or `unconnected`. A menu with more than twelve choices also
publishes its filter field as `:pad:PAD:filter`. Its 3D model row adds `:model` with `:browse`, `:clear`,
`:no_body`, the alignment fields `:offset_x` to `:rotation_z`, `:apply`
and `:reset`. The reference chooser publishes `part_reference_picker:search`,
`:older`, `:primary` and `:cancel`, and each result row as
`part_reference_picker:choice:LIBRARY/ID/rREVISION`.

Open File with `menu:File`. Its actions include `file:project.rename`,
`file:import_artwork`, `file:save_as`, and `file:close_project`. Open `file:layouts` to discover
`file:layouts:LAYOUT_ID` entries. Open an entry to discover actions such as
`file:layouts:LAYOUT_ID:activate` and `file:layouts:LAYOUT_ID:rename`.

Project Browser rows use `browser:VIEW_ID:KEY`, with `:fold` appended
to address a row’s disclosure arrow. Use `project`, `sheets`, and `boards` for
the top groups. Sheet and board rows use `sheet:SHEET_ID` and `board:BOARD_ID`.
The `symbols`, `nets`, and `footprints` groups also include their document ID.
A selectable object uses its owning document and object ID, for example
`browser:VIEW_ID:symbol:SHEET_ID:symbol-2`. A selectable net row uses the
wire ID it selects. Pin and pad rows append the terminal or pad number
to the owning symbol or footprint ID. Discover the exact names with
`ui.handles` after expanding the relevant groups.

To open a Browser context menu, send `ui.click` with `button: "right"`
and the row handle. Actions add `:menu:KEY` to that row handle. A sheet
exposes `rename_sheet`, `delete_sheet`, `paper`, and `frame`, among other
actions. Open `paper` to discover choices such as `paper:a3` and
`paper:portrait`. Frame choices use `frame:none` or
`frame:LIBRARY:NAME:REVISION`. Symbol and footprint rows in the view's
own workspace expose `zoom_to_selection`, as do net rows that select a wire
on the sheet; a net without a wire there has no row actions. The actions are available while their
menu is open, with disabled actions reported in discovery.

The footprint Properties modal uses
`footprint_properties:VIEW_ID:FOOTPRINT_ID:KEY`. Its keys include `x`, `y`,
`rotation`, `side`, `apply`, and `cancel`. After opening `side`, choose
`side:top` or `side:bottom`. The pad Properties modal uses
`pad_properties:VIEW_ID:FOOTPRINT_ID:PAD_NUMBER` and the inline pad inspector
uses `pad_inspector:VIEW_ID:FOOTPRINT_ID:PAD_NUMBER`. Both publish `apply`,
default land dimensions such as `default:width`, and the `copper_layer`
and `aperture` pickers. Layer-specific fields include the choice in the
name, such as `copper:mounting:mode` or `opening:mounting_mask:width`.
Custom dimensions appear after choosing Custom. The pad modal also exposes
`cancel`. The inline footprint inspector uses
`footprint_transform:VIEW_ID:FOOTPRINT_ID:KEY` for pose controls and
`silkscreen`. For one selected capacitor, its **Placement constraints**, in the schematic
and in PCB Layout, publish
`properties:decoupling:VIEW_ID:KEY` with `pin`, `limit` and `clear`. Open `pin`
before clicking `pin:component-N:PIN` for a pin of part `component-N`; see
[decoupling distance](../pcb/decoupling.md#in-properties).

Selected tracks and vias expose the editable fields under
`copper_properties:VIEW_ID:SELECTION_KEY`. Discover the current selection
key with `ui.handles` and keep it opaque. Fields include `width`,
`corner_radius` (tracks that meet at a sharp corner; commits [corner rounding](../pcb/round-corners.md)),
`via_pad`, `via_drill`, `via_net`, `via_protection` and `lock`. The lock
choices use `lock:locked` and `lock:unlocked`. Open `via_protection` before
clicking a choice: `via_protection:board_default` or
`via_protection:VALUE` with a [via protection](../pcb/via-protection.md)
value such as `via_protection:filled_capped`. Selected circular arcs add
`arc_width` and `arc_layer`; open `arc_layer` before clicking
`arc_layer:LAYER_ID` for a copper layer. After changing the selection,
discover its handles again. A single selected via or pad also has a
[test point](../pcb/test-points.md#mark-a-single-pad-or-via) side for each purpose under
`test_point:VIEW_ID:VIA_ID` or `test_point:VIEW_ID:FOOTPRINT_ID:PAD`, such as
`assembly`; open it before clicking a choice such as `assembly:top`.

In PCB Layout, **Analyze → Checks → Voltage Drop** is available through
`toolbar:Checks:Voltage Drop`. The trial publishes named controls under
`voltage_drop:VIEW_ID`, including `source`, `add_load`, `rise`, `budget`,
`conditions`, `run`, and `close`. Discover the current pad choices and result
rows after opening the relevant chooser or running the trial. Their keys are
opaque. For the semantic command path, see [DC voltage drop](../pcb/voltage-drop.md#commands).

The Parts Catalog uses `catalog:search` in both presentations. A result
uses `catalog:item:KIND:[LIBRARY,ID,REVISION]`, where the address after
`KIND:` is a JSON array and `KIND` is `part` or `symbol`. For example,
`catalog:item:part:["parts-demo","resistor",1]` selects that exact revision.
Rows outside the visible results are absent.

Open `catalog:package` or `catalog:manufacturer` before discovering their
choices. Package rows use `catalog:package:JSON_KEY`, with the package key
encoded as a JSON string. Manufacturer rows use
`catalog:manufacturer:[LIBRARY,ID,REVISION]`. The respective default choices
are `catalog:package:unassigned` and `catalog:manufacturer:generic`, when
available. `catalog:place` arms placement, and `ui.project` locates the
schematic point for the final click. The expanded catalog also exposes
`catalog:dock`, `catalog:cancel`, and `catalog:libraries`.

Choose the library filter with `catalog:library:all` or
`catalog:library:library:LIBRARY_ID`. If the library list is shown as a dropdown,
open `catalog:library` first. Choose a category with `catalog:category:all`,
`catalog:category:named:NAME` or `catalog:category:uncategorized`; open
`catalog:category` first when categories are shown as a dropdown. A category
with no rows has no handle unless it is the current choice. The docked panel exposes `catalog:collapse`,
`catalog:expand`, `catalog:close`, and `catalog:position`. After opening
Position, choose `catalog:position:float`, `left`, or `right` under that
prefix. When density choices are visible, use `catalog:density:small`,
`medium`, `large`, or `list`. `catalog:filters` opens the Filters menu:
`catalog:filters:sort:name` and `catalog:filters:sort:library` order the list,
`catalog:filters:has_manufacturer_parts` keeps parts with an orderable option,
and `catalog:filters:enabled`, `catalog:filters:manufacturer` and
`catalog:filters:footprint` change the saved placement filters.
`catalog:filters:package_name` and `catalog:filters:manufacturer_name` open the
name dropdowns; choose `:any` or the JSON-quoted name under that prefix, such as
`catalog:filters:package_name:"0603"`.
`catalog:compare:add` picks the selected part or manufacturer part for the
comparison, and `catalog:compare:close` closes it. A part row's context menu item
is `<row handle>:menu:compare`, such as
`catalog:item:part:["parts-demo","resistor",1]:menu:compare`; with two picks,
`catalog:compare:tab:results` and `catalog:compare:tab:comparison` switch tabs.
In Parts Library the same item is `library_items:<row name>:menu:compare`, with
`library:compare:tab:results`, `library:compare:tab:comparison` and
`library:compare:close`.
Where a pinned project part has an unplaced unit, open `catalog:existing_unit` and select
`catalog:existing_unit:[COMPONENT_ID,UNIT_ID]`.

Open `catalog:filters`, then `catalog:filters:preferences`, to edit
placement rules in Preferences. Choose a
category and parameter through the `catalog:filter:` handles. Comparison
controls include the category revision and parameter key in their names.
Use `preferences:apply` to keep the criteria or `preferences:cancel` to
leave the form. Applied filters are personal settings.

See the [editor-control coverage checklist](editor-control-coverage.md) for
the areas tracked in [#413](https://github.com/tangency-labs/pcbcraft/issues/413).

## Project a model point

```json
{"name":"execute","arguments":{"command":"ui.project","params":{"view":1,"at":{"x_nm":2540000,"y_nm":0}}}}
```

`ui.project` converts an integer-nanometre point in a schematic, PCB or symbol/footprint
definition view into a pointer target. Take the view ID from `inspect_editor`. The
response names the owning `window`, the window-local logical `x` and `y`, the
current `layout` and the display `scale` (physical pixels per logical point).
It uses the view's camera from its last paint, including pan, zoom, a flipped
board and split-pane placement. Pass `x`, `y` and `layout` straight to `ui.move`
or `ui.click`.

`on_canvas` says whether the point falls inside the view's canvas. `uncovered`
additionally requires that no floating card, menu, popup or dialog covers it, so
a click there reaches the canvas. Covered and off-canvas points still return
their coordinates. Panning, zooming, flipping or resizing a pane changes `layout`,
so input carrying an older `layout` is refused as stale. Wait for a fresh
paint before projecting or sending input after navigation, including Fit.
A queued coordinate click or drag is cancelled before its button press if the
canvas mapping changes or an overlay changes at the press point.
A closed or hidden view, one behind Home, or a Parts Library browsing pane is refused.
Coordinates may reach ±1,000,000,000 nm,
so pins and pads at the edge of the drawing area can be targeted. Projection is read-only: it changes no
camera, selection, project data or Undo history. It is geometry only, not image
recognition or object picking; use project inspection to find object positions.

## Size a window for recording

```json
{"name":"execute","arguments":{"command":"ui.resize","params":{"window":0,"width":1280,"height":800}}}
```

`ui.resize` asks a native window for a client size in logical points before a
recording, without desktop window-manager scripts. It reuses the existing
window, so the open project, views, selection and Undo history stay as they were.
The response only says the request is `pending`; it never reports the requested
size as the window's size.

`ui.window` takes `window` and reports what the last accepted paint measured:
the `client` width and height, the display `scale`, `maximized`, `fullscreen`
and `minimized` (`null` where the platform does not say; macOS reports
maximized and minimized only when the window opens, so they are `null` there),
focus, the `monitor`
size when known, the current `layout` and the latest request. Poll it until
`resize.state` leaves `pending`:

- `applied`: the measured client size equals the request in whole physical pixels.
- `constrained`: two seconds passed and the window kept another size, for
  example because the compositor or a tiling window manager limited it. `client`
  shows the size it actually has.

Requests are refused, changing nothing, for an unknown or closed window, a size
below the window's minimum (640×400 for the main window, 480×400 for detached
ones) or above its monitor, a window reported as maximized, fullscreen or
minimized, and
detached editors on platforms that embed them in the main window.

An accepted request cancels queued input and retires the current `layout`.
Until it settles, `ui.handles`, `ui.at`, `ui.project` and input report stale
geometry; afterwards, look up targets again. Window position and screen recording
are outside these commands.

## Take a screenshot

```json
{"name":"execute","arguments":{"command":"ui.screenshot","params":{"window":0,"view":3,"max_side":1600}}}
```

`ui.screenshot` returns a PNG of what the main editor window (`window: 0`)
presents ([#638](https://github.com/tangency-labs/pcbcraft/issues/638)). Without
`view` it shows the whole window; with the ID of a view visible in it, from
`inspect_editor`, it is cropped to that view's canvas, including panels and
cards floating over it. Detached editor windows cannot be captured yet: the
desktop framework paints them without running screenshot requests. Move the
view into the main window to capture it. The
picture's longest side is at most `max_side` pixels (64 to 4096, 2048 by default);
a larger window or view is scaled down to fit. It is read-only: the project,
Undo history, views, cameras and selection stay as they were.

The window answers once its views have settled, a few frames after the request.
A view that keeps moving is taken as it is after about half a second. A view
that has not painted its canvas yet, for example while a Fit is still being
applied, is waited for until the deadline. The picture and its geometry come
from the same paint. Through MCP `execute` the
PNG arrives as image content, followed by a text part and structured result
that say what it shows:

- `window`, the `layout` token of that paint and the display `scale`;
- `rect`: the captured area in window-local logical points, `[x, y, width, height]`;
- `width` and `height` of the picture in pixels;
- `view` for a view picture: its `id`, `origin` (where model point `(0, 0)` lies
  in the picture, in pixels), `nm_per_pixel` on each axis and `mirrored`. Model
  point `(x_nm, y_nm)` lies at `origin.x ± x_nm / nm_per_pixel.x`,
  `origin.y + y_nm / nm_per_pixel.y`, with `−` when the view is mirrored.

A direct live connection receives the same fields with the PNG as `png_base64`
and its `mime_type`.

Requests are refused at once for an unknown or detached window, a minimized
window, a view that is closed or never existed (`There is no open view N.
Inspect the editor for the current view IDs.`, as the `view.*` commands reply),
a view that is not visible in the window or has no model canvas (Parts
Library browsing, a 3D render pane or a Manufacturing pane: capture the whole
window instead), and a `max_side` out of range. Up to four screenshots can be
in progress at once, counting pictures still being encoded for callers that have
gone. A view that stops being shown before its picture is taken, for example
because Home opens, is answered that it is no longer visible.

A window that presents no frame within four seconds, for example because it is
hidden, is answered with why. The copied local connection gives each request
about two seconds, so there a screenshot that is not ready shortly before that
limit is answered `unavailable` with the stage it reached: no frame yet (the
window may be hidden or covered) or not yet encoded (a smaller `max_side`
encodes sooner). Headless MCP sessions have no window and refuse the command;
rendering a sheet, symbol or board without the editor remains open on
[#638](https://github.com/tangency-labs/pcbcraft/issues/638).

## Perform input

```json
{"name":"execute","arguments":{"command":"ui.click","params":{"window":0,"target":{"handle":"toolbar:Connect:Wire"}}}}
```

Input returns a ticket and `state: "queued"`. This acknowledges acceptance, not
completion. Poll `ui.inspect` with empty parameters until `operation.ticket`
matches and `operation.state` becomes `completed` or `cancelled`. A cancelled
operation includes its reason. Only the pending operation or latest completion
is retained. Wait for it before submitting the next input or project/window
command; inspection remains available while input is pending.

Completion means the editor accepted the UI pass; it does not acknowledge GPU
submission or compositor presentation. A recording should allow its intended
visual/caption hold before capturing the next milestone.

| Command | Parameters in addition to `window` and optional `layout` |
| --- | --- |
| `ui.move` | `target` |
| `ui.click` | `target`, optional `button` and `modifiers` |
| `ui.drag` | `from`, `to`, `steps` (2–120), optional `button` and `modifiers` |
| `ui.key` | `key`, optional `modifiers` |
| `ui.text` | `text` (1–4096 UTF-8 bytes without control characters) |
| `ui.scroll` | `target`, `delta_x`, `delta_y`, optional `modifiers` |

A target is either `{"handle":"NAME"}` or `{"x":400,"y":300}`. Coordinates
and wheel deltas use window-local logical points, independent of desktop origin
and physical capture resolution. Points must lie inside the addressed window;
wheel deltas are bounded to ±10,000 points per axis. Buttons are `left`, `right`
or `middle`. Modifier flags are `ctrl`, `shift`, `alt` and `command`; `command`
means the platform shortcut modifier. Key names include `W`, `Escape`, `Enter`,
`Tab` and `PageDown`. Use `ui.key` for Enter/Tab rather than embedding them in text.

Pointer events, including intermediate drag positions, run on successive
accepted UI passes. Click/key press and release pairs stay together so a slow
renderer cannot turn them into a held input. The normal controls, tools,
validation, command history and modal behavior still apply. A click that edits
the project uses the same command and Undo as a person's click; it is not an
engine mutation disguised by a cursor animation.

The addressed window must be focused. Physical input, loss of focus/visibility,
resizing/scaling, a changed project/input destination (including detaching,
redocking or closing the addressed window), a file operation, endpoint
revocation or the five-second deadline cancels remaining events. Input-method
state changes, such as the IME opening or closing when a text field gains or
loses focus, are not physical input; text composed or committed through an IME
is. Assistant jobs
also belong to their originating reply and stop when that reply is stopped or
replaced. Named destinations are checked again before button events. `ui.cancel`
takes empty parameters and cancels explicitly. Cancellation releases owned input
without clicking a control and cancels unfinished editor gestures; completed
edits remain in normal history. An acknowledgement followed by a lost reply is
not grounds to repeat an input call: inspect its operation and project state.

UI input can reach save/close controls as well as undoable edits. In the
Assistant's **Auto-allow project edits** mode, input commands therefore ask for
approval; UI inspection and cancellation remain available in every mode. This
uses the existing permission policy, not a separate automation permission switch.

Synthetic passes disable the Assistant conversation controls and AI settings.
Approval answers, permission changes and agent configuration require human input,
including when a permission popup was already open. The host tracks input
provenance per viewport, so coordinate clicks and keyboard activation follow the
same consent rule as named clicks. Detached Assistant controls are not collected
into an editor window's lookup.

In the editor dialog, enabling local MCP and copying its credential-bearing
configuration require human input. Automation can disable a connection or close
the dialog. Scripts launching their own editor can use the
[explicit startup option](../mcp.md#start-a-local-connection-from-the-command-line).
Input admission refuses a held physical pointer button, including a
stationary press, and rechecks before injection. Idle cancellation leaves the
person's editor gestures intact; cancellation clears previews only while
automation owns the pointer gesture.
