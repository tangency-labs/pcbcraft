# Hierarchical sheets

Place a sheet with **S** or **Sheets → Subsheet**, then click its top-left
corner on the canvas. The form can create a named child or place an existing
unparented sheet. A new child's name starts as a free **Sheet N** suggestion,
selected so typing replaces it. Creation and placement are one undo step. The Browser displays
children beneath their parents, while every document keeps its UUID and filename.
Each child has one parent; repeated instances and cycles are refused.

Double-click inside the sheet symbol to enter its child. **Alt+Backspace** returns
to the parent in the same pane. Browser navigation works in both schematic and
PCB workspaces, and other panes/windows keep their own document and camera.

Inside the child, use **H** or **Sheets → Hierarchical label**, as **L** works for a net
label: the Hierarchical Label form opens first for the name and direction. The name
starts empty; **OK** and Enter do nothing until you type one, and a name another label
on the sheet already has keeps the form open with the reason. **OK** or Enter changes
nothing yet: the named label follows the pointer, **R** turns it a quarter turn
counterclockwise and **X** or **Y** mirror it, and a click places it at the snapped
anchor. The placement is one `schematic.add_hierarchical_label` with the name,
direction and `orientation`, so it undoes in one step. With **Repeat placement** on (the
parts panel setting, on by default), the form then opens again for the next label,
keeping the direction and facing. **Escape** in the form, or while the label follows
the pointer, places nothing. The form has no facing field; turn the preview instead.
The label exposes a matching pin on the parent's
sheet symbol automatically. Placing the child label exactly on a wire end or
segment connects it without redrawing the wire, and placing it on a symbol pin, or
a pin on it, connects that pin as a local label would. At a crossing the label joins
every wire through its anchor. Draw a wire to the pointed label anchor or parent
pin with **W**; an ordinary click also starts a wire at an unconnected anchor.
Parent wires and child wires then belong to one project electrical net. Repeated
names on other sheets do not connect them. The Net Inspector lists the active sheet's endpoints after resolving named connections across the project.
Its **Across sheets** section lists every net that reaches more than one sheet:
each sheet's page number and name, and the links that carry the net across sheets
there (global label, power symbol, hierarchical label, sheet pin, or a shared
terminal of a part whose units sit on several sheets). The active sheet is highlighted, and the search box
also matches sheet names. Click a sheet row to show that sheet in the same pane
with the net highlighted, so from the root you can follow a global label shared
by child sheets without opening each child first. A global label row is derived
connectivity, listed apart from authored sheet pins; nothing is added or renamed. The list is read-only and follows edits, Undo and
reopening. Matching local names alone do not join sheets. The overview omits
nets that stay on one sheet.
[Page references](page-references.md) print the other pages beside the labels themselves.
Agents read the same list with `nets.sheet_overview`. Each entry names a sheet
occurrence; while repeated instances are refused, every sheet has exactly one. See
[named nets and power symbols](net-labels.md) for local/global names and supplies.

Names are case-sensitive and unique within a child. Label properties (**E** while
hovering, or **Properties…** in its context menu) open with the current name
selected, and update the parent pin's name
and direction without changing its identity. Input, bidirectional and passive
pins occupy the left edge; output and tri-state pins occupy the right.

On the child sheet, output and tri-state labels face right from their anchor and
other labels face left. `schematic.add_hierarchical_label` and
`schematic.edit_hierarchical_label` take an optional `orientation` of `right`,
`down`, `left` or `up` to choose another way, for example to keep the name off a
wire coming from the left. Without it, add uses the direction's facing; edit keeps
a facing that was set explicitly, while a label without one follows its direction, so
changing the direction can turn it; another value is refused with `invalid_params`.
Each entry of `hierarchical_labels` in `inspect_project` reports its
`orientation`.

In the editor, hover or select a hierarchical label and press **R** to turn it a
quarter turn counterclockwise about its wire anchor (right, up, left, down), **X**
to mirror it left to right, or **Y** to mirror it top to bottom; its context menu
and the ribbon's **Rotate** and **Mirror** buttons do the same. A label facing up
or down is unchanged by **X**, and one facing left or right by **Y**. The anchor,
its wire, the name, the direction and the parent pin stay put. Each change is one
`schematic.edit_hierarchical_label` with the new `orientation`, so it undoes in one
step and agents make it the same way. A label selected alone by a box or a
Ctrl/Command click takes the same keys and buttons. When the label is one member of
a multi-item selection, the same keys and buttons turn or mirror the whole group
instead, as described under **Rotate and Mirror** below.

