# Manufacturing capabilities

## Available

- [Read-only fabrication ZIP review](../editor-guide.md#pcb-layout) in an independent workspace, with
  manifest verification, Gerber layer visibility, plated and non-plated round drill tool counts, and
  basic file-presence and outline checks through shared GUI and live MCP.

- **Output Setup** in PCB Layout and Manufacturing selects the Gerber layers, Excellon drill
  files, output name and coordinate origin before generation. Save the settings as a board
  recipe or generate a ZIP from the current draft. Gerber X2 supports copper, mask, paste, silkscreen and
  outline layers with aperture functions, including [poured copper zones](../pcb/copper-zone-outlines.md#fabrication-output)
  as conductor regions with exact arcs and [circular tracks](../pcb/circular-copper-records.md#gerber-export)
  as native circular strokes. The deterministic archive contains plated and, when
  present, [non-plated Excellon drill files](../manufacturing/drill-files.md) under portable names.
  Boards with [via protection](../pcb/via-protection.md#fabrication-output) open the mask only
  over uncovered via faces and add a `-Via-Protection.csv` schedule of protected vias.
- **Gerber X3 assembly layers** are an optional deliverable of the same recipe and
  `pcb.export_fabrication` configuration. They are generated from the board snapshot, origin
  and coordinate frame of the Gerber X2 and Excellon files, listed in the ZIP manifest, and
  reviewed in Manufacturing as **Top assembly** and **Bottom assembly** next to the bare-board
  files. See [fabrication through MCP](../manufacturing/fabrication-mcp.md#generate-fabrication-files).
- **Bare-board test netlist** (IPC-D-356A) as an option of the same recipe and configuration: one
  record per pad, via and unplated hole with its net, position, size, side and mask state. It is
  refused while the board and schematic differ. See
  [Bare-board test netlist](../manufacturing/test-netlist.md).
- **IPC-2581 revision C** through [`pcb.export_ipc2581`](../manufacturing/ipc-2581.md): one XML file
  with the board's layers, drilling, nets, placements and bill of materials, for Base or one
  assembly variant. There is no Output Setup entry for it yet.
- **Fabrication profile check** from **Analyze → Reports → Fab Check** in PCB Layout and through
  [`pcb.check_capability`](../manufacturing/fabrication-profile-check.md):
  a board against one fabricator's limits, without using or changing the board's rules.
- **Fabrication drawing** from **Output Setup** and through [`pcb.export_fabrication_drawing`](../manufacturing/fabrication-drawing.md):
  one vector PDF with the outline at a stated scale, its overall size, a symbol at every hole, the
  drill table and the stackup from Board Setup.
- **Assembly drawings** from **Output Setup** and through [`pcb.export_assembly_drawing`](../manufacturing/assembly-drawings.md):
  one vector PDF with a page per side with parts, showing the board outline, each part's mounting-side
  fabrication outline (or its courtyard, or else its pad, hole and slot bounds), reference designators as
  searchable text and notes from one chosen User layer. The bottom page is mirrored and titled as the
  view from below. Parts that Base or a chosen assembly variant does not fit are crossed out.
- [**DXF export**](../manufacturing/dxf-export.md) from PCB Layout's **Manufacture** tab and through
  `pcb.export_dxf`: the Board Outline, copper, mask, silkscreen, courtyard and drawing layers and the
  holes as DXF layers for mechanical CAD, in millimeters or inches, with exact arcs.
- **Print sets** saved with the project through [`pcb.set_print_set`](../manufacturing/print-sets.md)
  and drawn from **Output Setup**, command search, `pcb.export_print_set` and `pcbcraft-cli print-set`: one vector PDF with a
  page per entry, each with its own board layers, top view or mirrored bottom view, explicit
  `drawing:board` ratio or fit, and title block. The same project gives the same bytes.
- [`pcb.check_fabrication_connectivity`](../manufacturing/fabrication-mcp.md#check-connectivity-against-the-schematic)
  reads a fabrication package's copper plots, board profile and drill files and compares the
  pads they connect with the board's accepted nets. It reports opens, shorts and pads missing
  from the copper, or incomplete evidence when a required file is missing, the schematic and
  board are out of sync, the package is a panel of several copies, or the geometry is
  unsupported. Electrical contact comes from the geometry; Gerber X2 pin attributes only identify the pads. The desktop app's Manufacturing
  workspace runs the same check on an open package with **Check connectivity**; the browser
  disables it.
- **Gerber Viewer** under **Quick tools** on Home opens a PCBcraft fabrication ZIP in the
  Manufacturing review without a project. Single Gerber or drill files and ZIPs without a
  PCBcraft manifest are not supported yet.
- The embedded manifest records member byte sizes and SHA-256. Desktop saves one ZIP and the browser
  requests one download. [Fabrication through MCP](../manufacturing/fabrication-mcp.md) returns file
  text, the resolved origin and member integrity metadata. The [pad-opening query](../manufacturing/fabrication-mcp.md#inspect-a-pads-openings)
  reports resolved mask and paste openings (including windowed paste), provenance, analytic area
  and paste coverage for one placed pad and board side without generating files.
- **BOM table** from **Analyze → Reports → BOM** in both design workspaces, with or without a
  board: per part or grouped, for Base or a variant, sortable, and saved as CSV, TSV, XLSX or
  HTML; agents read the same rows with `project.bom` and the files with `project.export_bom`.
  Ranked [alternate parts](../automation/part-commands.md#alternate-parts) of a component get
  their own columns after its MPN. [BOM-only parts](../manufacturing/bom-and-placement.md#bom-only-parts)
  attached to a component, such as screws, get their own rows with their quantity.
  **Compare** lists what changed since another build or a BOM file saved earlier, with
  quantities, changed parts and renumbered designators apart (`project.compare_bom`).
  **Problems** lists missing and conflicting part numbers, wrong footprints and empty required
  fields, and goes to the part (`project.check_bom`).
  See [BOM and placement files](../manufacturing/bom-and-placement.md).
- **Board statistics** from **Analyze → Reports → Statistics** in PCB Layout: board size and area,
  thickness, holes by size, parts per side, object counts and the smallest track, drill, annular
  ring and clearance, saved as CSV or JSON; agents use `pcb.board_statistics`. The clearance
  leaves out zone copper. See [Board statistics](../pcb/board-statistics.md).
- **Board mass** from **Analyze → Reports → Mass** in PCB Layout: laminate, copper on each layer and
  the **Mass** field of each part, for Base or an assembly variant; agents use `pcb.board_mass`.
  See [Board mass](../pcb/board-mass.md).
- **Fabrication and assembly ZIPs through MCP**: `pcb.export_fabrication` and `pcb.export_assembly`
  take `format: "zip"` and return the archive the desktop export saves, as base64 with its
  suggested filename, in the open editor and in a headless session. See
  [the fabrication ZIP](../manufacturing/fabrication-mcp.md#get-the-fabrication-zip) and
  [the assembly ZIP](../manufacturing/bom-and-placement.md#mcp).
- **BOM and placement ZIP** from the BOM table's **Export assembly ZIP**
  and [`pcb.export_assembly`](../manufacturing/bom-and-placement.md): a per-part BOM, a grouped
  BOM and a placement CSV in one ZIP with a manifest, honoring do-not-populate and the BOM,
  pick-and-place and board exclusions. The export is refused until Update PCB has applied
  pending removals and package or pad-map changes.
- **Assembly variants** from **Analyze → Reports → Variants** and the `project.*_variant`
  commands: up to 128 named builds per project, no board needed, each choosing fitted or not
  fitted per part over Base, picked as the build in the BOM table and supported in
  `pcb.export_assembly` and `pcb.export_fabrication`. Fabrication records the variant UUID
  in the manifest and omits unfitted parts only from X3 assembly layers. Silkscreen
  and other bare-board files are unchanged, and so is paste unless `skip_unfitted_paste`
  asks for a stencil without the unfitted parts. See
  [assembly variants](../manufacturing/bom-and-placement.md#assembly-variants) and
  [fabrication through MCP](../manufacturing/fabrication-mcp.md#generate-fabrication-files).
- A named placement origin can be board zero, the outline's lower-left corner or a fixed point.
- Immutable [assembly profiles](../automation/board-commands.md#assembly-output-profiles) pin
  bottom-side conventions and per-definition rotation and centroid corrections. The commands
  support a read-only correction preview, digest-checked board adoption, retirement and Undo/Redo.
  The BOM and placement export can apply an adopted profile to the placement file, with the
  values the preview reports.
  Project format 36 supports up to 64 profile identities, 128 retained revisions and 4,096 corrections.
  Adoptions require board format 22 or a later compatible format.
- Read-only [`pcb.check_assembly`](../automation/board-commands.md#assembly-orientation-check)
  warns about declared polarized packages with neither an orientation mark nor a stated zero
  orientation. Footprint editor authoring, placement export and design-check waivers are not part
  of this check.

- [IPC-2581 stackup exchange](../stackup-ipc2581.md) supports revision C export and
  revision B/C import review through Board setup **Profiles** and MCP. Adoption
  uses ordinary setup Apply. External Dk/Df/Tg without a stated basis are reported,
  not stored. Strict schema validation and external-board qualification have not
  been run. This is not full-board IPC-2581 import/export.

## Remaining scope

- The manifest does not identify a board revision. Straight slots are routed in the drill files. A
  non-plated slot whose footprint enables a mask opening is drawn slot-shaped in Gerber solder
  mask; a plated slot gets its pad's mask aperture on each face where the pad opens mask, and that aperture can be smaller than the slot. The Outline (Profile)
  file carries only the board outline, not slot contours. Third-party archives and release
  comparison are outside this slice. The connectivity check treats every plated hole as a
  through hole.
  A profile management UI, and variant choices other than fitted or not fitted (such as a
  substituted value or part) remain open.

## Implementation notes

PCB Draw tools operate on the active visible layer: copper linework uses the
validated conductive-segment path, while non-copper graphics preserve physical
strokes through saves and clipboard operations. Standalone silkscreen text,
including text from KiCad import, uses the same strokes in Layout and Gerbers, and
[QR codes](../pcb/qr-codes.md) print the same squares in both.
Silkscreen, mask and paste artwork is included in the matching fabrication layer; documentation-layer
graphics remain native board content. [Gerber X2 copper exports](../editor-guide.md#pcb-layout)
include net and component ownership attributes and identify pins on outer copper.
A recipe-free [`pcb.export_fabrication`](../manufacturing/fabrication-mcp.md) call
can use neutral net names (`N1`, `N2`, …) without changing geometry or component
and pin attributes. Output Setup offers **Replace Gerber net names** for a
single ZIP. Both paths keep design names by default.
The Gerber profile plots each closed Board Outline contour as a separate loop,
including cutouts. Without footprint outline paths, Gerber omits open paths and
plots curved outline edges as native arcs. Any footprint outline path, even a
closed cutout, rules out curves in open or closed Board Outline drawings. With
an open footprint outline segment, all open outline paths must join into closed
loops. Gerber plots those loops, but export fails if even an unrelated outline
path has an unmatched endpoint. Manufacturing ZIP review displays curves as short strokes.
For exported pads, Gerber retains C flashes for round pads. R/O flashes require individually quarter-turn library and placement rotations
and nondegenerate resolved axis rectangles; R also requires a midpoint at the integer pad
center, and O requires matching width/height parity for integral capsule endpoints. Other
rectangles retain resolved regions; other obrounds retain approximate round-ended strokes
or equal-sided C flashes. Rounded rectangles that qualify for aperture macros flash with
circular corners; others use polygon regions. If a macro core needs a fill but its outline
could self-intersect and no exact fill is supported, export stops without a file set.
A collapsed tiny rectangle can emit a retraced path with zero area. Mask uses outer-layer pads without process
expansion. Paste inherited from the copper land excludes through-hole pads; an explicit
paste opening is exported on any pad, and a pad with
[windowed paste openings](../libraries/footprint-schema-v14.md#windowed-paste-openings)
writes each opening separately instead of its land: a flash at right angles,
otherwise a filled region for a rectangle and a round-ended stroke for an oval. Persistent layer/width/via controls stay visible across PCB tabs, with
routing in Layout and alignment in its Modify menu.

[Output recipes](../formats/native-project-storage.md#authored-output-recipes) can be saved,
inspected and undone through the shared command set. Output Setup can generate a metric
Gerber and drill package from unsaved settings or from a saved recipe. Run a saved recipe from
**Manufacture › Fabrication**, from Output Setup, or by passing its UUID to
`pcb.export_fabrication` as `recipe`. [Captured recipe runs](../design/multiboard-assembly-and-outputs.md#captured-fabrication-recipe-runs)
identify the captured project and creation time in their Gerber headers and record
provenance and DRC freshness (`clean`, `failed`, or `stale`) metadata. The
Manufacturing reviewer recognizes packages with selected outputs and checks the files they include.

On supported local Linux filesystems, save the recipe and choose **Output Setup → Publish as folder…**.
Choose a parent folder outside the open project. The app
[publishes the captured run](../design/multiboard-assembly-and-outputs.md#publishing-a-captured-run-as-a-folder)
to `<chosen folder>/<file stem>`. If a package is already there, you can confirm **Replace**.
Only an intact package for the same project, board and recipe can be replaced.

On Windows and macOS the action is disabled because the app cannot publish a folder atomically
while protecting file permissions. The web app omits the action. **Generate ZIP** remains available
on all platforms.
