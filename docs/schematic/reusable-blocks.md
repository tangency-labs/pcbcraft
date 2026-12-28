# Reusable schematic blocks

A reusable schematic block is a standalone `.pcblock` document (`pcbcraft-block/1`)
captured from a schematic sheet or selection and inserted later into the same or
another project as an independent copy.

## Format and offline portability

`schematic.capture_block` writes a standalone UTF-8 JSON document of at most
8 MiB. The `format` field (`"pcbcraft-block/1"`) identifies both the document
kind and the format version. This is not a `pcbcraft-library-item` envelope;
there is no separate `kind` field. The other required fields are:

- `id`: block UUID
- `revision`: positive integer block revision, starting at 1
- `name`: canonical display name
- `root_sheet`: root sheet UUID inside the embedded native documents
- `anchor`: integer-nanometre placement anchor (`x_nm`, `y_nm`)
- `source_pages`: the original page count `total` (1–64) and `numbers`, one
  original page number per embedded sheet in the block's Browser order.
  Numbers increase strictly from 1 through `total`, allowing gaps for omitted
  sheets. Only a synthetic container can have page 0. For example, a selection
  from page 3 of 5 that exposes only one port records
  `{"total":5,"numbers":[0,3],"groups":[1]}`. The required `groups` list
  records electrical connections without exporting project parameter values.
  In original Browser order, each sheet numbers resolved names from 1 in
  first-use order across contact labels, ports and power terminals. Each
  global or power contact also appends its project-wide group number from a
  separate sequence. Each vector member then appends its sheet group or 0
  if it has no contact. The empty container contributes no numbers.
- `documents`: native schematic-only project documents, including pinned symbol,
  part, footprint and package-assignment definitions needed offline

No source file path, board state, or project binary assets (`assets/<sha256>`)
are embedded. Capturing strips project asset payloads (such as pinned
library-relative reference images or unrelated board assets), and `.pcblock`
decoding rejects embedded `assets/<sha256>` documents. Project-level records
(assembly variants, assembly profiles, output recipes, net classes, project
parameters, model storage settings, simulation setups, lifecycle assessments
and the net registry) stay with the source project: capture omits them and
decoding rejects a block that carries any of them. A destination project can
insert the `.pcblock` document without having the source library loaded, and
saving and reopening preserves the existing schematic alongside every newly
inserted part, wire, label, free text note, no-connect marker, designator lock
and package choice.

## Capture rules

- Omit `items` (and `objects`) to capture the addressed sheet and its full
  hierarchical subtree wrapped in a containing sheet symbol.
- Pass `items` (and optional `objects` for sheet symbols or hierarchical labels)
  to capture a selection. Selections that expose hierarchical ports are wrapped
  in a containing sheet symbol so every insertion has its own sheet-pin
  identities.
- Capturing a partial subset of a multi-unit component is refused: all placed
  units of each captured part must be included.
- If a component's assigned footprint or a retained part variant references a
  project-owned packaged asset (`storage: "packaged"`), capture refuses the
  entire sheet subtree or selection rather than saving an incomplete block.
  Decoding also rejects packaged references, even when a STEP file's bytes
  are absent. You can still save a selection that excludes that component. This restriction
  applies only to blocks; ordinary Copy, Cut and Paste are unchanged.
- Capture removes body model `source_path` values from assigned footprints and
  selected part variants. Models with a library-relative asset keep that asset
  and their transforms. Path-only models are omitted because they have no
  portable reference. Decoding rejects blocks that contain model source paths.
  When the destination already pins the same footprint revision, insertion
  reuses that definition, including its local model references, only if applying
  these same omissions gives an exact match. Other differences are conflicts.
- Copied child sheets keep their page settings, sheet parameters, graphical
  buses and bus entries. Even a sheet containing only a bus can be saved.
  Graphical buses and entries directly on the document root are rejected
  when opening a block; save the sheet to include them inside a child.
  A selection keeps its source sheet's page and sheet parameters even when
  it includes a child symbol but no exposed port. An empty parameter map means
  the sheet used its defaults. Insertion never replaces the parent's settings.
  For example, a root global `${TITLE}` can join a copied child's `SIGA` via
  the source title. If the destination title would redirect that global to
  `Main`, preview and insertion refuse the flat copy. A selection exposing
  a port gets its own child with the captured settings.
