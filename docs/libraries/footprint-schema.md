# Footprint definition and reference placement schema

This specification defines footprint records and reference placement within the
library model merged in [PR #221](https://github.com/tangency-labs/pcbcraft/pull/221).
It specifies the native footprint fields, generated reference defaults and board
placement overrides. The schemas describe canonical saved JSON. Implementations
must also perform the semantic checks below when accepting definitions and
transactions.

In the [current board format](../formats/native-project-storage.md#current-board-records),
the placed footprint owns `locked`, an optional boolean that defaults to false.
Canonical encoding omits false. The flag lives on the placement, separate
from its pinned library definition and mapping. See
[the placement edit policy](../pcb/locks.md#placed-footprint-locks) for the
commands that respect this flag. The historical format-15
placement schema below remains frozen and does not accept this newer field.

Historical board format 15 adds local reference position and print overrides.
These fields are optional in current boards. New footprint exports and publications use `pcbcraft-footprint/22` for any supported
mix of pads and holes, with or without an [assembly orientation](#assembly-orientation)
statement, [assembly label](#assembly-label) settings, or
[courtyard heights and requirements](#courtyard-heights-and-required-courtyards).
A footprint with [filled silkscreen artwork](#filled-silkscreen-artwork) uses
`pcbcraft-footprint/23` instead, and one with a rule area that
[allows the nets of some pads](footprint-schema-v14.md#allow-the-nets-of-some-pads)
uses `pcbcraft-footprint/24`. One with a
[hole tolerance or press-fit](footprint-schema-v14.md#hole-tolerance-and-press-fit) uses `pcbcraft-footprint/25`.
A [castellated pad](#castellated-pads) takes precedence over these features and selects `pcbcraft-footprint/26`.
Published and project-pinned revisions retain their original formats and addresses.

| Document | Format | Machine-readable schema |
| --- | --- | --- |
| Historical footprint with surface or circular-plated lands only | `pcbcraft-footprint/1` | [Format 1 schema](../schemas/footprint-v1.schema.json) |
| Historical footprint with circular non-plated through holes and no slots | `pcbcraft-footprint/4` | [Format 4 schema](../schemas/footprint-v4.schema.json) |
| Historical footprint with plated slots | `pcbcraft-footprint/5` | [Format 5 schema](../schemas/footprint-v5.schema.json) |
| Historical footprint with any supported mix of pads and holes and no orientation statement | `pcbcraft-footprint/6` | [Format 6 schema](../schemas/footprint-v6.schema.json) |
| Historical footprint definition, with an optional assembly orientation statement | `pcbcraft-footprint/7` | [Format 7 schema](../schemas/footprint-v7.schema.json) |
| Historical footprint definition with an opposite-face copper land | `pcbcraft-footprint/8` | [Format 8 schema](../schemas/footprint-v8.schema.json) |
| Historical footprint definition with per-layer pad stacks | `pcbcraft-footprint/9` | [Format 9 schema](../schemas/footprint-v9.schema.json) |
| Historical footprint definition with polygon pads | `pcbcraft-footprint/10` | [Format 10 schema](../schemas/footprint-v10.schema.json) |
| Historical footprint definition with user-layer artwork and other extended records | `pcbcraft-footprint/14` | [Format 14 schema](../schemas/footprint-v14.schema.json) |
| Historical format 14 definition with windowed paste openings | `pcbcraft-footprint/15` | [Format 15 schema](../schemas/footprint-v15.schema.json) |
| Historical footprint definition, including the format 14 records and windowed paste openings, with optional assembly label settings | `pcbcraft-footprint/21` | [Format 21 schema](../schemas/footprint-v21.schema.json) |
| Current write format for any footprint without filled artwork: format 21 plus optional courtyard height bands and courtyard requirement | `pcbcraft-footprint/22` | [Format 22 schema](../schemas/footprint-v22.schema.json) |
| Current write format for a footprint with filled silkscreen artwork: format 22 plus solid fill on closed silkscreen shapes | `pcbcraft-footprint/23` | [Format 23 schema](../schemas/footprint-v23.schema.json) |
| Current write format for a footprint with a rule area that allows pad nets: format 22 plus `allow_pad_nets`, with optional filled silkscreen | `pcbcraft-footprint/24` | [Format 24 schema](../schemas/footprint-v24.schema.json) |
| Current write format for a footprint with a hole tolerance or press-fit: format 24 plus `finished_hole`, with rule areas that allow pad nets optional | `pcbcraft-footprint/25` | [Format 25 schema](../schemas/footprint-v25.schema.json) |
| Footprint with a castellated circular plated hole; finished-hole metadata, filled silkscreen and pad-net rule areas are optional | `pcbcraft-footprint/26` | [Format 26 schema](../schemas/footprint-v26.schema.json) |
| Physical placement inside a board | Enclosing `pcbcraft-board/15` | [Placement schema](../schemas/footprint-placement-v15.schema.json) |

The schemas use [JSON Schema Draft 2020-12](https://json-schema.org/draft/2020-12/json-schema-core).
Register the schemas locally by their `$id` URNs when validating definitions and placements.
Their references resolve from those registrations, with no network lookup.
Application validation belongs in the shared command and storage codecs. These
schema documents are also available to library tooling independently of the
application.

With Python 3.10 or later and `jsonschema` 4.18 or later installed, run the schema
check from the repository root. Version 4.18 introduced the registry API used for
offline reference resolution. It checks the schemas and the bundled footprint
definitions.
Additional arguments accept standalone native definitions. By default,
`--placement` checks one historical format-15 physical placement record. Use
`--placement-version 17` for the historical format-17 mapping described in the
[part schema guide](part-schema.md). Use the native board reader to validate
formats 34, 35, and 37.

```sh
python3 scripts/check-footprint-schemas.py
```

Run the focused checker regressions with the following command. The cross-runtime
pattern check also uses Node.js when available.

```sh
python3 -B -m unittest discover -s scripts -p 'test_footprint_schemas.py'
```

The [format 14 contract](footprint-schema-v14.md) adds named user layers and their
artwork. It also describes proposed pad, manufacturing and asset records.

## Ownership and identity

A footprint owns pads, mechanical holes, physical artwork and a generated reference's default
position and font. A component instance owns its reference text, such as `R12`.
Board-only placements carry their own reference. Formats 7, 14, 21 and 22 can also
describe a footprint with only artwork, such as an unfilled silkscreen logo.
Test-point marks refer to individual placed pads and are board-owned. They are
[stored on the board](../formats/native-project-storage.md#test-point-records), not in the
reusable footprint definition.

A board placement owns its origin, orientation, side, terminal-to-pad mapping
and optional reference displacement. Library previews substitute `REF` for the
component's text.

The immutable definition identity is `(library, footprint kind, id, revision)`.
The `revision` is a positive unsigned 32-bit content revision. An editor change
allocates a new content revision, while a fork allocates a new item identity.
Conflicting content with the same identity and revision is refused. Projects
pin exact definition copies under
`library/footprints/<library>/<id>.r<revision>.json` and reopen offline from them.

The format version identifies the readable field contract. An item's revision
identifies its content, and a library package release identifies a collection.
Changing a label position on one board advances that project's editing history.
Changing the library default advances the definition's content revision.

## Published definition fields

Objects are closed to unknown properties. Required arrays remain present even
when empty. Optional empty arrays and absent optional fields are omitted by the
canonical writer. JSON `null` is outside this canonical schema. Existing readers
also accept `null` for some optional Rust fields as a compatibility input.

| Field | Type and constraint | Meaning |
| --- | --- | --- |
| `format` | Exact supported native format string | See [Compatibility and versioning](#compatibility-and-versioning) |
| `library`, `id` | 1–64 lowercase ASCII letters, digits and internal hyphens | Stable library and item identity |
| `revision` | Integer 1…4,294,967,295 | Immutable content revision |
| `name`, `license` | Nonempty trimmed strings, at most 200 UTF-8 bytes each | Display name and license declaration |
| `source` | Required `kind`, `reference`, `locator` strings | Provenance, preserved when pinned |
| `pads` | Up to 1,024 distinct numbered pads. An empty array requires at least one non-plated hole in formats 4 and 6; a non-plated hole or an `artwork` or `silkscreen` entry in format 7; and in formats 14 and 21 through 23 any of those or a mechanical slot, outline cutout or segment, rule area, reference image, `layer_artwork` entry or visible field with a layer | Physical lands with optional plated circular or obround holes |
| `non_plated_holes` | 1…128 entries when present. Required in format 4, optional in formats 5 through 10, 14, 15 and 21 through 26, forbidden in format 1 | Circular mechanical holes with a local `center` and positive finished `diameter_nm` |
| `graphics` | 0…64 rectangles | Fabrication, silkscreen or courtyard geometry |
| `artwork` | Optional 1…256 parameterized objects; required in format 23 | Lines, rectangles, circles, arcs, polylines or stroke text; in formats 23 through 26 closed silkscreen shapes may be filled |
| `silkscreen` | Optional 1…64 centerline paths | Physical paths checked against solder-mask openings on the board |
| `reference` | Optional `pcbcraft-stroke-1` or `pcbcraft-technical-1` | Enable generated reference text using this font |
| `reference_offset` | Optional nonzero local point | Displace the generated reference from its automatic anchor |
| `orientation` | Optional in formats 7 through 10, 14, 15 and 21 through 26; forbidden in earlier formats | Polarity, pin 1 pad and stated zero orientation for assembly |
| `assembly_label` | Optional record, formats 21 through 26 only | Assembly label settings; see [Assembly label](#assembly-label) |
| `courtyard_required` | Optional `true` in formats 22 through 26 (omitted when false) | Report a footprint with pads but no courtyard |

Source strings are nonempty, trimmed and free of control characters. Their UTF-8
byte limits are 64 for `kind`, 2,048 for `reference` and 1,024 for `locator`.
The locator is descriptive provenance. Loading a definition performs no fetch.

Pad numbers and mapping identifiers retain their spelling, including `01`.
They contain 1…8 ASCII letters, digits, `+`, `-` or `_`. The
[footprint guide](footprint-library.md#definition-and-placement-contract)
defines the existing land shapes, copper bindings and drill relationships.
In formats 5 through 10, 14, 15 and 21 through 26 a pad may use `plated_slot` in place of `drill_nm`, only with
`copper: "all_copper"`. Its anchor is the pad centre. `width_nm` is the finished
opening width and `length_nm` is the full end-to-end length, including both
round caps. Both use the existing footprint dimension bounds and length must be
at least width. `rotation_mdeg` is an independent counterclockwise angle in
0…359999, not a rotation relative to the copper land. Bottom placement mirrors
the entire hole before applying placement rotation. Equal dimensions produce a
round outline; the record remains a slot. Null slot records are not accepted.

Format 8 requires a pad with an `opposite_copper` object. This object has
`width_nm`, `height_nm`, `rotation`, `shape` and, for a rounded rectangle,
`corner_radius_nm`. The land shares the pad center and must enclose the same
`drill_nm` with a positive ring. It applies to the face opposite mounting.
The regular land applies to the mounting face and all inner copper layers.
Flipping swaps the override's physical face. The plated round hole still spans
the stack and is emitted once. Layer UUIDs are resolved on the placed board,
never stored in the footprint. Nominal mask openings derive from the copper on
each outer face, and the pad has no paste opening.

A version 8 footprint pins and reopens offline like a version 7 footprint.
Layer-specific pads require a configured board stackup. Unroute Connection
and route replacement use the resolved contour on each copper layer. Package
replacement review still refuses layer-specific pads. Simple pads keep their
existing formats and bytes.

Parameterized artwork uses the existing shared drawing geometry, with physical
stroke width and `fill` equal to `none`, except for
[filled silkscreen artwork](#filled-silkscreen-artwork) in formats 23 through 26.

### Castellated pads

A circular plated drill (`copper: all_copper` with `drill_nm`) may carry
`"castellated": true`. Omit the key for an ordinary pad. Explicit `false`,
surface pads with this flag, plated slots and non-plated holes with the flag
are refused. The role describes the hole, not the land shape.

Format 26 requires at least one marked pad and permits finished-hole metadata,
pad-net areas, filled silkscreen, windowed paste and courtyard metadata.
The editable draft uses `pcbcraft-library-item/19`. Earlier formats reject the
flag. Removing the last mark restores the format selected by the remaining data.

The role records intent only. It does not bind a pad to an edge, waive any
board checks, change connectivity or identify a castellation in fabrication
files. Board-local overrides cannot add or replace a castellated pad.

## Filled silkscreen artwork

Format 23 is format 22 plus `fill` equal to `solid` on closed silkscreen artwork:
an `artwork` entry with `purpose` `silkscreen` and a `rectangle`, `circle` or
closed `polyline` geometry. A typical use is a filled pin-1 mark. A filled shape
may have a `stroke_nm` of zero, which fills it without an outline; otherwise the
outline is stroked as well. The filled outline must stay within the definition
bounds and must not cross itself.

Format 23 requires at least one filled shape. Formats 24 through 26 permit filled
shapes without requiring them. Without pad-net areas, finished-hole metadata or castellated pads,
removing the last fill returns the next export to format 22.

Fill is refused on every other purpose, on open shapes, arcs, lines and text,
and for `background` fill. The refusal names the reason, for example
`Only closed silkscreen artwork can be filled; this is an open silkscreen polyline`.

A placed filled shape is drawn filled in Layout, 3D, previews and the Footprint
Editor. The silkscreen Gerber plots it as a region, like a filled board
silkscreen drawing, and Manufacturing shows it filled when it reopens the
package. Silkscreen DRC checks the whole interior against solder-mask openings. KiCad import keeps a filled `F.SilkS` or `B.SilkS`
rectangle, circle or polygon on a part footprint as filled artwork. Board-only
footprints still move filled silkscreen to the board, as before.

The editable authoring document uses `pcbcraft-library-item/16` while any
artwork is filled. That format is `pcbcraft-library-item/13` plus filled
artwork, which it requires; courtyard heights stay optional in it.

The authoring `circular_array` action repeats the selected pads around a circle:
`{"operation": "circular_array", "objects": [1], "circle": {"center": {"x_nm": 0, "y_nm": 0},
"radius_nm": 5000000, "count": 8, "start_degrees": 90, "direction": "clockwise", "rotate": true}}`.
The selected pads become the first copy, with the first of them at the start angle, and
the other copies follow in the given direction with the next free pad numbers. Angles
are whole degrees counterclockwise from +X. With `rotate`, each copy turns with its
place on the circle. Every pad position turns by the exact angle, rounded only to the
nanometre, so a group keeps its shape. Pad angles are whole degrees, so a count that
does not divide 360 rounds each copy's pad angles to the nearest degree.
In the Footprint Editor this is **Array → Arrangement → Circle**.

Ball-grid footprints may generate pad identifiers via the authoring `array`
action with `numbering: {"mode": "ball_grid", "skip_jedec": true|false}`.
Row labels follow Excel-style lettering (`A`…`Z`, then `AA`, `AB`, …) with
columns `1`…`N`. When `skip_jedec` is true, the JEDEC skip set
(`I`, `O`, `Q`, `S`, `X`, `Z`) is omitted from every row letter (so a 26-row
grid runs `A`…`AF`). Footprint inspection catalogs, package maps and the
definition browser present pad identifiers in natural order (`A2` before `A10`,
`Y26` before `AA1`), while saved JSON retains its canonical storage order.
The shared `app.library_edit` command accepts `"dry_run": true` to validate and
record a readable change summary without mutating the document.

A `non_plated_holes` entry has exactly `center` and `diameter_nm` (1…100,000,000).
The array implies a non-plated through hole with no copper land. It has no pad
number and does not participate in terminal mappings or connectivity. Footprint
rotation and side changes transform its center. Removing the last non-plated
hole omits the array from the next format-22 export.

## Coordinates and generated reference

Every persisted length is an integer number of nanometers. Points contain
exactly `x_nm` and `y_nm`. Unit-aware controls convert millimeters or mils to this
representation before submitting a command. Geometry uses the footprint's local
origin and the existing native X/Y axes, with positive Y pointing down. Rotation
uses whole degrees counterclockwise, with 90 degrees mapping local `(x, y)` to
`(y, -x)`.

Local coordinates and dimensions are bounded by 100,000,000 nm. Each reference
offset axis is within ±100,000,000 nm. These are current implementation bounds.
The automatic anchor, library displacement and board displacement have distinct
meanings.

| Value | Omitted behavior | Saved meaning |
| --- | --- | --- |
| Definition `reference` | Physical generated reference disabled | Font used for the component's actual reference |
| Definition `reference_offset` | Zero displacement | Library default adjustment from the automatic anchor |
| Placement `reference_offset` | Zero displacement | Additional adjustment from that library default |

A definition offset requires an enabled `reference`. Zero displacements are
represented by omitting the field. Resetting a board reference submits a zero
offset through the command, which removes the stored override. Disabling the
library reference clears its default offset in the same authoring transaction.

The automatic anchor centers the complete reference lettering horizontally.
Format 1 estimates the upper pad extent as the minimum of
`center.y_nm - max(width_nm, height_nm) / 2` across pads. The path extent is the
minimum silkscreen point Y minus half the stroke width. The lower edge of the
lettering ink sits one requested clearance above the smaller of those extents.
The renderer then adds the library displacement and the placement displacement.
It transforms the full strokes into board coordinates for display and plotting.
Board DRC checks their clearance to the solder-mask openings. Font fallback,
physical text height, stroke width and
clearance use the existing
[silkscreen contract](footprint-library.md#silkscreen-settings).

For a local reference point `p`, library displacement `d`, placement displacement
`o` and footprint origin `t`, its board position is
`t + rotate(mirror_x_if_bottom(p + d + o))`. Bottom placement mirrors local X
before rotation. Quarter turns preserve exact integer coordinates. Other
whole-degree rotations round the transformed local coordinates to nanometers.
Moving, rotating or flipping a footprint carries its reference with it.

## Local printed text

The optional placement `reference_text` object contains sparse print overrides.
Its fields are optional and non-null, and at least one field must be present.
An absent field inherits its default. An explicit value remains an override even
when it currently matches that default. Reset removes the override.

| Field | Type and constraint | Inherited default |
| --- | --- | --- |
| `text` | Nonblank single-line string of at most 128 Unicode characters, without controls | The owning component's current reference |
| `font` | `pcbcraft-technical-1` or `pcbcraft-stroke-1` | The pinned footprint's reference font, with Technical available for explicitly enabled local ink |
| `size` | Required integer `height_nm` and `stroke_width_nm` within this optional object. Height is positive and at most 10 mm. Stroke is positive and at most half the height. | The board's silkscreen size and stroke settings |
| `rotation` | Whole degrees 0…359, counterclockwise around the local text anchor | Zero, before the footprint's own transform |
| `align` | `start`, `middle` or `end` | `middle` |
| `visible` | Boolean | Enabled when the pinned definition has a generated reference |

Height and stroke form one size override so an inherited stroke cannot become
invalid when a local height or global style changes. Pad clearance continues to
come from the board's silkscreen settings. Alignment and local rotation apply to
the lettering at its bottom-ink anchor, before the library and placement offsets
and footprint transform.

A local text literal is used for rendered and exported ink. The schematic,
component reference, BOM identity and terminal mappings continue to use the
owning component. For example, printing `Power input` on R2 leaves its component
reference R2. An explicit **Rename part** action uses the existing shared
reference edit with uniqueness validation, updating that component across its
schematic and board views. The component's stable ID and local literal survive
that rename. A literal `R2` remains literal even when the component becomes R12.
Removing the `text` override restores the current component reference.

The Properties card shows the component reference alongside local print controls.
**Use part reference** removes the literal override while retaining other
appearance settings. **Reset silkscreen** removes all local print overrides and
the placement offset. Reference selection has its own edit target and uses the
owner only for correspondence, layer-colored emphasis and existing unrouted connections.
A dashed view-only leader links selected or moving lettering to the physical
footprint without changing its geometry or electrical connectivity.
Delete hides the selected reference's ink, and R rotates its local text. Selecting
the footprint body provides **Edit silkscreen text** for references whose ink is
hidden. Text selection never grants physical-footprint edit authority.

Board canvas rendering and Gerber silkscreen export use the same generated and
clipped paths. The editor-only fallback label on a retained marker footprint
continues to use its placement offset through the legacy rendering path.
Native definitions without a generated reference also retain an editor-only
label when local overrides do not enable ink. An explicit `visible: true`
switches to physical reference paths. Hiding a definition-owned reference keeps
its physical mode and does not restore an editor-only label.

## Assembly label

Every footprint has an assembly label: the component designator, which a
fabrication or assembly drawing can show inside the part body. Formats 21 and 22 store
its settings in an optional `assembly_label` record. The record is omitted when
every setting is the default, and an empty record is refused.

| Member | Type and constraint | Default when omitted |
| --- | --- | --- |
| `position` | Local point, each axis within ±100 mm | The body centre |
| `rotation` | Integer 0…359, counterclockwise degrees | 0 |
| `size` | `height_nm` 1…10,000,000 and `stroke_width_nm` 1…half the height (so `height_nm` is at least 2) | 1.0 mm high, 0.15 mm stroke |

The body centre is the centre of the bounding box of the definition's mounting-side
fabrication graphics and artwork, including shapes on the mounting-side fabrication
technical layer (opposite-side fabrication artwork does not bound the body). Without
mounting-side fabrication geometry it is the centre of the courtyard graphics and
artwork. Without either it is the centre of the pads, holes and non-plated slots, and
otherwise the footprint origin, clamped within ±100 mm. A pad
counts with its copper outline, including the rounded ends of an oval and the
rounded corners of a rounded rectangle at any rotation. The Footprint Editor
canvas previews `REF` with the resolved settings on the fabrication layer. This
label is printed on [assembly drawings](../manufacturing/assembly-drawings.md); other
library previews and board views do not yet draw it.

## Physical placement fields

The historical format-15 placement schema validates one physical `footprints`
array entry inside a board document. It includes the exact pinned identity, numeric object and
component IDs, explicit terminal-to-pad map, board-space origin and optional
`rotation`, `bottom`, `reference_offset` and `reference_text`. A zero rotation and front-side
placement are omitted on canonical save. Origin coordinates currently range
from −987,300,000 to 987,300,000 nm on each axis.

The containing board supplies its stable board identity and format. Format 15
requires at least one nonzero `reference_offset` or nonempty `reference_text`
override among its footprints. Other placements may omit both. Format 15 extends
format 14 and retains every field
permitted by format 14, including optional tracks and vias inherited from
formats 12–13. Bottom-side placements are accepted in both formats 14 and 15.
Removing the last offset and print override restores the format required by the board's other
data. Earlier board formats reject both fields. The
[native storage contract](../formats/native-project-storage.md) defines the remaining board
envelope and its legacy encodings. The physical placement schema covers the
library-backed representation; retained marker placements have their existing
legacy identity and `pin_1_pad` rules in the engine codec.

`pcb.set_footprint_reference_offset` takes the board target, `footprint`,
`expected_revision` and an `offset` point. GUI and MCP use this transaction,
including reset. Unknown targets, stale revisions and out-of-range values are
rejected before mutation. Undo restores the previous override and saved format.

`pcb.set_footprint_reference_text` takes the board target, `footprint`,
`expected_revision`, an `appearance` object and optional `offset`. The appearance
uses the `reference_text` fields above. A null appearance resets all print
overrides. Omitting `offset` preserves position, and a zero offset removes its
override. The whole edit validates and commits as one transaction. Physical print
appearance requires a native footprint definition. The legacy marker's editor
annotation retains its earlier offset-only behavior.

`pcb.set_footprint_reference_settings` takes the board target, a `footprints`
list, `expected_revision` and a `set` object, a `reset` list or both. It writes
the same `reference_text` fields on every listed placement, except `text`, and
never the offset. `height_nm` and `stroke_width_nm` are set separately; the
stored `size` pair takes the other value from the placement. The whole edit
validates and commits as one transaction, and a refusal names each placement
that cannot take the result. See
[Edit the reference text of several footprints](../pcb/bulk-reference-text.md).

## Placement output conventions

The Base [placement file](../manufacturing/bom-and-placement.md) writes one row
per placed, populated part not excluded from pick-and-place files, with the generic `viewed_from_top` convention below. A row measures the footprint origin from the board's
[placement origin](../automation/board-commands.md#placement-origin), with X right and Y up as seen from
the top. Rotation is in whole degrees from the library's zero orientation. Top-side
rows keep that X and the board rotation. Bottom-side rows follow one of two
conventions (`BottomSide` in the engine):

| Convention | Bottom-side X | Bottom-side rotation |
| --- | --- | --- |
| `viewed_from_top` (default) | Same frame as top-side rows | The board rotation, counterclockwise seen from the top |
| `viewed_from_bottom` | Negated about the placement origin | `(360 - r) mod 360`, counterclockwise seen from below |

A bottom placement at board rotation `r` is the library footprint with local X
mirrored, then turned by `r`. Read from the top, the mirror is implied by the
side and the rotation stays positive counterclockwise, as IPC-2581 section 3.3.2
specifies for bottom-side parts. Read from below, the X axis is reversed and the
part is its unmirrored library footprint at the stated rotation. For example, a
bottom part at board X 40 mm and 30 degrees, with the origin at X 10 mm, is
written as X 30 mm at 30 degrees from the top and X -30 mm at 330 degrees from
below. Y is the same in both. Any rotation is reduced to 0 through 359, and both
conventions are exact within the board coordinate range.

For the generic `Frame::place` calculation, the caller supplies the convention;
the calculation neither saves a project setting nor selects an assembly output
profile.

Generic rows use `viewed_from_top`. An adopted [assembly output profile](../automation/board-commands.md#assembly-output-profiles)
names its convention and carries corrections per footprint definition, for packages
whose output zero orientation or centroid differs from the library's, such as a
connector whose reel orientation differs from the IPC-7351
zero component orientation. A rotation offset `o` is counterclockwise seen from the
component side, so it adds on top-side rows and on bottom-side rows read from below,
and subtracts on bottom-side rows read from the top, all modulo 360. A centroid
offset is a point of the library footprint; the profile-adjusted row reports where the board
puts that point (mirrored and turned with the footprint, then measured in the row's
convention) instead of the footprint origin. A +180 degree offset on a top part at
30 degrees writes 210 degrees; on a bottom part at 30 degrees it writes 210 read
from the top and 150 read from below. Definition-specific corrections do not affect
other packages. The selected convention applies to every bottom-side row in that
profile; generic rows and other profiles are unchanged. A board explicitly adopts
an immutable project-pinned content revision; pinning a newer revision does not
change an existing adoption.

## Assembly orientation

IPC-7351 section 7.3.1 asks that a device's orientation and polarity be defined in
the CAD data, and section 16 defines placement rotations from the library's zero
component orientation. Formats 7 through 10, 14, 15 and 21 through 26 can state both in `orientation`:

| Field | Type and constraint | Meaning |
| --- | --- | --- |
| `polarized` | Required boolean | Turning the part by a half turn changes its function, as for a diode or a tantalum capacitor |
| `pin_1` | Optional pad number of this definition | The pad an assembler aligns with the part's pin 1 or cathode mark |
| `zero` | Optional, exactly `ipc-7351` | The drawn rotation is the IPC-7351 zero component orientation |

The object is closed to unknown fields, `null` is refused for each field and for the
object, and `pin_1` must name an existing pad. The editor does not keep the statement
yet, so it declines to open or fork a definition that has one instead of dropping it;
a format-7, format-8, format-9, format-10, format-14, format-15, format-21 or format-22 definition without a statement opens normally.
Symbols and parts carry no orientation data.

Whether a part shows its orientation on the board is derived from geometry, not
saved. The copper shows it unless a quarter, half or three-quarter turn about the
centroid of the pad centres lands every pad on an identical land (same centre, shape,
size, corner radius, copper binding and plated opening) and moves at least one pad onto a
differently numbered one. For each such turn the silkscreen or fabrication drawing
must differ from itself turned the same way. The check uses fixed silkscreen paths
and rectangles and artwork on both layers, not courtyards or generated reference
text. A circular land and an equal-dimension oval compare as the same contour, and
zero-length silkscreen segments do not count. Before comparison, duplicate marks
and touching or overlapping collinear strokes on the same layer with the same
stroke width and fill are merged, so splitting or repeating a line does not create
a mark. Otherwise the check compares normalized geometry, position, size, layer,
stroke width and fill at integer nanometre precision; it does not compare rendered
ink or verify that a mark names the correct pad. A cathode bar or pin 1 dot is a
common way to break the symmetry.

`pcb.check_assembly` reports a warning for each polarized package placed on a board
that shows no mark and states no `zero`; see
[assembly orientation check](../automation/board-commands.md#assembly-orientation-check).

## Polygon pads

A polygon land stores 3–32 distinct, strictly convex vertices in nanometres
relative to the pad anchor before rotation. Its optional visual expansion is
the authored `stroke_nm` diameter, with zero for a sharp boundary. The filled
land and the round boundary stroke together define the Gerber aperture, flashed
at the pad anchor. The default surface-mount land must contain that anchor.
The same contour is used for clearance, routing contact, and zone refill.
Gerber export can omit a narrow core outline when the stroke covers the core.
If the outline is too narrow for Gerber and the stroke cannot cover it, export
reports the pad location.

In the Footprint Editor, choose **Polygon pad**, click the vertices, and press
Enter or click the first vertex to close. The editor assigns the next free pad
number. If the outline is invalid, press Backspace to remove the last vertex
and continue drawing. Open **More properties** to enter precise vertex
coordinates and a boundary stroke.

## Per-layer pad stacks

Formats 9, 10, 14, 15 and 21 through 26 accept a `pad_stack` record on a pad. Copper entries select mounting,
opposite, or an inner layer numbered from 1 starting at the mounting face.
An unlisted layer inherits the shared land. Each entry either supplies a shape
and an offset in footprint-local nanometers or explicitly omits the land.
The round plated drill and its span are independent of the copper entries.
A saved format 8 opposite-face land resolves through the same layer model.

Mask and paste each accept independent mounting-face and opposite-face
openings. An omitted opening closes the derived aperture, and an unspecified
opening uses the usual pad-derived geometry. PCB Layout uses board-local Pad
Properties overrides keyed by the placed footprint and pad number. Footprint
Editor changes define reusable defaults. Several paste openings on one face,
for a windowed thermal-pad stencil, need format 15, 21, 22, 23, 24, 25 or 26; see
[windowed paste openings](footprint-schema-v14.md#windowed-paste-openings).

## Semantic validation

JSON Schema checks object shapes, required fields, enumerations and numeric
bounds. Implementations must additionally check relationships that depend on
other fields or project state.

- A transported footprint passed to `library.check` must have the same valid
  library ID, item ID and nonzero revision required by the strict reader.
  The check does not require the footprint to be ready for publication.
- Pad numbers are distinct; `library.check` reports each repeated number with
  its authored occurrences (see
  [check library items](native-library-sources.md#check-library-items)). A rounded corner is at most half the shorter land
  dimension, a circular land has equal dimensions, and a plated drill is smaller
  than both land dimensions. A plated slot must have copper around its entire
  outline, including both ends; the board annular-ring rule checks the minimum
  remaining margin. Loading accepts any positive ring around a circular drill;
  `library.check` warns about plated drill or slot rings below 0.050 mm, rings
  around non-plated holes below 0.150 mm, resolved paste apertures with an area
  ratio of 0.66 or less by default, exposed-pad [paste coverage](#paste-coverage)
  outside the configured band, missing or non-enclosing courtyards, silkscreen
  over mounting lands and missing pin-1 markers. Through-hole pads have no default
  paste aperture; explicit paste shapes or windowed paste openings on either
  side are measured. These checks do not change the saved format.
- Drawing extents after tessellation stay within definition bounds. Lines have
  distinct endpoints, rectangles have ordered corners, and polyline segments
  have distinct consecutive points. Text is nonblank and control-free.
- An `orientation` statement appears only in footprint formats 7 through 10, 14, 15 and 21 through 26, and its
  `pin_1`, when given, names one of the definition's pads.
- Only closed silkscreen artwork has a `fill` other than `none`, and only in
  formats 23 through 26, whose filled outlines do not cross themselves. Artwork without a
  fill has a positive `stroke_nm`.
- An `assembly_label` record appears only in footprint formats 21 through 26, omits empty
  settings, and keeps `stroke_width_nm` at most half `height_nm`.
- Metadata meets the UTF-8 byte limits and trimming rules. JSON Schema's string
  lengths count Unicode characters, so its bounds alone cannot establish this.
- Placement IDs and component references resolve in the owning board/project.
  The pinned library/item/revision exists. The historical format-15 mapping is
  complete and bijective. Format 17 adds support for mapping a terminal to
  multiple pads; see the [part schema guide](part-schema.md).
- The board format agrees with the fields present. Retained legacy forms and
  no-op save bytes retain their existing compatibility behavior.

Editable authoring documents retain `pcbcraft-library-item/1` when there are no
non-plated holes or plated slots. A draft with only round holes uses
`pcbcraft-library-item/3`; any slot moves it to `pcbcraft-library-item/4`.
A draft with a per-layer pad stack uses `pcbcraft-library-item/9`, format-14
extended footprint records use `pcbcraft-library-item/10`, and windowed paste
openings use `pcbcraft-library-item/11`.
A courtyard height band or `courtyard_required` moves the draft to
`pcbcraft-library-item/13`, which also carries every format-11 feature, and
filled silkscreen artwork moves it to `pcbcraft-library-item/16`. A rule area that
allows pad nets moves it to `pcbcraft-library-item/17`, and a hole tolerance or press-fit
to `pcbcraft-library-item/18`, which carries all of these.
A castellated pad selects `pcbcraft-library-item/19` instead.
Each format keeps stable primitive IDs, draft state and revision allocation. Drafts may have
no pads; a footprint with at least one non-plated hole can also be exported with
zero pads. Export validates the published definition against the footprint contract.
Native board placement still uses an assigned schematic component and a pad mapping.
A standalone board-owned footprint without a schematic component cannot be placed.
The published schema therefore applies after export. Reopening the draft retains
the default reference offset and subsequent exports retain its new revision.

## Compatibility and versioning

Formats 1, 4, 5, 6, 7, 8, 9, 10, 14, 15 and 21 remain readable; pinned copies and bundled library
definitions keep their published format and bytes. Format 1 accepts surface and
round plated lands. Format 4 requires a circular non-plated hole and excludes
plated slots. Format 5 requires at least one plated slot and permits circular
non-plated holes. Format 6 accepts any supported mix of pads and holes.

Format 7 adds an optional `orientation` statement to format 6. Format 8 carries
legacy opposite-face copper lands, and format 9 carries per-layer pad stacks.
Format 10 requires at least one polygon pad or pad-stack feature. Format 14 adds
user-layer artwork and the other extended records, and format 15 is format 14 with
[windowed paste openings](footprint-schema-v14.md#windowed-paste-openings) on at least
one pad. Format 21 carries every format 14 record, optional windowed paste openings,
polygon geometry, optional per-layer pad stacks, `orientation` and `assembly_label`
settings. Format 22 adds optional courtyard height bands and `courtyard_required`
to format 21 in one write format. Format 23 is format 22 plus
[filled silkscreen artwork](#filled-silkscreen-artwork), which it requires.
Only formats 7 through 10, 14, 15 and 21 through 26 accept `orientation`, only
formats 21 through 26 accept `assembly_label`, and only formats 22 through 26 accept
courtyard height bands and `courtyard_required`. For new and forked definitions the exporter chooses
26 for castellated pads, 25 for a hole tolerance or press-fit, otherwise 24 for pad-net areas, 23 for filled artwork
or 22 by default. It upgrades legacy opposite-face lands into `pad_stack`.
Readers must support the selected format.

The `reference_offset` extension follows the existing format-1 optional field
convention. Earlier binaries reject unknown fields and cannot read definitions
carrying this extension. Definitions with no new data keep their existing bytes
on no-op save. The format-15 board extension provides an explicit version for
placed overrides.

Slot-bearing editor drafts use `pcbcraft-library-item/4`, or `/13` when they also
record a courtyard height band or `courtyard_required: true`. Schematic and board
clipboard envelopes carrying slots use `pcbcraft-clipboard/7` and `/8`
respectively, and `/10` and `/11` with device supply ranges in the same
fragment, provided the board fragment has no filled silkscreen polygons,
standalone silkscreen text or copied drawing arcs. A board fragment with
filled silkscreen polygons (and no standalone silkscreen text or curved
drawings) uses `/12`, one with standalone silkscreen text (and no curved
drawings) uses `/13`, and one containing curved drawings uses `/14`;
the schematic formats are unchanged.
These checks follow the actual slot geometry in the pinned definition.

### Courtyard heights and required courtyards

A courtyard rectangle in `graphics` or a courtyard object in `artwork` may
record `height_min_nm` and `height_max_nm`, the vertical space the part claims
above the board surface. Both are optional integer nanometer counts from 0 to
100 mm (canonical JSON writes plain integers; mathematically integral JSON
numbers such as `1000000.0` normalize to integers on read). An absent minimum
means the board surface and an absent maximum means no limit, so a courtyard
without either field claims all the space above the board, as before.
The minimum must not exceed the maximum; equal values are allowed. Graphics for
other purposes cannot carry a height band. A footprint may draw several courtyard
outlines with different bands, for example a low body and a raised part above it.

For two supported courtyard polygons on the same side of the board, design
checking reports an exact overlap only when their interiors overlap in plan
and their height bands share a positive thickness. Bands that only touch at
1 mm, for example, do not overlap. If no exact pair overlaps, the checker
compares the combined plan bounds and enclosing height band of any unsupported
outlines on one footprint with those of the other footprint's entire courtyard.
This conservative check can report a ring at 1.5–2 mm against outlines at
0–1 mm and 3–4 mm: their enclosing band spans 0–4 mm, including the gap.
A finding involving any courtyard with an explicit height bound (including
`height_min_nm: 0` with no upper bound) names both bands in millimeters; two
unbanded courtyards keep the plain overlap finding.

`courtyard_required: true` asks the library check to report the footprint
when it has pads and draws no courtyard. The field is written only when true;
explicit `false` is rejected.

A definition carrying a courtyard height band or `courtyard_required: true`
uses `pcbcraft-footprint/22` through `/26` according to its other features. All carry every format 21 feature alongside optional
courtyard height metadata. Earlier
formats (including format 21) refuse courtyard height bands and
`courtyard_required`. A format 22 footprint without pads needs at least one
non-plated hole, artwork, silkscreen path, or extended format-14 content.
Earlier readers refuse format 22 rather than silently dropping a height.
Removing every band and the flag omits those fields while new exports continue
to use the format selected by the remaining features; existing files retain their published format and bytes.
Clipboard envelopes keep their existing format numbers, because the footprint
definitions they embed carry their own formats.
Editable library-item drafts embed primitives rather than definitions, so a
draft that records a band or the requirement is saved as
`pcbcraft-library-item/13` (or `/16`, `/17`, `/18` or `/19` for the features above), and earlier readers refuse it rather than dropping
the fields. Drafts without either keep `pcbcraft-library-item/1`, `/3`, `/4`,
`/9`, `/10` or `/11` and their bytes, and removing the last band and the flag
returns a draft to that format.

The board-local appearance fields above extend the first format-15 implementation
before its release. Later changes to the released board contract require their
own version and compatibility review.

Offsets are additive. Adopting a definition revision with a changed default
preserves the placement's displacement and recomputes its position. A definition
update must preview that label movement along with the physical geometry before
applying the update as one undoable transaction. Keeping the absolute board
position during such an update requires an explicit choice that recalculates the
stored displacement.

### Paste coverage

`library.check` uses the copper and aperture contours, not their bounding
boxes. It uses fixed-point formulas for rectangles, rounded rectangles,
circles and ovals, and floating-point geometry for more complex shapes.

- **Exposed-pad coverage (`paste.pad.coverage`):** By default, the checker
  flags coverage outside **50% to 80%** (`500_000` to `800_000` ppm).
  This is a project default, not a standard. The checker divides the sum of
  the pad's own mounting-side paste opening areas by its copper area, rounds
  to the nearest whole ppm (ties up), then compares. It does not cap the
  result at 100%. Omitted paste counts as zero. If separate mounting-side
  paste artwork or a paste-only pad touches the copper, the checker skips
  this measurement rather than reporting a partial percentage.

  Without `paste.exposed_pads`, the checker selects the largest surface land
  only if its copper area is at least `1 mm²` and at least twice the next
  largest. Automatic selection ignores through-hole and `all_copper` pads;
  naming one explicitly returns `invalid_params`. The report records
  `exposed_pad_basis` as `"largest_pad_heuristic"` or `"explicit"`.

  Selection and coverage use the union of the mounting land and its pad-owned
  copper artwork, counting overlaps once. The extra copper does not enlarge
  default or process-derived paste. If the union fails or is disconnected,
  the base land still counts for ranking but the checker skips its coverage.
  If a base area cannot be measured, automatic selection stops for that
  footprint. Unmeasurable paste never promotes a smaller land.
- **Aperture area ratio (`pad.paste.area_ratio`):** The checker measures
  `area / (perimeter × thickness)` for resolved apertures on both faces,
  including split paste windows. It compares before rounding and reports
  the lowest failing ratio per pad, rounded down to thousandths (`per_mille`).
  By default, ratios at or below **0.660** fail (`660` `per_mille`,
  `exclusive_min`), following the general stencil design
  guideline of greater than 0.66 for area ratio in IPC-7525 (May 2000)
  §3.2.1.1 (thermal-pad stencil context in IPC-7093 §7.2.4.2). The default
  stencil foil thickness of **0.125 mm** (`125_000` nm, inside the IPC-7525
  Table 1 range) and minimum ratio can be overridden per run via
  `paste.stencil_thickness_nm` and `paste.area_ratio_min_per_mille`.
