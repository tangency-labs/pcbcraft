# Editor guide

For a first session, start with the [quickstart](quickstart.md). This guide
covers the desktop and browser controls in more detail; the
[capability inventory](capabilities.md) records current limits.

## Home and recent projects

Choose **Close Project** from the **File** menu, the Home rail, or the project
row's context menu in the Browser to unload the project and return to Home.
For unsaved changes, the desktop offers **Save**, **Don't Save**, and
**Cancel**. On the web, download a copy first if you want to keep your changes.

The app starts on **Home**, with compact **New Schematic**, **New PCB** and
**Open Project** cards. New PCB opens an empty Untitled project in PCB layout;
New Schematic opens its schematic. Both use the usual unsaved-changes prompt
before replacing an open project. On desktop,
**Recent projects** lists the last 12 successfully opened or saved projects, newest
first, as cards with a rendering of the saved schematic, its name and path. Click
a card to reopen it; unsaved work gets the
usual Save/Don’t Save/Cancel question. Remove a card with **×**, or choose
**Clear recent projects**, without deleting any files. History is kept between
launches in application settings. A missing or unreadable project reports an error
and stays in the list until removed. Empty and unavailable previews have
placeholders; previews load in the background without opening or changing a project. Browser uploads have no reusable local path,
so recent projects are desktop-only. Home does not automatically reopen a project.

**Quick tools** holds tools that need no project. **Gerber Viewer** shows the
fabrication ZIP picker of the Manufacturing workspace straight from Home. It opens
fabrication ZIPs exported by PCBcraft, which carry a manifest with the size and
SHA-256 hash of each file. Single Gerber or drill files, and ZIPs made by other
tools, are not supported yet: they are refused with the reason in the status bar.
Home stays up until the package has loaded, so cancelling the picker or choosing a
file that cannot be read changes nothing. If you leave Home or open a project before
the package has loaded, it is not opened and the status bar says so: choose
**Gerber Viewer** again. A valid package opens in Manufacturing
without creating a project, a recent-project entry or a save question. It takes the
place of a saved fabrication ZIP that was waiting to open in Manufacturing when you
chose the card. **Last export** then opens the file that is at that ZIP's path now,
without comparing it with what was exported. An open
project keeps its unsaved edits and Undo history, and the package is not attached
to it; choose its workspace from the workspace picker to go back. The house button
returns to Home. For automation the card is the live target
`home:gerber_viewer_tile`.

**Example projects** shows the bundled demos, the sensor node and the dual LED
flasher described in [`examples/`](../examples/README.md), with a schematic
preview and a one-line description. Home previews prefer a 3D board view when
available, then a populated PCB layout, then the schematic. Desktop 3D thumbnails
are cached on disk for later launches and regenerate when the project changes. They are built into the app, so they open
offline on desktop and in the browser. Clicking a card opens a fresh, unsaved
copy, after the usual unsaved-changes question if the open project has edits.
Opening it starts clean, so browsing or closing it requires no save. After an
edit, the usual unsaved-changes question applies. The copy has no location: the first **Save** asks where to keep it (in the
browser, **Download Project…** saves it as a `.pc`), and the bundled example is
never changed. Opening the same example again starts from the original.

## New project from a template

Any saved project can be a template. On desktop, choose **New from Template…** on Home and pick its
`project.json` or `.pc` file. Enter a name for the new project and the **Revision**, **Date**,
**Company** and **Drawn by** shown in the title block, then choose **Create**. Company and Drawn by
start as in the template; the other two start empty.

The new project has the template's sheets, parts, board, rules, net classes and output recipes, and
its own project ID. It is not linked to the template, whose files are only read. Its references to
its own nets and board use the new ID, while text such as a parameter value that records the
template's project ID is copied as written. Like any new project it has no location until the first
**Save**.

The file picker starts in the folder the last template came from, so a team can keep its templates
together in one folder, for example in Git.

## Net labels and power symbols

