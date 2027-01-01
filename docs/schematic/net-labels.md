# Named nets and power symbols

Power symbols are native library definitions placed as ordinary components.
**Capture → Ground** selects GND directly; **P** opens the Power library in the
Parts Catalog. **Value** names the global rail. GND, VCC, VCC (bar), +3V3, +5V,
+12V, VDD, VSS and GNDA are bundled choices, and custom libraries can declare the
same electrical role without depending on their names or drawings.

Power uses ordinary component properties, fields, library-copy authoring and
G/M/R tools. Dragging Value changes its text position; R over Value rotates its
text, while R over the body rotates the symbol. Double-click Value to edit it
in place. G keeps wire contacts and M leaves existing wiring behind. The
bundled definitions start excluded from BOM, board and position outputs through
editable instance defaults. See [bundled libraries](../libraries/builtin-symbol-libraries.md).

## Text labels

**L** creates a local text label; **Ctrl+L** (⌘L on macOS) creates a global label.
Type the name, which starts empty (**Place** stays unavailable until it has
one), set the scope, choose Place and click its electrical anchor. **Auto
(follow pin)** faces the preview away from a snapped pin. Choose a fixed angle
in the form or press **R** to turn the preview and keep that angle for placement.
Default global-label text stays upright on horizontal labels. Escape cancels
the preview. E opens an existing label's properties with its name selected.
Choose a square in the **Anchor** grid to position the text relative to the electrical
contact. For example, bottom left places the text above and to the right of the contact.
New local and bus labels start at bottom left. Global labels default to text
inside the tag. Choosing a grid point positions the name from the contact, so
it can extend outside the tag. The contact, attached wires and tag stay put.

![Properties for LABEL_B with the bottom-right anchor selected](../book/images/net-labels/Properties.png)

