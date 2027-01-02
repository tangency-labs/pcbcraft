# Properties and library editors

The properties inspector and the symbol/footprint editors share Craft controls,
but edit different things. Properties changes a selected project's component or
placement. A library editor authors a definition with its own identity, draft,
validation, undo and save lifecycle. Opening a definition must not silently change
its placed copies.

The user requested compact and expanded properties following PCBcraft Next, plus
symbol and footprint editor workspaces on November 7, 2026. The presentation
reference is Next's `src/desktop/inspector.rs` at
`568cd495397a91563e563e7163efb226d84fa83a`, MIT OR Apache-2.0, and the user's
read-only `02-schematic-properties.png` FigCraft export. Neither design files nor
the prototype are modified by this work.

## Product notes from published manuals

These observations describe documented behavior, not independent usability tests.
Only publisher user documentation was consulted. No KiCad/Altium implementation,
icons, artwork, library assets or example project files informed the implementation.

| Reference | Documented feature | PCBcraft direction |
| --- | --- | --- |
| [KiCad 10 Schematic Editor](https://docs.kicad.org/10.0/en/eeschema/eeschema.html), Editing symbol properties / Properties Manager | A selection inspector complements a detailed properties dialog; compatible properties can be edited across a selection. | Keep the compact inspector and expanded form on the same command path. Add bulk editing only for explicitly supported common properties. |
| Same manual, Creating and editing symbols | The symbol editor separates graphics, terminals and fields; library edits and schematic-copy edits have different update scopes. Pin tables support larger devices. | Preserve stable terminal identities. Make source versus project-copy editing explicit, and review updates to existing components. Multi-unit authoring is available; pin tables can be previewed and validated, and a table that fits the [symbol generation limits](../capabilities/libraries.md) generates one symbol unit per table unit. Re-importing a changed table previews the differences against the current symbol by terminal number. |
| [KiCad 10 PCB Editor](https://docs.kicad.org/10.0/en/pcbnew/pcbnew.html), Footprint editor / Footprint pads | Footprint authoring has its own canvas; pads have explicit numbers, geometry and technology. Repeated placement, pad tables, arrays and defaults assist larger packages. | Start with original SMD and plated-hole geometry supported by the native schema. Keep pad numbers distinct from positions and preserve mappings. Provide arrays with automatic unused numbers; leave bulk pad tables for a subsequent slice. |
| Same manual, Checking footprints | Checks cover courtyard problems, holes/annuli, incompatible layers and copper or silkscreen collisions. | Report the checks actually implemented. A definition passing schema validation must not be presented as manufacturing-qualified or as passing full DRC. |
| [Altium: Creating a Schematic Symbol](https://www.altium.com/documentation/altium-designer/components-libraries/creating-schematic-symbol) | Graphics and electrically active pin ends are separate; symbol-level and primitive-level properties are contextual. | Keep the selected primitive's inspector separate from definition metadata. Show connection points clearly while editing. |
| [Altium: Creating a PCB Footprint](https://www.altium.com/documentation/altium-designer/components-libraries/creating-pcb-footprint) | Origin/grid setup, numbered pads, overlays and mechanical graphics support footprint construction; dimensions should be checked against component specifications. | Make the placement origin visible, support exact unit-aware dimensions and separate copper, silkscreen, fabrication and courtyard purposes. Mask/paste behavior and 3D need explicit subsequent contracts. |
| [Altium: Elements of the Environment](https://www.altium.com/documentation/altium-designer/design-environment-elements) | Properties changes context with the active document/selection and can use collapsible regions; document editors and host panels have separate roles. | Retain PCBcraft's ribbon, Browser, floating cards, themes and view ownership. Use contextual sections rather than copying Altium's visual chrome. |

The manuals were consulted on November 7, 2026; the Altium symbol and footprint
pages identify October 15 and October 14, 2026 updates respectively. These links
are behavioral references, not permission to inspect implementation pages or to
reuse separately licensed content.

## Properties behavior

[![Symbol properties for R1, showing its reference, value, footprint and placement fields.](../book/images/symbol-properties.png)](../book/images/symbol-properties.png)

The compact inspector belongs to the focused editor's selection. Counterpart
highlights do not grant edit authority. Reference, value and orientation are
applied atomically; typing in a draft does not change the project. Expanding the
form does not create another draft or undo history. Invalid input stays editable,
Cancel leaves the document unchanged and stale view/project revisions are refused.

A schematic wire selection offers **Net rules…** and inline **Net appearance** fields.
Appearance follows the whole logical net across supported sheets: wires joined
into one net by matching global labels all repaint, while same-named local labels
on different sheets remain separate nets. The fields edit optional RGB color
and stroke width, with `100%` representing the default stroke. The shared
`nets.set_appearance` and `nets.inspect_appearance` commands
back the fields, so MCP uses the same edit path with width in hundredths of a
point. Stroke width is a screen-space width and stays readable at every zoom. Color is
presentation only; selection, hover and error indicators keep their own colors and
a contrasting screen-space underlay, so a selected wire stays readable even when its
net color matches the active theme's selection accent or its stroke is at the maximum
width. Handles still appear only for a single selected wire with an interior corner
or a junction end. Repeated instances are not supported; appearance across them is
tracked in [#441](https://github.com/tangency-labs/pcbcraft/issues/441).

Selecting wires or net labels on distinct nets shows the selection’s appearance and class
assignments. Mixed values are preserved until a field is set for all or reset to
the theme default. **Assign class** and **Remove class** change membership in the
selected rule class. **Apply changes** commits the pending fields together so one
Undo restores the previous values on each net.

Footprint selection includes a physical preview, explicit terminal-to-pad map
and an expandable source/license section. Assignment pins a definition without
placing copper. Initial board placement stays a separate command. A placed
package cannot be silently exchanged by this chooser.

## Workspace and window ownership

Symbol Editor and Footprint Editor appear alongside Schematic and PCB layout
in the shared workspace picker. Each has Draw, Library and View ribbon tabs,
a canvas, Browser and compact/expanded Properties. The picker can open them
here, beside the current pane or in a new native window. The Symbol Editor's
View ribbon has a Pin types toggle (see [Pin type labels](#pin-type-labels)).
Their View ribbon also provides Split, Detach/Dock and New window, using the same host/layout
controller as project views. Browser builds support splits within one tab.

Up to four definition documents can remain open, each with one session and undo
history shared by its views. Selection, camera, panel visibility, ribbon tab and
pending fields belong to individual panes. Closing a pane or non-last window
retains the document and its unapplied fields; Review edits can recover fields
from a closed pane. The last window and explicit Quit protect unsaved definitions
before the ordinary project-close decision. The item an editor creates when you
first open it has nothing to save until you edit it. Closing the original native window
preserves the remaining window's identity and services.

Definition pane placements currently last for the application session. While
library panes are present, the last saved project arrangement is retained rather
than writing runtime definition IDs into project arrangement storage. Arrangement
creation, selection, renaming and removal are refused while library panes remain
in the layout. Opening a project binds arrangement bookkeeping immediately while
preserving those panes; returning to a project workspace does not trigger a
delayed saved-layout restore.

Each definition document owns its history and dirty state. A canvas owns only
selection, camera and tool drafts. Closing or moving a view must not publish a
definition, discard unsaved work without a decision or transfer project ownership.
The existing project remains the authority for applying a reviewed definition
change to a placed component. Project-local variants leave source libraries alone.

These notes do not close #50, #78 or #79 by themselves. Electrical-rule coverage,
further source integration, manufacturing layers, arbitrary shapes
and reviewed library-to-project updates need their own supported contracts and
acceptance evidence.

## Authoring basics

[![An editable copy of the Resistor 0603 footprint in the Footprint Editor, with its pads and reference text on the canvas, its items in the Browser, and its Properties.](../book/images/footprint-editor.png)](../book/images/footprint-editor.png)

Choose **Symbol Editor** or **Footprint Editor** from the workspace picker.
The picker remains accessible in compact headers, and each editor's **Library → New**
creates another definition of its kind. **Library → Open** loads a saved item.
Switching through the picker retains document-local selection, camera, ribbon,
panel visibility and unfinished property fields. It cancels an unfinished pointer
gesture without committing it.

The project **Libraries** ribbon groups source management, saved-item Open,
Resume and **Edit copy**. Edit copy forks the focused view's selected symbol or
physical footprint under a new identity, entering its matching editor workspace
while leaving the source and placed instances unchanged. File has no workspace
launchers; inside an editor it holds document operations.
The browser tree selects definition metadata or a stable primitive ID.
Compact and expanded properties share one revision-bound draft, including invalid
typed lengths; Apply commits once, and Reset discards only those field edits.
Closing the expanded form without Apply (Close, Escape or a click outside) also
discards them, so no unapplied field is left holding the canvas.

A symbol's **Definition** properties group its default fields under their names:
**Reference**, **Value** and then each optional field. Every group holds that
field's text settings, such as **Visible**, **Show name** and **Height (mm)**;
an optional field's group also holds its name and value.

Symbols have integrated pin leads with length, four directions, name/number visibility,
label sizes and line, inverted, clock or inverted-clock styles. Electrical type is
independent of the graphical marker. Newly created pins have a visible lead;
older saved items without appearance keep their separate drawing intact. An explicit
Edit copy integrates a legacy lead only when its axis-aligned stroke is unambiguous;
a legacy pin can also gain a lead through Properties → Add pin lead → Apply.

Both editors draw lines, rectangles, circles, parameterized arcs, polylines and
stroke text. A two-click arc starts as a semicircle; Properties sets its exact
start/sweep angles. Polyline clicks add vertices; Enter/double-click finishes an
open path and clicking the first vertex closes it. Symbol drawings support no
fill, solid fill or background fill (filled polygons must be convex). Background
fill is meant for symbol bodies: the Symbol Editor and the schematic paint it in a
shared symbol-body colour for the theme, and PDF export prints it opaque white.
Solid fill uses the drawing ink, for small marks such as arrows and dots; pin
names, numbers and other lettering use the surface colour where a Solid fill
is visible (white in PDF). Rectangles clip the lettering at their edges, and
circles and filled polygons choose the lettering colour at its anchor. Footprint
artwork carries fabrication, silkscreen or courtyard purpose and physical stroke
width. A selected closed silkscreen rectangle, circle or polyline shows **Fill**
in Properties, with **None** and **Solid**; Solid fills it, for example as a
pin-1 mark, and the outline may be any shape that does not cross itself. Other
purposes and open shapes show no Fill. A filled shape may have a zero stroke;
choosing **None** for one shows a warning until its **Stroke** is above 0 mm,
because nothing of it would be drawn, and **Apply** refuses it until then. A fill
sent to another purpose or an open shape is refused with the reason. Live MCP targets the choice as
`definition_properties:{view}:{unit}:{object}:field:artwork.graphic.fill`, with
its options at `…:none` and `…:solid`, followed by the form's `…:apply`. A
filled footprint exports in
[`pcbcraft-footprint/23`](footprint-schema.md#filled-silkscreen-artwork). Text
retains editable content, size, alignment and rotation rather than becoming
anonymous line segments.

Footprint **Definition** properties can enable a generated silkscreen reference
and set its default X/Y offset. The editor shows the whole `REF` at that position
and warns below the offset fields when that template may violate the default pad clearance.
The native definition retains the offset when exported or forked.
The same properties can mark the footprint as requiring a courtyard, so the
library check reports it while it has pads and no courtyard outline. A selected
courtyard outline, including an existing courtyard rectangle, shows optional
minimum and maximum heights in millimeters. You can set them without redrawing
or changing the rectangle's size or rotation. Leaving a field empty keeps the
board surface or no upper limit. Two supported courtyard polygons can share
plan area if their height bands are disjoint or only touch. For unsupported
shapes such as circles, the checker compares combined plan bounds and enclosing
height bands instead, so it can warn even when no individual bands overlap.
Regenerating a courtyard with **Replace existing courtyard** keeps the height
band the replaced outlines share, and the dialog names it before you press
**Generate**. If the replaced outlines have different bands, the dialog lists
them and **Generate** stays disabled until you choose **Replace without a height
band**; the new outline then has no band, and Undo restores the old outlines.
Over MCP, `generate_courtyard` refuses that case unless `discard_height_bands`
is `true`.

The same properties show the assembly label. By default it sits at the body
centre with no rotation and the default text size. **Custom label position**,
**Custom label rotation** and **Custom label size** each replace one default with
typed values, starting from the current default. Clearing a custom setting and
enabling it again in the same edit also starts from the default, not from the
value it replaced. **Reset assembly label** returns
every setting to its default. The canvas previews `REF` at the resolved
position, rotation and size on the fabrication layer. The settings are an
optional record: changing them leaves the authoring format unchanged, and
exports write [`pcbcraft-footprint/22`](footprint-schema.md#assembly-label), or
`pcbcraft-footprint/23` with filled silkscreen artwork.
Live MCP sets them with the `app.library_edit` `metadata` action's optional
`assembly_label` member. Omitting it keeps the current settings, while `null`
or `{}` resets them to the defaults. An object sets the settings with the members
and limits of the published record: `position` and `size` must be objects rather than
positional lists, and `rotation` takes whole degrees 0 to 359. Unlike the published record, the edit accepts an empty object.

Footprints support SMD/plated through-hole rectangular, rounded, circular and oval
pads. Pad numbers accept the same 1–8 alphanumeric/`+`/`-`/`_` spelling as terminal
identifiers. Through-hole selection supplies a drill default and validates a
positive annulus; circles share one diameter. Slot/pad-stack/mask/paste editing
is still outside this slice.

Modifier-click and directional selection boxes select groups; the Browser supports
modifier selection too. It starts collapsed in the Symbol Editor, where the
[Pin table](#edit-pins-in-a-table) finds pins by number and name. Draw/Modify/Copy ribbon groups expose move, quarter-turn
rotation, mirrors, delete, duplicate, clipboard and rectangular arrays. An array
includes its original cell, accepts unit-aware row/column pitches and creates unused
electrical numbers in row order. The whole operation is one validated undo step.
Duplicate and paste have a cancellable placement preview. The internal clipboard
works between documents of the same kind. Pin/pad repeat placement inherits the
selected prototype's dimensions, type and orientation while allocating an unused
number; in a multi-unit symbol that is a number no unit uses yet. Selected pin names
remain unchanged so users can name related signals.

Fields accept explicit mm, mil or inch lengths and store integer nanometres.
Drawing and movement snap to the editor grid. A new symbol keeps attachment
points on the 1.27 mm grid within ±12.7 mm and drawing within ±100 mm. An edit
beyond that moves the draft to [version 6 or 8](symbol-schema.md) in the same
Undo step, so pins may reach ±100 mm, or ±500 mm in a version-8 definition. Set origin moves the entire definition relative to one selected anchor,
subject to the same validation. The origin remains visible on the canvas.
M starts a move, R/Shift+R rotates, P places a pin/pad, L draws a line, T places
text, E/double-click opens expanded properties and Escape cancels a gesture.
A selected line, arc, polyline, rectangle or circle has a translucent halo along its
ink, and a selected rectangle or circle also has a faint tint inside, drawn under
pads, pins and text.
A single selected rectangle or circle shows drag handles: corners and edge
midpoints resize a rectangle, and four points on a circle set its radius. A drag
snaps to the grid, previews live and commits one undoable edit on release;
Escape or a right click cancels it, and a zero width, height or radius is refused.
Resizing a rectangle also moves the symbol pins attached to each side that moves,
in the same undo step and in the live preview. A pin is attached when one end of
its lead lies on that side and the lead points outward. Each side's pins move by
that side's change, so a corner moves the pins of both its sides. Attachment
depends only on where the lead ends, so a pin whose lead ends on a resized side
moves even if it also lies inside another rectangle; pins on sides that do not
move and pins in other units stay put. A pin that would fall off a shortened side
stays where it is, and the usual pin checks then apply. Pins without an
integrated lead never move. A pin on the 1.27 mm grid stays on it: a resize that
would carry it off the grid is refused. Dragging a handle past the opposite side
flips the rectangle and moves no pins. Hold Alt while dragging to resize only the
shape. Over MCP, the `app.library_edit` action `resize_rectangle` with
`object`, `min` and `max` moves the attached pins the same way by default;
`shape_only: true` resizes only the shape, and `replace` still swaps one
primitive alone.
Courtyard outlines keep their own vertex handles.
Where a selected path's vertices crowd together on screen, their handles shrink and
then disappear so the line stays visible. Zoom in to show them again. Outlines on
the PCB canvas do the same.
Ctrl/Cmd+A/C/V/D select all, copy, paste and duplicate in the focused canvas.
Schema validation checks geometry, unique numbers and valid drills/annuli; it does
not perform manufacturing DRC. Drafts can temporarily have no terminals or pads
and still save/reopen. Native export requires a terminal for a symbol, or a pad
or circular non-plated hole for a footprint.

The editable JSON envelope has its own versions. Plain single-unit and multi-unit
symbol drafts start at `pcbcraft-library-item/1` and `pcbcraft-library-item/2`,
respectively. Adding an alternate pin function or opening a version-5 native
symbol for editing uses `pcbcraft-library-item/5`. Removing the last alternate
keeps that version. Symbols with [swap groups](symbol-schema.md#pin-and-gate-swap-groups) use
`pcbcraft-library-item/20` and export `pcbcraft-symbol/12`. Footprint drafts use `pcbcraft-library-item/1` by default,
`pcbcraft-library-item/3` with non-plated holes, `pcbcraft-library-item/4` with
plated slots, `pcbcraft-library-item/9` with per-layer pad stacks,
`pcbcraft-library-item/10` with format-14 extended footprint records, and
`pcbcraft-library-item/11` with windowed paste openings. A
footprint draft with a courtyard height or the courtyard requirement uses
`pcbcraft-library-item/13` until both are removed, and one with filled silkscreen
artwork uses `pcbcraft-library-item/16` while the fill remains. One with a rule area that
[allows pad nets](footprint-schema-v14.md#allow-the-nets-of-some-pads) uses `pcbcraft-library-item/17`,
and one with a [hole tolerance or press-fit](footprint-schema-v14.md#hole-tolerance-and-press-fit) uses `pcbcraft-library-item/18`.
A castellated pad selects `pcbcraft-library-item/19` instead. The envelope records definition identity,
revision, provenance (including a forked footprint’s original source record and
a version-9 symbol’s [`source`](symbol-schema.md#source-provenance), kept in
`pcbcraft-library-item/12`)
and stable primitive IDs separately from project storage.
Its object order is deterministic, with a 1 MiB encoded size limit, up to 512
primitives per symbol or 1,536 primitives per footprint (covering up to 1,024
pads plus artwork, mechanical holes and legacy graphics), and 64 undo snapshots
per document. The footprint schema itself allows 1,024 pads, 256
parameterized artwork objects, 64 legacy technical rectangles and 64 legacy
silkscreen paths.
Object/content allocation counters survive
Undo and save/reopen, so deleted IDs and observed content revisions are not reused.
Undo can therefore leave allocation bookkeeping unsaved even when geometry returns
to its saved state. Runtime document IDs and edit revisions are not saved. Save Library Copy publishes a new `.pcitem.json` file atomically on
desktop and refuses existing destinations, including source files. An exact
captured snapshot becomes saved only after publication and sync succeed; newer
edits remain unsaved. Open validates an editor file into a new document. If that
identity (kind, library and id) is already open, Open and Parts Library Edit switch to
the open document instead, with a status-bar notice; the file is not loaded, its
edits, history and view are kept, and the document limit does not apply. A cancelled picker or failed write
leaves documents intact. Browser downloads and native-definition exports do not
confirm a durable editor save, so they retain the unsaved state.

**Library › Browse** shows Parts Library beside the document (#619). When a loaded
source holds the document's library identity, Parts Library selects that item. The
document's publish source is searched first, then the other loaded sources: the first
one holding the document's published revision wins, otherwise the first one holding
the identity, with its latest revision. Conflicting revisions are not selected. A new
draft opens Parts Library with nothing selected. A Parts Library pane already open in
the same window is reused instead of opening another, and then shows the selected item
in place of what it showed before. The document keeps its pane, history and unsaved
edits. Live clients use `app.library_document_browse` with the editor pane's `view`.

**Edit Library Symbol…** and **Edit Library Footprint…** start from a placed part
(#1310). They are in the context menu of a symbol or footprint and in its Properties, and
open the library item beside the schematic or PCB, which stays visible. The editor opens
the revision the project pins, even when the library has a newer one; publishing then asks
for the usual [older-base confirmation](native-library-sources.md#edit-and-publish-native-items).
If the item is already open, its document is shown with its edits kept. One editor pane
serves every part: the next item replaces the one shown there, and an unchanged document
then closes. If the one shown has unpublished changes, the app asks first: **Keep open**
leaves it under **Documents**, **Discard changes** closes it, and **Cancel** stays on it.
Opening and publishing leave the project unchanged. A highlighted strip above the editor
canvas names the destination library and the part, for example *Library symbol · Publish writes to
Workshop, not to J1 in this project*. The Publish dialog adds that projects loading that
library can use the new revision while the part keeps the revision it pins. Placed footprints take a new revision after you review **Libraries → Updates**; placed plain
symbols take a new drawing, name, default value or appended units (which start unplaced; new
terminals require no footprint), and existing pins must keep their connection points and names.
Any other change is refused. A generic part shares that existing-connection requirement for a
newer revision of its own symbol, and even with an assigned footprint it may add terminals when
every package variant has a valid mapping for them to previously unconnected pads; see
[adopt compatible revisions](native-library-sources.md#adopt-compatible-revisions).
Both cues disappear once the document is published as a copy under a new identity, and
live clients read them from `opened_from` (reference, library, item ID and the revision
pinned when the document was opened)
in the document's `inspect_editor` entry. The action needs one selected part whose exact pinned
revision is in a loaded writable library. Otherwise it is disabled, and its hover text gives
the reason: a read-only library, a library that is not loaded, a conflicting revision, a
library revision whose content differs from the project's, or an item that exists only in the project. For read-only and project-only items, use **Edit copy**.
Publishing needs the desktop app, so the action stays disabled in the browser build.
Live clients select the part and call `app.library_edit_selected` with the `view` and `kind`.
The command does not ask: a changed document it replaces always stays open.

Export Native Definition writes a new standalone file. Exports and new
published revisions use [`pcbcraft-symbol/5`](symbol-schema.md) for symbols, or
the wider format the draft has moved to or was opened in, and
[`pcbcraft-footprint/22`](footprint-schema.md) for footprints, including after
optional records are removed, or [`pcbcraft-footprint/23`](footprint-schema.md#filled-silkscreen-artwork)
for a footprint with filled silkscreen artwork, or
[`pcbcraft-footprint/24`](footprint-schema-v14.md#allow-the-nets-of-some-pads) with a rule area that allows pad nets, or
[`pcbcraft-footprint/25`](footprint-schema-v14.md#hole-tolerance-and-press-fit) with a hole tolerance or press-fit.
A castellated pad selects [`pcbcraft-footprint/26`](footprint-schema.md#castellated-pads) instead. Older published and project-pinned revisions
keep their original formats and addresses. Keep the editor item for the symbol's license
and stable editor primitive IDs. If the license is unknown, record it before
saving or exporting. Native source registration/search is available through
the **Library** workspace (also reached through **Libraries → Sources**), as described in the [source guide](native-library-sources.md).
Deliberate application of an authored definition to a project remains follow-up
work; desktop **Library → Publish…** adds validated native revisions to a writable
registered folder and refreshes its catalog. **Save Library Copy** retains its
separate draft-file meaning. See [native publication](native-library-sources.md#edit-and-publish-native-items)
for identity, older-base warnings and write/recovery behavior.

Live MCP switches the five available workspace types through `app.set_workspace`
and discovers `app.library_new`, `app.library_fork_selected`, `app.library_edit_selected`,
`app.library_edit`, `app.library_view`, `app.library_focus`, `app.library_open`, `app.library_save`
and `app.library_close`. Forking addresses an explicit source view ID.
`inspect_editor.workspace` identifies the visible workspace, while
`inspect_editor.library_editors` reports document IDs,
primitive records, dirty fields and each document's revision. `app.library_view`
accepts an explicit pane ID and controls its ribbon, Browser, Properties and
navigation. `app.set_workspace` accepts source pane and placement; ordinary
`view.split`, `view.open_beside`, `view.detach`, `view.dock`, `view.open_window` and
`view.close` use the same layout path for definition and project views. Edits require
that library revision and use the same engine authoring transactions as the GUI.
Headless project sessions do not yet host these editor documents. Bulk tables, arbitrary pad shapes, mask/paste, 3D, browser/remote publishing
and reviewed updates to placed components remain follow-up scope under #78/#79.

### Mark a castellated hole

In the footprint editor, select a circular through-hole pad and check **Castellated**.
Apply the edit to record the intent. Switching to a surface pad or plated slot
clears the mark. Placed castellated pads are read-only in Pad Properties; edit
the library definition instead. This mark does not authorize edge clearance
exceptions or change fabrication files.

## Make a power symbol

A power symbol names its net across the whole schematic with its **Value**, like
the bundled `+3V3` and `GND`. To make your own:

1. Clear the canvas selection, or choose the definition in the Browser, so
   Properties shows **Definition**.
2. Turn on **Power symbol**.
3. Check **Power pin**, the pin that carries the net. PCBcraft suggests the first
   pin with the electrical type Power in, or else the first pin.
4. Set **Value** to the net name, such as `+3V3_SENSOR`, and choose
   **Apply**.

Turning it on also turns on **Exclude from board**, **Exclude from bill of
materials** and **Exclude from pick-and-place files**, as on the bundled power
symbols. Without **Exclude from board**, Update PCB would ask for a footprint.
The reference is hidden and its prefix becomes `PWR`, so the symbol uses up no
part number. You can change all of these before **Apply**.

Turning **Power symbol** off makes an applied power symbol ordinary again: the
three exclusions go off, the reference is visible and the prefix `PWR` becomes
`U`. If you change your mind before **Apply**, switching back restores the
settings you had. Each **Apply** is one Undo step.

The power pin can't be deleted or given another number in its pin properties.
Choose another **Power pin** first, or change the number with
[Remap pins](#review-pin-renumbering), which updates the power pin too. In a symbol
with several units, only a placed unit that has the power pin names the net.

The checkbox is disabled while the symbol has no pins, and for a symbol with a
simulation model. Symbols already placed in a project keep the revision they were
placed with.

Live MCP targets are `definition_properties:{view}:{unit}:definition:power_symbol`
and `…:power_pin`, with one option per pin at `…:power_pin:{number}`.

## Pin type labels

The Symbol Editor writes each pin's electrical type (Input, Output, Power in,
Passive and so on) as a small label in the accent colour beyond the pin's
connection point, in line with the lead. Labels on vertical pins read from
bottom to top. The label scales with the pin numbers and is left out when it
would be too small to read. Fit keeps the labels in view.

The labels are editor presentation only. They are not part of the symbol and
are not drawn on the schematic or in any output. **View → Pin types** switches
them off and on for the open symbol; pins without a native lead are not
labelled.

## Alternate pin functions

Select a pin in the symbol editor, add a pin lead if it has none, then open
**Alternate pin functions** in the pin properties. Add or remove rows, set a
name and electrical type for each, then apply the primitive edit. Other drawings
of the terminal share that definition. Live MCP can use the same
`app.library_edit` `replace` action with the `alternates` list on the pin primitive.
Publishing a definition does not update already pinned instances.

For a placed symbol, open **More properties → Pin functions** and use the name
menu beside a terminal with alternates. Choosing a function applies immediately
and changes the effective name and type across that part's placed units.
**Primary** restores the definition's default. Undo reverses one choice; closing
the properties form does not undo it. The choice doesn't move any wires or
change terminal numbers or the pin-to-pad mapping.

MCP uses `part_instances.set_pin_function` with `target: {part, terminal}`,
`function` (exact name or `null` for the primary) and `expected_revision`.
`dry_run: true` returns the same before/after function report without editing.
A stale revision or unknown selection is refused; selecting the current function
is a no-op.

## Edit pins in a table

In a Symbol Editor, **Library → Pin table…** or the Library ribbon's **Pin table**
lists every pin of every unit in one table: unit (for multi-unit symbols), number,
name, electrical type, style, orientation, length, X and Y, with lengths and
coordinates in millimetres. The header shows the pin count, the number range and
numbers that repeat within one unit; a number shown in several units is one shared
terminal, not a duplicate. The table uses the shared toolkit's compact rows, so a
large symbol shows more pins at once than the regular library tables. A click on a
value edits it in place with the toolkit's table cell editor or the dropdown of the
Properties panel. Headers sort the rows, **Unit** narrows them, the
**Add pin** row adds a pin that continues the unit's last pin and edits its first
cell, and each row's bin deletes it. An added pin whose number another unit already shows joins that terminal
and takes its name and type. A sorted table stays sorted when a pin is added or an
edit in the sorted column ends. A pin without a native lead shows an empty length
and keeps no lead unless a length is entered; its style and orientation are
read-only until then.

The canvas highlights the pin of the row clicked or edited last, and pans when the
dialog would cover it. The dialog can also be dragged by its title bar. A pin of
another unit is shown with that unit's drawing while its row is picked. The
highlight changes neither the selection nor the active unit and ends when the table
closes. A pin added in the table is highlighted only once **OK** has added it and the
table is opened again.

While a cell is being edited, the table can be filled from the keyboard. Opening a
text cell selects its value, so typing replaces it. **Tab** and **Shift+Tab** move
to the next or previous editable cell, continuing on the next or previous row and
skipping read-only cells such as an existing pin's unit or the style of a pin
without a lead.
**Enter** moves to the first editable cell of the next row; on the last row it adds
a pin to that row's unit, as **Add pin** does, and edits its first cell. With one
unit, editing starts at **Number**. With several units, a pin added in the table
starts at **Unit**, a dropdown of the symbol's units; an existing pin's unit is
read-only, so its row starts at **Number**. When **Unit** narrows the table to one
unit and an added pin picks another, the filter switches to the picked unit so the
pin stays in view. **Escape** restores only the cell being edited and leaves the
table open.
A dropdown cell opens its list as it is entered; typing the first letters of an
option picks it, **Up** and **Down** step through the options, and **Tab** or
**Enter** keep the picked option and move on. These keys stay in the table: they do
not move to the dialog's other controls or press **OK** or **Cancel**.

Right-click a row for **Insert pin above**, **Insert pin below** and **Delete
pin**. An inserted pin takes the row's unit, the next free number and its lead
(X, style, orientation and length), one pin pitch above or below its pin, and its
first cell (Number, or Unit with several units) opens for editing. It appears next to the row; in a sorted table it
moves to its sorted place once an edit in the sorted column ends. While a cell is
being edited, **Ctrl+Shift+=** (or **Ctrl+Plus**) inserts above the edited row,
**Ctrl+=** inserts below it and **Ctrl+-** deletes it, moving the edit to the next
row. While a cell is edited these keys do not change the interface zoom. With the
row menu open, **Escape** closes the menu and leaves the cell edit as it is.

**OK** applies all changed, added and deleted pins as one library transaction, so
one Undo reverts the table. Name and electrical type stay the same in every unit
that shows a terminal: a row that only moves a pin follows a name or type changed
in another unit's row, while two different new names for one terminal are refused. A changed number of an existing pin changes its electrical
identity, so OK does not apply it: after the other changes, the
[pin remap review](#review-pin-renumbering) opens with the new numbers entered.
**Copy CSV** and **Save CSV…** export the displayed rows: those the **Unit**
filter shows, in the displayed order, with every column. **Import…** opens the
pin-table preview; it is unavailable while the table holds unapplied changes. Live automation submits the same transaction with the
`edit_pins` action of `app.library_edit`; each change is
`{"change":"replace","unit","object","primitive"}`, `{"change":"insert","unit","primitive"}`
or `{"change":"delete","unit","object"}`. A replacement that alters the terminal
number is refused.

## Review pin renumbering

In a Symbol Editor, **Library → Remap pins…** opens a private number table.
Change both numbers for a swap, then choose **Preview current nets**. The review
shows before/after numbers, the unchanged draft name, and separate pinned-before-number
name, current net and native package-pad evidence. The pinned evidence is looked up
by the draft's before number on the explicitly associated published copy, not by
primitive lineage across earlier draft edits. For example, after swapping draft IN
and OUT, draft IN at number 2 is shown separately from pinned number 2's OUT name
and net. A known placed terminal with no net says **Unconnected**; actual net names
are prefixed with **Net:** (for example, **Net: Unconnected**). An unassociated
revision or missing pinned terminal stays **Unknown**. With no open project or no matching
placed copy, pinned names, nets and pads are unavailable, not known unconnected evidence.
Names, electrical types, geometry and package mappings are not
edited by this operation. Shared appearances in other units and an explicit
power-role terminal follow the same logical correspondence.

The preview associates placed copies only with the same library/item identity
and the editor's published base revision. **Edit copy** starts another identity;
its resemblance to a placed symbol does not establish an association. Different
pinned revisions, missing terminals and unplaced terminals are reported rather
than matched by position or display text. The nets and pads describe the current
project, not a proposed reconnection after adopting the edited definition.

**Apply remap** commits an effective change in one library undo step. An explicit
unchanged map submitted through the command is a no-op: applying it consumes the
review without changing the authoring revision, history, encoded bytes or unrelated
canvas tool/selection/error state. The
form submits only changed rows. Apply does not publish, edit placed instances or
change project history. **Cancel** consumes the addressed review without changing
either document. Editing
a number withdraws its review. Applying refuses a changed authoring revision,
unapplied property fields, a changed/reopened project or a review from another
document. An edit followed by Undo still requires a new preview. All existing
symbol bounds and saved formats remain unchanged. Preparation is limited to
4096 affected rows (matching part instances × requested logical pins), checked
before connectivity/report allocation. Larger matching projects must review fewer
pins per operation; a swap must still include every colliding terminal together.
If it cannot fit, no preview or partial edit is produced. This is a transient
review-operation budget, not a lower saved-project limit. Every route also limits the
encoded report to 4 MiB, counting borrowed evidence before copying each row. Oversize
reports refuse without truncation. Before borrowing or building whole-project
connectivity, a 1,048,576-unit model charges pin appearances, anchors, direct marker
fanout, resolved route segment bounds and endpoint lookups, occurrence searches,
name collision candidates, and current and retired numbering records. Unrelated
sheets count too. A separate 64 MiB model charges escaped occurrence-path and name
input bytes, including a path allowance for each potential endpoint. The estimates
can refuse conservatively; warm and cold requests follow the same rules. These are
not bounds on ordered-map comparisons, total instructions, time or peak heap. Cold
graph preparation still visits the admitted project and can retain multiple copies
of path text. The report borrows the shared graph and display names, not a second
connectivity store.
The report can later gain bounded paging without changing explicit correspondence or apply authority.

Headless `library.preview_pin_remap` accepts `item` (an authoring envelope), `pins`
and optional `base_revision` (the published revision for project association).
Each of 1–128 `pins` entries is an object (not a positional array) containing the owning `unit`, positive `object` primitive
ID as a canonical decimal string and destination `number`. Numbers use the existing 1–8 ASCII letters/digits,
`+`, `-`, `_` alphabet. Primitive IDs belong to the authoring document and are
reconstructed when opening a published revision, not preserved across publication.
The response contains a validated candidate `item`, `changes`, and `instances`
with current nets/pads and association status; it writes nothing, including when
no project is open. No paths or filesystem access are accepted.

Live `app.library_pin_remap` requires `document`, `expected_revision` and `phase`.
`preview` requires `pins` and forbids `token`; `apply` and `cancel` require `token`
and forbid replacement `pins`. Obtain the captured token from
`inspect_editor.library_editors.pin_remap`. A token binds the exact review to both
the authoring revision, current project snapshot/runtime revision, and the
published symbol's relevant catalog evidence. Matching project pins can still
supply offline evidence, but a different published body or a quarantined
revision cannot. If that evidence changes, Apply requires a fresh preview;
Cancel still works. GUI and live commands use these same preview/apply/cancel handlers. A live preview refuses
while any pin remap form is open, preserving typed numbers and the captured
review, even for the same document. Apply or cancel that form before starting
another live preview; the form's own **Preview current nets** can refresh its
review. A failed refresh retains the form's previous token and unchanged captured
map, so Cancel or dismissal of that owning form still consumes it; editing any number
withdraws the old review before another preview can authorize Apply. Project-close or
new/open decisions that displace the form retire its token, even if the close prompt is
cancelled. Addressed apply/cancel cannot dismiss a different unreviewed form. Native preview also checks
the complete prospective editor-inspection success reply against the live client's
existing 16 MiB JSON-frame limit before publishing the new review/token. A reply
that cannot fit refuses without replacing the prior capture or opening a new
modal; required review data is not truncated. The check counts encoded bytes,
including the success wrapper but excluding the transport newline. It does not
replace the common report/preparation admission limits or measure peak heap. The
prospective value uses the normal inspection emitter with the proposed review and modal
state; the remap command preserves pane bindings rather than normalizing them afterward. Later unrelated
editor-state changes can affect inspection size; the visible form can still cancel
its capture. With normal inspection, live execution returns editor inspection;
`inspect:false` returns only an acknowledgement/project revision, not the token
or report. Headless `library.preview_pin_remap` instead preserves its focused
query report even with `inspect:false`.

Preparation is synchronous. A started operation can outlast its live request deadline;
a lost or timed-out reply is not proof of rollback. Inspect the current document and
`library_editors.pin_remap` before retrying. If a capture committed, use its visible
Cancel or the addressed cancel phase; if Apply committed, inspect its revision/history
rather than repeating it. Errors are returned to a receiving peer, not guaranteed delivered
after disconnection. Inspection remains available; separate `ui.*` automation has its own
input lifecycle rather than the document/presentation modal gate.

The new `remap_pins` action is refused by generic `app.library_edit`; existing primitive
replacement actions keep their prior behavior. Project adoption, terminal/gate
swapping on placed instances and native package-map editing are separate work.

These two commands use canonical decimal **strings**, not JSON numbers, for their
remap identities and revisions. A string contains only ASCII digits, with no sign,
whitespace, decimal point, exponent or leading zero except the value `"0"` itself.
The scalar domains are:

| Input | Inclusive range | Presence |
| --- | --- | --- |
| `pins[].object` | `"1"`–`"18446744073709551615"` (u64) | Required in each correspondence |
| Headless `base_revision` | `"1"`–`"4294967295"` (u32) | Optional; omission means unassociated, null is refused |
| Live `document`, `expected_revision` | `"0"`–`"18446744073709551615"` (u64) | Required in every phase |
| Live `token` | `"1"`–`"18446744073709551615"` (u64) | Required for apply/cancel only |

The corresponding report fields also use strings: `changes[].object`,
`instances[].pins[].object`, `instances[].pinned_revision`, and the
association value `source_revision` (null if unassociated). The live review's
`document`, `expected_revision`, `project_revision` and `token` are strings too.
The embedded native authoring `item` and native part-definition reference retain
their existing codecs; other editor commands and general library inspection IDs
are unchanged. Convert an exactly retained inspection ID to the new string form,
never a value already rounded by a numeric client. A well-spelled scalar can still
name an unknown primitive or document, or fail to address the captured review.
Apply also requires the current library revision and project snapshot. Cancel can
retire an old capture after either changes, provided the request still matches the
captured document, revision, token and owning form. Unknown request/correspondence fields
are refused. The structural array schema also forbids exact repeated rows.
Distinct rows reusing `(unit, object)` or a destination number can still be
structurally valid: both checked readers reject them through shared row validation.
The headless schema treats `item` as an opaque object; its native envelope is
validated by the reader. Resolved shared-terminal duplicates, unknown draft
primitives and collisions with unchanged terminals need authored transaction validation.
Pinned terminal existence is report lookup: an absent counterpart yields `missing_terminal`,
not a transaction refusal. These are not claims made by the scalar or array schema.

### Identity and external update boundary

The durable library identity is the native `(library, id)` and its immutable
published revision. The preview uses that identity and the explicit base revision
to associate current placed copies; an authoring primitive ID is only local to
that open draft, and live document IDs, revisions and review tokens are runtime
authority, not saved exchange addresses. Reopening or changing the relevant
project/draft requires fresh inspection and review before applying, rather than
replaying a token.

A future SolidCraft/Fieldcraft simulation or parametric adapter can resolve the
native library/part identities and supply explicit correspondences through this
same revision-checked review path. It must re-resolve draft-local primitive IDs,
preserve native pin-to-pad ownership and obtain fresh review authority after any
relevant edit. This adds no second mapping store or independent update authority.
A SolidCraft-origin board-outline edit belongs to the existing board identity,
project revision checks and shared geometry/native-storage path, not this symbol
command; an effective project edit invalidates a captured remap review. Exchange
transport, cross-application identity resolution and update/conflict policy remain
future design work; no simulation or outline-exchange integration is implemented
or tested by this operation.

## Additional manual review and local verification

The November 2026 usability expansion consulted the same publisher manuals above,
with attention to the KiCad symbol-pin and footprint construction sections and
Altium pin properties, duplication and footprint origin/grid workflows. These
informed the feature list; the geometry, forms, commands and glyphs are original
PCBcraft work using existing Craft chrome and the qualified Technical stroke font.
No vendor component definitions or implementation sources were used.

Engine regressions build an eight-pin symbol and an eight-pad plated footprint,
round-trip their editable/native forms, preserve source definitions, swap numbers
atomically and reject colliding, oversized, stale and partially allocated arrays.
GUI regressions exercise ribbon arrays, compact/expanded pin fields, cancelled
duplication, live group selection and stale array refusal. Native lifecycle checks
remain separate from these widget-driven tests.

A separate shared-state failure review followed the changed command callers,
per-pane draft binding and existing file-worker completion path. Tests exercise
partial array failure without identity allocation, stale batches from another
pane, cancelled placement, save completion with newer edits and disconnected
file workers. Reading the callers confirmed that transforms/clipboard/arrays
perform no new blocking I/O, validate temporary candidates before publication
and leave stale field drafts with their original revision. Native tests exercise
close cancellation and continued definition editing after the original host closes.

Multi-unit symbols use the unit selector above symbol properties. **Add unit** creates
an empty drawing under a new stable unit ID; selecting a unit retains the other
drawings and their primitive IDs. Shared terminal names and electrical types
remain part-wide. Existing single-unit documents retain version 1 of the editable
envelope. See the
[symbol contract](symbol-schema.md#multiple-schematic-units) for placement and
physical mapping behavior.
