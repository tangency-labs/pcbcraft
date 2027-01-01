# Libraries and part definitions capabilities

## Libraries

### Available

- Bundled Basic components, Power and Simulation native libraries with ordinary component instances, explicit
  global-terminal roles and editable instance defaults.
- 30 Basic components symbols, 11 Power symbols and two independent Simulation source symbols.
- 22 original SMD and plated-header footprint definitions.
- Saved built-in library switches and configurable typed placement filters.
- Native generic part/package/MPN selection, typed exact/min/max/range/one-of requirements with
  canonical units and compatibility findings, and complete pinned dependencies survive offline
  reopen.
- up to 32 independently placed schematic units per part with shared terminal identity, fields and
  package assignment across sheets.
- Independent symbol/footprint authoring workspaces available alongside schematic/PCB in the shared
  workspace picker, with Draw/Library/View ribbons, mixed splits, detach/dock/native windows,
  per-pane navigation/selection and primitive properties, integrated pin leads/labels/styles, oval
  and alphanumeric pads, editable curves/text and technical layers, generated footprint references
  with editable default offsets, group transforms, numbered duplication and row/column or circular pad arrays, internal clipboard,
  native validation, separate undo, draft-save/open/export, desktop native-folder publication with
  stable item identities and immutable revisions.
- Generic/orderable part documents inside Parts Library with exact symbol/package references,
  explicit complete pad maps, footprints of up to 1,024 pads and 256 artwork objects and symbols of
  up to 1,024 terminals, typed fixed values/specifications, authored part description, keywords and
  labeled HTTP(S) links, separate Undo/Redo, session-only drafts, publication
  and dependent-part reference review.
- Live MCP.

### Remaining scope

