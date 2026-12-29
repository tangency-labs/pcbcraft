# Native part and category schemas

A **part definition** is reusable library data for an electrical or physical item.
Its schematic symbol and physical package variants are independently optional.
A footprint-only definition can describe mounting hardware or another board-only
item without a dummy symbol; a symbol-only definition supports schematic work,
and a definition with neither drawing can retain library metadata until drawings
are available. A symbol may contain several schematic units belonging to one
physical part. A **part instance** is one use in a project, such as R1 or U1, with its
own stable identity, reference, value and requirements. A **manufacturer part**
identifies a particular manufacturer's MPN and its specifications for one part
definition and package variant. Several instances or manufacturer parts can
share one reusable definition.

These are the record boundaries in [the library model](../design/library-sources.md).
The implementation uses `PartDefinition` for reusable records and `PartInstance`
for the engine type previously called `Component`. Existing project JSON
`components`, component-addressed command parameters and stable `component-…`
IDs retain their compatibility meaning: they address placed part instances.
The accepted board snapshot type is `PartInstanceState` (formerly
`ComponentState`); this Rust rename does not change persisted keys or IDs.
They never refer to a library part definition. New library APIs use an explicit
library/item/revision address. **Rename part** changes an instance reference,
while **Edit copy** authors a separate library definition.

## Formats and implementation

| Record | Format | Machine-readable schema |
| --- | --- | --- |
| Generic part definition with a package 3D model binding | `pcbcraft-part/7` | [part-v7.schema.json](../schemas/part-v7.schema.json) |
| Polarized capacitor, with or without model bindings | `pcbcraft-part/8` | [part-v8.schema.json](../schemas/part-v8.schema.json) |
| Current generic part definition | `pcbcraft-part/6` | [part-v6.schema.json](../schemas/part-v6.schema.json) |
| Historical part definition with descriptive metadata, with or without device supply ranges | `pcbcraft-part/5` | [part-v5.schema.json](../schemas/part-v5.schema.json) |
| Historical part definition with device supply ranges only | `pcbcraft-part/4` | [part-v4.schema.json](../schemas/part-v4.schema.json) |
| Part definition | `pcbcraft-part/2` | [part-v2.schema.json](../schemas/part-v2.schema.json) |
| Retained electrical part definition | `pcbcraft-part/1` | [part-v1.schema.json](../schemas/part-v1.schema.json) |
| Manufacturer part | `pcbcraft-manufacturer-part/1` | [manufacturer-part-v1.schema.json](../schemas/manufacturer-part-v1.schema.json) |
| Project part selection | Project format 15 | [part-selection-v15.schema.json](../schemas/part-selection-v15.schema.json) |
| Category definition | `pcbcraft-category/1` | [category-v1.schema.json](../schemas/category-v1.schema.json) |
| Shared references and value vocabulary | Schema vocabulary version 1 | [library-common-v1.schema.json](../schemas/library-common-v1.schema.json) |

The engine reads, validates and deterministically encodes these record kinds.
Native folder loading, portable bundles, source inspection and search accept
`parts/*.json`, `categories/*.json`, `manufacturer-parts/*.json` and
[`models/*.json`](../design/3d-model-records.md). `library.resolve_part` validates exact
dependencies, typed fixed values and every package map without mutating a
project. The same source/resolution operations are available through MCP.
Library sources displays the record kinds and reports unresolved dependencies.

The Parts Catalog places resolved native parts, with an optional manufacturer
selection and package, in one revision-checked transaction. The project pins the
part, category, symbol, all supported package footprints and selected manufacturer
record so it remains editable after source removal. Symbol-only placement remains
available for libraries without central part definitions. The native assignment
chooser also lists external native footprints.

