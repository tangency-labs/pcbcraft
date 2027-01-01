# KiCad project, schematic and board import

PCBcraft can import a KiCad schematic as a new, editable project
([#60](https://github.com/tangency-labs/pcbcraft/issues/60)). The desktop importer and command line
load the root `.kicad_sch` and its child sheets, including repeated
occurrences of a source sheet. Headless MCP reads the same files with
`file.import_kicad`; its older text command accepts one
self-contained sheet. The desktop importer, the CLI and headless MCP also open standalone routed boards.

The import is exact or refused: a project it produces connects the same pins
the file describes. Anything that would change a connection, copper or
fabrication output refuses the whole import; appearance the native model
doesn't hold is left out and listed. Each attempt checks everything it can
and names every problem it finds, so one attempt shows what to fix (see
[What a refusal lists](#what-a-refusal-lists)).

## Running it

- **Desktop:** choose **File → Import…** or **Import…** on Home. Select **Choose file…**
  to open the picker, which lists KiCad projects, schematics and boards. A root `.kicad_sch` imports
  its schematic hierarchy. A `.kicad_pro` also finds its same-name board
  and imports supported board limits, default routing sizes and
  [net classes](#net-classes). If the
  schematic is missing, the picker asks where to find it. A standalone
  `.kicad_pcb` opens directly in PCB Layout. During conversion, the progress
  bar counts items in the current stage. Hierarchical imports also show
  completed sheets. Steps without a known total show a spinner.
  The editor opens
  a new unsaved project and shows the import report. Use **Save As** to
  choose its native location. **Expand** and **Copy report** include individual
  pad errors grouped in the compact view. Canceling or a refusal leaves the previous
  project open. Live MCP can use `file.import_kicad` with an absolute
  project, schematic or standalone board `path`. Use the optional absolute `board` path
  to pair a schematic with a matching board explicitly.
- **Headless MCP and agents, from files:** `file.import_kicad` in an editable
  `pcbcraft-cli mcp` session takes the absolute `path` of a `.kicad_pro`, a root
  `.kicad_sch` or a standalone `.kicad_pcb`, and an optional absolute `board` to pair
  a project or schematic with a board explicitly. Only the suffix of `path` selects how
  it is read, and a name that is neither `.kicad_pro` nor `.kicad_pcb` is read as a
  root schematic:

  ```json
  {"command":"file.import_kicad","params":{"path":"/absolute/path/Amplifier.kicad_pro"}}
  ```

  It reads the same companions and child sheets as the desktop and the command
  line, applies the same limits and refusals, and replaces the open project in one
  undoable step. The reply has the revision and the `report` of what was left out,
  also with `inspect: false`, so no dialog or second call is needed. A file that is
  missing or may not be read, or a refused design, returns an error and leaves the
  open project unchanged. Read-only sessions can't run it. Save the result with
  `file.save_as`. See
  [importing a KiCad project in headless MCP](../automation/headless-mcp.md#import-a-kicad-project).
- **Headless MCP and agents, from text:** `project.import_kicad_schematic` with `text` (the
  file's UTF-8 contents, at most 8 MiB) and an optional `name`. It replaces the
  open project in one undoable step and returns the revision and a `report` of
  what was left out, each entry with a description and a count, also with
  `inspect: false`. The `[{what, count}]` shape is stable; the descriptions are
  for people and may be reworded, so don't match on them. Read-only sessions
  can't run it. Headless MCP reads requests of up to 16 MiB, which holds a
  typical 8 MiB schematic once escaped as JSON; text that escapes heavily
  (many quotes, backslashes or control characters, or non-ASCII text from a
  client that escapes it) can exceed that, and the CLI has no such limit.
- **Command line:** `pcbcraft-cli import-kicad SOURCE DESTINATION` takes a `.kicad_pro`, root
  `.kicad_sch` or standalone `.kicad_pcb` and writes a
  new project folder, or a `.pc` package when the destination ends in `.pc`, and
  prints the report. Keep referenced files within the root schematic’s
  directory tree. Paths resolve relative to the sheet that declares them.
  Desktop and CLI imports accept up to 8 MiB per sheet, 32 MiB across distinct
  schematic files and 64 sheet occurrences. Repeated sheets count once toward the byte limit.
  The board source limit is 96 MiB.
  Existing destinations are never replaced.

Importing the same source files again gives the same project: the IDs the
import creates for the project, sheets, board, layers, fields and records
without a KiCad UUID are derived from the source content, so a second import
into a fresh destination writes the same folder names, file names and bytes.
A change to a schematic source file changes all of those derived IDs.

A change only to the board file, imported with the same schematic, leaves the
project, sheet and schematic IDs unchanged and keeps every board ID it doesn't
touch, so the saved files differ only where the board does
([#1110](https://github.com/tangency-labs/pcbcraft/issues/1110)):

| ID | Changes when |
| --- | --- |
| Board (and its folder name), rule set | The project ID changes |
| Layers, stackup, materials | The copper layers, physical stackup, finished thickness or use of adhesive layers change |
| Tracks, arcs, vias and zones with a KiCad ID | That KiCad ID changes; older 8-digit IDs count too |
| Other tracks, arcs, vias and zones; board drawings | That record's own content changes. Identical records are told apart by their order |
| Nets saved for zones, vias and net classes | The pad that identifies the net changes |
| Net classes | The project ID or the class name changes; a combined class follows the names it combines and their order |
| Footprint library pin | Any imported footprint, or the bytes (SHA-256) of a resolved 3D model, changes. Moving a footprint or track does not change it |

A standalone board import derives its project ID from the whole board text, so
there every derived ID changes with any edit. The guarantee covers imports into a
fresh destination: importing into an open session keeps that session's ID
allocation watermark, so IDs are never reused after Undo. IDs created by later
edits stay random.

Ordinary symbol pins that touch in the KiCad schematic keep their electrical
connection in PCBcraft. The import preserves their original positions and draws
no extra wire at the contact.

To import the matching board's embedded packages, routed copper, and board outline at the same time, use
`pcbcraft-cli import-kicad --board BOARD SCHEMATIC DESTINATION`. This pins the
converted footprints in the project, including front and back placements,
supported per-layer copper and process openings, plated slots and round
non-plated holes. The converter compares board and schematic connections by
terminal identity before writing the destination. Footprints explicitly marked
**Not in schematic** in KiCad, such as mounting holes and fiducials, stay on
the PCB without creating schematic parts or being removed by Update PCB.
Unsupported pad geometry, a board-only pad with an explicit net, or an
unmatched footprint without that designation refuses the import with a source
reference. A footprint that holds only drawings and text, such as a logo, is
the exception: when it has no schematic part and can't be converted, it is left
out and named in the report instead (see
[What a refusal lists](#what-a-refusal-lists)).

A standalone board keeps its footprint placements, outline, copper layers, pad
net assignments, tracks, arcs and supported vias. The project has an empty
schematic. Board nets remain assigned even when copper is physically disconnected,
and the native project reopens offline. Standalone copper zones are listed in
the conversion report. Circular tracks can be edited after import, within the
[limits for boards with arcs](../pcb/circular-copper-records.md#editing-circular-tracks-in-pcb-layout).

The board importer resolves solder-mask and paste clearances from the pad,
footprint and board setup, in that order. For board formats older than
`20240202`, a written zero in a pad or footprint inherits the next setting.
On later formats it overrides that setting. Paste combines its absolute
clearance with its relative clearance along each pad axis. Copper-derived
openings follow later copper edits when the clearances leave the copper shape
and size intact. Openings that differ from the copper land are pinned as native
geometry. Paste openings on plated through-hole pads are pinned even when they
match the copper. Pads on process layers only keep their written shape and size.
If a clearance closes an opening, the imported pad keeps the opening
omitted. The report names any non-plated hole or layered copper pad stack whose
clearance was left out. Round non-plated holes keep no mask opening of their
own, so the report also names one whose mask opening, after its resolved mask
margin, does not fit inside the drill. Circles, ovals, rectangles and rounded
rectangles are measured by their shape, so a square as wide as the drill is
named for its corners; chamfered and trapezoid pads are measured by their
bounding box, and custom outlines are always named. A margin the clearance note
already names is not reported twice.
Unsupported aperture geometry stops import with the
footprint, pad and process layer in the error.

The clearance rules were checked against KiCad 10.0.8 Gerber exports from
hand-written boards, including the two file versions at the zero-override
boundary. DRC on a pair of pads also confirmed that a zero copper clearance
inherits through board version 20240201 and overrides from 20240202. The
importer uses independently implemented geometry.

A custom SMD pad can use a filled straight-edged polygon or a union of filled,
unstroked straight polygons and rectangles. The result must have a single simple
outline that covers the anchor. A single polygon may have a stroke and up to 256
corners, which covers rounded corners plotted as short edges. A polygon with
more than 32 corners, or a concave one with a stroke, becomes native compound
copper with the same shape.
The converter preserves pad numbering, orientation and layer membership. Mask and
paste use the resolved process clearances where the native opening can represent
them. Unsupported geometry such as curved primitives, disconnected unions, or
a convex-hull clearance on concave copper stops import with a pad reference. A
convex outline that covers its anchor is its own hull, so it keeps that clearance.

KiCad's thermal-via footprints repeat the exposed pad on the face opposite the
part. That land imports as the opposite-face copper of a plated hole with the
same pad number and net whose own copper lies inside it, so each layer keeps its
written shape. Solder-mask and paste openings of both pads are kept on both
faces when one of them contains the other. The land's zone and thermal settings
then apply to that hole on every layer, including those it inherits from the
footprint, and the report says so. A surface pad on the opposite face without
such a hole, as on a card-edge connector, still stops the import.

A filled solder-mask, paste or adhesive polygon in a footprint imports with up to
256 corners. Beyond 64 corners it becomes several native drawings that cover the
same area. A footprint holds up to 512 of these, shared with its other mask,
paste, adhesive, user-layer and copper drawings. Those are placed first, wherever
they stand in the file, and a polygon whose pieces no longer fit is left out and
reported. Ordinary silkscreen, fabrication and courtyard drawings are stored
separately and take no room from them.

Copper drawn across the pads of a declared net tie imports with the tie. When
the copper also reaches pads the tie doesn't list, the copper is kept, the tie
is widened to those pads and the report names the footprint. If two ties would
then share a pad, both stay as declared and that copper is left out. KiCad's own DRC
reports such a pad as a short, so correct the net-tie pad group in the source
footprint if the connection is intended.

KiCad gives each pad of an unconnected pin its own net, such as
`unconnected-(J1-SHIELD-PadS1)_2`. These pads import as one unconnected
terminal. Pads that share a number but belong to other different nets stop the
import.

Board-only logos can carry supported stroke artwork. Footprint artwork holds
outlines only, so the filled silkscreen polygons and rectangles of a board-only
footprint, such as those of KiCad image-converter logos, become
[board silkscreen polygons](#board-silkscreen) at their placed position. They
keep their written face and accept a zero stroke, any number of corners up to
the board drawing limits and non-convex outlines. They no longer move with the
footprint. The report names the footprint and counts the polygons. A board-only
footprint left with no supported pads, holes, artwork or outline paths is left
out and named in the report; the rest of the board imports. Filled silkscreen
on a footprint that belongs to a schematic part is still left out and reported.

The project library shows pinned items under **Schematic symbols** and **Board
footprints**. The footprint rows use source package names and list the
placements that use them. The project carries the definitions for offline use.

Supported footprint lines, rectangles, circles, polygons, arcs and stroke
text on user layers stay on the footprint. Standalone `${REFERENCE}` and
`${VALUE}` text follows the placement’s live designator or value. Closed
shapes can retain a solid fill without an outline stroke. Board-visible artwork
creates corresponding user layers in PCB Layout, while private artwork stays
in the Footprint Editor. Footprint arcs use the native whole-degree arc
representation.

Closed contours written on a footprint's KiCad `Edge.Cuts` layer follow the
footprint onto **Board Outline**. The combined board profile determines which
contours supply the exterior and which are enclosed cutouts. Line segments and converted curves use the
same contour assembly as board-level outline geometry. A cutout's complete
contour must stay inside the board profile for copper pours, 3D, and
fabrication to use it. Open footprint paths can complete the board profile
when their endpoints meet the other outline paths at the placed coordinates.
The importer reports an unresolved profile so it can be corrected in Layout.

Centered non-plated oval drills retain their finished width, length, centre and
angle as mechanical slots. Fabrication writes the slots to the non-plated
drill file as linear routes, using [Ucamco XNC 2021.11 §§3.6–3.12](https://www.ucamco.com/files/downloads/file_en/452/xnc-format-specification-revision-2021-11_en.pdf#page=15).
Footprint and board previews show the finished capsule, and the 3D substrate
subtracts the same opening. A requested mask opening that matches the slot
is retained for its original face. Import refuses a nonzero solder-mask margin
for a masked non-plated slot because the native slot aperture uses the finished
drill size. The import report identifies other mismatched mask geometry.

Single-axis trapezoids and pads with straight chamfers retain their copper
contours as native polygons. Those contours also carry through to inherited
mask and paste openings. Pads with both rounded and chamfered corners still
require mixed curve support.

The report names footprints whose artwork was left out and lists omitted
manufacturing settings.

KiCad can leave out a plated pad's copper on layers where nothing connects
(`remove_unused_layers`). PCBcraft keeps a pad's copper on every layer the pad is on, so the
import adds it back. The report names those pads, up to 100 in one entry, and the layers.
Check tracks that run close to those holes: the design check reports any that are now too
close, and a track of another net that touches the added copper stops the import with the
pad's name. A board with too much copper near those pads to work this out gets only a count of
them, and no pad's name when the import stops.

The converter preserves straight tracks, circular tracks and through vias with
their source positions, sizes and copper layer assignments. Routed copper gets its
net from the pads it reaches. The import checks those contacts against the KiCad
net records. For an island without a connected netted pad, a through via can hold
the matching schematic net as an explicit assignment. The import reports
remaining copper without recoverable net intent, including copper whose
connection may depend on a zone. A conflicting copper connection,
an unsupported via span or an arc that cannot be represented within native
precision stops the import with the routing record's address.

Open the imported board in PCB Layout to inspect its tracks and vias, toggle
layers, and use Fit. Circular tracks can be picked and edited too.

Board-level Edge.Cuts lines, rectangles, polygons, arcs, and circles become
closed drawings on Board Outline. The importer joins paths at their written
endpoints and keeps nested cutouts as separate contours. It reports when it
joins a mutually unique pair of endpoints separated by at most 5 µm, and refuses
other open, branched, touching, or crossing boundaries. Native outline drawings
use straight segments, so curved edges become chords with a 10 µm tolerance
before endpoint repair. Unsupported footprint-local Edge.Cuts records stop import
with the source footprint reference.

The stackup preserves the source copper layer order, declared finished thickness,
and supported copper and dielectric thicknesses. For core and prepreg entries,
it also preserves material names and declared Dk/Df values. Measurement
frequency and method remain unspecified when the board supplies neither.
A single prepreg entry maps to one native entry without inferred stock
thickness. When several plies fill one dielectric gap, the importer adds their
thicknesses if all are known. It retains matching material and electrical
values and reports any differences, along with omitted coating details and
manufacturing options. A detailed stack that conflicts with the
copper layer order is refused. Missing physical dimensions stay unspecified.

### Net classes

Choosing a `.kicad_pro` imports its named net classes and assigns them to the board's nets,
so the design check applies each class's clearance. A class keeps its clearance, and its
track width, via diameter and via drill become the preferred routing sizes. Sizes below the
board's own minimums are raised to them. A clearance or size outside PCBcraft's limits is left
out, so the class doesn't set it, and the report names it. `Default` becomes the board's default
rules.

Only a chosen `.kicad_pro` brings these classes and the board limits. A `.kicad_pcb` alone, or a
`.kicad_sch` with a board, gets PCBcraft's default rules, so the design check can miss spacing
that the KiCad project refuses, or report spacing that it allows. The import report says so and
names a `.kicad_pro` of the same name next to the board. Importing that file instead brings its
rules, together with the schematic and board of the same name, so the report advises it only
when those are the files you chose. The project's board is the one with a lowercase `.kicad_pcb`
extension: on Linux, `Main.KICAD_PCB` is a different file, so choosing it brings no such advice.

Nets are matched by their KiCad names on the board, from the exact assignments and the
patterns in the project file. A pattern works as a `*`/`?` wildcard, as a regular expression
and as a bus name such as `D[0..7]`. The report names a pattern that uses an expression the
import can't read, such as `(A|B)_.*`, because it may cover more nets than were assigned. It
also names the classes whose patterns take too much work to compare with the net names.
Without a board, the classes are created and the report says their nets weren't assigned.

KiCad orders the classes of one net by priority and takes each value from the first class
that sets it. PCBcraft's classes have no order and the largest clearance applies. When the
two would differ, the net gets one combined class with the values KiCad uses, named after
its classes in that order, such as `Hi + Lo`, and the report says so. Later edits to `Hi`
don't change it. A project that already holds 256 classes has no room for a combined one, so the
net keeps its separate classes: the largest clearance applies, their routing sizes can conflict,
and the report says so.

A class clearance below the board default can't loosen it, so those nets keep the default
and the report names the class. Differential-pair and microvia sizes are left out. A net
with a single pad and no name can't hold a class and is counted in the report.

### Silkscreen clearance

Choosing a `.kicad_pro` also carries the board's minimum silkscreen clearance into the board's
silkscreen settings, so the design check measures silkscreen to pads and solder-mask openings
against the source board's limit, 0 included. A project file without the setting keeps
PCBcraft's 0.25 mm. A value that isn't a distance from 0 to 10 mm is left out and reported.

### Project library

**Project → KiCad import** groups symbols, footprints, generic parts,
orderable parts and linked or embedded 3D models by type. Selecting the
collection shows **Generic parts** when available. Choose **All** in the
type filter to see every record. For each assigned component,
the generic part links the symbol, package and pin map. When the imported
fields identify both a manufacturer and a part number, an orderable part
links that purchasing information to the generic part and package. An
incomplete or conflicting identity stays in the imported fields.

Select a symbol, footprint, generic part or orderable part and choose **Edit**.
**Save to project** adds a revision to the project library. Save the project
to keep those edits on disk. Existing placements keep their original revisions
until you review compatible updates under **Updates**. Imported generic and
orderable parts describe the original assignments. Editing those records
does not change the purchasing fields on placed components.

With **KiCad import** selected, new symbols, footprints and generic parts
also save to the project. **Edit copy** starts a separate draft for reuse in
another library. A footprint with one STEP body can switch to another
project model. The chooser leaves multi-body models and unsupported
appearance settings intact by refusing the edit.

Identical symbols and footprints share a row listing their references under
**Used by**. Standalone footprint previews turn value and reference labels
upright while the board retains its original lettering and placement IDs.

### STEP models

On desktop, select **Embed STEP models** before choosing a project or board
if you have permission to copy its models. The project keeps one copy of each
distinct STEP file, so the 3D view can show the parts after you move the
project to another computer. Leaving the box unchecked keeps the source
references and avoids adding model bytes. The CLI and live import command
also link models. PCBcraft records each resolved file’s SHA-256, byte count
and media type. The import report counts resolved stock references separately.

When you reopen the project, PCBcraft checks linked STEP files against
their saved identities. It skips missing or changed files and keeps their
library entries. For relative links, keep the model folders beside the
archive or inside the native project folder. Stock links use the remembered
folder or the current machine’s KiCad settings. A one-time override lasts
only for that import. Home thumbnails use embedded models only.

The importer looks for relative paths and `${KIPRJMOD}` under the board's
folder. Under **KiCad 3D model folders (optional)**, select **Browse…** or enter
an absolute path, and use **Add folder** for up to eight folders, such as the
stock library and your own. They are searched from the top, and the first folder
that holds the model is used. Leave them blank to
discover the paths saved in KiCad’s versioned `kicad_common.json` preferences. PCBcraft reads
absolute paths in `environment.vars` whose names end in `_3DMODEL_DIR`,
including custom names such as `TEAM_3DMODEL_DIR` only when embedding.
For each name, the newest
numbered configuration that defines it takes precedence. If a stock variable
such as `KICAD9_3DMODEL_DIR` or `KICAD_3DMODEL_DIR` has no saved mapping,
PCBcraft checks the matching process environment variable.

For stock models, enter the folder containing the `.3dshapes` directories. A
stock model that none of the folders hold still uses KiCad's configured paths.
Custom variables keep their own folders.

Parts placed from a personal library often name their model by an absolute path.
PCBcraft doesn't open that path. It looks for the last parts of the path, longest
first, inside the folders you chose, so add the folder that holds those models.
This also finds a library that has moved or comes from another computer.

A reference to a `.wrl` file uses the `.step` or `.stp` file of the same name
when there is one. Boards made in KiCad 9 and older name stock parts this way,
while the KiCad 10.0.9 library holds only the STEP files. When embedding finds no
STEP file it can copy, the `.wrl` file stays linked.

**Use these folders by default** saves the list after a successful import. An
older PCBcraft version reads only the first folder, and drops the others if it
saves its preferences. Live
imports and reopened projects then use it as well. Each import asks separately
before copying models. On the command line, repeat `--models FOLDER` before the
source.

Configured folders can include network shares accessible to your account.
Only `.step` and `.stp` files are embedded. Absolute model paths,
parent traversal and symbolic links below the selected roots remain unresolved.
This also applies to reference-only imports, even for links pointing inside
the folder. Use a direct path to the file instead.

Selecting a generic or orderable part with one resolved STEP model shows
its preview and whether the model is linked or embedded. Select a filename
to inspect that model. Open **Project → KiCad import → 3D models** to preview
files and see which footprints use them. The project lists identical files
once, while each placement retains its own scale, rotation and offset.
In the import report, **Expand** makes room for longer entries and
**Copy report** includes all entries, even those outside the visible area.

STEP rendering and embedding are limited to 8 MiB per file. Embedded models share a 256 MiB
project budget separate from reference images. An import also reads at most
256 MiB of source models, including files on omitted footprints. The report
counts missing or oversized files as unresolved and continues importing the
board. The 3D preview fits missing edge curves within the model’s tolerance
when possible and skips unreadable bodies. Hidden bodies stay hidden, while
partially transparent bodies render opaque.

Saved projects keep the original references. If a packaged STEP file goes
missing or fails its hash check, the board still opens without that model.
Older builds may reject projects saved with linked or embedded footprint models.

### Board silkscreen

Simple board-level silkscreen polygons keep their coordinates, face, fill, and
supported stroke. A stroke-free polygon with cutouts linked by retraced edges
becomes simple filled pieces that leave the cutouts clear. If rounding leaves
a linked contour invalid, the importer can retry after collapsing edges up to
2 nm long. A filled polygon whose outline is thinner than the 0.01 mm minimum
keeps its fill without the outline. Successful repairs and unsupported contours
appear in the import report, which names the footprint for polygons that came
from one.

Lines, arcs, rectangles and circles drawn on the board's silkscreen import as
board drawings with their face, position, stroke and fill. An arc stays an exact
arc when a circle with a whole-nanometre centre fits it, as nearly all do. Other
arcs and filled circles become short straight pieces within 10 µm. Dashed or hatched styles,
rounded rectangle corners, curves, and shapes past the board drawing limits are
left out. The import report counts both by kind.

Standalone regular stroke text on either silkscreen face imports as editable
board text, preserving its anchor, rotation, size, justification, and mirror
setting. When board editing is enabled, select a label in PCB Layout to edit
its content in Properties or drag it to move it. The circular-track restriction
above also applies to label selection and editing. Layout and Gerber export
both draw the PCBcraft Technical stroke font. The import report identifies
omitted text boxes, custom fonts, stylized or hidden text, and text on other artwork layers.
Overbar (`~{RESET}`), superscript (`V^{2}`) and subscript (`V_{out}`) formatting
are preserved as editable expressions and rendered in supported text surfaces.
See [document text expressions](text-expressions.md) for variable lookup and limits.
Standard footprint reference text on the mounting-side silkscreen imports as
an editable printed reference. It follows the footprint and appears in Layout,
3D, and Gerber export. It uses the PCBcraft Technical font and retains the
source anchor, height, stroke width, justification, and whole-degree rotation.
A visible reference is also the imported footprint's default reference, so a
library copy of it keeps Generate silkscreen reference on, with its preview
centred where the source reference was printed.
Hidden references stay hidden in print. The report identifies reference styles
or faces the native printed reference cannot represent.

Text on Edge.Cuts is an invalid outline record. The report also covers other
unsupported board graphics, omitted via treatments, and circular-track locks.

Supported copper zone outlines become editable native zones on their declared
copper layers. KiCad zones spanning multiple layers become one outline per
layer, sharing a net resolved through verified schematic pad membership.
The importer preserves priority, clearance, thermal gap and spoke width, pad
connection style and island removal. A zone clearance of zero imports as unset,
so the design rules set the spacing in both programs. An outline that crosses or
retraces itself imports without the stray loop when that loop fits within the
zone's minimum fill width, and the report names the zone. A retrace drawn in
short steps counts by its full extent. A larger crossing leaves the zone out. KiCad island removal mode 0 (or no mode)
removes every isolated island, and mode 1 keeps them all. Mode 2 removes only
isolated islands smaller than `island_area_min`, read in mm²; it maps to the
native [unconnected-island area limit](../pcb/copper-zone-outlines.md#island-removal),
so connected islands are kept whatever their size. A hatched zone keeps its line
width, gap and angle as a native [hatched fill](../pcb/copper-zone-outlines.md#hatched-fill);
the report names its border, smoothing and minimum opening settings as left out,
and a moved grid origin (`hatch_position`), because the native grid starts at the board's zero point.
Solid zones take the native zone and vertex capacity before hatched ones, so
when a board exceeds it, hatched zones are left out first. The report names skipped zone
records, including unsupported keepout rules, invalid outline cutouts,
through-hole-only thermal connections, and mode 2 zones without an
`island_area_min` value or with one above 1 m².

Enclosed outline holes stay attached to their zone and remain free of that
zone's copper after reopen and refill.

Copper-pour keepouts preserve their polygons and copper layers, and refill
leaves those areas clear. When the same rule area also restricts tracks,
vias, pads, or footprints, the import report names the additional
restrictions it could not preserve. Inspect imported rule areas through the
board's `pour_keepouts` field in `project.inspect`.

A zone's minimum fill thickness becomes its
[**Minimum copper width**](../pcb/copper-zone-outlines.md), so the pour drops the same thin
necks and slivers. Thermal spokes, including a pad's narrower spoke-width
override, are drawn at least that wide, so the trim keeps each pad's thermal
connection. A value outside 0.01–10 mm, or one that is not a single
non-negative length, is reported and left out; the zone itself is still imported.

The import carries authored intent. Cached KiCad fill and outline smoothing are
reported when omitted. When every imported zone layer
has a usable cached polygon and the board fits the verification limits, the
importer recalculates a temporary native pour with PCBcraft's own
[fill rules](../pcb/copper-zone-outlines.md). It compares each island’s contacts with pads, vias, and both straight and
circular tracks, along with the resulting physical copper connections. It names
zones when the comparison is unavailable or differs. The importer
reports whether it collapsed contour edges up to 10 nm long to make the
reference usable by the geometry kernel. A match
covers contacts and connections for this snapshot and the geometry actually
compared. Clearance and manufacturing checks are separate. The source polygons
and temporary native pour are both discarded.

The desktop, the CLI and headless `file.import_kicad` resolve child sheets from
the local filesystem and can import a matching routed board at the same time. The
browser editor does not open KiCad projects. The headless text command
`project.import_kicad_schematic` remains limited to a self-contained sheet.

A symbol pin placed directly on a sheet pin or hierarchical port requires a
wire between separate endpoints before import. The importer reports the source
file, sheet occurrence, and contact coordinates.

## What is imported

| KiCad | PCBcraft |
| --- | --- |
| Symbols in the file's `lib_symbols`, including ones that `extends` another | Native definitions pinned in the project under a library `kicad-…` named by a digest of the converted symbols (so different imports never claim one identity for different content; the `kicad-` prefix is a naming convention, not reserved), with the library name *Imported from KiCad* and license `NOASSERTION`, since a design's embedded symbols carry their own terms |
| Units 1 to 32 and the common unit 0 | One native unit per KiCad unit (`main` for single-unit symbols, else `a`, `b`, …), each with the common pins and drawing |
| Pins, with electrical type, name, number, length, direction and inverted/clock marks | Terminals at their exact coordinates with integrated pin appearance. `free` pins become `unspecified` |
| Alternate functions of a pin, and the one chosen on a placed part | [Alternate pin functions](../libraries/symbol-schema.md#alternate-pin-functions) with their names and types, and the part's choice, so electrical checks use the chosen type. Up to 16 functions per pin, on pins drawn with a lead; names are trimmed to 32 characters. Other functions are left out and reported, and a part that chose one keeps the pin's own function, reported by part and pin. A part has one function per pin: when its units show a shared pin differently, the first placed unit's function is kept and reported. A project holds 4,096 chosen functions; parts past that keep their own and are reported, as are all functions of a symbol that only exceeds 1 MiB with them |
| Distinct pins at one connection point within a unit | A shared electrical contact in `pcbcraft-symbol/7`, preserving each terminal ID |
| Symbols with a pin more than 100 mm from the origin, such as tall single-unit microcontrollers | [`pcbcraft-symbol/8`](../libraries/symbol-schema.md), which holds pins, pin leads and drawings up to 500 mm from the origin. Symbols whose pins fit 100 mm keep their format and its 100 mm reach, so drawings beyond it are left out and reported |
| Pinless units and symbols | Drawings without electrical terminals. Pinless units and pins outside the legacy grid or offset use [`pcbcraft-symbol/6`](../libraries/symbol-schema.md) |
| Placed symbols, rotated by quarter turns and mirrored | Placed parts and units in the same pose |
| References and units from the instance records (KiCad 7 and later) or `symbol_instances` (KiCad 6) | Part references; units of one reference share a part. A unit placed twice under one reference (a copy) becomes a second part with a new reference, as do unannotated (`R?`) and invalid references; each is reported |
| Value, Datasheet, Description and other fields; DNP, in-BOM, on-board, exclude-from-simulation and in-position-files flags (each as the placed symbol says) | Value, standard and custom fields, and the part's fitting attributes. Reference and Value retain their visibility, position, size, horizontal alignment, and supported rotation; *in position files: no* becomes *exclude from position files*. The Footprint field is kept as a `KiCad footprint` field; assigning footprints is separate work |
| Power symbols | Schematic markers whose power terminal joins the global net their Value names. They are excluded from PCB package review and the BOM. In a hierarchy, KiCad 10’s local power symbols use sheet-scoped named anchors. The standalone import reports conversion of a local power symbol to a global one on its single sheet. Power flags (`PWR_FLAG`: a power symbol whose one pin is a power output) only drive KiCad's electrical rules check and are left out, reported. A wire that only led to a flag goes with it, up to the next pin, label or wire, and so does a label then left on nothing, unless it is all that joins a name on its sheet to the global net; the report counts both. Flags sitting on crossings without a dot, so that alone or together they join those wires, refuse the file instead |
| Child sheet symbols, parent pins and hierarchical labels | Native sheet occurrences, exact parent pin positions and separate child-side anchors. Repeated labels on a child port become local anchors for that port. A sheet symbol narrower than 10.16 mm or shorter than 7.62 mm, the native minimum, is enlarged to it from its top-left corner, and the report names it with its old and new size. Pins keep their edge and their offset along it; a pin on a right or bottom edge that grew moves out with the edge and gets a short wire back to where its source wiring ends. When that wire would touch a wire, symbol pin, label, junction, no-connect mark or sheet pin not already on the pin's source net, the file is refused, naming the sheet symbol and pin, so that enlarging never changes the connections. The check connects each sheet's wiring once for all its moved pins and refuses the file as too large past a fixed amount of work. The report also says when the grown symbol covers other items on its sheet, kept text and text boxes included |
| Wires, junction dots, local and global labels | Native wire routes, junctions and net labels with their source text size; a global label keeps its [shape](net-labels.md#global-label-shapes), and one with an unknown shape is placed with the plain outline and reported |
| No-connect marks on pins or wire ends | No-connect intent on that terminal or wire end |
| Buses, 2.54 mm bus entries and local labels on a bus | [Buses, bus entries and bus labels](net-labels.md#bus-wires-and-entries). An entry's bus end is whichever end lies on a bus. None of them joins a net, so the import's net check runs without them |
| Sheet text and text boxes | [Text notes](sheet-text.md), one per KiCad text, multi-line text included, with the source position, quarter-turn rotation, letter height and horizontal alignment. A note's lines are 1.61 letter heights apart, KiCad's stroke-font pitch, and top, centre or bottom justification places the whole block: the note is anchored on its first line with text, and blank lines before and after it keep their space. A text that one note can't hold (more than 64 lines or 2048 characters after wrapping) or whose later lines reach past the schematic area is split into one note per line at the same places and reported as "multi-line sheet texts split into one text note per line". A text box's text is anchored inside its margins, or on its centre when centred, and wrapped at spaces to its width; its border is left out. A box written in the older corner form, `(start ...) (end ...)`, imports as KiCad upgrades it: anchored at its start corner and sized to its end corner, in either order. The margins stay on the box's own sides when the box is turned or its size is negative, and default to half the border width plus 0.75 letter heights. Lines longer than a note's 128-character line limit wrap at spaces within the same note; a line that fits keeps its spaces as written. Hidden or slanted text, heights outside 0.1–10 mm (resized), lines outside the schematic area and lines past a sheet's 256 notes are reported |
| Sheet polylines and rectangles | [Sheet drawings](sheet-graphics.md) at the source coordinates with their stroke width (0 takes the native 0.1524 mm default) and dash or dot pattern. Repeated points are dropped. Dash-dot patterns become dashed, fills are left off, widths outside 0.01–2 mm are resized and polylines over 64 points are split into lines sharing their end points; each of these is reported. Drawings without length, width or height, outside the schematic area or past a sheet's 1024 drawings are left out and reported |
| The paper (`paper`), A4 to A1, landscape or portrait | The sheet's paper and orientation, its top-left corner at the origin the file measures from, so the drawing sits on the paper as in KiCad |

## What a refusal lists

A refusal starts with `This KiCad schematic can't be imported exactly:` or
`This KiCad board can't be imported exactly:`, then names each blocking problem
on a `- ` line, addressed by its sheet file and instance path, footprint and pad,
or routing or Edge.Cuts record. Up to 20 are named, then how many more there are
("and N more"). Checks that need the refused items, such as comparing the
board's connections with the schematic's, are named on a `Checked once these
are fixed:` line. When the import would also leave anything out or change it, a
`These don't block the import; they would be left out or changed:` line follows,
with each item on a `left out or changed: … (N×)` line, as the CLI prints the
report of a finished import. The desktop shows the same text in the import
dialog, and MCP commands return it as the `invalid_params` error message. A
size limit (`cap_exceeded`), an unreadable file, a missing sheet file or a sheet
cycle stops at once instead.

Every sheet of a hierarchy is checked, and a source file used by several sheet
symbols is named once for each distinct set of reasons. Every footprint, pad,
routing record and Edge.Cuts record of a board is checked as well. Problems in
the sheet structure itself, such as a sheet pin without its hierarchical label,
still stop at the first, since the sheets can't be checked without it; that
refusal also names any content the reader couldn't read in each file. With
`--board` or a `.kicad_pro`, a refused schematic doesn't hide the board's own
problems: the board is checked without the schematic's parts, and its refusal
follows the schematic's, led by the board file. It names pad, drill and aperture
problems, routing and Edge.Cuts records, the copper stack and repeated
references. What needs the schematic's parts, such as which part owns each
footprint and the board's connections and copper zones, waits, and its
`Checked once these are fixed:` line names the connections between the board
and the schematic. When nothing on the board blocks on its own, it says so.

What blocks and what is left out:

| Item | Effect |
| --- | --- |
| Anything that changes a connection: the reasons below, a pad or routing record that can't be converted, a board net that disagrees with the schematic | Blocks |
| Copper, holes, slots, solder mask, paste, adhesive, board outline and stackup that can't be represented | Blocks |
| A footprint holding only drawings and text (no pads, holes, outline, rule areas, or drawings on copper, mask, paste or adhesive, even ones the import can't draw) and no schematic part, that can't be converted, such as a logo with an empty or unmatched reference | Left out, named in the report |
| Such a footprint whose reference a schematic part claims, or that repeats a claimed reference | Blocks |
| Footprint drawings on a user layer the board can't add | Left out, counted per footprint |
| Sheet drawings, board text boxes, unsupported text styles and other appearance listed below | Left out, reported |
| A drawing past its corner limit or outside native limits: a board silkscreen polygon over 2048 corners, a footprint drawing over its limit (2048 for filled silkscreen, 256 for filled solder-mask, paste and adhesive, 64 for other polygons) | Left out, reported |

## What refuses a file

- Anything the reader couldn't read that can carry a connection: a pin without a
  number, a wire, junction, label or symbol out of range, a wire or bus whose
  point list holds anything but points, a symbol unit whose name gives no unit,
  a pin outside a unit, or an item, library-symbol setting or symbol-unit item
  it doesn't know. Of a placed symbol's settings only its body style is checked;
  other settings the reader doesn't know are not checked yet.
- A placed symbol, power flags included, that shows another body style than the
  normal one. KiCad 10 writes the style shown as `body_style`; for a style the
  library symbol doesn't have, KiCad 10.0.8 connects none of the normal style's
  pins, so importing them would invent connections. Only the normal style's
  pins are read, so any other style is refused. Saved KiCad 8 and 9 schematics
  use `convert` for this selector. Both spellings must specify a single positive
  integer, and a symbol with both spellings or repeated selectors is refused.
  Without a selector, the symbol is read as showing the normal style.
- A KiCad 10 library symbol whose `body_styles` setting says anything but
  `demorgan`, such as named custom body styles. The message names the setting
  with its value. `(body_styles demorgan)`, which KiCad 10 writes for a symbol
  with a De Morgan body, is read: such a symbol imports its normal body while
  every part placed from it shows the normal body (see below).
- A placed part whose hidden pin is set to a power input alternate function, which
  KiCad 10 joins to a net named after the pin.
- Parts that join their own pins: a library symbol with a KiCad 10 jumper pin
  group of two or more pins, or with *duplicate pin numbers are jumpers* set
  (even if no number repeats), including through `extends`. The message names
  the part and the joined pins.
- A wire end or a pin that lies on another wire's middle with no junction dot
  or label there. KiCad leaves it unconnected (its netlist keeps it apart and
  its ERC flags it), while a native wire joins what lands on it. The message
  names the point, and for a pin its part and number. Adding the dot in KiCad,
  or moving the end, makes the file importable. Two cases still import: wires
  that overlap along the same line, and a point where another wire on the
  crossed wire's line also ends.
- Bus forms with no exact native counterpart: diagonal buses, buses that
  collapse to one point, bus entries other than 2.54 mm along each axis, labels
  on a bus that aren't vector names such as `D[0..7]` (bus groups like
  `{SDA SCL}` included), global labels on a bus, labels with a vector or group
  bus name that aren't on a bus, and buses carried by hierarchical labels or
  sheet pins: one with a vector or group bus name, or one that lies on a bus.
- Missing sheet files, cycles, conflicting occurrence records, and parent pins
  without a matching child label. Sub-sheets or hierarchical labels supplied
  through the single-sheet headless command also fail.
- Diagonal wires, and symbols turned by other than a quarter turn. Every
  diagonal wire piece is named by both its ends, in file order (wire by wire,
  then along each wire), so all of them can be fixed in one pass.
- One name used by more than one kind of named marker (local label, global label,
  power symbol, local power symbol), such as a global label `+3V3` beside a
  `+3V3` power symbol.
  PCBcraft joins every marker of a name on a sheet; KiCad's rule across those
  kinds isn't confirmed. A local label beside a power symbol of the same name
  imports: KiCad 10.0.9 netlists join the two on that sheet, and keep the label
  a separate net on a sheet without the power symbol.
- A pin that several units of one part share, wired to differently named nets on
  those units: say, unit A's copy to `V1` and unit B's to `V2`. KiCad keeps the
  two nets apart and reports an electrical-rules error, but the part has one such
  pin, so importing would merge them. The refusal names the part, the pin and
  both nets. A local label names a different net on each sheet. Units whose nets
  have a name in common still import. So do those where one net or neither is
  named, joined into one net although KiCad keeps them apart.
- In a file that doesn't say it comes from KiCad 8 or later (through its
  `generator_version`), a power symbol whose Value differs from its power pin's
  name: KiCad 6 and 7 name the net after the pin, KiCad 8 and later after the
  Value, as the import does. Power symbols whose two names match import from any
  version.
- A power symbol whose Value, its net name, isn't a valid one-line Value of at
  most 64 characters. Other Values are shortened or fall back to the symbol's
  default, reported.
- Symbols the native format can't hold exactly: pins more than 500 mm from
  the symbol's origin on either axis, pin
  numbers other than 1 to 8 letters, digits, `+`, `-` or `_`, a number with a
  different name or type in different units, more than 32 units, hidden power
  pins on ordinary symbols, which KiCad joins to a net by name, and, in a symbol
  that doesn't declare `(body_styles demorgan)`, an alternate (De Morgan) body
  style that places, names, types or hides pins differently from the normal one,
  or whose pin names are too long (over 512 bytes) to compare. Such a file may
  not say which body a part shows, so the two must connect alike.
- More than 1,000 placed symbols (this slice's own limit; a sheet holds 4,096),
  4,000 straight wire pieces, 256 labels or 4,096 native wires, for now: the import runs every placement and wire through the ordinary commands
  and can't be cancelled, so this slice keeps it within seconds, and a sheet holds
  at most 256 named labels and 4,096 wires. Symbols may also take at most
  2,000,000 points of conversion work in all, counting a common part once for each
  unit it is drawn in: each drawing costs its points, each text, pin and alternate pin function one, and
  reading a symbol one per unit and pin it has.
  Drawing beyond a unit's 256 entries is left out unconverted and costs nothing,
  except a long polyline that crosses the limit, which costs all its points.
  The converted symbols may come to at most 32 MiB less 64 KiB as native documents,
  and one symbol to 1 MiB, the library loader's limits. These refusals use the
  `cap_exceeded` error code, except a single oversized symbol, which is refused by name.
- A symbol both mirrored and turned a quarter, when a wire ends where its pins
  would be if KiCad mirrored before turning: the one case the turning order
  matters, refused rather than guessed.
- Anything else a native command refuses; the message names the step.

Wire runs with more than 64 corners, and closed loops of wire, are drawn as
several joined native wires.

After building the project, the import works out the nets the file describes,
from its geometry alone (wire ends join where they meet, labels and junction dots
join anywhere on a wire, crossings without a dot don't, labels and power symbols
join by name, a pin every unit shares is one pin) and refuses the result if the native project's connections differ. That
check uses the same reading of the file as the import, including how a placed
symbol's rotation and mirror move its pins (turned first, then mirrored, as the
files observed show). The report counts wire ends that touch nothing, which is
also what a misplaced pin would leave behind; a wire end on a bus entry touches
the entry.

## What is left out, and reported

Sheet circles, arcs and curves, which native sheets don't hold yet; images
and tables; unsupported text variables, kept visibly as written; custom-field text positions,
which use the native defaults; alternate (De Morgan) body
styles that place, name, type and hide their pins like the normal one, and any further
styles; the alternate (De Morgan) body of a symbol that declares
`(body_styles demorgan)`, whatever its pins and drawing, reported per symbol as
"alternate (De Morgan) body of `<symbol>` left out" (the symbol imports its
normal body and the units drawn in every body; a part placed in the alternate
body is still refused); power flags; no-connect marks that are not
on a pin or wire end; and drawing details the native format holds differently.
For other sizes, including A5, US and custom sizes, and A0, which extends past
the schematic range when placed at the origin, the importer fits a replacement
around the drawing and reports the substitution. Files without a paper size
also get a fitted page. Near the coordinate limit, the importer shifts the
replacement page’s corner into range and reports any drawing that still
extends beyond the paper.
Field values are kept up to 2,048 characters without control characters; a value
changed to fit is reported. Curves are drawn
as polylines, fills are kept only on convex outlines, and very long pin names are
shortened to 32 characters.

## Sources

The reader in `crates/kicad` is adapted from CircuitCraft, whose KiCad readers
were written from KiCad's
[published file format documentation](https://dev-docs.kicad.org/en/file-formats/)
and from reading schematic files of public designs saved by KiCad; see
[ATTRIBUTION.md](../../ATTRIBUTION.md#adapted-from-circuitcraft). No KiCad source
was consulted. A symbol text's angle is read in tenths of a degree, as that
documentation says. The fixtures and their provenance are listed in
[`crates/kicad/tests/fixtures`](../../crates/kicad/tests/fixtures/README.md): the
divider was written by hand, and its KiCad 10 variants were saved and exported
by KiCad 10.0.8 so the import is checked against KiCad's own netlists.

The import builds the project through the ordinary commands in a scratch
session, so the command path, validation and undo are the same as for edits
made by hand. Each command costs a few milliseconds; a 300-part schematic takes
about 3 seconds in the `ci` profile.
