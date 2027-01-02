# Starter physical footprints

`libraries/basic-components/footprints` contains 22 original SMD and plated-header definitions under
MIT OR Apache-2.0. The engine embeds these definitions for shared command use;
the Parts card browses symbols while the package chooser offers footprints in both editors. `pcb.place_footprint` pins the
selected definition into the project and validates its terminal-to-pad mapping.
A saved project opens from that pinned copy without consulting the built-in
catalog or fetching its source URL.

## Assigning and placing a package

From a schematic symbol's context menu, choose **Assign Footprint…**. In PCB
layout, **Layout → Place → Footprint** opens the same chooser for the
project's components, including components not yet placed on the board. A
schematic-only project can assign packages before creating a PCB. Search
and choose a package, then review the editable pad choices for each logical terminal.
The chooser shows the library, item, revision, license and dimensional source.
Each terminal may select several pads; **Unconnected pads** explicitly accounts
for remaining pads. **Assign** validates complete coverage and exclusive pad
ownership, then pins the exact definition and map. It creates no copper,
placement ID or board coordinates. The schematic wiring
and reference stay unchanged.

Assignments survive folder/archive save and offline reopen without a board.
Creating the first board explicitly adopts those exact pinned choices without
placing them; Undo restores the schematic-only choices. In the PCB chooser,
an assigned, unplaced component offers unit-aware X/Y fields and **Place on
board**. Placement uses the pinned package, selects it and centers the PCB view.
The canvas's M/drag and R controls then move and rotate it normally. Choosing a
package and placing it are separate undo steps. A modified chooser must apply
its assignment before it can place; a stale form closes without changing data.

`pcb.assign_footprint` accepts an optional board UUID, a stable `component` ID,
`library`, `definition`, `definition_revision`, explicit `mapping`, optional
`unconnected_pads` and `expected_revision`. Mapping values are a pad ID or a
nonempty pad-ID list. Native part instances open their package/requirements
form so the selected package retains its definition-owned map; `pcb.assign_footprint`
refuses another footprint or map for them, naming the selected package, and
`part.set_selection` chooses another package variant. A refused map names the
missing or unknown terminals and pads.

`pcb.place_assigned_footprint` uses the project’s pinned assignment and takes
the board, component, `x_nm`, `y_nm` and revision. Set `rotation` (0–359 whole
degrees counterclockwise) and `side` (`front` or `back`) to place the part in
its final orientation in one undo step. The defaults are 0 degrees and front.
Single and group placements use the same short check as moves. If the new pads
would connect two nets, the command names the nets and leaves the board unchanged.

The GUI, live MCP and headless MCP share the
engine command catalog. `inspect_project` reports
`project.footprint_assignments` with `placed` status and a null `board` for
schematic-only choices, and a compact `footprint_catalog` of
available built-in/project-pinned revisions. Legacy physical placements report
their effective assignment without changing saved bytes; marker-only legacy
placements remain explicit compatibility data.
Omit `board` when assigning before board creation. An explicit unknown board is
refused, and placement still requires a physical board. Existing board inspection
also retains its `board.assignments` projection.

A placed package cannot be silently reassigned: after the board has an accepted
state, **Assign** records a proposed package or mapping and **Update PCB from
schematic** reviews and applies it. Existing boards without recorded accepted
state first need explicit **Use current state** adoption in that dialog. Package
choices opened from an update review return to that review before placement;
accepted new parts enter a cursor group in PCB layout and remain unplaced until
its canvas click. Esc/right-click cancels geometry placement while retaining the
assignments. The individual coordinate-based chooser remains available separately.
Compatible terminal/pad numbers are preselected, including named terminals.
Exact revision-qualified library defaults handle known alternative numbering,
such as the starter LED's Anode → pad 2 / Cathode → pad 1. A saved mapping for
the selected package takes precedence. All defaults remain editable, and
incompatible numbering still requires an explicit mapping.
The Preferences-style mapping section separates **Symbol terminal** from
**Footprint pad** in aligned columns. **Match numbers** explicitly replaces the
mapping with equal identifiers, which can differ from a package's library default.
The chooser includes original starter packages, project-pinned physical definitions
and footprints from loaded native sources. Folder registration and native bundle
uploads use the separate Library sources manager, described in the
[native source guide](native-library-sources.md) and #92/#28. External-format
import and library-part creation remain separate workflows.

## Packages and sources

Dimensions below are millimeters. Package names use imperial size codes: 0402
has a nominal 1.0 × 0.5 mm body, while 0603 is approximately 1.6 × 0.8 mm.
Copper dimensions describe land bounds, not a 3D model. SMD revision 2 uses
original rounded corners with radius 25% of the shorter land dimension; saved
revision 1 definitions retain their rectangular copper and graphics.

