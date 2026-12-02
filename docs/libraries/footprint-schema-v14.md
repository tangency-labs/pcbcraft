# Footprint format 14 candidate

The [native format 14 schema](../schemas/footprint-v14.schema.json) covers
named user layers, stroked and solid-filled shapes, and text that can display
the footprint’s current designator or value. The PCB Layout view shows
board-visible artwork and the Footprint Editor previews both
board-visible and private artwork. KiCad board import preserves supported
footprint artwork on user layers and creates matching board layers. The shared
`app.library_edit` action `set_user_artwork` replaces both arrays in one
revision-checked, undoable operation. Editor drafts carrying these records use
`pcbcraft-library-item/10`.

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
problem and remains unavailable for fabrication, pours and substrate geometry. Copper artwork names its physical pad or a net-tie group and
requires validation of the complete copper contact. Independent mask and paste
artwork uses the mounting or opposite face. KiCad import retains its strokes
and fills, and Gerber output uses those shapes on the selected physical face.
Other technical surfaces are described by the extended candidate.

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
corners at whole-nanometre precision. The report identifies this conversion.
Existing convex polygon and ordinary shape records retain their meaning.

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
board faces. Fabrication output and clearance checks still require boards
without secondary machining. Backdrills still need runtime support.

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

The extended candidate also describes mask and paste margins,
paste ratios and knockout geometry. The
explicit per-face opening in a pad stack takes precedence over derived mask or
paste geometry on that face. Pad fabrication properties retain intent such as
castellation. Before using any of these records on a board, the engine and
applicable outputs must consume the same resolved result.

Net ties name the terminals that may share a deliberate copper bridge while
retaining distinct nets. Jumper groups describe a connection inside the
component, with an optional setting for repeated pad numbers. Rule areas
belong to the footprint and resolve their local polygons and copper selectors
after placement. The standalone checker verifies references and group
membership. The board engine must verify connectivity before applying the
candidate net ties and jumper groups. Footprint rule areas with a pour
exclusion now follow the component through a move or a flip. Their copper
selectors resolve against the placed stackup, and refill clips around the
area while allowing copper through its enclosed openings. The
`set_footprint_rule_areas` action replaces the authored areas in one
revision-checked edit. Tracks and vias participate in the design check and
reject intersecting route proposals. The checker also checks pad copper on
each selected layer and footprint courtyards on the mounting face. The owner
of a rule area is exempt from its placement restriction. Courtyards with
unsupported geometry use the same conservative bounds as courtyard overlap
checking.

## Reference assets

Format 14 stores model offsets, rotations, scales, opacity and visibility.
KiCad import retains the written model path and transform as provenance.
Desktop and CLI import identify regular model files under the selected KiCad
board's directory by their SHA-256 and retain relative links. The import report
identifies model files that still need an explicit binding.
The `set_footprint_assets` action edits the asset catalog, model placements
and reference-image records together. Validation checks that every asset ID
matches its reference type and that file locators are portable relative paths. Explicit component model selection remains on the
[package variant](../design/3d-model-records.md#binding-to-a-package-variant).
Reference-image records keep their placement and visibility. Rendering their
bytes in the Footprint Editor and importing embedded KiCad images still need
asset loading. Both reference a footprint asset catalog with relative
paths and hashes. Copying or embedding an asset is a separate operation that
requires its provenance and redistribution rights. Checking the footprint
document performs no asset fetch and leaves the referenced files intact.