- Adding a container or leaving out other sheets can change the page number
  `${#}` or page count `${##}`. Capture compares the retained markers on their
  original pages with the block's pages. If this would break a connection or
  join separate groups, capture refuses the block. It also refuses a selection
  if omitting a referenced component changes a retained electrical name even
  on its original page. Include that component or use a literal net name.
  Capture never saves the omitted component's value to restore the reference.
- Capturing never mutates the source project, revision or undo history, and is
  available in `--read-only` headless sessions.

These rules apply only to `schematic.capture_block` and `schematic.insert_block`.
Ordinary schematic Copy, Cut and Paste are unchanged.

## Independent copy insertion and net isolation

`schematic.insert_block` decodes and validates the `.pcblock` document before
allocating IDs or modifying project state:

- Every inserted component, symbol, wire, junction, net label, free text note,
  hierarchical label, sheet symbol and child sheet receives fresh identities and
  unique reference designators.
- Local net labels are isolated per insertion with a unique `~N` suffix so two
  insertions never short internal local nets together, while preserving internal
  connections between same-named local labels on the same sheet.
- Vector bus labels whose members are purely local isolate their prefix with a
  unique `~N_` suffix alongside their same-sheet local member labels (for
  example `D[0..7]` -> `D~1_[0..7]` and `D0` -> `D~1_0`), keeping bus grammar
  and `schematic.inspect_bus_members` resolution intact. Vector buses whose
  members are all anchored (global labels or power terminals) remain on the
  destination sheet with their authored names. A flat selection containing a
  mixed anchored vector bus (a bus or overlapping bus group with both an
  anchored member and an unanchored member) is wrapped in its own child sheet
  symbol on insertion—reflected in `block_preview`—so the anchored member still
  joins globally, `schematic.inspect_bus_members` keeps the bus and member
  names intact, unanchored members stay isolated per copy and separate from the
  destination sheet, and disjoint purely local buses sharing the same prefix
  still isolate. Wrapped child sheets likewise keep non-anchored members of
  anchored or overlapping buses isolated per sheet while isolating disjoint
  purely local buses. The anchor check uses the new reference designators
  and includes the selected descendants in the page count, but not the
  automatic wrapper. For example, if `${R2:REFERENCE}` supplies the last
  missing anchor, the bus stays on the destination sheet. For a mixed bus,
  only the new child needs room for the copied labels, notes and drawings;
  the parent receives the sheet symbol. Selected descendants get the same
  sheet names they would get without the automatic wrapper. The wrapper
  takes the next available name so it cannot change a descendant's
  `${SHEETNAME}` connection.
- When an automatic wrapper changes what a local label means, insertion binds
  it to the electrical name it would have on the addressed sheet before
  isolating local groups. For example, `G${#}` on page 1 stays connected to
  `G1`, not `G2`, when inserted on a new page 2. Preview shows the final name.
  If that extra page would change an existing electrical name, a required
  anchor would change meaning or a safe binding is impossible, preview and
  insertion both refuse the block. Use a literal name in that case.
- If a sheet name is already in use, a copy can be renamed only if its
  electrical groups survive. For example, on a sheet called `Filter`, a local
  `Filter` joins a global `${SHEETNAME}`. Renaming the sheet `Filter copy 1`
  would break that connection and could join a different local label instead.
  Preview and insertion both refuse this copy. The check includes whole sheets,
  selected descendants, ports, power terminals and nested variables such as the
  default `${TITLE}`. Global labels and power terminals on the selection root
  share nets with those on copied descendants, whether the root lands on the
  destination sheet or in an automatic wrapper. A new sheet name or page
  number must not split or merge those global nets. The same check applies
  within each copied descendant: a local `P${#}` must not join a separate
  global `P3` just because a later insertion puts the child on page 3.
  Project parameters still come from the destination. Preview and insertion
  compare the placed group numbers with those recorded at capture. Two aliases
  can move together to a new name, but a missing or changed parameter cannot
  split a group or merge distinct groups, even across children. The selection root
  uses the addressed page, but its connections are checked against its
  **pre-capture** page number and count together. For example, two locals `P${#}` and
  `P${##}` can move together from page 1 of 1 to page 2 of 2. A local `P${#}`
  cannot leave a copied `P1` anchor to join `P2` instead. The check compares
  the two actual sheet contexts. For example, a global `${TITLE}` with title
  `P${#}` on page 1 can join `P1` on page 2 when the destination title is
  literally `P1`. It does not evaluate the old title on the new page.