This slice does not include KiCad import, vendor HTTP connectors, supplier stock
or prices, parametric catalog filtering or the complete manager. Native part authoring
uses session documents in Parts Library, as described in the
[source guide](native-library-sources.md#generic-and-orderable-part-documents). Manufacturer records use the same library ingestion and provenance
contracts that a later vendor adapter can produce. No provider is required to
open or edit a saved project. Footprint geometry and general pad stacks retain
their existing contracts.

## Optional drawings and compatibility

Format 2 makes drawings independent of the existence of a reusable definition.
Publication resolves every association that is present, without requiring one
that is absent. A declared symbol or footprint must still identify an available,
unambiguous exact revision; absence never means “use the newest” or “invent a
default”. Category requirements and manufacturer records work independently of a
symbol. A manufacturer record still selects an explicitly declared package.

A package without a symbol has an empty `mapping` and no `unconnected_pads`.
It carries physical geometry without asserting electrical terminal ownership.
When both symbol and footprint are present, the existing complete mapping rules
apply: every symbol terminal is mapped and every footprint pad is accounted for.
Adding a symbol to a footprint-only part therefore requires explicit mapping
before publication. Removing a symbol in the editor clears its dependent maps
in the same undoable edit; Undo restores the symbol and maps together.

Schematic placement requires a declared symbol and rejects a footprint-only or
metadata-only part atomically. These definitions remain searchable and editable
in Parts Library. Direct placement of a symbol-less part on a physical board
requires a board-owned instance path; the current schematic-owned placement
command does not provide that path. Library validity does not imply availability
in every placement surface.

Drafts and published revisions that declare `capacitor_polarity` use
`pcbcraft-part/8` regardless of package
[3D model bindings](../design/3d-model-records.md#binding-to-a-package-variant).
Without capacitor polarity, new generic part drafts and published revisions use
`pcbcraft-part/7` if any package has a 3D model binding, including an explicit
`no_body`. Otherwise they use `pcbcraft-part/6`, even after a symbol, rating
or descriptive field is removed. Removing the last binding from a format 7
draft returns it to format 6.

Formats earlier than 7 refuse a `model` field rather than dropping it, and
formats earlier than 8 refuse `capacitor_polarity`. Historical definitions
remain readable, and existing published and project-pinned revisions retain
their original format and exact dependency addresses. Manufacturer parts have
their own schema.

## Capacitor polarity

Format 8 adds a required `capacitor_polarity` to format 7 and requires an exact
two-terminal symbol. Use `{"kind":"terminals","positive":"2","negative":"1"}`
with two distinct logical terminal IDs on that symbol, or `{"kind":"unknown"}`
for a polarized part whose roles need review. Do not add this field on the
bundled `basic-components/capacitor-polarized` revision 1: it already defines
both roles.
Older records do not gain a mapping. Clearing the declaration restores the
format appropriate for the remaining features. Re-enter roles after changing
the symbol; don't transfer mappings between revisions. Older readers without
format-8 support refuse a project that pins a `pcbcraft-part/8` record rather
than silently dropping its polarity roles; projects that only use the bundled
`basic-components/capacitor-polarized` revision 1 or parts without custom
polarity declarations do not write format 8. Upgrade readers or keep a
pre-adoption snapshot before pinning format-8 parts in shared projects.

On desktop, **Recovery snapshots** can record a pinned format-8 part before
Save. After an interruption, an older build may still open the saved project
but cannot recover earlier edits from an entry that replays to a format-8
part. Before continuing in the older build, use **Recover unsaved work** and
**Save As** in a compatible build, or close PCBcraft and copy the entry's
`.pc`, `.journal` and `.lock` files outside the
[recovery folder](../formats/native-project-storage.md#unsaved-work-recovery-store).
**Keep for later** leaves the entry intact but does not protect it from cleanup.
When another recorder starts, it can remove unlocked entries older than 14 days
or outside the newest 16.

Use the generic part draft or pass the native record to
`library.prepare_part_publication` to preview the published record and documents
without saving. Inspect the exact part via `library.resolve_part`. See
[checking polarity](../schematic/voltage-ratings.md#capacitor-polarity).

## Exact references

All records have a fixed `format`, portable `library` and `id`, positive unsigned
32-bit `revision`, display `name` and `license`. Identity segments contain 1–64
lowercase ASCII letters, digits and internal hyphens. Names are trimmed,
control-free text of at most 64 characters; licenses have the same rules with a
128-character limit. File names are locators. Moving or removing a source never
changes a record's identity or a project's already pinned definitions.

A reference has exactly `library`, `id` and `revision`; its containing field
defines the target kind. Resolution never chooses the newest version. Conflicting
content claiming the same identity/revision is quarantined. Dependencies may
come from different loaded libraries. Missing, conflicting or unavailable
dependencies remain explicit source diagnostics and unresolved search results.
Adding/removing/refreshing a source invalidates dependency-resolution caches.

## Part fields

| Field | Meaning |
| --- | --- |
| Common identity fields | `format`, `library`, `id`, `revision`, `name`, `license` |
| `source` | Required provenance `kind`, `reference`, `locator`; descriptive metadata, never fetched on load |
| `symbol` | Exact symbol reference. Required in formats 1 and 4 and whenever terminal ratings are present. Omit when absent. Null and placeholder references are invalid. |
| `category` | Optional exact category `definition` and optional `primary_value` field binding |
| `fixed_parameters` | Optional nonempty map of namespaced field IDs to known typed fixed values; requires `category` |
| `packages` | Required map of stable variant IDs to package records; an empty map is valid for library and schematic work |
| `terminal_ratings` | Nonempty map when present in formats 4, 5 and 6. Required in format 4. Its keys are exact logical terminal IDs of the device's symbol, which a rated part must declare. |
| `description` | Optional trimmed one-line summary of 1–512 characters in formats 5 and 6. |
| `keywords` | Optional list of 1–16 tags of 1–64 characters each in formats 5 and 6. |
| `links` | Optional list of 1–8 labeled HTTP(S) references in formats 5 and 6. Loading these records performs no network requests. |

The exact bounds, duplicate rules and search behavior of
the metadata fields are specified in [descriptive metadata](#descriptive-metadata-and-search).

No manufacturer, MPN, stock, price, drawing, terminal geometry or pad geometry
belongs in this record. The part links the independently versioned definitions.
An uncategorized part with no packages is valid. A fixed value is an exact
requirement of every instance using the definition; it is not an editable
instance default. An omitted fixed value imposes no fixed requirement. Unknown
or unsupported manufacturer specifications are not represented as fixed values,
zero or guessed defaults.

## Descriptive metadata and search

Formats 5 and 6 support a one-line `description`, a `keywords` list and a
`links` list of labeled HTTP(S) references. These fields help people and
catalog search find the definition. The JSON schema and the engine enforce
the following bounds.

| Field | Stored form and bounds |
| --- | --- |
| `description` | One trimmed, control-free line of 1–512 characters; omit for no summary. |
| `keywords` | 1–16 tags, each a trimmed, control-free line of 1–64 characters. |
| `links` | 1–8 entries, each with `label` (trimmed, control-free, 1–64 characters) and `url` (1–2048 characters). |

An explicit `null` is not an omitted field: `description: null`, `keywords: null`
and `links: null` are rejected, as are empty `keywords: []` and `links: []`
arrays and an empty or whitespace-only description. Serialization omits absent
fields instead of writing `null` or empty arrays, so leaving a form field blank
leaves no key in the native record. A link URL must begin with `http://` or
`https://`, have a nonempty host and contain no whitespace anywhere. Labels and
URLs are stored as text; **loading a native record never fetches a URL**.

Keyword tags and link labels are stored trimmed, then compared after Unicode
lowercasing: a second keyword or link label that matches an earlier one after
trimming and case folding is rejected as a duplicate, so `Precision` and
` precision ` cannot both be authored. URLs are not deduplicated against labels
or each other; only labels form link identities.

`PartDefinition::search_text()` lowercases the description and keywords and
joins them with spaces. Catalog search trims and lowercases the query and tests
it as a substring of that text as well as of name, ID, library, manufacturer/MPN
and symbol-prefix fields. **Link labels and URLs are not searched**: they are
references, not searchable metadata. Presentation surfaces use the same
`search_text()` helper, so UI and MCP search match the same content. A part
carrying only descriptive metadata is still a library item; schematic placement
continues to require an exact symbol.

The complete definition, including its metadata, is pinned at placement and
survives source removal and folder/archive reopen through its canonical
encoding. Metadata is part of the dependency digest: changing a description,
keyword or link at the same address changes the digest, and a placement captured
against the earlier digest is refused. The digest also covers symbol, category
and package dependencies, as described in [the source
guide](native-library-sources.md#part-definitions-and-categories).

## Native format requirements

The reader enforces the declared format. Format 1 requires a symbol, and
formats 1 and 2 exclude ratings and descriptive metadata. Format 4 requires
at least one terminal rating and excludes descriptive metadata. Format 5
requires at least one of `description`, `keywords` or `links`. Format 6 makes
all of these fields optional. In every rated definition the exact symbol must
declare the rated terminals as `power_in`.

## Package maps

A package has `name`, an exact `footprint`, a `mapping` and optional
`unconnected_pads`. When a symbol is present, the mapping's keys are its terminal
IDs and each value is one or more footprint pad identifiers. Every terminal must
be mapped, and every pad must occur exactly once either in one mapping entry or
as explicitly unconnected. [`library.check`](native-library-sources.md#check-library-items)
reports missing assignments and invalid pad coverage but refuses maps that name
unknown terminals. Without a symbol, `mapping` is empty and `unconnected_pads`
is omitted; the checker refuses either kind of assignment in that case. Multiple lands can belong to one terminal, but one pad cannot
belong to two terminals. Identifier spelling is preserved, including `01`, `EP`
and alphanumeric names. Names, positions and package size codes never establish
a map. Parts support at most 64 packages; a package maps at most 1,024
terminals and 1,024 pads, matching the symbol and footprint limits.

`library.part_pin_map` reads the complete map of an exact published generic
part and package. It returns `rows` in the symbol's native logical-terminal
order, with `terminal`, `name` (or `null`), `type` (the primary definition's
[pin electrical type](symbol-schema.md)) and `pads`; `unconnected_pads` lists
the separate, explicitly unused lands. There is one row per logical terminal,
not per unit appearance. A missing revision, package or required drawing, or
an invalid map, is an error; the query does not guess a fallback. Consumers
checking a placed instance still need that instance's pinned package and any
instance-specific pin function. Neither the query nor library-side remapping
changes a native storage format. This is a definition query, not a sheet or
instance lookup: it does not run ERC, derive connectivity, cross-probe a
placement or update a board. Unplaced units have no sheet position here.

For a reproducible large example, the engine test
`pin_map_covers_sixteen_banks_on_one_bga` stages 1,024 rows through the pin
table preview (256 KiB input limit) and builds a format 6 drawing with 14 I/O
banks and two supply banks on one 32 × 32 footprint. Each bank has 64 distinct
contacts at 2.54 mm pitch on one side, with drawing extents within ±100 mm.
The test parses the drawing and compares every terminal, type, name and pad
against the staged rows, and
`banked_bga_project_preserves_identity_and_maps_across_consumers_and_round_trips`
places those 16 banks across two sheets, moves and rotates units, and verifies
connectivity, supported ERC (`no_connect`, `bus`, `hierarchy_pairing`,
`undriven_input`, `multiply_driven`), cross-probing, board updates, unit removal, definition revisions, clipboard,
undo/redo and folder/archive round trips. The part editor caps the table
viewport at 320 points above 12 rows; scroll to browse, or select a row for its
full pad list.

For large package maps, `library.review_package_map` (read-only in both the
engine and MCP) and the part editor's package-map review collect every
unmapped pad, duplicate pad assignment, unmapped terminal, and unknown pad or
terminal in natural identifier order (`A2` before
`A10`, `Y32` before `AA1`), capped at 200 findings with an explicit
`truncated_count` and `truncated_notice` (`"and N more"`) rather than stopping at the first
error. A pad listed twice on one terminal is reported as a repeat even when
another terminal also claims it, a pad listed twice in `unconnected_pads` is
reported as a repeat even when a terminal also maps it, and an empty map under a symbol without
terminals is reported as a package-level finding. The command takes either a
draft `record` or the exact `library`, `definition` and `definition_revision`
of a loaded part, never both, with an optional `package`; its published
schema states the two forms as a `oneOf`. Each package's footprint is resolved
exactly as the package references it: an unavailable footprint revision makes
the command fail with an invalid-parameters error before any finding is
collected, and no other revision is substituted. The command therefore never
reports a footprint mismatch; that finding comes only from the engine's direct
`Package::review_definitions` call (which the part editor's review uses), when
it is given a footprint other than the one the package references. The reply is bounded before any
inventory is built: a draft holds at most 64 packages, as on save, and the
selected packages together may cost at most 3,072 inventory entries (footprint
pads, symbol terminals and assigned pad entries, where a terminal row with an
empty pad list still costs one entry), what one package at the 1,024-pad and
1,024-terminal limits needs. Every terminal and pad ID in a
selected package's map may be at most 64 bytes: a longer ID than a valid 1 to
8 character pin number is still reported as a finding up to that size, and a
draft with a longer one is refused, so the pad and terminal rows and the
findings that copy those IDs are bounded in size as well as in number. A review
of every package over the budget is refused and asks for one `package`, which
reviews it alone; `package` takes a portable package ID, so when a draft has a
package key that is not one (such as `BGA`), the refusal asks to rename it as
save requires first. The 64-byte ID limit and the inventory budget belong to the command: the engine's
direct `Package::review` calls apply neither, and their findings copy IDs
of any length. Save-time validation continues to enforce the complete mapping contract
without changing its existing error messages.

Physical assignments preserve a single-pad string or a multi-pad array per
terminal, plus optional `unconnected_pads`. Multi-pad/NC assignments require
board format 17 and accepted baseline format 2, or project format 15 for a
schematic-only choice. The [placement schema](../schemas/footprint-placement-v17.schema.json)
covers the new physical record; `check-footprint-schemas.py --placement-version
17 --placement <record.json>` validates it offline. The engine additionally checks
complete mapping.
Every mapped land participates in net membership and the ratsnest, including
multiple lands on an otherwise unwired terminal. An NC pad is inspectable but
has no logical terminal or inherited net.

## Category fields and electrical characteristics

A category's required `fields` map contains 1–64 fields keyed by stable
`namespace:field` IDs. Both segments follow the portable ID rules. Each field
has a display `name` and `value_type`. Display labels never establish identity
or type. Libraries can add namespaced fields without redefining another field's
type, physical quantity or canonical unit. Category-specific integer bounds
and permitted enumeration choices do not change the underlying field type.

| `value_type.type` | Required type data | Fixed value record |
| --- | --- | --- |
| `quantity` | `quantity`, `unit` | `type`, canonical decimal-string `value`, canonical `unit` |
| `integer` | Ordered inclusive `minimum`, `maximum` | `type`, integer `value` |
| `choice` | 1–64 distinct `choices` | `type`, a permitted string `value` |
| `text` | None | `type`, trimmed control-free `value` of at most 128 characters |
| `boolean` | None | `type`, boolean `value` |

A resistor category can declare resistance, tolerance and power rating; a
connector can declare contact count, pitch and rated current; an IC can declare
supply-voltage limits and functional choices. These are fields of category
definitions, not new top-level part kinds. A part's optional `primary_value`
must name a quantity field in its exact category. Fixed values must name existing
fields and satisfy their types, units, bounds and permitted choices. A unit
error reports the category field ID when preparing a part or manufacturer
record, applying an instance requirement, or editing an explicitly bound
primary Value. This uses the category's existing field IDs and units.

### Standard tolerance field

`pcbcraft:tolerance` is the standard tolerance field for passive categories
such as resistors, capacitors and inductors. Declare it as an optional ratio
quantity with no default:

```json
"pcbcraft:tolerance": {
  "name": "Tolerance",
  "value_type": {"type": "quantity", "quantity": "ratio", "unit": "1"}
}
```

A value is stored as a ratio, so 1% is `{"type": "quantity", "value": "0.01",
"unit": "1"}`. A part can fix it, an orderable can state it as a specification,
and a placed part can require it. Older categories without the field load and
save unchanged, and their parts have no tolerance.

When a placed part's category declares the field, `part.set_fields` takes
`tolerance` as percent text and stores an at-most requirement (see
[part commands](../automation/part-commands.md)). The
component rows from `part.inspect_fields`, project inspection and the [BOM](../manufacturing/bom-and-placement.md#columns)
show it as a percentage, from the instance requirement or the part's fixed
value, else from the selected orderable's specification. A new or changed
tolerance requirement must be above 0% and at most 100%. Percent text in the
Value, as in `11k 1%`, is still refused; the message names
`pcbcraft:tolerance`.

### Creating and revising a category

`library.prepare_category_publication` creates a category or prepares its next
revision, so an older category can gain a field such as `pcbcraft:tolerance`.
Pass the complete `pcbcraft-category/1` record as `category`, the destination
library's native `documents` (including `library.json`) and, to revise an
existing category, its latest revision as `base_revision`. The record's
`library` is `user` or the destination library. Its `revision` is replaced by
the next free revision.

The command checks the record with the normal category rules and then refuses:

- a missing `base_revision` for a category that exists, or one that is not the
  latest revision, so a change is never published over a revision you haven't seen
- `pcbcraft:tolerance` declared as anything but a ratio quantity in unit `1`
- a field whose type, quantity or unit differs from the same field ID in a
  destination or loaded category, including the base revision. Add a new field
  ID instead; the refusal names the parts that use the old field
- a field change under which a destination part that pins the base revision, or
  an orderable of such a part, would no longer be valid: for example a removed
  field the part fixes or uses as its primary value, or a narrower choice list.
  Each affected record is named with its problem
- a record with the same name, license and fields as its base

The result lists the new `revision`, the `base` reference, a `fields` review
(`added` with the field `after`, `removed` with the field `before`, or `changed`
with both) and the
`dependents`: parts in the destination that pin the base revision. Those parts
keep their pin until a new part revision adopts the category revision; the
command never rewrites them. It returns one new document, such as
`categories/resistor-r2.json`, and writes nothing; see
[publishing native items](native-library-sources.md#edit-and-publish-native-items).

### Device supply range

A reusable device can declare an inclusive `supply_min`, `supply_max`, or both
on any logical `power_in` terminal of its exact symbol revision. The key is the
terminal ID (the same key used in a package map), not its displayed pin name,
its graphical occurrence, or a pad number. Devices that share a symbol can
have different ranges. An orderable inherits its generic device's ranges; the
symbol, orderable and project instance do not store overrides.

```json
"terminal_ratings": {
  "1": {
    "supply_min": {"type": "quantity", "value": "4.5", "unit": "V"},
    "supply_max": {"type": "quantity", "value": "36", "unit": "V"}
  }
}
```

A bound is a canonical decimal voltage in `V`. Omit an unknown bound rather
than storing `null` or zero; omit the terminal if both bounds are unknown. The
map holds at most 128 entries. Validation rejects an empty range, a non-voltage
quantity, an unknown or non-`power_in` terminal and a minimum above the maximum
using exact decimal order. Negative bounds and equal endpoints are allowed.

In a generic part document, open **Device supply ranges** and apply both bounds
on a pin together; blank inputs remove the corresponding bounds. Changing to
an unrelated symbol removes the old ranges in the same undoable edit. To change
revisions of the same symbol, first remove the existing ranges from the draft,
choose the new revision, then re-enter the bounds on the correct inputs. Terminal
numbers can be reassigned between revisions, so they do not establish
correspondence. If the exact power input becomes unavailable, the form still shows
unapplied bound text so it can be discarded without changing saved bounds.
The schematic's **Pin functions**
shows the device's pinned limits read-only. `library.resolve_part` returns the
map under `part.terminal_ratings`; placed-part inspection reads it under the
pinned `part.definition`. This does not yet run an electrical rule check.

Current drafts and publications use format 6 with or without a supply range.
Removing the last range omits the map from the next revision. Historical
format-4 and format-5 definitions retain their original formats when read
and pinned.

## Canonical quantities

The [shared quantity model](../formats/quantity-units.md) in `pcbcraft-units` owns standard
quantity identities, canonical units, aliases, prefixes and exact normalization.
Category fields reference those definitions; native part records retain the
typed value shape below.

Records store base units, independently of display-unit preferences:

| Quantity | Stored unit |
| --- | --- |
| resistance | `Ohm` |
| capacitance | `F` |
| inductance | `H` |
| voltage | `V` |
| current | `A` |
| power | `W` |
| frequency | `Hz` |
| time | `s` |
| length | `m` |
| temperature | `K` |
| ratio, including tolerance | `1` |

For example, `100m`, `100 mΩ`, `100 milli ohms`, `0.1R` and `0.1 Ohm` in a
resistance field all normalize to:

```json
{"type": "quantity", "value": "0.1", "unit": "Ohm"}
```

Decimal values are strings with no exponent, leading plus, redundant leading
zeros or trailing fractional zeros. Zero is exactly `"0"`. There are at most
36 total digits and 18 fractional places. Normalization uses decimal digit
shifts, never binary floating-point conversion or rounding. Excess magnitude
or precision is rejected. Integer fields stay within ±9,007,199,254,740,991 so
JSON consumers can represent them exactly.

The editor shows stored quantities with an SI prefix and unit symbol, for
example `0.0000001 F` as `100 nF`, `4700 Ohm` as `4.7 kΩ` and `32768 Hz` as
`32.768 kHz`. It picks the engineering prefix from atto (`a`, 10⁻¹⁸) through
exa (`E`, 10¹⁸) that leaves one to three digits before the decimal point.
Examples include `1 fF`, `1 aF`, `1 PHz` and `1 EHz`; larger values keep exa
(`1000 EHz`). Values below 10⁻¹⁸ base units exceed the stored decimal precision
and are rejected without rounding. Zero has no prefix and ratios show the plain decimal.
Every significant digit is kept and nothing is rounded, so the shown text parses
back to the same stored value: submitting it unchanged is a no-op. Display never
changes saved data or the component's stored Value text, and MCP `value` fields
keep the canonical form (`0.000001 F`). The schematic symbols and components in
project inspection, and board footprints, also report `display_value`: the text
drawn on the sheet, board and fabrication layers (`1 µF`). Free-text values are
reported unchanged.

`library.parse_quantity` accepts a declared quantity and up to 128 input bytes.
It recognizes decimal/scientific input, compatible base units and case-sensitive
SI prefixes `a`, `f`, `p`, `n`, `u`/`µ`/`μ`, `m`, `k`, `M`, `G`, `T`, `P`, `E`; resistance also accepts
`Ohm`, `ohm`, `ohms`, `Ω`, `R` and the `milli` prefix. The Ohm sign (U+2126) and
Kelvin sign (U+212A), which look like `Ω` and `K`, are read as those letters. A bare prefix uses the
field's unit. An explicit base unit takes precedence, so `100 m` in a length
field means 100 metres and `100 mm` means 0.1 metres.
Scientific exponent notation is distinct from exa: `1E3 Hz` means 1000 Hz,
while `1EHz` or `1E` in a frequency field means 10¹⁸ Hz.
Percentage input normalizes to a ratio: `1%` becomes `"0.01"` in unit `"1"`. Unsupported units, including
affine temperature conversions, are rejected. Celsius is not silently treated
as Kelvin. Display formatting can choose a compatible scale without changing
these stored values; this change does not add a new unit-preferences UI.

Canonical record readers reject noncanonical decimal/unit spellings such as
`"0.10"`, `"1e-1"` or unit `"mOhm"`. Input normalization is a separate shared
operation. This prevents two saved records from expressing 0.1 Ω as different
quantities merely because they were entered or displayed at different scales.

A refused value names its parameter and quotes the canonical spelling to store,
for example `Fixed parameter vendor:voltage (unit "V"): Quantity value "1.0" is
not a canonical decimal; write "1"`. `library.check` refuses the part document
with that reason, `library.load_source` lists it under the source's `problems`,
and `library.resolve_part` for the part's revision reports it after
`Unavailable Part <library>/<id> r<revision>:`.

## Validation and original example

JSON Schema enforces record structure, field ownership, scalar bounds and
canonical encodings. The engine additionally rejects duplicate map identities,
duplicate keywords and duplicate link labels after trimming and case folding,
invalid trimming, unordered integer bounds, duplicate pad use across entries,
unknown referenced terminals/pads, category type/field conflicts and unresolved
exact dependencies. A structurally valid record can therefore still be
unresolved. Definition-local validity and complete dependency resolution are
separate inspection states, not a partial project assignment.

[`examples/native-parts`](../../examples/native-parts/README.md) contains an original
resistor definition, category, symbol and footprint. It is usable through both
the native folder loader and browser-uploadable bundle path. Schema checks and
regressions run with:

```sh
python3 scripts/check-library-schemas.py
python3 -B -m unittest discover -s scripts -p 'test_library_schemas.py'
cargo test --locked -p pcbcraft-engine library::parts
```

Formats and content revisions remain independent. New field meanings require
an explicit schema version and compatibility tests. Readers need format-6
support to open newly authored definitions. Reopening an older project keeps
the pinned part revisions and their dependency addresses.

## Manufacturer parts and design requirements

A manufacturer record has its own exact identity, provenance and license, plus
`manufacturer`, `mpn`, an exact `part` reference, a declared `package`, optional
HTTP(S) `datasheet` URL and typed `specifications`. Loading a record never fetches
the URL. Specifications must use fields from the referenced part's category and
canonical base units. Manufacturer names and MPNs are metadata, not native
identity keys; the synthetic example is explicitly illustrative.

An instance selection stores its exact part reference, optional package and
manufacturer references, and `requirements`. Each field supports `exact`,
`at_least`, `at_most`, `range` or `one_of`; ordered comparisons require numeric
values of the declared type and unit. Decimal comparisons retain the full
canonical precision, without floating-point conversion. Generic fixed values
remain exact requirements and cannot be overridden. Missing manufacturer
specifications produce unknown suitability rather than zero or a guessed value.

`schematic.place_part` validates the part dependency digest and optional
manufacturer digest before publishing its symbol, package assignment and
selection together. Choosing an incompatible MPN is refused. `part.set_selection`
edits package, requirements and optional MPN through the same transaction path
from either editor. Later requirement or package edits retain an existing MPN
and report incompatibility; they never silently pick an alternate. The part
properties form exposes both requirements and manufacturer specifications.
Editing the ordinary Value of a categorized native instance normalizes its
explicit primary quantity, while symbol-only instances retain free text.

### Library data in instance fields

Placement and manufacturer changes copy the pinned records into the instance's
[component fields](../formats/native-project-storage.md#component-fields-and-text-appearance),
in the same transaction and undo step:

| Instance field | Source |
| --- | --- |
| Manufacturer | the orderable's `manufacturer` |
| Manufacturer part number | its `mpn` |
| Datasheet | its `datasheet`, when present |
| Description | the `text` specification whose category field is named "Description" (any case) and whose specification ID sorts first as text, else the generic part's `description` |
| Custom field named after the category field | each other `text` or `choice` specification |

A generic placement without an orderable fills only Description. Quantity,
integer and Boolean specifications stay requirements and are not copied. A
custom field with the same name, ignoring case, is reused and keeps its saved
sheet appearance. A newly created field has none, so it stays hidden on the
sheet until shown.

`part.set_selection` fills fields only when the orderable changes, so package
and requirement edits never bring back a removed field. A field follows the new
record only while it is absent, empty or still holds the value the previous
record supplied; the previous value is computed from the previously pinned
records, with no extra saved state. Text that differs from the previous
record's value stays, so a typed value equal to it still follows the record. A field the new
record no longer supplies is removed, with its sheet appearance, only while it
still holds the previous value; clearing the orderable works the same way.
Fields are removed before new ones are added, so a swap fits the 64-field limit
when the net count does. A value or name that would break field validation (length, control characters, a
duplicate name or the 64-field limit) is skipped without refusing the edit.
Projects saved before this behaviour are not changed when opened.

### Showing a part number beside a typed value

A categorized part's Value holds its primary quantity, such as `3.3 V` for a
regulator, and refuses text that isn't that quantity. To show a part number on the
sheet, use the Manufacturer part number field instead. It doesn't need a
manufacturer record, and the stored quantity stays unchanged.

In the schematic, select the symbol, fill in **Manufacturer part number** in
Properties and turn on the visibility checkbox beside it. Leave Value visible to
show both, or hide Value to show only the part number.

Through MCP, set the field with `part.set_fields`, then show it with
`schematic.set_symbol_fields`, passing the `revision` from the first reply as
`expected_revision` (42 here; if the field already had this name and number, the first edit changes
nothing and the revision stays the same):

```json
{"edits":[{"component":"component-7","fields":{"manufacturer_part_number":{"name":"Manufacturer part number","value":"TLV75533PDBVR"}}}],"expected_revision":41}
```

```json
{"symbol":"symbol-7","field_layout":{"value":{"offset":{"x_nm":0,"y_nm":2540000},"visible":false,"show_name":false,"rotation":0,"align":"middle","height_nm":1270000},"manufacturer_part_number":{"offset":{"x_nm":0,"y_nm":2540000},"visible":true,"show_name":false,"rotation":0,"align":"middle","height_nm":1270000}},"expected_revision":42}
```

`field_layout` replaces the unit's whole appearance map, so start from the
symbol's current layout in `inspect_project` and change only these entries.
This example hides Value and puts the part number in its place. To show both,
keep the current `value` entry and give the part number an offset of its own, such
as one grid step further from the body; labels are not moved apart automatically.
A field newly created from a pinned manufacturer part
([above](#library-data-in-instance-fields)) starts hidden in the same way and is
shown with the same edit; an existing field it fills keeps its sheet appearance.

## Source organization and versioning

`crates/engine/src/library/parts/` owns reusable definitions, categories, values,
package maps, manufacturer metadata and requirement comparisons in
separate modules. `library/sources.rs` owns catalog resolution and dependency
digests. `part_instances/` owns project selections, shared transactions and pinned
storage; the app's `parts_browser/native_parts.rs` and
`native_part_properties.rs` own presentation. UI controls delegate parsing and
compatibility rules to the engine.

`crates/units/src/quantity/` owns standard quantity/unit metadata and canonical
quantity values; `crates/units/src/quantity.rs` owns exact parsing and display.
The engine re-exports shared quantity APIs and adapts parsed results to native
typed values. Category and manufacturer semantics remain engine-owned.

Record `revision` identifies a new immutable item revision. A `format` or schema
version changes when a parser needs a different structural contract. The app
release version advances independently. Project format 15
adds part selections to the storage vocabulary. It supports format 14's board
folders and retains a historical flat layout until ordinary first-save migration.
Projects without the new data retain their low-level encoding and no-op saves;
the existing first-save storage migration still applies.
Accepted board snapshots retain an optional canonical primary quantity under
baseline/3, so a deleted typed part awaiting reviewed removal keeps its readable
SI value in PCB Properties and the project browser. Capture uses the resolved
primary requirement or fixed parameter, with no type inferred from text. Old
baselines remain text-only until a real update accepts new history; see the
[storage contract](../formats/native-project-storage.md) for compatibility and validation.

Older apps cannot read project/15, board/17 or baseline/2 or /3; saving these features
therefore requires the newer app. This introduces no board-list migration.
