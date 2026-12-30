# Board materials and dielectric construction

The engine stores project-local material definitions and their use in one physical
stackup. `pcb.set_board_setup` validates and adopts the complete candidate
with the caller's `expected_revision`, so construction, material references and
dimensions change in one undo step. The command is shared by GUI and MCP.
**Layout → Board → Setup** or **Layers → Board setup…** opens the Craft settings
form with Board editor layers, Physical stackup, Materials, Silkscreen and Profiles pages.

Rigid presets accept every even copper count from 2 through 64. Explicit rigid
setup documents also accept valid alternating stacks with odd counts of at least
three. A single-copper [metal-base construction](#single-copper-metal-base) is
separate. Surface and surviving inner-layer identities remain stable.
Populated-board changes require explicit front/all-copper binding consent; the GUI
supplies it when Apply is chosen after showing the changed pad-span behavior.
Occupied drawing layers cannot be removed. Reductions that would discard authored
thickness/construction data are refused until those fields are cleared deliberately.
Unused optional technical layers can be removed or added, while this editor retains
copper, Board Outline and courtyard layers. Per-view visibility remains separate.

The first setup draft proposes a two-layer, 1.6 mm FR-4 board with nominal
1 oz (35 µm) copper on both faces and a 1.53 mm dielectric core. These are editable
starting choices, adopted only on Apply. Existing configured boards retain their own
values. The nominal 1 oz/35 µm convention is also used in Rogers' published
[RO4003C material information](https://www.rogerscorp.com/advanced-electronics-solutions/ro4000-series-laminates/ro4003c-laminates);
this preset is original PCBcraft configuration, without a supplier qualification.
The two-layer chooser also offers 2 oz/70 µm FR-4 and a generic high-Tg FR-4 family.
Changing copper count retains existing dimensions; newly added gaps remain unknown.

The Physical stackup page shows an illustrative laminate cross-section aligned with
the table rows, finished copper/dielectric thicknesses,
and their laminate total. Blank values stay unknown. **Fit unlocked dielectrics**
distributes the exact residual thickness after copper and locked dielectric gaps;
all fixed thicknesses must be specified and the resulting gaps must remain positive.
Each dielectric supports tolerance, a descriptive label, core or ordered prepreg
construction, pinned material selection, and ply glass/resin/nominal stock fields.
Stock ply thickness is never counted again as finished laminate thickness.

Materials supports project-local specifications with sourced Tg and Dk/Df reports,
including Tg method, basis, frequency, test method and specimen conditions. Existing
pins are immutable: **Technical details → Add specification…** retains the old reports
and creates a distinct revision; choosing that revision for a dielectric is explicit.
Saving a material only stages it in the form. Apply commits the entire board draft
and Cancel discards it.
No electrical value, supplier property or manufacturing qualification is inferred.
[`pcb.estimate_impedance`](impedance.md) reads the outer dielectric, copper and
[solder mask](#solder-mask-entries) entries for an outer-layer microstrip estimate.
The [read-only `pcb.calculate_impedance` interface](../capabilities/pcb.md) shares
the [report envelope](impedance.md#report), not every estimate field, and can
resolve inputs from pinned reports for [single-ended stripline](#single-ended-stripline),
[outer-layer microstrip](#outer-layer-microstrip)
and [edge-coupled stripline](#edge-coupled-stripline).
`edge_coupled_microstrip` remains unsupported until follow-up work builds on the
single-ended microstrip model (#1235); other impedance calculations and
manufacturing-profile/rule editors remain follow-up work.
The standalone [fabrication profile document and codec](../formats/fabrication-profiles.md)
are available. Attaching, adopting and pinning profiles on a board remain planned. See
[project settings and fabrication profiles](../design/pcb-representation.md#project-settings-and-fabrication-profiles)
for their import, pinning and update contract.

## Single-ended stripline

`pcb.calculate_impedance` estimates `estimate.z0_ohms` from `width_nm` (`forward`), or
returns `estimate.width_nm` and the achieved impedance for a `target_z0_milliohm`
(`inverse_width`). For example, use an inner trace of 35,000 nm copper in a uniform
Dk 4.2 laminate between adjacent planes, with 150,000 nm of dielectric on each side
(`symmetric_stripline`) or 150,000 and 250,000 nm (`asymmetric_stripline`). Try a
300,000 nm width. Buried traces omit `inputs.cover` and `cross_section.cover`;
`method.cover_rule` is `not applicable: buried`.

The lossless TEM model uses [Cohn's centred stripline](https://doi.org/10.1109/TMTT.1954.1124875)
and, for offset traces, the [two half-capacitance approximation](https://www.aavico.com/academy/toolkits/stripline-impedance):
the harmonic mean of the two centred impedances. For each dielectric height `h` and
positive finished copper thickness `t`, the reflected spacing is `B = 2h + t`.
Below `W/B = 0.35` the strip's two edges interact, so the model uses the narrower effective
width `We/B = W/B − (0.35 − W/B)² / (1 + 12 t/B)` of I. J. Bahl and R. Garg, "A Designer's
Guide to Stripline Circuits", Microwaves, January 1978, pp. 90–96, as restated in
[Steer, section 3.7](https://eng.libretexts.org/Bookshelves/Electrical_Engineering/Electronics/Microwave_and_RF_Design_II_-_Transmission_Lines_(Steer)/03:_Planar_Transmission_Lines/3.07:_Stripline).
The two forms meet at 0.35 without a step. For example, 50 Ω at Dk 4.2 between planes
150,000 nm away needs a width of about 100,600 nm in 35,000 nm copper, where `W/B` is 0.30.

Both sides must satisfy `0.05 ≤ W/B ≤ 2` and `t/B ≤ 0.25`, with `1 ≤ Dk ≤ 128`
and far/near height at most 2. Outside this envelope or the reachable target range,
`status` is `unsupported` and `method.validity.in_range` is false. A whole-nanometer
width missing the target by more than 0.1% also returns no estimate, but is in range.
This residual is not an accuracy guarantee. Cohn's centred accuracy statement does not
bound offset error. Against an independent 2-D boundary-element solution at `t/B` from
0.0005 to 0.25, the largest deviation was under 1.5% centred and 2.5% offset, both below
`W/B = 0.35`; the offset one is at a far/near height of 2 with thin copper. At `W/B` 0.35
and above it was 1.2% and 1.1%. These are samples, not a bound. Neither
geometry has a guaranteed numeric error limit; the result
is an unverified estimate, not a field solution or proof of plane continuity.

## Outer-layer microstrip

For `surface_microstrip`, `pcb.calculate_impedance` uses the model of
[`pcb.estimate_impedance`](impedance.md#method), inside the same
[validated scope](impedance.md#validated-scope). `forward` takes `width_nm`, and
`inverse_width` returns the whole-nanometer width for a `target_z0_milliohm`. Both return
`estimate.z0_ohms`, `estimate.effective_dk` and `estimate.delay_ps_per_mm`, the figures
`pcb.estimate_impedance` gives for that width. The cover comes from the request, the side's
solder mask or `uncoated`.

A section outside the scope, a target no width in it reaches, and a stackup request whose
reference layer has only hatched zones return `unsupported` with `method.validity.in_range`
false. Hatched zones are refused before a missing input is asked for. As for stripline, a
target missed by more than 0.1% at whole nanometers returns no estimate but is in range. A `cross_section` can't say whether its plane is hatched, so the
refusal for a hatched plane returns none to try again, and one returned earlier isn't checked
for it.

## Edge-coupled stripline

`pcb.calculate_impedance` estimates `estimate.even_ohms`, `estimate.odd_ohms` and
`estimate.zdiff_ohms = 2 × estimate.odd_ohms` for two identical centred inner traces
(`edge_coupled_stripline`) from `width_nm` and edge-to-edge `gap_nm` (`forward`), or
solves `estimate.gap_nm` at fixed `width_nm` for `target_zdiff_milliohm` (`inverse_gap`).
Any `gap_nm` supplied in `inverse_gap` mode is ignored as a search bound, and
`inverse_width` is refused as `unsupported`. Buried pairs omit `inputs.cover` and
`cross_section.cover`; `method.cover_rule` is `not applicable: buried`.

The lossless TEM model uses [Cohn's coupled-strip conformal solution](https://doi.org/10.1109/TMTT.1955.1124973),
pp. 29–38, eqs. (2)–(6), (18) and (20), anchored to [Cohn's centred single-strip wide-strip impedance](https://doi.org/10.1109/TMTT.1954.1124875)
for finite copper thickness. Adjacent dielectric heights on both sides must be equal
and positive (`h`), finished signal copper thickness (`t`) must be positive, and
`1 ≤ Dk ≤ 18`. With `B = 2h + t`, the envelope requires `0.35 ≤ W/B ≤ 1.5`,
`0.05 ≤ S/B ≤ 2`, `t/B ≤ 0.15` and `S ≥ 5t`. Offset coupled stripline (unequal
heights) and sections outside this envelope return `status: "unsupported"` with
`method.validity.in_range: false` and no `estimate`. In `inverse_gap` mode, the
achievable interval is defined by the forward differential impedances at the minimum
and maximum valid gaps rounded to integer milliohms; targets outside that interval
return `unsupported` with `in_range: false`, while a whole-nanometer gap missing an
in-bracket target by more than 0.1% returns `unsupported` with `in_range: true`.
No uniform physical error bound is asserted; every result remains an unverified
estimate, not a field solution or proof of plane continuity.

`edge_coupled_microstrip` is unsupported until follow-up work builds on `#1235`'s
single-ended microstrip model.

## Review a setup edit

`pcb.preview_board_setup` takes the same `setup`, optional `silkscreen` and
`resolve_existing_footprints` values as Apply, with `expected_revision` and an
optional explicit `board` UUID. It returns `board_setup_preview`: removed and
added layer identities, surviving copper layers' changed one-based positions,
and affected tracks, through vias, zone outlines, drawings and footprint pads
by ID and kind. Pads use a footprint ID and pad number. Each affected object's
`layers` lists the original layer or original copper span in stack order. When
an all-copper pad or through via expands to new layers, those layers appear in
`added_layers`, not in its original span. Zone outlines are intent, not filled
copper. The report states whether populated-board consent is required and gives
the category and short message of any refusal found by the same candidate
validation and edit preparation as Apply. To obtain structured affected-object
details, call Preview; Apply returns only the refusal itself. No object is
deleted or reassigned by a review.

The returned `plan_token` is a disposable session-local capability. Pass it to
`pcb.set_board_setup` with the identical candidate, consent and silkscreen
settings to apply that review; changing consent requires another preview.
A later preview replaces it; `pcb.cancel_board_setup_preview` revokes only the
named current token. An edit, Undo, Redo or reopening invalidates it, as does
adopting a saved snapshot even if the revision does not change. Another session
cannot use it, even on the same saved project. Successful Apply consumes it,
including a no-op; a refused Apply does not. The recovery journal records the
resulting document changes, not the spent token. Omitting the token retains
ordinary revision-checked Apply behavior.

Preview and cancellation change neither the project snapshot, saved bytes,
revision nor Undo/Redo. One bounded review (at most 8 MiB serialized) is retained
outside history. Native callers read the same typed report through
`Session::board_setup_preview`. Complete changes lists have a 2 MiB encoded budget,
charged before retaining each object's copper span. Preview fails instead of
truncating an oversized list, leaving any current token and authored state
untouched. This reporting budget does not change Apply's error category or
message. Live and headless MCP return the same change list. The Board setup form does not yet display this detailed review. No saved
format or external integration ownership changes: clients, including future
simulation/parametric adapters, inspect stable board/layer IDs and submit
reviewed candidates through the shared command path rather than rewriting files.

## Material identity and reports

`setup.materials` contains up to 64 embedded definitions, addressed by UUID `id`
and positive `u32` `revision`. A name is required; family, manufacturer, product
and source are optional. Family is user text, not an FR-4 enum or an approved
material list. Custom materials and different materials within one board are
supported. The Materials page offers generic FR-4, high-Tg FR-4, polyimide laminate and PTFE
laminate templates alongside custom materials. Two-layer choices apply to the core; on multilayer
boards they add a definition for explicit per-gap selection. These templates
have stable built-in identities and immutable revisions and no manufacturer, Tg or Dk/Df reports.
Technical properties and measurement conditions expand separately from basic material
identity. No supplier product data is bundled, and a family label supplies no physical
properties or manufacturing qualification. Naming a material metal-core or flex
does not add the physical constructions those boards need.

Several revisions of a material can coexist. An edit cannot change the content
of a pin retained from the current setup: add a new revision and explicitly
update the desired core/ply references. References to other revisions stay put.
Unused definitions may be removed; a referenced definition cannot. This is
project-local snapshot validation, not a global historical material registry.
Names do not resolve references, even when they match.

Each source has a required `document` description, optional source `revision`
and optional `locator`. These fields survive offline saves; locators are never
fetched. A source documents the author's provenance and does not certify a
measurement. Names/classification text are at most 80 characters; source
documents allow 200 and locators 1024. Text is nonblank, unpadded and control-free.

Optional `tg` reports retain integer `temperature_milli_c`, method (`dsc`, `tma`
or `dma`), basis (`typical`, `minimum`, `maximum` or `measured`), source and optional
`test_standard`. Up to eight reports are retained separately; they are not
averaged or substituted for one another. Temperatures must be above absolute
zero and at most 1000 °C. Missing reports mean unknown, whereas zero is a value.
A design requirement such as minimum Tg will belong to the shared rules model;
it is not a material report or an operating-temperature rating.

Optional `dielectric` reports retain Dk and/or Df, a required basis and source,
and any known frequency, method and specimen conditions. Up to 32 reports per
material can coexist. The supported fields are:

| Field | Meaning and supported range |
| --- | --- |
| `dk_millionths` | Dimensionless relative permittivity, 1,000,000–1,000,000,000 (Dk 1–1000) |
| `df_millionths` | Dimensionless loss tangent, 0–1,000,000 (Df 0–1) |
| `frequency_hz` | Integer frequency, 1–1,000,000,000,000,000 Hz |
| `method` | Authored test/calculation method, up to 80 characters |
| `value_kind` | `test` or `design`, when the source makes that distinction |
| `temperature_milli_c` | Specimen temperature, using the same range as Tg |
| `axis` | Specimen `x`, `y` or `z`; omission does not mean isotropic |
| `glass_construction` | Specimen construction description, up to 80 characters |
| `resin_content_ppm` | Specimen resin fraction, 1–999,999 millionths |
| `specimen_thickness_nm` | Specimen thickness, 1–100,000,000 nm |

At least one of Dk or Df must be present. Other conditions may remain unknown;
omission never makes a report universally applicable. For example, `dk_millionths:
4200000` means 4.2 and `df_millionths: 15000` means 0.015. These ranges are current
representation limits, not a statement that every accepted value describes a
manufacturable PCB. Unknown fields, explicit nulls and duplicate reports fail
validation. Catalog and report order are canonicalized for deterministic saves.

Isola's published [I-Speed datasheet](https://www.isola-group.com/wp-content/uploads/data-sheets/i-speed-laminate-and-prepreg.pdf)
reports Dk/Df at several frequencies and identifies measurement methods. This
supports retaining the conditions alongside each value instead of storing one
unqualified constant. The tests use original synthetic data, not that product's
values. The material record does not select reports, interpolate frequencies or combine
plies.

To resolve Dk from the board stackup, `pcb.calculate_impedance` needs an explicit `selector`
(report index or matching conditions). It does not interpolate or combine mixed plies into an
effective Dk. For a coated surface signal, each cover value (height and Dk) comes from the
request or that side's recorded solder mask. The result records each source. When reusing a
confirmed `cross_section`, omit `selector`: the section already supplies Dk and any cover.
A caller's model preference is recorded separately from the method's name and does not select
a method.

`pcb.estimate_impedance` uses a pinned material's Dk only when all of its Dk reports agree
and takes one cover override for both values; see [impedance](impedance.md).

### Thermal and insulation reports

Four further optional report lists sit beside `tg` and `dielectric`. Each report needs a
basis (`typical`, `minimum`, `maximum` or `measured`) and a source, and may name its method
(up to 80 characters). The unit is part of the value's field name; a report with a bare
value, a separate unit or no source is refused. Up to 16 reports of each kind are retained
separately and in canonical order, and are never averaged or substituted for one another.
A missing report or condition means unknown, never zero.

| List | Value field and unit | Conditions |
| --- | --- | --- |
| `thermal_conductivity` | `conductivity_mw_per_m_k`, mW/(m·K), 1–10,000,000 | optional `axis`, `temperature_milli_c` |
| `cte` | `cte_ppb_per_k`, ppb/K (10⁻⁹ per kelvin), −1,000,000–10,000,000 | optional `axis`, `region` (`below_tg` or `above_tg`), and the temperature range `from_milli_c`/`to_milli_c`, which come together and rise |
| `dielectric_strength` | `breakdown_v`, V, 1–10,000,000 | required `specimen_thickness_nm`, 1–100,000,000; optional `axis` |
| `cti` | `cti_v`, V, 1–1000, and/or `material_group` (`I`, `II`, `IIIa`, `IIIb`) | at least one of the two |

The numeric fields in these four lists require parsed JSON integer-kind tokens:
`1` is accepted within the field's range, while `1.0`, `1e0`, `-0`, strings and
fractional numbers are refused. This token-kind restriction is stricter than the
mathematical-integer meaning of JSON Schema's `integer`. The existing Tg and Dk/Df
field readers are unchanged.

For example, 1.0 W/(m·K) through the thickness is `conductivity_mw_per_m_k: 1000` with
`axis: z`, 50 ppm/K is `cte_ppb_per_k: 50000`, and 40 kV across a 1.0 mm specimen is
`breakdown_v: 40000` with `specimen_thickness_nm: 1000000`. Breakdown voltage is kept with
its specimen thickness instead of being reduced to a field strength, because the two do
not scale linearly.

The CTI material groups follow IEC 60664-1 clause 4.8.1.3: group I from 600 V, II from
400 V up to below 600 V, IIIa from 175 V up to below 400 V and IIIb from 100 V up to
below 175 V. A report that gives both a CTI value and a group must agree with these
bands; a group alone records a datasheet that states only the group. These are material
reports, not creepage or clearance requirements, which belong to the rules model.

## Construction and dimensions

Each dielectric gap retains its existing stable UUID and optional descriptive
`material` label. Its optional `construction` is either `core`, with optional
exact material reference and `glass_construction`, or `prepreg`, with 1–32 ordered
plies. Each ply has a stable UUID, optional material reference, `glass_style`,
`resin_content_ppm` and `nominal_thickness_nm`. Construction can be known before
the product is selected, and different plies may reference different materials.
Ply IDs are unique across all layers, gaps, plies and the stackup profile. The
whole setup permits at most 256 plies. Core glass construction remains a
description rather than an internal glass-ply recipe.

The gap's `thickness_nm` remains the specified finished dielectric separation.
An optional `thickness_tolerance_nm` is a nonnegative symmetric tolerance that
requires a specified thickness; its lower bound must remain positive and its
upper bound at most 100 mm. Copper thickness remains in copper strata, so a
core's foil is not counted twice. Nominal stock thickness belongs to each ply
and does not enter the laminate-thickness sum. Isola's [prepreg selection note](https://www.isola-group.com/wp-content/uploads/Prepreg-Selection-Individulal-Dielectric-Space.pdf)
describes how copper fill and resin flow affect the finished gap; adding stock
thicknesses is not a finished-thickness calculation.

Lengths use exact integer nanometers under #75. Resin fractions, dimensionless
dielectric values and temperatures have their own explicit units; changing the
display between mm and mil never rescales them. Construction edits advance the
shared document revision but preserve net identity. A future derived-result
cache must invalidate on changed material, construction or geometry inputs.

## Copper strata and board thickness

A copper stratum's `thickness_nm` is the finished conductor thickness, including
any plating on outer layers. Two optional qualifiers sit beside it and both require
it: `thickness_tolerance_nm`, a symmetric tolerance with the same bounds as the
dielectric tolerance, and `thickness_basis`, which states whether the value is
`nominal` or a guaranteed `minimum`. Without a basis the value's basis is unknown.
Finished copper on inner layers can be thinner than the foil, so no relation
between the two is enforced.

Optional `role` is `signal`, `plane` or `mixed`. It describes how the layer is
used and does not assign nets. Optional `base_copper` describes the foil as ordered:
`weight_milli_oz`, the nominal weight in thousandths of an ounce per square foot
(1000 is 1 oz, accepted from 1 to 100 000), and/or the foil `thickness_nm`. At least
one is required. Neither is derived from the other, and neither changes the finished
thickness. The `role` and `thickness_basis` fields accept only their listed strings,
not singleton objects naming a variant.

Base copper weight and foil thickness, copper tolerance, and the three board-thickness
fields require parsed integer-kind numbers: decimal/exponent spellings (including `-0`)
are refused even when JSON Schema considers their values integral, and the existing
JSON parser does not promise lossless decimal precision.

The stackup may declare the finished board thickness: `finished_thickness_nm`
(nominal), a symmetric `finished_thickness_tolerance_nm`, which requires the
nominal, and `declared_minimum_thickness_nm`, the lowest thickness the board is
stated to have.
Each thickness is a positive whole number of nanometers up to 100 mm, and a tolerance
keeps the lower bound positive and the upper bound within 100 mm. The minimum may not
exceed the nominal value. These are declarations: they cover plating, coatings and
fabrication variation and are never computed from, or checked against, the laminate
sum. `BoardSetup::board_thickness_for_checks` returns the declared minimum when
present, otherwise the nominal value, together with its basis. Existing checks do
not yet consume this declaration.

Every field is optional and omitted means unknown; zero is never a placeholder.
Engine accessors are `BoardSetup::copper`, `copper_stack` and
`board_thickness_for_checks`; MCP clients read the fields from the inspected setup and
change them with `pcb.set_board_setup`, as one undo step. `with_copper_count` and
the Board setup copper-count control refuse to drop a copper layer carrying these
facts; the complete setup command instead accepts an explicit replacement, subject
to ordinary topology and occupancy validation. The two-layer starting
stackups replace copper thickness, so they clear its tolerance, basis and base copper
and keep roles and the board thickness. **Physical stackup** edits copper roles,
per-row thickness tolerances, finished board thickness and its tolerance. It keeps
base copper, thickness basis and unedited dimensions when applying other edits.

## Single-copper metal base

Pass a complete `setup` to `pcb.initialize_board_setup` (with
`copper_layers: 1`), `pcb.preview_board_setup`, `pcb.set_board_setup` or
`pcb.create_board`. In `stackup.strata`, specify one
front `copper`, one `thermal_dielectric` and one final `metal_base`, in that
order. These stratum kinds define the construction; there is no separate
stackup discriminator. The even-count `pcb.initialize_board_setup` command
remains a rigid preset entry point. The last stratum names its `metal`
(`aluminium` or `copper`); it is not a copper routing layer even when the metal
is copper. The two added strata have their own stable IDs, positive finished
`thickness_nm`, optional symmetric tolerance and an exact `material` revision
reference. The laminate thickness includes the base. Referenced thermal
conductivity and dielectric strength are existing sourced material reports,
not manufacturing defaults or isolation requirements. Their absence means
unknown; breakdown voltage is not scaled to the insulation thickness.

There is no back copper. Back placements, tracks or zones on a missing copper
layer, and vias needing two copper layers are refused. Retained back-side
technical artwork is documentation only; fabrication emits front artwork and
the outline. IPC-2581 export refuses a metal-base stack rather than describing it
as a rigid stack. Metal-base fabrication refuses drilled features until appropriate
tooling and clearances can be expressed. No core-connected pad or core-isolation
rule is applied. Convert an unoccupied setup through the shared setup command or
the Board Setup form, which can switch between rigid and single-copper metal-base
construction, choose the base metal and pinned materials, and edit thicknesses and
tolerances. Importing a profile of the same construction can also stage base metal
and material pin changes; profile import cannot switch between rigid and
metal-base layouts.

## Solder mask entries

The stackup can record the solder mask over the front and back copper as surface
dielectric entries, `stackup.front_solder_mask` and `stackup.back_solder_mask`.
They describe the coating for calculations that read the stackup, such as a coated
microstrip estimate. They are not strata, so the copper/dielectric alternation,
the laminate total and **Fit unlocked dielectrics** ignore them. Mask openings,
expansions, mask artwork and fabrication output are unchanged.

| Field | Meaning and supported range |
| --- | --- |
| `thickness_nm` | Required. Nominal finished thickness of that side's mask as its source states it, 1 nm–100 mm |
| `dk_millionths` | Required. Relative permittivity in millionths, above 1,000,000 and at most 1,000,000,000 (Dk above 1, at most 1000) |
| `df_millionths` | Optional loss tangent in millionths, 0–1,000,000 (Df 0–1) |
| `material` | Optional descriptive label, 1–80 characters; it does not resolve a material definition |
| `source` | Optional `document`, `revision` and `locator`, with the same rules as material sources |

For example, a 20 µm mask with Dk 3.8 and Df 0.02 is `{"thickness_nm":20000,
"dk_millionths":3800000,"df_millionths":20000}`. An omitted entry means the mask is
unknown; it never means zero thickness or a default Dk. Explicit nulls, unknown
fields, a nonpositive thickness, Dk at or below 1 and a negative or oversized Df are
refused. A source documents provenance and does not certify a value; record the
measurement frequency or conditions in it when they are known.

Mask is usually thinner over a trace than over the laminate beside it. One nominal
value per side is stored; a calculation that reads it, such as a coated microstrip
estimate, states which coating height it assumes. The impedance estimate uses the
recorded value as the cover over the copper and reports that rule; see
[Solder mask to cover rule](impedance.md#solder-mask-to-cover-rule).

The Physical stackup page shows **Front solder mask** and **Back solder mask** cards
below the selected layer's details, each with **Thickness**, **Dk**, **Loss tangent**,
**Material** and **Source** fields. The thickness field shows the current display unit
beside it, and a bare number is read in that unit. Empty fields show a dimmed example,
such as `e.g. 0.020` or `e.g. 3.8`; the example is never stored. Leave every field blank
to keep a side unknown; a side with any value needs both a thickness and a Dk from the
fabricator before Apply. The form edits
the source document text. It keeps a source revision or locator set through the
command while that text is unchanged, and drops both when the document text changes.
Each field publishes a live target
`board_setup:stackup:solder_mask:<front|back>:<thickness|dk|df|material|source>`.
Copper-count changes, starting stackups and dielectric fitting keep both entries.
Importing a setup profile replaces them with the profile's, so a profile without a
mask clears them. `BoardSetup::solder_mask(side)` reads an entry in the engine, and
inspection reports them under `board.setup.stackup`.

## Persistence and limits

Single-copper metal-base stacks use `pcbcraft-board/103` regardless of other optional records.
For rigid stacks, the following format rules apply.
Saves use the [current board format](../formats/native-project-storage.md#current-board-records)
for all supported stackups, including those with materials, copper roles,
thickness qualifiers, and thermal or insulation reports. A stackup with a solder
mask entry saves as `pcbcraft-board/72` (`pcbcraft-board/79` with a copper zone
on several layers, `pcbcraft-board/75` when a zone also sets a fill minimum
width, `pcbcraft-board/85` when a board drawing also has circular-arc
edges), so an older build reports the board as
saved by a newer release instead of failing on an unknown field. After both
entries are cleared, the remaining board content selects the format: a board
with a curved drawing stays at `pcbcraft-board/85`, and one without returns to
the format its other records need. A board that also has
[via stitch groups](stitch-groups.md) saves as `pcbcraft-board/86`. Embedded material
definitions resolve without the source library. Each material revision and
dielectric gap has a stable record line, with ordered plies nested within
their gap. Unknown fields, unresolved pins and duplicate JSON keys fail
before project adoption.

The historical layer-only and material-aware formats 2 and 3 are still
readable. Their first save adopts the current header and preserves the
layer and material identities and existing dimensions.

Version 3 does not introduce a reusable material library,
manufacturing qualification, rule requirements, flex regions or an impedance
solver. Extending those capabilities will use typed records and explicit format
versions rather than an unchecked property bag.

## Layer groups

`pcb.inspect_layer_groups` returns current layer IDs and names without changing the
revision, dirty state or history. Outer means the first and last copper strata;
inner means the remaining copper, in physical order. Plane and signal follow the
copper role. Mixed copper belongs to both; an unspecified role belongs to neither.
These derived groups are computed, never saved as a second source of stack data.

User groups live in `stackup.layer_groups`: stable group UUID, name and copper-layer
UUIDs. Up to 64 groups with 64 distinct members each are supported. Names contain
1–80 characters without padding/control characters and are unique ignoring case.
Membership is normalized to physical order, independent of layer renames. Empty
memberships are valid. Omitting `stackup.layer_groups` in a setup request preserves
existing named groups (pruning memberships only for removed copper); pass an
explicit `[]` to clear them. Removing copper drops
that layer from the groups on Apply; Undo restores both stack and groups.
Preview lists changed or removed existing groups in `changes.affected_groups`
and reports discarded members by proposed group UUID in
`changes.pruned_group_memberships`, including for new groups. Foreign layer IDs
are refused rather than silently dropped.

The Physical stackup page stages the selected copper's role and named group
memberships with every other setup field; `pcb.set_board_setup` remains the only
stack mutation command, and the Board setup UI sends an explicit `[]` when the user
removes the last group. The next save omits the group array.
Historical board format 41 and setup profile format 5 require at least one
named group. The [current profile format](#silkscreen-and-portable-setup-profiles)
makes groups optional. Import rebases their members onto the destination copper
layer IDs. Importing a profile without groups clears the draft’s named groups.
Earlier board and profile headers reject the field even when empty.
Layer UUIDs and revision-checked candidates are the boundary for future external
parametric/simulation adapters, not a live SolidCraft or FieldCraft connection.
No rule-scope selector consumes these groups yet.

## Stackup XML exchange

[IPC-2581 stackup exchange](../stackup-ipc2581.md) exposes read-only revision C
export and revision B/C import review through shared commands and live/headless
MCP. Import adoption uses the same setup preview token and Apply command, not a
second stack or mutation route. Existing exactly matching sourced reports can be
retained; external Dk/Df/Tg without a stated basis are transient, with a warning.
Such values are reported, not stored. Strict schema and external-file qualification
remain not run; a synthetic round trip is not conformance proof.

## Silkscreen and portable setup profiles

Silkscreen settings define the default height and stroke of generated reference
text, the spacing rule for ink near solder-mask openings, and the optional
reference-designator readability rule (`Off`, `Bottom or right`, or
`Bottom or left`). When readability is enabled, rotated reference designators
flip 180° in place so they remain readable from the chosen reading edges
identically across the 2D board view, 3D workspace, Gerber silkscreen export,
DRC checks and assembly drawings, without changing stored part or text rotations.
For parts without generated lettering, PCB Layout uses the part angle alone
for the editor-only label when the rule is on. Assembly labels also include the
footprint’s label rotation. The editor-only label stays horizontal with the rule
off and never adds ink to Gerber output.
PCB Layout, the 3D workspace and Gerber export preserve the full authored
artwork. Run Design Rule Check to find legend that overlaps or comes within
the configured clearance of an opening on the same face. The checker uses the
resolved opening geometry, including mask expansions, explicit aperture
overrides, mask artwork, mechanical slot openings and every via face that its
[protection](via-protection.md) leaves open; such a finding names the via by
UUID.

The Profiles page exports named `.pcsetup.json` snapshots as
`pcbcraft-setup-profile/6` for rigid stacks or `pcbcraft-setup-profile/7` for
single-copper metal-base stacks. Stack extensions, solder mask entries, thermal and insulation reports,
and named layer groups are optional in both. Clearing those optional records
keeps the same format. The reader still accepts historical profiles /1, /2, /3 and /5 under
their original rules.

Each profile has an independent UUID and positive revision, a complete
validated `setup`, and physical `silkscreen` settings. Lengths are integer
nanometers. Material definitions, reports and revision references are embedded.
The reader rejects unknown fields, unsupported versions, invalid pins and
files over 1 MiB. Exporting the current draft creates a new snapshot identity.
Encoding an existing profile advances its format while preserving its UUID,
revision and contents. Profiles are self-contained snapshots with no live link.

Import stages a draft for review. The profile's group list replaces the target
list in the draft; a profile without groups clears it. The Profiles page notes
when the draft replaces the existing groups. Layer IDs are rebased to the
target's surviving physical stack and unambiguous technical roles. Extra target technical layers survive,
preserving their drawing ownership; copper-count changes use the ordinary
authored-stratum/removal checks. Existing immutable material pins cannot be replaced
by contradictory data.
Apply publishes stackup/materials/silkscreen through the shared revision-checked command,
with one Undo; Cancel leaves the project unchanged. Export captures the current draft
without saving or dirtying the project. Desktop publication uses an atomic new file
and refuses existing destinations; browser export starts a download.

One application-owned file job remains bounded after a form closes. Tickets and
captured revision checks prevent its result from reaching another form or a replaced
project. Picker and filesystem work run away from the editor loop; disconnected
workers release their slot with an error, and shutdown does not join a stalled worker.
Atomic publication prevents a partially written visible profile. An export interrupted
by application exit is not reported as successful.
