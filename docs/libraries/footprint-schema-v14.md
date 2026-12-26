# Footprint format 14 candidate

The [native format 14 schema](../schemas/footprint-v14.schema.json) covers
named user layers, stroked and solid-filled shapes, and text that can display
the footprint’s current designator or value. The PCB Layout view shows
board-visible artwork and the Footprint Editor previews both
board-visible and private artwork. KiCad board import preserves supported
footprint artwork on user layers and creates matching board layers. The shared
`app.library_edit` action `set_user_artwork` replaces both arrays in one
revision-checked, undoable operation. Editor drafts carrying these records use
`pcbcraft-library-item/10`. The [format 15 schema](../schemas/footprint-v15.schema.json)
is format 14 plus [windowed paste openings](#windowed-paste-openings); format 14 itself
stays closed to them.

The [extended candidate](../schemas/footprint-v14-candidate.schema.json)
describes the additional data discussed below. Validate it offline with
`python3 scripts/check-footprint-schemas.py --candidate path/to/footprint.json`.
The native reader checks the implemented subset, including resolved text and
geometry bounds. The remaining candidate fields need native validation and
behavior before the reader can apply them.

The source comparison uses the [KiCad 10 Footprint Editor
manual](https://docs.kicad.org/10.0/en/pcbnew/pcbnew.html#creating-and-editing-footprints)
and the [published file format](https://dev-docs.kicad.org/en/file-formats/sexpr-footprint/).

## Layers, artwork and fields

`user_layers` contains footprint-local IDs, display names and visibility.
Board-visible entries bind to the board's user-layer catalog when placed.
Editor-only entries are available when editing a definition and stay off the
board and its outputs. A source name can seed the display name during import.
A library footprint carries its local IDs without a board layer UUID or a
required name such as `Dwgs.User`. Different user layers can have separate
visibility and bindings.

`layer_artwork` references those IDs or selects a technical or copper layer
relative to the mounting side. Geometry has footprint-local coordinates, so
it follows the placed footprint. Solid fill requires a closed shape. Outline
cutouts are stored in `outline_cutouts` as closed footprint-local rings
with implicit closure. Placed rings appear on Board Outline and contribute
to routing and DRC, pour clipping, substrate geometry and the fabrication
profile. A placed cutout must be enclosed by the authored board material and
clear of other contours. PCB Layout shows misplaced cutouts for correction,
and DRC reports them before physical outputs can use the profile.
The `app.library_edit` action `set_footprint_outline` replaces these rings in
one revision-checked edit. The optional `outline_segments` array carries
open paths. Their placed endpoints join PCBcraft's Board Outline at exact
coordinates. A profile with unjoined or crossing segments reports the
problem and remains unavailable for fabrication, pours and substrate geometry.
Filled straight-edged copper artwork can bind to an individual pad or a
net-tie group on either outer copper face. Imported outlines appear in Layout
and the 3D preview. Gerber output writes a continuous tie as an
etched component region on its assigned copper face. Each pad keeps its
own net attribute. A route touching the tie needs a resolved member net
before export. Independent mask, paste and adhesive artwork follows its
mounting or opposite face. Gerber uses the selected physical face, and adhesive
plots use the positive `Glue,Top` or `Glue,Bot` file function.
[Ucamco Gerber specification, section 5.6.3](https://www.ucamco.com/files/downloads/file_en/554/gerber-layer-format-specification-revision-2026-05_en.pdf)

A text item can carry literal content, the current designator or value, or
a named `fields` entry. Each field has a stable ID, name, value and visibility.
Adding its layer, anchor and style positions it on a user layer. Metadata-only
fields stay available in the definition. A positioned field can follow the live
component designator or value, and hidden fields retain their presentation
settings. The `app.library_edit` action `set_footprint_fields` replaces fields
in one revision-checked edit and refuses changes that leave dangling text
references. KiCad board import preserves supported property presentations on
user and fabrication layers, as well as custom property metadata. Fabrication
drawings bind to the matching face after placement or a flip and stay separate
from exported mask and paste geometry.

Reference dimensions on user and fabrication layers keep their measured anchors and optional
label placement. Aligned and orthogonal dimensions measure distance, radial
dimensions measure radius, and leaders and centre marks annotate the drawing.
The importer converts board-coordinate anchors inside placed footprints to
local coordinates. Its report identifies source presentation settings that
use the native reference style after import.
[KiCad dimension file format](https://dev-docs.kicad.org/en/file-formats/sexpr-intro/#_dimension)

## Pads and finished openings

Pads retain their electrical number and may separately carry a unique physical
ID. Repeated electrical numbers need distinct physical identities, and the
same number alone establishes a shared terminal rather than an internal
conductive jumper. The checker verifies pad references, stable IDs and group
membership.

The pad and per-layer land vocabulary accepts parameterized chamfers,
trapezoids and compound shapes. A compound shape keeps its anchor and
primitive geometry, and can retain a pad-number box and authored thermal spoke
positions. The native implementation must resolve their union against the pad
anchor and the complete hole and use the resolved outline consistently for
routing, DRC, pours and fabrication. A single simple concave outline with
zero stroke is supported in format 14. Its cut-in corners remain open in
layout, pours and fabrication. KiCad import can merge multiple filled,
unstroked straight-edged primitives and a rectangular anchor into a single
native outline when the result is continuous, has no holes and retains its
corners at whole-nanometre precision. The same conversion applies when a
filled polygon entirely covers a custom pad's strokes, arcs or rings. A
curved boundary or an enclosed opening still requires native compound-pad
geometry. The report identifies the conversion.
A single filled circular primitive imports as a circular land when it fully
covers the anchor and has a whole-nanometre diameter. Copper and process
openings carry the circle's offset while the electrical anchor retains its
original position. Relative paste clearance uses the source anchor width.
Existing convex polygon and ordinary shape records retain their meaning.

A `compound` land preserves an anchor and up to 64 local line, arc, circle,
and polygon primitives. Width and height describe the anchor. Arc records carry
the start, midpoint, and end so the exact sweep survives a flip. The union must
be connected and can contain holes. An optional signed `offset_nm` derives
an expanded or contracted physical opening from the union. Native rendering,
clearance, zone fill, and Gerber resolve the same analytic material. The
`chamfered_rectangle` shape stores both corner ratios in parts per million
and selects corners in top-left, top-right, bottom-right, bottom-left order.
The `trapezoid` shape stores the two taper deltas in nanometres. Both keep
fractional nanometre boundaries until fabrication output. KiCad import uses
the width-based offset for trapezoid paste and resizes unequal chamfered
paste openings along both axes. Compound paste offsets the merged outline
by the anchor's width-based margin. When erosion would remove too much of
the rectangular anchor along its other axis, the stencil opening retains
that centered rectangle at its separately calculated height.

### Windowed paste openings

An exposed thermal pad usually needs a windowed stencil: several smaller paste
openings with webs between them instead of one opening over the whole land.
In `pcbcraft-footprint/15` and `pcbcraft-footprint/21` through `/26`, a pad's `pad_stack` can list them as `mounting_paste_openings` and
`opposite_paste_openings`. Each list holds 2 to 64 openings in the same
`geometry` and `offset` form as a single `mounting_paste` shape, with the
offset measured from the pad centre in footprint-local nanometres. The
openings carry no copper and add no pad numbers, so the terminal mapping is
unchanged. For example, a 2×2 pattern on a 600 × 600 µm rectangular copper land
(the outer window corners lie 230 µm from the centre along each axis):

```json
"pad_stack": {
  "mounting_paste_openings": [
    {"geometry": {"width_nm": 200000, "height_nm": 200000, "rotation": 0, "shape": "rectangle"}, "offset": {"x_nm": -130000, "y_nm": -130000}},
    {"geometry": {"width_nm": 200000, "height_nm": 200000, "rotation": 0, "shape": "rectangle"}, "offset": {"x_nm": 130000, "y_nm": -130000}},
    {"geometry": {"width_nm": 200000, "height_nm": 200000, "rotation": 0, "shape": "rectangle"}, "offset": {"x_nm": -130000, "y_nm": 130000}},
    {"geometry": {"width_nm": 200000, "height_nm": 200000, "rotation": 0, "shape": "rectangle"}, "offset": {"x_nm": 130000, "y_nm": 130000}}
  ]
}
```

The reader refuses a list with fewer than two or more than 64 openings, so a
pad with one opening keeps its format 9 `mounting_paste` or `opposite_paste`
encoding. A face lists either one opening or several, not both. Each opening
is a rectangle, rounded rectangle, circle or oval with a positive size. Its
bounding rectangle must lie on the copper land of the same face: that face's
copper override, otherwise the shared land. A component-side pad has no
opposite-face copper, so it cannot list opposite-face openings. The land must be convex, so
compound, chamfered, trapezoid and concave lands cannot hold windows yet. Two
openings must not overlap or touch. Process paste margins and ratios do not
resize the openings.
Footprint revision review (`library.preview_footprint_revision` and adoption)
refuses a revision whose pads list openings, before or after the change, until
it can describe a change to them.

Historical `pcbcraft-footprint/15` keeps every format 14 feature and
requires a list. Historical `pcbcraft-footprint/21` and newly written
[`pcbcraft-footprint/22`](footprint-schema.md) through `/26` definitions carry the lists optionally;
existing files keep their format and bytes. The reader refuses a list under
format 14 or earlier, and refuses format 15 without one. Editor drafts with a list use
`pcbcraft-library-item/11` (or `/13` when they also carry courtyard height metadata, `/16` with filled silkscreen, `/17` with pad-net areas, `/18` with finished-hole metadata or `/19` with castellated pads). A board-local **Pad Properties** override carries
its own copy of the pad stack, openings included; a board with such an
override is saved as `pcbcraft-board/67` (see
[native project storage](../formats/native-project-storage.md#current-board-records)).

Placement, rotation and flips move the openings with the pad. The paste
Gerber of the face writes each opening as a separate paste opening, and that
face gets no full-land paste opening. At right-angle placements a rectangle
or oval opening is a standard R or O flash. At other angles a rectangle is
written as a filled region with its exact corners and an oval as a stroke
with round ends; a circle is always a flash. The other paste face and the
copper layers get none of them.
The Footprint Editor and Pad Properties do not edit the lists yet;
library sources and `pcb.set_pad_properties` can set them. PCB Layout
does not draw paste openings; the Manufacturing review shows them in the paste
layer.

`mechanical_slots` carries non-plated obround openings independent of the
electrical pads. The centre, width, length and rotation of a finished slot are
native format 14 data. Layout, clearance, substrate and non-plated drill
output use the same placed capsule. Optional mounting-face and opposite-face
mask flags open the same capsule on the selected faces. The
`app.library_edit` action `set_mechanical_slots` replaces the slot records in
one revision-checked edit.

Import takes the finished slot dimensions from the source footprint. The
plated and non-plated drill files use the straight routing cycle in
[Ucamco XNC 2021.11, sections 3.6–3.12](https://www.ucamco.com/files/downloads/file_en/452/xnc-format-specification-revision-2021-11_en.pdf#page=13).

Round plated pads and circular non-plated holes retain counterbore and countersink records, including the
operation's face, diameter, and depth or angle. KiCad import preserves the
original through drill and the machining operations independently. The 3D
substrate and STEP export cut the secondary profiles on the corresponding
board faces. With a complete physical stackup, clearance and zone fill account
for round non-plated secondary cuts on the copper layers those cuts can reach.
Fabrication packages that include drilling retain the non-plated pilot in
the XNC file and include a separate `NPTH-Machining.csv` for the fabricator.
The same files are included when the MCP fabrication command selects drilling.
The schedule uses the pilot drill's output coordinates and identifies the
actual board face, opening diameter and depth or included angle. A plated
recess qualifies for `PTH-Post-Plating.csv` when the finished copper minimum
proves the cut will leave the land connected to its barrel and the recess
mouth remains within the owning land. Cuts that can reach through a plated
land and backdrills need a layer-by-layer barrel connectivity model.

## Process overrides and connectivity

A footprint and its pads can carry a zone connection mode, thermal gap,
spoke width and pad-relative spoke angle. Each pad-level value takes precedence independently of
the footprint default or the zone setting. Through-hole-only thermal reliefs
use a solid connection for surface pads. KiCad import retains the written
footprint and pad settings, and zone refill applies them to the physical pads
on the zone's net. The `set_footprint_process` editor action sets the
footprint default. Board-wide rules still apply to foreign copper.
[KiCad pad connection settings](https://docs.kicad.org/10.0/en/pcbnew/pcbnew.html#clearances_pad_connections)

Footprint and pad clearance requests set the spacing to foreign copper. The
pad request takes precedence over the footprint request. Board and net-class
minima still apply. Routing, DRC and zone refill use the resolved clearance.

Footprint and pad process settings can also offset inherited mask and paste
openings. The signed margins use nanometres and the paste ratio uses parts per
million. Pad values override footprint values field by field, including an
explicit zero. An explicit per-face pad-stack opening or omission takes priority
on that face. Manufacture and the 3D solder-mask preview consume the resolved
opening. Knockout geometry and pad fabrication properties such as castellation
remain in the extended candidate.

Pad-owned filled copper outlines join the owner's land on the resolved copper
layer. The combined contour carries the pad's net and clearance into
connectivity, routing, zone refill and its Gerber pad output. The original
pad land continues to define inherited mask and paste apertures. If the
owner has no land on that layer or the shapes form disconnected copper,
physical checks and copper output report the unresolved artwork.

Net ties name the terminals that may share a deliberate copper bridge while
retaining distinct nets. Jumper groups describe a connection inside the
component. Import translates KiCad groups to PCBcraft's individual physical
pad addresses. KiCad's duplicate-number jumper setting expands into a group
for each repeated number. The shared `set_footprint_pad_groups` editor action
checks pad references and stores the groups. The placed tie check reports
disconnected copper, contact with undeclared pads and routed contacts whose
net cannot be resolved to a member. Design checks keep the original net
memberships and report unauthorized bridge contacts. Zone refill clears the
bridge on all nets while preserving each pad's own zone connections. The
live router allows a bridge contact only when unchanged copper independently
proves the candidate belongs to one of the tie's member nets. Commit checks
repeat the ownership check on the completed edit.
Internally connected pads share a net when their group has one accepted net
assignment. That proof extends to unassigned pads, including pads reached
through overlapping jumper groups. The ratsnest uses the internal connection
while the physical copper islands retain their separate geometry. Geometry
checks and fabrication use the same net proof. Design checks report each
connected jumper group whose pads span distinct intended nets as a structured
`jumper_nets` finding (using the accepted baseline when present, or project
connectivity otherwise), while routing/clearance, zone fill, and fabrication
still require one accepted net per connected group before proceeding.

Rule areas belong to the footprint and resolve their local polygons and
copper selectors after placement. Footprint rule areas with a pour
exclusion now follow the component through a move or a flip. Their copper
selectors resolve against the placed stackup, and refill clips around the
area while allowing copper through its enclosed openings. A turn that is
not a quarter turn rounds each turned vertex to a whole nanometre, which can
merge vertices that are a nanometre or two apart or leave a ring without area.
Placing, turning or flipping a footprint into such an orientation is refused,
and so is a rule-area change that an already turned footprint cannot hold. The
message names the footprint, the rule area, the angle and the side, for example
`Footprint 12 rule area Shield cannot be placed at 45 degrees on the front`,
and nothing changes. A board saved with such a placement still opens: refill
names the footprint, and turning it to a valid angle repairs it. The
`set_footprint_rule_areas` action replaces the authored areas in one
revision-checked edit. Tracks and vias participate in the design check and
reject intersecting route proposals. `pcb.add_tracks` and `pcb.add_via` refuse
new copper that enters such an area on a forbidden layer and name the area and
its footprint; moving or resizing existing copper is left to the design check. The checker also checks pad copper on
each selected layer and footprint courtyards on the mounting face. The owner
of a rule area is exempt from its placement restriction. Courtyards with
unsupported geometry use the same conservative bounds as courtyard overlap
checking.

### Allow the nets of some pads

`allow_pad_nets` lists pads of the same footprint whose nets may use the area:

```json
{
  "id": "shield",
  "name": "Shield",
  "boundary": [...],
  "layers": [{"side": "mounting"}],
  "disallow": ["tracks", "pours"],
  "allow_pad_nets": ["S1", "S2"]
}
```

On each placement the pads resolve to the nets they are on, so one connector
footprint works on boards with different net names. Tracks, vias, pads and
pours on those nets may enter; everything else stays out.

- A pad without a net allows nothing. Copper without a net, or copper that joins
  two nets, stays out.
- Route planning, added copper, zone refill and the design check use the same
  match. A refused track or via and a design check finding name the pads.
- A route that has no net yet stays out of the area in the route preview, even
  when its target is an allowed pad. Start at the pad instead.
- The exception covers every copper restriction of its area. To let tracks through but
  keep vias out, use two overlapping areas and leave `allow_pad_nets` off the one
  that forbids vias.
- It does not change a `footprints` restriction. An area that forbids only
  footprints cannot have it.

A footprint with such an area uses
[`pcbcraft-footprint/24`](../schemas/footprint-v24.schema.json): format 22 plus
`allow_pad_nets`, with [filled silkscreen](footprint-schema.md#filled-silkscreen-artwork)
optional. Its editable draft uses `pcbcraft-library-item/17`. With castellated pads,
the definition uses `/26` and the draft `/19` instead. Other footprints
keep their format and bytes. KiCad keepouts have no such exception, so an
imported area starts without one.

## Hole tolerance and press-fit

A pad with a drill or a plated slot can state what the hole must hold after
plating. A non-plated hole can have a tolerance too, as alignment pins need:

```json
"finished_hole": {
  "tolerance": {"plus_nm": 90000, "minus_nm": 60000},
  "press_fit": true
}
```

- `tolerance` is the allowed deviation from the hole size, 0 to 1 mm in each
  direction and above 0 in at least one. The minus value is smaller than the
  hole. On a slot it applies to the width.
- `press_fit` says that a contact is pressed into the hole without solder. It
  needs a plated hole.
- Leave out what does not apply; a hole without requirements has no
  `finished_hole`. Non-plated slots cannot have one.

In the Footprint Editor, select a pad with a hole or a non-plated hole and turn
on **Hole tolerance** or **Press-fit**. KiCad import does not set them.

Holes of one size with different requirements become
[separate drill tools](../manufacturing/drill-files.md#hole-tolerance-and-press-fit).
A pad changed on one board keeps the requirements of its footprint, and
`pcb.set_pad_properties` refuses to change them there.

A footprint with such a hole and no castellations uses
[`pcbcraft-footprint/25`](../schemas/footprint-v25.schema.json): format 24 plus
`finished_hole`, with filled silkscreen and
[rule areas that allow pad nets](#allow-the-nets-of-some-pads) optional. Its
editable draft uses `pcbcraft-library-item/18`. With [castellated pads](footprint-schema.md#castellated-pads),
the definition uses `/26` and the draft `/19`, preserving the hole requirements. Other footprints keep their
format and bytes.

## Reference assets

Format 14 stores model offsets, rotations, scales, opacity and visibility.
KiCad import retains the written model path and transform as provenance.
Desktop and CLI import identify regular board-local and stock KiCad model
files by SHA-256 and retain links by default. Stock assets use the project
library’s content address, with the original variable in `source_path` and
the expected size in the project library document. Desktop users can also
[embed STEP files](../schematic/kicad-import.md#step-models) from the board
folder and stock KiCad model directories as packaged footprint assets.
Unresolved directory variables have their own line in the import report.
The `set_footprint_assets` action edits the asset catalog, model placements
and reference-image records together. Validation checks that every asset ID
matches its reference type and that file locators are portable relative paths. Explicit component model selection remains on the
[package variant](../design/3d-model-records.md#binding-to-a-package-variant).
Reference images retain their position, dimensions, rotation and visibility.
KiCad footprint import keeps the original inline PNG bytes when their physical
pixel density establishes the authored size. The project stores one copy of
each payload by its SHA-256 digest, so the Footprint Editor can display it
after an offline reopen. The renderer uses the saved placement and opacity.
[PNG specification, physical pixel dimensions](https://www.w3.org/TR/png-3/#11pHYs)

Native library folders may link PNG reference images with a library-relative
path and SHA-256. PCBcraft resolves those files when loading the folder and
reports missing files, links and digest mismatches. Assigning or adopting the
footprint keeps the verified bytes by digest in the project archive, so the
editor can reopen the image offline with the original pinned definition.