**Analyze → ERC**
(`schematic.run_erc`) reports hierarchical labels on sheets that have no parent sheet-symbol
placement (`unmatched_hierarchical_label`). Because parent sheet pins are derived directly from
the placed child sheet's labels, deleting a child label removes its derived parent pin and
leaves no error; removing a sheet symbol leaves the child sheet intact and ERC flags each
remaining hierarchical label on that unparented sheet. For a placed sheet, ERC checks component pins
against the [direction table](erc-pin-conflict-table.md) on each side. Only that boundary
is cut: other sheet connections and scoped names still count. A child input acts as an
output facing the child net, and vice versa. The interface is not another physical pin.
If a global name or another path still joins the two sides, ERC checks the shared net
once per boundary, against the receiving side (the parent for an input, the child for
an output). For symmetric directions it uses the parent side once.

Up to 64 labels fit on a sheet, with stable slots so removing one does not move
neighboring pins.

Click a sheet pin, on its stub or its name, to select it; a click on the pin's end,
or just outside the outline beside it, starts a wire as it does at a symbol pin.
Drag a sheet pin from its stub or name, or select or hover it and press **M** (or
**G**, or **Move** in the ribbon or its context menu) and then click, to move it
along the outline. The pin snaps to the nearest grid point on the nearest edge, so
it slides along an edge and jumps to another one as the pointer crosses over;
a drop at a corner lands on the nearest grid point beside it, a point held by
another pin is refused, and `schematic.move_sheet_pin` refuses a corner. Attached wires stretch with
it, and **Esc** cancels. A moved pin keeps its place through renames, direction
changes, other labels coming and going, sheet moves and resizes. A resize keeps
at least one grid step between a moved pin and the corner past it, so a pin never
lands on a corner; a corner handle stops there and `schematic.resize_sheet`
refuses a smaller box. A pin that already sits closer than one grid step to a corner
keeps that smaller clearance, and a pin already on a corner stays there, so a resize
never forces a box to grow. Pins that were never moved keep the automatic
layout above and skip a slot a moved pin holds. Agents use
`schematic.move_sheet_pin` with the sheet symbol `id`, the pin's `label-N` and a
point on the outline within half a grid step of a grid point away from its corners
(corners and points beyond that tolerance are refused); `inspect_editor` reports a selected pin as the view's
`selected_hierarchy` `{"kind":"sheet_pin","id":"label-N"}`.

A sheet pin faces the edge it sits on, so it turns by moving to another edge. With a
pin hovered or selected, **X** moves a pin on the left or right edge to the opposite
edge at the same height, and **Y** moves a pin on the top or bottom edge to the
opposite edge at the same position along it, each as one
`schematic.move_sheet_pin` that wires follow, as in a drag; the pin's context menu
offers the mirror that applies, and the ribbon's **Mirror** buttons act on a selected
pin, including one selected alone by a box or a Ctrl/Command click. The other
mirror leaves the pin in place and names the one to use, **R** leaves it in place
and says to move it to another edge, and a point held by another pin is refused as
for any move.

The sheet name sits above its outline. Drag either the body or name to move the
sheet, preserving the initial grab offset. Click to select it, then drag any of
its four corner handles to resize; the opposite corner stays fixed and the
minimum size leaves room for its pins. Attached wires follow both movement and
resizing. A gesture commits on release as one undo step; **Esc**, a secondary
click, focus loss or dropping outside the canvas cancels it.

Sheet symbols also join the ordinary multi-object selection. A Window box selects a
sheet whose whole outline is inside it, a Crossing box one it touches, and Shift or
Ctrl/Command click adds or toggles one beside symbols, wires and labels; the
**Sheets** selection filter governs all of these and **Select All**. Dragging any
selected member moves the selected sheets too, with their pins, and wires on those
pins follow; it is one `schematic.move_items` undo step, whose `items.sheets` lists
`sheet-symbol-N` IDs and refuses a move that lands a pin on another net unless
`join_nets` is true. With `disconnect`, unselected wires on a moved sheet's pins stay where
they were, as for symbol pins, and wires selected with the sheet move with it. **Delete** on such a selection runs `schematic.delete_items`,
which removes each listed sheet as **Remove Sheet Symbol** does. A drag on a selected
sheet's corner or pin still resizes that sheet or moves that pin alone.
A sheet symbol has no turned or mirrored form, so **R**, **X** and **Y** on such a
selection, the ribbon's **Rotate** and **Mirror** buttons (disabled for it),
`schematic.rotate_items`, `schematic.mirror_items` and the split-sheet commands refuse a
selection with sheets.