**Capture → Ground** starts an ordinary GND symbol placement. **P** opens the
**Parts Catalog** at the Power library, including GND, VCC, VCC (bar), +3V3 and
+5V. The two VCC choices have different drawings and the same initial Value.
Edit **Value** before placement to name the global rail. You can also
[make your own power symbol](libraries/properties-and-library-editors.md#make-a-power-symbol)
in the Symbol Editor. Power uses the same
component properties, independent fields and G/M/R tools as other symbols;
**G** keeps connections while **M** leaves existing wiring in place.

**Capture → Net label** or **L** opens a local label form; **Ctrl+L** opens a
global label form. Set its net name, scope and rotation, then choose its anchor.
**R** rotates a placement preview and **Esc** cancels it. Power instances use
ordinary component fields and terminal identities throughout the editor.

Names are case-sensitive. Local labels join matching names on the same sheet;
global labels and power/ground symbols join project-wide. A marker anchored
exactly on a pin or wire contacts it. The Browser, Net Inspector and PCB pad
annotations show the resolved name. [Named nets](schematic/net-labels.md) explains scope,
aliases, shared commands and limits.

## Overlapping symbols

Overlapping symbol drawing bounds show a **Symbol overlap** notice during
placement and a compact amber count badge on the canvas, with affected references
on hover. Placement remains allowed. The check excludes separate pin leads and
instance fields, so it provides a visual bounds warning rather than an electrical
rule or exact stroke-intersection test. Finish any active placement with **Esc**,
then right-click over stacked bodies and use **Select symbol** to choose a reference
before dragging that part away. Warnings update after edits, undo and reopen
without changing saved files or document history.

MCP and other headless clients get the same warning from the read-only
`schematic.check_overlaps` command, which groups the overlapping symbols on each
sheet by the same body rule. It measures text inside a symbol's drawing by its
anchor point only, so the canvas can also warn about symbol text that the command
does not report. See
[board and schematic commands](automation/board-commands.md#overlapping-symbols).

## Preferences and grid

Wheel zoom moves through intermediate scales over a short transition in schematic,
PCB and library editor canvases. Pinch gestures and panning remain direct. A
middle-button drag pans by default; **Navigation → Middle-button drag** can make it
zoom up and down about the press point instead, with the wheel still following its
own setting. **Right-button drag** can pan instead of starting a selection box;
right-click menus and tool cancellation are unchanged.

Under **Navigation → Wheel and trackpad**, **Scrolling** chooses whether a mouse
wheel zooms or pans; the default zooms. A two-finger trackpad scroll pans by
default, whatever **Scrolling** is set to. **Two-finger scroll pans** controls
this: turn it off and a trackpad follows **Scrolling** like a wheel. A pinch
always zooms, and holding Ctrl (Cmd on macOS) while scrolling always zooms too,
from a wheel or a trackpad. **Two-finger scroll pans** only appears where PCBcraft
can tell a trackpad from a wheel:

| Platform | Trackpad detection |
| --- | --- |
| macOS | Exact; a Magic Mouse counts as a trackpad. |
| Windows | By its precise scroll units. |
| Linux, Wayland | By its precise scroll units inside a finger gesture, so a high-resolution mouse wheel still zooms. |
| Linux, X11, and the browser build | Not detected; a trackpad behaves like a wheel there. Set **Scrolling** to **Pans** instead. |

On Wayland, the first two-finger scroll after a mouse wheel scroll zooms instead
of panning. Lift your fingers and scroll again, and it pans. The windowing
library reports that one gesture without its start
([SolidCraft issue 46187](https://github.com/tangency-labs/solidcraft/issues/46187)).

The **Horizontal pan** and **Vertical pan** rows' **Reversed** checkboxes each
flip one axis of scroll panning, whether the scroll comes from a mouse wheel or
a trackpad; both are off by default and apply whenever the scroll pans, through
**Scrolling** or through a trackpad's own panning. Middle-button drag, right-button
drag, pinch zoom and wheel zoom are unaffected. The chosen pointer
or center anchor stays fixed during the transition,
while the snap spacing stays unchanged. Clicking, leaving the canvas, losing focus, or
using Fit or an explicit view command stops pending wheel movement. Fine grid
marks fade near density changes while the coarser marks remain visible.

To bring selected objects close up, choose **View → Zoom to selection**, or right-click on a schematic sheet and choose **Zoom to Selection**.
To select and frame a symbol, footprint or [copper zone](pcb/copper-zone-outlines.md), double-click its Browser row, or
right-click the row and choose **Zoom to Selection**. A net row with a wire on the
sheet selects and frames one of the net's wires.
The view frames the selected objects without the paper frame; one small object
stops at 8× so its surroundings stay visible. It works for a schematic selection
and for selected footprints, tracks, vias, zones and board graphics. **Zoom in**
and **Zoom out** in the **Navigate** menu change the zoom by a quarter around the
middle of the view; on a schematic sheet **+** and **−** do the same. In PCB
layout those keys change the active layer. Each schematic and PCB canvas also has
a navigation bar at the bottom with **Zoom out**, **Zoom in**, **Fit** and
**Zoom to selection**. The bar acts on its own canvas, also in a split or a
separate window, without moving focus there; on a narrow canvas the buttons that
do not fit are under **More**, where hovering a row shows its shortcut. Hovering
**Zoom to selection** with an empty selection shows a short hint. **Fit**
and **Zoom to selection** frame the drawing above the bar. The symbol and
footprint editors, the Manufacturing canvas and the 3D view have the same bar
without **Zoom to selection**; the Parts Library previews have none. These
actions change the view only:
the project, its unsaved marker and Undo stay as they are.

The app bar shows the project name and an unsaved marker beside **Undo**, **Redo**, and **Save** (**Download** in the
browser). The gear (or **Ctrl+,**) opens **Preferences**, with
pages for Appearance (theme, interface scale, panel style, PCB grid, grid opacity, schematic grid outside paper, hatched unconfirmed previews, units), Navigation (whether the wheel
zooms or pans, whether a trackpad's two-finger scroll pans on its own, zoom direction, speed and
anchor, and how middle- and right-button drag behave), Views (selection following),
PCB Editor (interactive routing contact finish, continue-past-contact modifier, and loop removal),
a list of Shortcuts (including the customizable post-placement loop-removal shortcut) and, on the desktop, the AI page for the Assistant. The
[schematic keyboard shortcuts](schematic/keyboard-shortcuts.md) page inventories the
schematic bindings with their focus and selection conditions; the
[board keyboard shortcuts](pcb/board-keyboard-shortcuts.md) page does the same for
the PCB editor, whose keys deliberately reuse several letters differently. The
[library editor keyboard shortcuts](libraries/library-editor-keyboard-shortcuts.md) page
covers the Symbol Editor, Footprint Editor and Parts Library. Parts Library
shows the open project name and uses the project File menu. The definition
editors show the item name and keep file operations under File and authoring
actions under Library.
Every workspace, including Home, the Parts Library and the symbol and footprint editors, ends the app bar with the
same utilities in the same places: the version and **Report a bug** on wide windows, **Help** (except on the narrowest
bars), **Preferences** and, on the desktop, the **Assistant** (**Ctrl+Shift+A**).

**Report a bug**, **Help → Report an Issue…** and the report button in **About PCBCraft** open the same
report form inside the app. Describe what happened, and optionally a summary, the steps to reproduce and the
expected result. **Technical details** is filled in for you with the version, the desktop or browser host, the
screen you are on (Home, or the workspace shown, such as Parts Library or 3D render) and whether a project is open; review and edit it before sharing.
**Copy report** asks to copy the whole draft at any time. **Continue on GitHub** needs a description and asks
your browser to open a new-issue form with the report filled in; no issue is created until you submit it there. A report too long for a
link asks for the form with the title only and asks to copy the full report for you to paste. If either handoff
is blocked, **Save report** keeps a Markdown copy on desktop or requests a browser download. The form shows the
**Full report** after a handoff and stays open for another try. The report stays in the window that opened it and
moves to the main window if its original window closes. A click outside the form
keeps it; **Close** or Escape discards it. A project open that finishes while the form is open keeps the
draft and updates the generated details, and a held project action such as a delayed close waits until the
form is closed. Neither action changes the open project.

On desktop, expand **Local diagnostics** in the report form and set **Log file** to **INFO** before
reproducing an issue. **Review / refresh** loads recent events, including the previous logged session.
You can copy, export or clear the local logs. They stay separate from the report draft.
See [desktop diagnostic logs](mcp.md#desktop-diagnostic-logs) for launch settings and retention.

The **Search commands** control at the right end of the ribbon, **File → Search
Commands…** or, on the desktop, **Ctrl+K** (also in the Parts Library and the definition editors)
expands the control in place into a field that finds any command by its name, ID, summary or EDA synonyms
(such as `trace`, `pour`, `airwire`, `drc` or `gerber`), with the ranked matches directly
below it. **Fit** stays beside the control in the schematic and PCB editors at every window width;
the Net Inspector toggle is on **View → Panels**. It shares the same ranked search core and
command list that `list_commands` offers an AI assistant over the [live connection](mcp.md), view
and window commands included. In the browser, which keeps Ctrl+K for itself, the ribbon control and
the File menu row open it; it runs in the page with no connection and lists the project commands,
without the desktop's view and window commands. Type part of a name, move through the matches with **Up** and
**Down**, then
press **Enter** or click a match to run it; **Shift+Enter** runs it and keeps the box open, and
**Tab** fills in the match's ID. **Esc** or a click outside closes the box without running
anything, also when Enter arrives in the same frame. A
command runs as it would through the live connection: it shares the window's Undo, and when it
is refused (for example **New Project** while the open project has unsaved changes) the box
stays open and says why. The window fills in what its own controls would: the current project
revision, the focused view and sheet, and the wire auto-heal preference. A match marked
**{ }** needs other values, typed as JSON after its ID: **Enter** on **Rename Project** fills
in `project.rename {`, and typing `"name": "Amplifier"}` then **Enter** renames the project.
For example, enter `schematic.export_pdf {}` to save the schematic. PDF and BOM files,
fabrication ZIPs and assembly ZIPs open a save dialog on desktop or download in the browser.

[![Preferences on the Appearance page, showing theme, schematic canvas and interface scale controls.](book/images/preferences.png)](book/images/preferences.png)

**Appearance → Theme** shows a card for each theme: **System**, **Dark** and
**Light**, then the shared Craft themes (such as Nord, Gruvbox, Solarized, High
Contrast and the phosphor themes), then any theme files you imported. Click a
card to use it; the window changes at once, **Cancel** goes back to the theme you
had and **Apply** or **OK** keeps it. A theme colours the interface, the
workspace behind the panels, and the schematic and symbol editor drawings:
their background, wires, symbols and highlights take the theme's colours,
adjusted so they stay readable. Under a shared Craft theme the schematic paper,
the symbol editor and the Parts Library symbol preview draw on the theme's
opaque sheet paper with its sheet ink: white paper in a light theme and dark
paper in a dark one. The schematic paper and the library preview cast a soft
shadow over the theme's backdrop, which is moved lighter or darker when it is
too close to the paper for the page edge to show. The PCB canvas and footprint editor use the
canvas colour schemes described below. **System** follows your desktop or browser
with Dark and Light. **Import theme file…** reads a `solidcraft-theme/1` JSON file
(at most 256 KiB) and uses it; a file that does not read is refused with the
reason and changes nothing. Imported themes are kept with your
preferences, so they also work in the browser, and stay imported when you
cancel. A file whose picker finishes after you close that Preferences window is
kept but not used, even if you have opened Preferences again; one that would
replace the theme in use, or the one **Cancel** in the open window would put
back, is refused instead. While a theme file picker is open, **Import theme
file…** asks you to finish it first. Right-click an imported card and choose **Remove** to drop it; if it was
in use, its light or dark base takes over. Removing is not undone by **Cancel**:
to use that theme again, import its file again.

The **Theme** heading says how many themes there are, such as "28 themes". The
filter buttons above the cards limit them: **Light** or **Dark**, **Standard** or
**High contrast**, and **Imported**. Each button shows how many themes it would
leave with the other filters kept. Click a button again to turn it off. When no
theme matches, the picker says so; **Clear filters** shows every theme again.
Filters only change which cards show, never the theme in use, and they are not
saved. The two buttons beside
the filters show the cards as a **Carousel**, one row with arrows, or as a **Grid**,
which is the default. That choice lasts while the app runs.

A theme changes the interface: panels, text, accents, fields, the Home page and
dialogs. It also sets the schematic canvas, paper and drawing colours. The stackup material colours keep PCBCraft's own, picked by the
theme's light or dark base. PCB canvas colours have their own section on
the same page, described under [PCB colour scheme](#pcb-colour-scheme).
Agents choose a theme with `app.set_preferences` `theme_file` (an ID from
`inspect_editor` `preferences.themes`), import one with `theme_import`, or click
the live targets `preferences:theme:<id>` and `preferences:theme_import`. The
layout buttons are `preferences:theme_layout:carousel` and `:grid`, and the
filter buttons are `preferences:theme_filter:light`, `:dark`, `:standard`,
`:high_contrast` and `:imported`.

The PCB canvas starts with its grid hidden; **Appearance → PCB grid** chooses
**Off**, **Dots** or **Lines** for all PCB views and windows. This choice is remembered
between sessions and leaves snapping unchanged. **Grid opacity** fades visible grids
from 100% down to hidden at 0%, with **Reset** to go back; parts still snap to the
same points. The opacity applies across views and windows and is kept with your
preferences, not in the project. The symbol and footprint editors always show
their grid as dots at this opacity, independent of the PCB grid choice. Schematic sheets sit on paper, and parts can still
be placed on the canvas around it. **Show grid
outside paper** (on by default) continues the schematic grid there; turn it off
for a clean surround. A new schematic starts with its whole sheet fitted into
the editor viewport.

Under **Appearance → Schematic canvas**, **Paper background** defaults to
**Uniform**: the page is the canvas colour. With **Dark** and **Light** the
surround is that colour too and there is no paper shadow; under a shared Craft
theme the surround is the theme's backdrop and the page casts a shadow, unless
a custom **Canvas color** is set: that colour then fills the surround too and
the page has no shadow. A line under the setting says which of the two applies. **Shaded** uses
the theme's paper fill; **Custom** enables the **Sheet color** picker. **Canvas
color** changes the schematic editing surface. Both colours follow the active
theme until overridden, with separate light/dark choices. **Use theme** clears
an override. These preferences do not change page geometry, snapping, project
files or Undo.

Under **Appearance → Canvas**, **Hatch previews** is off by default so existing
preview styling stays unchanged. Hover over the checkbox for a routing example. Turn it on to
distinguish geometry across three states in PCB Layout, the Schematic Editor,
and the Footprint and Symbol Editors:

- **Solid (unchanged):** already-placed geometry, including already-fixed
  segments and vertices of an in-progress track route, multi-vertex drawing,
  wire or bus polyline.
- **Hatched:** unconfirmed preview geometry that will be placed on the next
  click (active track route sections, numeric-radius and circular-guide arcs
  with their tangent leads, previewed vias, unconfirmed board
  drawings/outlines/zones (including moved or pasted circles),
  footprint placement/move/paste/drag and shove
  previews, schematic wire/bus/bus entry/label/sheet/symbol/clipboard and
  move previews, and footprint/symbol editor drawing and placement previews).
- **Dimmed:** unhatched low-opacity preview for trailing geometry excluded from
  the immediate click (such as sections 2+ and trailing vias while holding
  **Shift** or hovering **Place next section** during track routing).

The setting is saved with your personal preferences and never changes project
files or placed colors.

In PCB layout, wheel and pinch zoom go up to 64× for close inspection of copper
and clearances. **Fit board** returns to the whole board.

In desktop builds, the left end of the status bar names the open project and, for a saved
project, its folder or archive path; hovering the name shows the full path. Two copies of the
same project in different folders are therefore distinguishable without leaving the editor.
An untitled project shows only its name, and the browser build always shows only its name.
When an action is refused, the reason beside it shows lengths and positions in the display units.
Commands report the same reason in nanometres.

The right end of the bottom status bar shows the grid point under the pointer (**X**, **Y**,
with Y increasing down), the **Grid** button and the display unit. Click the unit, or press
**Ctrl+U** (**⌘U** on macOS), to switch between **mil** and **mm**; the Appearance page
chooses it too. Switching only changes how lengths read: geometry, grid spacing and the
project stay exactly as they were, with no undo step. 100 mil is exactly 2.54 mm.

Length fields take simple arithmetic with `+`, `-`, `*`, `/` and round brackets, and units can be
mixed: `25.4/2`, `3*50 mil`, `1 in + 2 mm`, `(1.6 - 0.2) mm` or `1/16 in`. A number without a
unit is in the field's unit, also in a sum: in a mil field, `1.6 - 0.2 mm` starts from 1.6 mil.
The field then shows the result, not the formula. Arithmetic that gives no length, such as
`5 mm * 2 mm` or `1/0`, is refused with the reason. Commands over MCP take whole nanometres.

The **Grid** button sets the focused pane's snap spacing:
100, 50 (the schematic default, where symbol pins sit), 25, 10 (the PCB default)
or 5 mil, or any other spacing
typed with or without a unit (`20`, `20 mil`, `0.5 mm`, from 0.01 mm to 1000 mil). A bare
number is read in the display unit, and a typed unit overrides it.
**N** steps the focused pane finer and **Shift+N** coarser. A new spacing never moves
or rescales anything already drawn, and pins stay reachable at any spacing because
wires attach to them by clicking. When zooming out thins the dots, the button says
how far apart the drawn dots are (for example *Grid 10 mil · dots 50 mil*). Each pane
keeps its own spacing through focus changes, splitting and reopening files; the last
one chosen is kept with your preferences, not in the project. Schematic and PCB panes
remember their spacing separately, so changing the board grid does not replace the
schematic's startup choice (and the reverse). Schematic panes start at 50 mil and PCB panes
at 10 mil until changed; a saved choice, including an explicit 50 mil board grid, is kept.
**Snap to grid**, the first row of the Grid menu, turns snapping off and on for the focused
pane. With it off, the button reads *Grid 50 mil · snap off*, and placing, moving and pasting
parts, drawing wires, net labels, tracks, vias and board outlines land at the pointer's exact
position; pins, pads, track ends and vias still attract as they do with the grid. Held **Ctrl**
then changes nothing, since there is no grid to bypass. Hiding the grid only changes the
drawing; snapping stays on until this row turns it off. Like the spacing, the setting belongs to
each pane through focus changes, splits, detaching and docking, schematic and PCB panes remember
it separately, and changing it never edits the project, its revision or Undo and Redo.
Search finds any setting; changes show at once, and **Cancel** puts them back. The house button beside the brand opens
**Home**, with New Project, Open, Save, Preferences and About in its rail. Press
**Esc** or choose **Back to** the project to return to the schematic, which stays
open with its history while Home is shown. See [VISION.md](../VISION.md) for the
project's direction.

### PCB colour scheme

**Color scheme**, the first row of the **Canvas** section in **Preferences →
Appearance**, chooses the colour scheme of the PCB canvas, the footprint editor
and board thumbnails: background, grid, copper on each layer, silkscreen, solder
mask, paste, fabrication, courtyard, board outline, user layers, pads, vias,
holes, airwires, the footprint origin, selection, hover, route clearance markers
and design rule markers. Each card pictures a
small board in its colours. The first card, **Follow interface theme**, uses the
scheme made for the interface theme in use, or **Classic** with a dark interface
and **Light** with a light one when the theme has none. An imported theme that
sets its own 3D viewport colour, directly or through an option it turns on by
default, gets a scheme drawn from its colours the same
way; a colour the file leaves out comes from its light or dark base. The built-in schemes are
Classic, Dark, Light, Realistic and Colour-blind safe, then one for each of the
interface themes 1-bit, 1-bit Dark, Akari, Amber Phosphor, Blueprint,
Catppuccin Mocha, CGA, Clay, Clay Dark, Cupertino, Graphite, Green Phosphor,
Gruvbox Dark, Gruvbox Light, High Contrast, Nord, Nosferatu, Okibi, One Dark,
Onyx, Platinum 9, Solarized Dark, Solarized Light, SolidCraft 95 and Tokyo
Night, drawn from that theme's colours and named and identified like it. The
phosphor schemes use shades of their one hue, and the 1-bit schemes tell layers
apart by grey level between their ink and paper. Net
colours and colours you set on one layer in the board's Appearance panel take
precedence over the scheme. The fabrication review in the Manufacturing
workspace draws with the same scheme; the 3D view keeps its own colours.

To make your own scheme, choose the closest one, then under **PCB colors** in
the same section type a name in **Save as** and press **Save**. A saved scheme
lists a colour for each item there, so you can change any of them; **Add inner
color** gives the next inner copper layer its own colour. Inner layers past the
last colour repeat the list. **Export…** writes the chosen scheme to a
`pcbcraft-canvas-scheme/1` JSON file, and **Import color scheme…** reads one (at
most 64 KiB). Items missing from a file take the colours of its light or dark
base. A file with unknown items or invalid colours is refused with the reason. A
file whose picker finishes after you close that Preferences window is kept but
not used, even if you have opened Preferences again; one that would replace the
scheme in use, or the one **Cancel** in the open window would put back, is
refused instead, and one kept while Preferences is open stays when you cancel.
Saved and imported schemes are kept with your preferences; one whose
name differs from a kept scheme never replaces it, even if the names look alike.
Right-click a saved card and choose **Remove** to drop it. **Cancel** undoes
colour edits and the choice of scheme, but keeps new saves and imports; removing
is not undone.

Agents use `app.set_preferences`: `canvas_scheme` takes an ID from
`inspect_editor` `preferences.canvas_schemes` or `follow`;
`canvas_scheme_import` takes file text; `canvas_scheme_save` saves the scheme in
use under a new name; `canvas_scheme_colors` changes items of the saved scheme
in use, such as `{"background": "#101010", "copper.inner.1": "#c08040"}`, where
`copper.inner.1` is the first inner layer and a number past the list adds inner
colours; and `canvas_scheme_remove` removes one. Like other live commands,
`app.set_preferences` is refused while Preferences or another dialog is open;
close it first.
`preferences.canvas_scheme_file` holds the file contents of the scheme in use,
ready to export. The live targets are `preferences:canvas_scheme:<id>`,
`preferences:canvas_scheme_import`, `preferences:canvas_scheme:<id>:remove` (in
a saved card's menu), `preferences:canvas_scheme_name`,
`preferences:canvas_scheme_save`, `preferences:canvas_scheme_export`,
`preferences:canvas_scheme_add_inner` and `preferences:canvas_color:<item>`.

## Tools and parts

The schematic ribbon has **Capture**, **Sheets**, **Analyze**, **Libraries** and
**View** tabs. Capture groups placement, connections, clipboard, selection edits
and PCB synchronization. Sheets keeps independent sheet creation, subsheet
placement and hierarchical labels together. Analyze contains checks, annotation
and reports; Libraries contains editors and source management; View contains
panels, navigation and editor layout. Unavailable tools are disabled and appear
in caption menus on compact windows. **Fit** and **Net Inspector** also have
quick actions beside the tabs. **Analyze → Annotate** reviews and applies designators for placeholders, unlocked parts, or duplicate references (**Reset duplicates only**), following Browser page order for sheets with selectable within-sheet traversal, anchor and per-sheet numbering. When an opened project contains duplicate references (for example after a Git merge), a notice lists them and points to **Reset duplicates only** until they are repaired; see
[schematic annotation](schematic/annotation.md#review-in-the-editor).

Choose **Capture → Symbol** or press **A** to open the **Parts Catalog** and
focus search. The large form has library navigation, searchable results and a
selected-part preview. **Basic components** contains the resistor, LED,
capacitor, two-pin connector, four-pin header and NPN transistor from
[`libraries/basic-components`](../libraries/basic-components); registered sources appear as
additional libraries. **Power** contains the built-in power and ground drawings.
**Manage libraries…** opens the existing source manager. See the
[native source guide](libraries/native-library-sources.md) for loading a library and
[symbol library format](libraries/symbol-library.md) for native definitions.

Click a result to inspect its drawing, value and source, then choose **Place**.
Double-clicking a result or pressing **Enter** also starts placement. In the large
form, the catalog closes and leaves a preview on the canvas; click to place it,
**R** to rotate or **Esc** to cancel. A result can also be dragged directly onto
the sheet, including Power entries with their chosen net name. **Cancel**, **Esc** or the header's **×** closes the large form without
changing the project. On narrower hosts, a Library selector replaces its
navigation pane; the smallest forms have Parts and Preview tabs.
Drag a divider in the results table's header to widen a column and
double-click it to restore the automatic width; the catalog remembers the
widths, and each divider is the live target `dialog:column_divider:catalog_parts:{index}`.

**Repeat placement**, enabled by default for new settings, keeps the chosen part or power symbol
active after each placement, preserving its rotation until **Esc**. With it off,
one placement finishes the tool. Each instance has its own undo step, and the
choice is retained when switching catalog presentations or restoring an arrangement.
The active placement's right-click menu also offers **Repeat placement**, **Rotate**
and **Cancel**. Placement commits on the primary press, so motion before releasing
cannot turn a quick placement into a discarded drag.

Right-click empty canvas in the default pointer mode for **Draw wires**, **Place symbol…**,
**Place ground**, **Select all**, **Unselect all**, **Fit schematic** and a **Grid**
submenu with the same spacing presets as the status bar. Opening this
menu preserves the current selection; symbol and wire hits retain their object menus.

**Dock** in the large form switches to a compact catalog, initially docked
beneath Browser. Its header's **Expand** control returns to the large form.
Both presentations keep the same library, query, selection, result density and
custom power name, and reopening uses the last presentation. The compact catalog
stays open after Place or a drag onto the sheet. **A** focuses its search; **Esc**
releases search focus before another Escape cancels a canvas tool.

A live MCP client reads each window's search text in `inspect_editor` as
`catalog_query` and sets it with `window.set_catalog_query`, in either
presentation. The command leaves the catalog as typing in **Search parts**
does and places nothing; see [editing through live MCP](mcp.md#editing-through-live-mcp).
It reads each window's library choice as `catalog_collection` and sets it with
`window.set_catalog_collection`, which leaves the catalog as choosing the library
there does.

Drag the compact header to float the catalog or release it near an edge to dock.
Its **…** menu also offers **Float**, **Dock left** and **Dock right**. The chevron
collapses it to its header, and **×** closes it. Returning from the large form
preserves the compact catalog's position. Docking overlays the canvas without
resizing it; **Fit** keeps the drawing clear of the visible cards. Compact mode
and its placement/visibility are retained in saved arrangements; an open large
form and unfinished input gestures are not restored.

New resistors, capacitors, LEDs and two-pin connectors use shorter leads from
revision 2 of the starter symbols; saved revision 1 parts retain their original
geometry.

## Copy and paste

The schematic canvas uses the system clipboard across split panes, detached
windows, projects and running instances. **Ctrl+C**, **Ctrl+X** and **Ctrl+V**
(**⌘** on macOS) also appear in the canvas context menu and Capture → Modify.
Paste previews at the pointer, **R** rotates the group, a click places it and
**Esc** cancels. **Ctrl+D** duplicates without replacing the clipboard, while
**Ctrl+Shift+V** opens reference, named-net and original-position options.
The [clipboard guide](schematic/clipboard.md) describes preserved definitions and wiring,
cut behavior, browser gestures, shared commands and supported limits.

## Moving symbols

Hover a symbol and press **G**, or choose **Grab (keep connected)** from its context
menu, to move it without holding a mouse button. Attached wires follow the symbol;
press **R** to rotate the preview and click to finish, or use **Esc** or right-click
to cancel. Ordinary symbol dragging keeps the same connected movement and supports **R**.

[![Grabbing D1 in the flasher schematic moves the symbol preview while the wires bend to follow its pins.](book/images/grab-symbol.png)](book/images/grab-symbol.png)

Press **M** with a symbol selected, or hover a symbol with no selection, to pick
it up while leaving its wiring in place. Click to place it elsewhere, or press
**Esc** or right-click to cancel the preview. **Disconnect and Move** in the
symbol's context menu performs the same action. **R** also rotates this preview;
movement and rotation commit together as one undo step, while cancellation changes neither.
The move and disconnection share one undo step; placing a replacement at the vacated
pins connects it to the preserved wire ends.

With multiple items selected, **M** moves the selection while disconnecting contacts
to unselected objects. Selected symbols, wire routes, named-net labels, buses and
bus entries move together; connections within the selection remain intact, and
no-connect markers follow their selected owners. Unselected wires stay in place.
Wherever a selected pin, hierarchical label or sheet pin lands exactly on a wire end
or wire, it joins that wire, so moving a group back onto the wire ends it left
reconnects it; see [hierarchical sheets](schematic/hierarchical-sheets.md). **G** grabs the group
while keeping external wires connected, as ordinary group dragging does. Click to
place, or press **Esc** or right-click to cancel; placement is one undo step.
A wire that stretches keeps any unselected label or power pin along its route: the
old route stays and a short leg joins it to the moved pin. A selected label on an
unselected wire cannot follow the group without leaving its net, so that grab does
not place; select the wire too, or use **M** to disconnect it.

To line selected symbols up or space them evenly, choose **Align to Left**, **Right**,
**Top**, **Bottom**, a center line, or **Distribute Horizontally** or **Vertically** from
the **Modify** menu, or right-click the selection and open **Align**. Ground stubs and labels hanging off a pin move with the symbol,
T-junctions slide along their rail, and other wires stretch; a choice that would change
connectivity is refused. See [align and distribute symbols](schematic/align-distribute.md).

## Drawing and editing wires

### Intentionally unused pins and wire ends

Hover a pin lead or open wire endpoint and press **Q**, or choose
**Capture → No connect** and click the targets to mark. A larger X replaces the
arrow, snapping its center to the attachment. The placed X follows the pin or
wire end as it moves. **Esc** or right-click cancels the placement tool;
empty-space and wire-interior clicks cannot create detached marks. Right-click
a marked target and choose **Delete**, or click the X and press **Delete** or
**Backspace**. Marker selection takes precedence over starting a wire, and its
outline identifies the selected X. Shift/Ctrl, window/crossing selection and
Select All include markers; the **No connects** selection filter controls them
independently. Deleting selected marks clears only their intent, preserving the
pin or wire. Drag a wire-end X to stretch its attached wire; the X stays selected
and follows the same endpoint. **Esc** cancels that drag, and dropping onto a
connection is refused while the mark remains. Q/Capture clears the previous
selection and highlights. These edits support Undo/Redo and travel with copied
parts and wires. Normal marks use dedicated blue theme ink; conflicts remain red.

**Analyze → ERC** runs the electrical rules check and lists intentional no-connects,
unmarked unconnected pins and open wire ends, plus connected, missing or
type-changed marker targets. Use **Show** to navigate to a target. Error ink
identifies conflicting intent. A marker suppresses only its own unconnected-pin
or dangling-end warning; it never removes wires, changes the netlist or clears
physical DRC violations. New wires and endpoint attachments at an X are blocked,
including with **W**; remove the mark first. Hovering or quickly clicking near
an X does not start a wire. Older saved conflicts remain visible in the check.
The check is a snapshot of one revision: after a project edit, or an Undo or Redo of one, the
dialog hides its rows and says the schematic changed until you choose **Run again**.
MCP reads the same report. ERC checks no-connect markers and open endpoints,
[bus names and entries](schematic/net-labels.md#bus-wires-and-entries),
[hierarchical labels on sheets without a parent placement](schematic/hierarchical-sheets.md),
undriven inputs, conflicting drivers, open-collector or open-emitter nets without a pull resistor,
[pin-type and interface conflicts](schematic/erc-pin-conflict-table.md),
and, for part categories with a rating rule, [voltage ratings](schematic/voltage-ratings.md)
against the declared net voltages. Parts it cannot compare are listed as not checked.
An input tied to a power symbol, or held through a resistor to one or to a driven net, is not
reported as undriven. The resistor is recognised as for a pull, below, but one marked
do-not-populate does not count here.
For open-collector and open-emitter nets, a pull must be a bundled resistor or a two-pin passive
symbol with a resistor simulation model connecting the net to a power symbol or a net with a
`power_out` pin (see the [ERC rule reference](automation/board-commands.md#electrical-rules-check)).
Resistor arrays and other custom symbols without a resistor simulation model still warn, and rail
polarity and do-not-populate are not checked; use **Show** to navigate to an open pin and
**Waive…** to accept the finding.
ERC warns when local, global or power-symbol names differ only in case (for example `CLK`
and `clk`) or when local and global labels use the same exact spelling (excluding power
symbols). Both warnings compare names across sheets after resolving variables, even on
separate nets, and exclude bus labels and hierarchical labels. To report a global label
with no same-name global label or power symbol, set **Lone global label** to
**Warning** or **Error** and choose **Run again** (default **Ignore**; the choice
is not saved in the project). **Show** selects the first listed label or power
symbol. The check does not join or rename nets.
**Waive…** [accepts a finding with a reason](schematic/erc-waivers.md), which takes it out of the count.
Choose **Show** to navigate to a no-connect, unmatched label or pin-conflict finding.
**Show pin conflict** opens the sheet and centers on the first participating pin, sheet pin
or hierarchical label. For a component pin it also selects the symbol. The row summarizes
the severity, conflicting types, net, endpoint count and reason; hover over it for the full text.
The report also includes the participating pins or interfaces. Parent sheet-pin
mismatch, boundary direction and power-driver checks are not part of this report.
See the [identity and storage contract](schematic/no-connect-markers.md).

**Analyze → Power Tree** opens a card that follows each supply through its converters to
its loads. Click a part in it to find it on the schematic. See [Power tree](schematic/power-tree.md).

### Wires

Click an unconnected symbol pin or free wire end to start directly. Press **W** to
start immediately at the pointer, including on a connected pin, junction, wire segment
or empty grid point. **Capture → Wire** instead waits for the first canvas click.
The green crosshair marks the drawing point; a ring marks an existing connection
target. Hold **Ctrl** to bypass the placement grid while drawing; releasing it restores
snapping. Pins and wire connections still use their exact positions. Ordinary clicks on connected nodes retain selection behavior.
Click to add corners, **Space** to flip the current
elbow, and **Backspace** to remove the last corner. Click a destination pin or endpoint
to finish, or press **Enter** or double-click to finish on empty space. **Esc** or
right-click → **Cancel** discards the draft and exits drawing. Completing a wire clears
its corners and keeps the tool ready for a new start; **Esc** returns to selection.
Click a completed wire segment in selection mode to select it, including where it
passes through a symbol’s broad selection area;
only that segment receives a blue outline, and **Delete** removes it. Selected and
highlighted wires keep their own ink inside a thin blue or amber outline. Saved
net widths scale with zoom, and the picking area covers the visible stroke. The
default width matches a standard 120 µm pin lead; selection outlines stay proportional
to the wire thickness as you zoom in.
In **Properties → Net appearance**, color and width overrides belong to the selected
logical net. Unrelated nets keep their own appearance; deliberately selecting several
nets allows a bulk edit. Press **Enter** in the width field or click **Apply changes**
to save the draft as one undo step.
Drag a segment perpendicular to its
direction to adjust alignment, or hover it and press **G**, then click to finish. Attached pins
and junctions stay fixed while the adjoining legs adjust. **Esc** cancels the preview.
Free endpoints, shared junctions and interior corners can be dragged without selecting
the wire first. Hover a handle and press **G**, or right-click the wire and choose
**Grab**, to pick it up without holding a button, then click to place it. Moving a
shared junction adjusts all its attached routes; terminal pins stay on their symbols.
Right-click → **Select Wire** selects the whole route for dragging or deletion; box and
modifier selections continue to select whole wires. With one wire or segment selected,
**M** picks up its whole route, including its bends and free-end no-connect markers;
click to place, or press **Esc** or right-click to cancel. Pins outside the selection
stay fixed and disconnect from the moved wire.
Crossings stay disconnected.
Select a wire segment, then use Capture → **Modify** for **Slice**, **Heal**
or **Delete** in the group caption menu.
Right-click a wire for these edits and whole-wire selection/deletion:
**Slice** splits it at the grid point under the pointer and keeps it connected, so a new wire
can start from the slice point. **Break**, available in this context menu, detaches the
leg under the pointer from neighboring legs, pins and shared junctions at either end.
It works with one or both ends attached; an already-free end stays free. The detached
straight piece moves in both directions when dragged, carrying its ends with it.
Its old contacts stay disconnected during departure. Once pulled clear,
dropping it back onto those contacts reconnects them, including within the same drag.
Ordinary drags of connected segments still anchor pins and shared junctions.
**Delete Segment** removes just that leg,
and **Delete Wire** the whole route. Hovering a row previews what it changes. An unconnected wire end shows a small square.
A junction dot appears where three or more connections meet. A pin counts as one connection,
so two wires attached to the same pin show a dot. Away from a pin, two wires meeting end to
end read as one line. Agents use `schematic.slice_wire`, `schematic.break_wire` and
`schematic.delete_wire_segment` with a point on the wire.

To connect two wires where they cross, select both (click one, Shift-click the other),
right-click their crossing and choose **Join at Crossing**. The row's tooltip names the nets
that would join and counts their pins on every sheet, including pins reached through global
labels and sheet ports; hovering it highlights both wires and shows the junction dot. Clicking joins
them there as one undo step: both routes keep their shape, the crossing gets a junction dot,
and other wires at nearby crossings stay separate. Pressing **Esc** closes the menu without a
change. The row is disabled, with the reason in its tooltip, when the right-click is not on
exactly one crossing (zoom in where two crossings sit close together), when the wires do not
cross at an
ordinary point (each passes straight through the inside of one of its legs), when another wire
or pin also touches that point, or when both wires are on nets with different authored names.
An edit made after the menu opened makes the join fail with a message instead of changing the
project. Agents use `schematic.join_wires` with `wire`, `other`, `expected_revision` and, when
the wires cross more than once, the crossing point `at`. `dry_run` returns the same report
without editing: the point, both wires, whether they are already connected, and each wire's
net with its authored names and terminal count. Applying also returns the new junction.
`schematic.move_wire_segment` takes `wire`, `at`, `to` and `expected_revision`;
`to` moves the point at `at` in both axes for a detached straight wire, or perpendicular
to the segment when its ends are anchored. It uses the same
geometry as the canvas preview and commits one undo step. Optional `connect_ends` names
up to two of that wire’s degree-one junction IDs to join to exact stationary pin or wire contacts;
ordinary geometry-only commands omit it. A leg or corner move (`schematic.move_wire_segment`,
`schematic.move_wire_corner`) that would heal the wire onto another net's wire is refused with a
`joins_nets` error listing the nets, and changes nothing; draw a wire between them to connect
them on purpose. These commands are available in
headless MCP and through the live desktop connection.

A dot at a pin does not create a separate junction for **Detach Branch…**.
Right-click a wire junction away from a pin, or a wire leg that ends at a junction where two or more wire
ends meet, for **Detach Branch…** (if both ends of the leg qualify, the nearer junction is
used). If an overlapping wire opens a different menu at the dot, right-click an exposed
leg of the junction instead. Hovering the row highlights the leg and marks the end that will come free. The
dialog lists every branch at that junction by direction and far end, such as “Down to R1
pin 1”, with the wire you clicked chosen. If the split cannot be previewed, the dialog
explains why, clears the free-end mark and disables **Detach**. You can still choose
another branch. A valid preview marks the end that will come free and shows what stays
connected at the junction and what separates with the branch. If another route keeps
the branch connected, the dialog says so. Long pin and label lists show the first five
names and a count of the rest. **Detach** gives only that wire end its own free end at the same point:
nothing moves, the wire keeps its far-end connection and the junction keeps its other
branches. It is one undoable edit. If a connected net loses its last name, the editor
warns you and shows the generated name.

Up and Down choose a branch. Enter cannot confirm a new choice before its preview
has appeared, even if you hold Enter down while changing branches. After checking
the preview, press Enter again to detach. Enter on Cancel or Close cancels instead,
as does Esc.
If the project changes or the view you started from closes, the dialog explains why
Detach is disabled. Cancel and reopen **Detach Branch…** from an open schematic view
to inspect the current branches. Agents use the read-only
`schematic.inspect_junction` with `junction` (and optionally `wire`) for the same branch
list and preview, then `schematic.detach_junction_branch` with `junction`, `wire` and
`expected_revision` set to the inspection's `revision_exact` string. In multi-sheet
projects, pass the junction's sheet ID as `sheet` to both commands.

Selecting a segment also shows square handles on its wire’s corners and free ends. Drag a handle
to reshape it in place: a straight segment slides across its direction, a corner drags the
two legs that meet there, and a free end or junction drags the end leg of every wire attached
to it. The wire's other ends stay put, gaining an orthogonal leg where needed; pins never leave
their parts. Dropping a free end or junction on a highlighted pin, endpoint or wire segment connects
every wire at that junction to the target, using its exact position even on a different grid.
A segment target creates a branch automatically. Ambiguous contacts are refused.
Moving or placing a part onto a wire connects its touching pins; placing a two-pin part
across one straight run removes the span between its pins, inserting it without a short.
Drawing a wire through a placed pin connects that pin too, splitting the new wire there, so
the result does not depend on which came first. A straight wire drawn through both pins of a
two-pin part is cut between them, as placing the part on the wire does, so the part is not
shorted. This holds when one of its pins is already joined to another part's pin at the same
point: that join stays, and the wire connects through it. Drawing through two unjoined pins
stacked at one point is refused, as dropping a wire end there is. A pin under a power symbol or a named label
already connects through that name, so the drawn wire is not split there.

Placing, moving, rotating, mirroring or pasting a part, or giving it a new position in its properties, so that a pin lands exactly on another part's pin
connects the two, in the same undo step. The join is the zero-length wire that **Draw Wire** makes
between touching pins. Moving the part away draws it out into a wire, and moving it away with
**disconnect** removes it. While you place, paste or drag a part, a ring marks each pin that will connect.

If the edit would join two nets, a dialog lists every pair, and you choose **Join Nets** or
**Cancel**, which leaves the sheet as it was. While you drag, those pins are ringed in red with the nets beside them. A net counts
here when it has a name, or a pin with a wire or another part's pin on it; a loose unnamed wire
connects without asking. The edit is refused at a no-connect marker, and on a stack of pins that
are not connected to each other yet. Parts that are moved together keep the connections between
them as they are, and opening a project never connects pins that were left apart.

The commands refuse such a join with `invalid_params`. The error's `details.merges` lists each pair
in `nets`, with the `pin`, `part` and point `at` where they meet. To accept it, repeat the command
at the same `expected_revision` with `join_nets: true`. `connect_pins: false` leaves touching pins
unconnected; pins that land on wires still connect. A paste connects only pins, and leaves wires
under them alone.

Moving a whole wire onto a part also connects an exactly touching endpoint to its pin.
`schematic.draw_wire` with both ends at one point and no bends joins two touching pins, or a
pin and the wire end or wire point under it, and reports when they are already connected.
Drags move by the grid's snapped travel, so an off-grid wire retains its offset until attached. Release to commit one undoable edit;
**Esc**, releasing outside the sheet, or an edit made meanwhile cancels it. Multi-item
selections and explicit **Select Wire** selections still move whole routes. Agents use `schematic.move_wire_segment`,
`schematic.move_wire_corner` and `schematic.move_junction`. For an explicit connection, use
`schematic.attach_junction` with `junction`, a pin/junction reference or
`{"wire":"wire-N","at":{"x_nm":0,"y_nm":0}}` as `to`, and `expected_revision`.
The same wire/point target works with `schematic.draw_wire`.

Completed draws and moves heal positive-length collinear overlaps, doubled-back legs,
duplicate strokes and redundant straight-through junctions in the affected routes.
When dragging folds a stepped route back over itself, obsolete split corners disappear
instead of becoming dangling stubs; original free ends, pins and branches stay connected.
When a route returns to an already connected straight wire through a U-shaped detour,
healing slides the junction to the nearer intersection without passing another branch
or moving a pin. Self-crossing returns also shorten. When a new route reconnects to
its existing net, cleanup keeps the new drawing gesture and removes the older
alternative only when it has no intermediate pin or branch. Manual cleanup and
geometry-only moves retain the shorter-route policy.
While drawing, retracing the draft shortens its preview immediately, including a
reversal that runs past an earlier corner. Backspace restores the previous clicked
corner, and finishing keeps the shortened route in one undo step.
**Preferences → Schematic → Auto-heal wires** defaults on and is remembered as a
user preference; the Modify menu offers the same toggle. Turn it off to keep detours and loops during editing, then use **Heal**
on selected wires when you want cleanup. Commands that draw, place, move or attach
support the optional `auto_heal` boolean with the same default; `schematic.heal_wires`
always performs cleanup. A live MCP client reads the preference in `inspect_editor`
under `preferences` and sets it with `app.set_preferences`, as `auto_heal_wires`; its
own commands do not follow the preference and keep their `auto_heal` default.
Crossings and nearby geometry remain disconnected. **Heal** applies the same cleanup
to selected wires and connects old endpoints that exactly touch a pin; agents use
`schematic.heal_wires` with `items` and `expected_revision`. Healing is part of the
initiating edit's undo step, and opening a file never performs cleanup. Ambiguous pin
contacts, unsupported connections and overly complex edits are rejected as a whole. This
local cleanup does not route around obstacles or resolve conflicting net names
(named nets are separate work). **Clean Up Wires…** in
the Modify menu redraws selected wires around symbols, labels and other wires after a
before/after review; see [wire cleanup](schematic/wire-cleanup.md).

## Text notes

**Capture → Text** or **T** opens the Place text form: enter the text, choose
**Place** and click the sheet. **R** turns the preview and **Esc** cancels it.
A note has no electrical meaning. Click its lettering to select it and edit it
in Properties; **E**, **M**, **R** and **Delete** work on a hovered or selected
note. See [text notes](schematic/sheet-text.md).

## Lines and rectangles

**Capture → Line** adds a point per click; a double click, **Enter** or **Esc**
finishes the line. **Capture → Rectangle** draws from two opposite corners.
Drawings have no electrical meaning and sit beneath the circuit, which keeps
picking priority over them. Drag a drawing's line to move it or a handle of the
selected drawing to reshape it, and edit points, width and dashed or dotted
style in Properties. See [lines and rectangles](schematic/sheet-graphics.md).

## Symbol properties and selection

The **Selection filters** card sits below Properties in schematic and PCB views.
[Pins and Pads](schematic/pin-pad-selection.md) enable individual inspection selection and start off to preserve existing picking defaults.
Its checkboxes also control symbols (including power/ground), wires, no-connect
markers, local/global and hierarchical labels, text notes and sheets in the schematic, and footprints and board graphics in PCB layout. **All items** toggles
the supported categories together; **Reset** enables them all. Categories without
individual selection support are disabled. Filtering does not hide geometry or
change connectivity. When a click or a selection box reaches only objects the
filters leave out, the status bar names the filters that excluded them, such as
"Selection filters exclude footprints", or says "Every selection filter is off",
and shows a **Reset filters** button that does what **Reset** does. The button
sits at the right end of the status bar, so a long project name or hint truncates
instead of hiding it. A Shift or Ctrl/Command click on a PCB reference label does
not pick the label, so it shows no hint either. A box that
selects some objects or a click on empty canvas shows no hint; the next click or
box, starting a tool or paste, and any filter change clear it. The hint covers selection only: Pins and Pads are never
named because a click on them inspects, a click that starts a wire from a pin
shows none. Turning a category off clears its edit selection and cancels
unfinished gestures; explicit placement and drawing tools remain available.
Each view retains its filters through workspace changes, splitting and detach/dock,
and saved arrangements keep them in local application settings. The card's
chevron collapses it to its header; **View → Selection filters** hides or shows the
card while retaining its settings.

Net Inspector, Comments and the PCB Pour Inspector each have their own panel.
Opening one leaves Properties and the other inspectors in place. Use **×** in
the header to close a panel, even when folded. **View → Panels** reopens Browser,
Properties, Selection filters, Nets and Comments, plus Layers and Pours in PCB
Layout. The chevron folds the panel while leaving its header visible.

Drag the edge facing the canvas to change the width of Browser or a docked
inspector. When floating, these panels also have a bottom edge for changing
their height.

Browser, the inspectors, Selection filters, Layers and Properties have draggable titles and a **…** position
menu with **Float**, **Dock left** and **Dock right**. Drag a title away from its
edge to float the card, or release near either edge to dock it; **Esc** restores
the position from before the drag. Cards docked on the same edge stack beneath
one another. Drag a title between two panels and release when the blue line
marks the gap where the panel should go. Short cards use the space their
content needs, and taller cards share the rest. Collapse a card with its chevron
to give the others more room. Positions belong to the view,
survive split and detached layouts, and are kept in local project arrangements.
Drag a panel by its title until the blue line marks the desired position in the column.
Selection filters sits just below the preceding panel on its edge. When you release
a floating panel near another, their edges align. If they overlap, the panel you moved
settles in the nearest clear space available. Hold **Shift** when releasing to keep
the exact placement, including overlap, and bypass edge docking.

Floating panels leave the canvas heading, count and zoom toolbar in place.
Fit still accounts for floating panels when framing the design.

PCBcraft imports arrangements from earlier versions on first use and saves a separate
copy. If you switch back to an older version, it keeps its original layouts. Later
changes in either version stay with that version.
**Preferences → Appearance → Panel style** chooses whether the ribbon, Browser
and docked cards float as separate rounded cards or join the window edge and
each other; cards dragged over the canvas stay floating. The Symbol and Footprint editors use the same docking
controls and panel style for Properties. **Preferences → Appearance → Panel placement**
chooses where the focused PCB Layout, schematic or 3D workspace anchors its panels
in a split view. The default is **Focused pane** so Properties stays
with its editor. Choose **Window edges** to use the full window. Hover over the
focused view’s label for its pane controls.

The schematic **Properties** card shows the focused selection's reference,
value, orientation, X/Y position and footprint. Coordinates accept mm, mil or
inch suffixes; bare numbers use the current display unit. Changing display units
reformats valid drafts without applying or rounding away their stored coordinates.
**Apply changes** commits all fields in one undo
step. For a capacitor, or a part that capacitors are tied to, **Placement constraints**
shows its [decoupling ties](pcb/decoupling.md#in-properties).
**More properties**, **E** over the body or away from text with one symbol selected,
or a double-click on the body opens the expanded form. **General** combines
reference, value, field visibility, datasheet, description, manufacturer,
manufacturer part number and named custom fields;
these belong to the selected component without changing its library definition.
Field names are unique without regard to case and cannot be Reference, Value or
Footprint; **OK** keeps the form open and shows the reason when a name is refused.
HTTP(S) values have an open-link control beside the input, including custom fields.
**Add link** creates an additional named field for documentation, supplier pages or
other web URLs. Each link opens independently, while **D** opens the saved
datasheet for the hovered component (including its text),
or the single selected component when the pointer is elsewhere. Opening a link
changes neither the project nor undo history; text entry, dialogs and active tools
retain their keyboard input. Local document paths remain plain field values.

### BOM-only parts

The **BOM-only parts** tab of the expanded form attaches hardware such as screws,
standoffs and heatsinks to the component. It is listed in the
[bill of materials](manufacturing/bom-and-placement.md#bom-only-parts) without a
symbol or footprint of its own, and stays out of the netlist and the placement file.

1. Choose **Add BOM-only part** and enter its **Value** and **Quantity**, such as
   `M3 screw` and `4`. **Manufacturer**, **MPN**, **Datasheet** and **Description** are optional.
2. Choose **Save BOM-only parts**. If you also edited **General**, then choose **OK** to
   apply those edits; **OK** asks you to save or reset the BOM-only parts first.
   If only the BOM-only parts changed, **OK** saves them by itself.

A component holds up to 32 BOM-only parts, each with a whole quantity from 1 to 10,000.
Identical entries are refused; increase the quantity instead. **Remove** drops an entry
and **Reset BOM-only parts** restores the saved list. When an entry is refused, your
entries stay in the form with the reason. Deleting the component removes its BOM-only
parts, and Undo restores both. The compact **Properties** card shows a summary of the
saved parts. Agents use `bom_parts` in
[`part.set_fields`](automation/part-commands.md), which can also
set custom fields on them.

Saving a project with BOM-only parts uses `pcbcraft-project/88`; removing the last
BOM-only part and saving again returns to the format required by the remaining
features. When desktop **Recovery snapshots** is enabled, attaching a BOM-only part
can record a `/88` recovery state before you save, without changing the saved
project. After a crash and a return to a `/87` or earlier build, that older build
may still open the last saved project, yet it cannot recover any unsaved work
(including unrelated edits) from a recovery entry whose replayed state contains an
attachment, because recovery decodes the resulting project as a whole. A failed
recovery leaves the entry intact; choose **Keep for later** rather than **Discard**,
and recover the entry in a `/88`-capable build or copy its recovery files to a
separate location before continuing on the older build, because **Keep for later**
does not protect an unlocked entry from automatic cleanup (more than 14 days old or
outside the newest 16 entries). See
[native project storage](formats/native-project-storage.md#bom-only-part-records).

### Library data, field text and attributes

Placing a native part, or choosing or clearing its orderable part, fills these
fields from the pinned library records in the same undo step. See
[library data in instance fields](libraries/part-schema.md#library-data-in-instance-fields).

Double-click visible reference, value or custom-field text, or hover it and press **E**,
to edit it in place on the canvas. **Enter** applies the string as one undoable edit;
**Escape**, an outside click, focus loss or a changed view/project cancels it. Invalid
input stays in the text box for correction without changing the document. The editor
stays in its originating split pane or native window and holds live mutation commands
until accepted or cancelled.

The **Text appearance** disclosure selects a field and controls its name display,
size, alignment, rotation and local offsets. Drag the reference, value or another visible
field on the canvas to move only its text. Its outline appears on hover; the
preview commits on release, while Escape, focus loss or release outside the
canvas cancels. Moving the body carries its text, and rotating the body rotates
manual offsets while retaining the chosen text orientation. Hover visible field text and
press **R** to rotate that field about its anchor. **R** also rotates a field while
dragging; release commits its position and angle together, and Escape discards both.
**Reset appearance**
restores automatic placement and default appearance for that field.

The attributes beside placement record population and output/simulation exclusions.
A part with **Do not populate** stays wired and connected as before, but the canvas draws
each of its units in dimmed ink with a thin cross over the body and a small **DNP** tag after
the reference (beside the body's top right corner when the reference is hidden). Selection and
highlight colours still apply over the dimming. While a variant is previewed, the marks follow
what that build fits instead. The Properties card shows the part's own *Do not populate* setting
under the reference and value, and the [schematic PDF](manufacturing/schematic-pdf.md#fitted-parts-and-variants)
prints the same marks.
Board
exclusion prevents new placement. With reviewed board updates enabled, excluding
an existing placement stages its removal for Apply; otherwise remove its footprint before excluding
its component. **Exclude from bill of materials** leaves the part out of both
[BOM files](manufacturing/bom-and-placement.md), though its attached
[BOM-only parts](#bom-only-parts) stay listed, and **Exclude from pick-and-place files** out of
the placement file only. **Exclude from simulation** leaves the part's model out of
[Simulation](schematic/simulation.md) while its wires still define their nets. Power symbols
such as GND and VCC still join their nets with this setting enabled, and GND can still set the
reference net.

**Reset changes** discards the compact draft, and **Cancel** discards the
expanded draft. Attached wires follow coordinate changes through the same contact
and healing rules as symbol movement. Invalid input or ambiguous contacts reject
the entire draft. **View → Properties**
shows or hides the inspector for that window. Footprint choice opens a responsive
package browser focused on that component. From PCB layout, a searchable,
scrolling component list lets you work through the project. The browser includes
a library list, token-based name/package search, pin-count
and mounting filters, and a larger physical 2D preview. Drag the preview to pan,
use the wheel or +/− to zoom, and **Fit** to restore its framing. On narrow windows
the library, results and preview stack in the scrolling body while **Assign** and
**Close** remain visible. Browsing does not change the component; choose each
terminal-to-pad connection or use **Match numbers** when their identifiers agree,
then **Assign**. Source/license details remain available beneath the preview.
The **Library** tab shows the pinned source/revision and opens **Manage libraries**
or **Edit symbol in this project**. That opens a copy of the pinned symbol in the
Symbol Editor; the placed symbol changes only when you choose **Apply to part
instance** there, which pins a
[Project-only symbol variant](libraries/native-library-sources.md#project-only-symbol-variants)
for this part. Saving a project with a Project-only symbol variant writes
`pcbcraft-symbol/13` and requires a build that supports format 13 to reopen;
keep a pre-edit project copy if an older build must open the project later.
Replacing a placed symbol with another symbol is not implemented.
Apply or cancel pending field changes before using these actions.

Power symbols use these same properties and independent fields. Value supplies
the global net name, while drawing and terminal behavior belong to the pinned
definition. There is no separate power-marker form or glyph-style selector.

Press **R** over a symbol to rotate it, or select it first. Press **X** or **Y**
to mirror the hovered or selected symbol about its center: **X** flips it left to
right and **Y** flips it top to bottom. The same actions are in the symbol's
right-click menu and in **Capture → Mirror X**/**Mirror Y**. Mirroring composes
with the current rotation, rotating afterwards turns the mirrored drawing, and
applying the same axis twice restores the original pose. Attached wires stay on
their terminals, and reference/value text remains upright and editable. Net
labels stay where they are; a rotation or mirror that would leave a label on
another pin of the part is refused with a message naming the label and the pin.
An attached wire that passes a net label or power symbol on its way to the turned
or mirrored part keeps its old route to it, with a short leg to the pin's new
place, as a move does, so the label stays on its net. With
several items selected, for example by a box selection, **X**, **Y** and the
ribbon buttons mirror the whole selection as one undo step about its center.
The center is snapped so pins and wire corners stay on the grid; symbols
mirror as above, wires and net labels are reflected, and wires to unselected
parts stay on their pins. A move, rotation or mirror that would run such a
following wire through a net label or power symbol of another net is refused
with a message instead of joining the two nets; reroute that wire first. A
rotation or mirror that would lay a following wire along a wire of another net,
or across a pin of another net, is refused the same way, since healing would
later join the overlapping wires. With a
symbol selected, **E** opens its expanded properties and **Delete** removes it.
Each attached wire stays and ends where the symbol's pin was, still connected at
its other end, so a replacement can be placed without redrawing the wiring.
Wires that met on that pin stay joined. Wires you selected along with the symbol
are deleted with it, and one Undo restores the symbol and its connections. To
delete attached wires with their symbol, turn off **Preferences → Schematic →
Keep wires on delete**. The setting applies to the Delete key, the Modify menu
and the symbol's right-click menu. Right-click a symbol for the same
actions, and press **Esc** to clear the selection.
New generic resistor and capacitor placements show neutral `R` and `C` values.
Set their actual ratings in Properties; existing projects and pinned library
revisions keep their original values.

Reference and value belong to the component; position, rotation and field appearance belong to
its placed unit. Text sizes scale with the drawing when zooming. Native formats 2 and 3 record these separately, and opening a format 1
project migrates it on the next save. Authored wire routes use format 3. Footprints link to the component.

With no placement or wiring tool active, **left-drag empty canvas** or **right-drag**
to select a group. Left-to-right draws a solid **Window** box and selects fully
enclosed symbol bodies, wire paths, named-net anchors (including power and ground),
hierarchical labels, sheet pins and hierarchical sheet symbols whose whole outline is inside; right-to-left draws a dashed **Crossing**
box and selects touched objects. The box shows the hit count. **Shift** adds to
selection and **Ctrl** toggles items, with either boxes or individual clicks;
this includes sheet symbols, hierarchical labels and sheet pins, and one of them
picked alone by a plain click joins the next Shift or Ctrl click or box. The
**Sheets** selection filter governs sheet symbols and sheet pins in boxes, clicks
and **Select All**, and the **Labels** filter governs hierarchical labels. A box
that selects a sheet symbol takes its pins with it.
Drag a selected member to move the group, or press **Delete** to remove it;
each operation is one undo step. Connected pins on unselected components stay
attached. A selected sheet symbol moves with its pins, and wires on those pins
follow as they follow symbol pins; **M** cuts them free instead, as it does for
symbols. Deleting it removes the wires on its pins and keeps its child as a
root sheet, as **Remove Sheet Symbol** does, and **Copy** or **Cut** takes it with its
child sheet. A selected sheet pin moves to the grid point on its sheet outline
nearest where the group takes it, as a pin drag does, and stays on the outline;
**Delete** keeps it, since it belongs to its child label. A selected hierarchical
label moves like a net label, and **Delete** removes it with its pin on the parent
sheet, as **Delete Hierarchical Label** does; see
[hierarchical sheets](schematic/hierarchical-sheets.md). **R** turns the group a
quarter turn counterclockwise and **X** or **Y** mirrors it, each about the group's
grid-snapped center as one undo step; the ribbon's **Move**, **Rotate**, **Mirror X**
and **Mirror Y** buttons do the same for a selection of two or more items. Labels
turn or flip their facing with the group, and pins land back on their sheet outline,
as in a move. Rotating and mirroring refuse a selection that holds a sheet symbol,
and **Move to New Sheet** refuses one that holds a sheet symbol, hierarchical label
or sheet pin. **Esc** cancels a drag or clears selection, and a stationary right-click
still opens the context menu. Selection alone does not modify the project.

Scroll to zoom or drag with the middle mouse button to pan. Use **Fit** to bring
the circuit into view and **Nets** to open the Net Inspector.

### Component table

In the schematic, **Capture → Modify → Edit Component Fields** opens a table of every physical component, one row
each: a multi-unit part is one row. Columns show the reference, value, footprint,
manufacturer, part number and datasheet, then the description and custom fields used in
the project, grouped by name. A custom field named like a standard column, such as a custom
**Manufacturer**, shows as **Manufacturer (custom field)** in its header, the **Field** list
and the preview. The filter keeps rows whose cells contain every typed word;
clicking a header sorts by that column, A to Z, Z to A, then back to project order. Filter
and sort change only the display, never the saved project. Click a row to select it,
**Shift**-click to select a range and **Ctrl**-click to add or remove one.

Double-click a text cell or press **Enter** on it to edit just that cell. **Enter** commits
and **Escape** cancels. To copy a value, click the source cell, **Shift**-click the last row,
then right-click a selected cell in that column and choose **Fill down**. Or choose **Set
value for selection**, type in the cell and press **Enter** to preview the group edit.
You can also choose a **Field** below the table and type the **New value** or pick a footprint. An empty value removes an
optional field and its saved appearance on every unit. Reference and Value require
nonempty text. **Preview** lists the old and new values for the selected rows the filter shows.

Expand **Find and Replace** to replace literal, case-sensitive text in the chosen field
across **all shown rows**, regardless of selection. Choose **Preview replacements in shown rows**
to review each change. Hidden rows are never edited, and changing the filter, selection, field or value drops the
preview. **Apply** commits the previewed edit as one undo step and
**Cancel** discards it. A duplicate reference, a footprint whose pins and pads do not match,
or an edit made elsewhere since the preview is refused with the reason, and nothing changes.
A footprint takes the catalog's default pin mapping, or matching terminal and pad numbers.
The table reads `part.inspect_fields` and edits through `part.set_fields`, the
[part commands](automation/part-commands.md) agents use.

**Analyze → Reports → BOM** opens the [bill of materials](manufacturing/bom-and-placement.md)
table from the schematic, with no board needed: per part or grouped, for Base or an
assembly variant, saved as CSV, TSV, XLSX or HTML, plus the BOM and placement ZIP when the
project has a board. **Variants** next to it edits the assembly variants. The same buttons are
in the PCB Layout Analyze tab.

## Project Browser and sheets

The **Browser** follows the focused pane. In Schematic, expand **Sheets → Main**
to browse symbols and nets. Selecting a net centers one of its wires when available.
In PCB Layout, expand **Boards → Board** to select a footprint, highlight a net
connected to a pad or set the active layer. The **Layers** panel also controls visibility.

Use the workspace picker to switch editors or select an open view in the title bar.
Split schematic headers show the workspace and sheet name, such as **Schematic · Main**.
Each tree remembers which branches you expanded. A live MCP client reads the
folding rows a window's Browser shows in `inspect_editor` as `browser_nodes`, and
expands or folds one with `window.set_browser_node`; see
[editing through live MCP](mcp.md#editing-through-live-mcp). The chevron at the right of the
Browser header folds the panel.
With a Browser row focused, the Left and Right arrow keys fold and unfold it,
and editor shortcuts still work for the active pane. Browsing never changes the
project, and the canvas keeps its full size. **Fit** keeps the drawing clear of
the Browser. The ribbon's **View** tab shows or hides the Browser and Net Inspector,
opens the Parts Catalog, and fits the view. The Net Inspector is also a
collapsible card of tree rows. It has expandable named nets, their
individual pins and a separate unconnected-pin section. Search filters nets or
pins without changing the project. The search field keeps at most 512 bytes of
text. A live MCP client reads each window's search
text in `inspect_editor` as `net_inspector_query` and sets it with
`window.set_net_inspector_query`; see
[editing through live MCP](mcp.md#editing-through-live-mcp). In PCB Layout the
Net Inspector lists the
board's nets alongside Properties. Each eye hides or shows that net's airwires
in the view. See
[hiding one net's airwires](pcb/board-ratsnest.md#hiding-one-nets-airwires). Each ribbon group's caption, such as
**Place ⌄**, opens a menu of the same actions.

The arrow beside a net in the schematic Net Inspector folds its pins, or its
sheets under **Across sheets**. A live MCP client reads the folding rows a
window's card shows in `inspect_editor` as `net_inspector_rows`, and expands or
folds one with `window.set_net_inspector_row`; see
[editing through live MCP](mcp.md#editing-through-live-mcp).

A project supports up to 64 sheets, either at the project root or nested under a parent. Right-click **Sheets** or a sheet row
to create a sheet, or use **Sheets → New sheet**; a sheet row also offers **Rename Sheet…** and **Delete Sheet…**.
The name field opens with a free **Sheet N** suggestion or the current name selected, so typing replaces it.
Deleting a sheet removes its symbols and wires in one undo step. Parts with
symbols on other sheets keep their footprints. When a part loses its last
placed symbol, its footprint is removed immediately if it is outside the
board’s accepted state. Accepted footprints stay until you review and apply
[Update PCB](pcb/single-board-update.md#initializing-accepted-state).
The project always retains at least one sheet. Each pane keeps
its sheet target, camera and selection independently.

New sheets use A4 landscape paper with the Default frame. With nothing selected,
Properties shows the current sheet: its **Paper** group lists **Size** (A4–A0),
**Orientation** and **Frame** (the Default title block or **None** for a plain
border), followed by the sheet and project parameters that fill the title block.
A sheet row's **Paper** and **Frame** submenus in the Browser make the same choices.
Each pick is one undo step and keeps the drawing and the paper's top-left corner in
place.

Use **S** or **Sheets → Subsheet** to place a hierarchical sheet symbol,
then choose a new child or an existing unparented sheet. Double-click inside the
symbol to enter its child; **Alt+Backspace** returns to the parent. The sheet name
sits above the outline; drag either to move it, or select it and drag a corner
handle to resize. Attached wires follow, and each gesture is one undo step. **H** or
**Sheets → Hierarchical label** places a hierarchical label inside a child. Its matching pin
appears on the parent symbol automatically, with the same name and direction;
**W** connects wires to either end. The Browser nests child sheets beneath their
parent. Each child has one parent, and repeated names on different sheets do not
connect them. See [hierarchical sheets](schematic/hierarchical-sheets.md) for editing
and deletion behavior.

## Views and windows

**View → Split** opens another view of the current schematic in that window.
Each pane keeps its camera, grid and edit selection while sharing the project's
commands, undo history and saving. Click a pane or its header to activate it;
the header underline marks that window's focused view. Browser and Net Inspector
stay in place and target that view. The large Parts Catalog captures its opening
view/revision; compact placement captures the current view when the gesture starts.
A stale drag or modal choice cannot edit a different view or newer project state. Selecting a sheet in Browser or
switching workspace changes that pane without adding document tabs.

[![Workspace picker with actions to switch to PCB Layout, open it beside the schematic, or open it in another window.](book/images/workspace-picker.png)](book/images/workspace-picker.png)

On the desktop, **View → New window** opens another editor window laid out like
this one, without moving an existing view: the same panes, split, focused pane
and camera positions, each as an independent view that navigates on its own.
Multiple native windows and splits can coexist, and each detached
window can have its own split. **Detach** moves the active pane to a new window;
when moving the only primary pane, another view remains at the same zoom and
position. **Dock** in a detached window moves its focused pane beside the main
window's focused pane, preserving the other panes and windows. Closing a native
window while another remains dismisses only its views, without a save prompt or
an implicit split elsewhere. Each window uses the same title-bar style and has
its own panels. Every window's operating-system title, which the taskbar and
window switcher show, names its focused document, such as
`Dual LED · transistor flasher › Main — PCBCraft`; Home shows `PCBCraft` alone.

Right-click a pane's header for **Split up** or **Split down** to open another
view above or below that pane. The same menu offers **Open beside**, **Open in
new window**, **Detach view**, **Dock in main window** and **Close view**, as
applicable. These actions target that pane, including its remembered document
navigation. Dividers resize panes, with narrow areas stacking vertically.

On desktop, drag a pane header over a destination pane and choose **Split up** or
**Split down** beneath that pane's header. Between different panes this moves the
existing view and its cached documents, then collapses the old slot. Neighbouring
panes expand into the vacated space; with only two panes, the resulting split can
span the window. Its top, bottom, left and right edges offer the same placement.
Dropping onto the source pane itself, or choosing Split up/down in its context
menu, opens another view there.

The drag list also offers **Split window up** and **Split window down**. These move
the existing pane above or below the window's entire remaining layout, closing
its old slot. The preview is labelled **Split window above/below** and spans the
window. Explicit pane and window splits keep their direction when resized or
restored from a saved layout.

On desktop, dragging a header shades its source pane and displays window
destinations. Drop over the centre of another pane in the same window to move into that slot;
intervening panes shift, so a two-pane layout exchanges its positions. The full
slot highlights **Move pane here**, retaining divider ratios and cached documents.
Release outside the window or over **Open in new window** to detach, retaining
its remembered documents and camera.
Detached panes retain a draggable header with a leading **Dock** button that
returns the pane to the main window in one click. Window destinations remain
available beside the initial header press when the pointer leaves the source
window. Drag onto **Dock in main window** or another window target; its row and destination
split region highlight before release. Direct drops over exposed panes in another
window are also available where the compositor exposes window positions. Moving outside the
client highlights **Open in new window**; the new OS window is created on release.
There is no window preview outside the client. **Esc** cancels. Every target belongs
to the same running instance and project session. Live MCP can address the same destination with `view.dock`, passing the
source `view` and destination `beside` view IDs from `inspect_editor`. An optional
`side` of `top`, `bottom`, `left` or `right` selects an explicit split in the same
window or another one. The window destination list also offers **Above** and
**Below**, including on compositors that do not expose window positions.
`view.open_beside` accepts `side` and an optional destination `beside`, opening
a copy of source `view` inside that pane. `view.dock` adds `scope: "window"` with
`beside` and `side` for a full-window move; its default scope retains ordinary docking. `view.reorder` takes source `view` and destination `target` IDs for in-window movement.
Opening another view copies the source camera and grid without copying its edit
selection. Turning Split off keeps the focused pane; turning it back on restores
the window's remembered split arrangement, seeding restored cameras from the
focused view. Layout and focus changes cancel unfinished gestures.

Selecting symbols or wires highlights their counterparts in every other visible
view in amber; blue remains each view's own edit selection. Highlights follow the
latest selection without taking focus. **View → Preferences → Follow selection**
offers highlight only (the default), all views, other views following primary,
or primary following other views. Following reveals out-of-view items once while
preserving zoom. When you select a PCB footprint, a following schematic pane
can switch to the sheet containing its linked symbol. The pane does not take
focus or select that symbol for editing. An inspected pin or pad highlights its exact
[counterparts](schematic/pin-pad-selection.md#counterparts-in-other-views) in the other views,
and Follow selection or Reveal [moves to them](schematic/pin-pad-selection.md#reveal-and-follow-selection);
the status bar names one that has none. Primary is the original view even if detached, and its
pane keeps the role whichever sheet it shows; closing it transfers that role to the main window's focused view. Delete acts only on the
focused view's own selection, and clearing the source selection clears its
highlights.

Closing any editor window leaves the others open. If the original window closes,
a surviving window takes over project dialogs and the Assistant without moving
its panes or resetting its camera. Closing the last editor window, or choosing
**File → Quit** from any window, uses one **Save / Don’t Save / Cancel** decision
for the project. Canceling or failing a save leaves the project open.

Saved arrangements of the project's panes and windows are available under
**File → Layouts**. Use **New arrangement** to add one; each layout's submenu
offers **Activate**, **Rename…**, **Duplicate…** and **Delete…**. Arrangements restore when a saved project is reopened on the same computer;
they live in user-local app settings and do not change or travel with project
files. Unsaved projects keep arrangements only for the session until their first
successful save. See the [arrangement persistence details](design/board-workspace-plan.md#named-arrangements-and-reopening-a-project).

## PCB layout

The PCB ribbon separates **Layout**, **Draw**, **Analyze**, **Manufacture**,
**Libraries** and **View**. Layout contains footprint placement, Route, clipboard,
Modify and board setup/synchronization. Alignment and distribution are available
in the Modify menu. Draw contains Line and Rectangle, which use the active layer.
Analyze contains checks, measurement, cross-probing, the BOM report and
[Compare](pcb/board-object-diff.md), which shows changes since an earlier copy; Manufacture contains
fabrication outputs and [choosing test points](pcb/test-points.md); Libraries contains library editors and sources; View contains
panels, navigation, Flip view and window layout.

**Active layer**, **Track / line width** and **Via pad / drill** stay visible as
you switch PCB tabs. They sit at the right of a wide ribbon and wrap below the
commands on narrow windows, while each tab's commands scroll independently.
Choose a width or paired via size from its dropdown, or choose **Custom…** to
enter a value in the display units (explicit units such as `20 mil` also work).
**Save as preset** remembers a custom choice in local application settings.
These choices are separate from Board Setup profiles; shareable or project-pinned
routing profiles are not implemented yet.

Left-drag empty canvas or right-drag to select footprints with the same Window/Crossing
box used in the schematic. Only visible footprint geometry contributes to selection;
Shift adds and Ctrl/Command toggles. Escape cancels the box, and Delete removes
the selected footprints in one undo step. Footprint moves, rotation and flips operate on one
placement at a time. With nothing selected, Properties summarizes the board: the Board Outline's overall
**Size** in the display units (or **No outline**), copper layers, footprints, tracks, vias
and, once connections are accepted, the number still **Unrouted**.

With two or more footprints selected, the **Modify** menu aligns them by their physical
bounds (pads, courtyard and fabrication outlines, not silkscreen): **Align to Left**,
**Right**, **Top** or **Bottom**, or **Align to Vertical Center** and **Horizontal Center**
(the middle of the selection). With three or more, **Distribute Horizontally** or
**Vertically** keeps the physical outermost parts fixed and makes the gaps between
them equal to nanometer precision. Overlapping selections are refused if distribution
would move an outermost part or change the selection's span. **Arrange on Circle…** puts
them at even angles around a point ([details](pcb/arrange-on-circle.md)). Each is one
undo step. With exactly two selected, **Swap Parts** exchanges their positions, rotations
and sides in one undo step: each part's origin lands where the other's was. Attached track
ends follow their pads as in a move, so a swap that would join two nets is refused, and so
is one with a locked part. **Copy Layout to Matching Blocks…** finds parts elsewhere on the
board that are connected like the selected ones, and places and routes them the same way.
Select the laid-out parts with their tracks and vias, choose the blocks in the form and press
**Copy Layout**. In each block, the part with the most pads stays in place, so put that part
where you want the block first. Parts that only shared supplies connect, such as
decoupling capacitors, are matched by their place in the schematic; clear the checkbox if the
drawing misleads. The form lists parts without a match, which stay where they are, parts outside the
chosen blocks that driving dimensions move along, and any clearance errors the copy would make. The whole copy is one undo step. See
[Match repeated blocks](pcb/match-repeated-blocks.md#copy-the-layout). With one footprint
selected, Properties edits its **X**, **Y** and
**Rotation** exactly (in the display units and whole degrees) and switches its **Side**
between Top and Bottom; each change is one undo step through the same transform command
as M, R and F, keeping the other values. **F** (or **Layout → Modify → Flip**) moves the hovered or selected
footprint to the other side of the board in one undo step, and F during an M move flips the
part being moved. A bottom-side footprint is mirrored as seen from the top, its surface pads
use the back copper, mask and paste, and its silkscreen, courtyard and fabrication graphics
use the back technical layers; through-hole pads stay on every copper layer. Properties shows
its **Side**, DRC compares courtyards only on the same side, and Outputs adds a bottom
silkscreen file.

Browser builds support panes within one tab; native window actions are desktop
only. The workspace tile can switch to PCB layout, open it beside
the schematic or create a board window directly. Physical SMD placements render rounded rectangular copper pads, body outlines,
courtyards and silkscreen, with component counterpart highlights, grouped Layers
and Properties. Legacy placements retain pad-center markers. The editor
supports up to 64 flat or hierarchical schematic sheets sharing one board. Existing footprints can be moved by left-dragging or by
hovering/selecting one and pressing **M**, then clicking to place it. **R** rotates
90° counterclockwise and **Shift+R** clockwise, including during a move. **Esc**
or a right-click cancels a move; releasing a drag over a panel also cancels it.
The Layout ribbon offers **Move** and **Rotate** for a single selection, and
Properties shows the saved position, rotation and side as editable fields. Moves snap the footprint origin to the
view's grid, independently of grid visibility; each completed move and its
preview rotations form one undo step. Routed tracks come along: each track end on one of
the footprint's pads stays on that pad while the rest of the track stretches, in the
preview and in the same undo step. A flip leaves an end behind when its SMD pad moves to
the other side, and its airwire returns. A move, rotation, flip or alignment that would put
a pad or a carried track onto another net's copper is refused, leaving the board unchanged. A conflicting edit, focus/workspace change
or project reopen cancels the draft. The [starter footprints](libraries/footprint-library.md) include 0402/0603
resistors and capacitors, 0402 LEDs, SOT-23 and a two-pin plated header, pinned
into projects with explicit terminal mappings. New views hide fabrication and
courtyard graphics by default; Layers can show them. **Board setup → Silkscreen**
stages physical text height, stroke width and pad clearance alongside the layer
and stackup settings. Apply commits them in one undoable board change; Cancel
discards the draft. Defaults are 1 mm, 0.15 mm and 0.25 mm respectively; lengths accept mil/mm
input and save with the project. **Assign Footprint…** in a schematic symbol's
context menu, or **Layout → Place → Footprint** in PCB layout, opens package selection
and explicit terminal-to-pad mapping. Assigning pins the package without placing
it. In PCB layout, **Place on board** places an assigned component at unit-aware
X/Y coordinates, as a separate undo step; it then uses the ordinary M/R tools.
Changing an already placed package awaits reviewed board updates. Native-folder
registration, arcs and slots remain planned.

Drag a reference designator or hover over it and press **M**, then click to
place it. The reference position is stored on that footprint and follows its
rotation and side. The board view and silkscreen export use the moved position.
Clicking the lettering selects the text, highlights its owning footprint and
shows remaining airwires and text Properties. A dashed leader connects selected
or moving lettering to its footprint even when the board is fully routed. Pad,
silkscreen and reference highlights lighten their existing layer colors. **R** rotates the selected text;
**Delete** hides it. Local printed words, font, paired height/stroke, rotation,
alignment, visibility and offsets are undoable placement edits. Clear **Use
component reference** to enter literal printed words; **Rename…** explicitly
renames the shared component in the schematic and outputs. **Reset silkscreen**
removes local appearance and position overrides. A footprint body's **Edit
silkscreen text** button opens these controls even when its text is hidden.
To author the default for future placements, edit the definition's reference
offset in the Footprint Editor. **Layout → Modify → Tidy Reference Text** moves
the selected footprints' default references that cover pads, open vias, other
references or the board edge to the first clear side of the footprint, in one undo step;
see [Tidy reference text](pcb/tidy-reference-text.md). With two or more footprints
selected, **Properties** offers their shared reference text settings (visibility,
font, height, stroke width, rotation and alignment) with **Mixed** values and
per-setting **Reset**; see
[Edit the reference text of several footprints](pcb/bulk-reference-text.md).

**Layout → Board → Setup** and **Layers → Board setup…** share a revision-bound
Craft settings form, including on a board with no saved stackup. The first opening
shows a complete editable two-layer 1.6 mm FR-4/1 oz draft; nothing changes until Apply.
Existing setups retain their own dimensions and materials. Board editor layers provides names and optional membership;
Physical stackup provides every even copper count from 2 through 64, finished
thicknesses/tolerances, a laminate total and cross-section, locked-gap fitting,
and core/prepreg construction. Materials offers generic family presets and custom definitions, with sourced Tg/Dk/Df
specifications and explicit pinned revisions behind technical details. The laminate
preview uses copper and dielectric appearances independently of canvas layer colors.
Profiles imports/exports a self-contained `.pcsetup.json` snapshot of stackup,
materials and silkscreen; imported settings remain staged until Apply. Empty values stay unknown and typed units override
the display unit. Apply is one undoable transaction; Cancel and invalid/stale drafts
leave the board unchanged. Existing material pins cannot be rewritten; create a
new revision and explicitly choose it in construction. Populated copper changes
retain physical surface identities and resolve existing front/all-copper bindings;
occupied drawings and authored stratum data are protected against removal.

Left-click footprints to select them, then press **Delete** to remove only their
board placements. **Layout → Modify menu → Delete** provides the same action. Components, schematic wiring and physical
package assignments are retained for re-placement, and undo restores the original
placements. Active drawing tools and movement previews keep keyboard ownership.

The **Layers** panel groups board setup and layer actions above the visibility
checkboxes. In narrow panes the controls stack in one column. If the panel is
short, scroll up in the layer list to reach the checkboxes.

**Layers → Net names** shows readable pad, via and track names when they fit the
copper. Each view keeps its own overlay choice; document history is unchanged.
Accepted PCB names wait for reviewed Update PCB when the schematic has changed.

The Layout ribbon's **Active layer** selector and status bar identify the drawing
layer. Click a row in Layers to activate it, with an arrow and color swatch
beside its name. The eye at the right toggles visibility independently: a pupil
means visible, a slash means hidden, and its outline is always shown. Hiding
**Top** or **Bottom** copper offers, under its row, to hide the other visible
layers of that side (silkscreen, mask, paste, fabrication, courtyard); Board
Outline and user layers are never included. Showing the copper again offers to
restore only the layers that offer hid and that are still hidden; **Keep as is**
leaves every layer unchanged. Hidden
active layers carry a **(hidden)** suffix. **Show all**
and **Isolate active** change only visibility in the focused view, leaving saved
board data and document undo unchanged. Active-layer copper is drawn above copper on
other layers, so a pad on the far side cannot cover a track you are routing.
**Dim inactive layers** fades fills, tracks and single-layer pads that are not on the
active layer. They stay visible and selectable, and vias and through-hole pads, which
reach the active layer, keep full strength. Each view keeps its own choice; silkscreen,
mask and other technical layers are not dimmed. **View presets** switches to a built-in or
saved set of layers, overlays, selection filters and active layer in one click; see
[View presets](pcb/view-presets.md). Click a layer color swatch to open the
themed color form. Choose a color or enter **#RRGGBB**,
then **Apply color**; **Cancel** discards the draft, and **Reset to default** removes
that layer's override. Colors are local settings shared by every view of this
board, including copper, Board Outline, silkscreen, mask and other technical layers. They survive
renames without changing layer ownership or entering project files and undo.
The ribbon's selected layer and every dropdown row include the same effective
color patch. **+** and **−** cycle through the picker order, wrapping through
technical and hidden layers without changing visibility. **PgUp** selects front
copper and **PgDn** selects back copper when that side exists. Text fields,
menus and dialogs keep their normal keys; switching layers cancels an unfinished
Board Outline gesture or route, except that PgUp and PgDn during a route place a via and
keep routing on that side. The keys are also listed in Keyboard Shortcuts.

Use **Draw → Line** or **Rectangle** on the active, visible layer. Line accepts
successive vertices, closes when you click the first vertex, and finishes an
open path with Enter. Rectangle uses two opposite corners. Both use the grid
and nearby graphic vertices, with the current Track / line width as the physical
stroke. Esc cancels unfinished geometry before exiting the tool.

**Draw → Circle** takes a center and a point on the rim. **Arc** takes a center, a
start and an end direction, and keeps the shorter sweep. Both work on **Board
Outline** and on every other visible layer except copper, with the same grid,
line width and Esc behavior. Drag the rim of a circle or single arc to resize it,
drag its center handle to move it, or click its diameter or radius to type an
exact value.

On copper, lines and rectangles create conductive linework: a rectangle outline becomes
four connected segments. It participates in connectivity, short checks, DRC and
fabrication and uses the ordinary copper selection/editing tools. Filled copper
zones use **Layout → Place → Zone** to draw
[editable zone outlines](pcb/copper-zone-outlines.md). **Pour copper** and **Remove
pours** are in the **Board** group on the same ribbon. Non-copper paths share
the [zone outline editing gestures](pcb/copper-zone-outlines.md#drawing-and-editing).
Drag an edge of a closed path to resize that side, or press M to move the whole
path. Silkscreen, mask and paste artwork reaches its matching
fabrication surface. Mechanical, fabrication, courtyard and user-layer graphics
remain documentation in the native board.

Select **Board Outline** when drawing the physical boundary. Its centerline
continues to define the board edge; a closed boundary is required for fabrication.
Board drawings support exact circular-arc edges, such as rounded corners or
two-arc circular cut-outs. Draw them with **Circle**, **Arc** or **Corners →
Round**, or author them through MCP or command calls. DRC measures
edge clearance against the circular arcs, not their chords. For containment it
uses the same sweeps and closes quantized joins with a radial step of at most
1 nm; points on a curved contour's boundary are outside its fill. The 2D canvas
displays and picks arcs along their curves, in circles, single arcs and longer
paths. Moving a curved drawing translates its arc centers.
The 3D viewer samples curved board outlines for the substrate and clips mask
and silkscreen to the same profile. A circle inside a larger outline leaves
a through cutout. If a footprint contributes any outline path, even a closed
cutout, all open and closed Board Outline drawings must be straight. Exact STEP substrate
generation refuses curved board outlines. Fabrication export plots closed
outlines, cut-outs, mask, paste, adhesive and silkscreen curves as native
Gerber arcs (`G02`/`G03` with `G75*`). Export omits documentation layers.
Without footprint outline paths, it also omits open Board Outline paths.
With an open footprint outline segment, all open outline paths must join
into closed loops. Gerber plots those loops, but export fails if even an
unrelated outline path has an unmatched endpoint.
Manufacturing ZIP review displays arcs as short strokes.
Copper zones fill boards with a curved closed **Board Outline** and curved cut-outs:
arcs are followed within 1 µm and the board-edge clearance is kept from the true curve.
Curved artwork on other layers does not affect pouring.
A closed Board Outline drawn inside another is a cut-out, a hole through the board,
and one drawn inside a cut-out is board again: closed outlines whose boundaries cross,
touch or share an edge (such as an L-shaped board drawn as two overlapping rectangles or
an outline drawn twice) form one union component, while disjoint outlines remain separate
components, and a point is on the board when it lies inside an odd number of components.
When closed outlines meet, DRC reports an `ambiguous_outline` finding naming those
drawings so the ambiguity is visible, while disjoint cut-outs elsewhere on the board
remain cut-outs.
To make an outline from existing graphics, select graphics on a non-copper
layer other than Board Outline, such as Mechanical. Leave existing Board
Outline graphics out of the selection. Choose **Layout → Modify → Set Board
Outline from Selection**. Check the proposed loop and cut-out counts and
whether the existing outline will be replaced. The replacement stays on the
layer of the existing closed outline so Gerber recipes still select it. If
closed contours span several layers, the editor refuses the replacement.
**Cancel** leaves the board untouched.
**Confirm** copies the geometry, including circular arcs, in one undo step
and keeps the original graphics. Ends must join exactly, and the
selection must form one simple outer boundary with any cut-outs fully inside
it and clear of each other. Arcs whose endpoints differ slightly in radius
must run in a consistent direction around each loop: reversing one would
change its radius. Footprint-owned cut-outs must still lie inside the new
outline, and footprints with outline paths cannot yet be combined with a curved
outline. If it cannot form a valid outline, the status bar explains why and the
old outline stays in place.

Board Outline is also available without a copper setup. Fit and layer visibility
include these graphics, while DRC reports a missing closed outline and copper
outside it, inside a cut-out or too close to an edge. Routing and teardrops treat a
cut-out edge like the outer board edge. To edit a closed outer contour
or cutout, choose **Draw → Corners → Round** or **Chamfer**. You can also
right-click a corner to edit just that join. In the dialog, **Fillet** fits a
tangent arc of the entered radius between two straight edges. **Chamfer** cuts
back both edges by the entered distance. Preview the selected corners before applying them in
one undo step. Leave some straight length between adjacent edits.

Click a rounded corner and edit its radius on the canvas to move both tangent
points along the adjoining edges. The board stores the resulting arc. Curved
outlines fill copper zones and export as Gerber arcs, but currently prevent
generating a whole-board zone.

To route copper, select a copper layer such as **Top** and press **X** or use
**Layout → Route → Track**. Set **Track / line width** in the persistent controls in the display units
(0.25 mm by default). The crosshair follows the pointer, while a dot marks where a
click will land in free space or a ring marks a nearby copper connection. Free
points snap when the grid point is close to the cursor. Hold **Ctrl** to bypass
the grid while pads, track ends and vias still snap to their exact positions; with
**Snap to grid** off in the Grid menu, free points are exact without Ctrl.
Click to start a route or fix the current target. A route started on a pad with no copper
on the active layer starts on the pad's only visible copper layer and makes that layer
active; when the pad has copper on several other layers, the start is refused and the
notice names the active layer. The preview uses clearance-aware
45° walkaround around fixed copper, with a wider release radius for magnetic contacts.
Clicked targets wait for full-path validation; blocked or incomplete searches fix no
new vertex. When the preview shows multiple sections, **Shift+Left Click**, or click
**Place next section** in the status bar (or the routing context menu) to place only
the first previewed section and keep routing from its end; hold **Ctrl+Shift+Click**
to bypass the routing grid while placing only the first section.
While **Shift** is held (or while hovering **Place next section**), sections after the
first—along with their clearance bands and any trailing previewed via—dim to ~32%
opacity so you can see immediately what will and will not be placed; keeping **Shift**
held after clicking immediately highlights the new first section and keeps the
remaining tail dimmed. With one previewed section it matches a click, and a normal
left-click without **Shift** still places all previewed sections. Because route
previews stay on the active copper layer and vias are added only on **V** / **PgUp** /
**PgDn**, **Place next section** never places a via or layer change after the first
section. Use **/**
to flip whether the diagonal comes first. **Ctrl+/** switches between 45° and 90° corners for the
sections that follow, also within a route; at 90°, **/** flips whether the vertical leg comes
first. The routing menu has the same switch as **90° corners**, and **Router Settings** as **Track
corners**. Click a copper connection, double-click
or press **Enter** to finish at the last clicked vertex.

Near the horizontal or vertical line through the centre of the nearest visible pad the route can end
on, the pointer moves onto that line and the line is shown dashed, so the last run enters the pad straight.
Near a pad turned at an angle, such as on a part placed at 45°, the lines along and across that pad
work the same way, and so do those of the turned pad a route started on until its first point is placed.
Where a line of each crosses near the pointer, the pointer moves to the crossing.
This works for a route started on a pad. Hold **Ctrl**, or turn **Snap to grid**
off, to place a point freely.

When the next leg would end with a sideways step shorter than the track width, for example a
point clicked or a pad centre a little off the run, the last corner slides along its own leg so
the run goes straight (or at exactly 45°) into the point instead. Vertices on that run move with
the corner, and the earlier legs keep their directions. The preview shows the moved corner, and a
click places what the preview shows. A corner with a via, a corner placed on a same-net contact,
a corner whose leg would reverse and the route's start never move.

**Corner radius** in the ribbon rounds the corners of the route; 0 keeps them sharp. While routing,
**.** and **,** make it larger and smaller, and so does the wheel over the canvas with
**Alt** held. Every corner of
the route gets the radius, also those already placed. A corner without room or clearance for it gets
the largest radius that fits, or stays sharp. On boards with teardrops, set the radius to zero before routing bends
([how it is chosen](pcb/route-planning.md#rounded-corners)).

The route preview uses a lighter shade of each segment's copper layer color. A
halo shows the default copper clearance (0.2 mm) around the draft tracks and vias.
Press **V** while routing to drop a through via at the pointer and continue on the
other side: front copper leads to back, any other layer to front, and the view's
active layer follows once the proposed path and via validate. While routing, **PgUp** and **PgDn** switch to front or back
copper, adding a via only when the layer changes. Hold **Ctrl** with either page
key to place the via off-grid in free space. The **Via pad / drill** field beside the
width field sets the pad diameter and drill (0.6 mm and 0.3 mm by default).
**Backspace** removes the last via, returning to the previous layer, or else the
last vertex. Right-click a point on the board and choose **Finish track** to
validate and finish the route at that target. The menu also offers Place next
section (**Shift+Click**), Remove last vertex, Place through via, Flip track posture, 90° corners, the two corner radius steps, and Cancel. **Esc** or **Cancel**
drops the unfinished route, and a second **Esc** exits the tool. The whole route
is one Undo step. When copper
joins two terminals of a net, their airwire disappears. A route that would connect
pads on two different nets is refused with a message, leaving the board unchanged.
**Analyze → Checks → DRC** starts a read-only snapshot check and opens a DRC card
listing its findings 1,000 at a time. It reports a short when one copper island joins pads from
different intended nets, copper of different nets closer than the clearance
(0.2 mm), tracks narrower than 0.15 mm, via annular rings under 0.1 mm, each unrouted
connection, a missing closed Board Outline, copper outside the outline or inside a
cut-out (the finding also names the cut-out drawing, and the same applies to non-plated
holes), copper within 0.3 mm of any
edge, and overlapping footprint courtyards. When Board defaults set the optional
[drill-spacing rules](pcb/board-rules.md#drill-spacing), it also reports holes too close
to each other or to copper of another net. With the optional
[minimum solder mask sliver](pcb/board-rules.md#solder-mask-sliver) set, it reports
neighbouring mask openings on one side that leave too narrow a strip of mask between
them. With [parallel run limits](pcb/board-rules.md#parallel-runs), it reports nets that run side
by side, closer than a gap, for too long. With [decoupling ties](pcb/decoupling.md), it reports
capacitors too far from the supply pins they serve. Courtyards on the same side are
compared by their actual rectangle and closed-polyline shapes after rotation and flip,
so empty space between separate courtyard elements or inside a concave outline is free.
Courtyards that only touch at an edge or corner pass; overlap and containment are
reported. Circles, arcs, open lines and self-intersecting outlines are still compared by
their bounds, and those findings say they are conservative. Short checks include direct pad
contact and via-mediated connections, even with a zero clearance rule. A board with
reviewed connectivity uses its accepted terminal membership; pending schematic edits
do not change that intent until accepted. Clearance remains a separate check, so
direct pad contact can produce both a short and a clearance finding. Click a finding
to select its objects in the view that owns the card and frame them with the Zoom to
selection margin and zoom limit. Pads select their footprints. A finding without
bounded objects, such as a missing outline, centers its marker instead. Split and
detached views of the same board keep their cameras; schematic views still reveal the
linked parts. Selection uses the ordinary path, so Properties follows it; it keeps only
the objects the view's selection filters allow, while framing covers them all. It never
changes the project, its revision or Undo history. **Waive…** below a focused finding
[accepts it with a reason](pcb/waivers.md), so it no longer counts. Each row is a live target named
`board_drc:{view}:finding:{index}`, where `index` is the finding's position in the
whole report, counted from 0, so the same name means the same finding on every page. The
card identifies the checked revision and the status bar summarizes its findings.
An edit removes the report, its navigation targets and its canvas markers. Choose
**Run again** to check the new revision.
The card shows stage progress and **Cancel check** while work is pending. Pan and
zoom remain usable. **Esc** cancels unfinished work when the canvas owns keyboard
input; closing the card or leaving its view also cancels it. **Run again** keeps
only the latest queued request. An edit, rule change or
project reopening discards obsolete completions. Desktop checks run on bounded workers; the browser advances the
same engine checker in cooperative batches. Live MCP `pcb.check_design` waits for
its report without blocking editor input, and fails if its source changes or its
request expires. A headless command still returns its report directly. The card
lists 1,000 findings at a time; `counts` and `total` cover every matching finding.

Type an exact **Net** name (including case and any sheet qualifier). Expand **Finding
filters** to choose **Severity** and one or more entries under **Kind**. Use **Add net** for
additional names. **Apply filters** starts on page one. **Clear filters** restores
all findings. Warnings indicate incomplete checks, such as a missing board outline;
other violations are errors. The overall counts and board status include both,
even when no findings match. **Details** shows the checked revision, rule values and
overall breakdown. Collapse **Finding filters** to give the list more room.

Active findings start expanded in groups by kind. Each heading shows the severity
and matching count across pages. A split group repeats its heading on each page,
for example **Clearance · Error · 3 on this page of 8 matches**. Click the heading
or tab to it and press **Enter** or **Space** to fold or unfold that kind. **Collapse
all** and **Expand all** affect every matching kind, even on other pages. Folding
hides rows without changing the selection, markers, totals or separate waiver lists.
This board view remembers folds across filters, paging and reruns; they aren't
saved with the project.

By default DRC opens on the right, or below the board in a narrow workspace.
Drag the divider to resize it. Use **DRC position** to dock on either side or float
the card instead. Collapse and expand the card to reclaim space without resetting
the filters, selected row or list scroll position.

**Next** (**F3**) and **Previous** (**Shift+F3**) select and frame matches just like
a click. In a browser use **F8** and **Shift+F8**. Change **Next finding** and
**Previous finding** under Board in the shortcut settings. The position counts
across pages, wrapping from the last match to the first and vice versa. Stepping
includes folded findings. Stepping and restoring a selection on rerun open the
target group and scroll to the row. You can fold it again without losing your place.

When there are more, a row above the list shows the listed range and the total, such
as "1001–2000 of 2500 findings", with **Previous page** and **Next page** (live
targets `board_drc:{view}:page:previous` and `:next`). The buttons are disabled at
the first and last page respectively and while a check runs. A
page runs the same read-only check again for the current board and lists the requested
part of the same finding order, continuing after the last finding of the page before it,
so the totals stay the same and late pages need no more memory than early ones; an
out-of-date result does not page. **Run again** keeps the filters and looks for the
selected finding by type, objects and location, starting on the first page. If it
has gone, review continues at a remaining match when there is one. The rows and page buttons take keyboard focus with **Tab** and activate with
**Enter** or **Space**, and the paging row wraps in a narrow pane. `pcb.check_design`
reads the same pages with `limit` and either `offset` or the `after` cursor (see
[Headless MCP](automation/headless-mcp.md)).
These rule values are fixed defaults until net classes and board rules arrive (#77);
zones, hole spacing, silkscreen and solder mask are not checked, so a clean result is
not a manufacturing sign-off.

Open **Output Setup** from PCB Layout's **Layout → Board** or **Manufacture →
Fabrication** group, or from **Manufacturing → Review → Package**. Choose the
Gerber layers, whether to include Excellon drill files, whether to add the
[bare-board test netlist](manufacturing/test-netlist.md) or Gerber X3 assembly
layers, the output name and the coordinate origin. The ZIP filename updates as you type. The same portable
name prefixes the Gerber and drill files inside the archive. Select a saved recipe to reuse its settings. **Save
recipe** updates the project in one Undo step, and **Generate ZIP** uses the
current choices without editing the project. The default selection includes
copper, mask, paste, silkscreen, Board Outline and drill, without the test netlist or assembly layers. Circular non-plated
holes go in a separate `-NPTH.drl` when drill is selected. See
[fabrication drill files](manufacturing/drill-files.md#fabrication-drill-files).
Coordinates are in millimeters with Y up, as seen from the top,
measured from the chosen origin. The default follows the board's placement origin,
which is board zero unless an origin has been set
with `pcb.set_placement_origin` (see [MCP](automation/board-commands.md#placement-origin)). Gerber coordinates
and Excellon coordinates are both exact nanometres, so drill hits stay aligned with the
Gerber layers wherever the origin is. Mask openings use
pads on the corresponding outer copper layer; paste includes only surface-mount pads,
not through-hole pads. Neither adds process expansion. Vias receive no automatic mask
opening, but authored mask artwork can open them. The shape approximations below also
apply to these openings. Generation needs a board setup and a resolvable origin. Including Board Outline
requires at least one closed loop. Each closed contour, including a cutout,
gets its own loop in the profile file. Only closed contours are plotted.
Footprint outline paths require straight Board Outline drawings, and an open
footprint segment requires all open outline paths to form closed loops.
Repeated generation from the same captured inputs and exporter build produces
the same archive. The stem determines filenames, and exporter
versions appear in the Gerber header. Saving can be cancelled, busy or fail at the
destination; generation alone is not a successful save. On desktop,
**Open in Manufacturing after an output run** is on by default and opens or
focuses the Manufacturing workspace with the saved ZIP once saving completes.
Automatic review waits for pending design rules and reference copper checks to
finish or be canceled. It also waits while you edit a Pair width or gap, even
before picking the first pad, or type a new length or zone value in PCB
Properties. Press Enter to apply the value before review opens. If you switch
projects while the ZIP is loading, the previous project's automatic read won't
replace the displayed package or report an error. Clear the option to show only
the save notice. This per-user preference is saved with
your app settings, is never stored in the project, output recipes or archive,
and does not change the exported ZIP. Run DRC first: outputs do not
check the design. **Generate fabrication drawing** in the same form saves a PDF with the
outline, the [drill table and the stackup](manufacturing/fabrication-drawing.md) for the
fabricator. **Generate assembly drawing** saves the board's
[assembly drawing](manufacturing/assembly-drawings.md#in-the-editor) PDF, with notes from the
chosen User layer. **Export DXF** beside Output Setup saves chosen layers and the
holes as a [DXF drawing](manufacturing/dxf-export.md) for mechanical CAD.

Choose **Manufacturing** from the workspace picker, or from **Manufacture →
Fabrication** in PCB Layout. **Gerber Viewer** under **Quick tools** on Home opens
the same review with no project. In Manufacturing, **Open ZIP** opens a PCBcraft
fabrication archive and verifies each member against the sizes and SHA-256
hashes in its manifest. On desktop, the **Generate ZIP** save dialog and
**Open ZIP** start in the saved project’s folder, or beside its `.pc` archive.
**Last export** reopens the most recently saved fabrication ZIP from this
project opening. Toggle layers to compare the plotted copper, mask openings,
paste, silkscreen, outline and drill hits. Drill layers list tool diameters
and hit counts. Preflight checks the included files and reports empty outlines
and open ends. Packages generated with the default export command are also
checked for required copper, outline and plated drill files. Select an open
outline finding to center on an endpoint. **Check connectivity** compares the package's copper with
the schematic nets and lists opens, shorts and missing pads; select one to center on its
first pad, when that pad has plotted copper marks. The check needs the desktop app; in the
browser the command is disabled. See [connectivity checking](manufacturing/fabrication-mcp.md#check-connectivity-against-the-schematic).

The review uses the exported coordinates and checks that frame identifiers agree
when present. The workspace is read-only. Its bottom status bar names the project
and shows errors and notices, as in Schematic and PCB Layout. The manifest records
the generator version and file hashes. It cannot identify the source board
revision or tell whether it matches a board currently open in the editor. The
viewer supports PCBcraft’s bare-board exports, including round drill hits and
[native circular tracks](pcb/circular-copper-records.md#gerber-export), within
its 64 MiB ZIP limit and shared 1,000,000-mark display budget (each circular
track is flattened into display chords, so a bare-board archive that succeeds
at export can still exceed the review budget). Use PCB Layout’s DRC to check
design rules.

Gerber X2 `.AperFunction` distinguishes copper-defined surface-mount pad flashes,
through-hole pad flashes, via pads and tracks, even when their apertures have the
same shape and size. Pad regions carry a descriptive aperture attribute but are
not pad flashes. Copper obrounds emitted as strokes are not tagged as pads. Mask,
paste and silkscreen artwork use `Material`. The closed loops in the outline file
use the `Profile` aperture function.

On copper, X2 `.N` identifies the intended net of pads, tracks and vias. Component pads
carry `.C` (reference designator) and, on outer copper, `.P` (reference and physical pin
number). A footprint land explicitly unmapped to a pin has an empty pin number.
A short between intended nets or an unresolved via assignment leaves the affected
tracks and vias without `.N`; individually assigned pads keep their intended net.
On boards with [circular tracks](pcb/circular-copper-records.md#gerber-export),
fabrication omits routed `.N` on every track, via and arc across the board (writing
neither an intended net nor an empty `.N`), while pads keep `.N`, `.C` and outer-layer
`.P`, and poured copper zones keep `.N`.
Pads, tracks and vias use the same Gerber name for a given intended net. Distinct
nets with the same display name get distinct Gerber names. Separate unwired
terminals that each join several pads get distinct names even before the board
has an accepted update baseline. Except where `.N` is omitted above, copper with no net
has an empty `.N`.
To avoid the reserved `N/C` marker, net names
that equal `N/C` or begin with `N/C:` gain one `N/C:` prefix in Gerber only.
These attributes change neither the plotted geometry nor the saved board. They describe
intent, not verification of connectivity. Layer exports include the actual net and pin
names; review what you are sharing before sending files to a fabricator.

In Output Setup, select **Replace Gerber net names** for a one-off ZIP from the
displayed configuration, or call `pcb.export_fabrication` with `neutral_net_names: true`.
The option defaults to off and is not saved in recipes. **Publish as folder…**
is disabled while it is selected because folders use saved recipes. The manifest records
`neutral_net_names: true` without the mapping. A separate IPC-D-356A test netlist
still uses design names, and Output Setup warns when both options are checked. Each distinct net name on the
board's copper is then written as `N1`, `N2`, ... in ascending order of the
design names, compared by Unicode code point, so the same board always gives the
same neutral names. Only the `.N` values change: empty `.N` stays empty, copper
without `.N` stays without it, and geometry, aperture functions, `.C` and `.P` are
identical to the design export. Reference designators and pin numbers are still
included.

For pads exported on a layer, round pads use standard circular (`C`) flashes.
Rectangular (`R`) and obround (`O`) flashes require library-pad and placement rotations
to each be multiples of 90° and the resolved corners to form a nondegenerate axis-aligned
rectangle. Sizes follow the final X/Y axes, not either rotation in isolation. Rectangles
also require their resolved midpoint to equal the integer pad center; odd-sized or
otherwise uncentered rectangles retain their resolved polygon regions. Obrounds require
width and height to have the same parity, so their capsule endpoints are integral and
match the engine land contour. Mixed-parity or other rotated obrounds retain the existing
approximate round-ended stroke (a C flash when both resolved sides are equal). Other
rectangles remain regions, including net-cardinal poses reached through non-cardinal
intermediate rotations. Very small collapsed rectangular pads can emit a retraced path
with zero area. Rounded rectangles flash a Gerber aperture macro with circular
corners when the inner shape is a convex quadrilateral, a line or a point and the
emitted radius is within 1 nm of the authored radius. The diameter is rounded to
the nearest nanometre after projection. The macro uses the placed pad's geometry,
including rotation and side. Export stops without a file set if a convex macro
core is not covered by its edge strips under Gerber coordinate and size
tolerances and its outline could cross under coordinate perturbation.
Rounded pads that do not qualify for the macro retain resolved polygon regions.
This changes only generated pad artwork, not saved pad geometry, track or Board
Outline output.

Copper filenames receive numeric suffixes when sanitized names collide with
another output, including names that differ only in case. Fixed mask, paste,
silkscreen and outline filenames retain their names. On Unix, replacement saves
preserve the existing file's permission bits and new archives follow the process
umask. The archive is flushed before replacement and its directory is flushed
afterward on Unix. If that last flush fails, the error states that the complete
archive was published but its directory sync failed.

The ZIP contains `manifest.json` alongside the Gerber and drill members. Its
`generator_version` and ordered `files` list describe the same capture. Each
record contains the member `name`, `size_bytes` and lowercase hexadecimal
`sha256` of its uncompressed UTF-8 bytes, including line endings. To check a
member, compare its extracted byte length and SHA-256 with that record. The
manifest lists neither itself nor the outer ZIP and does not depend on the save
name. It checks file integrity, not source identity, configuration or DRC/ERC
freshness, and cannot authorize a synchronized release.

Desktop re-export can replace the same ZIP without moving any old companion
file. Cancelling the save dialog writes nothing. One editor limits its own
active export requests, not other writers to the destination. The browser
requests one ZIP download and cannot confirm completion or cancellation; check
your browser for the saved ZIP.

To trace a whole net across schematic and PCB panes, press **Backtick** over a
schematic wire or a visible PCB pad, track or via. In the schematic's **Net Inspector**,
click the net name to highlight it. The schematic highlights its wires, labels and
pins, while visible pads, routed copper, zone outlines and pours on the PCB brighten in their layer colors.
With **Follow selection** enabled, the receiving pane brings an off-screen
net into view in the chosen direction. Zoom, keyboard focus and edit selection
stay with their panes. **Highlight only** leaves both cameras in place.

To select rather than just highlight, right-click a pad, track, arc, via or zone
edge in PCB Layout and choose **Select Connected Copper**. Like **U**, this follows
one physically connected copper island—including copper joined through ready zone
pours—so disconnected runs on the same net stay unselected until connected. If a
zone's fill is split into multiple disconnected islands, **Select Connected Copper**
on its edge refuses without changing the selection; pick a pad or route on one island,
or highlight the net and choose **Select Whole Net**. With a net highlighted,
right-click empty canvas and choose **Select Whole Net** to select every pad, routed run
and zone (including unfilled zones) on that net. Either action replaces the pane's
selection across visible layers and inspects reached pads without selecting their entire
footprints. An isolated pad selects just that pad. Selection alone never edits the board.
Enable **Pads** and show the pads' copper layers when the selection includes pads. If a
target is hidden or filtered, or the selection has more than 256 pads, the previous
selection stays in place. For larger sets, use `pcb.resolve_connectivity` to list the
full set. Check selected zones before deleting.

To see where the route changes layers, open the
[3D Net Inspector](pcb/board-3d-view.md#net-inspector-and-opacity).
It highlights the same net in gold and lets you adjust the opacity of
individual layers. The **Components** control adjusts all models together.

If a schematic wiring change leaves the board with a different accepted connection,
the source stays highlighted and the status bar indicates that the counterpart is
pending **Update PCB**. Press **Escape** in an idle pane or **Backtick** over
empty canvas to clear the probe. An edit, Undo or Redo also clears it so a probe always belongs to the current revision.
Starting a route temporarily emphasizes its contact's net or copper island. The net
probe returns when the route draft ends.

To route both tracks of a saved differential pair together, choose **Layout → Route → Pair**
or press **6**. Click a pad of the pair, click centerline vertices, and click a pad of the pair
at the far end to finish there, or press **Enter**, **End** or double-click to finish at the last
vertex. **Pair width**, **Pair gap** and **Corner radius** sit in the ribbon while the tool is
armed. A radius of at least half the track width bends both tracks about one centre if it fits. If a bend is too tight, reduce the radius or lengthen the legs. A radius of 0
keeps the corners sharp. **.** and **,**, or the wheel over the canvas with **Alt** held, change the radius while
you route. **O** shifts the route sideways without changing its direction, and back. The preview is
the command's dry run, and a refusal is explained in the status bar; see
[Interactive pair routing](pcb/route-planning.md#interactive-pair-routing).

**Analyze → Measure** (**Ctrl+Shift+M**) is a ruler that never edits the board.
Click a start point, then an end point; both snap to a nearby pad center, track end or
via, otherwise to the grid. The ruler shows the length and its horizontal and vertical
parts (Y up) in the display units, follows the pointer until the second click, and a
third click starts again. Esc clears the ruler, a second Esc or right-click leaves the
tool. Measurements are not saved.

**View → Navigate → Flip view** shows the board from below in this view: model X runs
right to left around the centered point, at the same zoom, and the status bar says
**Bottom view**. Selection, routing and moves work as usual, mapped through the mirror;
the board, its layers and its files are unchanged, and the button toggles back. Fit
includes tracks and vias. Rotation follows the screen: **R** and the Rotate button
turn counterclockwise, and **Shift+R** turns clockwise, whether the view is flipped
or not. This also applies to move, footprint placement and PCB paste previews.

To stitch layers or start a route from a via, choose **Layout → Place → Via** or press
**Ctrl+Shift+X** (macOS: **Command+Shift+X**). Each click places one through via with the current pad and drill,
snapping to a nearby pad center or track end on any copper layer, otherwise to the grid;
the tool stays armed until Esc or right-click, and each via is its own undo step. A via
that would join pads on two different nets is refused, as is a second via on the same
spot. The tool needs a board setup with at least two copper layers.

Without a tool, click a track or via to select it (Shift adds, Ctrl or ⌘ toggles) and
press Delete to remove it; deleting a via keeps its tracks. Selected copper brightens
in its layer color, like footprint pads, without adding an outline or changing its
displayed width. A selection box also picks
tracks and vias, with the same Window/Crossing rules as footprints. **U** selects every
track and via joined by copper to the one under the pointer, or to the current copper
selection. With copper selected and no footprint selected, **M** (or **Layout → Modify → Move**)
moves the selection
with the pointer until the next click, and dragging a track or via moves it directly;
both snap to the grid, Esc or right-click cancels, and each completed move is one undo
step. When an unselected track ends exactly at a moved via's centre, the move keeps it
attached, as the arrow keys do: that end, and the ends of unselected tracks joined to moved
tracks, follow, and a move that would detach a direct pad, track or via contact or join two
nets is refused, leaving the board unchanged. Connections made only through zone fills are
not checked, and DRC may not report every one that is lost, such as an unassigned via and
its track moved off a zone; refill and inspect them after moving copper. A selected track whose end meets the middle of an
unselected track keeps that end there and pivots, unless an end of the unselected track also
touches the selected one; then that end follows instead. Otherwise the move is rigid, and a track touching a via off-centre stays
where it is. Properties shows the selected tracks and vias, with editable **Width**, **Via
pad** and **Via drill** fields in the display units; a value applies to every selected
item when you release a drag or press Enter. Copper Properties stays read-only while
an accepted edit prepares, then becomes editable against its published values. A move or resize whose copper would reach
another net's pad is refused, leaving the board unchanged. The **Lock** choice in copper Properties locks or unlocks the selected tracks
and vias together; it shows **Mixed** when their states differ. Locked objects
remain selectable, with size fields read-only. Moving, resizing, reshaping,
segment-dragging or deleting protected copper is refused for the whole edit,
including changes carried by a footprint move or alignment. Unlock it first.
Copy/duplicate/paste retain locks on the new objects; Cut refuses protected
objects. Undo/redo and native saves preserve lock state.

To change every via of one size or every track of one width, right-click one and choose
**Select matching…**; see [Select objects that match](pcb/select-matching.md).

Repeated edits can leave a straight run split into several segments, or one
segment stacked on another. Select the segments and choose **Layout → Modify →
Merge Tracks**, or use the `pcb.merge_tracks` command through live commands or
MCP; both join the selected segments that lie on one line with the same layer and
width into one segment per run, in one undo step. Two segments join only at an
end where no other track ends and no via or pad touches, so junctions and
connections stay where they are; locked segments are left alone.

When parts have moved, a route can keep corners and detours it no longer needs.
Select its tracks (**U** extends the selection along the route) and choose
**Layout → Modify → Straighten Tracks…**. The dialog lists the length and the
corners of each net before and after, and the canvas shows the new routes.
**Straighten** applies them in one undo step; **Cancel** changes nothing. Widths,
layers and 45° corners stay, and so does every connection to a pad, via, branch
or zone. Other nets and parts never move. Locked tracks, differential pairs and
length-matched nets are left alone, and the dialog says so. A net that you tuned
by hand without a matching group is straightened like any other, so lock its
tracks first. See [Straighten tracks](pcb/straighten-tracks.md).

While interactively routing (**X**), the cursor snaps onto pads, vias, track ends,
and — strictly for **same-net** tracks on the active layer — mid-segment track bodies,
so nearby other-net tracks never pull the route off path. In **Preferences → PCB Editor**,
**Automatically finish on contact** defaults **on**: clicking a same-net pad, via, track
endpoint, or mid-segment track body snaps onto it and finishes the route immediately.
Turn it off to drop vertices at same-net contacts and keep routing until you double-click,
press **Enter**, or choose **Finish track**. Even when **Automatically finish on contact**
is on, holding the **Continue past contact** modifier (default **Option/Alt + Left Click**,
customizable in **Preferences → PCB Editor** and distinct from **Ctrl** grid-snap bypass
and **Shift**) lands all previewed sections onto a same-net contact and continues routing
without ending early. Both routing modifier pickers offer **⌘ + Left Click** only on
macOS; Linux and Windows report no separate Super modifier, so a ⌘ choice synced from a
Mac shows as unavailable there with a prompt to pick another modifier. When **Follow
circles with Alt** is on in Router Settings (default), holding **Alt** alone while routing
over empty space selects the nearest eligible visible circular guide; when the pointer is
over an eligible same-net contact and matches a configured contact gesture (such as
**Continue past contact** or **Remove loops when holding modifier during placement**),
the contact gesture takes precedence over automatic circle pickup, including when **Alt**
was already held before reaching the contact. Explicit **Follow circle** routing keeps
precedence until you exit or choose **Route normally**. When the clicked modifiers include
**Shift** and also match a routing modifier, the routing modifier wins over
**Shift+Click** (Place next section).

Interactive loop removal is configured in **Preferences → PCB Editor** through three
independent checkboxes (all three remain editable regardless of whether Automatic is
checked, because **Shift+D** or a per-net override can disable Automatic on the fly) plus
the **Remove loops with vias** sub-option (default **on**, active whenever any of the
three modes or a per-net **Remove loops** override is enabled):

- **Automatic loop removal** (default **on**): closing a loop on the same net while routing
  or shaping an existing track (**D** / drag) previews the old segments (including cut spans
  of split straight tracks), arcs and redundant internal vias that will be removed. The
  removal overlay includes affected copper on hidden layers without turning those layers on;
  if affected old copper extends outside the viewport, cleanup waits with edge indicators
  pointing toward the off-screen copper until you pan or zoom it into view (or press **Esc**
  to cancel).
  The edit and cleanup commit together in one undo step across Walkaround, Highlight, Shove,
  Shove-through-vias, and Stop modes. Canceling (**Esc** or **Cancel**) leaves the board
  unchanged. A free Highlight drag that allows copper collisions skips cleanup and
  shows a notice because the drag can change connectivity.
  Press **Shift+D** while routing or shaping (listed in **Preferences → Shortcuts**
  as **Toggle automatic loop removal while routing**) — or use the **Auto-clean up tracks**
  and **Remove loops with vias** toggles in **Router Settings** or in the right-click menu
  while routing or shaping a track — to change it without leaving the edit; loops closed while
  toggled off stay intact when toggled back on, even if you continued past the contact.
  A finishing click or shape drop uses the cleanup and via settings in effect at that
  moment, even if you toggle them while validation runs. If Walkaround stops short of a
  contact, the click places a bend instead. A subsequent **Enter** uses the settings at
  that keypress, even if the bend is still being validated. Backspace past a continued
  contact to undo the closure. Cleanup follows rounded corners too.
- **Remove loops when holding modifier during placement** (default **off**): when
  Automatic is off globally, toggled off with **Shift+D**, or overridden to **Allow loops**
  on the net, holding the chosen placement modifier (customizable in **Preferences → PCB
  Editor**, preventing collision with **Ctrl**, **Shift**, and the continue-past-contact
  modifier) on a route-finishing click or **Enter** removes the redundant old loop in the
  same undo step. This also applies to the click that places an ordinary route onto a
  selected circle guide, before you start the guided arc.
- **Post-placement "Remove loops from last route" shortcut** (default **off**;
  customizable in **Preferences → Shortcuts**, default **Alt+L**): must be enabled **before**
  placing a route so the editor records that route at commit time (enabling it afterward
  cannot recover a previously placed route, and radius or circle-guide placements do not
  record a last-route receipt). Whenever an ordinary interactive route finishes without loop
  removal while this option is enabled, the editor remembers that route's tracks, vias, and
  board revision until the next board edit or Undo. Pressing the shortcut runs
  cleanup on just that recorded route as one separate undo step (the first Undo restores the old span while
  keeping the new route; a second Undo removes the new route). If no eligible last route
  exists, it leaves the board unchanged and shows a brief status hint. If cleanup makes
  no change because it would need to remove vias, you can turn on **Remove loops with
  vias** and retry the shortcut before making another edit.

To keep intentional power or ground rings even when Automatic loop removal is on (or force
loop removal on a specific net when Automatic is off), set the per-net **Loop removal**
override (**Follow global**, **Remove loops**, or **Allow loops**) in PCB Layout
**Properties** (with a track, via, pad, or zone selected) or in **Rules → Effective net
rules**. Per-net **Loop removal** overrides are saved in this editor profile only
(alongside local net colors), not in the shared board file: collaborators or fresh
profiles opening the same board start with their own profile's global default
(**Automatic loop removal** on) and must set **Allow loops** in their profile or turn off
automatic cleanup before editing an intentional ring. When an old loop is preserved
because the new route is narrower than the old tracks or an old track is locked, the
status bar shows a brief non-blocking notice.

When re-routing an existing connection through `pcb.add_tracks` or reshaping existing tracks
through `pcb.reshape_tracks`, passing `remove_loops: true` deletes the redundant old span (and
any now-redundant internal vias unless `remove_vias: false` is set, reporting any removed authored
teardrops in `removed_teardrops`) of the cycle closed by the new route in the
same undo step, splitting straight segments at interior contact points so
surviving outer tails stay intact (a teardrop on a split segment moves to the
tail that still ends at its via) while pad connectivity and copper outside the
cycle remain unchanged; a ring that already had two old paths keeps both. On
`pcb.reshape_tracks`, if `mode: "highlight"` is combined with `allow_copper_collisions: true`,
loop cleanup is skipped even when `remove_loops: true`, and the report includes
`"cleanup_skipped": "allow_copper_collisions"` so callers do not assume the old span was
removed. Loop removal works alongside `replacements` and `via_moves` (excluding displaced
copper from loop removal) and keeps and reports old paths that are wider than
the new route, contain locked copper, contain an internal via with an explicit
net assignment (including board-local net assignments) or a test-point mark,
contain a segment whose board-local net no pad, via or new copper on the same
island also carries (such a segment is kept whenever it would be deleted whole,
so the island never loses that net; a segment that is only split keeps the
assignment on its surviving tails), touch a copper pour of the same net (or
of a net that cannot be confirmed), since the pour may connect them to other
pads, or (when `remove_vias: false`) contain an internal old via. Locked copper is
reported in place of the wider-path reason when a path has both. If removing the
planned paths would disconnect surviving copper, if a materialized split tail
would touch copper outside the island, or if that split-tail external-copper
check reaches its narrow-phase pair cap, the island keeps all of its old copper
instead of failing with `cap_exceeded`. If the split tails would put the board
above 65,536 tracks, the new route stays and the island keeps all its old
tracks and vias. Circular tracks can be removed whole (`removed_arcs`), but
only straight segments can be split.

A split tail that newly violates a footprint rule area rejects the **entire
route** in preview and on apply, even if the new route itself misses the area.
This can happen if rounding moves the tail into the area or the tail loses a
pad-net exception. An exact subsegment can keep an existing violation.

To preview loop removal without changing the board with `pcb.add_tracks`, set both
`remove_loops: true` and `dry_run: true` (this command-level preview recipe applies only
to `pcb.add_tracks`; `pcb.reshape_tracks` rejects `dry_run`). The preview returns the
same `loop_removal` diff fields (including `split_tracks` and `kept_vias`), but newly
allocated IDs are provisional. Use `split_tracks[].kept_tracks` from the applied response
for the actual tail IDs.

The post-placement shortcut is an editor action, not a command for cleaning up an
arbitrary selection. Moving one side of an existing ring does not erase the other
side. Moving an open stub into contact can create a new loop, in which case the
preview marks the redundant old copper before you commit.

The **Tracks** and **Vias**
selection filters turn picking of each off, by click, drag, U or box, and drop that kind
from the current selection. Tracks stay on their layer, so a back-side track does
not reach front-only SMD pads, while a via joins copper on every layer. With the pointer over a segment and no tool armed, **D** drags that segment with the
pointer while segments touching it on the same layer stretch to stay attached. An end
that meets the middle of another track holds there, so the segment pivots on that
junction. A click commits them all as one undo step, and Esc or right-click cancels. Vias
at its ends stay put. Blind or buried vias are not implemented yet. Routing does not check
clearance; run **Analyze → Checks → DRC** for that.
Live MCP reaches the transform command and these view, workspace and window
controls too (see the [MCP guide](mcp.md#live-mcp-in-the-desktop-editor)). See the
[board inspection walkthrough](quickstart.md#inspect-a-board-beside-its-schematic).

The same picker includes **Symbol Editor** and **Footprint Editor** as independent
authoring workspaces with Draw, Library and View ribbons. Switching retains each
definition's history, camera, selection and pending Properties fields, and returns
to the last document of the selected kind. Their picker rows and View ribbons
support the same split, detach/dock and native-window placements as project views.
A definition can share a split with a schematic or PCB view; multiple views of
one definition share its history while retaining independent navigation and
selection. Closing a pane retains the definition and any unapplied fields.
Definition placements currently last for the session, with the last saved project
arrangement retained while definition panes are open.

On the desktop, the picker also offers **Simulation** for a schematic view: DC, AC and
transient analyses with current flow, probes and waveforms on the open sheet. See
[Simulate a schematic](schematic/simulation.md).

In either library canvas, select a polyline or polygon to show its vertices.
Right-click an edge to add a vertex or right-click a corner to remove one.
Drag a corner to reshape it or a closed edge to resize that side. Drag inside
a selected closed outline to move the entire shape. The same axis guides and
Alt override apply as in PCB Layout. Completed edits use the definition's
undo history and retain its original fill, stroke and artwork purpose.
Use the Footprint Editor's **Courtyard** controls for courtyard outlines.

## Opening and saving projects

Open `project.json`, its project folder, or a `.pc` archive from **File → Open…**.
On desktop, `pcbcraft <path>` opens one such target as the app starts, including
through a symlink to a project folder or archive; a failed
open reports in the status bar and leaves Home usable. Use `pcbcraft --help` to see the launch
options. For example, `pcbcraft --log-level debug --log-file info board.pc` opens one project
with [desktop diagnostics](mcp.md#desktop-diagnostic-logs). Invalid options or multiple
project paths cause the launcher to exit before opening a window.
Quote paths containing spaces, for example `pcbcraft "C:\boards\my board\project.json"`
on Windows. The desktop logs startup failures to stderr by default and keeps the full error in the app. Windows
release builds use the GUI subsystem and do not attach to the launching console;
redirect stderr with `2>startup-error.txt` to capture diagnostics. A failed open
still appears in the status bar.
Opening from PCB layout binds the incoming project's board before restoring
its saved views, including split panes and detached windows.
Desktop projects default to a folder containing separate project, schematic,
board and saved symbol documents. **Save** keeps the opened form, and
**File → Save As…** offers **Project folder…** and **Packed project (.pc)…**.
Commit the folder to Git; use the archive to share the complete project.
To combine two edited copies, such as two branches, use
[`pcbcraft-cli merge`](automation/command-line-merge.md) instead of a text merge.

[![Save Project As offers Project folder and Packed project (.pc).](book/images/save-as.png)](book/images/save-as.png)

**File → Export Schematic PDF…** saves a [PDF](manufacturing/schematic-pdf.md)
in black and white or colour. To export one sheet from a multi-sheet project,
open it in the Schematic workspace first, then choose it under **Sheets**.
From PCB Layout, the dialog omits **Sheets** and exports all sheets.

To archive an open working folder to a compressed `.pc`, use
**File → Archive Project Folder…**. Choose a path outside the working folder.
PCBcraft saves and verifies the archive, switches to it, and keeps the original
folder by default. Select **Move original folder to Trash** if you want to retire
the folder after archiving. If the folder is in a Git working tree, contains other
files, or has changed on disk, PCBcraft saves the archive and explains why it
kept the original folder. On Windows, a folder that can't go to the Recycle Bin,
for example on a network drive, is also kept instead of being deleted.

**File → Version History…** has two tabs. It opens on **Local History**, which lists the
versions that earlier saves replaced. PCBcraft keeps them on this computer whether or not
Git is installed or the project is in a repository; see [local history of saved
versions](formats/native-project-storage.md#local-history-of-saved-versions) for how many
are kept and for how long. Each row shows the start of the version's ID, when a later save replaced that
version and whether it was a folder or a `.pc` archive. Choose one, and the dialog says where **Restore
as Copy** will write it: a separate project beside the open one, named after it and the
version, such as `Board (earlier version 3f2a9c1b)`. The open project and its files are not
changed; open the copy with **File → Open** to look at it. A project that has never been
saved has nowhere to write the copy yet.

**Git History** lists the Git commits that changed the open project, newest first, with
their tags, author and date. Choose one and press **Restore** to bring back the whole
project as it was in that commit. This restore replaces the open project's content in
one undo step, and the saved files change only when you save. PCBcraft uses the installed
`git` to read the local repository. It creates no commits and changes no branch. The
project must be saved in a Git repository; commits that changed only other files are not
listed. When Git is missing or the project is not in a repository, this tab says so and
Local History still works.

Ordinary hand-zipped project folders open too, including those without a manifest.
The browser uploads and downloads current `.pc` archives. Version 0.1.0 breaks
older project layouts; see the [release notes](../CHANGELOG.md).
The [native storage notes](formats/native-project-storage.md) describe the formats,
file safety and performance checks.

### Bundled Power instances

New Power catalog and Ground ribbon placements use the same component fields,
properties, inline text and G/M/R tools as Default or registered library symbols.
Value names the global rail; the definition declares which terminal names it.
The catalog's Value input is available for every symbol, in both presentations.
The former power-marker annotation styles are unsupported; there is no automatic
migration of those old records.

## Board rules

**Analyze → Rules** edits the board's dimensional limits and preferred routing
sizes through the same revision-checked command as MCP. Preferences must fit the
hard bounds. Apply creates one undo step; Cancel leaves the board untouched, and
**Use built-in defaults** removes the saved record. DRC reports the effective rules
and any violations in existing copper. Rule edits make previous checks and route
drafts out of date. See [board-rules.md](pcb/board-rules.md) for units, local size
choices, provenance and file compatibility. **Analyze → Rules → Differential pairs…**
[authors pair intent](pcb/net-class-editor.md#differential-pairs) independently of board
rules and does not change routing. **Analyze → Matching Groups** in the PCB editor
[edits length-matching groups](pcb/net-class-editor.md#matching-groups) of nets and
pairs, with each member's routed length, deviation, pair skew and status from the
matching-group report.
