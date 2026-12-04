# Release notes

## 0.1.1 (unreleased)

Native libraries can ship revision-specific lifecycle assertions under
`lifecycle-assertions/`, and projects can pin exact assertion revisions and
scheme policies through `library.lifecycle_assertion`, `project.adopt_lifecycle`
and `project.inspect_lifecycle`. Adopted assessments are saved as the optional
`library/lifecycle.json` document under the current `pcbcraft-project/68`
header, with no format change: projects without adopted assessments write no
lifecycle document and keep their byte reuse, removing the last adopted
assessment removes the document, and an older project header that carries it is
refused.

- Every design rules finding can now be read, not only the first 1,000 (part of #276). `pcb.check_design` takes an optional `offset` (0 to 4,294,967,295) and `limit` (1–1000, default 1000) and its report adds `offset`, `limit` and `next_offset`, the offset of the next page or `null` after the last finding; pages of the same revision and rules follow one fixed finding order, so they neither overlap nor skip; an edit between requests can shift them, so compare each report's `revision` before using `next_offset`. `counts` and `total` still cover every finding, and a request without the new fields lists the same first 1,000 findings as before. See [Headless MCP](docs/automation/headless-mcp.md).
- The **DRC** card now pages through every finding instead of stopping at the first 1,000 (part of #276). When a check finds more, a row above the list shows the listed range and the total, such as "1001–2000 of 2500 findings", with **Previous page** and **Next page**, disabled at the first and last page. A page runs the same read-only check again for the unchanged board and lists that part of the same finding order, so the totals stay the same; once an edit makes the result out of date the buttons are disabled and **Run again** checks the edited board from its first page. The paging row wraps in a narrow pane, and the rows and buttons work from the keyboard. Agents use `board_drc:{view}:page:previous` and `:next`, and a row's `board_drc:{view}:finding:{index}` now counts across pages, so `finding:1000` is the first finding of the second page. The project, its unsaved marker and Undo stay as they are. See the [editor guide](docs/editor-guide.md).
- Clicking a finding in the **DRC** card now selects the footprints, tracks, vias, zones and board graphics it reports and frames them in that view, with the same margin and 8× limit as **Zoom to selection** (part of #276). It used to center the marker only; a finding without such objects, such as a missing outline, still centers its marker. Other views of the board keep their cameras, schematic views still highlight the linked parts, and an out-of-date result does not navigate. Agents click the same rows through `board_drc:{view}:finding:{index}`. The project, its unsaved marker and Undo stay as they are.
- Every design rules finding can now be read, not only the first 1,000 (part of #276). `pcb.check_design` takes an optional `offset` (0 to 4,294,967,295) and `limit` (1–1000, default 1000) and its report adds `offset`, `limit` and `next_offset`, the offset of the next page or `null` after the last finding; pages of the same revision and rules follow one fixed finding order, so they neither overlap nor skip; an edit between requests can shift them, so compare each report's `revision` before using `next_offset`. `counts` and `total` still cover every finding, and a request without the new fields lists the same first 1,000 findings as before. The DRC card says "Showing the first 1000 of N findings" when it does not list them all. See [Headless MCP](docs/automation/headless-mcp.md).
- Clicking a finding in the **DRC** card now selects the footprints, tracks, vias, zones and board graphics it reports and frames them in that view, with the same margin and 8× limit as **Zoom to selection** (part of #276). Framing and the focused marker cover every reported object, but the selection keeps only what the view's selection filters allow, so with **Graphics** off a finding over board outlines selects nothing for Delete and the status bar names the excluded filter. It used to center the marker only; a finding without such objects, such as a missing outline, still centers its marker. Other views of the board keep their cameras, schematic views still highlight the linked parts, and an out-of-date result does not navigate. Agents click the same rows through `board_drc:{view}:finding:{index}`. The project, its unsaved marker and Undo stay as they are.
- Every design rules finding can now be read, not only the first 1,000 (part of #276). `pcb.check_design` takes an optional `offset` (0 to 4,294,967,295) and `limit` (1–1000, default 1000) and its report adds `offset`, `limit` and `next_offset`, the offset of the next page or `null` after the last finding; pages of the same revision and rules follow one fixed finding order, so they neither overlap nor skip; an edit between requests can shift them, so compare each report's `revision` before using `next_offset`. Removing or refilling pours keeps the revision but can change the findings, so each report also gives a `fingerprint` of every finding; pass the first page's `fingerprint` with later page requests and the report's `stale` says whether the findings changed since. `counts` and `total` still cover every finding, and a request without the new fields lists the same first 1,000 findings as before. The DRC card says "Showing the first 1000 of N findings" when it does not list them all. See [Headless MCP](docs/automation/headless-mcp.md).
- Home has an **Example projects** section with the bundled sensor node and dual LED flasher demos, each with a schematic preview and a one-line description (part of #600). They are built into the app, so they open offline on desktop and in the browser. Clicking a card opens a fresh, unsaved copy with no location, after the usual unsaved-changes question: the first Save asks where to keep it, the bundled example is never changed, and opening it again starts from the original. Agents use `file.open_example` with the stable ID `sensor-node` or `dual-led`, or click the live targets `home:example:sensor-node` and `home:example:dual-led`. See the [editor guide](docs/editor-guide.md#home-and-recent-projects).
- DRC `unconnected` findings now name their net (#927). Each unrouted connection from `pcb.check_design` and **Inspect › DRC** reads "Unrouted connection on net GND" instead of "Unrouted connection", and carries a `nets` entry in the shape short findings already use: the snapshot-local net index, its display name and the two endpoint terminals. An assigned via island with no pad connection reports the via's net the same way ("Assigned via island on net GND has no physical pad connection."). Finding kinds, positions and `items` are unchanged. See [PCB layout workflow](docs/pcb-layout-workflow.md).
- **Pour copper** and `pcb.refill_zones` no longer report a refused fill as "planar result: Budget" (#856). The message names the zone and says what the geometry kernel refused: a result with more boundary segments than one profile may hold, an empty boundary loop, or a loop that does not close, with the gap's size and position. A combined clearance cut whose result does not close is retried one cut at a time before the zone is reported unavailable. See [copper zones](docs/pcb/copper-zone-outlines.md#filling-and-checking).
- Importing the same KiCad files twice now writes identical projects (#875). The IDs an import creates (project, sheets, board, layers and stackup, net records, symbol fields, outline and silkscreen drawings, and tracks or zones without a full KiCad UUID) are derived from the source content instead of drawn at random, so the board folder, footprint library and sheet file names, the layer order and every file's bytes match. A schematic edit still gives new IDs for everything the import creates, and a board-only edit for everything derived from the board, so a re-import after a KiCad edit is not yet a minimal diff. IDs created by later edits stay random. See [KiCad import](docs/schematic/kicad-import.md#running-it).
- Agents can read where zone copper ended up (#857). `pcb.inspect_zone_fill` with `geometry: true` also returns each ready zone's filled islands as outer loops and holes in board nanometres, with straight pieces and exact arcs as the fill stores them, so an agent can measure a neck, find a sliver or check that a thermal spoke reaches its pad without the GUI or a Gerber file. Optional `zones` and `region` filters select whole islands, and `max_points` (16,384 by default, at most 65,536 vertices) bounds the vertices: islands past the limit are left out in a fixed order and the reply says `truncated` and how many were omitted. In the live editor a complete reply over the 16 MiB frame limit is refused as `cap_exceeded`, asking for a lower `max_points` or a narrower selection. Without `geometry` the reply is unchanged, and the inspection still never pours copper or changes the project, its revision or Undo. See [fill geometry](docs/pcb/copper-zone-outlines.md#fill-geometry).
- Agents can find overlapping schematic symbols (part of #900). The read-only `schematic.check_overlaps` command lists, per sheet, the groups of symbols whose drawings overlap, with each symbol's ID and reference, by the same rule as the editor's amber overlap badge: pin leads, fields and bodies that only touch do not count. Text inside a symbol counts by its anchor point only, so the badge can still warn about symbol text the command does not report; free text, labels and pin names are not checked yet. See [board and schematic commands](docs/automation/board-commands.md#overlapping-symbols).
- `pcb.add_tracks` and `pcb.add_via` now refuse a track or via that enters a footprint rule area forbidding it on that layer, as `pcb.plan_route` already did (#922). They used to commit the copper, and only a later `pcb.check_design` reported the `rule_area` violation. The refusal names the area and its footprint, for example `This track would enter Footprint 27 rule area Track and via exclusion (owner footprint-27), which forbids tracks.`, and changes nothing. Moving, reshaping or resizing existing copper is not refused, so copper already inside an area can still be moved out; the design check keeps reporting it. See [footprint schema](docs/libraries/footprint-schema-v14.md).
- Agents moving footprints now learn which tracks came along (part of #898). `pcb.set_footprint_transform` and `pcb.align_footprints` (except set-pitch distribution) return `dragged_tracks`: each track whose end followed a moved pad, with its new ends, layer and width, up to 256 tracks with a total `count` and a `truncated` flag. The report is added to the project inspection and kept with `inspect: false`, so a client can update its picture of the board without reading it back. When `truncated` is true, the client must read the board back to get the tracks the list leaves out. In an open editor, a move whose reply would exceed the 16 MiB live limit is refused with `cap_exceeded` before anything changes; retry with `inspect: false`. See [board commands](docs/automation/board-commands.md#footprint-moves-and-dragged-tracks).
- `pcb.initialize_board_setup` now keeps the Board Outline layer's ID on a board made by `pcb.create_board` without a setup (#849). The layer used to get a new ID, so an ID an agent had read before initializing no longer addressed it. Outline drawings stay on the layer, and only the board document changes. A `pcb.create_board` reply without `setup` now carries `next`, naming `pcb.initialize_board_setup` and the board, because such a board has no copper layers until its setup is initialized; this also holds with `inspect: false`. See [board commands](docs/automation/board-commands.md#creating-a-board).
- A footprint pad can carry a windowed paste pattern for an exposed thermal pad (part of #843): `mounting_paste_openings` or `opposite_paste_openings` in its `pad_stack` list 2 to 64 separate rectangle, rounded-rectangle, circle or oval openings with offsets from the pad centre. The openings add no copper and no pad numbers, so the terminal mapping is unchanged. They must lie on the face's convex copper land without overlapping or touching, and a face uses either one paste opening or a list. Placed footprints rotate and flip the openings with the pad, and the paste Gerber of that face writes each opening as a separate paste opening instead of the full land: a flash at right angles, and at other angles a filled region for a rectangle and a round-ended stroke for an oval. Only a definition that uses the lists is written as the new `pcbcraft-footprint/15` (format 14 plus the lists, with editor drafts in `pcbcraft-library-item/11`), and only a board whose board-local pad override lists openings is written as `pcbcraft-board/67`; other footprints and boards keep their format and bytes, and a pad with one paste opening keeps its format 9 encoding. Format 14 and older board headers that carry a list are refused. The Footprint Editor and Pad Properties do not edit the lists yet, PCB Layout does not draw paste openings, and footprint revision review (`library.preview_footprint_revision` and adoption) refuses a revision whose pads use the lists. See [windowed paste openings](docs/libraries/footprint-schema-v14.md#windowed-paste-openings).
- Zoom to an object from its **Browser** row (#541): double-click a symbol, net or footprint row, or right-click it and choose **Zoom to Selection**. The row's object is selected and framed like **View → Zoom to selection**, without the paper frame; a net row frames the one wire it selects, when the net has a wire on the sheet. A single click still selects and centers at the current zoom, and rows from the other workspace keep only **Show in…**. A sheet the pane has not shown yet opens and is framed once its canvas is laid out. Agents reach the same action through the row's `:menu:zoom_to_selection` handle. Only the view changes: the project, its unsaved marker and Undo stay as they are. See the [editor guide](docs/editor-guide.md).
- **Footprint revision review** (`library.preview_footprint_revision`) now reviews a footprint whose surface pads only add solder-paste or solder-mask overrides in a pad stack, reporting the `paste` or `mask` change, instead of refusing it as a "layer-specific plated pad" (#839). Pads whose copper differs by layer are still refused, and the message now says "pads with layer-specific copper". On a board without Board Setup, both the review and Apply refuse such a revision and name `pcb.initialize_board_setup`, instead of issuing a token that Apply could not save.
- The PCB Layout **Active layer** picker shows readable layer names (#902). The **Color…** button beside it is now a compact swatch of the active layer's colour (same name and tooltip), which leaves the picker room for names such as "Front copper", and a one-word name that still does not fit, such as "Bottom", is shortened with an ellipsis instead of disappearing and leaving only the colour swatch.
- Agents can change a symbol's value or reference alone with `schematic.set_symbol_fields` (#845). `reference` and `value` are now optional like the command's other fields, and an omitted one keeps its current text, so changing a value no longer needs the current reference read back first. A request that names no field, lock, metadata, layout, rotation or coordinate is refused with `invalid_params` and changes nothing. Callers that send both keep their behaviour, and the command API version stays 1 because no accepted call is refused. See [the MCP guide](docs/mcp.md).
- Agents can now check the value text a part shows (#844). Project inspection reports `display_value` for each schematic symbol and component, and for each board footprint, next to the stored `value`: a 1 µF capacitor part stored as `0.000001 F` reports `1 µF`, the text drawn on the sheet, the board and the fabrication layers. Free-text values, and the Value text of a board-only footprint, are reported as typed; stored values, saved files and the existing `value` fields are unchanged. See [part commands](docs/automation/part-commands.md).
- A native part whose fixed quantity is written as `"1.0"` (or another noncanonical spelling such as `"2.50"` or `"1e3"`) now says why it is unavailable (#877). Stored quantities stay canonical, so the value is still refused, but the reason names the parameter and the spelling to use, such as `Fixed parameter vendor:voltage (unit "V"): Quantity value "1.0" is not a canonical decimal; write "1"`. `library.check` now refuses the part document with that reason instead of reporting no findings, and `library.resolve_part` adds it after `Unavailable Part <library>/<id> r<revision>:` instead of stopping there. An unknown quantity unit is reported on its own. See [part schema](docs/libraries/part-schema.md).
- `list_commands` and `describe_command` now mark every command a read-only MCP session (`pcbcraft-cli mcp --read-only`) refuses with `"allowed": false`, in the detailed and compact lists, and `list_commands` with `"allowed_only": true` lists only the commands the session can run (#874). The lists used to show the whole catalog with no hint that most edits would fail with `out_of_scope`. The mark uses the same check as `execute`; edit sessions, the live editor and `catalog_revision` are unchanged. See [read-only sessions](docs/automation/headless-mcp.md).
- A route refused for a misplaced layer change now says which change, at which vertex, and which vertices it could use (#868). A lone change at vertex 0 used to read as a list-order fault; the message now says a via cannot sit on the first vertex and that `layer` sets the starting layer. See [headless MCP](docs/automation/headless-mcp.md).
- When `pcb.add_via` refuses a via dropped in zones of several nets, or in a zone whose net is retired, missing or ambiguous, the message now says how to choose the net: pass `target` with the persistent form `{"kind":"persistent","project":…,"scope":{"kind":"board","id":…},"net":…}`, filled in with the project and board, or a derived target (#854). Agents retried with a `net` parameter, which `pcb.add_via` does not have. Each net in the message carries its UUID, and a net with no current name, such as a retired GND, is named by its UUID instead of "an unnamed net". See [via net assignments](docs/pcb/via-net-assignments.md).
- A KiCad schematic import refused for diagonal wires now names every diagonal wire piece by both ends in one report, in file order, instead of only the first, so they can all be fixed in one pass (#834). The refusal still names at most 20 reasons, and now ends with "and N more" when there are others instead of dropping them silently. The import still converts nothing and stays all or nothing. See [KiCad import](docs/schematic/kicad-import.md).
- KiCad schematic import no longer refuses a file because a library symbol declares a De Morgan alternate body (`(body_styles demorgan)`, written by KiCad 10), such as a many-unit module symbol whose alternate body nobody places (#835). When every part placed from the symbol shows the normal body, the symbol imports its normal body's pins and drawing, and the report says "alternate (De Morgan) body of `<symbol>` left out". A part placed in the alternate body is still refused, and so is a `body_styles` setting other than `demorgan`, named with its value. See [KiCad schematic import](docs/schematic/kicad-import.md).
- Agents connected to the desktop editor now learn which dialog holds a refused command (part of #797). `inspect_editor` reports the open dialog as `dialog` (a stable `kind` such as `rename_project`, its `title`, the `window` that draws it and, where the dialog publishes one, a `dismiss` target to click), and a refusal caused by a dialog, file operation or pending project action names it in its message and in `details.blocker`. See [the MCP guide](docs/mcp.md#live-mcp-in-the-desktop-editor).
- Every editor dialog except the Add library menu and a loading KiCad import now gives agents a `dismiss` target in `inspect_editor`. A loading import reports `abandon_operation` for `file.abandon` instead, and a refusal held by the Add library menu says to press Escape. Rename Project, About, Rules, Board setup and other app-owned dialogs name their buttons `dialog:<kind>:<action>` (such as `dialog:rename_project:cancel`); dialogs tied to a view or library document report the Cancel named from it. The generic `button:OK` and `button:Cancel` names keep working, and the Add agent form now accepts an automated Cancel while keeping its fields and Save for people (part of #797).
- Agents connected to the desktop editor can look at it: `ui.screenshot` returns a PNG of the main editor window as it is drawn, or of one visible view cropped from it, as MCP image content (part of #638); detached editor windows cannot be captured yet. The picture's longest side is at most `max_side` pixels (2048 by default, up to 4096), and the reply says what it shows: the window's layout and display scale, the captured rectangle and, for a view, where model point (0, 0) lies in the picture and its nanometres per pixel. Taking a screenshot changes nothing in the project, its history or the views. Headless sessions refuse it. See [UI automation](docs/automation/ui-automation.md#take-a-screenshot).
- Copper zones and vias with a chosen net now stay on that net when a schematic edit gives it a new identity (#842, #853). When two pieces of a net join, the merged net gets a fresh ID by design; its zones and explicitly assigned vias now move to it in the same undoable edit, so `pcb.check_design` no longer reports "Zone net is retired." or `via_net_unresolved`, and `pcb.add_via` inside the zone no longer refuses with "an unnamed net, which is retired". Resolving an ambiguous split with `nets.resolve_ambiguity` moves zones and vias on the chosen branch the same way. A split with no saved anchor to choose a continuation still leaves them on the ambiguous net for review, and the finding now names that net and each candidate. Projects saved with zones or vias already on a retired net are not changed; choose the net again with `pcb.set_zone` or `pcb.set_via_net`. See [copper zones](docs/pcb/copper-zone-outlines.md) and [via net assignments](docs/pcb/via-net-assignments.md#identity-and-board-review).
- **Pour copper** now handles boards with circular tracks and refills dense zones faster. Curved tracks join same-net planes and receive clearance on other nets. See [copper zones](docs/pcb/copper-zone-outlines.md).
- **View → New window** and `view.open_window` now open a new editor window laid out like the one they came from: the same panes and split, cached documents, parked panes and a collapsed split's remembered layout, each pane a new view with its own copy of the camera, so the two windows navigate independently (#746). The new window used to hold a single view of the addressed document. **New window** in the Manufacturing, Parts Library, Symbol Editor and Footprint Editor ribbons still opens one view of that workspace. See the [editor guide](docs/editor-guide.md).
- Bring selected objects close up with **View → Zoom to selection**, or right-click on a schematic sheet and choose **Zoom to Selection** (#541). The view frames the selected schematic objects, or the selected footprints, tracks, vias, zones and board graphics, without the paper frame; one small object stops at 8×. The **Navigate** menu adds **Zoom in** and **Zoom out**, and **+** and **−** step the zoom on a schematic sheet (in PCB layout they still change the active layer). Agents use `view.zoom_to_selection`. Only the view changes: the project, its unsaved marker and Undo stay as they are.
- Agents can call `schematic.connect_pins` without `sheet` in a project with several sheets (#859). The wire goes on the sheet that holds both symbols, instead of the call being refused with "sheet is required when a project has multiple sheets". Terminals on different sheets, or a symbol on no sheet, are refused with `invalid_params` naming the symbols and sheets, and nothing changes. A given `sheet` works as before. Other schematic commands still need `sheet` when a project has several sheets. See [headless MCP](docs/automation/headless-mcp.md).
- Clean up selected schematic wires (#30): select wires and choose **Clean Up Wires…** in the Modify menu, or right-click one wire and choose **Clean Up Wire…**. A review shows the bend and crossing counts and the sheet before and after, and **Clean Up** applies the plan as one undo step; agents use `schematic.preview_wire_cleanup` and `schematic.clean_up_wires` for the same plan. Endpoints, junctions, unselected wires and the netlist stay as they are, routes stay clear of symbols and named-net labels, and a wire keeps its drawing when no route with at most two bends is better. See [wire cleanup](docs/schematic/wire-cleanup.md).
- **Gerber X3 assembly layers** can join a fabrication package from Output Setup in PCB Layout and Manufacturing, and from `pcb.export_fabrication` with the same recipe (#743). Tick **Gerber X3 assembly layers** to add one component layer per populated side to the ZIP and its manifest. The layers come from the same board snapshot, origin and coordinate frame as the Gerber X2 and Excellon files, so a non-default origin keeps them registered with the copper and drill files. Each layer flashes a main outline and the pins of every placed part that has a schematic owner, draws the pinned footprint's closed body and courtyard outlines, and omits parts marked do not populate; an empty side has no file, and the default export is unchanged. Manufacturing lists them as **Top assembly** and **Bottom assembly** and draws them with the bare-board files, including circular outlines. If an assembly layer cannot be generated, because two placements share a reference or a placed component has no footprint definition, or the package exceeds what Manufacturing can review, the whole package is refused and nothing is written. The switch is saved with the recipe and omitted when off, so existing projects keep their bytes; a recipe still needs a Gerber layer or drill, and a recipe that pins an assembly profile is still refused. BOM, placement files, assembly variants and assembly drawings are not included. See [fabrication through MCP](docs/manufacturing/fabrication-mcp.md#generate-fabrication-files).
- Publishing an edited symbol or footprint now offers the generic parts that use the revision it was opened from for review again. The offer only appeared when a drawing was republished without changes, because the check compared the parts against the draft's own next revision, so after an edit **Used by** fell to "No loaded parts" with nothing to review. See [native library sources](docs/libraries/native-library-sources.md).
- A pin placed with the Symbol Editor's **Pin** tool in an added unit now gets a number that no unit of the symbol uses. It used to take the lowest number free in the current unit, often 1, which made it the same part-wide terminal as the main unit's pin 1 and silently reset that pin's name and electrical type to the new pin's (unnamed, passive). Repeat placement from a selected pin skips numbers of other units the same way; a number typed into Properties can still join a pin to a terminal of another unit on purpose.
- A disabled **Parts Library › Sources** action now says why in its tooltip and accessible name, after the action's own name (#728). For a folder that did not load as a library, such as an empty folder added with **Add library**, **Delete library** says: "Delete library: This folder did not load as a library. Use Remove to take it off the list; no files are changed." Refresh, Relocate, Remove and Delete also name the other reasons: no library selected, a built-in library, a library loaded without a folder, a read-only folder, the browser, or a library operation still running. **Delete library** is now also disabled when a remembered folder no longer loads, even if it was writable, instead of failing with "Library is unavailable" when clicked; **Relocate** and **Remove** stay available. See [Library workspace](docs/libraries/library-workspace.md).
- **Analyze → Annotate** now opens the **Annotate Schematic** review instead of being unavailable (#45). It previews `annotate.preview` for the entire project or the current sheet, lists each proposed designator with every sheet its shared reference changes on (`U? → U1 · Main, Second` for a part with units on two sheets, also when only one sheet is reviewed), duplicate references and locked placeholders, and applies the reviewed proposal with `annotate.apply` as one undo step. Annotate is unavailable, with the reason, when there is nothing to annotate, when the preview has errors, in a read-only session, and when the design changed after the preview; **Preview again** reviews the current design. `annotate.preview` rows now carry `sheets`, every sheet that holds a unit of the part. Duplicate repair and full renumbering are not included. See [schematic annotation](docs/schematic/annotation.md#review-in-the-editor).
- Inspect several copper, solder-mask, and silkscreen layers at once in **3D render**. The view shows completed pours and plated round holes, and covered outer copper subtly tints the mask. Layer visibility keeps the camera in place, and PCB Layout opens with the full board in view. See the [3D preview guide](docs/pcb-layout-workflow.md#preview-the-board-in-3d).
- A click or selection box that reaches only objects the **Selection filters** leave out now says so instead of doing nothing (#53). In schematic and PCB views the status bar names the filters that excluded them, for example "Selection filters exclude footprints" or "Selection filters exclude locked objects", or says "Every selection filter is off", with a **Reset filters** button that turns every filter back on like the card's **Reset**. The button sits at the right end of the status bar, so a long project name or hint truncates first and the button stays visible in a narrow window. A Shift or Ctrl/Command click on a PCB reference label, which never picks the label, shows no hint. A box that selects some objects and a click on empty canvas show no hint; the next click or box, starting a tool or paste, and any filter change clear it. The hint covers selection only: Pins and Pads, whose clicks inspect, are never named, a click that starts a wire from a pin shows none, and boxes, which do not select sheets, never name Sheets. See [selection filters](docs/editor-guide.md#symbol-properties-and-selection).

- Opening a ZIP that holds no PCBCraft project, such as a fabrication output ZIP, now says "This ZIP is not a PCBCraft project" and names what is missing (a PCBCraft container format in its `manifest.json`, or a `project.json`), instead of showing the internal container format tag. A PCBCraft project whose manifest is intact but whose `project.json` is missing, at the top level or in one top-level folder, says "This PCBCraft project is incomplete" and names the missing file. A `manifest.json` that is not JSON is reported as such. Which files open is unchanged. See [native project storage](docs/formats/native-project-storage.md#packed-projects-and-manifests).
- **Manufacture › Fabrication › Outputs** and `pcb.export_fabrication` now write filled copper zones into their copper layer's Gerber file instead of refusing boards with zones (#233). Each island of the current fill, the same one DRC checks, is a dark `.AperFunction,Conductor` region with its net's `.N`; holes join by cut-ins and circular edges stay `G02`/`G03` arcs, within about 2 nm of the fill at the file's 1 nm resolution, while arcs too short to write safely become lines within 100 nm of it. Export does not pour copper or change the fill: it is refused, naming **Pour copper**, while the fill is pending or removed, when it failed or a zone's net is not active, and, naming the zone's net and layer, when a zone cannot be written within the Gerber processing tolerance or its fill reaches a board cut-out. Drill files and boards without zones are unchanged, and the Manufacturing review draws the pours. See [copper zones](docs/pcb/copper-zone-outlines.md#fabrication-output).
- The part selection form says in words why it refused a manufacturer part, one sentence per unmet requirement with the values formatted as the form shows them, such as "Resistance 100 mΩ does not meet 4.7 kΩ to 5.1 kΩ.", instead of printing the compatibility findings as JSON. `part.set_selection` still returns the structured findings to agents.
- The expanded symbol properties form now shows why **OK** refused a field name, such as a custom field named Value, Reference or Footprint, or one that repeats another field's name. The reason used to sit below the visible part of the form, so the dialog seemed to ignore OK; it is now scrolled into view and names the rule instead of only saying the metadata is invalid, also for `schematic.set_symbol_fields`.
- A schematic symbol taller than the view, such as an imported tall microcontroller, stays drawn while only part of it is on screen. The canvas used to skip a symbol whose origin was outside the view, so zooming in on one end of a tall symbol left only its reference or value text.
- Add free text notes to schematic sheets with **Capture → Text** or **T** (#46). A note is one line of up to 128 characters in the stroke font used inside symbols, with a height of 0.1 mm to 10 mm, a quarter-turn rotation and start, middle or end alignment; it has no electrical meaning. Notes are picked by their lettering, edit in Properties, move, rotate, mirror and delete with the other schematic tools, copy and paste across sheets, follow the new **Text** selection filter and appear in the schematic PDF export. Agents use `schematic.place_text`, `schematic.set_text` and `schematic.delete_text`. Notes are an optional `texts` record in the current sheet format, so sheets without notes keep their bytes and adding or deleting notes never changes a sheet's format; builds that predate notes refuse a project with notes. See [text notes](docs/schematic/sheet-text.md).
- KiCad schematic import keeps symbols with a pin more than 100 mm from their origin, such as tall single-unit microcontroller symbols, instead of refusing the file. They are stored in the new `pcbcraft-symbol/8` format, which holds pin positions, pin leads and drawings up to 500 mm from the origin; every other symbol keeps its format and imports as before. Builds that predate this format refuse a project that contains a version-8 symbol. See [KiCad schematic import](docs/schematic/kicad-import.md) and the [symbol schema](docs/libraries/symbol-schema.md).
- Review and edit components in a table: **Analyze → Reports → Fields** lists every physical component once (a multi-unit part is one row) with its reference, value, footprint, manufacturer, part number, datasheet and custom fields. Filter and column sort change only the display. Set one field or a footprint on the selected rows, review every old and new value in a preview, then apply it as one undo step; refusals such as a duplicate reference or a footprint that does not fit are shown and change nothing (#83). Agents read the same rows with the new `part.inspect_fields` command. See the [editor guide](docs/editor-guide.md#component-table).
- Find and run any command by name from the **Search commands** control at the right end of the ribbon, **File → Search Commands…** or **Ctrl+K** on the desktop (#51). The control expands in place with the matches below it; **Fit** stays beside it in the schematic and PCB editors, and the Net Inspector toggle moves to **View → Panels**. The box lists exactly what `list_commands` offers over the live MCP connection; **Up** and **Down** choose a match and **Enter** runs it through the same dispatcher, with the same refusals and the window's Undo. The window fills in the current revision and the focused view and sheet; other values are typed as JSON after the command ID. See the [editor guide](docs/editor-guide.md#preferences-and-grid).
- Turn grid snapping off per view with **Snap to grid** in the status bar's Grid menu or `view.set_grid` with `snap: false` (#53). Placing, moving and pasting parts, wires, net labels, tracks, vias and board outlines then land at the pointer's exact position, while pins, pads, track ends and vias still attract; held Ctrl changes nothing while snapping is off. Editor inspection reports each view's `grid_snap`. Like the spacing, the setting stays with each view through focus changes, splits, detaching and docking, is remembered separately for schematic and PCB views, and never changes the project or its history.
- Join two schematic wires deliberately where they cross (#497): select both wires, right-click their crossing and choose **Join at Crossing**. The row's tooltip says which nets would join and hovering it previews the junction dot; agents use `schematic.join_wires` with `dry_run` for the same report. Both routes keep their geometry, other wires at nearby crossings stay separate, and the edit is one undo step. Wires that do not cross at one ordinary point, a crossing another wire or pin also touches, and nets with different authored names are refused before any edit. Drawing or moving a wire across another still leaves the crossing unconnected.
- A via placed without a chosen net inside authored zones of one active net now takes that net, in the editor and through `pcb.add_via` (part of #370). Copper the via touches still decides first; zones of different nets, or a zone whose net is not active, refuse the placement with the net names so a net can be chosen explicitly. See [via net assignments](docs/pcb/via-net-assignments.md).
- **Report a bug**, **Help → Report an Issue…** and About now open one report form inside the app instead of a blank GitHub issue. It asks what happened, with optional summary, steps and expected result, and fills in editable technical details (version, host, screen, whether a project is open). **Copy report** works for any draft; **Continue on GitHub** opens a prefilled issue form and falls back to the title only, with the report copied, when it is too long for a link. After either action the full report stays selectable in the form, and only Close or Escape discards the draft: a click outside the form, a project open that finishes, or a held project action does not. The Screen line names the workspace on screen, and a finished project open updates the generated details without cutting notes the user added. No issue is created until the user submits the GitHub form, and the open project is unchanged (part of #324). See the [editor guide](docs/editor-guide.md).
- Edit references, values, component fields and footprint assignments on several components in one undo step through the shared `part.set_fields` command (#83). Rows are physical components, so a multi-unit part is one row; the whole edit is validated before anything changes, fields a row does not name are kept, and `dry_run` lists every field the edit would change. See [part commands](docs/automation/part-commands.md).
- `pcb.assign_footprint` now says why it refused a package change instead of always answering "Map every terminal and pad exactly once." (#840). The usual cause for a placed part with a complete map: a native part instance keeps the package its part selection names, so the refusal names that package and points to `part.set_selection`; an incomplete map names the missing or unknown terminals and pads, such as "missing pad 2; unknown pad 3", and the same detail appears in library checks of native part packages. See [the footprint library](docs/libraries/footprint-library.md).
- Rotating or mirroring a schematic symbol in place no longer moves a net label onto another of its pins. Labels stay where they are, so a label on one pin could end up on another and silently join that pin's net; the edit is now refused with a message naming the label and the pin.
- Moving, rotating or mirroring schematic symbols no longer joins two nets when a wire that follows a moved pin would run through a net label or power symbol of another net. The edit is refused with a message naming the label, so the wire can be rerouted first.
- A multi-item schematic selection (symbols, wires and net labels) now mirrors with **X**, **Y** or the Capture ribbon's Mirror buttons as one undo step, through the shared `schematic.mirror_items` command. The group is reflected about its center, snapped so pins and wire corners stay on the grid; symbols compose the mirror with their rotation as single-symbol mirroring does, net labels flip their text direction, and wires to unselected parts stay on their pins. Mirroring twice on the same axis restores the saved project. A single selected symbol keeps using `schematic.mirror_symbol`.
- Check for polarized packages with no readable orientation using `pcb.check_assembly`. The read-only report warns once per package revision when symmetrical lands, silkscreen and fabrication artwork leave its orientation ambiguous and no zero orientation is declared. Read-only headless sessions can run it. New footprint exports and publications use `pcbcraft-footprint/7`, which is `pcbcraft-footprint/6` plus an optional orientation statement; earlier footprint formats stay readable, refuse the statement and keep their bytes when pinned, and assembly output profiles are unchanged.
- `pcbcraft-cli --help` reports the [oldest readable split project entry-point format](docs/formats/native-project-storage.md#compatibility-and-fixtures), `pcbcraft-project/5`.
- Opening a project saved by a newer PCBCraft names the newer format and the newest one this version reads, for every project document and packed manifest, instead of reporting an unrelated field. See [native project storage](docs/formats/native-project-storage.md#compatibility-and-fixtures).
- **Analyze → Rules → Working voltage** lets designers declare and inspect a working-voltage requirement (`DC` or `Peak AC`, referenced to `Earth` or a named net) on a saved net or net class, backed by the shared `electrical_intent.set` and `electrical_intent.inspect` MCP commands. Reports state the authored source, mark the requirement unverified (no ERC, DRC or solver consumes it yet), and flag `needs_review` with the reason when an owning or reference net is split, merged, left ambiguous, or deleted. Native saves use `pcbcraft-project/68` and, for registered boards, `pcbcraft-instances/12` whether or not a declaration is present. Files using the previous headers still open and migrate on save. Declarations are optional `authored_intent` fields, and the project envelope versions those fields inside the unchanged `pcbcraft-net-classes/1` catalog.
- Add shared exact circular arc contact geometry (`board::arc::geometry::ArcGeometry`) and wire circular arcs into board copper connectivity (`copper`, `copper_nets`, `copper_with_nets`), ratsnest, via inspection and the engine `copper_shorts` primitive. Clearance queries and DRC now check native arcs against same-layer copper and the board outline, including exact tangency, clearance equality and minimum width (#259). See [circular copper records](docs/pcb/circular-copper-records.md).

A self-contained KiCad 6–10 schematic can be imported as a new project, through
`project.import_kicad_schematic` in headless MCP or `pcbcraft-cli import-kicad`.
Symbols, units, references, values, fields, fitting and exclusion flags, power
symbols, wires, labels and no-connects carry over; the import refuses, with
reasons, anything that would change which pins connect, such as KiCad 10 jumper
pin groups, and lists what it left out. See [KiCad schematic import](docs/schematic/kicad-import.md) (#60).

Pane headers support explicit up/down and left/right splits, with previews and
saved orientation. Dragging between panes moves the existing view and collapses
its old slot. Splitting a pane itself opens another view. Separate Split window
up/down targets move the existing pane across the full window, and live commands
expose both placement scopes.

- The Net Inspector's **Across sheets** section and the read-only `nets.sheet_overview` command list every net that reaches more than one sheet, with each sheet's page, name and how the net arrives: global label, power symbol, hierarchical label, sheet pin or a shared part terminal. Drawing this flow on the root sheet remains a follow-up.
- The built-in Assistant requests a compact MCP command catalog with `list_commands` and `detail: false`, so it can read the full list of command IDs and short summaries within its tool output limit. `list_commands` still returns full descriptors by default, and `describe_command` returns the schema for an individual command (#636).
- Live MCP UI input (`ui.click`, `ui.drag`, `ui.key`, `ui.text`, `ui.move`, `ui.scroll`) now works in detached editor windows as well as the main window. Input needs the addressed window's focus and current layout, and is cancelled on focus loss, physical input, a resize, redocking, closing the window or a revoked connection. See [UI automation](docs/automation/ui-automation.md).
- Live MCP can size a native window for a recording: `ui.resize` requests a client size in logical points and `ui.window` reports the measured size, scale and maximized/fullscreen state, with the request shown as applied, pending or constrained. See [UI automation](docs/automation/ui-automation.md#size-a-window-for-recording).
- Copper zones can remove islands that touch no pad, via or track of their net (**Remove unconnected islands** in zone Properties, `remove_unconnected_islands` in zone options). Fill inspection now lists each removed island with its reason, area and bounds (#232). Normal board saves and packed exports use `pcbcraft-board/59`, even without zones. Each saved zone records the option explicitly; boards in format 43 or earlier supported formats load with it off.
- Resolve complete pin/pad counterpart sets through the engine and the read-only `resolve_counterparts` MCP tool, including shared symbol-unit appearances, multiple lands per terminal and explicit unavailable states. Existing singular `cross_probe` responses are unchanged; exact cross-view pin/pad highlighting remains a follow-up.
- Export a board and its component models as one STEP assembly for SolidCraft's Insert STEP: the board solid, each used model written once, and one occurrence per bound footprint at its component pose, with bottom parts turned over, not mirrored. When a move leaves the substrate unchanged, only the moved parts' placements change geometrically. Models are supplied by the caller for now; nothing is stored. See [board assembly](docs/design/geometry-kernel.md#board-assembly).

Pins and Pads can now be selected for inspection through their per-view filters,
canvas and Browser rows, or the live `view.select_inspection` command. Inspection
has its own highlight and read-only Properties label without selecting an owner
for editing. These filters start off to preserve existing picking defaults;
project edits and reopened documents do not restore stale inspection selections.

`pcb.set_test_point` marks individual placed pads and vias for assembly or
bare-board fabrication testing. The two marks are independent, name the board
face, and survive Undo/Redo and native save/reopen. Board format 43 introduced
optional marks alongside the format 42 records, and format 59 retains those
marks. Format 42 boards still open but reject stored marks. Releases predating
format 43 cannot read it. Clearing the last mark omits the list without
changing the current save format. This change does not add reports.

`list_commands` adds the command API version, a catalog revision and the
optional protocol features the build offers, so an agent can tell when the
commands it was written for may no longer work and when its cached discovery
data is out of date. Existing replies keep their fields; see
[command API version](docs/automation/command-api.md#command-api-version). MCP `execute` now
accepts an optional pin to that API version, refusing a different version with
`version_mismatch`. Discovery can mark deprecated commands and parameters;
successful calls that use them add warnings without changing the ordinary result.
See [stating a version](docs/automation/command-api.md#stating-a-version).

`pcb.merge_tracks` tidies routed copper: it merges the listed collinear segments
on the same layer and width that meet at a free end, and absorbs stacked
duplicates, keeping the lowest UUID with the merged ends. Ends at a junction,
via or pad and locked segments stay as they are, so connectivity does not change.
The whole merge is one undo step, and a dry run returns the same diff without
changing the project. In the PCB editor, **Layout → Modify → Merge Tracks** runs
it on the selected tracks.

Agents can plan a route before adding it: `pcb.plan_route` returns H/V/45° points
on one copper layer that go round existing pads, tracks and vias, locked or not,
keeping the effective track width, net-class clearances and board-edge clearance.
A route that cannot get through stops at its last legal point and names what
blocked it. Planning never edits the board; the points go to `pcb.add_tracks` as
one undo step. The route tool now uses the same planner with bounded search,
magnetic target hysteresis and full-path validation before fixing a clicked
vertex or placing a through via (#246).

Placing a via at the current fixed route head now validates that exact location,
even when an earlier, longer route preview remains visible, so invalid vias are
rejected before changing layers.

Failed MCP calls and live editor replies now carry a stable error code, such
as `stale_revision`, `not_found` or `cap_exceeded`, with machine-readable
details, so an agent can act on a failure without parsing its message. The
codes are published in [error codes](docs/automation/command-api.md#error-codes) and are never
renamed or reused. Messages are unchanged, except that `ui.` commands now
refuse unknown keys, missing required keys and non-null scalar or array
parameter lists with the same wording as window commands. Omitted or null
parameters retain their empty-map behavior. A stale `expected_revision` now
precedes other edit parameter problems. Read-only route planning keeps its
`stale` plan outcome.

Preferences → Appearance → **Panel style** switches the workspace shell
between **Floating** cards and a **Compact** layout, following SolidCraft. In
Compact the ribbon, workspace tile, Browser, Net Inspector, docked panels and
the Parts Library columns lose their gaps, shadows and outlines and join the
window edge and each other with single dividers and tighter padding; cards
docked in the same column stack directly beneath each other. The Symbol and
Footprint editors no longer show a dark strip between the ribbon and the
canvas. The choice is remembered with your settings and available
through `app.set_preferences`; each view keeps its saved dock side and floating
positions, and project data and history are unchanged.

Part instances can be collected into named part groups shared by the schematic
and the board. `part_groups.create`, `update`, `remove` and `inspect`
manage the catalog, and `part_instances.set_groups` and
`part_instances.inspect_groups` set and read a part instance's groups by its
stable ID, so annotation does not change membership. A group that still has
members cannot be removed. Projects with part groups use project/24 (expanded
memberships) or project/39 (compact) unless profiles, pairs or a designator lock
select project/36, /45 or /51. Board instance documents use instances/5 or /7
for the two representations, or instances/8 when pairs are present. The compact
UUID dictionary keeps dense memberships within the existing size limits without
dropping supported membership. Earlier files
keep the expanded representation while it fits, and compact files keep their
encoding after reopening. Unchanged saves preserve canonical encoder bytes;
accepted noncanonical input may normalize. Copy/Cut leave part groups in their
owning project, so duplicated parts start ungrouped; projects without groups
keep their format and canonical encoder bytes.

Nets share readable names across schematic browsing, Rules and PCB inspection.
Unnamed signals use net-owned numbers such as `Net-0001`, which survive component
reference edits and deletion on a surviving net. Split/merge reconciliation and
Undo/Redo retain the corresponding identity decisions. PCB pads, vias and wide
tracks show fitted labels through the view-local **Layers → Net names** toggle.
Accepted PCB names remain at their reviewed baseline until Update PCB accepts
schematic changes; native baseline format 4 preserves that presentation.

PCB views now remember their own snap spacing and presets separately from
schematic views. Choosing a board grid no longer replaces the schematic startup
spacing, and switching workspaces restores each editor's choice. Schematic views
start at 50 mil and PCB views at a finer 10 mil (0.254 mm); previously saved
schematic spacings still apply to schematic views, and saved board choices,
including an explicit 50 mil, are kept.

Intentional no-connect crosses can be placed on schematic pins with Q or Capture
and removed through pin context menus. A focused check reports unmarked pins and
connected, missing or incompatible marker targets. Marker-bearing projects use
project/19; projects without markers retain their existing low-level encoding.

DRC runs against an immutable snapshot while the editor remains interactive, with
stage progress, cancellation and replacement by the latest rerun. Native workers
and browser batches use the same checker. Edits, rule changes and project/view
transitions discard unfinished reports; live MCP checks wait without blocking
editor input. Completed findings retain their source revision.

- Pin immutable assembly output profile revisions with `pcb.set_assembly_profile`, then review changed corrections and actual placement values with `pcb.preview_assembly_profile` before explicitly accepting them with `pcb.adopt_assembly_profile`. Profiles hold bottom-side conventions and per-definition rotation and centroid corrections; vendor identity is optional metadata, not a behaviour selector. Pinning a revision does not change existing board adoptions, and retirement preserves adopted content and Undo/Redo. Issued profile revisions remain reserved after Undo and Save/Open, so a branching edit cannot replace their content. Project format 36 pins the revisions; adoptions require at least board format 22, stack fields 23, explicit via assignments 24, material reports 25, arcs 26 and footprint locks 34 (35 when both arcs and locks are present). Generic rows and other profiles are unchanged. No placement file is written yet.
- `pcb.export_fabrication` returns a drill chart beside the files: one row per tool of each drill file, with its plating, tool number, size as written and hole count, built from the same holes as the drill files. See [fabrication through MCP](docs/manufacturing/fabrication-mcp.md#generate-fabrication-files).
- `pcb.export_fabrication` also returns an outline view: the closed Board Outline contours in the output frame, the corners of the box enclosing them, and the board's overall width and height in nanometers and in millimeters to 0.01 mm. See [fabrication through MCP](docs/manufacturing/fabrication-mcp.md#generate-fabrication-files).
- Measure fabrication outputs from a named placement origin with `pcb.set_placement_origin`: board zero, the Board Outline's lower-left corner or a fixed point. Gerber and Excellon use the resolved placement-origin frame, Y up; Excellon coordinates are rounded to 0.001 mm, and the export result names the origin used. Default fabrication exports and recipes that select copper layers refuse arc-bearing boards. Boards with an origin require at least board format 21; profile adoptions require 22, stack fields 23, explicit via assignments 24, material reports 25, arcs 26 and footprint locks 34 (35 when both arcs and locks are present). Clearing the origin selects the format required by the remaining board data. Excellon millimetres are now rounded from integer nanometres with halves going up, so a value ending in exactly half a micrometre may be written 0.001 mm higher than before, and values just below zero are written `0.000` instead of `-0.000`; all other output bytes are unchanged.
- Save board dimensional limits and routing preferences through Analyze → Rules and `pcb.set_rules`; routing, DRC and captured clearance queries share effective values and provenance. Authored rules require at least board format 19; a placement origin, profile adoptions, stack fields, via intent, material reports, arcs or footprint locks select the required format without dropping rules. Boards without rules keep the format required by their other content.

Board setup stores an optional role and base copper for each copper layer, a
tolerance and basis for its finished thickness, and the declared finished board
thickness, through `pcb.set_board_setup`. Embedded setup with these fields requires
at least board format 23. Standalone setup profiles use version 2 for these
extensions without material reports, or version 3 with reports. Older builds
that do not support these formats refuse them. Explicit via assignments require
at least board format 24, material reports at least 25, and arcs or footprint locks
select 26 or 34, respectively (35 when both are present).

Materials take sourced thermal conductivity, thermal expansion, dielectric
strength and CTI reports, each with its unit in the field name, its test
conditions and a required source; a CTI given with a material group must lie in
that group's IEC 60664-1 band. Reports require at least board format 25, and
formats 26, 34 and 35 can retain them. Standalone setup profiles with reports
use version 3. Removing reports leaves the format required by the remaining data.

Overlapping schematic symbol drawings show a placement warning and compact amber
count badges, with affected references on hover. Placement remains allowed.
Right-click and use Select symbol
to choose a hidden part; a subsequent drag moves the chosen symbol. Warnings
follow the current sheet and stay outside project files and undo history.

Schematic symbols can now be mirrored horizontally (**X**) or vertically (**Y**)
about their center from the canvas, context menu, Capture ribbon, or the shared
`schematic.mirror_symbol` command. Reflections compose with the stored quarter
turn, keep terminal, field and pin-to-pad identities, carry attached wires to the
transformed pins and leave reference/value text upright. Applying the same axis
twice restores the original pose; undo, clipboard, multi-unit sheets and
folder/archive reopen preserve the transform. Mirrored sheets use sheet/6 with an
optional `mirrored` flag and return to the earlier encoding when the last mirror
is removed; older readers reject sheet/6 rather than dropping the reflection.
Connecting legs drawn to retain an offset named contact record their wire
identity, endpoints and bends in sheet/7, so a later mirror removes only that
generated leg after reopen and never an authored route. Edited legs become
authored routes again, and removing the last live record returns the sheet to
the earlier encoding.

Default and Power library sources are marked Built-in and cannot be removed or
replaced through the Sources dialog or shared library commands. External library
registrations remain removable without changing pinned project definitions.

Tracks and vias can be locked together in Properties or through
`pcb.set_copper_locked`. Locked copper stays selectable and refuses geometry,
size and deletion changes, including indirect changes from footprint transforms
and segment dragging. Mixed edits fail atomically. Clipboard copies retain locks;
Cut refuses protected copper. Locks persist with board format 18 or a later
supported format, and board-kind clipboard format 3 (4 with explicit via intent),
which older builds refuse. Without active copper locks, the remaining authored
fields determine the board format. Undo/redo preserves geometry and copper lock
intent.

Placed-footprint lock metadata survives native split-document and packed-archive
round trips and is visible in inspection and typed board views. Active footprint
locks use board format 34 without arcs, or format 35 when both are present. Both
formats can carry reports and compatible earlier extensions. Removing locks
restores the format required by the remaining content. Fresh canonical encoding
omits false; Native Save can retain
an unchanged board document verbatim.
This is storage only: no footprint lock command, GUI toggle or edit protection yet.
Clipboard and diagnostic single-file codecs explicitly refuse active footprint locks.

DRC measures copper and board-edge clearance against the same rounded pad
contours as connectivity, avoiding false findings at empty bounding corners.
Exact clearance equality still passes, including half-nanometer radii. A reusable
engine clearance query now captures board/snapshot/revision authority and separates
conservative obstacle candidates from contour decisions; conflicting intended
memberships remain visible even at zero clearance.

Projects now use a fixed `project.json` entry point inside their working folder,
and packed projects use `<project-name>.pc`, a ZIP archive of the same documents.
The archive retains `manifest.json` with document sizes and SHA-256 hashes, using
`pcbcraft-container/3`. Working folders remain the form to commit to Git; project
locations and the first-save location workflow are unchanged.

Existing `project.pc` split folders and container-v2 `.pc.zip` archives open
without rewriting their files; their first Save upgrades them automatically.
Recent-project previews also accept these layouts. The explicit `pcbcraft-cli convert SOURCE DESTINATION` command optionally converts
previous split folders and container-v2 archives to a new folder or `.pc` package,
leaving the source unchanged. Renaming an old archive alone does not convert it.
Historical power, power-bar and ground annotations migrate to pinned native power
symbols, retaining names, positions, rotations and wire connections. Those sheets
and project metadata are updated on Save; unrelated payloads retain their bytes.
Standalone JSON/container-v1 projects remain unsupported.

New and converted projects use project/16 with a registered board folder, including
single-board projects. Supported flat `project.json` projects open unchanged and
migrate on first Save without requiring design edits. The journal moves the board
and updates its registry together, preserving board identity and physical bytes.
Successful layout adoption remains across Undo/Redo; subsequent unchanged saves
produce no diff. Foreign physical-data directories select an unused persisted
namespace rather than being claimed by the project.


Native libraries now support reusable part and category records, canonical typed
quantities and manufacturer/MPN records alongside symbols and footprints. Parts
Catalog placement pins the complete part dependency set, with optional package
and manufacturer selection. The part form edits typed requirements and reports
when a retained MPN no longer meets them. Symbol-only instances can also choose
external native footprints through the assignment form. Sources remain separate
from pinned project data, including after relocation or removal.

Multi-unit symbols share one logical part, reference and physical package across
sheets. Project format 15 carries native part selections, board format 17
preserves multi-pad/explicitly unconnected-pad mappings, and accepted baseline
format 2 retains those maps. Older builds reject these new formats. Existing
single-unit/native records keep their low-level encoding when unchanged; the
ordinary first-save board-folder migration remains in effect. These additions
are included in the unreleased 0.1.1 version. High-pin-count devices, KiCad import,
vendor APIs and general pad stacks remain separate work.

Each sheet now has a stable occurrence UUID, with one shared circuit use for the
existing hierarchy. Board projects store these records in `instances.json` beside
`board.json`; schematic-only projects keep them in `project.json`. Opening an
older project leaves it unchanged, and first Save persists deterministic
compatibility IDs without changing component references, values, package choices
or accepted board state. Creating the first board moves the same records in one
undoable action. Repeated sheet instances remain future work.

Named and explicitly promoted nets now have independent persistent UUIDs in a
sparse registry. Ordinary continuations retain their IDs, splits and merges
record lineage, and unresolved splits can be resolved through the shared
revision-checked `nets.promote` and `nets.resolve_ambiguity` commands in headless
or live MCP. Undo, reopen and first-board creation preserve the decisions. The
first record selects project/17 and board instances/2 in the existing folder/ZIP
layout; reading an older project does not promote its nets. There is no new UI,
and net classes and zones remain separate work.

On desktop, `pcbcraft <path>` opens a project folder, its `project.json` or a
`.pc` archive as the app starts, without a picker; the opened project enters the
workspace and joins recent projects. The path may be a symlink to a project
folder or archive; recent projects record its target. A startup open that fails reports the error
in the status bar, keeps Home usable and writes the same line once to stderr
when available. Windows GUI release builds need stderr redirection to capture
diagnostics. The launcher takes no options and at most one path, so a
usage error prints one line and exits before any window opens.

Equivalent loose units of a multi-unit part can now be fitted into open slots of
one package with `schematic.complete_packages` through headless or live MCP. It
changes nothing unless `scope` is `sheet` or `project`, and `dry_run` reports the
same transfers without editing. Connectivity, saved net and sheet identities and
authored wire routes are kept. Parts with a locked designator, no-connect intent
or a footprint that board review cannot yet retire are skipped. Applying is one
undo step. Read-only sessions refuse the command. Placement does not complete
packages, and automatic annotation remains in #45.
