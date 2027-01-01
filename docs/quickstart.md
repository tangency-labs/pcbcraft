# Try PCBCraft

This guide starts with schematic editing and continues through the supported
PCB tools and shared MCP commands. The [capability inventory](capabilities.md)
records current limits, while the [documentation map](README.md) links focused
guides and format references. Before replacing an existing board setup through
MCP, use `pcb.preview_board_setup` with the candidate setup and current revision
to review affected objects, consent and refusals without changing the project.
[Setup review](pcb/board-materials.md#review-a-setup-edit) explains token-based Apply
and cancellation. The two-resistor example below is an original
development fixture; the polished MVP demo and its end-to-end acceptance remain
separate work.

Boards with [existing footprint locks](pcb/locks.md#placed-footprint-locks)
refuse move, rotate, flip, align and delete edits on those footprints. Track/via
locks remain the supported way to lock and unlock objects interactively.

## Build and open an example

With Git and [rustup](https://rustup.rs/) installed, clone the repository and
update to the latest stable Rust (1.101 or later).

```sh
git clone https://github.com/tangency-labs/pcbcraft.git
cd pcbcraft
rustup update stable
cargo build --locked -p pcbcraft -p pcbcraft-cli
cargo run --locked -p pcbcraft
```

The repository is public, so the clone needs no GitHub sign-in. The desktop app needs
a working graphical session; a headless shell can run the checks and MCP example
described below. See [Contributing](../CONTRIBUTING.md) for the toolchain and
browser build commands.

On desktop, choose **STM32 LED Controller** under **Example projects** on Home, then
select [**3D render**](pcb-layout-workflow.md#preview-the-board-in-3d) in the
workspace picker. The project includes its component models, so you can
inspect the populated board offline.

The Assistant uses `pcbcraft-cli` beside the desktop app to reach the open
project. Build both binaries in the same profile; for a release build, add
`--release` to both Cargo commands.

If your existing project uses the previous `project.pc` folder or `.pc.zip`
package layout, open it normally. Its first Save upgrades it automatically;
opening it or showing its recent-project preview leaves its files unchanged.
To create a separate converted copy instead, use
`./target/debug/pcbcraft-cli convert /path/to/old-project /path/to/new-project`.
The destination must not exist; a `.pc` destination creates a portable package.
The [conversion guide](formats/native-project-storage.md#convert-a-previous-split-project)
explains supported old inputs and failure behavior. Converted copies and new
projects store each board under its registered `boards/<folder>/board.json` path.
Supported flat `project.json` projects open unchanged and migrate on their first
Save, even without design edits; later unchanged saves produce no diff.
The current format also retains one stable occurrence ID per sheet, stored beside
the board in `instances.json` or in `project.json` for a schematic-only project.
First Save adds these [occurrence records](formats/sheet-occurrence-storage.md) to older
board-folder projects while preserving their existing board paths.
Named nets and explicitly promoted nets use a [sparse persistent registry](formats/net-registry-storage.md)
in those same instance homes. Opening or inspecting an older project leaves its
net identities unchanged.

On Home, choose **Open Project** and select
`crates/app/tests/fixtures/split/two-resistors/project.json` from your checkout.
The folder contains two wired resistors and their pinned symbol definition.
The desktop picker also opens packed `.pc` and `.zip` projects. It starts in
the open project's directory or, from Home with no local project, in the
directory last used to open a project.

[![The Start screen offers New Schematic, New PCB, and Open Project.](book/images/home.png)](book/images/home.png)

On desktop you can also name the project on the command line:
`cargo run --locked -p pcbcraft -- crates/app/tests/fixtures/split/two-resistors`
opens it as the app starts.
Use **File → Save As… → Project folder…** to save your own copy in a new or empty
folder outside the checkout before making changes. This keeps the tracked test
fixture intact.

[![Save Project As offers a working project folder or a packed .pc project.](book/images/save-as.png)](book/images/save-as.png)

A sheet with a drawing fits its paper and contents the first time you open it.
Returning to an open sheet keeps its pan and zoom. **View → Fit** frames it
again. On desktop, use the
house button to return to Home: **Recent projects** lists successful opens and
saves as compact cards with saved schematic previews, including this copy. The
previews adjust their height to the card width as the window resizes. Clicking
a card reopens it. The list survives
restarts; **×** removes a card and **Clear recent projects** clears the history
without deleting files. Missing files report an error while keeping the current
project open.

For the browser, install Trunk as described in [Contributing](../CONTRIBUTING.md),
then run these commands from the repository root:

```sh
rustup target add wasm32-unknown-unknown
cd apps/pcbcraft-web
trunk serve --locked
```

Open [the local app](http://127.0.0.1:8781) and upload
`crates/app/tests/fixtures/split/two-resistors.pc`. The browser needs the
archive, because uploading `project.json` alone does not include its companion
documents. To begin an empty design on either platform, choose **New Schematic**
or **New PCB** on Home. Each opens an **Untitled** project in the chosen workspace,
with an empty sheet. **New Schematic** starts without a physical board; **New PCB**
creates its one board explicitly. Opening the PCB workspace from a schematic-only
project shows **Create board**, **Open schematic** and the next steps for setup,
footprints and routing; merely switching workspaces does not create a board.
**Create board** opens a setup draft. Cancel returns to the empty state; applying
setup creates the board and saves its settings in one undoable edit.
The compact cards wrap as the window narrows. Empty PCBs start at a closer drawing
scale, which **Fit board** restores until the board contains geometry; saved views
retain their own zoom and position.
On the desktop, the
first **Save** asks for a project folder, and the project takes that folder's name.

## Name nets and place power symbols

Choose **Capture → Ground** to start placing GND directly. Press **P** to open
the **Parts Catalog** at its Power library. Choose GND, VCC, **VCC (bar)** or
another drawing, edit its **Value** in the preview
if needed, then choose **Place** and click a pin, wire or grid point for its
anchor, or drag the chosen power entry directly onto the sheet. **L** opens the
local label form and **Ctrl+L** opens the global label form. When **Rotation**
is set to **Auto (follow pin)**, the preview faces away from the pin it snaps to.
Choose a fixed angle in the form or press **R** to rotate the preview manually.
Press **Esc** to cancel placement. Local names join within a sheet, while global labels and
power rails join matching names across sheets. Power symbols use the same
properties and field tools as other components; their Value supplies the net
name. Hover a symbol and press **E** to edit, **G** to move with wires attached,
**M** to disconnect and move, or **Delete** to remove it. Held dragging also
retains wire contacts, including contacts made by placing onto an existing wire;
Undo reverses the complete edit. Local/global labels retain their label properties.

[![The Parts Catalog opened to the Power library, listing GND and the bundled supply symbols.](book/images/power-catalog.png)](book/images/power-catalog.png)
See [named nets](schematic/net-labels.md) for contact rules and current limits.

**VCC (bar)** uses the flat-bar drawing; **VCC** keeps the arrow. Both default to
the same `VCC` net name, which can be changed before placement.

## Make an edit and keep it

1. Drag a resistor on the canvas; its wire endpoint follows. Use **Undo**, then
   **Redo**, to check that the move is one edit. Select a resistor and press
   **E** to change its reference or value, **R** to rotate it, or **X**/**Y** to
   mirror it horizontally/vertically about its center. Hover and press
   **G** to grab a symbol with its wires attached, then click to place it.
   **M** picks up
   the selected symbol while leaving its wiring in place; with nothing selected,
   it picks the symbol under the pointer. Click to place it elsewhere, or **Esc**
   to cancel. Right-click → **Disconnect and Move** performs the same action. A replacement placed at the old pins reconnects
   to the preserved wire ends.
2. Press **A** to open the **Parts Catalog** and focus search. The bundled
   **Basic components** and **Power** libraries load through the same native source path
   as added libraries. Sources marks them **Built-in** and keeps their registrations
   read-only; external sources remain removable. Select a library,
   search for a capacitor and click the result to inspect its preview. The
   expanded list has symbol and package previews with independent zoom/Fit
   controls; its window and preview divider are resizable. **Preferences →
   Libraries** controls built-in availability and placement filters. Choose
   **Place**, then click the canvas to place it. **R** rotates the placement
   preview and **Esc** cancels it. **Repeat placement** keeps placing copies with
   the same rotation and is enabled by default for new settings. Toggle it in the
   expanded catalog's bottom action bar or the active tool's right-click menu,
   then press **Esc** to stop.
   Double-clicking a result or pressing **Enter**
   also starts placement; dragging a result onto the canvas places it directly.
   Overlapping drawings show an amber count badge with references on hover.
   Placement remains allowed; finish placement, then right-click → **Select symbol**
   to choose a hidden symbol before moving it.
   **Manage libraries…** in the catalog or **Libraries → Sources** adds native
   library folders on desktop or uploads a portable library bundle on either
   platform. Try the original [Workshop source example](libraries/native-library-sources.md),
   then select Workshop in the catalog. Placed symbols keep their pinned
   definition and license attribution after the source is removed. The
   [native part example](../examples/native-parts/README.md) also offers a generic
   resistor with a 0603 package and an optional synthetic manufacturer part.
   Choose **Unassigned** to defer the package, or select the manufacturer record
   to place the resolved combination. A placed native part's **Footprint** action
   opens its package, manufacturer and typed requirement form; changes use one
   undo step and flag a retained MPN when its specifications no longer meet the
   requirements. These records travel with folder and `.pc` saves.
   **Dock** switches the large form to a compact catalog beneath Browser; its
   header's **Expand** control returns to the large form with the same library,
   search and selection. The compact catalog stays open during placement and can
   be floated or docked at either edge from its **…** menu.

   [![The Parts Catalog filtered to resistor, with the symbol preview and Place button.](book/images/find-resistor.png)](book/images/find-resistor.png)
3. Click an unconnected pin or free wire end to start directly, or press **W**
   or choose **Capture → Wire** to activate the tool, then click a pin, wire or
   grid point to choose the start. Connected nodes require the Wire tool. The green wire cursor
   rings an existing connection target. Hold **Ctrl** to draw off-grid; releasing it
   restores snapping, while pins and wires remain connection targets. Click corners
   and a destination pin. **Space**
   flips the current elbow and **Backspace** removes the last corner. **Enter**
   or a double-click finishes a free end. The wire tool stays ready for a new route;
   **Esc** cancels an unfinished wire while keeping the tool ready; press it again to exit.
   Finish on an existing wire segment to create a connected branch. Dragging a
   free-end handle onto a pin or segment also connects it; simply crossing a
   wire still leaves the routes separate. Redrawing onto the same net keeps your new
   path when the old alternative has no intermediate pin or branch.

   [![Wire tool preview from R1 to R2, with a green ring around the destination pin.](book/images/wire-preview.png)](book/images/wire-preview.png)
   For an intentionally unused pin or open wire end, hover its lead or endpoint
   and press **Q**, or use **Capture → No connect** and click several targets.
   The X snaps to each attachment. Press **Esc**, select a placed X, then press
   **Delete** to remove only the marker. Dragging a wire-end X stretches its wire;
   **Esc** cancels the drag. Right-click **Delete** also removes the marker. **Analyze → ERC** inspects
   this intent and any saved wiring conflicts. Remove the X before adding a wire;
   marked endpoints block new connections, including with **W**.

   On this three-pin power header, pin 1 carries +3V3, pin 2 is ground,
   and pin 3 is deliberately left spare.

   [![J1 has wires from pins 1 and 2 to +3V3 and GND, with a blue no-connect X on the spare third pin.](book/images/spare-connector-pin.png)](book/images/spare-connector-pin.png)
4. Left-drag empty canvas or right-drag to select several objects. Left-to-right
   selects fully enclosed bodies/routes; right-to-left selects touched ones.
   **Shift** adds and **Ctrl** toggles hits. Drag a selected member to move the
   group, or **Delete** to remove it. Hover a symbol and press **G** to pick it up
   with attached wires, or **M** to leave its old wiring in place. Press **R** while
   moving to rotate the preview, then click to finish; **Esc** cancels both changes.
   Each edit has one undo step.
   **Ctrl+C**, **Ctrl+X** and **Ctrl+V** copy/cut/paste through the system
   clipboard, including between split panes, windows and running instances.
   Paste previews at the pointer; **R** rotates, a click places, and **Esc** cancels.
   **Ctrl+Shift+V** opens [Paste Options](schematic/clipboard.md) for references, named-net
   isolation or original-position placement. Use **⌘** instead of Ctrl on macOS.
   Copying a sheet body includes its child subtree. For a same-project Cut,
   Paste Options requires **Reuse original unparented sheets** to be enabled
   explicitly; leaving it unchecked creates independent copies.
5. **Ctrl+A** (**Cmd+A** on macOS) selects all supported items on the current sheet,
   respecting Selection filters. Click a wire segment; only that segment turns blue, and **Delete** removes
   it. Use **Undo**, then drag the segment perpendicular to its direction to
   adjust alignment, or hover it and press **G**, then click to finish. Corner
   and free-end handles reshape the adjoining legs; attached pins stay fixed.
   **Esc** cancels a preview. Right-click → **Select Wire** selects the complete
   route for whole-wire movement or deletion. **M** with one wire or segment selected
   picks up the whole route; click to place, or press **Esc** or right-click to cancel.
   **M** also moves a selection of several symbols, wires or labels together,
   preserving their relative positions and attached no-connect markers.
   M disconnects contacts to unselected objects and leaves their wiring in place;
   **G** or dragging the group keeps those connections and stretches attached wires.
   Capture → **Modify** menu offers
   **Slice**, **Heal** and **Delete** for the selection. The context menu also offers
   **Break** to release the selected leg's attachments, including pins and shared junctions,
   whether one or both ends are connected. An already-free end stays free. The detached
   straight piece moves freely in both directions; its original contacts remain disconnected
   until pulled clear, after which dropping back onto them reconnects normally. Moves and draws clean up overlapping
   runs, and **Heal** applies that cleanup to existing selected wires. Dropping
   a part with a pin exactly on a wire connects it; a two-pin part placed across
   a straight run replaces the wire between its pins. A filled dot marks a branch
   connection; unrelated crossing wires have no dot. **Auto-heal wires** in
   **Preferences → Schematic** (also in the Modify menu) defaults on. Retracing a draft shortens the preview as you draw;
   Backspace restores the preceding clicked corner. Switch automatic healing off to keep detours and loops while
   drawing, then select a wire and use **Heal** for cleanup when desired.
6. Save your desktop copy, reopen its `project.json`, and check the edit. In the
   browser, choose **Download**, keep the resulting `.pc`, then reopen that
   download to check it. A download request does not prove the file was saved,
   so the browser deliberately keeps its unsaved marker.
7. With unsaved changes, closing the last desktop editor window, **Quit**, **New Project**
   and **Open** ask **Save**, **Don't Save** or **Cancel**. **Save** carries on
   only once the save succeeds. In the browser, leaving or reloading the page
   shows the browser's own warning while the project is unsaved.
   On the desktop, **Preferences → Saving** sets how often unsaved work is
   copied to your recovery folder and whether a project that already has a
   folder or file is saved on a timer. Both are off by default.
   To retrieve a previous **saved** version, use the [local history CLI commands](formats/native-project-storage.md#local-history-of-saved-versions)
   to restore a copy, then open it. This is separate from recovery of unsaved edits.

The status bar shows the grid point under the pointer; click its unit, or press
**Ctrl+U**, to read coordinates and the grid in mm instead of mil. The wheel zooms
smoothly around the pointer and a middle-button drag pans by default. Preferences can
make a middle-button drag zoom up and down instead, and can make a right-button drag
pan as well; a right-click still opens menus. Pinch gestures follow your fingers
directly, and grid density fades between scales.
Preferences can change wheel behavior, zoom direction/speed, theme and UI scale.
Browser and Net Inspector
use collapsible cards over the canvas; **View** restores a hidden card and opens
the Parts Catalog in its last presentation. **Help → Keyboard Shortcuts**
shows the current bindings. Keyboard editing shortcuts apply to the canvas when
a text field or dialog is not using the keys.

PCB routing is under **Layout → Route**, and **Draw → Line / Rectangle** uses
the active layer. Copper shapes are conductive linework; technical-layer graphics
retain a physical stroke. The layer, Track / line width and via dimensions stay
visible across PCB tabs, with alignment actions in **Layout → Modify**.
Through MCP you can [set exact spacing between footprint origins](pcb-layout-workflow.md#set-pitch-distribution)
or [align to a fixed reference footprint](pcb-layout-workflow.md#align-to-a-reference-footprint).
The router defaults to Walkaround and keeps its starting net through vertices
and vias. On the **Layout** ribbon, **Router Settings** beside **Track** and
**Via** lets you choose separate policies for routing and dragging.
The settings card can float or dock through its **⋯** menu while you work. In
Highlight collisions, existing blockers turn green and placement waits for a
clear path. Release a held drag on the validated preview to commit one undoable
edit. [Router policies and limitations](pcb/route-planning.md#track-shove)

The PCB grid is hidden by default. **Preferences → Appearance → PCB grid** offers
**Off**, **Dots** and **Lines**, remembered across sessions and shared by all PCB
views and windows. Grid opacity affects visible grids in both workspaces; display
changes leave snapping and each view's spacing unchanged. Schematic and PCB views
remember their snap spacing separately, so changing one editor's grid does not
replace the other's startup choice.

Use **+** beside the project title to open
another view. Select a tab to focus its pane or use **View layout** to arrange
the panes in columns, rows or a grid. Double-click a split header to maximize
that pane. **Restore split panes** returns to the previous layout.
To close a pane, click **×** on its tab or middle-click the tab. The last
view in the main window stays open.

To compare views, choose **View → Split**, pan one pane, and select a symbol:
the other pane highlights it while keeping its own selection. **View → Preferences**
can also pan other views to reveal a selection. On desktop, **View → New window**
opens another editor window laid out like this one, with the same panes and cameras as
independent views; repeat it for another
window, and use Split inside either window. **Detach** moves the active pane,
while **Dock** in a detached window adds its active pane to the main window.
Right-click a sheet tab to open beside it or close that pane. Closing a detached
window leaves the other windows' layouts and cameras intact. Edits and undo from
any window use the same project history.

On desktop, drag a split pane's document header over another pane in the same
window to move it into that position. Two panes exchange places; with more panes,
the intervening panes shift while the existing dividers and cameras stay intact.
The destination highlights **Move pane here** before release. Moving outside the
client highlights **Open in new window**; release there or over that row to detach.
The native window is created on release, without an outside-client preview.
To return, click **Dock** at the left
of the detached pane's header. During a drag, **Dock in main window** and other
window targets appear beside the header where you grabbed it, so a window
extending beyond the monitor does not hide them at its far edge. The selected
row and destination split region highlight before release. Where window positions
are available, dropping directly over an exposed pane in another window also
docks beside it. **Esc** cancels a drag; right-clicking the header also offers
**Dock in main window**. All targets belong to the same running instance;
separately launched copies keep their own project sessions.

On Linux, drag the logo, project title or empty space in the top bar to move a
window; double-click those areas to maximize or restore it. Drag an edge or
corner to resize. These controls also work while a project dialog is open,
without enabling the editing controls behind it.

Saved view setups are available under **File → Layouts**, leaving the top bar for
the project title and window controls. Use **New arrangement** to name a setup,
starting with the current views and windows or a single view. Each layout's submenu offers
**Activate**, **Rename…**, **Duplicate…** and **Delete…**. Renaming or deleting an inactive layout leaves the current setup in
place. Naming opens a dialog in the window you are using;
**Cancel** or **Esc** discards the draft. Each arrangement remembers
its panes, document navigation, cameras, panels and desktop windows locally; reopening
the saved project restores the last active arrangement. Selecting a sheet in
Browser or a workspace changes what the focused pane shows, without adding tabs,
switching arrangements or moving views elsewhere. A single view has no lower tab
strip; split panes each show one document header whose **×** closes the pane,
with the canvas background continuing through the space beside the tab.
The engine supports up to 64 sheets and zero or one physical board. Right-click
**Sheets** in the Browser and choose **New Sheet…**, or use
**Sheets → New sheet**; sheet rows also offer
**Rename Sheet…** and **Delete Sheet…**. Creating a sheet opens it in that pane.
The breadcrumb uses the actual sheet name and its position in the sheet count.
Deletion asks for confirmation and removes the sheet’s symbols and wires.
Parts with symbols on other sheets keep their footprints. When a part loses its
last placed symbol, its footprint is removed immediately if it is outside the
board’s accepted state. Accepted footprints stay until you review and apply
[Update PCB](pcb/single-board-update.md#initializing-accepted-state). You can undo
the deletion. Other views of a deleted sheet become
unavailable until it is restored or another document is opened.

To add a subsheet, press **S** or choose **Sheets → Subsheet**, click its parent canvas and give the child a name,
or choose an existing unparented sheet in **Child sheet**. Double-click inside
the placed rectangle to enter it; **Alt+Backspace** returns to its parent.
The name appears above the outline. Drag the body/name to move the sheet, or
select it and drag a corner handle to resize; **Esc** cancels an active gesture.
Place a hierarchical label with **H** or **Sheets → Hierarchical label**, enter its name and direction, then
connect its pointed anchor with **W**; drag the label's text to move it. A matching sheet pin appears automatically
on the parent symbol; click it to select it, drag it to move it along the sheet outline. Names and directions stay synchronized when you edit the
label with **E** or its context menu. The Browser shows the same nesting in
schematic and PCB workspaces. See [hierarchical sheets](schematic/hierarchical-sheets.md).
See [arrangements](design/board-workspace-plan.md#named-arrangements-and-reopening-a-project)
for storage and monitor-restoration limits.

Close the original window while another editor remains: the surviving window
keeps its views and takes over project dialogs. Closing the last editor window
prompts for unsaved changes; **Cancel** keeps that window open. **File → Quit**
from any editor asks once before closing the whole project. Browser builds keep
panes inside one tab. Schematic is currently the editable workspace; PCB layout
inspects existing placements and highlights their schematic counterparts.

Desktop Close releases the addressed native window, including the original
window. A surviving editor keeps its native identity and position even when both
windows show the same document. There is no hidden original editor or automatic
switch away from Wayland. Native close/reopen verification currently covers Linux
Wayland and X11; Windows and macOS still need platform qualification.

## Inspect and edit component properties

Typed part values accept engineering prefixes from atto through exa, such as
`1 fF` or `1 PHz`, within the [documented precision limits](libraries/part-schema.md).

Select a symbol to use the compact **Properties** card. Edit reference, value,
rotation or its **X/Y** position and choose **Apply changes**, or open **More properties** for the
expanded form. **E** opens the same form. **OK** applies the supported properties
as one undo step, with attached wires following a position change. Coordinates
accept explicit units such as `100 mil` or `2.54 mm`; a bare number uses the
display unit. **Reset changes** discards the compact draft, and **Cancel** discards the
expanded draft without changing the project. On **Pin functions**, choose a
function for a terminal that offers alternates, or select **Primary** to clear
it. Each choice applies immediately as one undo step and changes the shown name
and electrical type without moving wires. The **Library** tab shows the exact
pinned definition. The **Footprint**
control opens the package chooser; apply pending component edits before changing
packages. **View → Properties** controls this window's inspector.

[![R1 Symbol properties with reference, value, footprint, and placement fields.](book/images/symbol-properties.png)](book/images/symbol-properties.png)

With nothing selected on a schematic sheet, use **Properties → Paper** to change
the sheet's paper size, orientation, or frame.

### Designator locks

Select a symbol and check **Lock designator** in compact Properties, then choose
**Apply changes**; the expanded **E** form has the same checkbox and **OK** action.
The lock belongs to the part instance and is visible from all its placed units.
It is intent for automatic annotation, not a prohibition on deliberately editing
Reference. Reset/Cancel discard drafts, and one Undo reverses an applied edit.
Save/reopen retains the flag; copy and paste carry it even when ordinary paste
renumbers the new instance's reference.

GUI, headless MCP and the live connection share `schematic.set_symbol_fields`.
Include `symbol`, current `expected_revision` and the fields to change:
`reference`, `value` and boolean `designator_locked` are each optional, and an
omitted one keeps its current state, but at least one edit must be named. Include `sheet`
when several sheets exist. `symbol` takes the placed unit's `symbol-N` address,
not its owner's `component-N` inspection address. `dry_run: true` validates the
ordinary transaction first, then encodes the original and candidate, and returns `{revision, provisional: true, changes}` without changing project state
or undo. Each change contains `path` and the complete proposed native UTF-8
texts `before` and `after` (null for an absent document). An unchanged preview
returns an empty list when both snapshots are encodable. Encoding can refuse a
preview at the native size limits; ordinary Apply does not perform those full
encodes, so successful Apply does not guarantee a later Save fits. See the
[storage limits and refusal behavior](formats/native-project-storage.md#designator-locks).
New net and lineage-capture UUIDs from topology edits are provisional: Apply
can allocate different UUIDs even at the same revision. Adopting legacy storage
persists the deterministic circuit-use and sheet-occurrence compatibility UUIDs
already visible in inspection. These are candidate documents, not replay-ready
replacements. A lock-only edit in an already-adopted project retains its existing
net and lineage-capture identities.
MCP `inspect:false` still returns this preview. The live connection limits the
complete JSON reply (including escaping) to 16 MiB. A larger preview returns a
tool error without applying the edit or truncating documents. Preview confers no authority to
apply later: send the edit again against the same current revision, or inspect
and review again after a concurrent edit.

Inspection reports `designator_locked` even when false.
**Analyze → Annotate** and [`annotate.preview`/`annotate.apply`](schematic/annotation.md)
respect this lock when filling placeholders or renumbering unlocked parts, and report
locked placeholders that stay unnumbered. There is no separate unit-letter lock. See the
[storage contract](formats/native-project-storage.md#designator-locks).

### Complete loose packages

To group equivalent loose units, opt in through the headless or live MCP
[`schematic.complete_packages`](automation/part-commands.md#native-part-definitions-and-quantities)
command. Preview with `dry_run: true` before applying. Locked owners stay as
placed; ordinary placement does not complete packages automatically.

## Inspect a board beside its schematic

[![Schematic and PCB Layout open side by side on the same LED flasher project.](book/images/split.png)](book/images/split.png)

Generate an original example into a directory that does not already exist. This
command uses a relative path beside your checkout, which works the same in
PowerShell, cmd and POSIX shells:

```sh
cargo run --locked -p pcbcraft-engine --example board_workspace -- ../pcbcraft-board-example
```

Open `board-inspection/project.json` from that directory on desktop, or
upload the generated `board-inspection.pc` in the browser. The example has a
resistor, a two-pin connector, two connections and two generic footprint
placements. It draws no board outline and is an inspection fixture, not a
fabrication-ready board. The generic placements have no assigned package, so each
footprint appears only as pad-center markers, without copper pad shapes, body
outlines, courtyards or silkscreen. The [transistor flasher](../examples/flasher.md)
described below shows complete packages.

Click the workspace tile and choose **PCB layout** to switch the focused pane.
To select several footprints, start a drag on empty canvas. Dragging left to right
selects only footprints entirely inside the box; dragging right to left also
selects footprints the box crosses. The selectable area of each footprint
extends a little beyond its markers, so leave some space around them when
dragging left to right. Hold Shift to add to the current selection,
or Ctrl/Command to toggle footprints in or out of it. If nothing can be selected,
check the **Selection filters** card described below; **Reset** enables every
object type again. When a click or box reaches only objects the filters leave
out, the status bar says so, with a **Reset filters** button that does the same.
To keep the schematic visible, click the split icon inside the PCB layout card
(tooltip: **Open PCB layout beside current view**). On desktop, the adjacent
window icon opens the board directly in another native window; repeat it to open
another. Each split pane has an **×** beside its document title that closes only
that view and leaves the other views in place. Select a symbol or a footprint marker and
check the counterpart's amber highlight. Each view keeps its own edit selection,
zoom and position, with optional panning under **View → Preferences**.

The **Browser** follows the focused pane. In Schematic, expand **Sheets** to find
symbols and nets. In PCB Layout, expand **Boards** to find footprints, highlight
nets or activate a board layer. Use the workspace picker to switch editors.
Double-click a symbol, schematic net or footprint to frame it, or choose
**Zoom to Selection** from its context menu. A schematic net frames one of its
wires when available.

In the board workspace, Properties shows its stored reference, value, definition
and unit-aware coordinate readouts.

Use **Layout → Board → Setup**, or **Board setup…** in Layers, to edit the board.
Choose any even copper count from 2 through 64; 10- and 12-layer boards are included.
**Board editor layers** edits names and unused optional layer membership.
**Physical stackup** edits copper/dielectric thicknesses, tolerance and core/prepreg
construction, with a laminate total and a cross-section aligned to the table rows. **Fit unlocked dielectrics**
fits a target thickness while retaining copper and locked gaps. Values accept mm
or mil, and blanks remain unspecified. Select a copper stratum to set its role.
**Layer groups** adds named sets of copper layers in the same draft; removing a
layer drops its membership, and one Undo restores the complete setup. Mixed role
belongs to both plane and signal. `pcb.inspect_layer_groups` reads these groups
and the derived outer/inner/plane/signal sets without changing the board.

**Materials** offers generic family choices and custom materials. **Add material**
starts with basic identity fields; **Technical properties** expands sourced Tg/Dk/Df
characterization. For an existing material, **Technical details → Add specification…**
stages a new immutable revision. Save it to the draft, then select that exact revision
for a dielectric. **Apply board setup**
commits one undoable edit, while Cancel discards the draft. Existing placements and
package assignments are retained; populated-board copper changes explicitly update
through-hole spans while keeping front copper identity. Occupied-layer removal and
count reductions that would lose authored stratum data are rejected. Routing,
impedance calculations and manufacturing rules remain future work.

Left-click a footprint to select it, then press **Delete** to remove its board
placement. Multiple selected footprints are removed together. The **Layout →
Modify menu → Delete** action does the same thing. Schematic components and physical
package assignments stay available; **Place on board** can place the assigned
package again. Undo restores the original placement IDs and geometry.

The Layout ribbon's **Active layer** selector shows the drawing target, also named
in the status bar. In Layers, click a full row to activate it; the arrow and
highlight follow that choice. The eyes at the right toggle visibility
independently, and
a hidden active layer is labeled **(hidden)** in the selector and status bar.
**Show all** reveals every layer; **Isolate active** reveals only the active layer.
Copper on the active layer is always drawn above copper on other layers. Turn on
**Dim inactive layers** to fade the other copper layers' fills, tracks and pads while
keeping them visible and selectable; vias and through-hole pads stay at full strength.
Layers groups copper in physical stack order and retains visibility by layer ID.
Click a layer swatch to change its color; the form supports a picker, **#RRGGBB**,
Apply, Cancel and Reset to default. The swatch and supported geometry use the
same color, including pad metal, Board Outline and technical graphics.
The selected ribbon layer and its menu rows show matching color patches.
**+** / **−** cycle through picker order (including hidden/technical layers);
**PgUp** / **PgDn** select front/back copper. These keys change the active layer
without changing visibility. Plated lands take the active visible copper color, while front-only surface
pads stay on front copper. Colors are shared local settings for this board,
separate from its geometry, saved engineering files and document undo.
**Fit** in the ribbon header fits the placements, and **Analyze → Cross-probe → Reveal schematic** brings the current
counterpart highlight into view without changing zoom. Switching back restores
the schematic camera. These actions do not modify project data or undo history.

For fixture planning, use the [test-point CSV and JSON command](automation/board-commands.md#test-point-csv-and-json-report)
on a board with marked pads or vias and an accepted board update. The CSV lists
the marked test points for the selected purpose with their per-row probe gaps.
The JSON file adds the board revision, coordinate origin, units and the finding
records for same-side probe clearance and spacing, plus density findings when
enabled. Save the JSON file when you need this metadata or the findings. An
editor export button is not yet available.

The **Selection filters** card below Properties limits which supported object
types can be selected. **All items** toggles them together and **Reset** enables
them all. Filters are independent for each view, are retained in local saved
arrangements, and leave the project unchanged; unavailable object types are disabled.
Drag the title of Selection filters, Layers or Properties to float or dock the
card, or use its **…** menu for **Float**, **Dock left** and **Dock right**.
Preferences → Appearance → **Panel style** switches the ribbon, Browser and
docked cards between **Floating**, which keeps rounded cards clear of the
window edge, and **Compact**, which joins them to it and to each other. Cards placed over the canvas stay
floating, and each view keeps its own dock side and positions.

To edit an existing footprint, hover it and press **M**, move the pointer, then
click to place it, or drag the footprint with the left mouse button. **R** rotates
90° counterclockwise and **Shift+R** clockwise, including during a move; **Esc**
or a right-click cancels the preview. Move/Rotate are also in the Layout ribbon
for a single selected footprint. The origin snaps to the view's grid even when
that grid is hidden. Undo once to reverse a completed move and all rotations
made during that move; both the schematic and PCB views share that history.
Save and reopen the folder/archive to check the stored position and orientation.
A concurrent edit or a change of focused view cancels unfinished input.

The [transistor flasher](../examples/flasher.md) is a routed two-layer board.
Its pinned SMD packages include rounded copper pads, body outlines, courtyards
and silkscreen. Older generic placements retain their pad-center markers when
you open the project.
Board-wide text height, stroke width and pad clearance are in **Board setup →
Silkscreen**, where **Apply board setup** applies them together with any staged layer
or stackup edits. A new setup starts from a two-layer 1.6 mm FR-4 draft with
1 oz copper. **Physical stackup → Starting stackup** offers other two-layer presets,
and **Materials** offers generic material families or custom definitions. **Profiles**
imports or exports a portable `.pcsetup.json`; imported values stay in the draft until
**Apply board setup**. General copper-clearance and routing rule editors remain planned.

You can assign footprints while the project is still schematic-only. To choose
a package for an unplaced component, right-click its schematic symbol
and choose **Assign Footprint…**. For a starter resistor, choose **Resistor 0402**,
map terminal 1 to pad 1 and terminal 2 to pad 2, then choose **Assign** and
**Close**. This pins the package without creating a PCB or placement; folder and
archive saves retain it offline. Creating your first board later adopts these
choices for Update PCB. In PCB layout,
open **Layout → Place → Footprint**, select the component, enter X/Y and
choose **Place on board**. Assignment and placement are separate undo steps;
save/reopen retains the package and mapping offline. The chooser also supports
assigning an unassigned component directly from PCB layout. On a board with
recorded accepted state, changing a placed package records a proposal for the
next reviewed update. See the
[footprint contract](libraries/footprint-library.md#assigning-and-placing-a-package) for
mapping constraints and source limits.

[![Assign Footprint shows Resistor 0402 and maps terminal 1 to pad 1 and terminal 2 to pad 2.](book/images/footprint-assignment.png)](book/images/footprint-assignment.png)

Click a placed reference designator to select its text and open **Properties**.
The owning footprint highlights in lighter layer colors, and a dashed leader
connects the lettering to its footprint. Remaining airwires also appear. Drag the
lettering, or press **M** and click, to move it; **R** rotates the text and
**Delete** hides it. Properties offers local printed words, the bundled fonts,
size/stroke, rotation, alignment, visibility and offsets. Clear **Use component
reference** to print other words without changing the component's identity.
**Rename…** explicitly changes the shared component reference, including the
schematic. **Reset silkscreen** restores inherited text, appearance and position;
select the footprint body and **Edit silkscreen text** to recover hidden text.
To set a library default position, open the footprint in **Footprint Editor**,
select **Definition**, and edit the reference offsets in Properties.

To check a reference rename without changing the design, select the placed PCB
reference, choose **Rename…** in Properties, enter the proposed reference and
choose **Preview rename**. The report uses the shared part reference, not custom
printed text. **Cancel rename** leaves the design unchanged.

To forward a captured schematic, choose **Capture → PCB → Update PCB**; from PCB
layout use **Layout → Board → Update PCB**. **Create board** explicitly adds
the first PCB when needed. Existing footprints without recorded accepted state
first require **Use current state**, which adopts today's schematic, packages and
connections as the starting point rather than reconstructing earlier history.
If a previously accepted board lost its schematic part IDs, enable **Relink by
designator** to review exact, unambiguous matches without replacing compatible
footprints. Leave it off for ordinary updates and recheck your choices after
changing it.
Review **Changes to Be Applied** and uncheck anything that should wait. Related
rows are checked together. Missing packages and pad-override conflicts skip only
the related choices; uncheck the removal of a locked footprint, or Update PCB
refuses and names it. If the checked changes remove more parts than the board's
[removal limit](pcb/single-board-update.md#confirming-removals) (10 by default),
review the references and IDs and confirm, or uncheck changes. You can change
the limit in this dialog. Choose **Update PCB** to accept the remaining checked changes; reopen
the review to see what is still pending. The PCB opens with accepted new footprints on the cursor;
click to place the group, **R**/**Shift+R** to rotate or **Esc**/right-click to cancel.
Cancellation retains accepted assignments; reopen Update PCB and choose
**Place footprints** to resume. Package assignment returns to the review; if
changes were unchecked, choose **Review again**. This checks unblocked rows again,
so uncheck any changes you still want to defer before applying.
Compatible pad mappings are preselected, including named terminals. The starter
LED defaults to terminal 1 (Anode) → pad 2 and terminal 2 (Cathode) → pad 1 from
revision-qualified library data. Saved package mappings take precedence, and
you can change any default before assigning. Use **Reveal affected parts** on a
selectable change row, or activate the message on non-selectable rows, to reveal
its parts in open schematic and PCB panes without approving the update; clicking
a selectable row's text toggles its checkbox. Only existing
footprints can be highlighted on the PCB. The report includes full mapping and
connection changes; Show filters control visibility while totals always count
every warning/error.
Turn off **Place new footprints after updating** to keep the updated report open
and place later. **Copy report** includes all message categories.
**Close** leaves an unapplied review unchanged, while board creation/current-state
adoption remain separate edits. External changes or another client's preview
require **Review again**; a reopened/replaced project requires a fresh dialog.

In **Layers → Board**, select **Board Outline**, then choose **Draw → Line**
or **Rectangle**. Click successive vertices for a line path; click its first vertex
to close it, or press **Enter** to finish an open path. Rectangle uses two opposite
corner clicks. Points snap to the current grid and nearby existing edge vertices.
**Esc** discards the unfinished path, then exits the tool on a second press.

With the tool exited, click an edge to select it. Drag a vertex to reshape the
path, drag a segment or press **M** to move the whole drawing, and use **Delete**
to remove it. Each completed edit shares project Undo. Fit includes edge geometry
even on an empty board; the layer's visibility eye only affects this view.
Saving retains drawing and layer identities without moving footprints or creating
a copper stackup. Open paths are editing geometry, and this slice does not check
closure across drawings, edge clearance or manufacturing validity.

The Track tool routes straight segments. `pcb.set_arc_tracks`
replaces the board's complete list of exact circular records in the open project.
Save the project separately to write those changes to disk. A board cannot hold
arcs and saved teardrop intents together. The shared clearance query, DRC and zone refill handle arcs on their
copper layers, and fabrication writes
[native Gerber arcs](pcb/circular-copper-records.md#gerber-export).
Board clipboard commands and `pcb.transform_arc_tracks` support arcs; a
clipboard selection may include footprints, but a fragment cannot combine arcs
with pinned non-plated holes, plated slots or device supply ranges.
Other board edits work beside arcs, but a footprint cannot move while an arc ends
on one of its pads.
See [circular copper records](pcb/circular-copper-records.md) for these
commands and the few edits that are still refused.

To route a track, activate a copper layer and press **X**. The crosshair follows
the pointer, and the target marker shows nearby grid points and copper contacts.
The preview keeps a lighter shade of the layer color while background preparation
is pending and shows the starting contact's effective clearance around it. Starting on a trace brightens its copper and dims the rest
of the board while you route. Hold **Ctrl** to bypass the grid. Click a pad,
track end or via to finish on copper, or press **Enter** after placing the last
corner in free space. Right-click opens the route menu, which includes **Cancel**.
Zoom in with the wheel to inspect copper, then use **Fit board** to frame the board again.

Use **Analyze → Rules** in either editor to create or edit net classes. **New class**
opens a sparse definition: check a dimension to give the class an opinion, or leave
it unchecked to inherit defaults. Save class commits one undoable edit. Classes
can be authored in a schematic-only project; they do not create a board.
Choose **Differential pairs…** in Rules to record positive and negative nets.
See the [pair editor guide](pcb/net-class-editor.md#differential-pairs).

To declare a net's or class's working voltage, use the **Working voltage** page in
**Analyze → Rules** or the [electrical intent commands](formats/electrical-intent.md).

Select a schematic wire, net label or PCB track/via and choose **Net rules…** in
Properties, or use the **Effective net rules** page in Rules to search for a current net.
Check the classes to assign and choose **Assign classes**. The page shows effective
hard limits, routing preferences, conflicts, rule IDs/revisions and assignment
origins. Naming a net does not classify it. See the [editor workflow](pcb/net-class-editor.md)
for supported targets and the shared MCP commands. Before removing a used class
through MCP, call `net_classes.remove` with its `class`, the inspected
`expected_revision` and `dry_run: true` to list referencing records. To preserve
those assignments, remove it with `rebind` naming a different existing class.
The removal and all rebindings are one Undo step. Part groups use the same flow
with `part_groups.remove` and `group`.

For bulk changes through MCP, pass `targets: [{target, classes}, …]` to
`nets.set_classes_bulk`, or `part_instances: [{part_instance, groups}, …]` to
`part_instances.set_groups_bulk`, with a fresh `expected_revision`. Each entry is a
complete set, including `[]` to clear it. The engine accepts up to 4096 targets,
but MCP requests also have [transport byte limits](automation/board-commands.md#explicit-net-class-rules).
A changed, accepted command adds one Undo step; an invalid target refuses all
changes. Use `dry_run: true` first to inspect each before/after set. To add or
remove classes without replacing the rest of each set, use `nets.set_properties`
or the schematic Properties panel.

**Board Setup → Design rules** embeds **Board defaults** and **Net classes** as
pages using the same editors as **Analyze → Rules**. Navigation retains pending
fields; each page's Save/Apply action saves that page and keeps other drafts.
Cancel discards fields that have not been saved. The dialog stays in its originating
window.

To review name-based differential pair suggestions, open **Analyze → Rules →
Differential pairs…**, then **Review pair suggestions… → Build review list**. No
pairs are created by this review. See [Differential pairs](pcb/net-class-editor.md#differential-pairs)
for suffix patterns and manual creation.

**Board defaults…** in Rules opens the board form with the same bounded fields and
dimension drawings as the class editor. Clear **Use built-in
defaults** to author values, then Apply; checking it restores built-in values.
New routes use those preferences while existing copper keeps its dimensions.
See [board rules](pcb/board-rules.md) for overrides and sources. Starting a route on classified copper adopts that
net's preferred width unless you selected an explicit ribbon width, and uses its
clearance halo. Explicit changed widths/vias must meet
applicable hard limits, and unresolved defaults report an error without creating
copper. `pcb.route_rules` inspects a contact's dimensions, sources and conflicts;
see the [consumer contract](formats/net-class-consumers.md).

Run **Analyze → DRC** to check the board. The check shows its current stage while
pan and zoom remain available. **Cancel check**, **Esc** or leaving the view stops
unfinished work; **Run again** replaces it with a check of the current revision.
Edits and project reopening invalidate unfinished reports. Click a current finding
to select its footprints, tracks, vias, zones or board graphics and frame them in
that view; a finding without such objects centers its marker instead. Other views
of the board keep their cameras, and open schematic views highlight and reveal the
reported parts.
Selecting a finding never edits the project. An out-of-date result does not
navigate; run the check again first.

Pad clearance is measured against the
resolved circular, oval, rounded-rectangle or rectangular copper contour, including
rotation and board side. A gap exactly equal to the selected clearance passes;
clearance enforcement while routing remains separate. DRC also reports existing
copper islands that join different intended nets, including direct pad and through-via
contact at zero clearance. Once board updates are initialized, the check uses accepted
connectivity until you review and accept a later schematic change.

After reviewed updates are initialized, removing the last
schematic unit retains its footprint until an update accepts the removal. A
legacy board retains its prior deletion behavior until explicit current-state
adoption, so establish that starting point before editing its schematic.

Share the entire project folder or its `.pc` archive, rather than the entry
point alone. Used symbol definitions are pinned so the recipient does not need
your source library. The folder is the Git-friendly working form; opening and
saving a current project without edits preserves its document bytes. Each split JSON
file can be up to 18 MiB in either form; older readers refuse documents over 16 MiB. The
[storage guide](formats/native-project-storage.md) explains the compatibility break and failed
or interrupted saves.

Selected tracks and vias brighten in their copper colors, like footprint pads,
and have a **Lock** choice in Properties. **Locked** keeps
them selectable while protecting geometry and sizes from edits; unlock them
before moving, reshaping or deleting them. Copy/duplicate retain locks, and Cut
refuses protected copper. See the [lock policy](pcb/locks.md#fixed-tracks-and-vias)
for mixed selections and indirect footprint/segment changes.

To remove one arm from a routed connection without deleting the rest of the net,
use [`pcb.unroute_connection`](mcp.md) through MCP. Start with `dry_run: true`
to see which tracks and vias would be removed. To preview or remove eligible
arms from all the assigned pads of one footprint in a single edit, use
[`pcb.unroute_part`](pcb-layout-workflow.md#unroute-a-part).

## Try the same project through MCP

For repeatable UI demonstrations in the native app, the live connection can
[locate controls and send ordinary input](automation/ui-automation.md). Start with
`ui.handles` for the intended window, send a named `ui.click`, and wait for its
completion ticket through `ui.inspect` before continuing.

Build the two desktop binaries from the repository root:

```sh
cargo build --locked -p pcbcraft -p pcbcraft-cli
```

To inspect a separate, headless copy of the example, configure an MCP client to
launch `target/debug/pcbcraft-cli` with arguments
`mcp --project crates/app/tests/fixtures/split/two-resistors/project.json` and the
repository as its working directory. Use `.exe` on Windows. Running that command
in a terminal waits for MCP input; it is not an interactive command prompt.
Headless edits change only that process's in-memory session. They do not edit an
open GUI window, and nothing is written until you save. `{"command":"file.save","params":{}}`
writes the edits back to the opened project, leaving unchanged files byte for byte
as they were; it is refused, and writes nothing, if the project changed on disk since
the session opened it. Point `--project` at your own copy rather than the checked-in
example before saving in place. To keep the result as a new project instead, call
`execute` with
`{"command":"file.save_as","params":{"path":"/absolute/path/copy","format":"folder"}}`
(or `"format":"archive"` for a `.pc` file). It writes a new project there and
refuses existing destinations; the opened project stays unchanged. For a review
that must not edit even that snapshot, add `--read-only` to the headless arguments. See
[headless MCP](automation/headless-mcp.md#save-a-headless-session) for saving, and for scope discovery and refusal details.

To read back a connectivity export, call `execute` with
`{"command":"project.export_netlist","params":{}}`. Take the text from
`netlist.files[0].contents` in the reply, then call `execute` with
`command: "project.compare_netlist"` and that text as `params.netlist`.
The comparison returns counts, connectivity differences and annotation notes
without changing the revision or Undo history. See the [JSON netlist guide](formats/netlist-format.md#comparing-a-file-with-the-design)
for accepted-board files, net identity and input limits.

For the new layer/stackup foundation, use `describe_command` with
`pcb.initialize_board_setup` and `pcb.set_board_setup`. A board made by
`pcb.create_board` without `setup` has no copper layers yet, and its reply's
`next` field names `pcb.initialize_board_setup`; initialize before adding tracks,
zones or footprints that require a stackup. Existing technical layers, such as Board Outline, keep their
IDs. On a project with no
footprints, initialize with any even `copper_layers` from 2 through 64 and the current
`expected_revision`. With existing footprints, also pass
`resolve_existing_footprints: true` to explicitly adopt front/all-copper pad
resolution. Inspection returns `project.board.setup`; submit an edited
copy with the current revision to rename layers or specify `thickness_nm`.
Unspecified thickness stays unknown, and undo restores the previous setup.
The same command accepts project-local custom material definitions, sourced Tg
and Dk/Df reports, and core or ordered prepreg construction. Use the discovered
schema and [material contract](pcb/board-materials.md) for the exact fields and units;
material references pin both ID and revision. Updating a retained material
definition requires a new revision and explicit reference changes.
The Board setup dialog uses these same commands; live and headless MCP share them.
The [representation plan](design/pcb-representation.md) describes the remaining work.

To exchange only the physical stack, describe `pcb.export_stackup_ipc2581` and
`pcb.preview_stackup_ipc2581`. Export takes a UTC timestamp and returns XML; it
does not save a file. Preview takes XML text and the current revision and returns
a candidate, warnings, transient material properties and a setup review token.
Review these before passing that exact candidate and token to `pcb.set_board_setup`;
Cancel uses `pcb.cancel_board_setup_preview`. Unqualified external Dk/Df/Tg are
reported, not stored. The Board setup **Profiles** page exposes the same
preview-before-apply import and applied-setup export actions for `.xml`/`.cvg`
files. Desktop export creates a new file atomically without overwriting an existing
file. Web export starts a download; the browser handles saving and filename conflicts.
Apply or discard layer, stackup and material edits first. An untouched
preview can be replaced by another import but blocks export. Strict schema and
external-file qualification are not yet established. Read the
[stackup exchange guide](stackup-ipc2581.md) for required dimensions and limits.

For the open desktop window instead, choose **Help → Connect AI assistants… →
Enable local connection** and copy its configuration into your MCP client. If
the CLI is not on PATH, replace the configuration's command with the absolute
path to the binary you just built. Close the setup dialog before making an edit.
The copied credential is valid for that enabled connection; keep it out of bug
reports and shared projects. **Disable connection** revokes it.

In either session, call `inspect_project` to obtain the current revision and a
symbol ID, and `describe_command` with `{"command":"schematic.move_symbol"}`
to see the accepted parameters. Pass those inspected values to `execute`:

```json
{
  "command": "schematic.move_symbol",
  "params": {
    "symbol": "<symbol ID from inspection>",
    "x_nm": 0,
    "y_nm": 5080000,
    "expected_revision": 1
  }
}
```

Replace the symbol ID placeholder and example revision `1` with the values from
inspection. Keep the revision as a JSON number, without quotes.
In the live editor the resistor and attached wire move, the project becomes
unsaved, and GUI **Undo**/**Redo** use the same history. Inspect after each step
to verify the result. If another edit changed the revision, inspect again before
retrying. The live editor runs the same project commands as a headless session.
For a long board design check, the [design check job](mcp.md#design-check-progress-and-cancellation)
reports progress and lets you cancel without writing the project.
For a large project, use [paged inspection](mcp.md#inspecting-large-projects)
to get terminal addresses, tracks or vias without returning the whole project.

To check existing part pins against native libraries already loaded in the session,
call `execute` with:

```json
{"command":"library.available_revisions","params":{},"inspect":false}
```

Read `outdated_instances` for stable instance IDs and `instances` for exact pinned
and latest addresses, source status and diagnostics. This is read-only: it does
not refresh a library, change geometry or adopt a revision. Missing sources are
unknown, and available does not imply compatible. Native parts compare the owning
part rather than separately updating its drawing dependencies. See
[query available revisions](libraries/native-library-sources.md#query-available-revisions)
for the result contract. For one placed instance, pass the reported `board`
and `part_instance` to `library.preview_footprint_revision`. The
[pad preview](libraries/native-library-sources.md#preview-footprint-pad-changes) shows what
would change and which straight or circular track ends or through vias would lose
contact. Nothing changes until you
[apply the reviewed revision](libraries/native-library-sources.md#apply-a-reviewed-footprint-revision)
with `pcb.apply_footprint_revision`. Pass the successful unfiltered preview's
board, instance, revision and acceptance digest plus a complete terminal map.
Tracks and vias stay in place, so run the board design checks after adoption.
To apply several reviewed revisions in one Undo step, pass them together to
`pcb.apply_footprint_revisions`; if any is refused, none is applied.

To find where an exact revision is used in the open project, select that item in
Parts Library and click **Where used** in Preview. From MCP, pass its exact
address (replace these example values with your library item's address):

```json
{"command":"library.where_used","params":{"library":"parts-demo","kind":"footprint","definition":"resistor-0603","definition_revision":1},"inspect":false}
```

See [where-used](libraries/native-library-sources.md#find-where-a-revision-is-used) for
what counts as a use and how to distinguish assignments from board placements.

**File → Project Lifecycle…** lists findings from adopted assessments, even
when the library is offline. Draft is informational in Properties and the list;
released is silent. Deprecated and obsolete warn by default. To adopt an assertion from a loaded
library, inspect the publishing library ID, assertion ID and exact revision,
then choose which states should warn before adopting. A matching canvas
placement still succeeds; look for the warning in the status bar.

From MCP, use [`library.lifecycle_assertion`](libraries/native-library-sources.md#lifecycle-assertions)
with its exact assertion revision. Pass the returned digest and the project
revision to `project.adopt_lifecycle`; `dry_run: true` previews the assessment
without editing. `project.inspect_lifecycle` works offline after adoption. This
changes lifecycle metadata, not the definition selected by the placed part. A
deprecated or obsolete state with `on_place: "warn"` makes `schematic.place_symbol`,
`schematic.place_part` and `schematic.place_resistor` report a
`placed_revision_state` finding when inspected (`inspect: false` omits inline
findings).
`schematic.paste` and `part.set_selection` report none; `project.lifecycle_findings`
lists these warnings and draft information, however the parts were added.

For multiple-sheet projects, take the desired sheet UUID from `inspect_project`
and include it as `sheet` in schematic edits and footprint placement. Use
`sheet.create`, `sheet.rename` and `sheet.delete` for lifecycle changes, and
`sheet.set_page` to choose a sheet's paper size and orientation, with the
current `expected_revision`, and `sheet.set_template` to choose its frame from
`template.list`. `parameter.set` stores values such as a sheet's
`Title` or the project's `Revision`, and `parameter.resolve` shows what a text
such as `Rev @sheet.Revision` reads on a sheet. Each inspected sheet includes its own schematic;
omitting `sheet` is accepted only when one sheet exists, except that
`schematic.connect_pins` then uses the sheet holding both symbols. `view.open_sheet` takes
`view` and `sheet` to navigate a live editor pane without editing the project.

The live editor also offers window commands, including
`window.set_catalog_mode` with a window ID, `mode` of `expanded` or `compact`,
and an optional boolean `repeat`.
It uses the same Dock/Expand handler as the catalog and leaves the project unchanged.
`window.set_catalog_query` with a window ID and `query` sets the catalog's search
text as typing in **Search parts** does; an empty `query` clears it, and
`inspect_editor` reports the text as that window's `catalog_query`.
Call `inspect_editor` for its window/view IDs, then split the window and switch
to the light theme:

```json
{"command": "view.split", "params": {"view": 0, "split": true}}
```

```json
{"command": "app.set_preferences", "params": {"theme": "light"}}
```

A built-in theme from `inspect_editor` `preferences.themes` works the same way,
for example `{"theme_file": "nord"}`. Its own colours change only the interface,
but its light or dark base also picks the canvas colours: Nord is dark-based, so
after the Light example above it switches the schematic back to the dark canvas.
See [Preferences and grid](editor-guide.md#preferences-and-grid) for choosing and
importing themes.

The window splits and changes palette, but the project's revision, unsaved state
and undo history stay as they were. A headless session refuses these commands
and says they need a live editor.

If a step fails, report the checkout commit, platform, exact action and error
through [GitHub issues](https://github.com/tangency-labs/pcbcraft/issues), with a
small shareable project when relevant. The
[contributor guide](../CONTRIBUTING.md) describes where to start investigating.

## Try a symbol or footprint definition

Choose **Symbol Editor** or **Footprint Editor** from **Workspace** beside the
ribbon. Each has its own Draw,
Library and View ribbon tabs, canvas, Browser and Properties. Switch back to
**Schematic** or **PCB layout** through the same picker; the definition's history
and pending fields remain available when you return. Select a primitive
on the canvas or in Browser, edit its Properties and choose **Apply**.
**More properties…** expands the same draft; closing it without **Apply**
discards the unapplied fields. Lengths accept mm, mil or inches.
All four editors share wheel/pinch zoom up to 102400%; **View → Fit**
frames the definition in the canvas clear of the panels.
The picker’s split and window icons open a definition beside the current pane
or in its own native window. Within either editor, **View → Split** creates a
second pane, and **Detach / Dock** moves the focused pane between windows.
Closing a pane retains its definition and unfinished Properties fields; the
last window still asks about unsaved work.

For a footprint, change its pad dimensions and try Undo/Redo in the app bar.
For a round plated hole, choose **Through hole** and enter a positive drill
smaller than the land. For an obround cut-out, choose **Plated slot**, then set
its finished width, overall length and independent rotation (in degrees, up to 3 decimal places).
The entire opening must fit inside the copper. Corner radius is zero for
rectangular and circular lands. Fabrication export writes slots to the drill files.
**Hole tolerance** and **Press-fit** state what a hole must hold after plating; see
[hole tolerance and press-fit](libraries/footprint-schema-v14.md#hole-tolerance-and-press-fit).

In Symbol Editor, reopen **Library → Preview pin table…** and paste or load a
revised table. Once it validates, **Changes against current symbol** shows what
would change without editing the symbol. Review any added or removed terminal
numbers before choosing **Generate symbol**, which replaces the symbol's units.

For a symbol, **Library → Remap pins…** renumbers logical terminals. To swap two
pins, enter each other's numbers and choose **Preview current nets** before
**Apply remap**. The table separates the draft's unchanged name from the pinned
before-number name, current nets and native package pads; these are not predicted
reconnections or proof of primitive lineage across prior draft renumbering.
**Unconnected** is a known placed terminal without a net. Actual net names start
with **Net:**, so a net named Unconnected reads **Net: Unconnected**. **Unknown**
means missing association or evidence (for example, no open project or no matching
placed copy), not a known no-net/no-package result. Only the library draft
changes, in one Undo step. Cancel leaves both documents alone. To associate nets,
edit the same published identity/revision used by the project; **Edit copy** does
not infer that association. See [pin renumbering](libraries/properties-and-library-editors.md#review-pin-renumbering).

On desktop, **Parts Library → New → Library** creates a writable native library
in an empty folder you pick, or in a new folder made in the picker.
Create a symbol or footprint and publish it to that collection first, or choose an
existing populated writable collection. Select a published item and choose **Edit**, then change its
geometry in the matching editor. **Library → Publish…** (Ctrl/Cmd+S) adds an
immutable revision of the same item. New drafts inherit the selected writable collection and bind to it after their
first successful publication. Publish shows the destination and offers **New
library…** in its selector. Choosing another collection switches to **Publish
copy**; **Save as → New item** makes a derivative in the same collection.
The original stays unchanged, and the editor follows the new copy after saving.
**Edit copy** also opens an independent draft under a new identity;
publishing an older base requires confirmation and does not merge newer changes.
Publishing makes the item discoverable without updating placed project copies.

**Save Library Copy** keeps unfinished work outside the catalog and chooses a new `.pcitem.json` filename; an
existing file is never overwritten. Reopen it through the editor’s **Library → Open**, or
through **File → Open Library Item…** inside a definition editor.
The browser downloads the same editable format and retains its leave warning.
**File → Export Native Definition…** produces the existing standalone definition
schema, while the editor file retains authoring IDs and provenance. To start from
a placed item, return to the project, select one symbol or footprint and use
**Libraries → Edit copy**. To create another definition, use **Library → New**
inside its editor. Forking and authoring leave the source and placed copies unchanged. Applying the resulting
definition to a project is follow-up work; see the
[editor notes](libraries/properties-and-library-editors.md#authoring-basics) for scope.

## Inspect accepted board connections

With typed quantities captured by a board update, deleting a part from the
schematic keeps its SI-formatted value in PCB Properties and Browser while
its footprint awaits reviewed removal. Older accepted snapshots retain their
stored value text until a real board update captures typed history.

When a board has an accepted update baseline, the PCB canvas shows thin airwires
between its mapped physical pads. **Layers → Ratsnest** hides or shows them for
that view, and the status bar reports airwires and missing endpoints. To hide only
one net's airwires, such as GND on a poured board, use its eye in **View → Nets** or
right-click its pad and choose **Hide ratsnest for GND**. Schematic
changes affect those connections after a reviewed board update accepts them;
footprint moves and rotations update the displayed geometry immediately. These
lines show logical connections and do not establish routed copper or fabrication
readiness; see [accepted board connections](pcb/board-ratsnest.md).

### Copying PCB groups

Select a group with a directional marquee, or use Ctrl/Command+A for visible
supported objects. Layout → Clipboard and the PCB context menu provide system
Copy, Cut, Paste and Duplicate; keyboard shortcuts match the schematic. Copied
footprints duplicate their schematic counterparts too, so PCB Paste Options
shows the destination sheet and schematic anchor for each source circuit.
Same-project Cut/Paste can reuse the original unplaced components. Review the
[clipboard guide](schematic/clipboard.md) for layer mapping, named nets and relocation.

Ctrl+Shift+X (macOS: Command+Shift+X) starts the standalone via tool. On native
non-Latin layouts, it uses physical X when the logical character has no key
mapping; Windows Shift+Delete remains Cut.

In PCB Layout, open **Output Setup** from **Layout → Board** or **Manufacture →
Fabrication**. Choose what to include and select **Generate ZIP**. You can save
the settings as a project recipe for later use. The same form is available
under **Manufacturing → Review → Package**. Gerber profile output uses closed
Board Outline loops, preserving curved edges as circular arcs, and the embedded manifest records the byte size and SHA-256
of every included file. Desktop asks where to save the ZIP, and the browser
requests one download.

For pads exported on a layer, round pads retain C flashes.
R/O flashes require individually quarter-turn library and placement rotations and a
nondegenerate resolved axis rectangle. Rectangles also need an integral centered midpoint;
obrounds need matching width/height parity. Other rectangles retain resolved regions;
other obrounds retain approximate round-ended strokes or equal-sided C flashes.
Rounded rectangles can flash with circular corners, including at non-quarter-turn angles.
Rounded rectangles that do not qualify for the macro use polygon regions. If a macro
core needs a fill but its outline could self-intersect and no exact fill is supported,
export stops without a file set. A collapsed tiny rectangle can emit a retraced path with
no area. Mask uses outer-layer pads without process expansion; paste excludes through-hole
pads.
Output names remain unique when layer names collide after sanitization; the
[editor guide](editor-guide.md) describes the eligibility, shape approximations,
file contents and save behavior.

### Browse libraries

Choose **Parts Library** in the workspace picker, or **Libraries → Sources**. Select a
library and Type in Browser, search its items, and select a row for Preview.
**Add library** opens a folder or bundle; desktop bundles install into a new
folder. On desktop, an empty folder offers **Create a library here**, which asks
for the library name, ID and license before writing anything. Remove leaves files intact, while Delete moves an eligible folder to
system trash after confirmation. In the browser, added libraries need reopening
after a reload. Projects keep their pinned copies. See the
[native source guide](libraries/native-library-sources.md) for limits and source diagnostics.

## Create a reusable part

Open **Parts Library**, choose **New → Generic part**, and select an existing
symbol. Add a package, choose its footprint and assign each pad to a terminal or
to Unconnected. Publish to a writable native library, then find the resolved
record in the Parts Catalog to place it. A published generic part with a package
can also receive an orderable manufacturer/MPN record through **Add orderable
part**. These forms live in the Library workspace; drawing changes still use the
Symbol and Footprint Editors. Unpublished part documents last for the current
session, so publish finished work before closing. The [source guide](libraries/native-library-sources.md#generic-and-orderable-part-documents)
covers exact revisions, typed values and recovery.

Generic library parts do not require a symbol. In Parts Library, use **Add
footprint…** to author a footprint-only part, or add the symbol independently with
Browse. When both are present, complete the pin mapping before publishing.
Schematic placement requires a symbol; the current placement command does not
create board-owned symbol-less instances.

For standalone vias, choose **Via** and click its ribbon **Via net** to search for
a current board net and confirm **Use net** before placing, or keep **Automatic**.
Selected-via Properties uses the same search form to change or clear
that assignment; [via net assignments](pcb/via-net-assignments.md) explains how intent
remains distinct from physical copper connections.

## Try copper-zone fill

Generate a command-built demonstration into a new directory:

```sh
cargo run --locked -p pcbcraft-engine --example zone_fill_fixture -- /tmp/pcbcraft-zone-demo
```

Open `/tmp/pcbcraft-zone-demo/project/project.json` on desktop, or upload
`/tmp/pcbcraft-zone-demo/zone-fill.pc` in the browser. Switch to **PCB Layout**
and choose **Fit board**. The front-copper zone connects three resistor pads with
thermal spokes while clearing their other pads. Move a footprint or zone and
wait for automatic refill; **Layout → Board → Pour copper** requests another
calculation. Change the selected zone's Connection to Solid or None in Properties
to compare pad contact and airwires. See the [zone guide](pcb/copper-zone-outlines.md)
for checking, worker failures and current output limits.

**Layout → Board → Remove pours** (Ctrl+B, or Command+B on macOS) removes the
copper while retaining zone outlines and settings; affected airwires return.
**Pour copper** (B) restores the fill and resumes automatic refill after edits.
Fabrication export writes the poured copper into the copper Gerber files. It is
refused while copper is not poured for the current board, except that a
read-only MCP session pours a missing fill in memory first. Each zone belongs
to a chosen net and copper layer. Full-board zone generation from a layer's
assigned default net is planned in #263.