- Further library/source workflows [#92](https://github.com/tangency-labs/pcbcraft/issues/92).
- Advanced authoring, project application and persistent definition layouts
  [#78](https://github.com/tangency-labs/pcbcraft/issues/78)/#79.
- Git/catalog sources [#93](https://github.com/tangency-labs/pcbcraft/issues/93)/#94.

## Native library sources

### Available

- Read-only Built-in Basic components/Power registrations.
- Parts Library workspace with Project/Built-in/Sources groups, exact project-pinned revisions,
  usage and source status, offline previews, native source previews and nested/flat orderable
  records.
- Desktop remembered folders, no-clobber bundle installation and confirmed system-trash deletion.
- Whole-library bundle export (desktop file, browser download).
- Browser folder/bundle reads with names retained for reopening.
- Symbol/footprint/part/category/manufacturer search with file/conflict diagnostics, exact part
  resolution and canonical quantity normalization.
- [3D model records](../design/3d-model-records.md) load from `models/` and appear in search
  and the library list. A part's package can bind one with an alignment, or be marked
  as having no body, in `pcbcraft-part/7`. A placed part pins the bound record that was
  loaded when it was placed; a record loaded later is not added to parts already placed.
  Pinned records are linked by default (the record only). `project.set_model_storage`
  [embeds](../formats/native-project-storage.md#3d-model-storage) the exact STEP bytes from
  the library folder, for the whole project or one model at a time. A STEP file can be
  [prepared as a model record](../libraries/native-library-sources.md#importing-a-3d-model).
  `pcb.inspect_model_states` reports the
  [model state](../design/3d-model-records.md#model-states) of each placed footprint
  through MCP and in the 3D view's Models panel, reading the bytes and running the
  STEP reader off the editor thread.
- Native part placement and typed requirements.
- New categories and later category revisions, such as one that adds `pcbcraft:tolerance`,
  [prepared through MCP](../libraries/part-schema.md#creating-and-revising-a-category) for the
  same publication path as parts; there is no desktop category editor yet.
- External footprint assignment.
- Complete project pinning and offline reopen after source relocation/removal.
- **File → Project Lifecycle…** inspects exact assertions, adopts a project's placement-warning
  policy and lists findings offline; ordinary canvas placement shows matching non-blocking warnings.
- [source guide](../libraries/native-library-sources.md).

### Remaining scope

- Git sources [#93](https://github.com/tangency-labs/pcbcraft/issues/93), provider catalogs
  [#94](https://github.com/tangency-labs/pcbcraft/issues/94), browser/remote publishing, and adoption
  of geometric, pin-map or orderable-selection changes.

## Implementation notes

For host-injected synthetic fixtures only, a published orderable's Part Library form and a
placed native symbol's **Library** properties tab can show a collapsed **Supply snapshot**.
Each observed price, stock or lifecycle value is labeled with its date and source. Missing
observations are unknown, not zero. `project.inspect` reads the same fixture for the exact
selected orderable revision; generic selections and unmatched revisions report `null` when
fixture mode is enabled. Normal sessions omit the field and the section. The fixture is
session-only; it neither changes the project or the native part files nor reads a live catalog.
Unsaved orderable edits hide the observation. This is not supplier selection or BOM costing.

A host can inject `Snapshot::from_offers` via `Session::set_supply_fixtures`. The capture
has one UTC timestamp, manufacturer lifecycle and source. A discontinued part can still
have distributor stock. Each supplier row shows packaging, stock, availability and a unit
price at an explicit quantity and currency when known. The summary prefers the break
shared by the most offers, then the lowest quantity; it never converts currencies or
interpolates. Open **Offer details** for SKU, minimum order, every break, source and time.
Long details wrap. Day-only fixtures keep their original source and date labels.

`Session::refresh_supply_fixture` replaces one exact capture on success. Age is simulated:
a fresh capture starts at zero hours. A failed attempt advances age by the host-supplied
hours since the preceding attempt. Only captures with explicit retention remain visible,
marked stale, strictly before the limit. Otherwise the observation is removed and the
failure remains visible (`supply_snapshot: null`, `supply_refresh_failed: true`). There is
no background polling. Disabling fixtures clears both observations and failure status.

[Footprint definitions can include circular non-plated through holes](../libraries/footprint-library.md#definition-and-placement-contract),
with editor controls, placement transforms, offline storage, and mechanical
obstacles for routing and design checks. They have no copper or net, and
fabrication exports a [separate non-plated drill file](../manufacturing/drill-files.md#fabrication-drill-files)
when a board contains them.

[Plated footprint slots](../libraries/footprint-library.md#definition-and-placement-contract)
are authored and inspected independently from the copper land. The board shows
the finished opening on rotated and back-side placements and checks its full
annular ring. Fabrication export routes straight plated and
[non-plated slots](../libraries/footprint-schema-v14.md#pads-and-finished-openings) in
their respective Excellon drill files, with the finished slot width rounded to the 0.001 mm
drill tool resolution. When drill files are
selected, export stops with an error, and writes no files, when a slot's width rounds to zero, or when a slot longer than
its width has both cap centres on the same point of the 1 nm board grid. A round slot, whose
length equals its width, is written as a single drill hit.

Plated pad holes and slots can have a
[tolerance and a press-fit mark](../libraries/footprint-schema-v14.md#hole-tolerance-and-press-fit),
and round non-plated holes a tolerance. Holes of one size with different
requirements are separate tools in the drill files and separate rows in the
drill chart.

Typed quantities accept and display engineering prefixes from atto (`a`) through
exa (`E`), including femto (`f`) and peta (`P`), with exact canonical values and
round-trip editing. See the [quantity contract](../libraries/part-schema.md). Generic parts can author
[device supply ranges](../libraries/part-schema.md#device-supply-range) for their power inputs.
The pinned limits appear in schematic Pin functions and part inspection, and
carry through offline saves and native clipboard copies. Missing bounds are
unknown; electrical rule checking does not yet consume them.

The **Parts Library** workspace browses native libraries with search/Type, nested and
flat orderable parts, native previews, revisions and dependencies. Desktop source
actions include remembered folders, refresh/relocate, bundle installation into
unused folders, removal and confirmed system-trash deletion of whole libraries. Individual
parts, symbols and footprints can be
[deleted on Linux, macOS and Windows](../libraries/native-library-sources.md)
with dependency and open-document guards. Browser folder/bundle
reads remember names that need reopening after reload. See
[native library sources](../libraries/native-library-sources.md) for platform limits. Share ›
Export writes the selected library to one bundle file. **Add to comparison** on two generic or
orderable part rows opens a [Comparison tab](../libraries/native-library-sources.md)
beside the results. **Add connection** connects a
[Git library](../libraries/library-workspace.md) on desktop.
Desktop New library, New symbol/footprint, Edit and Edit copy use the existing
authoring workspaces; Publish writes immutable native revisions into writable
registered folders. Browser publishing remains unavailable.

For a placed footprint linked to a part instance, Layout **Edit copy** remembers
that instance. Board-only footprints open as copies without an Apply target.
Footprint Editor **Apply to part instance** and live `app.library_apply_local_footprint`
apply the variant and return to the layout. The engine commands
`library.preview_local_footprint` and `library.apply_local_footprint` preview and
apply respectively. Apply pins a Project-only footprint (and a derived generic
part for native parts after clearing any MPN selection) in one undoable edit
without changing external libraries or sibling instances. See
[Project-only footprint variants](../libraries/native-library-sources.md#project-only-footprint-variants)
for restrictions and how to return to Layout.
Schematic **Edit Symbol in This Project…** opens a placed symbol in the Symbol
Editor, and **Apply to part instance** (or `library.preview_local_symbol` /
`library.apply_local_symbol`) pins a Project-only symbol variant for the selected
part instances in one undoable edit. The variant records its exact fork base in
`provenance.origin`. Apply refuses a detached or stale draft, changed connections, unit
membership or simulation model, invalid package mappings, broken assembly variant
substitutions and an uncleared MPN selection, and leaves external libraries and
other instances untouched. Saving a project with a Project-only symbol variant
writes `pcbcraft-symbol/13`, which builds stopping at symbol format 12 cannot
reopen. See
[Project-only symbol variants](../libraries/native-library-sources.md#project-only-symbol-variants).

The symbol editor can declare [alternate pin functions](../libraries/symbol-schema.md#alternate-pin-functions)
with an electrical type. A placed part's **Pin functions** tab and
`part_instances.set_pin_function` select one per terminal. Inspection, drawn names,
the netlist's terminal metadata and the focused no-connect check use that choice;
wire endpoints and net membership do not change.

Symbol **Library → Pin table…** (and the Library ribbon **Pin table** action) edits
the existing pins of every unit in one table and applies changed, added and deleted
pins as one undo step; changed numbers go to the pin remap review. See
[Edit pins in a table](../libraries/properties-and-library-editors.md#edit-pins-in-a-table).
Symbol **Library → Preview pin table…** and read-only `library.preview_pin_table` parse, column-map and validate CSV/TSV pin
tables (up to 256 KiB, 4096 rows, 1024 pins, 32 units) with per-row findings and
grid-aligned unit body estimates. In `library.preview_pin_table`, `mapping.number` accepts either
a single zero-based column index or a list of 1 to 8 indices joined in order with optional
`mapping.number_separator` (empty by default, up to 8 characters), validated like a single
column. Auto-detection maps the first explicit `Unit` or `Subpart` header to `unit`, ahead of
any ambiguous header, so its values are normalized and checked. Without one, an ambiguous
header maps by a value heuristic: a `Bank` column maps only when its values look like unit
names (a numeric `Bank` column never maps), and a `Part`, `Section` or `Group` column maps when
its values look like unit names or small 1-based contiguous counts such as `1,2`, even when
they are really I/O banks. The reply includes `guessed_columns` (each auto-detected field mapped
to its column index and header) so clients can override guesses. Staging keeps the validated plan
in memory with the open symbol, without creating pins, altering symbol history or writing to disk.
**Generate symbol** in the same dialog, and the live `app.library_edit` operation
`generate_from_pin_table`, replace the symbol's units with one unit per table unit
(in table order) as one undo step: a body rectangle and every pin on its stated side
with its stated electrical type. Pins stay on the 1.27 mm grid within 12.7 mm of the
unit center, so a unit side holds at most 17 pins (21 when the neighboring sides
are empty); a larger side is refused with the unit and side named, and the preview
reply reports it as `generation_error` with `can_generate` false. If a unit has pins on more
than one side, its body is at least 10.16 mm wide and high. If all its pins are on one side, as on
a connector or test point, the body is only as large as the pins and their names need, from
2.54 mm; a name too long for the largest body brings the 10.16 mm minimum back. The body grows
within the same 12.7 mm limit until every pin name fits inside it without running into the names
on the other sides.
With 2.54 mm leads, names can widen or heighten the body to 20.32 mm; only a long row of pins
on sides without neighbors makes it larger. If the names are too long even for that, the
symbol is still generated, at the size with the fewest names from different sides running into
each other; shorten those names or move the pins to another side or unit. Because the body
follows the names, generating again after a rename can move the pins. Headless
`library.generate_symbol_from_pin_table` takes the same table and mapping as
`library.preview_pin_table` and runs **Generate symbol** on a new in-memory symbol.
The reply includes the unsaved authoring `item` with a fresh ID (`saved: false`)
and a `draft` showing the unit order, bodies, pin sides, positions, pitch and lead lengths.
Generation validates the pin table and authoring symbol, but does not run `library.check`:
`library.check`'s `item` parameter accepts footprint drafts only, so to run library checks on
the generated symbol, prepare its native symbol document with `library.prepare_publication`
(against destination `documents` containing a `library.json` for a non-reserved library
matching the symbol's license) and pass that `library.json` together with the prepared symbol
document in `library.check`'s `documents` parameter (in headless MCP; `library.check` is not
offered through live editor MCP). No open symbol is edited and no file is written. Preview
findings return both `item` and `draft` as null. If a side is too full, the command names the
unit and side just as the editor does.

Passing an existing symbol `item` to `library.preview_pin_table` (or reopening the pin-table
dialog on an existing symbol) previews the re-import without editing the symbol. The diff
matches pins by terminal number and reports added, removed and modified pins (name, electrical
type, unit, side or alternate functions), unit additions and removals, and existing `(unit, object)`
primitive references. The first unit in the table becomes both the active drawing in the editor
and the default for new placements. Units are drawn in order of first appearance. The preview
reports changes to the active drawing, placement default and drawing order separately, even
when no pins change. Generating the symbol removes alternate pin functions even when the table
is unchanged. The dialog lists affected terminal numbers above the change rows.
`has_terminal_number_changes` flags additions or removals so renumbering can be reviewed
separately in Remap pins.

Read-only `library.preview_bsdl` reads a BSDL (IEEE 1149.1) file of up to 1 MiB as a pin
table: one pin per port bit in declaration order (`PORT` or `PORT[i]`, vector bits from the left
bound of the declared range), numbered `1` to `N`, typed from the port mode (`in` input, `out`
and `buffer` output, `inout` bidirectional; `linkage` ports are power inputs for supply names such
as `VCC`/`GND`, no-connects for `NC`/`DNC` names and passive otherwise), at most 1024 pins in
units of up to 42 (`main`, or `part-1`, `part-2`, … in order). The reader rejects pin names
longer than 32 characters, including the brackets and index of a vector bit. The reply carries
the pins, the generated tab-separated `pin_table` (accepted unchanged by the pin-table dialog and
`library.generate_symbol_from_pin_table`) and its `preview`. Each `PIN_MAP_STRING` package named
in `footprints` (package name to an exact loaded footprint `{library, id, revision}`) is mapped in
one step to a native package whose terminal map covers every pin and every footprint pad;
unknown or missing ports, pad-count mismatches, repeated pads and pads absent from or left over
on the footprint are package findings. Every other package is listed in `not_mapped`: no package
is chosen or guessed, even the `PHYSICAL_PIN_MAP` default. The symbol **Library → Preview pin
table…** dialog loads `.bsd`/`.bsdl` files through the same reader.

Footprint **Library → Check land pattern…** (the Library ribbon **Land pattern** action
and the Footprint Properties **Land pattern** section) and read-only
`library.check_land_pattern_deviation` compute IPC-7351 (February 2005) lands from
package dimension limits and report per-land deviations in the footprint's drawn frame
(existing minus computed centre and extents, missing/extra pads, and optional
tolerance pass/fail). Both routes share the same validation, work without an open
project and in read-only sessions (including live and headless MCP with
`inspect: false`), and never alter footprint geometry or undo history.
Read-only `library.generate_land_pattern_footprint` builds a new chip or gull-wing
footprint draft from the same inputs (pads, fabrication outline, courtyard and
silkscreen with a pin 1 mark) and returns it unsaved for `library.prepare_publication`;
see [the footprint library guide](../libraries/footprint-library.md#footprints-generated-from-a-land-pattern).
Instead of typed dimensions it takes a built-in preset for 0402, 0603, 0805 and 1206 chip
resistors and capacitors; read-only `library.land_pattern_presets` lists them with their
[data sheet sources](../libraries/footprint-library.md#chip-package-presets).
Symbol **Library → Remap pins…** and live `app.library_pin_remap` preview explicit
pin renumbering with separate draft names and pinned-before-number names/nets/native
package-pad evidence before an effective
change becomes one revision-checked library undo step. An explicit unchanged map
is a no-op. Headless `library.preview_pin_remap` prepares the same read-only report.
The two remap commands use exact decimal strings for their routing identities and
revisions; existing native records and other commands keep their codecs. Different,
unassociated or known conflicting revisions do not supply current pin names, nets
or pads; placed copies, wires and native part maps stay unchanged. Preparation refuses more than
4096 affected rows before building a report. All routes charge report evidence
against 4 MiB, even with no matching copy. Only a lookup for an associated,
placed terminal triggers the modeled whole-project graph-input and path-text
checks, including unrelated sheets. Native
capture separately refuses an editor-inspection reply exceeding the existing live
JSON byte limit. These budgets are not limits on total algorithmic operations,
graph latency or peak heap. It does not support every
combination of the larger saved project/terminal limits. See
[reviewed pin renumbering](../libraries/properties-and-library-editors.md#review-pin-renumbering).

The shared `library.available_revisions` query lists existing instances with newer
loaded native revisions, including through live/headless MCP with `inspect: false`.
It preserves project pins and history, reports missing/conflicting/unresolved
sources explicitly, and makes no compatibility or adoption decision; see
[query available revisions](../libraries/native-library-sources.md#query-available-revisions).
Reviewed [adoption](../libraries/native-library-sources.md#adopt-compatible-revisions)
moves chosen instances to a newer revision as one undoable edit: a plain symbol may
change its drawing, name and default value while every connection stays the same, and a
generic part may change its name, redraw its own symbol under the same rule and bring 3D models for its packages. Use `library.preview_adoption` and
`library.apply_adoption` or the Parts Library review.
[Preview footprint pad changes](../libraries/native-library-sources.md#preview-footprint-pad-changes)
reports altered pads and lost contact for straight and circular track ends and
through vias on one placed instance. It does not edit the project. A separate [reviewed Apply command](../libraries/native-library-sources.md#apply-a-reviewed-footprint-revision)
requires a complete pad map, pins the exact replacement and leaves copper in
place. Undo restores the old package in one step.
The shared read-only `library.check` command reports repeated footprint pad
numbers, incomplete or inconsistent package maps, plated and non-plated annular
rings below the IPC-2221A minimums, resolved paste apertures with an area ratio
of 0.66 or less by default (IPC-7525), exposed-pad paste coverage outside the
configured band (50–80% by default), missing or non-enclosing courtyards, silkscreen over
mounting lands and missing pin-1 markers, in transported library documents, a
footprint draft or a part draft. Each finding names its rule, exact subject, authored pad
occurrences, protruding fabrication rectangle or artwork indices when applicable,
measured value, limit and basis, with the standard clause or project rule
behind the limit. On desktop, **Check library** in the Parts Library checks the
selected native folder on a worker. Automation uses headless MCP, including
read-only sessions and `inspect: false`; the command is not offered through live
editor MCP. The check changes nothing and does not relax loading or publication;
see [check library items](../libraries/native-library-sources.md#check-library-items).

Parts Library Preview and `library.where_used` list actual instances of an exact
native item revision in the open project, separating footprint assignments from
physical placements and showing whether a newer loaded revision exists. See
[where-used](../libraries/native-library-sources.md#find-where-a-revision-is-used) for the
read-only result and its limits.

`library.read_symbol` returns one symbol definition's pins (number, name,
electrical type, position, orientation and length), drawings and default field
placement in nanometres. It reads a loaded library record, or the definition
pinned in the open project for a placed symbol, including imported symbols. It
changes nothing and works in headless, read-only and live MCP sessions; see
[reading a symbol definition](../libraries/native-library-sources.md#reading-a-symbol-definition).

`library.prepare_model_import` reads one STEP file sent as base64 (at most
8 MiB) with its name, license, redistribution and source, and returns a
validated model record and the asset path and SHA-256 for a native library,
without writing files. Its `inspection` reports the solid count, the file's
length units and the bounding box in the model frame, so the seating plane and
centring can be checked before a package binds the model. It runs in headless MCP. In the desktop app,
`app.library_import_model` imports a STEP file of up to 64 MiB by path into a
writable native library on a worker thread, and the model then appears in
`library.search` as a `model` item; see
[importing a 3D model](../libraries/native-library-sources.md#importing-a-3d-model).

In the desktop app, `app.library_import_kicad_symbols` imports chosen symbols of
a KiCad symbol library (`.kicad_sym` or `.kicad_symdir`) by path into a writable
native library on a worker thread. Each new symbol records its KiCad origin;
symbols the destination already holds are reported and never replaced; see
[importing symbols](../libraries/kicad-symbol-libraries.md#importing-symbols).

[Lifecycle assertions](../libraries/native-library-sources.md#lifecycle-assertions) are separate
publisher records. With the publishing source loaded, projects can preview, adopt
and undo an exact assessment through shared commands; inspecting an adopted
assessment works offline. Draft appears as information in Properties and the
findings list; released is silent. The standard policy maps deprecated and
obsolete to `warn`: placing
such a revision with `schematic.place_symbol`, `schematic.place_part` or
`schematic.place_resistor` succeeds with a `placed_revision_state` finding when
inspected. With `inspect: false`, those placement replies omit inline findings
(including for deprecated or obsolete revisions mapped to `warn`); call
`project.lifecycle_findings` to read them.
`schematic.paste` and `part.set_selection` report no finding; any findings for parts they add or
change, like parts already placed, appear in `project.lifecycle_findings`.
**File → Project Lifecycle…** inspects assertions, edits project policy
placement actions on an existing or standard mapping, adopts assessments and
lists findings offline; there is no editor for authoring publisher assertions or
custom schemes and no placement gate.

Generic-part authoring supports independently optional symbols and footprints in
`pcbcraft-part/2`, or `pcbcraft-part/5` when the definition carries a
description, keywords and labeled links, including footprint-only definitions
and definitions with no drawings. Retained
format-1 parts remain readable. Parts Library can publish, search and preview
these definitions and their manufacturer records. Schematic placement requires a
symbol; direct board-only part placement is not yet implemented.