Hierarchical labels on a child sheet and sheet pins on a parent sheet join the same
selection. A Window box selects a label or pin whose marker and name are wholly inside
it, a Crossing box one it touches, and Shift or Ctrl/Command click adds or toggles
one; a label or pin picked alone by a plain click joins the next Shift or Ctrl click
or box. Labels follow the **Labels** selection filter and pins the **Sheets** filter.
A box that selects a sheet symbol takes its pins with it rather than listing them,
and **Select All** lists labels but not pins. `schematic.move_items`,
`schematic.rotate_items`, `schematic.mirror_items`, `schematic.delete_items` and
`view.select` take them as `items.hierarchical_labels`
and `items.sheet_pins`, both lists of `label-N` IDs (a pin is addressed by its child
label's ID).

- **Move.** Dragging a selected label, pin or other member moves the group in one
  undo step. Labels translate and their wires follow. A pin stays on its sheet edge:
  it goes to the grid point on the outline nearest its moved position, as a direct
  pin drag places it, so it slides along its edge, jumps to another edge when that
  edge is nearer, never lands on a corner, and stays put when the group moves
  straight away from the sheet. The pin becomes an explicitly placed pin, as after
  **Move Sheet Pin**. A pin whose sheet symbol is also selected moves with the
  sheet instead. A move that puts two pins of one sheet on the same point is
  refused, and so is one that lands a pin on another net unless `join_nets` is true.
  With **M**, the wires on a label or pin outside the group stay behind with a free
  end, as a part's wires do. A label or pin that lands exactly on a wire end, after a
  move, rotate or mirror, joins it, and one on a wire splits it there, as a part's pin
  joins it, so moving the group back onto the ends it left reconnects them. A label
  takes every free wire end at its anchor and leaves a crossing as it is, since it
  names every wire through its anchor anyway; a pin that meets two different wires
  there is refused, as a part's pin is. Moving one label by editing its position
  (`schematic.edit_hierarchical_label`) joins the same way, and cleans up the routes
  of its wires unless `auto_heal` is false.
- **Delete.** A selected label is removed as **Delete Hierarchical Label** removes
  it: its pin on the parent sheet symbol and the wires on either end go too. A sheet
  pin is never deleted on its own, because it is its child label; the rest of the
  group is deleted and the pin stays, and a selection of nothing but pins is
  refused.
- **Rotate and Mirror.** With two or more items selected, **R** turns the group a
  quarter turn counterclockwise and **X** or **Y** mirrors it left to right or top to
  bottom, as `schematic.rotate_items` and `schematic.mirror_items`; the ribbon's
  **Move**, **Rotate**, **Mirror X** and **Mirror Y** buttons act on the same group, and
  each edit is one undo step. The pivot is the group's center snapped as for
  symbols, so grid points stay on the grid. A label's anchor turns or reflects about
  that center, its wires follow, and its facing turns with it (right, up, left, down)
  or flips across the mirror line; a facing along the mirror line is kept. A pin
  turns or reflects about the center and then lands on the grid point of its sheet
  outline nearest that position, as in a group move, so it may change edge and then
  faces the new edge. A rotate or mirror that puts two pins of one sheet on the same
  point is refused, and so is one that lands a pin on another net unless `join_nets`
  is true. A group holding a sheet symbol is refused, since a sheet has no turned or
  mirrored form.
- **Copy and Cut.** `schematic.copy` and `schematic.cut` take selected
  labels as if listed in `objects`. They refuse a sheet pin unless its sheet symbol is
  selected too, and then the pin travels with the sheet. The split-sheet commands
  refuse a selection with labels or pins.

Moving or resizing a sheet symbol, or moving one of its pins, asks before a pin joins
another net, as [moving a part does](../editor-guide.md#wires): a pin that lands on a net label
or on a wire through one, for instance, lists the pair of nets and offers **Join Nets** or
**Cancel**. A pin landing on a loose unnamed wire or on its own net needs no answer.
`schematic.move_sheet`, `schematic.resize_sheet` and `schematic.move_sheet_pin` refuse such
an edit with the same `details.merges`; each entry names the sheet pin in `pin`
(`{"sheet_pin":"label-N"}`) and `pin_name`, with the child sheet's name as its `part`.
Repeat the command at the same `expected_revision` with `join_nets: true` to accept.

Drag a hierarchical label from anywhere but its anchor to move it, as a net label; the
release places it as one undo step, and a drag from its anchor starts a wire.
**M** while hovering or **Move** in the context menu also picks up a label or
sheet symbol; click its new position or press **Esc** to cancel. Attached routes
retain their endpoint identities. A sheet symbol's **Rename Sheet…** action renames the
child without changing paths or references.

**Remove Sheet Symbol** detaches the child to the project root and removes parent
wires directly attached to its pins, preserving everything inside the child.
**Delete Hierarchical Label** removes that label, its parent pin and wires
directly attached to either. Deleting the child through the Browser removes
its placements, and its children become top-level sheets. Parts with symbols on
remaining sheets keep their footprints. When a part loses its last placed symbol,
its footprint is removed immediately if it is outside the board’s accepted state.
Accepted footprints stay pending a [reviewed PCB update](../pcb/single-board-update.md#initializing-accepted-state).
Each operation is atomic and undoable. Save/reopen preserves hierarchy and
connectivity in folders and packed projects; see the [storage contract](../formats/native-project-storage.md#hierarchical-sheet-records).

Copy, Cut and Duplicate are also available for sheet bodies and hovered interface
labels, and for sheet symbols in a multi-object selection: `items.sheets` of
`schematic.copy` and `schematic.cut` is taken as if listed in `objects`. A body copy carries its complete child subtree; duplication makes new
independent documents and components. Cut retains child documents for relocation
and preserves unselected incident routes on both sides of an interface. See the
[clipboard guide](clipboard.md#hierarchical-clipboard) for reuse, naming,
versioned exchange and cancellation. These operations keep the existing
single-parent model and do not introduce repeated sheet instances.

## Preview a split to a new sheet

`schematic.preview_split_sheet` reviews moving selected objects from one sheet
onto a new child sheet without editing anything. Give it the sheet, an `items`
selection in the shape Copy and Move take, and the new sheet's `name`, which
must be free without case. Symbols and net labels decide what moves; wires,
junctions and no-connect markers follow what they attach to and cannot be moved
on their own. The reply lists:

- the selected symbols with their part instances and designators, which a split
  would keep, and parts whose other units stay behind (units of one part may sit
  on different sheets, so this is reported, not refused);
- the wires and junctions that would travel, and the `cut_wires` with one end on
  each side. Wires follow their ends: a wire travels when both ends do, and a
  junction travels only when every wire meeting it leads inside. A wire with an
  end outside is cut even when it is selected, and a selected wire with neither
  end inside is listed in `staying_wires`; selected no-connect markers whose pin
  or wire end stays are listed in `staying_no_connects`;
- selected free text notes (`texts`), drawings (`graphics`), buses (`buses`)
  and bus entries (`bus_entries`), each omitted when empty; they move with the
  selection, keep their IDs and coordinates, and cannot move on their own;
- the `ports`: each net with members on both sides becomes one hierarchical
  label and sheet pin, named with the net's authored name (the first in
  alphabetical order when it has several), without the sheet path that may be
  shown when another sheet uses the same name. An unnamed net uses its generated
  `Net-NNNN` name and is marked `generated`. The proposed direction follows the
  pin types, using a part's selected alternate pin function where it has one,
  as the netlist does: driven only from inside is output (tri-state when every inside
  driver is tri-state), driven only from outside is input, driven from both
  sides or carrying a bidirectional pin is bidirectional, otherwise passive;
- the `global_nets` that need no port because the same global label or power
  symbol name sits on both sides. If a wire is cut or a net member stays on the
  parent sheet, a matching anchor must stay on the parent to reconnect that
  branch; a match on a different sheet alone is not enough. A power symbol left
  outside the selection does not carry its name inside, so that net is listed as
  a port.

More than 64 ports, two boundary nets with the same name, an empty or unknown
selection, a selection with no symbol or net label, a taken or blank name, a full project and a stale `expected_revision`
are refused. The revision, undo history and project files do not change, and
read-only sessions may run it.

## Move a selection to a new sheet

In the schematic, select the symbols and net labels to move (wires follow their
ends), then choose **Move to New Sheet…** from the canvas context menu or the **Sheets** ribbon
group's menu. The form suggests a free sheet name, selected so typing replaces it, and shows the preview for the
name in the field: how many symbols, wires, junctions and net labels move, the
ports with their names and directions (generated names are marked), the nets
that stay connected by a global or power name, and any part whose units end up
on two sheets. Selected wires and no-connect markers that stay behind are
counted. You can also right-click a net label to move that label. Without a
symbol or net label to move, the command is unavailable. A taken or empty name shows the reason and offers no move. Nothing
changes until **Move to Sheet**; Cancel leaves the project as it was.

`schematic.split_sheet` applies the same plan with the same parameters plus
`expected_revision`, and optionally `x_nm` and `y_nm` (given together) for the
new sheet symbol; by default it sits where the moved objects were. Symbols, part
instances, junctions and net labels keep their IDs, references and positions on
the new child sheet. Wires that move whole keep their IDs and routes. Each port
becomes a hierarchical label in the child and a matching pin on the sheet
symbol. When a net has cut wires, the label is placed at the first cut wire's
outside endpoint. Cut wires on that net keep their IDs but are redirected to
that label; bends may be cleared if an endpoint moves. New parent wires connect
the outside members to the sheet pin. Cut wires on global or power nets that
need no port are removed; the two sides reconnect through their named anchors.
The split is one undo step, and it is
refused, leaving the project and revision unchanged, if the resulting netlist
would group any terminals differently or drop a net name. A net that had only
a generated number gains the port name, so a later board update reports it as
the same connections under a new name.

## Preview a merge into the parent sheet

`schematic.preview_merge_sheet` reviews folding a single-use child sheet back
into its parent sheet without editing anything. Give it the child `sheet` UUID
(and optionally `expected_revision`). The reply lists:

- the child symbols with their part instances and designators, plus the wires,
  junctions, net labels, free text notes (`texts`, omitted when empty), lines and
  rectangles (`graphics`, omitted when empty) and no-connect markers that would
  move back onto the parent sheet with their IDs
  unchanged;
- `removed_ports`: the child sheet's hierarchical labels and matching sheet pins
  on the parent that will be removed and reconnected;
- `renamed_nets`: any multi-terminal net whose only name came from a removed
  port on the child sheet and will therefore revert to its generated `Net-NNNN`
  number after the merge. A single-terminal net named only by a removed child
  port cannot keep a persistent net identity without a name, so it is omitted
  from `renamed_nets`; when preview proceeds past conflict checks (no
  `local_label_conflicts` or `designator_clashes`), preparation reports that
  refusal in `refusal` (if conflicts or clashes exist, preview skips
  preparation and reports the refusal only after they are resolved);
- `offset`: the grid-aligned `(x_nm, y_nm)` shift applied to child objects.
  When no child symbol, junction, net label or text note shares an exact
  coordinate with a parent symbol, junction, net label or text note (the normal
  case right after `schematic.split_sheet` when staying and moved objects had
  distinct anchors), the offset is `(0, 0)` and every object keeps its
  coordinates. Otherwise—including when preexisting coincident anchors were
  split across parent and child—child objects shift right of the parent's
  rightmost checked anchor with a 4-grid-step margin. Lines and rectangles move by
  the same offset but never cause one;
- `local_label_conflicts`: names shared by separate nets that would join on the
  parent sheet, including groups with no component terminals. The check covers
  local and global net labels, power symbols, and the parent's retained
  hierarchical labels. The child ports being removed do not participate. Each
  conflict includes `parent_labels` and `child_labels` containing the marker IDs
  (`net-label-*`, `label-*` or `symbol-*`); `can_merge` is `false`. Repeated names
  already on the same net do not conflict;
- `designator_clashes`: any distinct part instances on parent and child that
  share a reference designator (`can_merge` is `false`; units of the same part
  instance on both sheets are allowed);
- `sheet_parameter_conflicts` (omitted when empty): sheet parameters that
  make a moved free text note show different text on the parent sheet,
  because the child sheet's own parameters are removed with it. Each note is
  resolved as a whole on both sheets, following nested references, so a
  `@sheet` reference counts whether the note types it or reaches it through a
  `@project` value or another sheet parameter (for example a project
  parameter `Asm = Assembly @sheet.Build` shown by a note `@project.Asm`); the
  sheet's built-in `@sheet.Name` and default parameters such as `@sheet.Title`
  count too. Each row gives the parameter `name` as the reference spells it,
  the `texts` (`text-*`) that reach it, the `child_value` it shows now and the
  `parent_value` it would show after the merge (a reference the parent does
  not define stays as typed). `@instance` references describe the page that
  shows the note, so they never conflict. `can_merge` is `false`; set the same
  value on the parent sheet or edit the notes first;
- `child_buses` and `child_bus_entries` (each omitted when empty): the bus
  (`bus-*`) and bus entry (`bus-entry-*`) IDs on the child sheet. The merge
  does not move buses or bus entries, so rather than delete them with the
  child sheet it refuses: `can_merge` is `false`; delete them from the child
  sheet first and redraw them on the parent sheet if needed;
- `refusal`: present only when there are no conflicts or clashes but preparing
  the merge for publication would still be refused (for example, because it
  would change the netlist, leave a single-terminal port-only net or an
  authored persistent port-only net without a surviving identity anchor, exceed
  sheet or net-registry limits, or fail relation checks).
  Preview runs the same non-publishing preparation as `schematic.merge_sheet`
  (including net reconciliation with relocated anchors and relation checks),
  sets `can_merge` to `false`, and reports the refusal message so the preview
  never offers a merge that `schematic.merge_sheet` refuses.

A root or unparented sheet, a child placed more than once, a child that still
has its own child sheets (merge one level at a time), an unknown sheet UUID and
a stale `expected_revision` are refused. The revision, undo history and project
files do not change, and read-only sessions may run it.

## Merge a child sheet into its parent

When viewing a child sheet, choose **Merge into Parent Sheet…** from the
**Sheets** ribbon group's menu. The form shows the engine's preview: how many
objects move back into the parent, which hierarchical ports are removed, whether
an offset is needed, and any sheet-local name conflicts or designator clashes.
When conflicts or clashes exist, including sheet parameters that moved notes
would show differently, or the child sheet has buses or bus entries,
**Merge Sheet** stays disabled. Cancel leaves
the project unchanged. A successful merge opens the parent sheet in the pane
where the merge started.

`schematic.merge_sheet` applies the same plan with `sheet` and
`expected_revision` as one undo step. Child symbols, part instances, wires,
junctions, net labels, free text notes, lines and rectangles move onto the parent
sheet with their IDs preserved; notes keep their text unchanged, and the merge is refused, naming
the parameter, when a moved note would show different text on the parent sheet
because of a `@sheet` reference it types or reaches through a `@project` or
sheet parameter value. The merge does not move buses or bus entries: a child
sheet that has any is refused, naming them. When no child symbol, junction, net label or text note shares an exact
coordinate with a parent symbol, junction, net label or text note, moved
objects keep their coordinates; when any of those child anchors shares an exact
coordinate with one of those parent anchors (including preexisting coincident
anchors split across parent and child), moved objects shift right by the
grid-aligned `offset` reported in the preview.
The sheet symbol, hierarchical ports and child sheet are removed, and boundary
nets are reconnected without changing which component terminals are connected.
Nets with component terminals keep their persistent IDs; a net without
component terminals can receive a new ID when it moves to another sheet.
Non-port net names stay intact. A multi-terminal net whose only name came from
a removed port reverts to its generated number, so a later board update can
report the same connections under a new name; a single-terminal net named only
by a removed port—or a zero-terminal port-only net carrying authored persistent
net properties with no surviving label or port anchor—is refused in both
preview (once conflicts and clashes are clear) and apply rather than dropping
the terminal or silently retiring its persistent net identity. Splitting a selection
onto a new sheet and immediately merging it back leaves part instance IDs,
designators, fields, persistent IDs of nets with component terminals, and board
update previews unchanged (and coordinates unchanged when staying and moved
objects had distinct anchors). Any sheet-local name conflict, designator clash
(never re-annotated silently), sheet parameter conflict, child bus or bus entry, structural refusal, netlist or net-registry
refusal, or relation check refusal leaves the project, revision and history
unchanged.
