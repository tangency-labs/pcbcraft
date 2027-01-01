# 3D model records, bindings and frames

**Status: proposed contract, partly implemented.** The engine reads, validates
and canonically writes `pcbcraft-model/1` records, and native library folders and
bundles load them from `models/*.json` as their own item kind (`model` in
`library.search`). Part packages bind them in `pcbcraft-part/7`, set in the
part form with an alignment or as no body. Model import reads a STEP file, checks
every solid, and publishes the record with its asset `models/assets/<sha256>.step`
(`library.prepare_model_import`, `app.library_import_model`). A project pins
each loaded record that its parts' packages bind, and `project.set_model_storage`
links or embeds them. `pcb.inspect_model_states` reports the [state](#model-states)
of each placed footprint through MCP and in the 3D view's
[Models panel](../pcb/board-3d-view.md#model-coverage). This page settles the
shared contract for [#86](https://github.com/tangency-labs/pcbcraft/issues/86)
so that later slices can build on it: the standalone 3D view, STEP export, the
board solid and `board/1` for the Craft bridge
([#70](https://github.com/tangency-labs/pcbcraft/issues/70),
[RFC #444, section 6.7](https://github.com/tangency-labs/pcbcraft/pull/444)).
It was agreed in [the #86 discussion](https://github.com/tangency-labs/pcbcraft/issues/86#issuecomment-7015453468).

It builds on the [3D model storage](library-sources.md#3d-model-storage) design,
the [library record rules](../libraries/part-schema.md#exact-references), the
[footprint coordinates](../libraries/footprint-schema.md#coordinates-and-generated-reference)
and the [geometry kernel](geometry-kernel.md). The machine-readable record schema
is [model-v1.schema.json](../schemas/model-v1.schema.json).

## Scope

| In this contract | Not in this contract |
| --- | --- |
| The model record: identity, geometry by hash, source frame, licence | Rendering, the 3D view and its controls |
| The binding from a package variant to a model, or to no body | STEP export and `board/1` payload fields beyond the frames |
| The model frame, the board frame and the component pose | The board solid (built by [#465](https://github.com/tangency-labs/pcbcraft/pull/465)) |
| Link and embed storage, and the states of a missing model | Lead maps, materials and appearance; formats other than STEP |

## The model record

A model record is a library record of its own kind, `pcbcraft-model/1`. It
describes one geometry file and nothing about where that geometry is placed.

| Field | Meaning |
| --- | --- |
| `format`, `library`, `id`, `revision`, `name`, `license` | Common identity fields with the [existing rules](../libraries/part-schema.md#exact-references); as for footprints, the codec enforces trimmed, nonblank `name` and `license`, which the schema does not check |
| `source` | Required provenance (`kind`, `reference`, `locator`); descriptive, never fetched on load |
| `redistribution` | `allowed`, `not_allowed` or `unknown`; decides which operations may copy the bytes into a new file ([Redistribution](#redistribution)) |
| `geometry` | `kind` (`step`), `sha256` of the exact file bytes as 64 lowercase hex digits, and `size_bytes` |
| `source_frame` | Optional correction from the file's own frame to the model frame; omitted when it is the identity |

- **Identity.** The record is addressed by `(library, id, revision)`, never by a
  file name, path or display name. Its geometry is addressed by its hash.
- **Revisions.** Any change to stored content, including new geometry bytes, a
  new licence or a new source frame, makes a new revision. Conflicting content
  under one identity and revision is quarantined as for other records.
- **Size.** `size_bytes` is 1 to 67,108,864 (64 MiB).
- **No derived data.** Kernel bodies, meshes, bounding boxes and tessellations
  are rebuilt from the bytes and are never stored, so a kernel change cannot
  break a saved file.
- **STEP only at first.** `geometry.kind` has one value, `step`, read through
  [`pcbcraft-geometry`](geometry-kernel.md). Other formats need a new kind and a
  qualified reader.

### Source frame

The source frame describes the file, so it is the same for every package that
uses the model. It brings the file's geometry into the model frame:

```json
"source_frame": {
  "up_axis": "y",
  "origin_offset": { "x_nm": 0, "y_nm": 0, "z_nm": -350000 }
}
```

| Field | Values | Meaning |
| --- | --- | --- |
| `up_axis` | `z` (default) or `y` | `y` turns the file's +Y up into +Z: `U = Rx(+90°)`, so a file point `(x, y, z)` becomes `(x, −z, y)` |
| `origin_offset` | Nanometre point, each axis within ±100,000,000 | Added after `U`; moves the file's origin to the model origin |

The correction is `F = T(origin_offset) · U`. An omitted field is the identity;
the canonical writer omits `up_axis: "z"` and a zero offset, and omits
`source_frame` when both are absent. The schema describes this canonical form,
so it accepts only `y` for `up_axis` and only a nonzero offset.

There is no unit and no scale factor. A STEP file declares its own length unit,
and the reader converts it to nanometres. A file whose declared unit is wrong is
imported again as a new revision rather than scaled.

### Redistribution

An operation that copies a model's bytes into a new file copies them only when
the record says `allowed`. This covers **Embed used models**, `board/1`
publication for the Craft bridge and STEP export.

- **`not_allowed` and `unknown`** models are left out, even when their bytes are
  available from an installed library or the cache. The operation still
  completes and reports each model it left out, with
  `redistribution: not_allowed` or `redistribution: unknown` as the reason.
- **Embed** leaves such a model linked. Its record is still pinned, so the
  project keeps its identity and alignment.
- **`board/1` and STEP export** list such a component with its pose and the
  reason, and give it no body.
- **No override.** Someone with the right to redistribute an `unknown` model
  makes a new record revision that says `allowed`, so the decision is recorded
  with the model's provenance.

Viewing and checks read the bytes in place and are not affected.

## Binding to a package variant

A model binds to a **package variant** of a part definition, not to the part as a
whole and not to a footprint: one footprint serves many parts with different
bodies, and one part can have several packages. The proposed `pcbcraft-part/7`
adds an optional `model` field to each `packages.<variant>` record in
[format 6](../libraries/part-schema.md#formats-and-implementation). Its schema is
[part-v7.schema.json](../schemas/part-v7.schema.json).

Format 7 preserves format 6's descriptive metadata, optional terminal ratings,
and [optional drawings](../libraries/part-schema.md#optional-drawings-and-compatibility).
A footprint-only part can carry a model binding with no `symbol` and an empty
`mapping` on each package. When `terminal_ratings` is present, it must be
nonempty and refer to terminals on the exact symbol under the existing rules.

- **Writers today.** Format 6 is still current. A draft uses format 7 while a
  package has a binding, including `no_body`, and returns to format 6 when the
  last binding is removed. The rules below apply once format 7 becomes current.
- **Writers.** Once format 7 is current, new generic part drafts and published
  revisions use it whether or not they contain a model binding, supply ranges,
  or descriptive metadata. Removing the last binding omits its `model` field.
  Removing the last supply range omits `terminal_ratings`. Both edits still
  write format 7.
- **Readers.** Formats 1, 2, 4, 5 and 6 stay readable. Existing historical
  revisions retain their declared format when read and pinned. Readers that
  support only formats through 6 refuse a format-7 record. Format 3 stays refused.

```json
"model": {
  "kind": "library",
  "definition": { "library": "basic-components", "id": "sot-23", "revision": 1 },
  "alignment": {
    "rotation_mdeg": { "x": 0, "y": 0, "z": 90000 }
  }
}
```

```json
"model": { "kind": "no_body" }
```

- **`library`** names an exact model revision and its alignment.
- **`no_body`** says the package has no body on purpose, such as a fiducial, a
  test pad or a solder jumper. It is complete, not a coverage gap.
- **No `model` field** leaves the package unbound, which is reported as a gap.
- **Alignment** belongs to the binding, because one body can need a different
  placement on a different footprint. `offset` is in nanometres, each axis
  within ±100,000,000. `rotation_mdeg` holds whole millidegrees from 0 to
  359,999 on each axis. A zero `offset`, a zero `rotation_mdeg` and an
  all-zero `alignment` are omitted on canonical save.
- **Changes.** Adding, changing or clearing a binding makes a new part revision.
  Projects adopt it explicitly, as for any part revision.
- **Part form.** The binding fills the model slot that
  [#309](https://github.com/tangency-labs/pcbcraft/issues/309) reserves on each
  package row, under Package details. Publication requires the bound record to
  be loaded. A binding whose record later goes missing is kept as authored, for
  the `record_missing` state to report.

A per-manufacturer-part override (the same footprint with a different body for
each MPN) and models for symbol-only instances with a directly assigned footprint
are later work. Until then such an instance is reported as unbound.

## Frames

All frames are right-handed. Stored lengths are whole nanometres and stored
angles whole millidegrees. Millimetres and floating point appear only at the
boundaries: user input, STEP export and `board/1`.

### Board frame

The `board/1` frame used by the board solid and the Craft bridge:

- the origin is the board's coordinate zero, not the outline's corner or the
  placement origin;
- +X is board X;
- +Y is board −Y, because board Y points down in PCBcraft;
- +Z points away from the board on the top side;
- Z = 0 is the finished top outer surface, so the board spans −t to 0 for
  finished thickness t.

### Model frame

- The origin is the footprint origin on the mounting surface.
- +X is footprint +X.
- +Y is footprint −Y, because footprint Y points down.
- +Z points away from the board on the component's side.
- Z = 0 is the seating plane.

### Rotation

A rotation `(a, b, c)` in millidegrees is intrinsic X, then Y, then Z:

```text
R(a, b, c) = Rx(a) · Ry(b) · Rz(c)        (column vectors, p' = R · p)
```

This is the same rotation as Z, then Y, then X about fixed axes. It is not X,
then Y, then Z about fixed axes.

### Imported footprint bodies

A footprint's `imported_body_models` entries (set with the `library_edit`
operation `set_footprint_assets`) also take `rotation_mdeg` as
`{ "x", "y", "z" }`, each a whole number of millidegrees from 0 to 359,999,
and turn the body about all three axes. Which order applies depends on the
body:

- **The linked library default** (asset `pcbcraft-default-step`, written by the
  footprint's 3D model chooser) uses the native rotation above,
  `Rx(a) · Ry(b) · Rz(c)`.
- **Every other imported body**, such as one imported from a KiCad footprint or
  added directly with `set_footprint_assets`, stores the inverse rotation:

  ```text
  R = Rz(−c) · Ry(−b) · Rx(−a)        (column vectors, p' = R · p)
  ```

  This is X, then Y, then Z about the fixed model axes, each turned clockwise
  as seen from the positive end of its axis. It is the transpose of the native
  rotation with the same angles.

`offset` is applied after the rotation in both cases, as `A = T(offset) · R`.
For example, a connector drawn lying with its mating axis along model +X
stands up, mating axis away from the board, with `{ "x": 0, "y": 90000, "z": 0 }`
on an imported body and `{ "x": 0, "y": 270000, "z": 0 }` on the linked default.
The 3D model chooser converts between the two forms with the exact inverse
rotation, so a compound turn previews as the board shows it.

### Component pose

A placed footprint at board position `(x, y)`, with rotation `r` whole degrees
counterclockwise as seen from the top, places its model in the board frame with:

```text
P = T(x, −y, 0) · Rz(r) · S · A · F
A = T(offset) · R(rotation_mdeg)
S = I                         on the top side
S = T(0, 0, −t) · Ry(180°)    on the bottom side
```

- `F` is the record's source frame correction and `A` the binding's alignment.
- **Bottom side.** PCBcraft's 2D bottom placement mirrors local X before the
  rotation, so in 3D the body is given a half turn about Y,
  `(x, y, z) → (−x, y, −z)`, and seated on the bottom surface. It is turned
  over, never mirrored with a negative scale. A half turn about X would differ
  by 180° about Z and put an asymmetric part the wrong way round on its pads.
- **Nothing absolute is stored.** The pose is computed from the ordinary
  placement data, so a model follows its footprint when the footprint moves,
  turns or changes side, whatever caused the change.
- **Thickness.** `t` is the finished board thickness from the stackup. The
  binding never depends on it. A consumer that needs `t` when none is declared
  says so; it does not stand in a default for a mechanical result.
- **`board/1`** carries each composed pose as a 4×4 matrix in millimetres plus
  the inputs it came from, as RFC #444 section 6.7 describes. Receivers place
  with the matrix.

## Storage

The [3D model storage](library-sources.md#3d-model-storage) design chooses
between linking and embedding. This contract fixes where each piece lives.

In a native library folder:

```text
models/<stem>-r<revision>.json    # the model record
models/assets/<sha256>.step       # the exact bytes
```

A native library names a new model record like its other records: `<stem>` is
the [readable file name](../libraries/native-library-sources.md#edit-and-publish-native-items)
made from the record's display name (lowercase ASCII letters and digits, other
runs joined by `-`, at most 48 characters), not its `id`. A later revision
keeps the stem of the model's existing file while the new file name fits the
128-character limit; a longer one takes the stem made from the display name.
A stem another record uses gets a `-2`, `-3`, ... suffix, so use the document
path the import returns instead of working the name out. Readers never take
identity from the file name;
the library, `id` and `revision` are read from the record. Only the pinned copy
in a project is named by `id`.

In a project:

```text
library/models/<library>/<id>.r<revision>.json   # always pinned
assets/<sha256>.step                             # Embed only
```

- **Pinning.** A project pins every model record that a pinned part's packages
  bind, as it pins every package footprint today. The record is small and always
  saved, in both modes.
- **Link** (the default) saves only the record. The bytes come from an installed
  library or a local cache, found by hash.
- **Embed** stores the bytes once per hash under `assets/`, and the `.pc`
  manifest's reserved `assets` list names each one with its path, size and
  SHA-256.
- **Mode.** A project-level default with an override for each model, saved in
  `project.json` as `model_storage` under `pcbcraft-project/72` and keyed by exact
  model identity. Link is the default and is never stored, and an override equal
  to the default is omitted. Switching mode keeps the record identity and the
  alignment. Caching a linked model never changes the mode or marks the project
  changed.
- **Explicit choice.** When redistribution, missing or changed bytes, or the size
  limits prevent a model left in Embed from being embedded, the mode edit is refused
  and names each such model with its reason. Keeping one linked is a `link` choice
  for it in the same edit; with an Embed default that choice is saved. An edit that
  places a part is not refused for its model, since a model never blocks electrical
  editing: a new model that cannot be embedded stays Embed without bytes, and the
  edit warns with the model and the reason in the editor and in the MCP reply.
- **Asset path.** A project model asset is `assets/<sha256>.step`. Existing
  project assets without an extension keep their paths.
- **Integrity.** Bytes whose SHA-256 or size differ from the record are rejected,
  never substituted.
- **Git.** An unchanged save changes no bytes. Asset files are immutable; they
  only appear or disappear.

### Packed projects

A [`.pc` manifest](../formats/native-project-storage.md#packed-projects-and-manifests)
with a pinned model record or an embedded model asset uses
`pcbcraft-container/4`; archives without model entries stay
`pcbcraft-container/3` and keep their bytes on an unchanged save. Container/4
keeps the two kinds of entry apart:

- **Other documents stay strict.** Every other `parts` entry keeps the current
  rules, and an unlisted file still fails the open.
- **Model records are recoverable.** A listed model record whose file is
  missing, differs from its manifest entry or cannot be read gives its
  components `record_missing`. It does not prevent the open, because a missing
  model never blocks one. The notice names the record, and a save leaves it and
  its entry out while the bindings stay.
- **Model assets are optional.** A listed asset whose file is missing gives its
  components `geometry_unavailable`. One whose size or SHA-256 differs from the
  manifest or the record gives `hash_mismatch`, and that record does not use the
  bytes. The project opens and stays editable, and the open notice names each
  failed asset. A mismatch is judged per record: only a record that disagrees
  reports `hash_mismatch`, and the other records keep the geometry.
- **Saving.** A newly written archive carries an asset only while at least one
  record that verifies against it is still embedded and marked `allowed`. A
  `not_allowed` or `unknown` record that shares the hash never keeps the asset
  by itself: when the last embedded `allowed` record for that hash is unbound,
  removed or becomes unreadable, the asset and its manifest entry are left out
  and the restricted model becomes linked. Bytes that no record verifies
  against are never written back.
  Records and bindings always stay, and the save notice names each asset it
  left out.

Embedded model assets count apart from the documents and other assets: at most
64 MiB each and 256 MiB together, in a packed file of at most 512 MiB. The JSON
document set keeps its 48 MiB limit and other assets their 24 MiB limit. ZIP
reads are bounded per entry and in total by the same limits before decompression.

Implemented so far: Embed, the mode, the asset path, the limits and container/4
dropping a missing or changed listed model record or asset on open. The model
states and the notices that name each dropped file come with the 3D view.

## Model states

A missing or unusable model never blocks opening, electrical editing, checks or
saving. Each placed footprint reports exactly one state, through GUI and MCP.
The states are checked in this order and the first that applies is reported, so
they are mutually exclusive:

| State | Meaning |
| --- | --- |
| `no_body` | The package has no body on purpose |
| `unbound` | No binding, including symbol-only instances |
| `record_missing` | The bound record is not pinned or cannot be read |
| `geometry_unavailable` | The record is readable but its bytes are missing: in Link mode from every installed library and the cache, in Embed mode from the project's `assets/` |
| `hash_mismatch` | Bytes are present but their SHA-256 or size differs |
| `kernel_unavailable` | The bytes match, but this build has no geometry kernel to read them, as in the browser |
| `unreadable` | The bytes match, but the STEP reader refused the file or at least one solid in it; the report names each refused entity |
| `bound` | The bytes match and the reader accepted every solid: the 3D views can show it |

A partial read is never used: if any solid is refused, the model is
`unreadable` and contributes no body. The verdict comes from the display reader
(`read_step_preview`), which fits an edge that has no closed-form curve on its
surface within the file's tolerance. The exact reader can still refuse such a
model, so an export reads it again, as the consumer table below describes.

`pcb.inspect_model_states` reports these states for one board, in board order:
each row names the footprint, its component and reference, the state, the bound
model, the storage mode the bytes were looked for in and, when there is more to
say, the reason, such as each refused entity. A footprint follows its component's
package; a board-only placement is `unbound`. The editor only classifies the
snapshot; reading library bytes, hashing them and running the STEP reader happen
on a worker, one model at a time. The reader's verdict depends only on the exact
bytes, so a session keeps it by SHA-256; library bytes are verified again on every
check. An Embed model whose record does not allow redistribution is looked for in
the libraries, as Embed leaves it linked.

| Consumer | Behaviour |
| --- | --- |
| 3D view | Draws `bound` bodies only. Every other component is listed in the coverage report with its state and drawn without a body |
| STEP export, `board/1` | Check [redistribution](#redistribution) first: a `not_allowed` or `unknown` model is listed with its pose and that reason, and its bytes are neither read nor verified, so a mismatch in them never affects the output. The remaining `bound` models are read again with the exact reader (`read_step`), and the bodies of each model it reads without refusing a solid are written. A `bound` model it refuses, such as a pin cut at an angle that only the display reader can fit, is listed with its pose, the state `bound` and the exact reader's reason, without a body; the rest of the output is still written. Every other component is listed with its pose and state without a body. A `hash_mismatch` in a model that would be written refuses the whole output, as RFC #444 section 6.7 describes for `board/1`, and leaves any previous file in place |
| Without a kernel | STEP export and `board/1` refuse the whole output with `kernel_unavailable` rather than write a file without bodies |

An embedded project reopens offline with all its models. A linked project reopens
offline with reduced 3D coverage and everything else intact. No invented box or
height stands in for a missing model in a mechanical output.

## Acceptance for the implementation slices

- **Frames.** A bottom-side SOT-23 places pin 1's lead on pad 1. An asymmetric
  part at 90° and 30° matches its pads on both sides. Quarter turns compose
  exactly.
- **Rotation order.** `(90°, 0, 90°)` gives `Rx(90°) · Rz(90°)`, distinct from the
  fixed-axes reading.
- **Source frame.** A Y-up fixture with an origin offset seats on Z = 0 at the
  footprint origin.
- **Part formats.** A part with descriptive metadata, supply ranges and a bound
  model round-trips as format 7. Removing its binding and then its ranges keeps
  the metadata and writes format 7 at each step. A new part without any of those
  fields also writes format 7. A format-6 reader refuses the format-7 file, and
  a format-6 revision stays format 6 when read and pinned. A footprint-only part
  with no symbol and a `no_body` binding round-trips as format 7.
- **Storage.** Link and embed round trips reopen offline; switching mode keeps
  identity and alignment; an unchanged save is byte-identical; tampered bytes
  report `hash_mismatch`.
- **Packed projects.** A `.pc` opens editable in each of these cases: a listed
  model record missing reports `record_missing`, a listed model asset missing
  reports `geometry_unavailable`, and an asset whose bytes differ reports
  `hash_mismatch`. In each case the notice names the file, and the next save
  leaves it out.
- **States.** Each state above is produced by a command-built fixture, and none
  blocks electrical editing. A file with one refused solid beside a valid one
  reports `unreadable`.
- **Redistribution.** Embed and `board/1` copy an `allowed` model, and leave out
  a `not_allowed` and an `unknown` model with the reason, even when their bytes
  are cached. A restricted model whose cached bytes fail verification is still
  left out with its redistribution reason, and the output completes.
- **Shared assets.** In a `.pc`, an asset shared by two embedded `allowed`
  records is kept when one of them is unbound. An asset shared by an `allowed`
  and a `not_allowed` record is kept while the `allowed` model is embedded; once
  its last binding is removed, or its record becomes unreadable, the next save
  leaves the asset out and the `not_allowed` model is linked.

## Delivery order

1. This contract and the model record schema.
2. Engine codec for `pcbcraft-model/1` and native library loading of `models/`
   (implemented).
3. Project pinning, link and embed, `pcbcraft-container/4` manifest assets and hash checks.
   Pinning and Link are implemented: Save writes each bound record that was loaded
   when the part was placed, under the feature-gated `pcbcraft-project/70` header
   (with assembly variants optional). Bindings without a pinned record keep
   `pcbcraft-project/68` (or `pcbcraft-project/69` with assembly variants), and
   earlier headers refuse `library/models/` documents. Under `pcbcraft-project/70`,
   a pinned record that is missing or unreadable in the decoded documents is not
   pinned on open; the binding stays, and the `record_missing` report comes later.
   When no valid pinned model remains, the next save returns `project.json` to
   `pcbcraft-project/68` (or `pcbcraft-project/69`) and leaves the bad file out;
   while another valid pinned model remains, the next save that re-encodes the
   documents leaves it out. Embed, the project default and per-model mode
   (`pcbcraft-project/72`), model assets at `assets/<sha256>.step` and
   `pcbcraft-container/4` are implemented: a container/4 archive whose manifest
   names a missing or changed model record or asset opens without it.
4. Binding authoring end to end: the `pcbcraft-part/7` codec and the package
   model control, so a binding can be set, saved and reopened. Parts without a
   binding keep saving as format 6 (implemented).
5. Model import through a shared command (implemented: `library.prepare_model_import`
   prepares inline STEP of up to 8 MiB without writing and reports the solid
   count, file units and model-frame bounding box the reader saw, and the desktop's
   `app.library_import_model` imports up to 64 MiB by path and publishes it).

6. Saved STEP geometry in the desktop Parts Library Preview (implemented):
   exact asset size/hash verification, source-frame correction, fit on selection,
   orbit/pan/zoom/Fit, and a recoverable missing/unreadable state. See the
   [library preview controls](../libraries/library-workspace.md#how-to-import-a-3d-model).

7. The [desktop board view](../pcb/board-3d-view.md#component-models) renders
   placed components from pinned package bindings using Link or Embed.
   Library preview remains independent of project pinning. Project-driven
   STEP assembly export and `board/1` integration are separate work.