- Preview and insertion refuse a placement if contact with destination wiring
  merges otherwise separate copied nets. For example, two local markers
  placed on the same existing wire would short their terminals despite having
  distinct suffixes. Move the block clear of the wire. Intended connections by
  global or power name still apply.
- An automatic rename must not connect a copied global or power terminal to
  an unrelated existing net. If a child `Filter` uses `${TITLE}` as a global,
  renaming it `Filter copy 1` is refused when that would join a host global
  of that name. A literal `Filter` still joins the intended host global.
  The same rule covers page changes. A global `P${#}` captured from page 1
  must not join an existing `P2` just because an exposed port or a whole-sheet
  capture put it on page 2 of the file. Conversely, a direct selection from
  page 2 can rejoin `P2` on that same page even though the file has only one
  page. Local labels and ports on other sheets do not create global contacts.
- Preview and insertion also refuse a block if it changes the resolved name
  of an existing local or global label, hierarchical port or power terminal
  on any sheet, including earlier copies. For example, adding `R3` can turn
  a previously literal `${R3:REFERENCE}~1` into `R3~1` and join two nets.
  Use a literal name for the affected marker before inserting the block.
- Global net labels, power-terminal names and exposed hierarchical port names
  keep their authored names.
- Pass `dry_run: true` to run the same validation and preparation path without
  mutating the project, returning `block_preview` (`id`, `revision`, `name`,
  `references`, `labels`, `ports`, `sheets`, `texts` and `counts`). The preview
  counts added wires but does not list wire paths, resulting nets or joins to
  existing nets. Placement still checks for unintended shorts before both
  preview and commit.
- Committing (`dry_run: false` or omitted) applies the insertion as one undo
  step. Invalid envelopes, unsupported formats, stale `expected_revision`,
  project/sheet capacity limits or exhausted net-identity registries refuse the
  entire insertion without changing the snapshot, revision or undo history.

## Editor workflow and live execution

- **Entry points**: **Save as Block…** and **Insert Block…** appear in the
  **Capture → Clipboard** ribbon group, the schematic canvas context menu
  (defaulting to the clicked grid point), and the Project Browser sheet context
  menu (where saving is called **Save Sheet as Block…**). Right-clicking a
  sheet symbol or port also offers **Save as Block…**. Ribbon and blank-canvas
  saving require a selection; a sheet pin alone does not count. To save a
  sheet without selecting objects, use **Save Sheet as Block…** in the Browser.
- **Save as Block…**: opens a modal dialog to set the block name and choose
  between the active selection and the full addressed sheet. Capturing runs
  through `schematic.capture_block` without altering project revision, dirty
  state or undo history, then writes `.pcblock` atomically off the editor
  thread (choose a new filename; existing files, symlinks, directories and payloads above 8 MiB are refused;
  triggering a browser download on web).
- **Insert Block…**: reads a bounded `.pcblock` file off the editor thread,
  runs `schematic.insert_block` with `dry_run: true` to display the engine
  preview (name, revision, object counts, generated references, net labels with
  scope and sheet, hierarchical ports, child sheets and free text notes)
  alongside editable X/Y coordinates. Use **Next** and **Previous** to inspect
  more than 64 entries per category. Choose **Place** to move the preview
  with the cursor, then click to insert or press Esc to cancel. Alternatively,
  **Insert at X/Y** uses the displayed coordinates. Both paths validate the
  final position and insert in one undo step via `schematic.insert_block`.
- **Command search**: `schematic.capture_block` opens the same save picker or
  starts a browser download. `schematic.insert_block` with `dry_run: true`
  opens the editable preview; without it the command inserts directly.
  Press Esc to cancel preparation. Closing the originating editor window
  while another remains open discards its pending block search.
- **Live MCP and Assistant**: open desktop editors expose
  `schematic.capture_block` and `schematic.insert_block` with headless parity.
  Capture, dry-run preview and insert preparation run off the editor thread;
  the editor rechecks session revision, endpoint/turn lease, cancellation,
  modal state and the 16 MiB wire reply cap before publishing any change.

## Scope and limits

- Insertions are independent editable copies. Linked reusable circuits,
  repeated child sheet instances and library-catalog hosting remain deferred.
