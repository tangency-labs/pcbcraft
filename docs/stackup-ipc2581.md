# IPC-2581 stackup exchange

The engine, Board setup **Profiles** page and live/headless MCP expose
stack-only XML exchange through `pcb.export_stackup_ipc2581` and
`pcb.preview_stackup_ipc2581`. Export targets revision C; import accepts
revision B or C. This is not a complete board importer or fabrication writer.

**Import IPC-2581…** stages the stackup, Apply status, affected-object count,
warnings and transient material values (up to 50 shown). On desktop the review
includes the reference changes Apply would send and names saved plane defaults
removed with their layers. Choose **Apply board setup**, **Discard IPC-2581
preview** or **Cancel**. A successful setup profile import replaces the draft.
If you change the physical setup, Silkscreen or Reference planes after import,
choose **Refresh IPC-2581 preview** on **Profiles** and review the updated result
before applying. If refresh fails, the draft stays open but Apply remains blocked
until you refresh successfully or discard the import.

Apply or discard pending layer, stackup (including group) or material edits before
importing or exporting. Import can replace an untouched IPC-2581 preview;
**Export IPC-2581…** is disabled while a preview is staged. Export validates the
board's applied setup. On desktop it writes a new XML file atomically without
overwriting an existing file. On the web it starts a download; the browser
handles saving and filename conflicts. Pending Silkscreen or Reference planes
edits are not exported.

The vocabulary and example-derived mapping do not establish conformance to the
standard's text. Strict C-schema validation and qualification against external
board exports have **not been run**. Synthetic round trips do not replace those
checks. No schema, consortium sample or private board is included in the repository.

Both commands are reads, so they also run in `--read-only` sessions. Export
returns text without writing a file. Review only replaces the session's setup
preview, as `pcb.preview_board_setup` does, and changes neither the project nor
Undo. Adopting the reviewed candidate with `pcb.set_board_setup` is an edit, so a
read-only session refuses that with `out_of_scope`.

## Export

`pcb.export_stackup_ipc2581` takes a caller-supplied `timestamp` in
`YYYY-MM-DDTHH:MM:SSZ` form, with optional `board` and `expected_revision`.
It returns the current `revision` and `ipc2581`, containing `xml` and
`unmapped_fields`. It does not save a file, change the project, create an Undo
step or replace an outstanding setup preview.

Export requires specified finished board thickness and tolerance, every copper
and dielectric thickness and tolerance, and core or prepreg construction for each
gap. Missing required values cause refusal, not fabricated zeroes. An explicitly
specified zero tolerance is different from unknown tolerance. The timestamp must
be a real Gregorian date and time.

In **Board setup → Physical stackup**, enter **Finished board thickness** and
**Finished board tolerance** under **Finished board**. These are declarations,
not the calculated laminate sum or the target for fitting dielectrics. Enter each
row's thickness, then select the row to set **Thickness tolerance**. For each
dielectric choose **Core** or **Prepreg** under **Construction** and complete
its details. Apply the setup before exporting from **Profiles**.

Physical lengths are written as exact decimal millimeters. Layer order and copper
role, finished copper thickness, base copper weight, dielectric construction kind,
material name, Dk/Df with frequency and Tg with method have mappings. Fields with
no lossless mapping are named in `unmapped_fields`; there is no private XML extension.
These include native identities, native revision history and report provenance/conditions,
plus applicable foil thickness, thickness basis, ply recipes, user groups, front/back
solder mask entries and additional thermal/electrical material reports. Exported XML is limited to 16 MiB,
including escaped attributes and closing markup.

## Review and apply

1. Inspect the current board setup and revision. Describe
   `pcb.preview_stackup_ipc2581` for its discovered parameter schema.
2. Submit XML text as `xml`, with the current `expected_revision`. Include `board`
   when targeting explicitly. If several stackups exist, select exactly one by
   its `stackup` name; the reader does not choose the first.
3. Review `setup`, `warnings`, `reported_properties` and `board_setup_preview` in
   the result. No authored edit has happened. The preview reports affected objects
   and the consent or refusal the ordinary setup command would give.