With nothing selected, open **Properties → Net labels (project) → Text clearance**.
Choose 0% to 25% of the text height in 5% steps. The default is 10%.
One change applies to every sheet, [PDF export](../manufacturing/schematic-pdf.md)
and [wire cleanup](wire-cleanup.md). Undo restores the previous value.
The gap applies on each non-centred axis of a grid-aligned label. Existing
automatic placement stays the same. Saving a non-default value requires
[project/91](../formats/native-project-storage.md#current-sheet-records).

Older projects open without conversion. Automatic local and bus labels retain
their original horizontal lettering. At 0° the text box starts 20 mil to the
right of the contact and its centre sits 50 mil above it. This displacement
turns with the label. At 180° the right edge replaces the left. Choosing a
grid point or rotating an automatic local or bus label switches it to grid
placement. Old manual offsets still load but no longer move the text.
Saving a sheet with a grid selection requires a reader that understands
[sheet/21](../formats/native-project-storage.md#current-sheet-records).

Open the [parallel wire example](../../examples/net-label-anchors.pc).
Zoom in on the horizontal wires on the left or the vertical wires on the right.
Each group has three wires spaced **0.1″ (100 mil or 2.54 mm)** apart.
The example uses **20%** clearance to make the gap visible.
The **Old default** row repeats the original automatic placement for comparison.
The next three rows correspond to the nine buttons in the Anchor picker.

The demo places each label contact where the text will fit between the wire
ends. Changing the anchor in Properties keeps the electrical contact fixed.

On horizontal wires, **Left** uses the left endpoint, **Center** the midpoint
and **Right** the right endpoint. Compare **CS**, **SCLK** and **ENABLE**
along the bottom row to see the first letters, midpoints and last letters line up.
In the middle row the wire can run through the text. Press **E** over a name
and choose the bottom square in the same column to clear the line.

![Three parallel horizontal wires for each of the nine anchors](../book/images/net-labels/Horizontal.png)

At 90°, the text reads from bottom to top. **Left** starts at the bottom,
**Center** uses the midpoint and **Right** ends at the top. The old default
keeps the letters horizontal, so adjacent names can overlap.

![Three parallel vertical wires for each of the nine anchors](../book/images/net-labels/Vertical.png)

Below the horizontal examples, **Upright** shows smaller, horizontal lettering
beside vertical wires. The **Top**, **Middle** and **Bottom** rows use the
upper endpoint, midpoint and lower endpoint respectively.

![Upright text at the top, middle and bottom of vertical wires](../book/images/net-labels/Upright.png)

The **Bus labels** group below the vertical examples uses the same 20% gap
and 100 mil pitch. Each name ends by the slash on its bus. The thicker stroke
leaves less visible space between the name and the edge of the line.

![Three horizontal and three vertical buses with end-aligned names](../book/images/net-labels/Buses.png)

M picks up the complete label and Delete removes it. Hover or select the label
and press **R** to turn it 90° counterclockwise around its electrical contact.
Local and bus names turn with the label. An anchor chosen in the grid stays on
the same edge or corner of the lettering as it turns. A held drag
moves the complete label; cancellation leaves the document unchanged.

[![Place net label form with Net name, Scope, Rotation, and Place controls.](../book/images/label-form.png)](../book/images/label-form.png)

A local or global text label, or a definition-declared power terminal, connects
exact coincident pins and every wire segment through its anchor, so either contact
at a crossing joins all routes there. A
[hierarchical label](hierarchical-sheets.md) connects the same way, except that it
does not join another hierarchical label or sheet pin at its anchor. A
[bus label](#buses) is not a contact.
Wire legs referencing the same electrical endpoint, such as a junction or symbol
terminal, also connect without a named contact; a geometric crossing alone creates
no connection.
Connected movement of a local or global label retains touching wires, with fixed
pins connected by a wire leg. A part that is grabbed takes along each local,
global or hierarchical label that touches only its pins. A label that something else
holds, such as another pin or a wire that does not move along, stays and is joined to the
moved pin by a wire leg, and so is any label on a part that is rotated or mirrored; the
leg goes away when the pin returns to the label. **M** leaves the labels behind.
Local names join only within their sheet, including hierarchical
interfaces. Global labels and definition-declared power terminals join matching
global names across sheets. Names are case-sensitive, so GND and gnd are distinct.
A local label joins that connection when a matching global name exists on its sheet.

The Browser, Net Inspector, Rules chooser and PCB annotations use the same
readable names. A net with authored names uses the UTF-8 bytewise smallest name;
inspection retains all aliases. This presentation choice does not resolve an
electrical conflict or change which labels connect.

### Removing the last label

A net is named only by its labels, hierarchical labels and power symbols; there
is no separate stored net name. When an edit leaves a wired net with none of
them, the net keeps its connections and falls back to its
[generated name](#generated-names-and-copper-labels). To keep a name on a net
that is joined by wires, leave at least one label on it.

The edit is not refused. Its reply carries `net_names_lost`, one record per net
left unnamed: the old display name `net`, its authored `names`, its persistent
`id`, the generated `new_net`, the continuing net's `new_id` and a `message`.
The editor shows the message as a warning in the status bar, without a dialog,
until the next edit, Undo or Redo. It does so for its own edits and for edits
made through live MCP or the Assistant. Deleting or moving a text or hierarchical label, deleting a
power symbol or a selection, moving a symbol or selection off its wires, and Cut report it. A `dry_run` of
`schematic.delete_net_label` or `schematic.set_net_label` includes the same
records. Nothing is reported when another label keeps one of the net's names, when
the net is renamed, or when no two of its pins stay connected. Whether `new_id`
equals `id` follows the [net identity](../design/net-identity.md) continuation rule.

### Several names on one net

A wire, a shared pin of a multi-unit part or another connection can join anchors
that carry different names, such as a +3V3 and a +5V power symbol. The net keeps
one primary alias in the netlist—picked by the primary alias selection rule
`bytewise_smallest_name` (the UTF-8 bytewise smallest authored name)—and loses
the others. When another net in the project resolves to the same primary name
(for example, local nets on two sheets that both pick `BUS`), display naming
qualifies each colliding net with the encoded occurrence path of the anchor that
declares its primary name (`<path>::<primary>`, such as `Main::BUS` and
`Main/Child::BUS`), and appends a short `~<digest>` suffix if equal paths still
collide; see [generated names and copper labels](#generated-names-and-copper-labels).
**Analyze → ERC** reports such a net once, showing its resolved display name
(`net_name`, including any qualifier), the primary alias selection rule
(`resolution`: `bytewise_smallest_name`), all conflicting names, and the power
symbols and labels that bring them; **Show** goes to the first of them. Two
different power symbol names on one net are an error; any other pair of names is
a warning.

Power symbols and global labels name the net on every sheet, so two different
global names conflict wherever they meet. A local label names the net on its own
sheet only: it conflicts with another name that this sheet's own wires and labels
join to it, but not with the name the net has on another sheet. A hierarchical
label and its sheet pin are the interface between two sheets, not a name of the
net, so a net that is called `SDA` inside a child sheet and `I2C_SDA` in its parent
is not reported. A local and a global label with the same name are one name.

The finding can be [waived](erc-waivers.md); the waiver stops applying when the
net gains or loses a name. The rule id is `multiple_net_names`; see
[the ERC command reference](../automation/board-commands.md#electrical-rules-check).

## Global label shapes

A global label can show which way its signal goes. Its optional shape is
`input`, `output`, `bidirectional`, `tri_state` or `passive`, the same five
words as hierarchical label directions. An input tag points at its anchor and
has a notched far end, like an arrow's tail. An output tag points away from the
anchor and a bidirectional tag points both ways. A tri-state
tag adds a bar across its inner end, and a passive tag is square. A global label
without a shape keeps the plain tag that points at its anchor. Every shape takes
the same space, so changing it moves nothing. The canvas and the schematic PDF
draw the same outline.

The shape is drawing only: it never changes which labels connect, and ERC does
not check it. Local and bus labels have no shape. KiCad import keeps the shape
of each global label. Set it with `shape` on `schematic.place_net_label` or
`schematic.set_net_label`, or clear it with `"shape": null`. An edit that leaves
`shape` out keeps the label's shape while it stays global; a label made local
loses its shape. The label form does not edit the shape yet.

## Buses

A bus label names a range of signals with one label. Choose **Bus** as the
label's scope and write the name as `PREFIX[FIRST..LAST]`: `D[0..7]` stands for
the members D0, D1 … D7, and `ADDR[15..0]` lists ADDR15 down to ADDR0 in that order.
The prefix cannot contain brackets, whitespace or control characters and cannot
end in a digit, so `A1[0..3]` is refused rather than confused with `A[10..13]`.
Indices run from 0 to 9999 without leading zeros, and one bus holds 2 to 64
members. The label form explains a refused name before placement starts.

Each member joins the net of the same name on the bus label's sheet: place
ordinary local labels D0 … D7 on the pins, and the bus groups them. A bus label
is drawn as its name over a short heavy stroke. It makes no contact of its own,
touches no pin and cannot end a wire, and it creates no net named `D[0..7]`:
adding a bus adds no net to the export. A member with no matching name on the
sheet creates no net either. Renaming the bus to `D[0..3]` shrinks
its members; D4 … D7 keep their own nets. A local or global label whose text is
`D[0..7]` stays one ordinary net with that literal name.
An ordinary label touching a pin, wire, or another contact cannot become a bus,
even if the edit also moves it. Its anchor makes an electrical connection, even
inside a wire segment.

Whole-project inspection includes each bus label's name and range.
`schematic.inspect_bus_members` takes its `id` and the sheet UUID when the
project has multiple sheets. It returns the label's members in range order,
with the net each one joins on that sheet. A member has a `null` net when no
ordinary label, hierarchical label, power symbol or sheet pin of that name
exists there.

### Bus wires and entries

Press **B** on a schematic or choose **Bus** in the Connect group. The wiring
crosshair follows the pointer. A dot marks the snapped point and a ring marks
a bus or bus label where the line can connect. In PCB layout **B**
still pours copper.

A bus is a heavy line with horizontal and
vertical legs on the grid. Click a start point, then each corner; a click off
both axes adds a horizontal-first corner. Click the last point again, press
Enter, or click on another bus or a bus label to finish. Backspace removes the
last point and Escape drops the chain, then leaves the tool. Buses join each
other where the end of one lies on another, and a bus label whose anchor lies on
a bus names every bus joined to it.

**Bus entry** places a 45° stub from a point on a bus to a wire end two grid
steps away on each axis. R turns the next entry a quarter turn, and X and Y
mirror it. An entry's wire end is an ordinary place to end a wire: a wire that
ends there is not a dangling wire. Click a placed bus or entry to select it,
drag it to move it, press Delete to remove it, and R, X or Y (or Rotate, Mirror X
and Mirror Y in the Modify group) to turn an entry. An entry's wire end cannot be
placed on a wire end marked no-connect; remove the mark first.

Buses and entries belong to the shared item selection, under the **Wires**
selection filter. Select All, window and crossing boxes, and Shift or Ctrl clicks
include them, and dragging one of several selected items moves the whole
selection. Group Move, Mirror, Delete, Copy, Cut, Paste and Move to New Sheet
then take them along with the wires and labels, so a bus keeps its label and its
entries stay on their wires. A bus or entry carries no contact, so it moves
rigidly and nothing unselected follows it: moving a bus without its label or
entries leaves them where they were. Mirroring flips each entry's direction, and
a pasted quarter turn turns it. A group move, mirror or paste that would put an
entry's wire end on a no-connect mark is refused. A reusable block captured from
a selection that includes a hierarchical label is wrapped in its own sheet, so it
can hold the selected buses and entries. Without a hierarchical label the
selection would be inserted flat, and capturing it with buses or entries is
refused; add a hierarchical label to the selection or capture the whole sheet
instead.

A bus never merges nets and never connects to a pin, wire, junction or label.
Each entry reaches the member whose net its wire is on, so name the wire with an
ordinary label such as D3, as for a bus label alone, or run it to a sheet pin
named D3 on that sheet. A sheet pin supplies the member only when no label,
hierarchical label or power symbol on that sheet has the same name; otherwise
that anchor's net is the member. If several sheet pins have the name, the first
sheet symbol's pin is used. Inspection and the
electrical rules check report what does not fit:

| Rule | Severity | Meaning |
|---|---|---|
| `bus_unnamed` | warning | No bus label lies on the bus. Its entries are not checked. |
| `bus_label_conflict` | error | Bus labels on one bus name different members. |
| `bus_entry_unlabeled` | error | The entry's wire has no name. |
| `bus_entry_not_member` | error | The wire's name is not a member of the bus, for example after the bus label is renamed. |
| `bus_entry_ambiguous` | error | The wire's net carries several members of the bus. |
| `bus_entry_unconnected` | warning | Nothing touches the entry's wire end. |
| `bus_entry_off_bus` | error | The entry's bus end is not on a bus. |
| `bus_entry_several_buses` | error | The entry's bus end touches buses that are not joined. |
| `bus_entry_several_nets` | error | The entry's wire end touches several nets, such as two wires crossing without a junction. |

Labels that list the same members in another order agree. Open bus ends and
open entry ends show the dangling-end mark.

`schematic.draw_bus` takes `points`; `schematic.set_bus` replaces a bus's points
and `schematic.delete_bus` removes it. `schematic.place_bus_entry` takes the bus
point (`x_nm`, `y_nm`) and a `direction` (`up_right`, `down_right`, `down_left`
or `up_left`, on the sheet's Y-down axis); `schematic.set_bus_entry` moves or
turns one and `schematic.delete_bus_entry` removes it. Each takes the sheet,
`expected_revision` and `dry_run`, and is one undo step. The item lists of
`schematic.move_items`, `schematic.mirror_items`, `schematic.delete_items`,
`schematic.copy`, `schematic.cut` and `schematic.split_sheet` take optional
`buses` (`bus-N`) and `bus_entries` (`bus-entry-N`) lists, and the
split preview lists the `buses` and `bus_entries` it moves. `schematic.inspect_buses`
returns the sheet's buses, entries, bus groups with their labels and members,
and each entry's `status`, `member` and the names involved. Whole-project
inspection lists `buses`, and `bus_entries` with each entry's status.

Not yet supported: taps from one bus to another bus, buses passed through
hierarchical labels and sheet pins, and bus groups such as `{SDA SCL}`.

## Generated names and copper labels

Meaningful unnamed nets use neutral names such as **Net-0001**. The number belongs
to the persistent net identity, rather than a component or pin. Renaming or deleting
its representative component does not rename a surviving net. An authored signal
name takes precedence, while the saved number remains available if that name is
removed. Bare unused pins and unnamed one-pin/orphan stubs remain unconnected:
the netlist export lists a pin with only a dangling wire under `unconnected`, and
schematic inspection marks its wire group `placeholder`, so its **Unconnected**
status text is never confused with an authored net of that name.

New or changed electrical networks receive numbers in the same shared transaction
that reconciles their identities. Continuations keep their number; a split keeps
it on the identity's selected continuation and assigns fresh numbers to the other
meaningful branches. A true merge receives a fresh identity and number. Retired
numbers remain reserved. Undo/Redo restores the recorded decisions instead of
renumbering the graph. See [net identity](../design/net-identity.md) for ambiguous splits.

Opening or inspecting an older project does not allocate IDs or modify its files.
Its read-only projected numbers are adopted from the **before** graph on the next
topology transaction, so deleting an old naming anchor cannot change the number
during that adoption. Physical edits and unchanged saves leave the registry alone.
Numbers are display data, not command authority: UUIDs and typed anchors still
determine the net and all electrical operations.

Authored names retain bytewise alias selection and scoped qualification. Equal
primary names gain encoded occurrence paths; a generated name colliding with an
authored literal uses `Generated` as its qualifier, independent of component
location. Remaining collisions use the shortest unique lowercase SHA-256 prefix,
starting at eight characters and extending by two. Tokens keep ASCII letters,
digits, underscore, hyphen and plus; other UTF-8 bytes use uppercase percent
escapes. Unavailable electrical targets show **Unresolved net**.

Shared headless/live inspection includes `board.netlist` with its
accepted/schematic basis, primary names, electrical aliases and typed membership;
pending schematic names remain in the schematic netlist. The accepted board
keeps its reviewed names until Update PCB accepts the new presentation.

**Layers → Net names** controls the PCB overlay for one view, with
`view.set_net_names_visibility` providing the same live command. The setting
survives local arrangements without changing document history. Pads retain their
numbers and add a net name when both lines fit. Via names span the full diameter,
centered over the hole with a fine outline around the letters. Sufficiently wide,
long visible tracks repeat upright names along their axis. Narrow copper, short
segments and distant zoom omit text before it would overflow copper or become
unreadable. Hidden copper layers omit their track labels.

An accepted PCB keeps its reviewed name baseline while schematic changes are
pending. Properties and inspection report **Schematic update pending** for net
name or membership differences. Reviewed Update PCB accepts the new names with
connectivity; Cancel changes neither, and Undo/Redo restores the accepted state.
[Baseline format 4](../formats/native-project-storage.md) retains generated names across
native save/reopen. Older baselines preserve their stored authored names and
historical reference/designator fallback until an explicit reviewed update
adopts the complete presentation snapshot.

## Shared commands

Use `schematic.place_symbol` with an exact library/item/revision/digest selection
for power definitions. Optional `value` overrides the initial Value. Standard
component field, movement, deletion and history commands apply to these instances.
The definition's `behavior` explicitly identifies the globally named terminal.

`project.set_net_label_clearance` takes `percent` (0, 5, 10, 15, 20 or 25)
and `expected_revision`. Inspect `project.net_label_clearance_percent` for the
effective value, including the default.

`schematic.place_net_label` creates text labels with `name`, `style` (`local`,
`global` or `bus`), `x_nm`, `y_nm`, optional quarter-turn `rotation`, optional `text`,
optional [`shape`](#global-label-shapes) and `expected_revision`. `schematic.set_net_label` accepts the same properties plus
`id`; `keep_connected: true` retains physical contacts when moving. The GUI uses
connected movement. Optional `auto_heal` controls route cleanup and defaults on.
In `text`, pair `align` (`start`, `middle`, `end`) with `vertical_align`
(`top`, `center`, `bottom`) for grid placement. For example, bottom right
uses `"align":"end","vertical_align":"bottom","offset":null`. Set text
`rotation` to zero to follow the label. Without `vertical_align`, the text
angle is absolute and placement is automatic. The reader retains legacy
`offset` values but ignores them for placement. Choosing a grid point in
Properties clears the old offset. Omitting `text` preserves existing appearance.

`schematic.delete_net_label`
removes the label and directly attached wires in one undoable transaction.
Each of the three accepts `dry_run: true`: the edit is validated, nothing changes,
and the reply lists every native document the edit would change, before and after,
with any new identities marked provisional.

Supply the sheet UUID when more than one sheet exists. Inspect `net_labels` for
text-label records and endpoints such as `{"net_label":"net-label-7"}`.
Bus labels have no electrical endpoint. Power
instances instead have ordinary symbol/component IDs and terminal endpoints.
Both the live editor and headless MCP use these same schemas and transactions.

## Storage and limits

Each sheet supports 256 text labels, with names of 1–200 characters without
surrounding whitespace or control characters. The native writer uses
[sheet format 10](../formats/native-project-storage.md#current-sheet-records),
or format 11 when the sheet has parent pin positions. Among historical formats, named
labels require sheet/3 or later, symbol field layouts require sheet/4 or later,
and explicit label text layouts require sheet/5 or later. A bus label is an
optional `"style": "bus"` record in the same net-label array. It does not change
the written format or the normal migration from older sheets. Builds without
bus-label support refuse the record. Buses and bus entries are optional
`buses` and `bus_entries` arrays, written one record per line only when a sheet
has them; such a sheet is saved as sheet format 15 (17 with a locked wire, 19 with a drawing, 20 with a drawing and a locked wire) and other sheets keep their
format. A sheet holds at most 256 buses of up to 66 points and 512 entries.
Builds without bus support refuse a sheet holding them as a newer format.
Power uses the normal component budget
and project-pinned native definitions, including offline reopening and Home
previews. The former `power`, `power_bar` and `ground` net-label styles and their
separate editing tools have been removed. Opening an existing split project
migrates these records in memory to pinned revision-1 `power/vcc`, `power/vcc-bar`
and `power/gnd` native symbols. Their net names, positions, quarter-turn rotations,
authored junctions and wire routes survive; directly attached wire endpoints are
redirected to the new native terminals. New component identities are allocated
above the retained watermark through the shared placement command. First Save
persists the upgrade; previews and Open do not rewrite the source. Unaffected
documents retain their bytes. New editing commands still refuse retired styles.
