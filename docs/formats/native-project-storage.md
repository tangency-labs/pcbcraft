# Native project storage

PCBcraft stores a project as independently editable documents. The editor and MCP
still share one project, command set and undo history; storage boundaries do not
create separate schematic and board sessions.

The [multiboard and sheet instance design](../design/multiboard-and-sheet-instances.md)
and its [storage contract](../design/multiboard-storage.md) describe board folders,
instances and associated-file ownership. The project/16 codec implements
board folders for zero or one board and stable identities for the existing
single-use sheet hierarchy. Repeated instances, additional boards and associated
files remain future work. See the [single-board codec](single-board-storage.md)
and [occurrence codec](sheet-occurrence-storage.md) for the supported boundaries.
Project/17 adds the [sparse net registry](net-registry-storage.md) in those same
instance homes, without changing the working-folder or `.pc` container layout.
Project/20 adds the optional-at-project-level [net-class catalog](net-classes.md)
in the entry point.
[Designator locks](#designator-locks) were added in project/51 and combined in
project/56 with [alternate pin functions](#alternate-pin-function-records), retaining the
optional records and membership representations of the earlier envelopes.
Adopted [lifecycle assessments](#adopted-lifecycle-assessments) are stored in the
optional `library/lifecycle.json` document under the current project format, with
no format number of their own; projects without adopted assessments write no
lifecycle document and keep their byte reuse.
The first project library edit captures the imported definitions in
`library/project-items.json` alongside the new revision. The document has
a `format` field of `pcbcraft-project-library/1` and an `items` array of
up to 65,536 records. Each record contains a `key` (library, kind, id and
revision) and the corresponding native symbol, footprint, part or manufacturer
part JSON in `body`. Keys must be unique and agree with the definitions.
A placed revision can share an address only with identical content.
Footprints reuse the project's existing content-addressed STEP assets.
Older readers that do not recognize this managed library document refuse
the project, even if the manifest version is unchanged. This also applies
when saving a reference-only import with resolved model sizes, since the
project stores those sizes in the same document under
`linked_sizes`, an optional map from lowercase SHA-256 to byte count
(1 through 64 MiB in bytes, up to 65,536 entries). At least one revision
or link is required. Stock files use a content address in the project
library under `models/assets/`. The footprint retains the media type and
original variable-qualified source. Resolved host directories and cached
geometry never enter the document.

Project/22 adds [project parameters](#parameter-records); project/23 adds generated
net numbers and can also store project parameters.
Project/24 adds the [part-group catalog](part-groups.md); its expanded
memberships live in the instance home. Historical instances/5 stored expanded
memberships and instances/7 added the compact UUID dictionary. Project/45 added
[explicit differential pair records](net-registry-storage.md#differential-pair-records)
to the registry alongside either membership representation. The
[current instance format](#board-instance-records) accepts these records
together and keeps the same header when optional records are removed.

Project/23 adds persistent generated net numbers to the same instance registry,
using instances/4 in its historical board-owned form. A stored record's positive `generated_number`
is unique across live and historical identities. This envelope can also carry
class catalogs, assignments, project parameters and no-connect intent. Older
envelopes reject the number field. Migrating the entry point alone does not
assign numbers to legacy nets. See
[net registry storage](net-registry-storage.md).

## File encodings and save behavior

The working form is a project folder with a plain UTF-8 JSON `project.json` entry
point. Desktop New Project defaults to this form. A project's first Save asks
for a new folder, suggesting the project's name; one still named Untitled takes
the chosen folder or archive name as part of that save, with no undo step.
Cancelling or failing that save leaves it Untitled and unsaved. Open accepts the
folder, its entry point or a `.pc` archive. Save keeps the opened form;
Save As offers a project folder and a packed project. The folder destination is
a new or empty project directory, while archive Save As requires an unused file.
Unrelated root files such as `README.md` and `.git` remain untouched.
**Archive Project Folder** on desktop publishes a compressed archive outside
the open working folder, verifies it, and switches the editor to it. The original
folder stays by default. If the user chooses to move it to Trash, PCBcraft checks
the source under its save lock against the last known documents and all directory
entries. Git working trees, extra files, symlinks and external edits prevent the
move. If the archive is saved and the source move fails, the editor adopts the
archive and reports the source outcome. On Windows the move succeeds only when the
Shell confirms a Recycle Bin entry; a folder on a drive without a Recycle Bin, such
as a network drive or UNC path, is kept rather than deleted permanently.
Regular `.DS_Store`, `Thumbs.db` and `desktop.ini` files are also left alone inside
project subdirectories; they are not project documents and are never published
or removed by a save. Other unknown files under `sheets/`, `library/` and `assets/` are refused.
Only the exact registered board and instance files are read under the selected board area;
unregistered folders and related user files are left alone and are not packaged.

The desktop editor's Save and an editable headless `pcbcraft-cli mcp --project`
session's `file.save` share one implementation in `pcbcraft-storage`
(`in_place`): opening records the documents (or archive bytes) as the save
baseline, and Save publishes only changed documents through the journaled folder
save or an atomic archive replacement after checking, under the save lock, that
the disk still matches that baseline. Neither holds the lock between saves, so a
project saved by one of them is refused by the other's next Save rather than
overwritten.

```text
my-board/
  project.json
  sheets/<sheet-uuid>.json
  boards/<board-slug-and-id>/board.json  # only when a physical board exists
  boards/<board-slug-and-id>/instances.json
  library/symbols/<library>/<symbol>.r<revision>.json
  library/footprints/<library>/<footprint>.r<revision>.json
  library/models/<library>/<model>.r<revision>.json  # pinned 3D model records
  assets/                       # project-owned binary payloads, named by SHA-256
  assets/<sha256>.step          # embedded 3D model bytes (Embed only)
```

Opening `project.json` opens the entire project. Copy the folder or export its
`.pc` to share it; the entry point alone does not contain the other documents.
A project rename changes the name in `project.json`, without renaming its files.

The browser uploads packed projects and downloads
`.pc`. It cannot reconstruct a folder from an uploaded entry point alone.
Download encoding runs in batches of 256 records and archive hashing/copying in
256 KiB chunks, allowing the editor to yield between batches. The board-header
phase also writes its bounded setup of at most 64 material revisions, 128 layers,
127 strata and 256 nested prepreg plies. A requested download
does not confirm a durable write and does not clear the editor's dirty state.

### Native write policy

Opening or inspecting a supported older project leaves its files untouched.
Folder saves and packed exports write `pcbcraft-project/68` for `project.json`
(`pcbcraft-project/69` while the project has
[assembly variants](#assembly-variants) without pinned 3D model records, and
`pcbcraft-project/70` while any placed part pins a 3D model record, with
assembly variants optional, `pcbcraft-project/71` when a placed component
has simulation source settings, `pcbcraft-project/72` while the
[3D model storage](#3d-model-storage) setting is not all Link, `pcbcraft-project/73`
when scalar electrical names contain the reserved `${` prefix, `pcbcraft-project/74`
when a sheet has a saved Simulation setup, `pcbcraft-project/75` while a net class has
[thermal settings](net-classes.md#class-thermal-settings), with every earlier record optional,
`pcbcraft-project/78` while the project shows
[page references](../schematic/page-references.md), with the thermal settings optional too and a
required `page_references` object holding `limit`, 1 to 20, `pcbcraft-project/79` once the
project has had [review comments](../review-comments.md#storage), with every earlier record optional,
`pcbcraft-project/80` while it has [decoupling ties](../pcb/decoupling.md) or a default distance
for them, with every earlier record optional too and a required `decoupling` object holding an
optional `max_distance_nm` and an optional `ties` list, with at least one of them present,
`pcbcraft-project/81` while it has [voltage rating rules](../schematic/voltage-ratings.md), with
every earlier record optional too and a required `rating_rules` list of `category`, `field` and
`percent`, `pcbcraft-project/82` while it has
[waived ERC findings](../schematic/erc-waivers.md), with the rating rules optional too and a
required `erc_waivers` list with one waiver per line, `pcbcraft-project/83` while any output
recipe stores custom placement columns, `pcbcraft-project/84` while a net class overrides
a plated drill or slot width limit, `pcbcraft-project/85` while it has no board
and has [matching groups](matching-groups.md#groups-before-there-is-a-board), `pcbcraft-project/86` while a net or
net class has a [current or temperature-rise target](#authored-electrical-intent),
`pcbcraft-project/87` while an output recipe contains a panel, `pcbcraft-project/88`
while at least one component has a nonempty `bom_parts` list of [BOM-only parts](#bom-only-part-records),
`pcbcraft-project/89` while it has [schematic routing directives](#schematic-routing-directives),
`pcbcraft-project/90` while only [assembly-variant substitutions](#3d-model-storage) retain embedded STEP bytes,
or `pcbcraft-project/91` while the project has [saved print sets](#print-sets) and a board, each with every earlier
record optional. The `/85` `matching_groups` list is required, with one group per line; a board saves
its groups in its own document instead. The list is optional in `/86`–`/91`; `/86`–`/88` add no
top-level field, `/89` requires a nonempty `schematic_directives` list, `/90` makes it optional,
and `/91` requires a nonempty `print_sets` list),
and `pcbcraft-sheet/10` for each schematic sheet (sheet/11, sheet/12 or sheet/14–sheet/20 for the
sheets described under [current sheet records](#current-sheet-records)). A registered board uses
`pcbcraft-board/59` for `board.json` unless its authored records require one of the
[other current board write formats](#current-board-records). The instance document uses `pcbcraft-instances/12`.
Project version 68 adds optional authored electrical intent to version 63, and
instances version 12 adds optional board-owned net intent to version 10. Version
63 added optional net wire appearance to version 62. Version 62 added optional
output recipes to version 61, which made designator locks optional. The current
project format also accepts optional [design rules](#design-rule-records). Earlier
formats remain readable. The first save adopts the existing folder and occurrence
migrations if needed. If a document already uses the format the current writer would
select for its authored records, Save preserves its exact bytes when that document is
unchanged, even after an edit elsewhere in the project. An unchanged download uses the
same preservation rule. Older formats that the writer no longer selects still migrate
on Save.

Prefer one current write format per native document type. Where existing authored
records select a different current format, use that same rule to decide whether
its bytes can be reused. Add a version when the storage contract changes, and
preserve stable identities and deterministic ordering.
Pinned library items retain their published format and revision. Changes to
authored library items go through publication of a new revision.

The project entry point and native library authoring use fixed current write
formats for [symbols](../libraries/symbol-schema.md),
[footprints](../libraries/footprint-schema.md) and [parts](../libraries/part-schema.md).
Placing a version-5 or later symbol, including a version-12 symbol with swap
groups, in an older project adopts any missing folder, occurrence and numeric
allocation metadata as part of the placement edit. Existing pinned symbols keep
their format and revision. Portable board setup exports use
[`pcbcraft-setup-profile/6`](../pcb/board-materials.md#silkscreen-and-portable-setup-profiles).
Standalone reusable schematic blocks use `.pcblock` files with format
[`pcbcraft-block/1`](../schematic/reusable-blocks.md), wrapping native
schematic-only documents without altering the project or sheet write formats.

## Bundled library address migration

Native desktop/browser opens and headless storage opens normalize recognized,
unchanged `starter` symbols and footprints to the retained `basic-components`
revision with identical geometry. Component and sheet references, reusable-part
dependency addresses, package choices, physical placements and qualified accepted
board references move together. Revision numbers, terminal/pad IDs, mappings,
poses, copper and accepted capture IDs/digests are preserved. Historical logical
references with no remaining symbol body are retained rather than inferred.
Customized symbol/footprint content and occupied conflicting target addresses
keep their original identities. Power is unaffected.

Opening prepares this upgrade in memory after validation and does not write any
project files or add an electrical undo step. The editor retains its original
saved snapshot and bytes for stale-file checks. Save publishes the upgraded
references through the ordinary journaled folder or archive path; browser
Download encodes the same candidate without claiming durable publication.
Unrelated documents retain their original formatting. Reopening a migrated
project and saving it unchanged produces no additional diff. Raw decoding and
journal validation remain byte-preserving; hosts call the shared
`migrate_bundled_libraries` opening step explicitly.

## Sheet paper adoption

New sheets have paper (see [Sheet paper records](#sheet-paper-records)). Opening
a sheet with no saved paper gives it the smallest ISO A paper
selected to fit its drawing with a 20 mm margin, and the Default frame.
Landscape is tried before portrait at each size; a drawing larger than A0 gets
A0 landscape. Paper is centered around the drawing, with its top-left corner
snapped to the 1.27 mm grid and clamped to the schematic coordinate range. Near
those limits it may not be centered; a size is chosen only if the clamped paper
still holds the drawing and margin and the frame's title block covers none of
the drawing. Drawing extends outside the paper only with the A0 fallback. An
empty sheet gets the new-sheet paper. Nothing on the sheet moves.

Like the library migration, this happens in memory when the desktop app, browser
or headless storage opens a project. It adds no undo step and doesn't mark the
project as changed; the open notice says the next Save (or Download) will add
paper to sheets that lacked it. An ordinary save rewrites each older sheet
document once as sheet/10, including sheet/9 documents that already had paper.
`prepare_opened` runs both opening migrations. `adopt_paper` supplies missing paper.

## Board folders and first-save migration

The current project entry point uses the folder layout and occurrence records
introduced in `pcbcraft-project/14` and `/16`, including `layout_root: "."` and a
required zero-or-one `boards` registry. Each registration contains its stable `id`, `name`
and portable `folder` segment instead of `file`. Physical data resolves to
`join(layout_root, "boards", folder, "board.json")`, including single-board
projects. The folder is a board-name slug plus 12 hexadecimal UUID characters;
a case-insensitive collision selects the full UUID suffix. Names remain fixed
through display-name changes. Slugs use lowercase ASCII letters/digits, collapse
other runs to hyphens, cap at 48 characters and fall back to `board`. Portable
segments also reject Windows device names and path separators.

Opening a supported flat `project.json` folder or container-v3 package does not
rewrite it. Its first Save migrates even without design edits: one journaled
folder transaction updates the entry point, writes the registered nested board
and removes the root board. The board ID/name and physical payload bytes stay
the same; sheets and pinned definitions retain their exact bytes. Subsequent
unchanged saves produce no diff. Project/14 combines the existing allocation
watermark, component metadata and optional schematic package choices; sheet,
board and library payload versions do not change merely because a path moves.
Project/16 adds one circuit use and one occurrence per sheet, either in the
registered board's `instances.json` or in `project.json.schematic_instances` for
schematic-only projects. First Save also migrates project/14 without moving its
board folder. Unaffected payload bytes and all component/package identities stay
unchanged; the [occurrence contract](sheet-occurrence-storage.md) defines the IDs,
validation and first-board transfer.

Unnumbered legacy net records use `pcbcraft-project/17`. Board projects
then use `pcbcraft-instances/2` with `net_registry` beside the occurrence records;
schematic-only projects place it under `schematic_instances.net_registry` in the
entry point. The header and registry presence must agree, and empty/null
registries are refused. Open and inspection never promote nets. Older readers must refuse
these headers rather than discard identity, lineage or unresolved decisions.

Earlier project versions identified the records present. Version 20 added a
nonempty class catalog, /21 [net-class bindings](net-class-assignments.md),
/22 parameters, and /23 generated net numbers. Versions 24 and 39 added
expanded and compact part-group memberships, /36 assembly profiles, /45
differential pairs, /48 alternate pin functions, /51 active designator locks,
and /56 both alternate pin functions and active designator locks. Board-owned
bindings use instances/3, instances/4 with generated numbers, instances/5 or /7
with expanded or compact memberships, or instances/8 with pairs. Bindings
remain inside the same logical registry and carry class and origin net UUIDs,
while physical board and sheet formats stay unchanged. Older headers refuse the new vocabulary, and project/21
requires actual bindings.

### Authored electrical intent

[Electrical intent](electrical-intent.md) is optional on a net registry record or
net-class definition, stored as an optional `authored_intent` field. Voltage alone needs only the
[current project format](#native-write-policy), `pcbcraft-project/68`; a current or
temperature-rise target on any net or class requires at least `pcbcraft-project/86`. Board-owned
net intent requires `pcbcraft-instances/12`; schematic-only net intent stays
under `schematic_instances.net_registry`. The project envelope versions class
intent too: it does not alter the [net-class catalog format](net-classes.md#class-to-class-clearance).
Class [thermal settings](net-classes.md#class-thermal-settings) select `pcbcraft-project/75`
only while a class has them, with a nested `pcbcraft-net-classes/2` header unless
class-to-class clearance entries select `pcbcraft-net-classes/6`. There is no
extra file, and physical board, sheet and archive container versions are unchanged.

The payload may contain `current_a` and `rise_k`, positive canonical decimal strings in amperes and kelvin, plus an optional `sizing_net_splits_seen` (present only when nonzero and `current_a` or `rise_k` is authored) recording the owning net's split count when sizing was last saved or reaffirmed, independent of `voltage.net_splits_seen`. Existing voltage-only records, and the headers of projects that have no other targets, are unchanged.

`pcbcraft-project/86` accepts every record of project/85, each optional, and requires at least one
`current_a` or `rise_k` on a net or net class; `pcbcraft-project/87` also accepts them alongside
panel recipes, `pcbcraft-project/88` accepts them alongside BOM-only parts, `/89` accepts them alongside schematic directives, `/90` accepts them alongside embedded substitute models, and `/91` accepts them alongside saved print sets. Every earlier header refuses both fields, so the
header always shows whether a file needs a reader that supports these targets.

#### Opening a project with sizing targets in an earlier build

A build whose newest project format is 85 or lower refuses the whole project as saved by a newer
version, including the content it could otherwise read. The header makes that explicit but does not
make the file readable there. Nothing is changed by the refused open. To recover:

- open the project in a build that supports project/86; or
- in such a build, clear **Continuous current** and **Allowed rise** on every net and net class that
  has them, then save. The header returns to the one the remaining records need, and the voltages
  stay. A retired or ambiguous net that still holds a target counts too, and can only be cleared
  whole, with its voltage. An earlier build can open the project if it supports that format; or
- restore a copy saved before the first target was added, for example from Git.

Changing only the `format` value does not help: every reader refuses a header that does not match
the records.

Optional `voltage` contains `magnitude_volts`, `basis` and
`reference`. The magnitude is an exact canonical decimal string, including `"0"`.
`net_splits_seen` and `reference_splits_seen` are present only when nonzero: the
number of registry records whose lineage named the owning or reference net when
the declaration was saved or reaffirmed, so a later split is reported for review.
Saving the project does not update those counts or acknowledge a split. A smaller
count than the registry records opens as needing review; a larger one is refused.
A net-class owner and an Earth reference have no lineage, so `net_splits_seen` and
`sizing_net_splits_seen` on a class and `reference_splits_seen` on an Earth reference must be 0. A class with a net
reference keeps a valid `reference_splits_seen`, up to that net's lineage count. A `reference` is
`{"kind":"earth"}` or `{"kind":"net","net":UUID}` in the same persistent net
registry. An existing historical reference is retained, not resolved to a new
net. The payload, its `voltage` and its `reference` are objects with named
fields; positional arrays, unknown or duplicate fields (including a `net` on an Earth reference),
null, empty objects and dangling references are refused. A file whose project
header is older than the current format and that carries `authored_intent` is
refused. Earlier builds that do not support the new envelopes refuse them rather
than dropping the intent.

Intent composes with every other optional record, including assembly profiles,
differential pairs, parameters, dimensional classes, no-connect flags, numbered
and legacy net registries, either part-group membership encoding, alternate pin
functions and designator locks, without changing their data. Clearing the last
value leaves the remaining content's bytes as they were before the edit; class
definition revisions still advance on authored class edits.

If any unowned `boards`, `builds`, `documents` or `outputs` name already exists
at the root, save selects an unused `pcbcraft-data-<project-id-prefix>` root,
starting with 12 hex digits and extending the prefix on case-insensitive
collisions. It leaves foreign contents untouched and persists the choice.
Newly occupied namespaces detected while staging fail before journal publication;
a retry chooses a free namespace. Existing registered roots/folders stay fixed.
No empty optional areas or additional boards are introduced. A foreign
`instances.json` beside a registered project/14 board causes migration to refuse
publication, preserving that file and the prior project.

Layout adoption is save metadata, so a successful native save applies it across
Undo/Redo without changing electrical revision or discarding intervening edits.
A failed or cancelled save does not adopt it. Browser Download writes a migrated
copy in bounded encoding batches, while the active session remains unchanged
because a download request cannot confirm durable publication. Older readers
that lack project/16 must refuse it rather than discarding occurrence metadata.

## Schematic-only package choices

Split project format `pcbcraft-project/13` extends project/12's component and
allocation vocabulary for schematic-only package intent. It requires `boards: []`,
the numeric allocation watermark and a non-null, nonempty `footprint_choices`
array after `components`. Each choice has the same stable component ID, exact
library/item/revision and complete terminal-to-pad mapping as an unplaced board
assignment. Full pinned footprint definitions use the existing library paths;
there is still no `board.json`, physical target, placement, outline or stackup.
Choices are ordered by component ID and written incrementally, one per record
budget. Missing assets, duplicate or unknown components, incompatible maps,
null/empty lists and simultaneous board ownership are refused before adoption.

Older split formats reject this field. Project/14, /15 and /16 allow the same nonempty
optional list only with `boards: []`; deleting the last choice omits the field
while retaining their project format. Historical low-level project/13 encodings return to
project/9 or /12 when the last choice is removed, until first-save migration. Explicit first-board creation transfers choices
and pinned definitions to the existing board/7-or-later assignment encoding in
one undoable transaction. Undo restores project-owned choices. Existing board
files keep their current encoding and behavior. Folder and packed saves carry
these choices, while the diagnostic single-document writer refuses lossy export.

Split project format `pcbcraft-project/15` adds an optional `part` selection to
each native part instance, retaining the existing board registration semantics.
New projects keep format 14's `layout_root` and board-folder registry. Supported
historical flat snapshots can acquire native part selections without a physical
package; ordinary first Save adopts board folders and occurrence identities as format 16
and every pinned dependency. A native selection also adopts the numeric ID
watermark, including schematic-only placement in pre-watermark projects.
The small selection references deduplicated `library/parts/`,
`library/categories/` and `library/manufacturer-parts/` documents using the same
`<library>/<id>.r<revision>.json` convention as symbols and footprints. Every
package footprint is pinned, including unselected variants. Missing or
conflicting dependencies reject opening before adoption. Native part selections
also travel with schematic clipboard fragments; diagnostic single-document
export refuses to discard them.
[Device supply ranges](../libraries/part-schema.md#device-supply-range) live in the same
pinned generic part closure. Historical ratings use `pcbcraft-part/4` or
`pcbcraft-part/5`, and current part revisions use `pcbcraft-part/6`, or
`pcbcraft-part/7` when a package binds a 3D model. Explicit
[capacitor polarity](../libraries/part-schema.md#capacitor-polarity) uses
`pcbcraft-part/8` with or without a model. The bound
[model record](../design/3d-model-records.md) is pinned at
`library/models/<library>/<model>.r<revision>.json` when it was loaded at
placement, as the record only (Link): no geometry bytes are saved. Projects that
emit at least one pinned model record write `pcbcraft-project/70` (with
`assembly_variants` optional), and earlier project headers (including
`pcbcraft-project/68` and `pcbcraft-project/69`) refuse `library/models/`
documents. A part with a `pcbcraft-part/7` model binding whose record is not
pinned keeps the prior project format (`pcbcraft-project/68`, or
`pcbcraft-project/69` with assembly variants). Under `pcbcraft-project/70`, a
missing, unreadable or mismatched pinned record does not block the open; the
binding is kept. When no valid pinned model remains, `project.json` returns to
`pcbcraft-project/68` (or `pcbcraft-project/69` with assembly variants), so the
next save encodes the documents again and leaves that file out. While another
valid pinned model remains, `project.json` stays `pcbcraft-project/70`, so a
save leaves the bad file out only when it encodes the documents again (after an
edit or a document format or layout upgrade); a save without edits of documents
already in current formats reuses the stored documents and keeps the file, also
when it adds a missing `.pc` manifest. A `.pc` manifest still refuses a listed
entry that is missing or whose digest changed. Folders and packed projects carry
the same bytes.

### 3D model storage

`project.set_model_storage` chooses how the project keeps the geometry of its
pinned model records, as one undo step through the same command in the editor
and over MCP. **Link** (the default) saves only the record. **Embed** also saves
the exact bytes once per hash as `assets/<sha256>.step`, so the project reopens
offline with them. The project default and a mode for single models are saved in
`project.json` under `pcbcraft-project/72`–`/76`, `/78`–`/91`:

```json
"model_storage": {"default":"embed","models":[{"library":"parts-demo","id":"resistor-tall","revision":1,"mode":"link"}]},
```

- **Canonical form.** `default` is omitted when it is Link, `models` is omitted
  when empty, and a model's mode is stored only when it differs from the default.
  Entries are sorted by exact identity (library, id, revision), each listed once,
  at most 4,096. A project whose setting is all Link omits the field. It uses
  `pcbcraft-project/68`–`/71` unless a scalar electrical name contains the
  reserved `${` prefix, which selects project/73, a sheet has a saved Simulation setup,
  which selects project/74, or a net class has thermal settings, which selects project/75.
  Project/72 requires the field. Projects in formats /73–/76 and /78–/91 accept it when present. All of
  these formats require it for embedded library records. Embedded model bytes retained solely by
  assembly-variant substitutions (not also embedded by Base or packaged by a footprint) select
  `pcbcraft-project/90` (or `/91` alongside saved print sets), so earlier builds refuse the project instead of dropping those bytes on
  resave. Clearing the last such substitution or switching it to Link returns `project.json` to
  the lowest format its remaining records need. If a Base or substitute model record is missing or
  unreadable, the project still opens with the binding intact. A surviving allowed Embed substitute
  can verify a shared asset independently and retain it on save, upgrading the project to `/90`
  when only the substitute still verifies the bytes. Unverified bytes are omitted.
- **Imported footprint bodies.** Desktop KiCad import can package STEP bytes at
  the same content address without changing library storage preferences. In
  the absence of model storage, a matching packaged STEP asset referenced by
  a footprint body is required for each such file. A missing or corrupt model
  leaves the footprint usable without its 3D geometry.
- **What Embed copies.** A pinned record is embedded when its mode is Embed, its
  record says `redistribution: allowed`, and its bytes match the record's size and
  SHA-256. The bytes come from the project itself or an installed library folder's
  `models/assets/`, found by hash. Bytes that differ are refused, never substituted.
- **Explicit choice.** When a model left in Embed cannot be embedded (redistribution
  `not_allowed` or `unknown`, bytes unavailable or changed, or the 256 MiB total
  reached), the command is refused and names each such model with its reason. To
  keep one linked, choose `link` for it in the same edit; with an Embed default
  that choice is saved.
- **Switching.** Link removes the bytes from the project unless another model
  still in Embed uses the same bytes; the record, the binding and its alignment do
  not change, so returning to Link gives the bytes the project had before Embed.
- **New parts.** An edit that pins a new model whose mode is Embed embeds its bytes
  in the same edit. When that model cannot be embedded, the edit is not refused,
  because a model never blocks electrical editing. The model keeps its Embed
  setting without bytes, and the edit reports it: the MCP reply has a
  `model_not_embedded` warning that names the model and the reason, with or
  without inspection, and the editor shows the same message. A `link` choice, or
  `project.set_model_storage` with Embed after the bytes are available, resolves it.
- **Opening.** A model asset is used only when an embedded record verifies it.
  An asset that is empty, whose bytes differ from its name, or that no embedded
  record uses, never blocks the open and is left out of the next save. Its model
  keeps its Embed setting without bytes until `project.set_model_storage` embeds it
  again. Until the project is opened again, `pcb.inspect_model_states` reports a
  model whose embedded asset was present with different bytes as `hash_mismatch`,
  and one whose asset is absent as `geometry_unavailable`. An asset over 64 MiB, or files over the folder or archive totals, still
  fail the open.
- **Limits.** One model asset is at most 64 MiB, the model record's own limit, and
  all model assets of a project at most 256 MiB. They count apart from the 48 MiB
  document set and the 24 MiB of other project assets.
- **Not yet.** The editor has no control for the mode yet, and missing or
  mismatched model states are not reported yet.

Board format `pcbcraft-board/17` extends the physical vocabulary through board/16
with multi-pad terminal maps and explicitly `unconnected_pads`. Accepted input
uses `pcbcraft-board-baseline/2` for these mappings. A schematic-only extended
package choice uses project/15. Each new format rejects use under an older
version; projects without the new data preserve their earlier no-op encoding.
These formats require the newer app and do not migrate board folders or lists.
See [part-schema.md](../libraries/part-schema.md) for record and transaction details.

Accepted baseline format `pcbcraft-board-baseline/3` extends formats 1 and 2
with an optional `primary_quantity` on each historical part instance. It uses
the native typed value record, for example
`{"type":"quantity","value":"0.0000001","unit":"F"}`. The decimal and base
unit must be canonical, and their combined text must equal the record's existing
`value`. Other value types, explicit nulls and this field under formats 1/2 are
refused. The snapshot needs no live category or library source to validate it.

Initialization or a real accepted board update captures exact primary quantities
from typed parts and chooses format 3 when any are present; multi-pad/NC mappings
remain supported. Opening, inspecting, saving and accepting a no-op update do not
enrich or upgrade an older baseline. Formats 1/2 omit the new field and retain
their previous bytes on no-op saves. Older apps reject format 3 instead of
discarding its metadata; no enclosing board/project vocabulary changes.

Pinless mechanical components carry an empty terminal list and an empty package
mapping. Each numbered pad in their assigned footprint is recorded as explicitly
unconnected. The component participates in footprint review without contributing
an electrical terminal to any accepted net.

Accepted baseline format `pcbcraft-board-baseline/4` retains formats 1–3 and
requires a bounded nonempty `display_name` on each accepted net. This freezes
generated reference/pin text and project-wide occurrence qualification separately
from authored `names` and historical `terminals`; it does not add logical registry
memberships. Capturing nets through initialization or reviewed Update PCB selects
at least format 4. Empty-net baselines retain the earlier version selected by their other
data. Formats 1–3 reject display metadata, and format 4 rejects missing names,
control characters and names over 65,536 UTF-8 bytes, within the existing 16 MiB
baseline budget. Existing baselines are not enriched by inspection or Save.
A review may explicitly adopt readable-name metadata from an older accepted
snapshot; ordinary subsequent no-op updates retain the accepted capture.

Accepted baseline format `pcbcraft-board-baseline/5` adds `origin` only to
unnamed one-terminal nets (`schematic` or `pad_only`). Those nets have the same
membership shape but only the former can correspond to a schematic net ID. New
captures use format 5 only when at least one net needs this distinction. Formats
1–4 remain readable without changing their bytes on open or no-op Save; the
origin of their unnamed singletons is unknown. The enclosing board and project
formats do not change.

When a part is deleted, formats 3 and later retain its last visible reference,
canonical value and matching typed quantity as display metadata in the same
undoable deletion. Accepted package and connectivity state remain unchanged
until reviewed removal. Board Properties and the project browser format that
quantity through the live-value formatter. Untyped parts and older baselines
show their stored text, including when the part was already deleted; no type is
inferred or reconstructed from free text. Folder and archive saves carry the
same historical records.

### Current board records

[Reference-only dimensions](#reference-only-board-relations) select `pcbcraft-board/96`
unless another feature already selects formats 83–95 or 97–102. Boards without dimensions
keep their existing header and bytes.

Boards with a zone that sets a fill
[minimum width](../pcb/copper-zone-outlines.md#shared-commands) use
`pcbcraft-board/69` unless another feature needs a newer header, and store
`min_width_nm` in that zone's options. Format 69 also accepts every format 68
record. A board that also has a zone on several copper layers,
[length-matching groups](matching-groups.md#storage) or a solder mask entry
uses `pcbcraft-board/75`, which accepts every format 79 record plus zone
minimum widths (formats 80 and 82 also accept them alongside other records);
formats 70, 71, 72, 73, 79 and 81 themselves refuse the field. Format
85 (circular-arc drawing edges) accepts it without requiring it. Format 75
requires a minimum width and at least one multi-layer zone, group or solder
mask entry. A board that also has an unconnected-island area limit uses
`pcbcraft-board/82` (see below). The field is omitted when the width is 0, so
boards that do not use it keep their earlier format and bytes. An older header
that carries the field, a stored 0, and format 69 or 75 without a minimum width
are refused.

Boards with a [copper zone on several layers](../pcb/copper-zone-outlines.md#several-copper-layers)
use `pcbcraft-board/70` unless another feature needs a newer header. Such a zone
stores a `layers` array of two or more distinct copper layer UUIDs in ascending
order instead of `layer`; a zone with one layer keeps the single `layer` field.
A record with both fields, neither, a one-entry or unordered list, or an
explicit null is refused. Format 70 requires at least one such zone and accepts
every format 68 record. A board that also has
[matching groups](#matching-groups) or a solder mask entry uses
`pcbcraft-board/79`, which accepts every format 72 record and requires such a
zone plus at least one group or mask entry; with a zone minimum width it uses
format 75 instead, and with a driving relation it uses format 80. Format 85
(circular-arc drawing edges) accepts `layers` without requiring it. Every other
format, including formats 69, 71, 72 and 73, refuses `layers`. A multi-layer
zone board with an unconnected-island area limit uses `pcbcraft-board/81`, or
`pcbcraft-board/82` when a zone also sets a minimum width or a relation is
driving (see below). Boards whose zones each have one layer keep their earlier
format and bytes, and returning the last multi-layer zone to one layer returns
the board to it. A release that predates format 70 refuses the board as newer
rather than dropping layers.

Boards whose stackup records a
[solder mask entry](../pcb/board-materials.md#solder-mask-entries) use
`pcbcraft-board/72`, `pcbcraft-board/79` with a multi-layer zone, or
`pcbcraft-board/75` with a zone minimum width. The entries
are `front_solder_mask` and `back_solder_mask`
in `setup.stackup`. Format 72 requires at least one of them and accepts all format
71 records, including via protection and length-matching groups. Boards without an
entry retain their existing storage format, and clearing both entries returns the
board to it. Formats 59 through 71 also accept the entries,
because earlier releases saved them under those headers; such a board opens
unchanged and its next save writes format 72 (79 with a multi-layer zone, 75
with a zone minimum width, 73 or 81 with an unconnected-island area limit, 82
with that limit and a minimum width or driving relation).
Headers before 59 refuse the entries. Builds that predate format 72
refuse a format 72 board as saved by a newer release. A board with circular-arc
drawing edges uses format 85 instead, which accepts the entries without requiring them.

Boards with a zone that sets `min_unconnected_island_area_nm2` use
`pcbcraft-board/73`. The field is a positive integer area in nm², at most
10^18 (1 m²), and is omitted when the limit is off; a stored 0 is refused. It
cannot be combined with `remove_unconnected_islands: true`. Format 73 requires
at least one zone with the field and accepts every format 72 record, including
optional solder mask entries, matching groups and via protection, but no
multi-layer zone. A board that also has a zone on several copper layers uses
`pcbcraft-board/81`, which accepts every format 79 record with matching groups
and solder mask entries optional, and requires both a multi-layer zone and a
zone with the limit. A board that also has a zone
[minimum width](#current-board-records) or a driving relation uses
`pcbcraft-board/82`, which accepts every format 80 record (zone minimum widths,
multi-layer zones, matching groups, solder mask entries and driving relations
each optional) plus the limit, and requires a zone with the limit together with
a zone minimum width (on the same zone or a different one) or a driving
relation. Formats 73 and 81 refuse a minimum width and a driving relation, and
formats 69, 75 and 80 refuse the limit. Earlier formats refuse the field.
A board with circular-arc drawing edges keeps [format 85](#curved-board-drawings)
instead, which accepts the limit, alone or with any of these records, without
requiring it.
Boards without the limit keep their earlier format and bytes, and clearing the
last limit returns the board to 69, 72, 75, 79, 70, 80 or whichever format its
other records need; clearing the last minimum width and driving relation on a
format 82 board returns it to 73 or 81. Older builds refuse such a board; a build
reports it as a newer board format only when its newest board format is lower
than the board's, so a build that reads format 80 refuses a format 73 board as
an incompatible record instead. A board with any of these records and a
[via stitch group](#via-stitch-groups) uses format 86 instead. See
[island removal](../pcb/copper-zone-outlines.md#island-removal).

Boards with [via protection](../pcb/via-protection.md#storage) use
`pcbcraft-board/68` unless another feature needs a newer header. A via record may carry `protection`, and the board may
carry a top-level `via_protection` default; each is one of `open`,
`tented_top`, `tented_bottom`, `tented`, `plugged`, `filled` or
`filled_capped`. Absence means the board default for a via and an unspecified
default for the board; explicit null and unknown values are refused. Format 68
requires at least one of these fields and accepts all format 67 records,
including windowed paste openings and an optional local net table. Formats 71
and 72 also accept both fields, and earlier formats refuse them. Boards without via
protection retain their existing storage format, and clearing the last
protection returns the board to it.

Boards with a board-local pad override that lists
[windowed paste openings](../libraries/footprint-schema-v14.md#windowed-paste-openings)
use `pcbcraft-board/67`. The override's `pad_stack` carries
`mounting_paste_openings` or `opposite_paste_openings` with the same rules as
a `pcbcraft-footprint/15` definition. Format 67 also accepts every format 66
record. A board whose overrides list no openings keeps its earlier format, an
older board header that carries a list is refused, and format 67 without one
is refused. Pinned footprints keep their own format, so a library footprint
with windows is stored as `pcbcraft-footprint/15` or `pcbcraft-footprint/21` through `/26`
without changing the board format.

Boards with board-owned copper net assignments use `pcbcraft-board/66`. The
`local_nets` array declares a positive numeric net ID and its display name, then
assigns nets to existing board-owned pads by placement and pad number or to
tracks, arcs and vias by object UUID. These assignments persist independently of
physical copper contacts and need no schematic terminal. Boards without a local
net table retain their existing storage format.

Boards with standalone silkscreen text use `pcbcraft-board/65`. A text
drawing uses one point as its anchor, a physical `stroke_nm`, and an open,
unfilled graphic on a silkscreen layer. Its `text` record contains the
single-line content, nominal height and width in nanometers, counterclockwise
rotation in millidegrees, horizontal and vertical justification, and a
mirror flag. Format 65 also accepts keepouts, zone holes, and earlier
board records.

Normal board saves and packed exports use `pcbcraft-board/59`, even when
no zones are present. Board-local Pad Properties use `pcbcraft-board/60`
and store a `pad_overrides` object on each affected footprint, keyed by its
physical pad number. Reset removes the override and retains the board's format.
Boards with copper-pour keepouts use `pcbcraft-board/64` and a nonempty
`pour_keepouts` array with a display name, copper layer IDs, an exterior
polygon, and optional interior holes. These board-local rule areas apply
to derived zone copper on the stated layers.

Boards with authored copper-zone holes use `pcbcraft-board/63`, or
`pcbcraft-board/64` if they also have a copper-pour keepout. Both formats allow an
optional, nonempty `holes` array on each zone. Each entry is a closed polygon
without a repeated endpoint. Holes must be strictly enclosed by the zone
exterior, disjoint, and unnested.

Boards with board-only footprints use `pcbcraft-board/61`. A board-only
placement stores its designator in `board_reference` and omits `component`.
It pins a footprint definition, has an empty terminal mapping, and lists all
its physical pads as unconnected. Reviewed schematic updates leave these
placements on the board. Boards with filled silkscreen polygons use
`pcbcraft-board/62` and retain the `/59`–`/61` vocabulary. Boards with circular-arc drawing edges use `pcbcraft-board/85` and retain the full
`/59`–`/73`, `/75` and `/79`–`/82` vocabulary; with reference intent they use
`pcbcraft-board/83` or `/84`, which also accept drawing arcs.
Format 59 retains the board/43 vocabulary, including optional
[test-point marks](#test-point-records), and adds an explicit
`remove_unconnected_islands` boolean to each zone's options. Format 42 remains
readable and refuses test-point marks. The `footprints` array is required and
may be empty. Setup is optional, so a bare board or an older marker board can
save without acquiring a stackup. Authored rules, zones, copper, locks, origin,
profiles, groups and package records keep their existing prerequisites.
Explicitly stored optional arrays that require content, such as tracks, vias,
zones and named groups, remain nonempty. Clearing records that select no
format leaves the board header unchanged. When a removal takes away the last
record that selects the header, the next save writes the format the remaining
content needs, from the list below: removing the last matching group, for
example, takes a `/71` board whose other records select no format back to
`/59`, while a board that still holds via protection goes to `/68`.
Removing the last pad override is an exception. A board that was opened at
`/60`, was opened at a later format with a pad override, or has had a Pad
Properties edit since it was opened keeps `/60` rather than returning to `/59`,
even though no override remains. This holds whether the override goes by Reset,
as described for board-local pad overrides above, by deleting its footprint, or
by a schematic update that removes the placement.

The first Save, Save As or browser Download of a board at version 43 or an
earlier supported version writes the current format for its contents to its
registered path: 59 by default, 60 with board-local pad overrides, 61 with
board-only footprints, 62 with filled silkscreen polygons, 63 with zone holes,
64 with copper-pour keepouts, 65 with standalone silkscreen text, 66 with local
nets, 67 with windowed paste openings, 68 with via protection, 69 with a zone
minimum width, 70 with a zone on several copper layers, 71 with length-matching
groups, 72 with solder mask entries, 73 with an unconnected-island area limit,
75 with a zone minimum width together with a multi-layer zone, length-matching groups or solder mask entries, 79 with a multi-layer zone and length-matching groups or solder mask
entries, 80 with a driving relation, 81 with an unconnected-island area limit and a
multi-layer zone, or 82 with an unconnected-island area limit and a zone minimum
width or driving relation. Pinned assets,
accepted baselines, and object identities retain their original content.
No-op saves and edits confined to other documents preserve current board bytes,
including valid custom formatting. Explicit legacy layout conversion
still moves the historical board bytes intact, as specified in the conversion
contract above. The sections below describe the historical readers.

Board format `pcbcraft-board/19` adds validated `pcbcraft-rules/1` board defaults
with a stable UUID, hard limits and preferred routing dimensions. It supports the
earlier physical fields, including format 18's track/via locks, and requires a
rule record. Earlier historical headers reject rules.
See [board-rules.md](../pcb/board-rules.md) for validation, resolution and reset behavior.
To reuse board limits, net classes and scoped rules without copying the fabrication profile,
export a [rule set](rule-sets.md). Its [JSON Schema](../schemas/rule-set.schema.json) is
versioned independently of the saved board format. For rules without object names or IDs,
export a [template](rule-sets.md#templates-without-object-names) using the separate
[template schema](../schemas/rule-template-v1.schema.json).

Board format `pcbcraft-board/21` adds a `pcbcraft-origin/1` placement origin with a
stable UUID and one anchor: `board_zero`, `outline_lower_left`, or a `point` with
in-range `x_nm`/`y_nm` board coordinates. It accepts board rules and every earlier
physical field, including optional zone outlines, and requires the origin record.
Earlier historical headers reject it. Boards without an origin measure outputs
from board zero.

### Named layer groups

Historical board format `pcbcraft-board/41` requires a board setup with at
least one named group in `setup.stackup.layer_groups`. It retains every earlier authored board field, including teardrops,
circular copper and footprint locks. Within `setup.stackup`, `layer_groups` stores
only authored named groups (group UUID, name and copper-layer UUIDs); derived
groups are computed and never stored. Earlier headers reject `layer_groups`, even
when empty. In formats 42, 43, 59–73, 75 and 79–102 the field is optional and disappears when the last
group is removed. Formats 27–33, 36 and 38–40 remain unsupported.

### Via stitch groups

Boards whose vias carry a [stitch group](../pcb/stitch-groups.md) use
`pcbcraft-board/86`. A via stores `stitch_group` as a non-nil UUID string;
equal UUIDs identify the vias of one group on the same board. Ungrouped vias
omit the member, and explicit `null` or a nil UUID is refused. A board with
grouped vias needs a setup. Format 86 accepts every format 85 record, with zone
minimum widths, zones on several copper layers, matching groups, solder mask
entries, driving relations, unconnected-island area limits,
[reference intent](#reference-intent), exact reviewed lineage and
[circular-arc drawing edges](#curved-board-drawings) each optional, and it
requires at least one grouped via. Format 87 also accepts the member, without
requiring it, when a dimension stores a slanted edge, and so does
[format 88](#solder-mask-rules) and [format 89](#matching-group-path-members),
[format 90](#dimension-follow-setting), [format 91](#code-drawings), [format 92](#parallel-run-limits), [format 93](#matching-group-pair-members), [format 94](#silkscreen-text-readability), [format 95](#hatched-zones), [format 97](#waivers), [format 98](#drill-and-slot-limits), [format 99](#via-spans), [format 100](#jumper-waivers), [format 101](#outline-tied-plane-zones) and [format 102](#removal-limit). Every other header,
including formats 80, 82, 83, 84 and 85, refuses the member, so a release whose
newest board format is 85 or lower reports a grouped board as saved by a newer
release. Boards without a
stitch group keep their earlier format and bytes, and removing or clearing the
last group returns the board to the format its other records need: format 87
while a dimension stores a slanted edge, otherwise format 85 when a board drawing
still has circular-arc edges, which stay in the file. Clipboard
text never carries or accepts the member, and Cut refuses grouped vias rather
than drop it.

### Solder mask rules

Boards whose rules set a [minimum solder mask sliver](../pcb/board-rules.md) use
`pcbcraft-board/88`, with the value in the rules' `solder_mask` object. Format 88
accepts every format 87 record, each optional, slanted relation witnesses, via
stitch groups and drawing arcs included, and requires the rule.
[Format 89](#matching-group-path-members), [format 90](#dimension-follow-setting),
[format 91](#code-drawings), [format 92](#parallel-run-limits), [format 93](#matching-group-pair-members), [format 94](#silkscreen-text-readability), [format 95](#hatched-zones), [format 97](#waivers), [format 98](#drill-and-slot-limits), [format 99](#via-spans), [format 100](#jumper-waivers), [format 101](#outline-tied-plane-zones) and [format 102](#removal-limit) also accept the rule. The writer selects those formats first when their features are present.
Builds whose newest board format is 87 or lower
report such a board as saved by a newer release. Boards without the rule keep their
format and bytes, and clearing it returns the board to the format its other records
need.

### Matching-group path members

Unless a hatched zone or readable reference text takes precedence, boards with a [matching group](#matching-groups) that lists a `path` member use
`pcbcraft-board/89`. It accepts every format 88 record, each optional, solder mask
rules, slanted relation witnesses, via stitch groups and drawing arcs included, and
requires a path member. [Format 90](#dimension-follow-setting), [format 91](#code-drawings), [format 92](#parallel-run-limits), [format 93](#matching-group-pair-members), [format 94](#silkscreen-text-readability), [format 95](#hatched-zones), [format 97](#waivers), [format 98](#drill-and-slot-limits), [format 99](#via-spans), [format 100](#jumper-waivers), [format 101](#outline-tied-plane-zones) and [format 102](#removal-limit) also accept path members. Every earlier header
refuses them. Path members take precedence over the earlier formats. Builds
whose newest board format is 88 or lower report such a board as saved by a newer
release. Groups of nets alone keep their format and bytes, and removing the last path
member returns the board to the format its other records need.

### Dimension follow setting

A board set to [Keep layout](../pcb/placement-dimensions.md#keep-layout) stores
`"dimension_follow": "keep_layout"` and uses `pcbcraft-board/90`. Format 90 accepts every
format 89 record, each optional (the solder mask rule, slanted relation witnesses, via stitch
groups and drawing arcs included), and requires the field. The field has no other value: Least
movement, the default, is never stored, and every header but this one, [format 91](#code-drawings),
[format 92](#parallel-run-limits), [format 93](#matching-group-pair-members), [format 94](#silkscreen-text-readability), [format 95](#hatched-zones), [format 97](#waivers), [format 98](#drill-and-slot-limits), [format 99](#via-spans), [format 100](#jumper-waivers), [format 101](#outline-tied-plane-zones) and [format 102](#removal-limit) refuses the field. The writer checks for this setting right after codes, so it takes precedence over the format any other record
selects.
Builds whose newest board format is 89 or lower report such a board as saved by a newer
release. Boards with Least movement keep their format and bytes, and returning to it returns
the board to the format its other records need.

### Code drawings

Boards with a [QR code](../pcb/qr-codes.md) use `pcbcraft-board/91`. The drawing has one point, the
centre of the code, no stroke, fill, arcs or text, and a `code` record with `symbology` (`qr`), the
`content`, the `error_correction` level and `module_nm`, the side of one square. `rotation_deg`
(90, 180 or 270, counterclockwise after mirroring), `mirrored` and `inverted` are saved only when
set. The printed squares are derived and never saved. Format 91 accepts every format 90 record, each
optional, Keep layout, path members and solder mask rules included, and requires a code. [Format 92](#parallel-run-limits),
[format 93](#matching-group-pair-members), [format 94](#silkscreen-text-readability), [format 95](#hatched-zones), [format 97](#waivers), [format 98](#drill-and-slot-limits), [format 99](#via-spans), [format 100](#jumper-waivers), [format 101](#outline-tied-plane-zones) and [format 102](#removal-limit) also accept codes; every other header refuses them. The writer checks for a code right after parallel run
limits. Builds whose newest board format is 90 or lower report such a board
as saved by a newer release, and removing the last code returns the board to the format its other
records need.

### Parallel run limits

Unless a hatched zone, readable reference text, a pair member or a pair skew limit takes precedence, boards whose rules have a [parallel run limit](../pcb/board-rules.md#parallel-runs) use
`pcbcraft-board/92` and a nonempty `parallel_runs` list in the rules. Each limit has `classes`
(two net-class UUIDs, null for any net), `layers` (`same` or `neighboring`), `gap_nm` and
`length_nm`. At most 64 limits are accepted, none of them twice. A class that the project does not
have is accepted on load; the design check reports that the limit was not checked. Format 92
accepts every format 91 record, each optional, QR codes, Keep layout, path members and the solder mask rule
included, and requires a limit. [Format 93](#matching-group-pair-members), [format 94](#silkscreen-text-readability), [format 95](#hatched-zones), [format 97](#waivers), [format 98](#drill-and-slot-limits), [format 99](#via-spans), [format 100](#jumper-waivers), [format 101](#outline-tied-plane-zones) and [format 102](#removal-limit) also accept limits; every other header refuses
the list. The writer checks for limits right after pair members and pair skew limits. Builds whose newest board format is 91 or lower report such a board as saved by a newer
release, and removing the last limit returns the board to the format its other records need.

### Matching-group pair members

Unless a hatched zone or readable reference text takes precedence, boards with a [matching group](#matching-groups) that lists a `pair` member or sets
`max_pair_skew_nm` use `pcbcraft-board/93`. It accepts every format 92 record, each optional,
parallel run limits, QR codes, Keep layout, path members and solder mask rules included, and
requires a pair member or a skew limit. Only [format 94](#silkscreen-text-readability), [format 95](#hatched-zones), [format 97](#waivers), [format 98](#drill-and-slot-limits), [format 99](#via-spans), [format 100](#jumper-waivers), [format 101](#outline-tied-plane-zones) and [format 102](#removal-limit) also accept them. The writer checks for them
after waivers, hatched zones and readability. Builds whose newest board format is 92 or lower report such a board as saved by a newer
release. Removing the last pair member and skew limit returns the board to the format its other
records need.

### Silkscreen text readability

A board's `silkscreen` settings may include an optional `text_readability`
field (`"bottom_or_right"` or `"bottom_or_left"`). When omitted (equivalent to
`"off"`), generated reference designators follow their footprint orientation.
When set to `"bottom_or_right"` or `"bottom_or_left"`, PCBCraft flips rotated
reference designators 180° in place for display, Gerber silkscreen export and
assembly drawings whenever their effective board orientation would otherwise
read upside-down, without mutating the stored footprint rotation or local text
override.

Board format `pcbcraft-board/94` accepts every format 93 record, each optional
(pair members and skew limits, parallel run limits, QR codes, Keep layout, path members, solder mask rules, slanted relation witnesses, via stitch groups, drawing arcs,
reference intent and exact review lineage included), and adds
`silkscreen.text_readability`. It is written when `text_readability` is
non-default and no zone is hatched and no finding is waived and none of formats 98–102 apply, and it requires a non-default value; `"off"` is omitted and never
written. [Format 95](#hatched-zones), [format 97](#waivers), [format 98](#drill-and-slot-limits), [format 99](#via-spans), [format 100](#jumper-waivers), [format 101](#outline-tied-plane-zones) and [format 102](#removal-limit) also accept it; earlier headers refuse `text_readability`, so boards leaving
readability off keep their earlier header and bytes.

### Hatched zones

Boards with a [hatched zone](../pcb/copper-zone-outlines.md#hatched-fill) use `pcbcraft-board/95` unless format 97, 98, 99, 100, 101 or 102 applies.
The zone's `options` carry a `hatch` record with `line_width_nm`, `gap_nm` and `angle_mdeg`. The
openings are derived and never saved. Format 95 accepts every format 94 record (readable text included), each optional, and
requires a hatched zone. Only [format 97](#waivers), [format 98](#drill-and-slot-limits), [format 99](#via-spans), [format 100](#jumper-waivers), [format 101](#outline-tied-plane-zones) and [format 102](#removal-limit) also accept one. The writer checks for a hatched zone right after
waivers.
Builds whose newest board format is 94 or lower report such a board as saved by a newer release, and
making the last hatched zone solid returns the board to the format its other records need.

### Waivers

Boards with [waived findings](../pcb/waivers.md) use `pcbcraft-board/97` (unless format 98, 99, 100, 101 or 102 applies) and a `waivers` array in
UUID order. Each record has its `id`, the finding's `kind`, the sorted `items` it names, the
accepted `measure` (`value` and `limit` in nanometres, or numbers of spokes for `thermal_spokes`;
`parallel_run` adds the `gap_limit` in nanometres, `thermal_spokes` the zone `layer` UUID and
`edge_clearance` `crosses: true` when the copper crossed the Board Outline),
the position `at` and the `reason`. `measure` is omitted for kinds that measure nothing. A record
may name objects that are no longer on the board; the design check reports it as stale. Format 97
accepts every format 95 record and reference-only dimensions, each optional, hatched zones, readable text, pair members, parallel run limits and QR codes included, and
requires a nonempty array. [Formats 98](#drill-and-slot-limits), [99](#via-spans), [100](#jumper-waivers), [101](#outline-tied-plane-zones) and [102](#removal-limit) also accept a nonempty array. All other headers refuse the array, even an empty one. The writer checks for a non-default removal limit first, then outline ties, then jumper waivers before spans and drill limits, then for ordinary waivers. Builds whose newest
board format is 96 or lower report such a board as saved by a newer release, and removing the last
waiver returns the board to the format its other records need.

### Jumper waivers

`pcbcraft-board/100` requires at least one saved `jumper_nets` waiver, active or stale. Running
DRC alone does not change the format. Format 100 allows the other format 99 records, including
via spans and drill limits, but does not require them. Earlier formats reject both the new
waiver kind and its `jumper_conflict` field.

A `jumper_nets` waiver adds `jumper_conflict`, a 32-byte SHA-256 digest of the ordered compact
JSON `nets` entries (index, name, terminals, pad numbers and `network`). The `network` digest
binds the full accepted net record, live symbol-pin membership and names, or stable board-local
membership, tagged by source. Missing and pre-binding digests cannot waive a conflict.
To downgrade, open it in a supporting build, remove all `jumper_nets` waivers (including stale
ones) in the DRC card or with `pcb.remove_waiver`, and save before returning to the older build.

### Drill and slot limits

A non-default [drill or slot limit](../pcb/board-rules.md) selects `pcbcraft-rules/2` in
`pcbcraft-board/98` ahead of other board formats except [format 99](#via-spans), [format 100](#jumper-waivers), [format 101](#outline-tied-plane-zones) and [format 102](#removal-limit), which also accept them. Format 98 requires such a limit or a waiver for one
and accepts the format 97 records optionally, including hatched zones and both reference and
driving dimensions. Clearing the last limit restores the format selected by the remaining
features, including format 96 for reference-only dimensions when no higher-priority feature applies.

### Via spans

Boards with a blind or buried via use `pcbcraft-board/99` unless a jumper waiver, outline tie or non-default removal limit requires a later format. The via's record has a `span` with the
UUIDs of its first and last copper layer, `start` being the one nearer the top:

```json
"span": { "start": "<copper layer UUID>", "end": "<copper layer UUID>" }
```

The via has copper and a hole on those layers and every copper layer between them. A via without a
`span` goes through the whole board and saves as in earlier formats. Both layers must be copper
layers of the board setup, and they must differ. A null span is refused. A span that covers every
copper layer is saved without the field.

Format 99 accepts every format 98 record, each optional, drill and slot limits and waivers included, and requires a span.
Earlier headers refuse the field. The writer checks for spans after a non-default removal limit, outline ties and jumper waivers. Builds whose newest board
format is 98 or lower report such a board as saved by a newer release, and removing the last span
returns the board to the format its other records need. They also refuse unsaved work recorded with
such a board; the [advice for format 96](#reference-only-board-relations) applies here too.

### Outline-tied plane zones

Boards with at least one [outline-tied plane](../pcb/reference-planes.md#generate-a-full-board-zone)
use `pcbcraft-board/101` unless a non-default removal limit requires [format 102](#removal-limit). This format takes precedence over format 100 and accepts all its records
optionally, including `silkscreen.text_readability`. A tied zone stores only `pullback_nm` (0 to 100,000,000 nm) in the `outline_tie`
object. The zone's `points` store its generated polygon. They must match the inset of the straight
Board Outline, ignoring starting vertex and winding. For positive pullbacks, loading allows up to
2 nm of rounding per vertex and retains the stored points. Zero pullback requires an exact match.
Earlier headers refuse `outline_tie`. Format 102 also accepts `outline_tie` optionally. Builds whose newest board format is 100 or lower report a
format 101 board as saved by a newer release. Breaking the last tie keeps the polygon and returns
the board to the format its remaining records need.

The separate [unsaved-work recovery store](#unsaved-work-recovery-store) uses the same split codec.
With desktop **Recovery snapshots** enabled, creating an outline tie can record a snapshot or
edit before Save. Replay requires a build that reads format 101 for a tied board at the default
limit, or [format 102](#removal-limit) if the recorded board also had a non-default removal
limit. An older reader refuses replay without deleting the entry. Breaking ties in a saved copy
does not convert a separate recovery entry. Choose **Keep for later** rather than **Discard**,
then recover with a compatible build or copy the recovery files to a separate location before
opening other projects with recovery enabled. **Keep for later** does not prevent automatic
cleanup of unlocked entries older than 14 days or outside the newest 16.

### Removal limit

A non-default [Update PCB removal limit](../pcb/single-board-update.md#confirming-removals)
takes precedence over every other board header. `pcbcraft-board/102` accepts the
records of format 101, including optional outline-tied planes, jumper waivers, via spans, drill and slot limits,
waivers, hatched zones and text readability, and requires `removal_limit`, an unsigned 32-bit
integer other than 10. Earlier headers refuse the field. With the default of 10 the field is
omitted, leaving existing board bytes unchanged. Restoring 10 selects the format required by
the other records. Readers through format 101 refuse a format 102 board as newer.

**Before downgrading**, check the separate [unsaved-work recovery store](#unsaved-work-recovery-store).
Desktop **Recovery snapshots** can record a format 102 snapshot or edit as soon as you change
the limit, even if the last saved project still opens in the older build. A reader supporting
only through format 101 cannot replay that state, including unrelated unsaved edits. Resetting
the limit in a saved copy does not convert the recovery entry.

If replay fails, choose **Keep for later**, not **Discard**. Recover and save the work with a
build that reads format 102, or copy the recovery files to a separate location **before opening
another project**. **Keep for later** only dismisses the offer. When a desktop recorder starts,
automatic cleanup can delete unlocked entries older than 14 days or outside the newest 16.

In the browser (with Web Locks available), [browser recovery](#browser-recovery-of-unsaved-work)
can likewise record an abandoned format 102 entry before Download, even while an earlier
saved project still opens in an older build. An older build taking over the same browser storage
refuses to decode that entry without deleting it, and a failed decode does not protect it from
the next listing. Unlike desktop, listing recovery entries (including at startup) can delete an
unlocked entry before showing it if it is older than 14 days or outside the newest 8 eligible
entries. Before downgrading, or while the entry still survives, recover it in a build that reads
format 102 and keep a verified `.pc` download (reset the limit to 10 first if that download must
open in a format-101 build); once pruned, only a separately retained download can restore it.

### Straight-via teardrop intents

Board format `pcbcraft-board/37` requires a copper board setup and a nonempty
`teardrops` array. It accepts existing straight-board fields, including footprint
locks. Each record stores a stable UUID, the attached via and track UUIDs, and their sizing
parameters. Vertices, net membership and rule reports are never written to the
board. Encoding orders the records by UUID; decoding rejects duplicate
identities/sites, dangling attachments and unrepresentable parameters or shapes.
Older board formats reject the new array. Format 37 does not permit circular
tracks. Formats 42, 43, 59–73, 75 and 79–102 store teardrops as an optional array.
See [straight via teardrops](../pcb/teardrop-records.md) for the command and current limits.

### Curved board drawings

Board format `pcbcraft-board/85` adds an optional nonempty `arcs` array on
`graphics.items[]` entries so individual drawing edges can be stored as exact
circular arcs (`edge` segment index, integer-nanometer `center`, and `direction`
of `clockwise` or `counterclockwise`). The start and end vertices of each curved
edge must lie within 1 nm of the same positive-radius circle around `center`,
using the same endpoint allowance as circular copper tracks, which are stored
separately. Closed curved drawings may have 2–256
vertices (for example, two semicircles forming a circular cut-out). Filled
silkscreen polygons cannot carry circular-arc edges. Format 85 requires at least
one drawing arc and carries every format 84 record, with reference intent and
exact review lineage optional. A board that also has
[via stitch groups](#via-stitch-groups) saves the arcs under format 86 instead,
and returns to format 85 with the arcs unchanged when its last stitch group is
removed. A board where a dimension stores a slanted edge saves the arcs under
format 87 (88 with a [solder mask rule](#solder-mask-rules), 89 with a
[matching-group path member](#matching-group-path-members), 90 with
[Keep layout](#dimension-follow-setting), 91 with a [code](#code-drawings), 92 with [parallel run limits](#parallel-run-limits), 93 with [a pair member or pair skew limit](#matching-group-pair-members), 94 with [readable text](#silkscreen-text-readability), 95 with [a hatched zone](#hatched-zones), 97 with [waived findings](#waivers), 98 with [drill and slot limits](#drill-and-slot-limits), 99 with [a blind or buried via](#via-spans), 100 with [a jumper waiver](#jumper-waivers), 101 with [an outline-tied plane](#outline-tied-plane-zones), or 102 with [a non-default removal limit](#removal-limit)). Empty `arcs` arrays and drawing arcs under headers other than 85 to 95 and 97–102
are refused.
Without a slanted edge, removing
all drawing arcs restores format 84 (with exact reference review lineage), 83 (with
reference intent), 82 (with an unconnected-island area limit and a zone minimum width
or driving relation), 81 (with an unconnected-island area limit and a multi-layer zone), 73 (with an
unconnected-island area limit), 80 (with a driving relation), 75 (with a zone minimum width and a multi-layer zone,
length-matching groups or solder mask entries), 79 (with a multi-layer zone and length-matching groups
or solder mask entries), 72 (with solder mask entries), 71 (with length-matching
groups), 70 (with a multi-layer zone), 69 (with a zone minimum width), 68 (with via protection), 67 (with windowed paste openings), 66 (with
local nets), 65 (with standalone silkscreen text), 64 (with copper-pour
keepouts), 63 (with zone holes), 62 (with filled silkscreen polygons), 61 (with
board-only footprints), 60 (with pad overrides) or 59 without removing
test-point marks or zone policy. Readers through format 84 report format 85 as
a newer board file.

### Placed-footprint lock metadata

Board format `pcbcraft-board/34` adds optional boolean `locked` on placed
footprints and requires at least one `true` footprint lock. Missing means false.
Repeated `locked` members, null and nonboolean `locked` values are refused.
Format 34 works with or without setup when the other records allow it. For example,
material reports, via assignments, stack fields, assembly profile adoptions,
origin, rules, zones, silkscreen and copper retain their existing validation.
Formats 34, 35, 37, 41, 42, 43, 59–73, 75 and 79–102 accept active locks. Readers of other formats
accept an explicit `false` on an otherwise valid placement. Fresh canonical
encoding omits false. Native Save can retain an unchanged current board
document verbatim, including explicit false.

Historical format 26 requires [circular copper records](../pcb/circular-copper-records.md)
and rejects active footprint locks. Format 34 requires an active footprint lock
and rejects arcs. Format 35 requires both features. Formats 42, 43, 59–73, 75 and 79–102 allow them
to be added or removed independently.

The codecs store the flag alongside the existing placement ID, pose and pinned
definition reference. Geometry and connectivity use the same resolution paths
as for unlocked placements. Host Open and Save still apply the existing
migrations described above.

See [the layout guide](../pcb/locks.md#placed-footprint-locks) for the
placement commands that respect this flag. There is no footprint lock command or
GUI toggle yet. Diagnostic single-file encoding and the board clipboard explicitly
refuse active footprint locks rather than silently losing them.

### Assembly variants

Assembly variants are stored in `assembly_variants`: a nonempty array of variant
UUIDs written after `output_recipes`. `pcbcraft-project/69` is project/68 plus a
required `assembly_variants` array; `pcbcraft-project/70` (written while a
project pins 3D model records) carries `assembly_variants` optionally when
variants are present, and earlier project formats refuse it. A project without
variants or pinned models keeps writing project/68 with unchanged bytes,
deleting the last variant returns a project without pinned models to project/68
(or keeps project/70 without `assembly_variants` while pinned models remain),
and deleting the last pinned model returns a project with variants to
project/69. Variants belong to the project, not to a board, so a schematic-only
project can have them. Each listed variant is stored as
`variants/<variant-uuid>.json` beside `project.json`. For project/69, and for
project/70 when `assembly_variants` is present, a missing listed variant or an
unlisted variant document is refused. Other headers leave that folder alone
unless their board layout uses it.
Saving the first variant requires an available variants folder and preserves
existing files that would conflict with the new documents. The first variant
edit adopts the folder layout and sheet occurrences, as other current-format
records do.

A variant document has `format` (`pcbcraft-variant/1`), `id`, `name` and
`population`, one `{"component": "component-N", "fitted": true|false}` record per
line in component order, so changing one choice changes one line. The ID must
match the file name; names are 1 to 80 trimmed non-control characters, not `Base`,
and unique without regard to case among the project's at most 128 variants. A component absent from `population` follows its
Base do-not-populate attribute. A choice for a component that no longer exists is
kept as written. The diagnostic single-file writer refuses variants rather than
losing them. Reusable `.pcblock` blocks never carry the source project's
variants: block capture omits them and block decoding refuses a block that
lists any.

A variant with field overrides or substituted parts is written as
`pcbcraft-variant/2`; a variant with neither keeps `pcbcraft-variant/1` and its
bytes. Version 2 adds two arrays after `population`, at least one of them
nonempty, each with one record per line in component order: `overrides`, of
`{"component": "component-N", "fields": {"<field ID>": "<text>"}}` with 1 to 65
fields other than `reference` and `footprint` (`value` or a component field ID),
and `substitutions`, of `{"component": "component-N", "part": <part record>}`
where the part record is the same `{definition, package, manufacturer,
requirements}` relationship a component stores. Each substitute's pinned part,
symbol, category, footprints, manufacturer record and readable 3D model records
are stored under `library/` like a placed part's, and shared with any component
that pins the same records, so the project reopens and exports the variant
without its source library. A missing or conflicting substitute record refuses
the project. Entries for a component that no longer exists are kept as written.
Older releases refuse a `pcbcraft-variant/2` document as newer rather than
dropping its overrides and substitutions.

### Authored output recipes

Output recipes are an optional record starting with `pcbcraft-project/62`. When present,
`output_recipes` is a nonempty array of at most 32 records, and the project needs
an explicit physical board registration. The entry point stores one
`{id, content}` record per line in recipe UUID order. IDs must be unique and
non-nil. Recipes compose with the other optional project records. Board-owned
net records use the [current instance format](#board-instance-records).
Projects saved by earlier recipe writers remain readable.
`pcbcraft-project/47` (recipes, otherwise following project/36 without
requiring profiles), `/57` (recipes with an active designator lock, otherwise
following project/51) and `/60` (recipes with alternate pin functions, otherwise
following project/56 with optional locks) each require a nonempty
`output_recipes` array, and the next save writes project/68. Other earlier
project formats do not accept `output_recipes`.
The diagnostic single-file writer also refuses recipes rather than losing them.

`content` requires `board` (the registered board UUID), `name` (1–80 trimmed,
non-control characters), `units` (`mm` or `in`), `file_stem` (1–48 lowercase
ASCII letters, digits or interior hyphens; no reserved device names),
`gerber_layers` (up to 128 distinct non-nil layer UUIDs in authored order), and
`drill` (boolean). Select at least one layer or drill. `assembly_layers` (boolean,
default false) adds Gerber X3 assembly layers to the package; it is written only
when true, so recipes without it keep their bytes. `test_netlist` (boolean, default
false, written only when true) adds the
[bare-board test netlist](../manufacturing/test-netlist.md). `origin` may specify a
board-zero, outline-lower-left or bounded integer-nanometre point anchor; omitted
means use the board origin. `assembly_profile` may name a non-nil profile UUID
and positive `revision`. `placement_columns` may list 1–8 distinct placement
fields (`reference`, `value`, `footprint`, `x_mm`, `y_mm`, `rotation_deg`,
`side`, `component_id`) in authored order, each with an optional trimmed
non-control `title` of 1–64 characters and distinct written CSV headers; omitted
for the standard order and headers. `pcbcraft-project/83` requires at least one recipe with a custom layout.
`pcbcraft-project/84`–`/91` also accept custom layouts. Setting the standard layout
explicitly clears the field, just like omitting it from the recipe command. Resetting
or removing the last custom layout restores the format required by the remaining data.
A one-off export override never changes the project format.
Layer and profile references record intent, not a
resolved snapshot; changes to those records do not invalidate a native save.
Unknown members and null values inside the record are refused.

`pcbcraft-project/87` requires at least one panel recipe, `pcbcraft-project/88` also accepts
panel recipes alongside BOM-only parts, `/89` permits them alongside schematic directives, `/90` permits them alongside embedded substitute models, and `/91` permits them alongside saved print sets; earlier formats refuse them.
All five formats also accept sizing targets, class hole limits and custom placement columns on other recipes.
Removing the last panel restores the format selected by the remaining records.
An optional [bare-board `panel`](../manufacturing/fabrication-mcp.md) stores
`rows`, `columns`, signed `spacing_nm`, `min_gap_nm` (default zero), row-major `rotations`, `rails_nm`
(top, right, bottom, left), and `fiducials` and `tooling_holes` as lists of
`[x_nm, y_nm, diameter_nm]`. The last four fields default to no rotations,
zero widths and empty lists. The recipe's `board` is the only source reference;
no geometry, copied boards or spacing findings are saved.

**Recovery before saving.** If you enable Recovery snapshots and the recorder
writes a state containing a panel recipe, recovering that state requires a build
that reads `pcbcraft-project/87` (or `/88` with BOM-only parts, `/89` with schematic directives, `/90` with substitution-only embedded assets, or `/91` with saved print sets). This is separate from replaying an interrupted
folder save. Even if an older build can still open the saved project, it cannot
recover unrelated edits from that snapshot because it must decode the whole
project. A failed recovery leaves the files intact, but **Keep for later** does
not prevent cleanup by age or entry count. Recover with a compatible build or
copy the recovery files to a safe location before continuing on the older build.

`pcb.set_output_recipe` creates, replaces or removes a recipe in one Undo step.
With no recipes, a save omits the field and keeps project/68. Output Setup can
use this configuration to generate a metric Gerber and drill package, with one
Gerber X3 [assembly layer](../manufacturing/fabrication-mcp.md#generate-fabrication-files)
per populated side when `assembly_layers` is true, and `pcb.export_fabrication`
runs a saved recipe when given its UUID in the optional `recipe` parameter
through a [captured recipe run](../design/multiboard-assembly-and-outputs.md#captured-fabrication-recipe-runs).
Running a recipe does not change this format: export paths, generated files,
run records and release records are separate from the recipe.

### Print sets

Saved [print sets](../manufacturing/print-sets.md) are stored in `print_sets`, written
after `output_recipes`: a nonempty array of at most 32 `{id, content}` records, one per
line in print set UUID order. `pcbcraft-project/91` is project/90 with every board-compatible record
optional, substitution-only embedded models, schematic directives, BOM-only parts, panel recipes, sizing targets, class hole limits and `page_references` included, plus the required `print_sets` array; earlier
project formats refuse the field, so an older release reports the file as newer.
IDs must be unique and non-nil, and each page's `board` must be the registered board.
`content` follows the [print set fields](../manufacturing/print-sets.md#saving-a-print-set);
unknown members and null values inside a record are refused. Layer UUIDs record intent
and are not resolved when the project is read. With no print sets, a save omits the
field and writes the format the other records select, with unchanged bytes. The
diagnostic single-file writer and the schematic block clipboard refuse print sets
rather than losing them.

### Assembly profiles and stack fields

Project format `pcbcraft-project/36` adds a required nonempty `assembly_profiles`
catalog and supports the earlier project fields, including optional parameters,
net classes, generated net numbers and an optional part-group catalog. When groups are present, expanded or compact memberships retain their existing instance headers and representation under project format 36. The catalog has identity-sorted `heads`
(`profile`, positive content `revision`, `removed`) and `revisions`, sorted by
profile UUID and content revision. An optional `revision_watermarks` list contains identity-sorted `{profile, revision}` reservations strictly above the corresponding authored head, or for identities whose pin has been undone. Its IDs are non-nil, revisions positive, and identities unique; the existing 64-identity limit counts the union of heads and reservations. Earlier files without this field derive their issued revisions from their heads. Each pinned record has `format:
"pcbcraft-assembly-profile/1"`, non-nil `id`, and `content`. Schema and content
versions are distinct. Content includes a positive 32-bit `revision`, `name`,
`provenance` (`authored`, or `imported` with a `source` hint), optional `vendor`
metadata, required `bottom_side` (`viewed_from_top` or `viewed_from_bottom`) and
optional nonempty `corrections` sorted by `library` then `definition`. Metadata
strings are 1–64 characters without surrounding whitespace or controls. Active
latest names are unique. Each correction has a rotation (1–359, omitted at zero,
never explicit zero or null) and/or nonzero centroid (integer nanometres, each
axis within 100 mm, never null). IDs, revisions and correction identities are
unique; unknown fields are refused. Stored numeric fields use canonical JSON
integer tokens (`0`, not `-0`, for zero), without decimal points or exponents;
shared commands additionally normalize integer-valued decimal spellings before
writing canonical records.

Board format `pcbcraft-board/22` adds required nonempty `assembly_profiles`:
identity-sorted `{profile, revision}` adoption records resolving exact pinned
content. It supports optional origin, rules, zones and earlier fields. Extended
stack fields, explicit via assignments, material reports, circular copper arcs
and footprint locks require at least formats 23, 24, 25, 26 and 34, respectively.
These higher formats accept adoptions, and headers before 22 reject them.
Adoptions are optional in formats 42, 43, 59–73, 75 and 79–102.

The project retains at most 64 identities (including retired watermarks), 128
content revisions and 4096 corrections across retained revisions. An edit retires
identities without invalidating adoptions; cleanup discards only unused
superseded or retired payloads in that transaction. Watermarks prevent reuse of
cleaned revisions. Undo/Redo preserve the greatest issued revision in this project
history without retaining undone payloads or changing restored board adoptions.
Project/61 retains catalogs with issued watermarks even after the last unused
payload is released. The catalog uses the same validation rules and leaves the
membership representation, folder and occurrence metadata intact. Each saved
copy uses its own recorded lineage. Immutable revision payloads are shared
with Undo snapshots. No external file or network is needed after adoption.
See the [shared commands](../automation/board-commands.md#assembly-output-profiles) for pin/preview/adopt behaviour.

Board format `pcbcraft-board/23` adds the stack fields: copper-stratum roles, base
copper and the tolerance and basis of finished copper thickness, and the stackup's
declared finished board thickness, tolerance and minimum. It accepts a placement
origin, assembly profile adoptions, board rules and every earlier physical field, and requires at least one of
the new fields. Older headers, including 21, reject them. Formats 42, 43, 59–73, 75 and 79–102 support
these fields when present. The [current setup profile format](../pcb/board-materials.md#silkscreen-and-portable-setup-profiles)
also supports them as optional records. Historical profile versions 2, 3 and 5
retain their original validation rules.

Board format `pcbcraft-board/24` adds optional scoped `net_assignment` objects to
vias and requires at least one assignment. It accepts optional assembly profile
adoptions, extended stack fields and earlier board fields; no derived membership
is saved. Earlier headers, including assembly-profile board/22 and stack board/23,
reject via intent. Formats 42, 43, 59–73, 75 and 79–102 omit the assignment in Automatic mode.
Null and nil addresses are refused. Historical unresolved
targets remain readable. See [via net assignments](../pcb/via-net-assignments.md).

Board format `pcbcraft-board/25` adds thermal conductivity, thermal expansion,
dielectric strength and CTI reports to embedded materials. It supports every earlier
field, including stack fields, assigned via intent, assembly profiles, a placement origin and board rules, and
requires at least one such report. Older headers reject them. Formats 26, 34 and
35 can retain reports. Reports are optional in formats 42, 43, 59–73, 75 and 79–102.
Historical setup profile version 3 requires at least one report. Current
setup profiles make them optional. See [thermal and insulation reports](../pcb/board-materials.md#thermal-and-insulation-reports).

### Zone outline records

Board format `pcbcraft-board/20` adds a required nonempty `zones` array and accepts
all board/19 fields, with board rules optional. A zone board with a placement
origin uses at least format 21; assembly profiles, extended stack fields, assigned
vias, material reports, circular copper arcs and footprint locks require at least
historical formats 22, 23, 24, 25, 26 and 34, respectively. Formats 42, 43, 59–73, 75 and 79–102 preserve
all of these records when present. An absent array in board/20, an empty or
null zone array in any supported format,
or zones in a format below 20, is refused. Zones are
UUID-sorted, one authored record per line, with `id`, `layer`, `net`, `points` and
`options`; no derived fill is stored. Layer UUIDs resolve to copper on that board,
and net UUIDs resolve to its persistent registry, including retained ambiguous
and retired identities. Inspection reports their state without retargeting them.

The [zone guide](../pcb/copper-zone-outlines.md#storage-and-limits) defines the integer
geometry and settings bounds. Options require priority, thermal gap, spoke width,
connection style and minimum island area; omitted clearance inherits the board's
rules. Formats 59–73, 75 and 79–102 also require the island-removal boolean, even when false.
Formats 73, 81 and 82 require a nonzero `min_unconnected_island_area_nm2` limit.
Formats 83–102 accept it optionally.
Format 43 and earlier formats do not accept that field and load with
connection-based island removal off. Explicit stored null and unknown fields
are refused. Diagnostic single-file encoding refuses zone intent; folders,
archives and recovery use the production split codec. Deleting the last zone removes the extension without dropping the
registry's retained identities.

### Reference-only board relations

Native folder and packed saves use `pcbcraft-board/96` for a nonempty `relations`
record containing only reference dimensions. Formats 83–95 and 97–102 still take precedence
when their features are present, including slanted witnesses, readable text and hatched zones. Format 96 accepts
zone minimum widths, island area limits, multi-layer zones, matching groups,
solder mask entries and test-point marks without requiring them. It preserves the
`pad_override_format` marker when the last pad override was cleared. It refuses
driving rows, slanted witnesses and a missing or empty `relations` record.
Deleting the last dimension drops the record and restores the header selected
by the board's other features.

For compatibility with boards saved since #506, the reader accepts reference-only
records under formats 59–73, 75, 79 and 81. Format 82 already supports these
records and requires an island area limit and a zone minimum width when no row
is driving. These boards open with their dimensions intact and upgrade on the
next save.

The earlier specification allowed reference dimensions under any supported
header, but this reader refuses `relations` under headers before 59. To migrate
such a project, open a copy in a release that supports reference dimensions
but predates format 96 and save it there first. That writer selects a supported
header starting at 59. Reopen the saved copy in the new release. Do not edit the
header by hand: other fields depend on it.

A reader supporting only formats through 95 reports format 96 as saved by a
newer release. This also applies during [folder recovery](#folder-publication-and-recovery):
if a save was interrupted after the journal was published, recovery validates
the proposed project even when the visible board still has an older header.
Leave the journal intact and reopen the folder with a format-96-capable build
to finish the save. To return to an older build, use a separate pre-upgrade backup.

The separate [unsaved-work recovery store](#unsaved-work-recovery-store) uses
the same split codec. When desktop **Recovery snapshots** is enabled, opening
or editing a board whose encoded state selects format 96 can record a format-96
snapshot or edit before the first Save. Restarting in an older build refuses to
replay that entry even while the saved project and any backup remain readable.
A decode refusal leaves the entry intact. Choose **Keep for later** rather
than **Discard**: the backup does not include those unsaved edits.

Before opening another project, recover the entry with a build that reads
format 96 or copy the recovery files to a separate location. **Keep for later**
does not prevent automatic cleanup. Opening another project with recovery
enabled can delete an unlocked entry without asking if it is more than 14 days
old or falls outside the newest 16 entries.

The single-document diagnostic encoder still refuses relations. As with other
non-teardrop board edits, relation edits are refused while teardrops exist.

Board format `pcbcraft-board/80` accepts every format 75 and 79 record (zone
minimum widths, multi-layer zones, matching groups and solder mask entries each
optional) and adds driving relations: rows with `driving: true`. It is written
only when at least one relation is driving, no zone sets an
unconnected-island area limit and the board has no drawing arcs, and it requires
a driving row. A board with a driving row and an island area limit uses
`pcbcraft-board/82` (see the island area limit above), and a board with drawing
arcs keeps [format 85](#curved-board-drawings). Formats 82–95 and 97–102 accept driving
rows without requiring one. Other headers, including formats 75, 79 and 96,
refuse a driving row. Only `horizontal`
and `vertical` rows can be driving, each placement axis takes at most one live
driving row as its second pick, and the live driving rows of an axis must not
form a loop. A driving row in the lost state does not count for either rule.
Making the last driving row a reference selects format 96 unless another
feature selects formats 83–95 or 97–102. A board with a driving relation and a
[via stitch group](#via-stitch-groups) uses format 86, which accepts driving
rows without requiring one. See [Placement dimensions](../pcb/placement-dimensions.md).

Each row stores the `last_resolved` display witnesses of its two picks. An edge
pick stores a segment. Formats 86 and earlier accept only segments along a board
axis. Board format `pcbcraft-board/87` accepts every format 86 record, each
optional (via stitch groups, drawing arcs, reference intent and exact review
lineage included), and
adds segments on slanted edges: both ends differ in x and in y. It is written
only when a stored witness is slanted, in any row state, and it requires one.
[Format 88](#solder-mask-rules) and [format 89](#matching-group-path-members),
[format 90](#dimension-follow-setting), [format 91](#code-drawings), [format 92](#parallel-run-limits), [format 93](#matching-group-pair-members), [format 94](#silkscreen-text-readability), [format 95](#hatched-zones), [format 97](#waivers), [format 98](#drill-and-slot-limits), [format 99](#via-spans), [format 100](#jumper-waivers), [format 101](#outline-tied-plane-zones) and [format 102](#removal-limit) accept slanted witnesses without requiring one.
Every other header, including format 96, refuses a slanted witness.

### Test-point records

Board format `pcbcraft-board/43` introduced an optional `test_points` array
to the format 42 vocabulary. Formats 59–73, 75 and 79–102 retain it unchanged. It is written only when at least one placed
pad or via carries a test-point mark, and is never stored empty. Each record has
a `target` of the form
`{"kind":"pad","footprint":"footprint-7","pad":"1"}` or
`{"kind":"via","via":"<via-uuid>"}` and `flags` with `assembly`, `fabrication`,
or both. Each present flag is `top`, `bottom`, or `both`, relative to the board
faces. Omission means unmarked. Empty or null lists, null or empty flags,
and duplicate or unresolved targets are refused. A pad must be a land in the
pinned footprint, including lands without assigned terminals. Legacy markers are
not physical lands. Records, targets and flags are JSON objects; positional
arrays are refused. Records are written in incremental batches: pads in
placement ID and pad-label (string) order, then vias in UUID order.

Marks combine with every other current board record, including named layer
groups. Clearing the last mark drops the array without changing the current
board format. Headers earlier than 43, including 41 and 42, refuse `test_points`, and
readers that predate format 43 refuse it. The retired format 40 is unsupported.
Clipboard fragments and footprint definitions carry no test-point flags. Cut
refuses marked objects; Move retains their marks. The diagnostic single-file
encoder refuses test-point marks rather than dropping them. See
[Test-point marks](../automation/board-commands.md#test-point-marks).

### Matching groups

Boards with authored [length-matching groups](matching-groups.md) store them
in an optional `matching_groups` array, one group per line in UUID order. Each
group has an `id`, a `name`, canonical `members` of the form
`{"kind":"net","net":"<persistent net UUID>"}` or
`{"kind":"path","from":{"footprint":"footprint-N","pad":"<number>"},"to":{…}}`
or `{"kind":"pair","pair":"<differential pair UUID>"}`, an optional `reference` member and a `tolerance` of kind `absolute` or
`relative_to_reference` with a positive `length_nm`. Net members must be nets
of the board's net registry; a retired or ambiguous member keeps its UUID. Path
members keep their pad addresses even when a footprint is later removed, and
pair members keep their pair UUID even when the pair is later removed. The array is never stored empty, and removing
the last group omits it, so a board without groups keeps its exact bytes.

A board with groups uses `pcbcraft-board/71`, or `pcbcraft-board/72` when its
stackup also records a solder mask entry; its zones keep a single `layer`. A
board with groups and a multi-layer zone uses `pcbcraft-board/79` (the format 72
records plus the format 70 `layers` record), and a board with groups and a zone
minimum width uses `pcbcraft-board/75`. A zone's unconnected-island area limit
moves the board to `pcbcraft-board/73`, to `pcbcraft-board/81` with a
multi-layer zone, or to `pcbcraft-board/82` with a zone minimum width or a
driving relation. Format 71 also accepts the format 68 records, including via
protection. Earlier headers, including formats 69 and 70, refuse
`matching_groups`, and format 71 requires at least one group; formats 72, 73,
75 and 79–102 accept groups without requiring them. Builds that predate format 71
identify a grouped board as a newer board format. A board that also has a
[via stitch group](#via-stitch-groups) uses `pcbcraft-board/86`, which accepts
matching groups without requiring them.

### Reference intent

Boards with authored [reference planes](../pcb/reference-planes.md) store
board-local expectations in an optional `reference_intent` object: plane
defaults (a `plane_defaults` array naming one active registered net per copper
layer when authored), named reference profiles (a `profiles` array of
signal-layer above/below layer and net choices) and a sibling
`reviewed_lineage` array whose rows each identify one binding by its selector.
A saved binding may still name a registered net that retired after a merge;
the decoder keeps it so Board Setup can report the binding as needing review.
The object is never stored empty: clearing the last default and profile omits
it. Clearing restores the canonical bytes of the previous header — the layout
the last unchanged save produced, not any custom whitespace of a hand-formatted
document.

A board with reference intent uses `pcbcraft-board/83`, which also accepts every
record below it, including island area limits and driving relations. A board
whose reviewed lineage records an exact branch fingerprint uses
`pcbcraft-board/84`. Both require a nonempty `reference_intent` object. A board
with drawing arcs uses format 85 and can carry either kind of reference intent.
A board that also has [via stitch groups](#via-stitch-groups) saves under
`pcbcraft-board/86`, which accepts the intent, exact lineage and drawing arcs
without requiring them. A board where a dimension stores a slanted relation
witness uses `pcbcraft-board/87`, which accepts every format 86 record, via
stitch groups and drawing arcs included, each optional. The writer picks by
feature precedence: [a non-default removal limit](#removal-limit) first, then [outline ties](#outline-tied-plane-zones), then [jumper waivers](#jumper-waivers), then [via spans](#via-spans), then [drill and slot limits](#drill-and-slot-limits), then [waivers](#waivers), then a [hatched zone](#hatched-zones), then [readable text](#silkscreen-text-readability), then a
[matching-group pair member or skew limit](#matching-group-pair-members), then a
[parallel run limit](#parallel-run-limits), then the
[Keep layout setting](#dimension-follow-setting), then a
[matching-group path member](#matching-group-path-members), then a [solder mask rule](#solder-mask-rules),
then a slanted witness, then via stitch groups, then
drawing arcs, then exact lineage, then reference intent. Clearing the intent
restores the canonical bytes for the remaining features.

## Document ownership

Plated slots, assembly label settings and courtyard metadata change the pinned footprint document,
not the board placement or accepted baseline record. A pinned copy keeps its
published format in both folder and archive saves; newly exported definitions
use format 22. The placement still refers to the same library/item/revision key,
so saving a project does not advance the format of an existing pinned footprint.

| File | Format | Contents |
|---|---|---|
| `project.json` | `pcbcraft-project/68` (`/69` with assembly variants; `/70` with pinned 3D model records and optional assembly variants; `/71` with simulation source settings; `/72` with a [3D model storage](#3d-model-storage) setting; `/73` for scalar electrical names containing the reserved `${` prefix; `/74` with saved Simulation setups; `/75` with [class thermal settings](net-classes.md#class-thermal-settings); `/76` with [alternate part records](#alternate-part-records); `/78` with [page references](../schematic/page-references.md); `/79` with [review comments](../review-comments.md#storage); `/80` with [decoupling ties](../pcb/decoupling.md); `/81` with [voltage rating rules](../schematic/voltage-ratings.md); `/82` with [waived ERC findings](../schematic/erc-waivers.md); `/83` with custom placement columns; `/84` with class drill or slot limits; `/85` with [matching groups and no board](matching-groups.md#groups-before-there-is-a-board); `/86` with [current or temperature-rise targets](#authored-electrical-intent); `/87` with panel recipes; `/88` with [BOM-only part records](#bom-only-part-records); `/89` with [schematic routing directives](#schematic-routing-directives); `/90` with embedded 3D model assets retained solely by [assembly-variant substitutions](#3d-model-storage); `/91` with [saved print sets](#print-sets)) | Project UUID, name, numeric allocation watermark, board registration, ordered sheets and components, and optional authored records. Earlier project formats /5–/7, /9, /11–/17, /19–/24, /36, /39, /45, /47, /48, /51, /52, /56, /57 and /60–/63 remain readable. |
| `simulation.json` | `pcbcraft-project-simulation/1`, required with `pcbcraft-project/74` and with `/75`, `/76` and `/78`–`/91` when their `simulation_setup` is `true` | Authored analysis settings, playback speed and probe placements keyed by sheet UUID. |
| `variants/<variant-uuid>.json` | `pcbcraft-variant/1` or `/2` | One named assembly variant of the project: its fitted choices, and with `/2` its field overrides and substituted parts. See [assembly variants](#assembly-variants). |
| `comments/<comment-uuid>.json` | `pcbcraft-comment/1` (accepted only with `pcbcraft-project/79`, and with `/80`–`/91` when their `comments` is `true`) | One [review comment](../review-comments.md#storage) with its replies. `project.json` does not list them. |
| `<layout_root>/boards/<folder>/instances.json` | `pcbcraft-instances/12` | Board UUID, one circuit use and one occurrence per sheet, optional net registry and either membership representation. See [board instance records](#board-instance-records). |
| `sheets/<sheet-uuid>.json` | `pcbcraft-sheet/10` (`/11` with explicit parent pin positions, `/14` with multi-line text notes, `/15` with buses or bus entries, `/12` with a locked wire, `/16` with a locked wire and a multi-line note, `/17` with a locked wire and buses or bus entries, `/18` with drawings, `/19` with drawings and buses or bus entries, `/20` with drawings and a locked wire; `/13` is unassigned) | Sheet UUID, hierarchy, named anchors, unit placements, junctions and wires, with optional appearance, intent and page records. Versions /1–/9 remain readable. See [current sheet records](#current-sheet-records). |
| `<layout_root>/boards/<folder>/board.json` (historically `board.json`) | `pcbcraft-board/59`–`/73`, `/75`, `/79`–`/102` (`/73` with an unconnected island area limit; `/81` when it also has multilayer zones but no zone minimum width or driving dimension; `/82` when it also has a zone minimum width or a driving dimension; `/83` with reference intent; `/84` with exact reviewed lineage; `/85` whenever a board drawing has circular-arc edges; `/86` with via stitch groups; `/87` when a dimension stores a slanted edge; `/88` with a solder mask rule; `/89` with a matching-group path member; `/90` when dimensions keep the layout; `/91` with a QR code; `/92` with a parallel run limit; `/93` with a matching-group pair member or pair skew limit; `/94` with readable reference text; `/95` with a hatched zone; `/96` with reference-only dimensions unless formats 83–95 or 97–102 apply; `/97` with waived findings; `/98` with drill or slot limits or their waivers; `/99` with a blind or buried via; `/100` with a jumper waiver, including a stale one; `/101` with an outline-tied plane; `/102` with a non-default Update PCB removal limit; also reads `/1`–`/26`, `/34`, `/35`, `/37`, `/41`, `/42` and `/43`) | Footprints; version 2 adds layer/stackup setup, version 3 adds material reports and construction; version 4 supports footprint orientation; version 5 adds pinned physical footprint references and terminal mappings; version 6 stores physical silkscreen settings; version 7 separates component package assignments from placements; version 8 is the earlier local rectangle; version 9 stores layer-addressed Board Outline graphics; version 10 explicitly enables accepted update baselines; version 11 distinguishes pending desired package assignments from accepted geometry; version 12 stores copper tracks; version 13 adds through vias; version 14 adds bottom-side footprints; version 15 adds local reference offsets and printed text/appearance overrides; version 16 adds physical stroke widths on non-copper graphics; version 17 adds multi-pad and NC mappings; version 18 adds copper locks; version 19 adds board defaults; version 20 adds authored zone outlines; version 21 adds the placement origin; version 22 adds explicit assembly output profile revision adoptions; version 23 adds copper roles, base copper, copper thickness qualifiers and finished board thickness; version 24 adds explicit via net intent with optional profile and stack fields; version 25 adds thermal conductivity, thermal expansion, dielectric strength and CTI reports with optional earlier fields; version 26 adds exact circular copper tracks; version 34 adds placed-footprint lock metadata (storage only), with reports and earlier fields optional; version 35 carries arcs and active footprint locks together; version 37 adds straight-via teardrop intents and does not permit arcs; version 41 adds named copper-layer groups (written only when named groups exist) and retains earlier extensions; version 42 consolidates the vocabulary with optional records; version 43 adds optional test-point marks; version 59 adds the explicit zone island-removal policy; version 60 adds board-local footprint pad overrides; version 61 adds board-only footprints; version 62 adds filled silkscreen polygons; version 63 adds zone holes; version 64 adds copper-pour keepouts; version 65 adds standalone silkscreen text; version 66 adds local nets; version 67 adds windowed paste openings in pad overrides; version 68 adds via protection; version 69 adds the zone fill minimum width; version 70 adds copper zones on several layers; version 71 adds length-matching groups; version 72 versions solder mask stackup entries; version 73 adds a zone's unconnected-island area limit; version 75 adds zone fill minimum widths to version 79, for boards that also have multi-layer zones, length-matching groups or solder mask entries; version 79 carries multi-layer zones with length-matching groups or solder mask entries; version 80 adds driving board relations with the version 75 and 79 records optional; version 81 carries that island area limit with multi-layer zones; version 82 carries island area limits together with zone fill minimum widths or driving relations; version 83 adds reference intent (plane defaults, profiles and reviewed net lineage) carrying the whole ladder below; version 84 records exact branch fingerprints in reviewed lineage; version 85 adds circular-arc edges on non-copper board drawings; version 86 adds via stitch groups with every version 85 record optional; version 87 adds relation witnesses on slanted edges with every version 86 record optional |
| `library/symbols/<library>/<symbol>.r<revision>.json` | [Symbol versions](../libraries/symbol-schema.md), including `pcbcraft-symbol/13` for Project-only variants | One full pinned symbol copy, including its library ID |
| `library/footprints/<library>/<footprint>.r<revision>.json` | [Footprint versions](../libraries/footprint-schema.md#compatibility-and-versioning) | One pinned physical footprint definition with copper lands, finished openings, provenance, and any authored assembly orientation statement or assembly label settings |
| `library/models/<library>/<model>.r<revision>.json` | `pcbcraft-model/1` (accepted only with `project.json` format `pcbcraft-project/70`–`/76`, `/78`–`/91`) | One pinned 3D model record bound by a pinned part's package; never its geometry bytes |
| `assets/<sha256>.step` | Exact STEP bytes (for a packaged footprint body or with model storage in `project.json` format `pcbcraft-project/72`–`/76`, `/78`–`/91`; substitution-only embedded assets require `/90` or `/91`) | Embedded geometry. See [3D model storage](#3d-model-storage) |
| `library/project-items.json` | `pcbcraft-project-library/1` | Optional project-owned KiCad library revisions and linked model sizes. |
| `library/lifecycle.json` | No own `format` field; optional, and accepted with `project.json` formats `pcbcraft-project/68`–`/76` and `/78`–`/91` | Adopted publisher lifecycle assertions (full content) and project lifecycle policies; see the [lifecycle schema](../schemas/lifecycle-v1.schema.json) |

A sheet-list entry contains `id`, `name` and `file`. The file and the document's
UUID must agree. Version 6 supports 1–64 ordered sheets with non-nil,
project-unique UUIDs and names unique without case. Names are trimmed, nonblank,
control-free and at most 200 characters. Each sheet owns its symbols, junctions,
wires and connectivity; wire endpoints cannot reference another sheet. Components,
reference allocation and board placements remain shared project data. The existing
project-wide object and geometry bounds apply across all sheets.

`sheet.create`, `sheet.rename` and `sheet.delete` are revision-checked project
commands. Deletion removes the sheet’s placements and retires components that
have no placements on remaining sheets. The board removes footprints for those
components immediately if they are outside the accepted baseline. Accepted
footprints stay pending a [reviewed update](../pcb/single-board-update.md#initializing-accepted-state).
The project must retain at least one sheet. Schematic editing commands and
footprint placement take an explicit `sheet` UUID when more than one sheet exists;
unknown or ambiguous targets never fall back to another sheet. The one exception,
`schematic.connect_pins`, may omit it: it then targets the sheet holding both
symbols, and refuses terminals on different sheets. A view’s active
sheet belongs to user-local presentation state and is never saved in `project.json`.

Version 5 remains readable with exactly one sheet. Its original default name
`Schematic`, historically displayed as Main, migrates to `Main`; other names stay
intact. Formats 1–4 migrate to one Main sheet with their original sheet UUID.
Legacy snapshots retain version 6 until numeric allocation or retirement adopts
the version-7 watermark, an eligible physical edit persists version-9 board
registration with the same compatibility ID, or component metadata requires
version 11. New projects start at version 16 with no physical board, unless New PCB
explicitly requests one. Supported flat and project/14 and /15 encodings upgrade to project/16 on Save. Component metadata with explicit zero-or-one ownership
uses version 12, which retains the watermark and registry; version 11 keeps legacy
implicit ownership and rejects a `boards` record. Version 9 rejects component
metadata rather than interpreting version-12 fields. Ordinary Save adopts the
current schemas and supported folder layout. Subsequent sheet changes keep
the adopted folder layout. Legacy single-file encoding refuses
multiple or renamed sheets, hierarchical labels, child symbols, named net anchors,
component metadata, field appearance, mirrored placements, live generated
named-contact legs and adopted occurrence identities rather than discarding them.

### Adopted lifecycle assessments

Split saves write the optional `library/lifecycle.json` document only when the
project stores at least one adopted lifecycle assessment. It is an optional
record under the project's current header and adds no format number,
so adopting an assessment does not change `project.json` and ordinary edits keep
desktop byte reuse. Removing the last adopted assessment (for example by undoing
the first adoption) omits `library/lifecycle.json` and restores the exact prior
documents.

A lifecycle document is accepted with `pcbcraft-project/68`–`/76`, `/78`–`/91`;
every earlier project header refuses it, and an empty document (no assessment or policy) is
refused. Older builds do not know the document and refuse it as an unexpected
project document rather than discarding it. Alternate pin functions, designator
locks and the other optional project records combine with it under their
existing validation rules, and its presence does not change where instance
records are stored.

The [lifecycle schema](../schemas/lifecycle-v1.schema.json) defines the required
`assertions` and `policies` arrays (never null). Assertions contain the complete
immutable publisher revision, keyed by exact definition address, so no source is
required to reopen. Each policy maps state IDs for one exact scheme revision to
a project disposition. There is at most one assertion per target revision and
one policy per pinned scheme revision. An absent mapping is unknown. The
document is bounded to 128 assertions, 32 policies and 4 MiB. It is written in
stable target and scheme address order. Unknown fields, inconsistent ownership
and duplicate keys are refused. Legacy single-document export refuses projects
with adopted assessments rather than silently discarding them.

See [native library lifecycle metadata](../libraries/native-library-sources.md#lifecycle-assertions)
for the publisher record and shared commands. Neither a source refresh nor an
assessment adoption changes the pinned definition bytes or placements.

### Component fields and text appearance

Project/11 and Project/12 add an optional non-null `metadata` object to each component and
requires the numeric allocation watermark. A metadata edit upgrades a legacy
project with a watermark covering its retained IDs; Undo may retain that
allocation metadata while removing the component extension. Project/7 remains
the allocation-only vocabulary and rejects component metadata. The new object
contains `fields`, keyed by stable standard IDs (`datasheet`, `description`,
`manufacturer`, `manufacturer_part_number`) or non-nil UUIDs for custom fields,
and `attributes`. Each field has a display `name` and `value`; names are unique
without case, nonblank and at most 64 characters, and values are single-line
text of at most 2048 characters. Up to 64 optional fields are allowed. Attributes
are booleans `do_not_populate`, `exclude_from_bom`, `exclude_from_board`,
`exclude_from_simulation` and `exclude_from_position_files`. All default false.
A component excluded from the board cannot receive a new placed footprint. An
existing placement may remain under an accepted baseline pending reviewed removal;
legacy boards without a baseline refuse that exclusion. Package
assignment can remain pinned for later inclusion. The Gerber X3 assembly-layer
writer omits placements whose current part instance is marked `do_not_populate`;
it does not change bare-board fabrication. The remaining flags retain authored
intent for their respective future output/simulation consumers.

### Board instance records

A registered board's `instances.json` is written at `pcbcraft-instances/12` with
`project.json` at project/68. Its `board` UUID must match the registration.
The instance document requires one `circuit_uses` entry and a
`sheet_occurrences` entry for each sheet. It may carry `net_registry`,
including class bindings, generated numbers, differential pairs, wire appearance
or authored electrical intent, and either
`part_group_memberships` or `compact_part_group_memberships`. Absent records
are omitted. Compact memberships use the same bounds and UUID checks as the
historical compact format. Schematic-only projects keep the same records under
`project.json.schematic_instances`.

The reader retains the format checks for instances/1–5 and /7–/10. The first
Save or Download rewrites older documents at the registered path. Later
unchanged saves preserve their bytes. The writer keeps instances/12 when optional
records are cleared or when expanded memberships exceed the byte bounds and the
encoder retries with compact records.

### Current sheet records

The native writer retains the sheet UUID and registered path. It writes sheet/10
for ordinary sheets, sheet/11 for sheets with explicit parent pin positions and
the formats in the table below. The writer picks the oldest format that
expresses the sheet's content, so a sheet keeps its header and exact bytes until
it gains a feature that header cannot carry, and returns to them when that
feature is removed. A combined format requires every feature in its name, and
each format refuses the features it doesn't carry, so every sheet has one
canonical header and builds that know only the older formats refuse it by its
version instead of an unreadable record. Every format from sheet/11 on may also
carry parent pin positions and optional [text notes](#sheet-text-records).

| Sheet content | Format | Also allows |
|---|---|---|
| None of the features below | sheet/10 | |
| Explicit parent pin positions | sheet/11 | |
| [Locked wire](../schematic/wire-cleanup.md#locked-wires) | sheet/12 | |
| [Multi-line text note](#sheet-text-records) | sheet/14 | |
| [Bus or bus entry](#sheet-bus-records) | sheet/15 | multi-line notes |
| Locked wire and multi-line note | sheet/16 | |
| Locked wire and bus or bus entry | sheet/17 | multi-line notes |
| [Drawing](#sheet-drawing-records) | sheet/18 | multi-line notes |
| Drawing and bus or bus entry | sheet/19 | multi-line notes |
| Drawing and locked wire | sheet/20 | buses, bus entries and multi-line notes |

Sheet/13 is unassigned. It was reserved for drawings, but no release writes it,
and the reader refuses it by name. Drawings use sheet/18–sheet/20 instead, above
sheet/17, so releases that read up to sheet/17 report a sheet with drawings as
saved by a newer PCBCraft rather than as a malformed file.

Every sheet has `net_labels`, `labels`, `subsheets`,
`symbols`, `junctions` and `wires` arrays, including empty arrays when
appropriate. Optional fields include symbol field layout and mirroring,
net-name appearance, generated contact legs, no-connect wire ends, paper and
sheet parameters. The reader applies the same record, ownership and geometry
checks as in the earlier formats. Present generated-leg and wire-end lists must
be nonempty. Parameters require a page. Paper may be absent from snapshots
saved without the opening migration.

A global label record may carry an optional non-null `shape` after `style`:
`input`, `output`, `bidirectional`, `tri_state` or `passive`. It is written only
when set, so labels without a shape keep their exact bytes, and it does not
change which sheet format the writer selects. It is valid in sheet formats
/3–/11. The reader refuses null, other spellings and a shape on a local or bus
label. Builds without shape support refuse the record as an unknown field. See
[global label shapes](../schematic/net-labels.md#global-label-shapes).

A [bus label](../schematic/net-labels.md#buses) is an optional `"style": "bus"`
record in the existing `net_labels` array. This record is valid in sheet formats
/3–/11, which have that array. Adding or removing it does not change which sheet
format the writer selects. Builds without bus-label support refuse
the record rather than reading it as a different label style.

A [locked wire](../schematic/wire-cleanup.md#locked-wires) adds `"locked": true`
as the last member of its record in the `wires` array. The writer omits the field
for unlocked wires, so a sheet without locks keeps its exact bytes and locking or
unlocking one wire changes only that wire's line, apart from the format. The
writer picks the oldest format that expresses the sheet. A sheet with a locked
wire and a [drawing](#sheet-drawing-records) is written as sheet/20, whatever
else it holds. Otherwise, a sheet with at least
one locked wire and no multi-line note is written as sheet/12, which is
sheet/11's vocabulary (optional explicit parent pin positions) plus wire locks.
A sheet with a locked wire and a multi-line note is written as sheet/16, which is
sheet/14's vocabulary plus wire locks. A sheet with a locked wire and a bus or
bus entry is written as sheet/17, which is sheet/15's vocabulary plus wire locks,
whether or not a note holds a line break. Unlocking the last wire writes the
format and bytes the sheet has when saved without locks (sheet/15 while it has a
bus or entry, sheet/14 while a note holds a line break, otherwise sheet/11 or
sheet/10); removing the last line break from a sheet with a locked wire and no
bus record writes sheet/12, and deleting the last bus record from a locked sheet
writes sheet/12 or sheet/16; unlocking the last wire on a sheet/20 sheet writes
sheet/19 or sheet/18. The reader accepts the field only in sheet/12,
sheet/16, sheet/17 and sheet/20, refuses an explicit `"locked": false` in any format and
refuses any of them without a locked wire. Sheet/12 refuses a multi-line note,
sheet/14, sheet/15, sheet/18 and sheet/19 refuse a locked wire, sheet/12 and
sheet/16 refuse bus records, sheet/12, sheet/16 and sheet/17 refuse drawings,
sheet/16 requires both a lock and a line break, sheet/17 requires both a lock
and a bus or entry and sheet/20 requires both a lock and a drawing, so each sheet has one canonical header and builds
that know only the single-feature formats refuse the combination by its format
instead of an unreadable record.
The diagnostic legacy single-file encoding refuses a locked wire.

The first desktop Save or browser Download rewrites older sheets at the same
paths even when their records are unchanged. Later unchanged saves preserve
the exact bytes. Edits, Undo and Redo retain the header while the presence of
explicit parent pin positions stays the same. Deleting the last explicit pin
position writes sheet/10 on the next save, and undoing that deletion restores
sheet/11 on the next save. Notes work the same way: deleting a sheet's last note
writes sheet/10 or sheet/11 again with the bytes it had before the note, and a
sheet whose last line break is removed writes its earlier format again.

#### Historical appearance and generated legs

Sheet/4 retains sheet/3's required `net_labels`, `labels` and `subsheets` arrays,
even when empty. Each placement may add non-null `field_layout`, keyed by
`reference`, `value` or an existing optional field ID. A layout stores `offset`
(null for automatic placement, otherwise integer `x_nm`/`y_nm` in unrotated
symbol space), `visible`, `show_name`, `rotation` (0/90/180/270), `align`
(`start`/`middle`/`end`) and `height_nm` (0.1–10 mm). Offsets are bounded by
the schematic center range. Manual offsets turn with the symbol; explicit text
orientation is independent. Unspecified reference/value layouts retain legacy
automatic rendering, and optional fields start hidden. Absent metadata/layout
stays omitted. Earlier project and sheet headers reject fields introduced in
project/11 or /12 and sheet/4. Reference/value content
edits stay in `project.json`; label placement edits stay in the owning sheet.

Sheet/5 extends sheet/4 with optional non-null `text` on each named anchor. It uses
the same field-layout vocabulary and bounds. Offsets are relative to the electrical
anchor in its unrotated space; the text angle is explicit and its height scales
with zoom. Missing `text` uses the automatic layout. Appearance edits leave
contacts and net names unchanged.

Sheet/6 extends sheet/5 with an optional non-null boolean `mirrored` on a unit
placement. A mirrored unit reflects left-to-right about its center before the
stored quarter-turn rotation, so pin positions and drawing transform agree.
`mirrored` is emitted only when true. Field layouts keep their authored local
offsets, which are reflected and turned with the drawing. Explicit text
orientation stays as authored and is not changed by turns or mirroring.
Older readers reject sheet/6 rather than silently dropping the reflection. The diagnostic legacy single-file encoding refuses mirrored
placements because its placement vocabulary has no mirror field.

Sheet/7 extends sheet/6 with a required, non-empty `generated_legs` array on a
sheet that retains live provenance. Each record stores the generated wire's
project-unique `wire` ID, its `end` and `other` endpoints in drawing order, and
its exact `bends` array. The record lets a later mirror remove only the
connecting leg it created and preserve authored routes after a folder or archive
reopen. A record is emitted only while its endpoints and bends still exactly
match that wire; after any route edit the wire becomes authored again and the
record is dropped. When there are no live records, the writer omits the array.
Historical sheet/7 requires at least one live record. The
diagnostic legacy single-file encoding refuses live generated legs because its
wire vocabulary has no provenance field.

### Alternate pin function records

`pcbcraft-project/48` extends the modern folder or packed project entry point.
A part instance with explicit selections stores a nonempty `pin_functions` list
in `project.json`, ordered by terminal number. Each `{ "terminal": "1", "function": "ADC_IN" }`
selects an exact name from that terminal's pinned [symbol definition](../libraries/symbol-schema.md#alternate-pin-functions).
All appearances of the same part terminal share the selection. Omission uses the
primary function. Empty, null, duplicate or unresolved records are refused; at
most 4,096 selections may be stored per project.

Projects can pin version-5 or later symbols, including version-12 symbols with
swap groups, with or without an explicit selection.
Project/62 composes with part-group memberships and assembly
profiles without changing board, sheet, or instance document headers. Placing a
version-5 or later symbol adopts missing storage metadata in the same edit; no
separate migration command is needed and existing pinned symbols are not rewritten.
Changing a pin function requires that the project already have current storage.
Pin function Preview and Apply both reject a changed selection that would exceed
the native document size limits. A rejected edit does not
advance the revision or add an undo step. Single-document diagnostic export
refuses choices rather than omitting them.

`pcbcraft-project/56` stores the same records when a project also has an active
[designator lock](#designator-locks): it accepts both `pin_functions` and
`designator_locked: true` under the rules of project/48 and project/51.
Project/61 and /62 accept either field independently, subject to the same validation.
Readable project/60 stores pin functions with or without a lock, alongside output
recipes; project/47 and /57 refuse pin functions.

### Design rule records

`pcbcraft-project/68` and its supported extensions (including `/69` for assembly
variants) may carry an optional `design_rules` record in `project.json`, after
the net-class catalog, with at least one rule. Its format is
`pcbcraft-design-rules/2` when a rule scope has a `nets` term, and
`pcbcraft-design-rules/1` otherwise; decoding refuses a label that does not
match the content. It adds no project format
number. Each rule stores its UUID, revision, name, kind, scope,
integer-nanometre value, priority and live/full enabling, one rule per line in
ascending UUID order. Decoding refuses unknown fields, repeated or unsorted
identities, out-of-range values, and scopes that name boards, classes or persistent nets missing
from the project. Earlier project headers refuse the record, and builds that do
not know it refuse it as an unknown field. A project without rules writes no
record, so its bytes do not change. The legacy single-document encoder refuses
to discard rules. See [design rules](../pcb/design-rules.md), including how to
[make a copy](../pcb/design-rules.md#opening-a-project-in-a-build-that-reads-only-1)
that a build reading only `/1` can open.

### Schematic routing directives

A project with schematic routing directives writes `pcbcraft-project/89` with a
required nonempty `schematic_directives` array in `project.json`. Every record
of `pcbcraft-project/88` is optional in `/89` (including BOM-only parts, panel recipes, sizing targets,
schematic `matching_groups`, class hole limits, `"comments": true` and
`"simulation_setup": true`). Earlier project formats refuse
`schematic_directives`, and readers supporting up to `/86`, `/87` or `/88` refuse a `/89` project as saved
by a newer version rather than reporting an unknown field. Clearing the last
directive omits `schematic_directives` and restores the format needed by
the remaining records, so projects without directives keep their bytes.
`pcbcraft-project/90` and `/91` accept the array optionally alongside
[substitution-only embedded models](#3d-model-storage) or [saved print sets](#print-sets). Store up
to 1024 declarations in ascending, unique, non-nil `id` UUID order. Each object
has `id`, `net` (a persistent net UUID in this project's registry), and
`entries` (1–16 objects):

- `kind: "rule"`: `property`, integer `value_nm` in the design rule property's
  range, and `priority` (unsigned 32-bit). One per property.
- `kind: "class"`: `class`, an existing net-class UUID. One per class.
- `kind: "pair"`: `negative`, a distinct net UUID, `name` (1–200 trimmed
  characters without controls), and positive integer `gap_nm` up to the
  clearance limit. The directive's net is positive. At most one pair.
- `kind: "reference"`: `net`, a required reference net UUID distinct from
  either signal member. At most one reference.

Use `schematic.set_directives` through `engine.execute` with the inspected
`project` UUID, `expected_revision` and complete `directives` array (empty
clears it). This project-wide command calls `Session::set_schematic_directives`
in one undo step. Read `project.schematic_directives` and
`project.directives_needing_review` after editing. Ambiguous or retired targets
need review. A split or merge of the subject, negative or reference sets the
optional `topology_changed` flag even if the UUID survives. Preserve it on
unrelated edits; after checking the branches, re-submit the reviewed declaration
with the flag false or omitted. Never substitute a matching name or a successor.

A request can precede assignment. Existing registry pairs and class bindings
remain authoritative: inspection also flags an overlapping pair with different
members, polarity or name, a pair awaiting review, or a nonempty assignment
missing a requested class. Correct the request or the registry to reconcile it.
A class must be removed from declarations before deleting it. These are
unverified requests, not applied board rules, memberships, differential pairs
or evidence of a filled plane. Selection copies do not carry them.

### Intentional no-connect records

Project/19 extends the existing occurrence and optional net-registry homes with
sparse `no_connects` on affected component records and allows wire-end intent
on sheet/8. It adds no document paths.
Each nonempty list is ordered by exact terminal token and captures that pin's
`electrical_type` when authored. There are at most 1,024 records per part (128 in earlier releases) and
4,096 combined pin/wire-end records per project; absent intent is omitted.
Older project headers reject this field, as do unsupported diagnostic single-file encodings.

The marker owns no coordinates or net membership. Every live unit appearance of
the addressed part terminal resolves its current mark position. Missing or
type-changed targets remain addressed unresolved intent and can be removed;
they do not silently acquire another pin. Explicit null, empty lists, duplicate
or malformed terminal tokens and unknown fields are rejected. Folder/archive
round trips use the same codec. Projects without markers omit the records.
Package `unconnected_pads` records carry separate physical intent.

Sheet/8 requires a nonempty `no_connect_ends` array of junction IDs, written in
ascending order, and otherwise retains sheet/6 fields plus optional nonempty
generated-leg records from sheet/7. Each ID must be a live junction on that exact
sheet; duplicate, unknown, foreign-sheet and out-of-range IDs are rejected.
The endpoint owns the mark position, so moving it requires no separate marker
coordinate. Earlier sheet headers reject the field. Historical project/19
requires at least one pin or wire-end marker across the project. Current saves
omit the field when removing the last marker.

See the [no-connect contract](../schematic/no-connect-markers.md) for commands and checks.

### Sheet paper records

Sheet/9 introduced a required `page` record. Current sheet/10 saves place it
after `id` when the sheet has paper:

```json
"page": {"paper":"a4","orientation":"landscape","at_nm":[-148590000,-105410000]}
```

`paper` is `a4`, `a3`, `a2`, `a1` or `a0`; `orientation` is `landscape` or
`portrait`; `at_nm` is the paper's top-left corner in sheet nanometres (Y points
down). The whole paper must lie inside the ±1 m schematic range. An optional
`template` names the sheet's frame:

```json
"page": {"paper":"a4","orientation":"landscape","at_nm":[-148590000,-105410000],"template":{"library":"basic-frames","name":"default","revision":1}}
```

New sheets and sheets given paper on open store the Default frame,
`basic-frames/default` revision 1. Without `template` the sheet has a plain border
5 mm inside the paper. A template revision never changes once released, so a
sheet keeps its frame across app updates. Only the app's bundled templates exist
so far; a sheet naming any other template is refused rather than opened without
its frame. Templates have no files in the project folder yet.
Unknown fields, null (for `page` or `template`) and other sizes are rejected, and
sheet formats before /9 reject `page`. Sheet/9 and /10 both support optional
`generated_legs` and `no_connect_ends` arrays under the sheet/7 and sheet/8 rules.
Changing one sheet's paper changes only that sheet's document. The diagnostic
single-file encoding refuses paper.

`sheet.set_page` takes `sheet`, `paper`, `orientation` and an optional `at`
point. Without `at` the paper's top-left corner stays where it is, and the frame
is kept. `sheet.set_template` takes `sheet` and a `template` address or `null`.
Each is one revision-checked project undo step, and setting the current value
changes nothing. Inspection reports each sheet's `page` in the same shape.

### Designator locks

Project/51 stores optional `designator_locked: true` on each locked part-instance
record in the existing `components` array. The missing field means false;
explicit false, null, other types and unknown fields are refused. Project/51
requires at least one true flag, and earlier headers reject lock fields;
project/56 applies the same rule alongside alternate pin functions. Readable
project/57 also requires a lock, and project/60 accepts one optionally. Older
readers reject project/51 rather than silently dropping intent. The diagnostic
single-file codec refuses locks; folder and `.pc` codecs retain them.

Locks belong to the existing part-instance identity, not a unit placement or
library definition. A lock-only edit in an already-adopted project leaves geometry,
terminal identities, package mappings, logical board ownership and sheet formats
unchanged. First adoption can change storage paths and add occurrence metadata;
that storage layout change does not transfer logical board ownership. The shared
field command can also carry other edits, whose geometry, appearance and board-state
effects are separate from the lock flag. Project/51 retains the optional
project parameters, net-class catalog, assignments, net registry, no-connect
intent, part groups and assembly profiles under their existing validation rules.
Projects with differential pairs keep those records when a lock is added.
Current board-owned records use [instances/12](#board-instance-records).
Schematic-only projects keep the same embedded registry home.

Setting the first lock adopts storage, allocation-watermark and sheet-occurrence
metadata in that same undoable transaction if the older project lacks them.
Opening, inspection and an unchanged edit never create a lock. Unlocking the
last part omits the last lock flag while keeping project/68. Undo restores the
prior authored content. If no intervening Save has adopted storage metadata,
Undo also removes layout and occurrence metadata added by the lock edit, and
restores the exact prior documents for an already-watermarked project. Undo
retains an adopted numeric allocation watermark under the existing monotonic
identity policy. If Save adopts a folder layout or occurrence metadata into
history, Undo clears the lock but keeps that saved metadata. Lock inspection
always reports a boolean, including false. See [Properties and shared commands](../quickstart.md#designator-locks).

Ordinary Apply validates the model but does not encode the entire native project.
Adding a lock can push an otherwise valid document over the 18 MiB per-document
or 48 MiB document-set limit. Preview performs both encodes after ordinary command
validation and refuses if either does not fit, without changing the live project.
A successful Apply is therefore not a promise that Save will fit: a refused Save
reports the encoding error, leaves the authored session dirty and does not publish
the new document set. Undo the edit or reduce the document before trying Save again.

### Alternate part records

Project/76 stores a component's ranked alternate manufacturer parts as an optional
`alternates` list on its record in the `components` array:

```json
"alternates": [{"manufacturer":"Vishay","mpn":"CRCW040210K0FKED","note":"same size"},{"manufacturer":"Panasonic","mpn":"ERJ-2RKF1002X"}]
```

The list keeps the authored order, the order of preference after the first choice
in the Manufacturer and MPN fields. It holds 1 to 16 entries. `manufacturer` and
`mpn` are required and `note` is optional; each is nonblank single-line text of at
most 2048 characters without surrounding spaces, and no manufacturer and part
number pair repeats (compared without case). A component without alternates omits
the field; an empty list, null, an empty note and unknown fields are refused.

Project/76 accepts every project/75 record, class thermal settings and the
`simulation_setup` field included, each optional, and requires at least one
component with alternates. The writer uses it only while a component has them, so
other projects keep their header and bytes, and clearing the last list returns to
the earlier header. Earlier headers refuse the field, and earlier releases report
the file as saved by a newer PCBCraft. The diagnostic single-file encoding refuses
alternates. See [alternate parts](../automation/part-commands.md#alternate-parts)
for the command.

### BOM-only part records

Project/88 stores a component's attached hardware as an optional `bom_parts` list
on its record in the `components` array:

```json
"bom_parts": [{"value":"M3 screw","quantity":4,"manufacturer":"McMaster-Carr","mpn":"91292A113","fields":{"Cost":"$0.05"}}]
```

The list holds 1 to 32 entries in authored order. `value` and `quantity` (an integer
from 1 to 10,000) are required; `manufacturer`, `mpn`, `datasheet`, `description`
and `fields` are optional. Each text field is nonblank single-line text of at most
2048 characters without surrounding spaces. `fields` holds up to 64 custom fields
with unique, non-reserved names (`reference`, `value` and `footprint` are reserved)
of 1 to 64 trimmed single-line characters and single-line values of at most 2048
characters. No identical BOM-only part repeats on the same component. A component
without BOM-only parts omits `bom_parts`; an empty list, null, blank optional text
and unknown fields are refused.

Project/88 accepts every project/87 record, including sizing targets and panel
recipes, each optional, and requires at least one component with `bom_parts` (and
`pcbcraft-project/89`, `/90` and `/91` also accept `bom_parts` optionally alongside schematic
routing directives, substitution-only embedded models and saved print sets). The
writer selects `pcbcraft-project/88` only while a component carries BOM-only parts
and none of schematic routing directives, substitution-only embedded models or saved print sets are present,
so other projects keep their header and bytes, and clearing the last attachment
returns to the header required by the remaining records (such as `/87` for panel
recipes or `/86` for sizing targets). Earlier headers refuse `bom_parts`, and builds
supporting only `/87` or earlier report a `/88` project as saved by a newer release.
If a `/88` folder save is interrupted after journal publication, leave the journal
intact and reopen with a `/88`-capable build to finish it; a `/87` build cannot
complete a pending `/88` save even when the visible `project.json` still has an
older header. The diagnostic single-file encoding refuses BOM-only parts.

**Recovery before saving.** The separate
[unsaved-work recovery store](#unsaved-work-recovery-store) uses the same split
codec. When desktop **Recovery snapshots** is enabled, attaching a BOM-only part can
record a `pcbcraft-project/88` snapshot or journal state before the first Save,
without changing the saved project or its header. After a crash and a return to a
`/87` or earlier build, that build may still open the last saved project yet be
unable to recover any unsaved edits from that recovery entry—including unrelated
earlier edits—because recovery replays the entry and decodes the resulting project
as a whole instead of returning a partial prefix. Opening or downgrading the saved
project does not convert the separate recovery entry. A failed recovery leaves the
entry intact; choose **Keep for later** rather than **Discard**, and recover the
entry in a `/88`-capable build (then **Save As**) or close PCBcraft and copy its
`.pc`, `.journal` and `.lock` files outside the recovery folder before continuing on
the older build. **Keep for later** does not protect an unlocked entry from
automatic cleanup (more than 14 days old or outside the newest 16 entries on desktop
when another recorder starts). See
[BOM-only parts](../editor-guide.md#bom-only-parts) and
[`part.set_fields`](../automation/part-commands.md).

### Parameter records

Parameters are named text values that texts show as `@project.Name`,
`@sheet.Name` or `@instance.Name`; see
[sheet frames and parameters](../design/sheet-frames-and-parameters.md#parameters). Only
values that differ from the defaults are stored, so a project that sets none
keeps its earlier bytes.

Sheet/9 and /10 documents may carry a nonempty `parameters` object directly after
`page`. The current project entry point accepts an optional nonempty
`parameters` object alongside other authored records. The writer places it
directly before `sheets`:

```json
"parameters": {
  "Company": "Tangency Labs",
  "Revision": "B"
},
```

Each object holds at most 256 entries sorted by name, one per line, so changing
one value changes one line. A name is an ASCII letter followed by up to 63
letters, digits or `_`; a value is a string of at most 1000 bytes and may hold
references. Editing ignores case, so a name that differs from another stored
name, or from a standard name of its list (`Revision`, `Date`, `Company`,
`DrawnBy` for the project; those and `Title` for a sheet), only in case is
rejected. Empty objects, null and other value types are rejected. Sheet parameter
objects require paper. Project parameter objects are supported in project/22,
/23, /24, /36, /39, /45, /47, /48, /51, /56, /57 and /60–/62. Project/22 is a superset
of project/21 whose net-class catalog, class assignments, net registry and
no-connect intent are optional, each with its existing rules. Project/23 requires
generated net numbers and permits those same optional fields, including project
parameters. Project/24 adds the part-group catalog and keeps every record
of project/23 optional, generated net numbers included. Project/39 keeps those
same rules with compact part-group memberships. Project/36 permits the same optional records with either membership representation, alongside its required assembly profile catalog. Project/45 permits the same
records and an optional profile catalog alongside its required differential
pairs. Project/51 requires a designator lock and permits the same records with or
without pairs. All these formats require adopted storage and occurrence metadata;
setting the first project value adopts them in the same undo step.
Removing the last project value omits the parameters object. The diagnostic
single-file encoding refuses parameters.

### Part-group records

Both project/24 and project/39 require a nonempty `part_groups` catalog
(`pcbcraft-part-groups/1`) directly after any `net_classes` record. Project/36,
/45, /47, /48, /51, /56, /57 and /60–/62 also accept the catalog, with either membership
representation.
Both membership representations compose with pairs in the
[current instance format](#board-instance-records).
Project/24, the expanded representation, is a superset of project/23: generated net numbers, net classes and
their assignments, project parameters and no-connect intent are optional, each
with its existing rules, and it requires adopted storage and occurrence metadata.
Under project/24, explicit memberships are stored as `part_group_memberships`,
after the sheet occurrences and any net registry in the instance home:
`schematic_instances` without a board, or the board's `instances.json`, which
selects `pcbcraft-instances/5` exactly when expanded memberships exist. Records are
`{"part_instance":N,"group":UUID}`, sorted by part instance and group, unique and one per
line. Empty lists, null, dangling records and these records under older headers
are rejected. `N` is the part instance's number, as in `components` and
`component-N`; see [part groups](part-groups.md).

Compact memberships replace that list with `compact_part_group_memberships`.
Current board-owned records use instances/12 for either representation.
Historical instances/7 carries compact memberships without pairs. Instances/8
allows either representation and requires pairs.
Schematic-only memberships remain embedded in the entry point. The compact
record contains a sorted UUID `groups` dictionary
and sorted `part_instances` rows (`part_instance` plus sorted numeric `groups`
references into that dictionary). UUIDs remain the identity authority. The
reader refuses duplicate, unused, nil or foreign dictionary UUIDs, duplicate or
unordered rows/references, out-of-range or noninteger indices, empty payloads,
excess expansion and simultaneous expanded/compact fields. Encoding falls back
once to compact storage on a byte-limit overflow; the limits do not increase,
and Save adds no precondition. Legacy files that fit retain their expanded
representation; compact files retain their encoding choice after reopening.
Unchanged saves preserve canonical encoder bytes in either representation;
accepted noncanonical input may normalize. Both homes support all 4,096 part
instances in all 256 groups.

### Named net records


Sheet/3 extends sheet/2 with a required, non-null `net_labels` array, one record
per line in stable object-ID order. Each record contains a project-unique `id`,
case-sensitive `name`, `style` (`local` or `global`), `at`
point in integer nanometers and `rotation` (0, 90, 180 or 270 counterclockwise).
Names contain 1–200 characters without surrounding whitespace or controls; each
sheet permits at most 256 text labels. Power symbols are ordinary components and
unit placements with pinned native definitions and terminal endpoints. The
former `power`, `power_bar` and `ground` annotation styles are no longer accepted;
the decoder rejects them without migrating or silently omitting records.

An explicit wire endpoint `{"net_label":<id>}` refers only to an anchor owned by
that sheet. A named anchor also contacts exact coincident pins and points on
wire segments; it is an authored connection marker, so placing one at a crossing
joins the contacted routes. Other crossings and coincident distinct endpoints
retain their existing behavior. Names join within a sheet, including its
hierarchical interfaces; global labels and definition-declared power terminals
additionally join matching global names across sheets. Derived net names and graphs are never persisted as
a second set of electrical identities. All aliases remain in inspection, with
global names preferred for display and lexical ordering within each scope.

Sheets with named anchors use version 3; sheets without them retain version 1
or 2 as appropriate. Earlier versions reject named-label fields, and the legacy
single-file writer refuses named anchors rather than losing them. Named-anchor
records do not themselves change the entry-point registry; the independent
single-board ownership slice adds the zero-or-one `boards` list in project/9
and project/12. Moving/renaming a label
changes only its record; an unchanged save retains all document bytes. Folder
and packed-project validation rejects foreign endpoints, ID collisions, missing
or null arrays, unknown fields/types and invalid text or geometry before adoption.

### Net wire appearance

An optional `appearance` object on a logical net registry record overrides the
drawing color and nominal stroke width of that net's schematic wires. `color` is an
RGB triple of integers from 0 to 255. `width_cp` is an integer from 50 to 800
hundredths of a point at 100% drawing zoom. The renderer scales the width with
zoom, with a minimum visible stroke when zoomed out. The object must specify at least one channel. Missing
channels use the theme default. The default width is 96 hundredths of a point
(0.96 pt), matching a standard 120 µm pin lead at the nominal drawing scale.

Schematic-only projects store the registry in `project.json`. Registered boards
store it in `instances.json`. The current project/68 and instances/12 envelopes
support appearance. So do the previous production envelopes project/63 and
instances/10 and the preview project/52 and instances/9. Production project/61
and /62 reject appearance records. Resetting an override omits the
field on the next save while retaining the current versions and the net identity.

### Sheet text records

Text notes are an optional `texts` array, after the other records of a sheet/10
to sheet/20 document (sheet/13 is unassigned) and before any [drawings](#sheet-drawing-records) and
[bus records](#sheet-bus-records). It is written only when the sheet has at least one note, so
sheets without notes keep their exact bytes. Adding or deleting single-line notes
keeps the sheet's format; a note containing a line break selects sheet/14, or
sheet/16 while the sheet has a [locked wire](#current-sheet-records), and every
format that carries drawings or bus records carries it too (sheet/15 and
sheet/17–sheet/20). The format follows the current content: once
no note holds a line break, a sheet with drawings or bus records keeps its
format, a locked sheet without them is written as sheet/12, and other sheets as
sheet/11 if they keep a parent-pin position and as sheet/10 otherwise. Each record has `id` (a project object ID,
unique among the sheet's objects), `text` (lines separated by `\n`, which JSON
writes as the two characters `\n`, so a note stays on one line of the file), `at`
(`x_nm`, `y_nm`), `rotation`
(0, 90, 180 or 270, counterclockwise), `height_nm` and `align` (`start`,
`middle` or `end`), with no other fields, written in ID order.

The reader refuses a `texts` array in an older sheet format, a line break in a
format other than sheet/14–sheet/20, sheet/14 or sheet/16 without one, an empty array,
unknown fields, duplicate IDs, more than 256 notes, blank text, a blank first or
last line, control characters other than `\n` (including `\r`), more than 2048
characters, 64 lines or 128 characters in a line, a height outside 0.1–10 mm,
other rotations and lettering outside the schematic area. Multi-line notes use
the same record; a sheet is written as sheet/14 (or one of the combined formats in the [sheet format table](#current-sheet-records)) only while one of its notes holds
a line break, so sheets with single-line notes keep their format and exact bytes,
and releases that predate multi-line notes refuse such a sheet by its version. Notes have no electrical meaning and do
not take part in connectivity, netlists or board updates. Builds that predate
text notes refuse a sheet with a `texts` array as an unknown field. See [text notes](../schematic/sheet-text.md).

### Sheet drawing records

Standalone lines and rectangles are a `graphics` array of a sheet/18, sheet/19
or sheet/20 document, after any `texts` and before any [bus records](#sheet-bus-records).
Sheet/18 is sheet/14's vocabulary (sheet/11 plus multi-line text notes, both
optional) plus drawings; sheet/19 is sheet/15's vocabulary plus drawings, for a
sheet that has both a drawing and a bus or bus entry; sheet/20 carries every
optional sheet record (multi-line notes, buses and bus entries) plus drawings
and wire locks, for a sheet that has both a drawing and a
[locked wire](#current-sheet-records). A sheet is written as sheet/20 whenever it
has a drawing and a locked wire, as sheet/19 when it has a drawing and a bus or
entry and no locked wire, and as sheet/18 when it has a drawing and neither,
whether or not a note holds a line break. Sheets without drawings keep their
earlier format and exact bytes, and a build that knows only those formats
refuses a sheet with drawings by its version. Deleting a sheet's last drawing
writes its earlier format and bytes again (sheet/12, sheet/15, sheet/16 or
sheet/17 while it keeps a locked wire or bus records, sheet/14 while a note
holds a line break, otherwise sheet/11 or sheet/10), and unlocking the last
wire on a sheet/20 sheet writes sheet/19 or sheet/18. Removing the last line
break or the last bus record from a sheet with a drawing keeps its drawing
format unless that leaves sheet/19 without a bus record, which writes sheet/18.
Each record has `id` (a project object ID, unique among the sheet's objects),
`shape`, `stroke_width_nm` and, when it isn't solid, `style` (`dashed` or
`dotted`), written in ID order. A `shape` is either
`{"kind":"line","points":[…]}` with 2 to 64 points (`x_nm`, `y_nm`) or
`{"kind":"rectangle","start":…,"end":…}` with `start` the top-left corner.

The reader refuses a `graphics` array in any other sheet format (sheet/12 and
sheet/14–sheet/17 included), sheet/18, sheet/19 or sheet/20 without one, a bus
record or locked wire in sheet/18, a locked wire in sheet/19, sheet/20 without
a locked wire, an empty array,
unknown fields, duplicate IDs, more than 1024 drawings, widths outside
0.01–2 mm, lines with fewer than 2 or more than 64 points or a zero-length
segment, rectangles not written top-left first or without width or height, and
points outside the schematic area. Drawings have no electrical meaning and do
not take part in connectivity, netlists or board updates. Builds that read
sheet formats only up to sheet/17 refuse a sheet with drawings as saved by a
newer PCBCraft. See
[lines and rectangles](../schematic/sheet-graphics.md).

### Sheet bus records

Buses and bus entries are optional `buses` and `bus_entries` arrays, in that
order, the last members of a sheet/15, sheet/17, sheet/19 or sheet/20 document.
Sheet/15 is sheet/14's vocabulary (sheet/11 plus multi-line text notes, both
optional) plus buses and bus entries; sheet/17 adds [wire locks](#current-sheet-records)
and is written instead while the sheet also has a locked wire, sheet/19 adds
[drawings](#sheet-drawing-records) and is written while the sheet also has a
drawing, and sheet/20 is written while the sheet has a drawing and a locked wire.
Sheet/15, sheet/17 and sheet/19 require a bus or entry; sheet/20 allows them. Each array is written only when the
sheet has at least one record, one record per line in ID order. A sheet is
written as sheet/15 whenever it holds a bus or an entry and neither a drawing
nor a locked wire, whether or not a note holds a line break, so sheets without
them keep their earlier format and exact bytes. Deleting the last one writes the
earlier format again (sheet/20 or sheet/18 while it keeps a drawing, sheet/12 or
sheet/16 while it keeps a locked wire, sheet/14 while a note holds a line break,
otherwise sheet/11 or sheet/10). Removing the last line break from a sheet with a
bus or entry keeps its format, and moving one entry changes only its line. A bus has `id` and `points` (2 to 66 `x_nm`/`y_nm` points joined by
nonzero horizontal or vertical legs). An entry has `id`, `at` (its point on the
bus) and `direction` (`up_right`, `down_right`, `down_left` or `up_left`); its
wire end is 2.54 mm from `at` along each axis. IDs are project object IDs,
unique among the sheet's objects.

The reader refuses either array in any other sheet format (sheet/12, sheet/14,
sheet/16 and sheet/18 included), sheet/15, sheet/17 or sheet/19 without a bus or
entry, an empty array,
unknown fields, duplicate IDs, more than 256 buses or 512 entries, and geometry
outside the schematic area. Buses and entries take no part in connectivity,
netlists or board updates. Builds that predate them refuse the sheet by its
format version. See [bus wires and entries](../schematic/net-labels.md#bus-wires-and-entries).

### Hierarchical sheet records

The project list remains flat and authoritative for document identities. Nesting
belongs to `subsheets` records in the parent sheet/2 document, each containing a
global object `id`, the `child` sheet UUID and its top-left `at` point. Each child
has at most one parent, cycles are refused, and removing a parent symbol promotes
the child to a root without deleting its document. Deleting a sheet removes its
incoming symbol and wires attached to its parent pins, while promoting its own
children to roots. These operations share the ordinary project undo transaction.

Sheet/2 requires both `labels` and `subsheets` arrays. Each label stores its global
object `id`, case-sensitive `name` (unique within that sheet, 1–200 characters),
`direction`, child-side anchor `at` and stable side-local `slot` (0–63). At most 64
labels are allowed per sheet. Directions are `input`, `output`, `bidirectional`,
`tri_state` and `passive`. Output/tri-state pins appear on the right; other pins
appear on the left. Names and directions on the parent derive from child records,
so synchronization never relies on matching independently editable strings.
Slots preserve other pins' positions when a label is removed. Symbol geometry is
16 by 10 schematic grid steps by default and grows vertically to contain occupied
pin slots. A sheet symbol can optionally store an authored `size` point, whose
`x_nm` and `y_nm` are positive width and height. Missing size retains legacy
defaults; explicit null is refused. Authored extents must be at least 8 by 6 grid
steps and fit within schematic bounds. Adding child labels can grow the effective
height; explicit resizing refuses a rectangle smaller than current pin clearance.
`schematic.resize_sheet` accepts a complete origin/width/height rectangle and
commits it atomically, preserving all endpoint identities. Right-side pins follow
the authored width while vertical slots remain stable.

Sheet/11 can record an explicit `parent_pin` on a hierarchical label. Its
`edge` is `left`, `right`, `top` or `bottom`, and `offset_nm` measures
from the top on vertical edges or from the left on horizontal edges. This
preserves pin locations imported from KiCad, including locations outside the
native pin slots, and records pins moved with `schematic.move_sheet_pin`. The pin moves with its parent symbol and follows its edge
when the symbol is resized. An optional label `orientation` (`left`, `right`,
`up` or `down`) controls where the child-side glyph extends from its wire anchor
independently of electrical direction. The optional `imported_aliases` list
holds IDs of repeated anchors on the same sheet, so renaming the port also
renames those anchors. Sheets without explicit pin positions still use sheet/10.

A stored `{"label":<id>}` endpoint addresses a child label; `{"sheet_pin":<id>}`
addresses its distinct parent-side pin. Both resolve only within their owning
sheet. Ordinary terminal/junction ownership checks remain in force. The engine's
project electrical graph adds an explicit link between each placed child's label
and corresponding parent pin; coincident coordinates and repeated names on
unrelated sheets never create cross-sheet links. Per-sheet net inspection shows local endpoints after named connections are resolved
project-wide, while `inspect_project.project.netlist` reports the complete electrical
graph, including interface identities. Direction is currently descriptive; ERC is
separate work.

Sheet/1 rejects hierarchy fields even when empty or null. Sheet/2 rejects missing
or null arrays, invalid or duplicate object IDs/slots/names, unsupported directions,
missing children, multiple parents, cycles, foreign endpoints and out-of-bounds
geometry before project adoption. A no-change save retains the existing document
bytes; each hierarchy record occupies its own line.

Components own their stable ID, library/definition/revision, reference number,
displayed reference and value. Unit placements own their ID, component link,
unit, position in integer nanometers, optional left-to-right mirror before
rotation and rotation in degrees (0, 90, 180, 270).
Wires retain terminal or junction endpoints and optional authored bends; legacy
auto-routed pin links may omit bends. The sheet always has a junction array.
Footprints retain their component link, definition/revision, pin-to-pad mapping
and position. Version 4 adds optional `rotation` in counterclockwise whole degrees
from 0 through 359, around the footprint origin with board Y increasing downward.
Quarter turns resolve exactly; other angles round pad offsets to the nearest
nanometer. The GUI steps by 90°, while the shared command accepts any supported
whole-degree orientation.
Omitted rotation means zero, and canonical records omit zero to preserve legacy
bytes. A nonzero orientation requires `pcbcraft-board/4` or a later supported board version; earlier versions
and legacy single-file encodings refuse it rather than lose orientation. Version
4 permits an absent setup or the version-3 setup vocabulary, preserving layer,
material and mapping identities. Legacy single-file export refuses rotation.
Moving or rotating an isolated footprint changes its placement record. Any track
ends carried with the footprint also change. Every project has its sheet documents. A new schematic-only
project has no board document; an explicitly created PCB and legacy implicit-board
projects have a physical board document even when no footprints are placed;
its path follows the registration after folder adoption. The board registry
supports zero or one board. Newer physical-board versions add data for that board,
rather than implementing multiple boards.

Physical footprint references require board version 5. Each instance carries
`library`, `definition`, `revision` and an explicit `mapping` from terminal ID to
pad ID, together with its position and optional rotation. The complete
[footprint definition](../libraries/footprint-library.md) is saved separately and must match
its path identity. Missing, conflicting or unused definitions are refused; loading
never substitutes a built-in definition. Version 5 allows absent setup or the
version-3 setup vocabulary. Legacy marker instances can coexist with physical
placements, and legacy single-file export refuses physical definitions. A header
migration preserves marker placements and their existing geometry. Deleting the last placement using a physical definition removes its
unused pinned copy on save.

Pinned footprints with [castellated pads](../libraries/footprint-schema.md#castellated-pads) require `pcbcraft-footprint/26`.
Older readers refuse this format rather than dropping the role.
Pinned footprints hold up to 1,024 pads and 256 artwork objects, pinned symbols
up to 1,024 terminals, and a mapping up to 1,024 terminals. The formats keep their
numbers; earlier releases refuse records above their old limit of 128.

Board format 6 requires a `silkscreen` object with `text_height_nm`,
`stroke_width_nm` and `pad_clearance_nm`, as defined in the
[footprint contract](../libraries/footprint-library.md#silkscreen-settings). It permits the
same optional setup, placement orientation and pinned definitions as version 5.
Versions 1–5 refuse this field. Missing settings use the stable default style
for definitions that request physical silk. Editing the style changes only the
board document. Legacy single-file export refuses these
settings rather than discarding them.

Board format 7 adds a nonempty `assignments` array before `footprints`. Each
record carries the numeric component ID, library/item/revision and an explicit
terminal-to-pad mapping, with no placement ID or coordinates. Every assignment
must resolve a component and pinned physical definition; duplicate components,
incomplete/nonbijective mappings and disagreements with an existing placement
are refused. Unplaced assignments retain their pinned files even with an empty
`footprints` array. The incremental encoder writes one assignment per record
budget and emits shared definition copies once. Setup and silkscreen remain
optional under version 7, with their existing validation. Legacy single-file
export refuses independent assignments rather than losing them.

Board format 10 is explicitly enabled by `pcb.initialize_update_baseline` and
stores accepted historical components, packages and terminal membership. It can
retain a footprint after its live component is deleted and preserves assets
referenced only by accepted history. The [single-board update foundation](../pcb/single-board-update.md)
defines the codec and current engine-only limitations; older readers refuse this
format instead of dropping retained physical state.

Board format 11 retains that baseline while allowing desired assignments to differ
from accepted placements. Format 11 requires pending package intent.
Formats 42, 43, 59–73, 75 and 79–102 support both states. Apply or resetting intent removes the difference. Desired
mappings validate against live logical terminals and pinned package pads, while
accepted footprint mappings validate independently against historical terminals.
`pcb.apply_footprint_revision` replaces one matching desired and accepted package
and its pinned definition in the existing formats. Multiple pads per terminal
and explicitly unconnected pads use the existing explicit pad maps. The accepted
source address, logical terminals and unrelated nets do not change. When a
terminal gains multiple pads without an existing net, Apply records an explicit
pad-only net in baseline format 5. When an unnamed single-terminal net no longer
has multiple pads, Apply removes that record. Apply refuses a change that would
require inferring missing accepted net display names or singleton origins; it
never uses pending schematic changes to fill them in.

Board format 9 stores `graphics` with `layers` and `items` arrays. Items have
independent UUIDs, a layer UUID, integer-nanometer `points`, and a `closed` flag.
Layers in this section are technical Board Outline additions for boards without a
matching configured layer; configured boards reference their existing layer UUIDs.
Creating graphics does not invent copper stackup or change footprint bindings.
Each path has 2–256 vertices (at least three when closed), no adjacent duplicates,
and no repeated closing vertex. The codec validates non-nil unique drawing IDs,
layer references and bounded resources (512 drawings, 4096 total vertices and
128 combined layers); records sort by UUID. Optional setup, silkscreen, assignments
and placements retain their existing validation and identities. Empty technical
metadata remains after deleting the last graphic, preserving layer addresses.

Board format 26 requires a nonempty `arcs` array and accepts every field of
supported board formats through 25. Each [circular track](../pcb/circular-copper-records.md)
stores UUID `id` and copper `layer`, integer `width_nm`, integer-nanometre
`center`, `start`, `end` points and `clockwise`/`counterclockwise` `direction`.
The radius is derived from center/start, not stored. Each arc occupies one line
in UUID order, at most 4,096 per board. End radial error is at most 1 nm inclusive;
zero radius, zero sweep, full circles, invalid dimensions/layers and duplicate
copper IDs are rejected with exact integer predicates. Formats 26 and 35 require
nonempty `arcs`. Formats 41, 42, 43, 59–73, 75 and 79–102 support arcs as an optional array.
Native documents and archives round-trip the exact records; the diagnostic
single-file writer refuses them. Copper connectivity, ratsnest, via inspection,
engine short detection, shared clearance queries, DRC and zone refill evaluate
exact circular geometry. Explicit engine and MCP arc transforms, group moves, and
board clipboard operations also preserve exact records. The board clipboard uses
`pcbcraft-clipboard/14` for fragments containing arcs. Fabrication emits native
Gerber strokes. The PCB Layout Track tool can route around the exact arc sweep
with Walkaround or Shove. The
[circular copper guide](../pcb/circular-copper-records.md#editing-circular-tracks-in-pcb-layout)
lists the few edits that still refuse arc boards.

Board format 12 adds a `tracks` array and may carry every earlier field, so routing
a board never drops its baseline, pending intent, graphics or setup. Each record is
one straight segment on its own line: a UUID `id`, a copper `layer` UUID from the
setup, an integer `width_nm` from 10,000 to 10,000,000, and integer-nanometer
`start` and `end` points that differ. Records sort by UUID, so adding or deleting a
segment changes only its own line. The codec rejects duplicate IDs, non-copper or
unknown layers, out-of-range widths and more than 65,536 segments (4,096 in earlier
releases, which reject larger boards with that error rather than truncating them). Format 12 requires
at least one track and rejects `vias`, so readers released with it keep working.

Board format 13 adds a `vias` array in the same style and is otherwise format 12: a
UUID `id`, an integer-nanometer `at` point, and `diameter_nm` and `drill_nm`, with the
drill at least 50,000 and smaller than the pad and the pad at most 10,000,000. A via
spans every copper layer and needs a setup with at least two; a board holds at most
16,384 (2,048 in earlier releases), within the native board document size limit.
Format 13 requires at least one via, and its `tracks` array is optional. Either
array is omitted when empty, and formats before 12 reject both fields.
Deleting the last track or via does not by itself change the current board header;
deleting the last protected via can lower it, because the remaining content then
selects the format, as for the current board records above.
Net membership is not stored; it is derived from copper geometry and the accepted nets.
Legacy single-file export refuses tracks and vias.

Board format 14 marks bottom-side footprints with `"bottom": true` on their placement
records and is otherwise format 13, so tracks and vias stay optional. It requires at
least one bottom-side footprint, and earlier formats reject the field; top-side records
omit it. A bottom footprint mirrors its local X before rotation, and its surface pads
and technical graphics use the back layers. Flipping the last footprint back
to the top omits the flag, with the same current-format bytes as before the flip.
Legacy single-file export refuses bottom-side footprints.

Board format 15 adds optional `reference_offset` and `reference_text` fields on a
footprint placement. The offset is measured in local nanometers before rotation
or side mirroring. The sparse print object overrides words, font, paired text
height/stroke, local rotation, alignment and visibility while retaining the
component's identity and reference. Format 15 requires at least one nonzero
offset or nonempty print override. Resetting both omits them from the next
current-format save.
The [footprint format specification](../libraries/footprint-schema.md) defines its placement schema and coordinate contract.

Board format 62 adds filled silkscreen polygons to the format 61 vocabulary.
A filled drawing is closed and belongs to a silkscreen layer. It can include an
optional stroke. Its vertices form one simple contour, with no repeated closing
vertex, self-intersections or linked cutouts. Filled polygons support up to
2,048 vertices each and 16,384 in all, independently of the ordinary drawing
vertex budget. A board without filled polygons still uses its existing format.

Board format 16 adds optional integer `stroke_nm` to layer graphics, bounded
from 10,000 to 10,000,000 nanometres. New non-copper technical graphics require
an explicit width; omitted widths retain legacy Board Outline hairlines, and
explicit nulls are rejected. The format carries every field supported by format
15, including reference-position and print overrides, and requires at least one
stroked graphic. Older formats reject the new field. Graphics reference existing
non-copper layer UUIDs; conductive copper linework uses the existing track records
and their connectivity/DRC/export rules. Removing the last stroked graphic
does not change the current board header unless it was the last drawing with an
arc, or another last record that selects the header; the remaining content then
selects the format, as for the current board records above.

Board format 18 adds optional `locked: true` on track and via records and
requires at least one authored lock. It is a superset of format 17, including
multi-pad mappings, physical graphics, accepted baselines and pending intent.
Absent copper lock flags mean false. Canonical saves omit false and use the
current board format regardless of active locks. Historical headers below 18
refuse active copper locks, and older readers refuse format 18.
Flags survive folder/archive reopen and undo/redo without changing object IDs,
geometry or connectivity. The shared lock command and protection policy are in
[the layout workflow](../pcb/locks.md#fixed-tracks-and-vias).

The earlier local format 8 rectangle remains readable. Its first geometry
edit materializes a layer-addressed drawing. Header migration alone preserves
the rectangle record. The current reader rejects incompatible newer data, but tolerates a
noncanonical `locked: false` as described in [footprint lock metadata](#placed-footprint-lock-metadata).
Legacy single-file export refuses edge graphics. Board document additions do not introduce a broader
multiboard migration; the entry point separately records explicit zero-or-one
ownership in project/9 or project/12.

An unconfigured board uses version 1 only if no authored field requires a later
format. A legacy layer and stackup setup needs version 2 or the compatible setup
of a later board format. Version 2 requires a `setup` with a `layers` catalog and
a `stackup` profile. Layers have UUIDs, names, typed purposes and optional surface
sides; the profile has a UUID and front-to-back `strata`. Copper strata reference
catalog layer UUIDs, while dielectric strata own UUIDs and optional material
names. Profile, layer and dielectric IDs must be non-nil and mutually unique.
Catalog order is canonical UUID order; physical order belongs only to strata.
The legacy material name is descriptive text only. Version 3 introduces
material-aware setup: a project-local `materials` catalog, exact ID/revision
references, sourced Tg and Dk/Df reports, core/prepreg construction, ordered plies
and optional symmetric finished-gap tolerance. The [material contract](../pcb/board-materials.md)
defines field meanings, units and bounds. Current canonical version-2 documents
retain their bytes and unknown construction in codec round trips. The
material-aware fields introduced in version 3 are not accepted by version 2,
even when a field's collection is empty in the input.

The current uniform rigid profile alternates copper and dielectric, with front
and back copper at its ends and every catalog copper layer appearing once.
There are at most 128 catalog layers and 64 copper layers. Names are unique
case-insensitively, unpadded, nonblank, control-free and at most 80 characters;
material names use the same text bounds but need not be unique. Optional
`thickness_nm` is an integer from 1 through 100,000,000; the sum of specified
thicknesses cannot exceed 100,000,000 nm. Omission means unknown; explicit null
is rejected. The derived laminate thickness remains unknown until all strata
are specified, and is never stored as a second independently editable value.

Version 1 refuses setup, and versions 2/3 refuse missing setup. Unknown fields,
purposes, references and unsupported versions fail before project adoption.
Setup decoding preserves original JSON for typed validation, so duplicate keys
are refused rather than overwritten while checking the version's vocabulary.
Legacy single-document encoders refuse configured boards instead of losing
their setup; ordinary folder/archive saves use the current split-document
codecs. The [representation plan](../design/pcb-representation.md) explains future regions,
footprint bindings, shared rules and the unit contract with #75.

Saved symbol copies include all terminals, strokes and pins. A project opens
without its source library. Loading never upgrades a pinned definition to the
latest revision. The last component using a copy determines its lifetime:
deleting that component removes the unused copy on the next save. Libraries and
symbols are identified by their IDs and revisions; paths locate those identities.

Symbols placed from a registered native source also retain an optional
`provenance` object with `library_name` and `license`. Project-only variants
write `pcbcraft-symbol/13` and require `provenance.origin`, an object with
`library`, `id` and `revision` naming the exact fork base. Older symbol formats
do not accept the origin field. The record contains portable attribution, not a
personal registration ID or machine path. A new placement refuses different content under an already pinned
library/item/revision identity. Source registration and cached search data remain
outside project documents; see [native library sources](../libraries/native-library-sources.md).

All documents reject unknown fields. Required lists and optional wire geometry
reject explicit null. Before adoption, validation checks the entire project:
component ownership and references, unit membership, wire endpoints, junction
usage, footprint mappings, exact definition revisions and unused copies. Object
IDs are unique across placements, junctions, wires and footprints; component IDs
have their own namespace. Versions 7, 9, 11 and 12 require `numeric_id_high_water`, an integer
between zero and the maximum supported object ID and no smaller than any live
numeric identity. Allocation reserves above that value and the runtime revision.
The watermark includes retired IDs, does not decrease on undo/redo or restoration
of older content within the current live project, and saves atomically with the
records that use it. Undo of an allocation can therefore leave a metadata-only
change to save. Nonallocating edits do not advance it merely because the revision
changed, and unchanged reopen/save remains stable.

Older snapshots omit the watermark and preserve their encoding through ordinary
nonallocating schematic edits. Their first numeric allocation or retirement adopts a
watermark covering both prior and resulting retained IDs. Previously deleted IDs
absent from legacy data cannot be recovered; non-reuse begins with adoption.
The retained single-document encoder uses `pcbcraft-project/8` when a watermark
is present on legacy ownership, or format 10 for explicit optional ownership;
unadopted snapshots retain format 4. Formats 7–12 require the field and earlier
versions reject it, including explicit null values. Physical registration migration
also adopts the watermark. Component metadata and field appearance remain refused
by single-document encoders. This is
not a distributed allocator for concurrent branch additions, nor a reservation
of IDs from discarded unsaved histories.
A component without a placed unit is still refused.

## Git behavior

[Named arrangements](../design/board-workspace-plan.md#named-arrangements-and-reopening-a-project)
are kept in versioned user-local application storage. Camera, pane, tab and window
changes do not rewrite electrical project files or create undo entries. Successful
Save As copies the local arrangement record to the destination association;
failed or cancelled saves retain the original. Portable arrangement export remains
a separate future format and feature.

Commit the working folder. Each editable record has a stable ordering and its
own line; separator commas occupy separate lines so appending a record does not
rewrite the preceding record. Saved symbol files have one line per terminal,
stroke and pin. Timestamps, generated hashes, caches and thumbnails stay out of
the working documents.

Moving or rotating a symbol changes only its sheet record. Editing a reference
or value changes only its component record in `project.json`. Board geometry stays
in `board.json`. Placing a new definition changes the project and sheet documents
and adds its saved symbol file. After layout and header migration, a no-op save rewrites no project documents.
Even after another document changes, unaffected documents retain their original
bytes, including valid custom formatting.

Independent edits to existing records merge with Git's normal text driver, as
exercised by a real `git merge-file` regression test. Concurrent additions can
still conflict at the end of a list and can allocate colliding IDs or references.
Resolve those conflicts explicitly, preserving distinct identities and updating
references to any reassigned IDs, then reopen for validation. Blindly retaining
both records is insufficient when their IDs collide. An ID-aware merge driver is
outside this change.

```gitattributes
*.json text eol=lf
*.pc binary
```

Ignore `.pcbcraft-save/`, `.pcbcraft-stage-*/` and `.*.pcbcraft-lock`. ZIP exports
are binary; optional text conversion can make local diffs readable but does not
provide normal text merging. The folder is the collaboration format.

Board inspection reports the resolved project-relative physical path, including
any custom layout-root prefix, in each board's `file` field. Diagnostic
single-document files do not carry layout metadata and continue to report the
flat compatibility path.

## Packed projects and manifests

A `.pc` contains the same relative document paths and a root `manifest.json`:

```json
{
  "format": "pcbcraft-container/3",
  "parts": [
    {"path": "boards/board-a1b2c3d4e5f6/board.json", "size_bytes": 66, "sha256": "<SHA-256 of the exact bytes>"}
  ],
  "assets": []
}
```

The abbreviated example has no binary assets. `parts` lists the project documents, and
`assets` lists the binary payloads under `assets/<lowercase SHA-256>` and the embedded
model assets under `assets/<lowercase SHA-256>.step`. Each list is
sorted by path and records the exact size and SHA-256 digest. A packaged footprint
asset must name a payload whose path and digest agree. Working folders carry no
manifest, and their asset filenames still authenticate the payload bytes.

A present manifest is authoritative. Missing parts, unlisted files, duplicate
claims, malformed manifests, unknown versions and size/digest mismatches fail
the open.

An archive that holds a pinned model record or an embedded model asset is
written as `pcbcraft-container/4`; every other archive stays
`pcbcraft-container/3`, and an unchanged save keeps its bytes. Container/4 has
the same rules with one exception: a listed model record
(`library/models/...`) or model asset (`assets/<sha256>.step`) whose file is
missing or differs from its entry is left out, and the project opens, as long as
the entry stays within the size limits. Its binding stays, and the next save
rewrites the archive without it. An unlisted
file still fails the open, as does any other entry that is missing or changed.
Container/3 refuses model assets. Earlier releases refuse container/4 as saved
by a newer PCBCraft. A broken manifest never falls back to manifest-less loading.
A ZIP whose manifest names no PCBCraft container format, such as a fabrication
output ZIP, or that has no `project.json` at its top level or in one top-level
folder, is refused with a message that starts "This ZIP is not a PCBCraft
project" and names what is missing. When a manifest at the top level, or alone
in one top-level folder, names the PCBCraft container format but `project.json`
is missing, the project is damaged instead: the message says "This PCBCraft
project is incomplete" and names the missing file, such as
`my-board/project.json`.

A hand-zipped project **without a manifest** is accepted when it contains exactly
a valid project layout. An optional single top-level folder, such as
`my-board/project.json`, is stripped; multiple roots and unrelated files are
refused. Ordinary directory entries are accepted. In archives without a manifest,
`__MACOSX/` sidecar trees and regular `.DS_Store`, `Thumbs.db` and `desktop.ini`
files are discarded before locating the project root. They still undergo ZIP
path, type, CRC and size checks. A present manifest disables these exceptions.
All document schema and cross-document checks still apply. The open notice says
that the next save or download will add a manifest. PCBcraft always writes one.

Writers use fixed timestamps, fixed `0644` permissions recorded as made on Unix,
and a deterministic entry order (manifest first, then paths in lexical order).
Regular Save As and browser exports use Store. Desktop **Archive Project Folder**
writes Deflate, and desktop saves preserve Deflate for archives whose entries are
all compressed with it. Readers accept both methods. Traversal, absolute/drive paths, duplicate or overlapping entries,
symlinks, special files, encryption, ZIP64 and split archives are refused. Reads
are bounded by both declared and actual expanded size. An unchanged save of an already migrated,
manifested archive preserves its original bytes, including compression and
comments. A first save of a manifest-less archive intentionally adds the manifest.

| Bound | Limit |
|---|---|
| Legacy single JSON document | 4 MiB |
| Each split JSON document | 18 MiB |
| Each binary asset payload | 8 MiB |
| All split documents and assets combined, apart from model assets | 48 MiB |
| Each embedded model asset | 64 MiB |
| All embedded model assets | 256 MiB |
| Project documents and assets | 4,096 |
| Container v3 or v4 manifest | 1 MiB |
| Packed file | 512 MiB |

These bounds supplement existing symbol, wire, geometry and library-definition
limits; separating files does not remove those model constraints. A command-built
regression combines 65,536 tracks, 16,384 vias, 16,384 pads in 4,096 footprints
and 64 copper layers. It checks that 18 MiB is the smallest whole-MiB per-document
budget for this fixture, that the total documents and packed file remain within
their unchanged limits, and that decoding and re-encoding yields identical
canonical document and archive bytes. This is not a filesystem no-op Save test.
Documents larger than 16 MiB need a reader with the raised byte limit. No saved
fields, format versions or model admission limits change.

## Folder publication and recovery

Desktop file work runs off the editor thread against an immutable snapshot.
The shared `pcbcraft-storage` crate also gives the headless CLI the same folder
reader and recovery behavior. A nonblocking sibling advisory lock serializes
cooperating opens and saves, and saved baseline bytes detect stale writers.
A busy lock produces an error instead of leaving another operation waiting.
If filesystem permissions prevent opening the lock file for writing, an open
uses an existing readable lock in shared mode, or reads without a lock if none
exists. Both fallbacks require no recovery journal before and after reading;
saves and recovery always require the writer lock. This permits opening a
read-only project and using Save As to place edits in a writable location.
The lock file, `.<name>.pcbcraft-lock` beside the folder or archive, stays after
the project closes. Its leading dot hides it on Linux and macOS; on Windows it is
created with the hidden attribute instead. A lock file created before that keeps
its attributes and still works.

A save stages only changed or removed documents. It writes their new bytes and
old backups into a temporary directory, flushes them, and writes a journal with
relative paths, sizes and hashes. After rechecking the baseline, it atomically
renames the staging directory to `.pcbcraft-save`. This is the commit point:
interruptions before it retain the old project; after it, the next open completes
the new project before reading the project into the editor.

Recovery checks every journal path and old/new payload, verifies that affected
files still contain old or new bytes, and validates the proposed complete project
before applying remaining replacements and deletions. Unexpected external edits
or corrupt recovery data stop recovery without overwriting them. New files are
flushed before replacement, and directories are synced on Unix. Recovery scratch
files stay inside the transaction directory, so interrupted writes cannot leave
unrecognized files in `sheets/` or `library/`.

Once all replacements are complete, recovery syncs every directory on a
replaced document's path and the project root, including directories an
interrupted earlier recovery created, then renames the journal directory out
of its active location before cleanup. A crash during cleanup therefore cannot
leave an active journal with missing staging files. Leftover staging directories
are ignored and may be removed when no save is running. Interrupted initial saves
can be recovered by opening their folder or entry-point path.

The [save-interruption tests](#save-interruption-tests) check that reopening
returns the full old or new state. Directory fsync is currently Unix-specific;
other platforms retain the journal recovery protocol without the same
directory-durability claim. Programs that ignore the advisory lock can still
race with publication.

An in-place folder save that fails after its commit point reports the error and
leaves the project unsaved. The session remembers the documents that write
committed. Its next Save recovers any active journal under the lock and accepts
the earlier baseline or a folder holding exactly the committed documents, even
if publication had already completed. A refused Save may still have run part
of that recovery: some files are written and the journal stays active until a
later open or save completes it. A failure before the commit point keeps
the session's current baseline, including any earlier retry allowance. For a
failed Save As, open the destination folder to recover its transaction as
described above.

Failed opens leave the active project, revision and dirty state unchanged. Edits
made during a background save stay unsaved when its earlier snapshot completes.
Archive publication retains the existing single-file staging and baseline check.

On Windows, a folder save is refused before anything is written when a document
path needs a name that Windows reads as a device: `con`, `prn`, `aux`, `nul`,
`com1`–`com9` or `lpt1`–`lpt9` before the first dot, for example a pinned symbol
with ID `con` (`con.r2.json`) or a library with ID `aux`. The app reaches folders
through canonical `\\?\` paths, where Windows would write such a file, but Git for
Windows can't add it and programs that open it by its usual path reach the device
instead. Through a usual path the publish itself fails after the journal commit,
and every later open would fail in recovery. The message names the
file; saving as a `.pc` archive works, because the archive stores documents as
ZIP entries. Other platforms save these names as ordinary files.

Recovery binds each document parent before checking and publishing its leaf.
Unix traversal and replacement use no-follow directory-relative operations;
Windows retains verified non-reparse directory handles without delete sharing
until publication completes. A parent swapped after resolution cannot redirect
the replacement to an external symlink target. A final visible-tree check stops
adoption and retains the journal if registered paths no longer match the completed
document set. Restoring the original directory permits ordinary recovery.

### Save-interruption tests

The native tests kill a child at each checkpoint recorded during successful
folder and archive replacements on synthetic projects. They require at least
100 distinct checkpoint occurrences. Additional kills use seeded delays between
checkpoints; the child can reach the next checkpoint before the parent kills it.
For folder saves, a kill before the transaction journal is published leaves the
old project; from publication onward, reopening completes the new project. For
archive replacement, the commit point is the atomic rename itself. In both
cases the test opens twice and compares the encoded documents with the expected
complete version.

Recovery-store tests kill a child on either side of both the snapshot and journal
renames, reopen the entry through the startup reader and check that the saved
archive is byte-identical. Separate I/O-error cases exercise the returned errors.
These native tests use the same subprocess mechanism on Linux, Windows and
macOS. A pass applies to the platform that ran it; killing a process preserves
the OS cache and does not show what survives a power cut.

### Simulated power loss during folder replacement

The storage test records successful file and directory operations in a save of
an existing synthetic project. It reconstructs the project after each cut:
file bytes survive a file sync, names survive a sync of their parent directory,
and the last unsynced write can be lost or leave a prefix if its name survives.
The normal open path must validate and re-encode exactly the old project before
the transaction directory is durable, and exactly the new project afterward.
Scratch cleanup after the journal is durably unlinked is outside the model;
it cannot change which project opens. The fixture does not cover initial saves,
archive writes, recovery-snapshot writes, or standalone library saves.

This models explicit sync boundaries on every test platform; it neither models
all filesystem write orderings nor proves a host implements directory sync.

### Opt-in guest power-cut experiment

The Linux guest test is ignored by default. No real VM power cut has been run.
Stopping the QEMU process drops the guest's memory, not the host's; this is not
a physical power-cut test.

To try it on a host where abrupt VM termination is permitted:

1. Prepare an offline, disposable x86-64 Linux qcow2 image with a BIOS-bootable
   virtio disk, `/run` on tmpfs, and a QEMU guest agent on
   `org.qemu.guest_agent.0`. Enable `guest-sync-delimited`, `guest-ping`,
   `guest-exec`, `guest-exec-status` and the guest file operations. The user
   running the fixture through the agent must have write access to `/run` so the
   fixture can create `/run/pcbcraft-power-cut-ready`.
   The image must not contain the guest fixture directory (defined by `ROOT` in
   `crates/storage/src/power_cut_guest.rs`) or the marker
   `/run/pcbcraft-power-cut-ready`. Do not use a disk with real data.
2. In a guest-compatible Linux environment, run
   `cargo test --locked -p pcbcraft-storage --lib --no-run` and install the test
   executable reported by Cargo as `/usr/local/bin/pcbcraft-storage-tests` in the
   image. Shut the image down before using it as backing storage.
3. With QEMU and `qemu-img` available, run from a short working directory:
   `python3 /path/to/pcbcraft/scripts/power-cut-qemu.py --disposable-guest --guest-image /absolute/path/to/guest.qcow2`.
   Optionally use `--mode folder` or `--mode snapshot` to select one target.

Each case boots a fresh copy-on-write overlay without networking or shared
folders, flushes a synthetic baseline, and waits for an exact save or snapshot
checkpoint before force-stopping the QEMU process it started. After rebooting
the same overlay, the test opens and re-encodes both projects. At `journal` and
`completed`, the folder must reopen as the complete new project. At `staged`
and all snapshot checkpoints, the affected target must contain either the
complete old or the complete new project. The other target must be unchanged.
The driver removes the overlay and stops at the first error or timeout.

## Local history of saved versions

When a desktop Save replaces an existing project, a background writer tries to
keep the previous saved version in the per-user recovery directory. It does not
copy unfinished edits, create an entry on the first save, or record an unchanged
save. Save As does not replace or record the source. The writer can also copy the
previous `.pc` archive to `<name>.pc.bak` beside it. It creates a new backup only
at an unused path and rotates it only when its private record matches the
current backup bytes. The writer checks that the archive is still the file that
Save published, not a later save with identical bytes. A queued backup keeps a
temporary `.pcbcraft-backup-*` hard link, not an open archive handle. If the
filesystem does not support hard links, only the sibling backup is skipped.
The link is removed when the job finishes or is dropped; abrupt process exit
can leave one behind. Unrelated or modified backups are left alone.
Neither the history store nor the backup is needed to finish saving. Pending
history can be skipped if the app closes, the queue is full, the store is busy,
or the disk cannot accept another entry.

The store groups versions by project UUID, so copies with the same UUID share a
list. Folder documents share objects by SHA-256; archive versions keep the
original package bytes. By default the list retains the newest 20 versions for
up to 30 days after replacement. Set `PCBCRAFT_HISTORY_VERSIONS` (1–100) or
`PCBCRAFT_HISTORY_DAYS` (1–365) before starting the app and CLI to change those
limits. Expired entries are hidden immediately and their unshared objects are
removed on the next recorded save of that project.

```text
pcbcraft-cli project.list_history PROJECT_UUID
pcbcraft-cli project.restore_history PROJECT_UUID VERSION_ID new-copy.pc
pcbcraft-cli project.export_history PROJECT_UUID VERSION_ID new-folder
```

Use the UUID from the current project's `project.json` (inside a `.pc` archive
for packed projects). The list returns JSON with each version's ID, format and
replacement time (`saved_until`, Unix milliseconds). Each displaced version has
its own entry, even when earlier versions contain the same bytes. Restore preserves
archive bytes and the stored folder documents; export always writes a portable
project folder. For older folders whose contents are normalized on open, history
retains the normalized documents (for example, the old `project.pc` entry is
restored as `project.json`), not the original legacy file layout. Use an unused
destination outside existing project folders, then open the restored copy to
inspect it. Neither command overwrites a current project or adopts the copy into
a running editor. On the desktop, the Local History tab of **File → Version
History…** lists the same versions and restores one as a copy beside the saved
project; live MCP clients use `file.versions` and `file.restore_local_version`
(see [the live MCP guide](../mcp.md)). A headless MCP session started with a project
file lists them with `file.local_versions` and copies one out with
`file.restore_local_version` (see [the headless
guide](../automation/headless-mcp.md#restore-a-version-from-local-history)). Over MCP,
`as_folder` exports an archive version as a portable project folder. Listing and
restoring use the retention limits above and never change the store.

## Unsaved-work recovery store

The save transaction above protects saved files. `pcbcraft_storage::recovery`
provides an API for recording unsaved edits, with a per-user recovery store
as its default. Callers can choose another directory; the API does not check
whether it is outside a project. Hosts should keep recovery separate from
project files, the `.pcbcraft-save` transaction and the save lock. The desktop
attaches a recorder to its open project when Recovery snapshots is on (it is Off
by default); the CLI and headless MCP do not yet attach one. Desktop startup
looks for abandoned entries in the background; this is separate from recovery of
interrupted saves.
The API's default store is `PCBCRAFT_RECOVERY_DIR` when set, else `recovery` under
`%LOCALAPPDATA%\PCBcraft`, `~/Library/Application Support/PCBcraft` or
`$XDG_DATA_HOME/pcbcraft` (`.local/share/pcbcraft` in the home folder when unset). The browser keeps the
same format in its local storage instead ([browser
recovery](#browser-recovery-of-unsaved-work)).

A host that attaches a recorder gives each editing session its own entry,
named by the project UUID, the process and a time stamp so two sessions never
share it:

| File | Contents |
|---|---|
| `<id>.pc` | Versioned recovery envelope around a packed project snapshot |
| `<id>.journal` | Successfully recorded changes since that snapshot |
| `<id>.lock` | Held locked by the writing session while it runs |
| `.entries.lock` | Folder gate for opening and removing entry locks; kept after entries are deleted |

[`Session::observe_edits`](../../crates/engine/src/lib.rs) reports every edit
committed through the shared command path, from the GUI, CLI or MCP, including
prepared copper edits, and each new history root: an open, or the name and
layout a completed save adopts into the live project. `JournalRecorder` encodes
and writes them on its own thread,
so neither editing nor saving waits for it. Each record names its command,
command version and parameters, and stores the documents the edit added, changed
or removed with the same codec a save uses, plus fingerprints of the complete
document set before and after. Records hold results rather than commands to run
again, because commands that create objects draw fresh random identities.

Both snapshot and journal start with `pcbcraft-recovery/2`, followed by a framed
JSON header with `generation` and `base_sha256`. The snapshot then holds the
ordinary packed project bytes. Its generation is its staging filename, with 24
random characters, and changes on each publication even if the documents are
identical. The version and framed snapshot header fit within 4096 bytes; the
packed project retains its ordinary archive limits. A journal is replayed only
when both generation and document hash match the snapshot. Unknown header fields
are ignored within this version; required fields must be present.

Each frame has a little-endian u32 payload length, the payload and its SHA-256.
The writer attempts to flush each edit record before processing the next
notification. Recovery reads the snapshot and applies records in order. It
stops at the first torn, damaged or inconsistent record and keeps the last
complete readable state. A kill can lose edits being written or still queued.
Earlier edits can also be absent after encoding or write failures, or after
removal of the recovery entry; receipt of a notification is not proof of
persistence. `sync` waits for prior notifications to be processed and returns
the first error since the previous call, rather than guaranteeing every edit
was written. The snapshot is published first, so a stale journal is ignored even
when its base documents equal the new snapshot's. Unsupported versions,
including the earlier unwrapped snapshot and `pcbcraft-recovery/1` journal, are
refused for the caller to offer for discard. These are recovery files, not
ordinary `.pc` project files; saved project formats are unchanged. The store's
layout and record encoding are private to PCBCraft and carry no compatibility
promise beyond that refusal. Directory flushes have the same Unix-only limit
as saves.
Windows refuses to rename a file over one that is open, so the writer closes its
journal before publishing the next one. While another process has the snapshot
or journal open, for example while reading the entry, publishing over it fails
there; recovery can read the previous recorded state, or the new snapshot
already holds the state supplied for publication. The writer tries another
snapshot at the next edit.

Before replacing a recovery snapshot, the writer reads back the staged file
and loads it with the same snapshot decoder used at restart. The packed bytes,
publication generation and loaded documents must match the intended snapshot.
If verification fails, the previous snapshot and journal stay in place. This
check does not protect against later damage to files already published.

A single edit can exceed the 64 MiB frame payload limit, for example when
embedding 3D models. In that case the writer publishes the edited project as a
new recovery snapshot and starts an empty journal. If publication fails before
the snapshot rename, recovery still holds the previous state. The writer reports
the failure and can still append a later edit if its changes from that state
fit in a frame. After the rename, the old journal no longer matches the snapshot,
so a failed publication requires a fresh snapshot on the next edit.

The total journal size has a separate limit. When it grows past twice the size of its snapshot,
or past 1 MiB if that is larger, the state after the edit that crossed the limit
becomes a new snapshot and the journal starts again empty. Recovery then reads
the snapshot, records up to the larger of twice its size and 1 MiB, and the one
record that crossed the limit. While a project stays about the same size,
rewriting snapshots adds at most about half again to the bytes the journal
writes; one large edit, such as a big paste, can make the new snapshot as large
as the old snapshot and the journal together. A failure before the new snapshot's
rename leaves the old snapshot and journal unchanged, already holding that edit,
and the next edit tries again. A failure after the rename, including the folder
flush, adopts the new snapshot and closes the old journal. The next edit starts
another snapshot rather than appending records recovery would ignore. While
snapshots keep failing and writes to the open journal still succeed, edits
continue to be appended, so the journal can grow past the limit until a snapshot
succeeds, an append fails or the session ends. A full recovery filesystem can also make an
append fail; then the writer closes the journal and the next edit tries a new
snapshot. Removing the recovery folder while a session runs
is different: on Unix it deletes the snapshot and journal, and bytes written to
the still-open, unlinked journal cannot be recovered. The next changed append
checks whether the journal path is missing; if it is, the entry is disabled and
the error is held for `sync`. Recreating the folder does not re-enable that
entry, since the original lock handle cannot protect a recreated lock path; a
new recorder and entry are needed. This check detects a missing path, not an
arbitrary replacement or a concurrent removal after the check. Other write
failures with no journal open, including a record or new journal that could not
be written or an opened or saved project that could not be snapshotted, leave
edits unrecorded until a snapshot succeeds; recovery returns the last recorded
state. A recorder keeps the entry lock even if its first snapshot fails.

Each recorded edit encodes the whole project and fingerprints the complete
document set, on the writer thread; the editor thread only queues the shared
project. A recorder started with `RecorderOptions::coalesce_edits` encodes only
the newest of a run of edits still queued when the writer gets to them, so the
writer encodes at most one state per completed write however fast edits come.
Replay is unchanged, since each record holds the documents it produces, but
`Recovered::commands` then names only the last command of each coalesced run.
No timing has been measured.

With `RecorderOptions::retention`, the writer first prunes entries no running
session holds: those last written longer ago than `max_age`, then all but the
newest `max_entries`. Retention verifies each candidate's recovery format header
before applying age or count limits, so ordinary `.pc` project archives and
other non-recovery files in the directory are never counted or deleted. Held
entries are never touched, at most 16,384 folder entries are examined, and
folder-gate contention skips the prune without waiting. The desktop keeps 16
such entries for up to 14 days and attempts to delete its own entry on a clean
exit (below); cleanup failures are logged. `JournalRecorder::start` records
every edit and prunes nothing. An entry left by a crash stays in the store
until explicitly discarded, pruned by retention, or removed on desktop after its
recovered session successfully saves.

### Opening abandoned work

On desktop and in the browser, **Recover unsaved work** appears on startup when
the scan finds entries, and is available from Home before opening a project.
The browser lists the entries in its local storage that no open tab holds. The offer lists
entry IDs and the latest snapshot or journal modification time, not the
revision of a saved project. It does not decode projects or list entries whose
locks are held or missing. **Keep for later** leaves the store alone. **Recover**
tries to replay only the selected entry, without opening its original file.
If replay stops early, the editor reports that only the last readable state
was recovered. An unreadable or newer entry still offers **Discard**; a failed
replay does not delete it or prevent opening another project.

The recovered project starts unsaved, with no save destination. A successful
Save As of the current recovered state starts removal of the source entry in
the background. Cancelling, failing to save, or replacing the recovered session
leaves its source available for later. **Discard** requires confirmation and
removes only the selected recovery entry. If cleanup fails, files may remain
and can be retried. See [headless recovery](../automation/headless-mcp.md#headless-recovery) for CLI and
MCP access. Desktop startup and the recovery dialog use the same command IDs
locally (`project.recovery_list`, `project.recover`, and
`project.recovery_discard`). Connected MCP cannot call them on the desktop.

The browser offer uses the same dialog and wording. Saving in the browser is a
download, which never confirms that the project was kept, so a recovered
entry is removed instead once the tab's own recovery entry holds the recovered
project: the work is then kept once, in the new entry. Until then, and when the
tab cannot write its own entry, the source stays while the project remains open
(and if the tab closes or crashes), and is removed if the project is closed or
replaced after **Don't Save**. **Discard** removes every key of the selected
entry. Another tab cannot recover or discard an entry while this tab has it
open.

### Recovery snapshots and timed saves

**Preferences → Saving → Recovery snapshots** (`autosave_minutes`) is Off (0)
by default. Off attaches no recorder and writes nothing; turning it Off
retires the running recorder and attempts to delete its entry. Set to 1, 5 or
10 minutes, the desktop app records its open project when a recovery folder is
available, journaling committed edits and taking a snapshot every interval
after the first change since the last one.
Encoding and I/O failures have the limits described above; the timer does not
guarantee persistence. A successful recovery snapshot replaces `<id>.pc` with
the current state and starts an empty journal. A snapshot waits until editing
has paused for 2 seconds, but never more than a second interval. A synchronous
GUI edit timed by `PcbApp::run` at 1.5 seconds or longer requests one on the
next frame without waiting for the interval. A snapshot is skipped only when its
journal is open and the state matches both the last snapshot and the last
recorded state.
Native timer logic does not require the window to paint. If recording fails,
the status bar says why unsaved work isn't being kept and the editor retries a
snapshot after five seconds, even with no new edits. Detected removal disables that entry until the project
is replaced or reopened.

Only an approved project close attempts to delete the current entry. An
unexpected framework exit drains what it can and leaves the entry, as does
Close without waiting while a save or open is still running. On a project
replacement or reopen, the outgoing recorder does not receive the next project's
state. At most one recorder is active or retiring; if retirement stalls, the
replacement starts recording from its latest state once the old worker stops.
Pending notifications are bounded; a burst beyond that bound is condensed into
a fresh snapshot of the newest queued state.

Quit waits up to two seconds for recovery. If drain or gate acquisition misses
its deadline, deletion does not start and the entry stays. After deletion
begins, filesystem calls cannot be cancelled; failures may leave partial files
and are logged. The folder gate protects lock-path creation and close/unlink on
Windows. Cleanup never removes an unowned entry and does not wait on gate
contention. The empty `.entries.lock` gate file contains no project data.

**Save to project** (`save_to_project_minutes`) is Off (0) by default. Set to
1, 5 or 10 minutes, it runs the ordinary Save on the same timer, once the
project has unsaved changes and already has a current-format folder or `.pc`
file. An Untitled project is never saved on its own, and timed saves are held
back for legacy archives or split folders that would be upgraded on their first
write until an explicit Save performs the upgrade. A timed save waits while a
dialog or another file operation is open, or a project action is waiting to run. Like Save, it is
refused when the project changed on disk; the project stays unsaved and the
next try comes one interval later. Recovery encoding and disk I/O run on a
separate worker rather than making Save wait for them. A
timed save is an ordinary save, so **Save** is unavailable while it runs, as
during any save. The Saving page activates its changes only on **Apply** or **OK**.
Both settings are personal preferences, also set by `app.set_preferences`, and
are never stored in the project ([live preferences](../mcp.md#preferences-and-external-updates)).
The CLI and headless MCP do not record unsaved work yet.

### Browser recovery of unsaved work

The browser build has no Recovery snapshots setting: while the open project
differs from its last real save, each tab keeps one recovery entry in the
page's local storage (`localStorage`). The entry is named by the project UUID,
a random token for the tab and a time stamp, so tabs and projects never share
one. It uses the desktop format above. Local storage cannot append to a value,
so the journal is split into one key per frame; Base64 text holds the bytes:

| Key | Contents |
|---|---|
| `pcbcraft.recovery/<id>.time` | Unix seconds of the entry's last change, written first |
| `pcbcraft.recovery/<id>.pc` | The snapshot, the same bytes as a desktop `<id>.pc` (Deflate-packed) |
| `pcbcraft.recovery/<id>.journal` | The version line and header frame |
| `pcbcraft.recovery/<id>.journal.<n>` | Record frame `n`, from 0 |

The header followed by the records in order is a desktop `<id>.journal`, and
recovery replays it with the same code, stopping at the first torn, damaged or
inconsistent record with the last complete state.

**Cadence.** On the first frame after a change, the tab records the project as
the result of the newest edit; edits in one frame share a record, which names
the last command. Encoding the whole project runs on the page's own thread,
and no timing has been measured. A record is written as a new snapshot instead
when the edit's changed documents exceed the larger of the snapshot size and
64 KiB, or when the journal is past the larger of twice the snapshot size and
256 KiB. A new snapshot is loaded back with the restart decoder before it is
stored. It replaces the old one first, then the old records are removed, then
the new header is written; a tab that dies between those writes recovers the
previous state or the new snapshot, both complete. Each write replaces one key
at once, so a torn record cannot replace the last usable snapshot. Saved
projects and downloads are never touched.

**Cleanup.** The entry is removed when the project equals its last real save,
or immediately when it is closed or replaced after **Don't Save** (before the
close completes or the frame ends). A download is not a real
save, because the browser cannot confirm the file was kept: the entry stays and
keeps recording, like the page's leave warning. Closing or reloading the tab, a
crash or a killed browser leave the entry for the next start. When storage
refuses to remove an entry the tab no longer keeps, the status bar reports the
failure and the tab tries again on later frames, also after recording stopped,
until the removal succeeds. Entry deletion removes the known contiguous journal
records from highest to lowest before the header, snapshot and timestamp by
exact key name (plus any extra keys under the entry's prefix), so concurrent
key changes by another tab cannot hide keys belonging to the locked entry. A
failure before snapshot deletion (or when deleting the snapshot itself) leaves
the snapshot in place for retry, while a failure removing only the final
timestamp key happens after the snapshot is gone and can leave an orphaned
timestamp for retention to remove later. When the
offer lists entries, it discovers entry IDs from storage and reads each entry's
snapshot presence and timestamp by exact key; it first removes entries no open
tab holds that last changed more than 14 days ago, have no snapshot or have a
damaged time, then all but the newest 8. It takes each such entry's lock first
and removes the entry only if, checked again by exact key under that lock, it
is still due for removal, so an entry another tab has claimed in the meantime
is kept. A removal that fails on
**Discard** is reported in the dialog; whatever was not removed stays for a later
**Discard** or for retention.

**Tabs.** Before recording, a tab confirms an exclusive Web Lock named for a
fresh random token (retrying with a new token if another tab already holds it)
and holds that lock while it is open; if no tab lock can be acquired, recording
turns off with the Web Locks notice below. A tab also holds a lock named for an
entry it recovers, discards or removes for retention. The offer does not list,
recover or remove entries another open tab holds, nor the tab's own. Without the
Web Locks API (browsers offer it only on HTTPS or `localhost` pages) a tab
cannot tell which entries are in use, so recovery is off: the tab neither
records nor offers entries, and the status bar says once, when there is unsaved
work, "Unsaved work isn’t being kept for recovery: this browser can't coordinate
recovery between tabs". Entries are not synchronized between tabs, browser
profiles or devices.

**Storage limits.** Local storage usually holds about 5 MB of text per site,
shared with the app's preferences, and Base64 makes entries a third larger than
their bytes. Storage can be unavailable, for example when the browser blocks
site data, and the person or the browser can clear it. When a write fails
because storage is full or unavailable, editing continues and the open project
is unchanged; the entry keeps its last complete state, the tab stops recording
for the rest of the page's life, and the status bar shows one notice: "Unsaved work
isn’t being kept for recovery: browser storage is full" (or "unavailable"). A
failed first snapshot leaves no partial entry. Recovery restores the project
documents only: undo history, library editor drafts and view state are not
kept, and the recovered project opens unsaved.

## Compatibility and fixtures

App version 0.1.0 introduces this layout. Earlier working
folders used a plain JSON `project.pc` entry point, and split archives used
`.pc.zip` with container version 2. Older single-document projects could also
use `.pc` for plain JSON or container version 1. Normal desktop, browser and
headless opens accept the immediately previous split layouts without rewriting
their saved project documents. Closing without saving does not publish an upgrade.
A settled archive needs no lock or journal on Open; a folder can acquire the
persistent sibling lock described under [folder recovery](#folder-publication-and-recovery).
Completing an interrupted folder save on Open is recovery, not a format upgrade.
Previews are read-only too. On desktop, first Save upgrades
a split folder in place: one journaled transaction installs `project.json`, removes
`project.pc` and migrates any flat board payload. Desktop Save of a previous split
archive replaces it with a verified container-v3 package at its existing path.
In the browser, Download creates a new upgraded `.pc` file; it leaves the uploaded
archive unchanged. Reopen the downloaded file to use the saved copy.
Standalone JSON/container-v1 projects remain unsupported. The optional explicit
converter below creates a separate copy of the immediately previous split layout.

The oldest readable split project entry-point format is `pcbcraft-project/5`,
in project folders and `.pc` packages. `pcbcraft-cli --help` reports this limit.

A project saved by a newer PCBCraft is refused by name before any other check.
When the entry point, instance, sheet or board document, a pinned symbol or
footprint copy, or a packed manifest carries a format number above the newest
this build reads, Open reports `<path>: saved by a newer PCBCraft in format
<format>; this version reads formats up to <newest>.` and leaves the project files unchanged.
Retired or skipped older numbers keep their own refusal.

The fixed `project.json` filename identifies the new unpacked layout, and packed
projects use `pcbcraft-container/3` (`/4` with model entries). Existing split document schema versions
remain supported under the new entry-point path; sheet, board and library
schemas are unchanged. New hand-zipped folders use `project.json`; previous
`project.pc` split ZIPs are also accepted for upgrade. Desktop Save or browser
Download writes a version-3 manifest. Container versions 1/2
are accepted only for version 2 with the previous `project.pc` split paths;
version 1 remains unsupported. ZIP contents are
validated independently of the filename, so a current version-3 package can
still be opened through an explicit path with another extension.

### Convert a previous split project

Build `pcbcraft-cli` and run either form from a terminal:

```sh
# New working folder (the destination must not exist).
pcbcraft-cli convert /path/to/old-project /path/to/converted-project
# New portable ZIP package.
pcbcraft-cli convert /path/to/old-project.pc.zip /path/to/converted-project.pc
```

A source folder or its `project.pc` entry point must contain a supported split
project. Archives must use container version 2, or be manifest-less ZIPs of that
previous split layout. A destination ending in `.pc` creates a container-v3 ZIP;
other destinations create a new folder. On Windows, a destination named like a
device, such as `con.pc`, `aux` or `COM1.pc`, is refused before anything is written.
This includes `COM¹`–`COM³` and `LPT¹`–`LPT³`, with or without extensions and
ignoring ASCII case, as specified by [Windows naming conventions](https://learn.microsoft.com/en-us/windows/win32/fileio/naming-a-file#naming-conventions).
Trailing ASCII spaces in the text before the first dot do not bypass the check:
`NUL ` and `COM¹  .pc` are also refused. The check does not rename the destination.
Other platforms accept these as ordinary destination names. Both forms validate
all managed documents and preserve stable IDs, pinned libraries and exact physical/sheet/library payload
bytes. The entry point becomes project/16 with a board-folder registration and
single-use occurrence records; the entry-point path, physical board path and
packed manifest change. Unrelated root files such
as notes and `.git` are left in the source rather than copied into the project.

The converter never writes to or recovers the source. Old manifest sizes and
SHA-256 hashes are checked before renaming its entry-point path. Mixed layouts,
invalid or unsupported schemas, unsafe paths, symlinks, busy source locks and
pending save recovery are refused. A pending legacy save must be recovered with
a previous build before conversion. Existing destinations and paths inside the
source folder are refused. Folder publication uses the normal recovery journal;
an interrupted conversion can leave a new destination requiring recovery. It
never replaces an existing project. Open either the converted copy or the old
split source; saving the latter upgrades it in place.

Normal Open and explicit conversion also upgrade retired `power`, `power_bar`
and `ground` annotations to pinned native power symbols. The affected sheet and
project metadata change; unrelated board, sheet and library bytes are preserved.
Names, positions, rotations, junctions and authored wire routes survive. This
converter does not translate standalone JSON/container-v1 projects.

The original `two-resistors-format-1.pc`, `two-resistors-format-2.pc` and
`two-resistors.pc` fixtures remain historical diagnostic inputs. The low-level
single-document codecs, explicitly named `decode_diagnostic_file` compatibility
reader and container-v1 fixture writer remain available for codec tests and
benchmarks; they are not supported app/CLI import paths.
Split inputs under `crates/app/tests/fixtures/split/` now use `project.json`
and `.pc` packages, retaining their original document bytes. The checked-in
version-5 document exercises unchanged Open followed by first-Save migration;
low-level codec tests separately retain its original encoding. Generate a fresh canonical comparison set with:

```sh
cargo run --locked -p pcbcraft-engine --example storage_fixtures -- /tmp/new-fixtures
```

The output directory must not already exist. The generator uses the production
encoder; regression tests compare document boundaries, library-copy lifetimes,
archive round trips and the compatibility boundary. The separate
[frozen archive corpus](../../crates/storage/tests/fixtures/native-open/README.md)
checks that normal native Open still reads previously saved bytes and preserves
logical connectivity and object counts. The two previous split archive forms
are also checked after explicit conversion. When a release adds a format,
append fixtures saved by that release rather than regenerating the existing
corpus. See [release notes](../../CHANGELOG.md).

## Design references

The validation and round-trip requirements draw on independently authored
PCBcraft Next material at revision `568cd495397a91563e563e7163efb226d84fa83a`
under MIT OR Apache-2.0. The proposal uses Tangency's existing session and
terminal model to specify a new fixture.
[Persistence design](https://github.com/travle1/pcbcraft-next/blob/568cd495397a91563e563e7163efb226d84fa83a/docs/specs/persistence.md),
[codec reference](https://github.com/travle1/pcbcraft-next/blob/568cd495397a91563e563e7163efb226d84fa83a/src/persistence.rs),
[schematic test contracts](https://github.com/travle1/pcbcraft-next/blob/568cd495397a91563e563e7163efb226d84fa83a/tests/schematic.rs),
[project test contracts](https://github.com/travle1/pcbcraft-next/blob/568cd495397a91563e563e7163efb226d84fa83a/tests/sheets.rs).


### Simulation source settings

Project format `pcbcraft-project/71` allows a component-owned
`simulation_source` object for a symbol with an independent voltage or current
model binding. Earlier project formats refuse that field. The object stores
finite DC and AC magnitudes in SI units, AC phase in degrees, and the typed
constant, pulse or sine waveform. Its settings follow the component as it is
moved, renamed or copied. The project also supports the optional assembly
variants and pinned 3D models from format 70.

Project format `pcbcraft-project/74` requires a root `simulation.json` document
with format `pcbcraft-project-simulation/1`. Its `sheets` object maps existing
sheet UUIDs to their authored analysis settings, playback speed and probe
placements. Each setup is limited to 64 KiB and omitted when all settings and
probes are at their defaults. Solver samples and transient UI state are discarded
on reopen. Project format 74 retains the source settings and accepts optional
model storage settings and assets from format 72. Projects with no sheet setup use the earlier applicable
format. Project formats 75, 76 and 78–83 accept the same document and set `"simulation_setup": true` in
`project.json` when it exists; otherwise the field is omitted and a `simulation.json` in the
folder does not belong to the project. Standalone `.pcsim` files remain supported for setup import and export.