SOT-23 revision 5 breaks the body outline around the solder-mask openings, and
SOT-563 revision 2 directs the pin-one mark away from pad 1's opening, so both
legends clear the default mask-clearance rule. New placements use these
revisions; projects keep the revision they pinned, and older revisions stay in
the bundled library. The flasher demo pins SOT-23 revision 5. A test places
each catalog footprint alone and requires no silkscreen findings.

| Definition | Pad width × height | Pad centers | Dimensional reference |
|---|---|---|---|
| `resistor-0402` | 0.60 × 0.60 | X ±0.525 | [Vishay D/CRCW e3](https://www.vishay.com/docs/20035/dcrcwe3.pdf), revision 14-Apr-2026, p. 11, reflow land pattern |
| `resistor-0603` | 0.75 × 1.00 | X ±0.750 | Same Vishay reference, 0603 reflow land pattern |
| `capacitor-0402` | 0.40 × 0.50 | X ±0.400 | Original choice within [Kyocera's mounting land ranges](https://ele.kyocera.com/en/product/capacitor/ceramic/mlcc-handling/mounting-01/) |
| `capacitor-0603` | 0.80 × 0.80 | X ±0.800 | Same Kyocera reference, 1608 metric range |
| `capacitor-0805` | 1.10 × 1.25 | X ±1.100 | Same Kyocera reference, 2012 metric range |
| `capacitor-1206` | 1.20 × 1.60 | X ±1.700 | Same Kyocera reference, 3216 metric range |
| `led-0402` | 0.70 × 0.50 | X ±0.450 | [Kingbright APG1005CGC-T](https://www.kingbrightusa.com/images/catalog/spec/apg1005cgc-t.pdf), DSAM9856 V11B, 12-Mar-2025, p. 1 |
| `header-1x02-254` | 1.70 × 1.70, 1.00 drill | X ±1.270 | Original demo header; square pad 1 and circular pad 2 |
| `sot23` | 0.60 × 0.70 | 1: (−0.95, 1.00), 2: (0.95, 1.00), 3: (0, −1.00) | Original demo lands; body and 1.9 mm same-side pin pitch from [Nexperia SOT23](https://assets.nexperia.com/documents/outline-drawing/SOT23.pdf), 12-Oct-2022 |
| `resistor-0805` | 0.95 × 1.45 | X ±0.975 | Vishay 20035, 14-Apr-2026, p. 11, 0805 reflow pattern |
| `resistor-1206` | 1.05 × 1.80 | X ±1.275 | Same Vishay reference, 1206 reflow pattern |
| `soic8` | 1.55 × 0.60 | X ±2.70, Y at 1.27 pitch | [Microchip ATtiny402 DS40002318A](https://ww1.microchip.com/downloads/aemDocuments/documents/MCU08/ProductDocuments/DataSheets/ATtiny202-204-402-404-406-DataSheet-DS40002318A.pdf), pp. 496–498; C04-2057-SN Rev F |
| `sot563` | 0.67 × 0.30 | Three per side at 0.50 pitch | [TI TMP102](https://www.ti.com/lit/ds/symlink/tmp102.pdf), SBOS397I, DRL0006A drawing 4223266/F (Nov-2024); 1.48 mm row centers |
| `sot323` | 0.50 × 0.60 | 1: (−0.65, 0.90), 2: (0.65, 0.90), 3: (0, −0.90) | Original demo lands; body/pitch facts from [Nexperia SOT323](https://assets.nexperia.com/documents/package-information/SOT323.pdf), 27-May-2022 |
| `sod123` | 1.00 × 1.30 | X ±1.65, cathode pad 1 | Original demo lands; body/lead facts from [Nexperia SOD123](https://assets.nexperia.com/documents/outline-drawing/SOD123.pdf), 27-May-2022 |
| `header-1x03-254`, `header-1x04-254`, `header-1x06-254`, `header-1x08-254` | 1.70 × 1.70, 1.00 drill | One column, Y at 2.54 pitch | Original generic header geometry; square pad 1 |
| `header-2x03-254` | 1.70 × 1.70, 1.00 drill | X ±1.27, Y −2.54/0/2.54 | Original generic header, odd pins left/even pins right |

These JSON definitions and vector graphics are original work from published
dimensional facts. No manufacturer artwork, PDF, third-party footprint library
or KiCad implementation is bundled. Courtyards, silkscreen and SOT-23 land sizes
are demo choices, without a manufacturing qualification claim.

The LED definition places pad 1 (cathode) on the left and pad 2 (anode) on the
right, with a cathode silkscreen mark. The starter LED symbol uses terminal 1
for anode and 2 for cathode, so the demo explicitly maps `{"1":"2","2":"1"}`.
The starter NPN symbol uses 1 Base, 2 Emitter and 3 Collector, matching
[Nexperia PMBT3904](https://assets.nexperia.com/documents/data-sheet/PMBT3904.pdf),
16-Feb-2024. Q1 in the demo is an unwired package example.

## Land patterns from component dimensions

The engine can compute surface-mount lands from a component's data sheet limits
(`board::land_pattern::calculate`). It implements the land pattern equations of
IPC-7351, section 3.1.5:

- `Zmax = Lmin + 2·JT + √(CL² + F² + P²)`, across the outer land ends;
- `Gmin = Smax − 2·JH − √(CS² + F² + P²)`, between the inner land ends;
- `Xmax = Wmin + 2·JS + √(CW² + F² + P²)`, across the land.

`L` is the terminal-to-terminal length or lead span, `T` the terminal length and
`W` the terminal width, each given as a minimum and maximum. `C` is the
difference between those limits, `F` the land fabrication tolerance and `P` the
placement accuracy. `Smin = Lmin − 2·Tmax`, and the inner span tolerance is its
RMS value `CS = √(CL² + 2·CT²)`. `Smax` depends on the family:

| Family | Equations | `Smax` |
|---|---|---|
| `chip` | IPC-7351 (February 2005) | `Smin + CS` |
| `gull_wing` | IPC-7351B | `(Lmax − 2·Tmin) − ((Lmax − 2·Tmin − Smin) − CS) / 2` |

The IPC-7351B value centers the RMS tolerance between the worst-case limits, so
gull-wing lands end closer to the heel than with the 2005 equations. For a SOIC with
a 5.80 to 6.20 mm span and 0.40 to 1.27 mm feet at level B, `F` = 0.1 mm and `P` =
0.05 mm, the lands are 1.97 mm long instead of 2.18 mm; the outer ends and the land
width are the same. The calculator takes the goal tables below from the February 2005
edition for both families. IPC-7351B changed goals for chips, so chips stay entirely on
the 2005 edition. Results are whole nanometers before the standard's round-off.

A footprint generated with the earlier 2005 gull-wing equations keeps its pads, and
the deviation check may report a difference. Generate it again to get the new lands.

| Family | Toe, heel and side goals | Lands |
|---|---|---|
| `chip` | Table 3-5 from a 1608 metric (0603) `nominal_length_nm`, Table 3-6 below it | Pad 1 left and pad 2 right on the X axis |
| `gull_wing` | Table 3-2 above 0.625 mm pitch, Table 3-3 at or below it | Two rows along Y; pin 1 at the top of the left row, numbered counterclockwise |

A chip's table follows the stated `nominal_length_nm` of its size code (1608
is 1,600,000 nm), not the midpoint of its measured limits: a 1608 part with a
1.50 to 1.65 mm length still uses Table 3-5. The land equations use the measured
limits. Chips require this field; gull-wing packages refuse it.

The `density` level selects the A (most), B (nominal) or C (least) column. A
gull-wing package whose `Smin` does not clear its maximum body width uses the
reduced heel goals of note 1 to Tables 3-2 and 3-3, unless its terminal length
tolerance exceeds 0.5 mm. Supply `body_width` for gull-wing packages when that
tolerance is at most 0.5 mm; above it, the width is optional.

Gull-wing centers are spaced at exactly the supplied pitch. If an odd
nanometer pitch and an even number of lands per row put the centered positions
between grid points, both rows shift by half a nanometer toward negative Y.
Rows with two or more lands require a land width strictly less than the pitch;
a two-pin package has only one land per row, so this check does not apply.

The calculation also refuses reversed or out-of-range limits and tolerances, a
missing or out-of-range gull-wing pitch, a missing pin count or one that is odd
or outside 2 to 1024,
a missing or out-of-range chip `nominal_length_nm`, inputs that carry the other
family's fields, terminals that meet inside the body, opposite lands that would meet after nanometer rounding,
and lands that exceed the native footprint's size or coordinate limits. The
actual gap between rounded opposite lands can differ from the reported
`Gmin` equation value. Tools that follow another revision of IPC-7351, or
manufacturers' own land patterns, may give different values.

`board::land_pattern::deviation` compares an existing footprint with a
previously computed land pattern. It matches pads by number and reports the
existing minus the computed centre X and Y and bounding-box extents along
local X and Y. Comparison runs in the footprint's drawn coordinate frame
against IPC-7351 zero orientation (`orientation.zero` is not read), so a
footprint drawn rotated 90° reports large centre deltas and swapped extents.
The compared land is the copper on the mounting face: a padstack override
supplies its own offset from the pin anchor, dimensions, shape and rotation. Mask and
paste openings do not count. A matched pad with deliberately omitted or invalid mounting
copper is refused rather than reported as an exact match. Only centres and bounding-box
extents of the mounting-face copper are compared; corner style is not compared separately.
Rectangular, rounded-rectangle, circular and oval lands at 0° or 180° keep their width and
height and swap them at 90° or 270°. Polygon, compound, chamfered-rectangle and trapezoid
lands are measured from their actual rotated mounting-face copper bounding box (including
polygon stroke, compound primitives, trapezoid taper and analytic offset), rounded to the
nearest nanometer with halves away from zero. A matched through-hole pad
or a matched land at any other angle is refused. Computed lands without a matching pad and pads without a matching
land are listed separately. Duplicate footprint pad numbers are refused,
whether or not they match a computed land. A signed centre or extent
difference outside the 64-bit nanometer range is refused instead of wrapping.

The shared read-only `library.check_land_pattern_deviation` command exposes
the same calculation and deviation comparison to automation and the Footprint
Editor. Supply either a captured footprint authoring `item` or a loaded
`library`, `definition` and `definition_revision`, together with `input` and
an optional non-negative `tolerance_nm`. It returns `standard_edition`
(the edition of the equations; `pattern.goals.edition` names that of the goal table),
`footprint`, `pattern`, `report`, `largest_deviation_nm`, optional
`within_tolerance` and `saved: false`, without requiring an open project or
changing any document or history, including in read-only sessions and live or
headless MCP with `inspect: false`. In the Footprint Editor, **Library → Check
land pattern…**, the Library ribbon **Land pattern** action, and the Footprint
Properties **Land pattern** section open the read-only dialog. It checks the
current editor snapshot on open using the command’s item handler; saving is
not required. The desktop uses a background thread; the browser sends the
snapshot to an isolated worker. If that worker cannot start, the dialog shows
an error instead of running the check on the UI thread. Changing inputs or
editing the footprint hides the old result.
Select **Run check** to compare again. The maximum deviation and pass/fail
limit are shown in exact nanometers.

### Footprints generated from a land pattern

The read-only `library.generate_land_pattern_footprint` command builds a new
footprint draft from the same `input` (`board::land_pattern::generate`), or from
a built-in [package preset](#package-presets) in its place. The
`footprint` parameter names it: an explicit `id` and display `name`, never
derived from each other; `body_length` limits along the lead rows, required for a
`gull_wing` `input` and refused for `chip` and for presets; and optional `reference_prefix` (default
`U`, at most 4 bytes in UTF-8) and `default_value` (default the name, at most 256
bytes). A gull-wing `input` must include
`body_width`. The reply has `standard_edition`, `pattern`, the authoring
`item` and `saved: false`; no library, document, project or history changes,
including in read-only sessions and live or headless MCP with `inspect: false`.
Pass the `item` to `library.prepare_publication` to publish it like any other
footprint.

The draft is in IPC-7351 zero orientation, with the calculator's lands and
values before round-off:

- one rectangular surface pad per computed land, so
  `library.check_land_pattern_deviation` with the same `input` reports zero
  deviation;
- a fabrication rectangle of the nominal body (the midpoint of each limit): a
  chip's `lead_span` by `terminal_width`, a gull-wing's `body_width` by
  `body_length`;
- a courtyard rectangle around every land and the maximum body, grown by the
  courtyard excess of the selected IPC-7351 table;
- silkscreen lines along the two body edges that cross the gap between the land
  rows, just outside the maximum body, stopping the default silkscreen pad
  clearance (0.25 mm) plus half the default 0.15 mm silkscreen stroke short of the
  lands. When the gap is too narrow, as on small chips, the lines are left out.
  Gull-wing drafts also get a pin 1 bar, the width of land 1 and the same
  distance beyond its outer end along the row.

The source summary records the editions, table and density level, and the preset with
its data sheet when one was used. The Footprint Editor dialog is not available yet.

### Package presets

The read-only `library.land_pattern_presets` command lists built-in packages whose
dimension limits were read from a manufacturer's data sheet. It takes no parameters
and needs no open project. Each preset has an `id`, `revision`, `name`, `license`,
`dimensions` and the `source` table they come from:

| Preset | Package | Source |
|---|---|---|
| `chip-resistor-1005` | 0402 | Panasonic Fixed Resistors 2026.12, page 7, ERJ2G |
| `chip-resistor-1608` | 0603 | the same, page 7, ERJ3G |
| `chip-resistor-2012` | 0805 | the same, page 7, ERJ6G |
| `chip-resistor-3216` | 1206 | the same, page 43, ERJP08 |
| `chip-capacitor-1005` | 0402 | Yageo X5R 4 V to 50 V, V.32, page 3, Table 1, code CB |
| `chip-capacitor-1608` | 0603 | the same, code DB |
| `chip-capacitor-2012` | 0805 | the same, code EA |
| `chip-capacitor-3216` | 1206 | the same, code FB |
| `soic-8` | SOIC-8, 1.27 mm pitch | TI LM358 data sheet SLOS068AB, page 54, drawing D0008A |
| `soic-14` | SOIC-14, 1.27 mm pitch | TI SN74HC00 data sheet SCLS181H, page 35, drawing D0014A |
| `soic-16` | SOIC-16, 1.27 mm pitch | onsemi 98ASB42566B issue M, case 751B |
| `soic-16-wide` | SOIC-16 with a 7.5 mm body, 1.27 mm pitch | TI SN74HC595 data sheet SCLS041J, page 31, drawing DW0016A |
| `tssop-14` | TSSOP-14, 0.65 mm pitch | TI SN74HC00 data sheet SCLS181H, page 32, drawing PW0014A |
| `tssop-16` | TSSOP-16, 0.65 mm pitch | TI SN74HC595 data sheet SCLS041J, page 37, drawing PW0016A |
| `tssop-20` | TSSOP-20, 0.65 mm pitch | TI SN74HC245 data sheet SCLS131F, page 22, drawing PW0020A |
| `sot-23-6` | SOT-23-6, 0.95 mm pitch | onsemi 98AON34321E issue B, case 527AJ |
| `tsop-6` | TSOP-6, 0.95 mm pitch | onsemi 98ASB14888C issue W, case 318G |

The `soic-16` drawing gives the lead span, body width and body length only as basic
dimensions. Their limits are calculated from the drawing's profile tolerances, and the
preset's `source` says so.

To use one, pass `preset` instead of `input` to
`library.generate_land_pattern_footprint`. Density and process tolerances stay part
of the request:

```json
{
  "preset": {
    "id": "chip-resistor-1608",
    "density": "b",
    "fabrication_tolerance_nm": 100000,
    "placement_tolerance_nm": 50000
  },
  "footprint": {"id": "r-0603", "name": "R 0603", "reference_prefix": "R"}
}
```

The reply also names the `preset` with its `revision`. The draft is the same as with
the preset's dimensions typed in. A request with both `input` and `preset`,
or with neither, is refused, and so is an unknown preset ID.

The SOIC, TSSOP, SOT-23-6 and TSOP-6 presets also set the pitch, pin count, body width
and `body_length`, so leave `body_length` out of `footprint`:

```json
{
  "preset": {
    "id": "soic-14",
    "density": "b",
    "fabrication_tolerance_nm": 100000,
    "placement_tolerance_nm": 50000
  },
  "footprint": {"id": "soic-14", "name": "SOIC-14"}
}
```

SOIC foot lengths have wide limits, and the standard's equations turn them into long
lands. At density level B with the tolerances above, the `soic-14` lands reach about
0.65 mm further under the body on each side than TI's example board layout; the outer
ends and the land width agree within 0.05 mm.

Presets for packages with an exposed pad and for SOT-23 with 3 or 5 pins are not
available yet.

A preset describes the cited series or drawing, not every part of that size. Thicker
capacitors of the same size code can have wider limits, and another manufacturer's SOIC
can have a different foot length, for example; compare the limits with
your part's data sheet and type them into `input` when they differ.

The presets are compiled in from `chip.json` and `gull-wing.json` in
`libraries/land-pattern-presets`. Each file is an object with `format` and `presets`.
Format `pcbcraft-land-pattern-presets/1` describes `chip` packages only;
`pcbcraft-land-pattern-presets/2` adds `body_width`, `body_length`, `pitch_nm` and
`pin_count` for `gull_wing` packages, which need all four. The command reply lists the
presets of both files as format 2.
IDs are unique and stay fixed; a corrected dimension raises `revision`. `source.page`
is the page number printed in the document, or the page counted from the start where
none is printed. Unknown fields, missing source fields,
dimensions the calculator refuses, a `nominal_length_nm` more than 10% of itself
outside the `lead_span` limits and a lead row longer than the maximum `body_length` make
the whole file invalid. Your own preset files can't
be loaded yet.

## Definition and placement contract

The [footprint format specification](footprint-schema.md) defines field ownership,
reference defaults and overrides, coordinate transforms and compatibility, with
machine-readable schemas for canonical definitions and physical placements.

New exports and published revisions use `pcbcraft-footprint/22`, which supports
all of the pad, hole and per-layer pad-stack types below, the extended geometry
and records of the [format 14 contract](footprint-schema-v14.md), such as
concave pads, non-plated slots and user-layer artwork, optional assembly
orientation and label settings, and
[courtyard heights and requirements](footprint-schema.md#courtyard-heights-and-required-courtyards).
A footprint with filled silkscreen artwork uses `pcbcraft-footprint/23` instead, and one with a rule area that
[allows pad nets](footprint-schema-v14.md#allow-the-nets-of-some-pads) uses `pcbcraft-footprint/24`.
A [hole tolerance or press-fit](footprint-schema-v14.md#hole-tolerance-and-press-fit) uses `pcbcraft-footprint/25`.
A [castellated pad](footprint-schema.md#castellated-pads) selects `pcbcraft-footprint/26` instead.
Existing files retain their original format
(including historical `pcbcraft-footprint/8` for opposite-face lands,
`pcbcraft-footprint/9` for per-layer copper or process openings,
`pcbcraft-footprint/10` for convex polygon pads, `pcbcraft-footprint/14` for
extended records, `pcbcraft-footprint/15` for windowed paste openings and
`pcbcraft-footprint/21` for assembly label settings); use the
document's `format` field to select its schema. A native footprint document has `library`, `id`, positive `revision`, `name`,
`license`, `source`, `pads` and `graphics`. `source` records `kind: "original"`,
`reference` and `locator`; it describes provenance and is never fetched on load.
Identity is the library/item/revision tuple, independently of the file's location.
A conflicting definition claiming an already-pinned identity is refused.

Pads have a unique `number` of 1–8 letters, digits, `+`, `-` or `_`, an
integer-nanometer `center`, positive `width_nm` and `height_nm`, whole-degree
counterclockwise `rotation` in 0…359 and a `shape` of `rectangle`,
`rounded_rectangle`, `circle`, `oval` or a [polygon record](footprint-schema.md#polygon-pads). Rounded rectangles carry a positive
`corner_radius_nm` at most half the shorter dimension. Other shapes omit that
field (zero); circles require equal width and height. Surface lands use
`copper: "component_side"` without a drill. Plated through-hole lands use
`copper: "all_copper"` and either a positive `drill_nm` smaller than both land
dimensions or a [plated slot](footprint-schema.md#published-definition-fields).
The slot has independent finished width, full length and rotation. It remains
on all copper layers when the footprint is rotated or moved to the back. The
hole must fit inside the land; the design check reports the smallest copper
margin around the opening. A [format 8 footprint](footprint-schema.md) can override the opposite-face
copper of a circular plated pad. In formats 9, 10, 14, 15, 21 and 22, **Pad Properties** can override
copper on individual layers and define separate mask and paste openings.
A format 15, 21 or 22 pad can carry a [windowed paste pattern](footprint-schema-v14.md#windowed-paste-openings)
of several paste openings on one face.
The connector's barrel still spans the board when an inner land is omitted.
Fabrication export writes straight plated and non-plated slots in their
respective drill files, using the finished slot width. See the
[format 14 contract](footprint-schema-v14.md#pads-and-finished-openings) for
non-plated slots. Footprints allow up to 1,024 distinct pads,
and formats 4, 6, 7, 14, 21 and 22 also support footprints made only of mechanical holes.
Each format allows up to 64 graphics. Graphics use the
same rectangular geometry and a `purpose` of
`fabrication`, `silkscreen` or `courtyard`. Coordinates and dimensions are bounded
by 100,000,000 nm; unknown fields and invalid geometry fail validation.

In the Footprint Editor, choose **Draw → Non-plated hole**, place the center,
then edit its center and finished diameter in Properties. The shared editor
accepts the same `non_plated_hole` primitive through `app.library_edit`. These
holes belong to the footprint and carry no schematic terminal mapping. An assembly
orientation statement is supported in footprint formats 7 through 10, 14, 15, 21 and 22, with any supported mix of holes. When
placed, holes follow rotation, side changes and movement. Board inspection lists their
transformed centers and diameters, separately from pads. Routing and design
checks treat the circle as a mechanical obstacle without adding a net.
Fabrication sends these openings to a [separate non-plated drill file](../manufacturing/drill-files.md#fabrication-drill-files),
not to the plated drill or copper, mask or paste layers.

Optional `artwork` adds up to 256 parameterized drawing objects. Each carries a
`purpose` (`fabrication`, `silkscreen`, `courtyard`) and `graphic` with editable
`geometry`, physical `stroke_nm` and `fill: "none"`. The shared geometry supports
lines, rectangles, circles, arcs, polylines and stroke text as described in the
[symbol format](symbol-library.md). Board DRC checks the complete silkscreen paths
against solder-mask openings. Absent artwork is omitted on save, preserving
legacy definitions. These fields were introduced in `pcbcraft-footprint/1`. Old readers
will reject unknown fields/shapes rather than silently dropping them. Later
authored fields take a new format instead: `pcbcraft-footprint/7` adds the optional
[assembly orientation](footprint-schema.md#assembly-orientation) statement, and the earlier formats refuse it.
`pcbcraft-footprint/21` retains orientation and adds optional [assembly label settings](footprint-schema.md#assembly-label), and
`pcbcraft-footprint/22` adds optional [courtyard heights and requirements](footprint-schema.md#courtyard-heights-and-required-courtyards).
`pcbcraft-footprint/23` is format 22 plus [filled silkscreen artwork](footprint-schema.md#filled-silkscreen-artwork), and is written only
for a footprint that has it. `pcbcraft-footprint/24` adds rule areas that
[allow the nets of some pads](footprint-schema-v14.md#allow-the-nets-of-some-pads) in the same way.
`pcbcraft-footprint/25` does so for a
[hole tolerance or press-fit](footprint-schema-v14.md#hole-tolerance-and-press-fit).

Placement supplies the built-in definition ID and an explicit `mapping` object
from symbol terminal ID to one pad-number string or a nonempty list of pad-number
strings. The mapping parameter of `pcb.assign_footprint` and `pcb.place_footprint`
allows up to 1,024 distinct terminal entries and at most 128 pads in one terminal's
array. Direct `pcb.place_footprint` still resolves only built-in definitions. For a
larger native footprint, select its native package or use `pcb.assign_footprint`,
then call `pcb.place_assigned_footprint`. Native part packages and saved mappings
allow up to 1,024 pads per terminal,
within the footprint's total pad limit. Mapping validation, placement, board views
and cross-probing preserve the complete identifier spelling, including alphanumeric
names and numeric-looking names such as `01`. Complete maps support up to 1,024
terminals and 1,024 pads. A footprint or symbol over its limit is refused with
an error that names the limit and the count; a larger map is refused. Non-plated
holes are not part of the mapping. Every terminal must appear once in the
mapping, and every pad must appear exactly once in either a terminal mapping or
`unconnected_pads`. Two-pad callers may instead supply the legacy `pin_1_pad`
shortcut; it cannot be combined with `mapping`. Invalid assignments change
neither the project nor its undo history.

Board instances carry the pinned identity, mapping, origin and optional rotation;
geometry remains in the definition. Rotation transforms pad centers and every
rectangle corner together. Coordinates use board axes with positive Y down.
A 90-degree counterclockwise footprint rotation maps local `(x, y)` to `(y, -x)`
after side mirroring. Quarter turns retain exact integer coordinates, and other
whole-degree angles round to the nearest nanometer. Fit and hit bounds include
the physical graphics. Surface copper renders on the front/component
side, independently of the active layer; hiding front copper hides these SMD
pads. The engine projects each physical pad's copper membership as explicit layer
UUIDs in physical stack order. Plated lands span all copper layers, remain visible
while any occupied layer is visible, and retain their cut-out drills. They use the
active copper layer's color when it is visible, otherwise the first visible layer
in physical stack order. This does not move a surface pad onto another layer.
Front copper defaults to red and back to blue; internal layers alternate purple
and green defaults. Every layer swatch opens a shared color form with Apply,
Cancel and Reset to default. Overrides follow board/layer UUIDs through renaming,
are shared by views of the same board, and persist in local editor settings.
Engineering files, package definitions and document undo never contain those colors.
Unconfigured physical pads retain explicit component-side/all-copper compatibility
bindings, using front red/plated gold until a real stackup is authored; projection
never invents copper identities. Marker-only legacy pads still have no metal.
Technical graphics follow their corresponding visible
layers; new views hide fabrication and courtyard graphics by default. Existing
view arrangements preserve their saved visibility choices, and Layers can show
the detail graphics. Pad numbers use light or dark ink according to copper brightness,
sized and oriented to fit the land. Connected pads also show snapshot-local Net Inspector labels when both
lines fit; these labels are derived presentation and never persist net identity. With multiple
sheets, the annotation includes its owning sheet name and is independent of the
active schematic view.
Arbitrary pad shapes and general library source registration remain future work.

The marker-only `generic-through-hole-2` compatibility definition is unchanged.
It does not acquire physical copper or drill geometry from its name. Existing
projects retain their original definitions and encoding until explicitly edited;
the updated [Dual LED demo](../../examples/README.md) is a new physical example.
The [native storage guide](../formats/native-project-storage.md) specifies board versions 5–7
and pinned footprint paths.

## Silkscreen settings

Open **Layout → Board → Setup** (or **Board setup…** in the Layers panel)
and choose the **Silkscreen** page to set text height, stroke width and pad
clearance. Fields accept the current display unit or an explicit suffix such as
`1 mm` or `6 mil`. **Apply board setup** makes one shared, undoable board edit,
together with any staged layer or stackup edits; Cancel discards the draft. The settings travel with the
project and apply across its PCB views, independently of application theme and
zoom. An edit prepared against an older revision is refused.

The initial style is 1.0 mm text height, 0.15 mm stroke width and 0.25 mm clearance
from solder-mask openings. These are chosen defaults informed by
[JLCPCB's ordering instructions](https://jlcpcb.com/help/article/instructions-for-ordering)
(1 mm text and 0.15 mm lines) and its
[character design guidance](https://jlcpcb.com/blog/character-design-specifications)
(0.25 mm recommended pad clearance), consulted 7-Nov-2026. Settings permit other
positive text/stroke dimensions for other processes; they are design parameters,
not a substitute for manufacturing rules or DRC.

Starter SMD revision 4 and header revision 3 use `silkscreen` centerline paths,
with `points` in local nanometers and a `closed` flag. The `reference` field names
`pcbcraft-technical-1`, a smooth, proportional stroke font derived from the
OFL-1.1 [Relief SingleLine font](https://github.com/isdat-type/Relief-SingleLine).
Its [data, notices and conversion recipe](../../crates/engine/assets/fonts/pcbcraft-technical/README.md)
ship with the engine. It includes real lowercase forms and uses a question mark
for unsupported characters. Reference text is derived from the component
reference and placed using its complete ink bounds, including Q's descender. Text height
specifies nominal capital height; curves retain the font's optical overshoot.
Stroke width and minimum ink spacing remain physical quantities. The earlier
`pcbcraft-stroke-1` geometry and legacy rectangle graphics remain available for
older pinned definitions without changing their saved data.

The optional `reference_offset` adds a local X/Y displacement to the automatic
anchor. In the Footprint Editor, select **Definition**, enable **Generate
silkscreen reference**, and set the offsets in Properties. The canvas previews
the template as `REF`, unclipped and in the normal silkscreen colour, so it is
easy to position. **This reference may violate the default pad clearance**
appears below the offset fields when the template approaches a pad. Board DRC
checks the placed reference and actual mask openings. A board placement can
add its own offset, and its
component still supplies the printed reference text.

Selecting reference lettering opens **Silkscreen text** in PCB Properties. The
component reference remains visible alongside **Printed text**, font, size,
stroke width, local rotation, alignment, visibility and offsets. Clear **Use
part reference** to print local words such as `Power input`. These edits
belong to the placed footprint and its Gerber ink. **Rename… → Rename part**
explicitly changes the shared component reference through its validated command,
including the schematic. A local text literal retains its wording across a
component rename. **Reset silkscreen** restores inherited wording and appearance.
Body selection offers **Edit silkscreen text** to recover hidden lettering.
A dashed view-only leader connects selected or moving text to its footprint,
independently of unrouted electrical airwires. Selection lightens the copper and
technical-layer colors, including the generated reference and fixed silkscreen.
The Properties fields use aligned label/value columns; position offsets expand
under **Position**, and Apply/Reset remain below the scrolling fields in short
windows. Editing a dimension creates its local size override automatically.
Fixed footprint silkscreen paths and artwork still belong to the pinned library
definition; these reference controls do not provide individual board-instance
editing of those objects.

Passive footprints use two short silk lines outside the pads, LEDs a cathode
bar, and SOT-23 a clipped body outline and an external triangular pad-1 marker.
The earlier 0.08 mm hollow polarity boxes are absent from these revisions.
Layout, 3D preview, and Gerber export preserve the complete silkscreen strokes.
Run Board DRC to review spacing between the ink and solder-mask openings on
each face before exporting. Pad numbers and net labels are editor annotations,
independent of the printed silk settings.

The command `pcb.set_silkscreen` takes an optional board UUID, `expected_revision`
and a `settings` object with integer `text_height_nm`, `stroke_width_nm` and
`pad_clearance_nm`. Text height is positive and at most 10 mm, stroke width is
positive and at most half the height, and clearance is 0…10 mm. Invalid settings
change neither geometry nor history. The default style is a compatibility
constant; authoring a different style stores it under board format 6.