4. To adopt it, pass that exact candidate to `pcb.set_board_setup`, with the same
   board, revision and consent and the returned `plan_token`. This is one Undo
   step when it changes the setup. Cancel with `pcb.cancel_board_setup_preview`.
   See the [setup review contract](pcb/board-materials.md#review-a-setup-edit) for token
   replacement, expiry, refusals and no-op consumption.

An existing sourced material report survives our own export/re-import into the
same setup when its exact pinned material revision, name and mapped values match.
The writer uses a distinct `Spec`/`SpecRef` name for each pinned revision. Its original
basis, source and conditions are retained, not reconstructed from XML. Conflicting
`PRODUCT_NAME` texts within one referenced dielectric `Spec` cause refusal, even
across separate `Dielectric` elements. Identical repeats are accepted; absent
text falls back to the `Spec` name.

Native dielectric labels, glass details and ply recipes can be retained only
when the gap matches its exported name and position, both adjacent copper names
in order, specified thickness and tolerance, construction kind and exact material
references. Matching dimensions and two empty reference lists alone are not
evidence of the same gap. This is not a general lossless native import promise.
External Dk, Df and Tg without a stated
basis remain in `reported_properties` with a warning. **Such values are reported,
not stored.** A single material specification referenced by a core can add a
name-only catalog entry. Re-import reuses a matching name-only IPC-2581 entry,
not a same-name authored definition. Prepreg and gaps with multiple material
specifications do not add unused catalog entries. No authored numeric report or
guessed `Typical` basis is created for the imported values.

Copper names match existing copper-layer UUIDs; new names receive new identities.
Signal, plane and mixed roles map to `SIGNAL`, `PLANE` and `MIXED`. A generic
`CONDUCTOR` has no specified role. Review warnings identify layers losing a
recorded role, foil thickness or thickness basis. The latter two are retained
only on a matching copper stratum with its exported specification and position.
A changed or foreign stack that fails the own-export match clears the declared
minimum board thickness and front and back solder masks, warning for each
recorded value. Even an omitted coating or unsupported entry breaks that match.
Existing user groups retain surviving members in the normalized candidate. The
preview lists every membership pruned by group and retired copper UUID. XML names
are not a cross-application stable-identity protocol.
The native setup remains the only stack, with no new saved field or file version.

## Reader limits and failures

The writer emits `MILLIMETER` in `CadHeader`; the reader accepts `MILLIMETER`,
`MM`, `MICRON`, `MILS` and `INCH` without float conversion or rounding. Explicit frequency context requires an exact value
in `Hz`; absent frequency remains unknown. Unsupported or incomplete units on
imported lengths, copper weight, Tg and frequency are refused. Tg uses the XML
unit spelling `CELCIUS`; Dk/Df are dimensionless, without a `unit` attribute.
Copper `FINISHED_HEIGHT` only helps identify our own export. An unrecognized
unit or inexact height there prevents a match, not import; finished copper
thickness comes from `StackupLayer`.

Missing or zero physical thickness stays unknown with a warning. `tolPercent`
accepts `true`/`1`, `false`/`0`, or omission (absolute); other explicit values are
refused. Asymmetric or inexact percentage tolerances are not guessed. Only
`whereMeasured` values `MASK` and `OTHER` populate finished board thickness and
tolerance; `METAL`, `LAMINATE` or omitted `whereMeasured` leave both finished
values unknown with a warning, and unsupported `whereMeasured` values are
refused. Export allocates a `StackupGroup` name distinct from every emitted
copper and dielectric layer name, and import refuses any `layerOrGroupRef` that
matches a selected `StackupGroup` (whether ambiguous with a layer or referencing
a group directly). A unique complete sequence orders
the stack; missing or duplicate sequence keeps document order with a warning.
Coatings and unsupported non-laminate entries are omitted with warnings, not
stored as native strata. Explicit copper `Layer/@side` declarations (`TOP`,
`BOTTOM`, `INTERNAL`) must agree with the resolved stack order; contradictory
declarations are refused before publication. Other board sections are not adopted
or schema-validated. The resulting uniform stack must still satisfy native
alternating-layer and copper-count rules.

An import scans any given copper specification at most once, including one
with no weight. Repeated references across layers reuse that result rather than
rescanning its properties. The import-local cache has at most one entry per
referenced specification and is not retained in the setup, preview or Undo.

Raw XML is limited to 16 MiB. Transport request limits apply separately:

- A live editor `pcb.preview_stackup_ipc2581` request must fit in the **64 KiB**
  authenticated first frame, including the credential, envelope and JSON
  escaping (the 16 MiB live setup upload path applies only to
  `pcb.preview_board_setup` and `pcb.set_board_setup`). For larger XML files,
  use a headless MCP session or Board setup **Profiles** import.
- Headless MCP over stdio caps the entire encoded JSON request line at **16 MiB**,
  including framing and JSON escaping, which can reduce usable XML size.

Before building a tree, the reader limits nesting to 128 levels and each element
to 128 attributes, including namespace declarations. The whole document may
contain at most 64 namespace declarations totaling 4096 bytes of names and raw
values. Parsed XML has a 250,000-node budget. At that limit a streaming fallback
validates the body including geometry and removes only same-namespace
`IPC-2581/Ecad/CadData/Step` subtrees. Both paths consume UTF-8 text; a declared
encoding does not transcode it. Retained XML is copied from the original text.

DTDs, malformed XML, ambiguous definitions and unresolved layer references are
refused. Specification references and properties inside omitted stack entries
are ignored. Imported stack values require supported units and exact conversion,
except that a percentage tolerance yielding fractional nanometers stays unknown
with a warning. The reader checks material names before copying and caps aggregate
UTF-8 material-name text retained in transient reports at 2 MiB. The engine
bounds the serialized preview result to 16 MiB; the live editor additionally
checks the complete 16 MiB success frame and host commit authorization before
publishing the new token. A failed import, oversized review or expired/disconnected
live request retains prior preview authority. Parsing and
serialization perform no filesystem or network access; clients own XML transport.

## Verification and extension boundary

`cargo test --locked -p pcbcraft-engine stack_exchange` selects the synthetic
shared-command round-trip and parser/writer regressions. It does not perform
schema validation or qualify external files. Those checks remain not run; their
local inputs must be read in place, never copied into fixtures or commits.

Future simulation or parametric adapters can read the board-scoped setup and
submit revision-checked candidates through the same preview/Apply path. Stable
native layer/material identities belong to that boundary; XML matching is a
separate import concern. No live SolidCraft/FieldCraft connection, plugin runtime,
board-outline update or automatic synchronization is implemented here.
