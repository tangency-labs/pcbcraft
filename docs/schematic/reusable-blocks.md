# Reusable schematic blocks

A reusable schematic block is a standalone `.pcblock` document (`pcbcraft-block/1`)
captured from a schematic sheet or selection and inserted later into the same or
another project as an independent copy.

## Format and offline portability

`schematic.capture_block` serializes a versioned UTF-8 JSON envelope (`format: "pcbcraft-block/1"`,
bounded to 8 MiB) containing:

- `id`: block UUID
- `revision`: positive integer block revision
- `name`: canonical display name
- `root_sheet`: root sheet UUID inside the embedded native documents
- `anchor`: integer-nanometre placement anchor (`x_nm`, `y_nm`)
- `documents`: native schematic-only project documents, including pinned symbol,
  part, footprint and package-assignment definitions needed offline

No source file path, board state, or project binary assets (`assets/<sha256>`)
are embedded. Capturing strips project asset payloads (such as pinned
library-relative reference images or unrelated board assets), and `.pcblock`
decoding rejects embedded `assets/<sha256>` documents. Project-level records
(assembly variants, assembly profiles, output recipes, net classes, project
parameters, lifecycle assessments and the net registry) stay with the source
project: capture omits them and decoding rejects a block that carries any of
them. A destination project can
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
- Capturing a component whose assigned footprint or selected native part
  references a project-owned packaged footprint asset (`storage: "packaged"`) is
  refused because `.pcblock` is a standalone UTF-8 JSON document without binary
  asset payloads.
- Capturing never mutates the source project, revision or undo history, and is
  available in `--read-only` headless sessions.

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
  and `schematic.inspect_bus_members` resolution intact. Vector buses with an
  anchored global, power-terminal or hierarchical-port member (and any bus
  overlapping them on a member) retain their bus name and same-sheet member
  names so `schematic.inspect_bus_members` stays intact, while disjoint purely
  local buses sharing the same prefix still isolate and wrapped child sheets
  keep non-anchored members isolated per sheet.
- Global net labels, power-terminal names and exposed hierarchical port names
  keep their authored names.
- Pass `dry_run: true` to run the same validation and preparation path without
  mutating the project, returning `block_preview` (`id`, `revision`, `name`,
  `references`, `labels`, `ports`, `sheets`, `texts` and `counts`).
- Committing (`dry_run: false` or omitted) applies the insertion as one undo
  step. Invalid envelopes, unsupported formats, stale `expected_revision`,
  project/sheet capacity limits or exhausted net-identity registries refuse the
  entire insertion without changing the snapshot, revision or undo history.

## Editor workflow and live execution

- **Entry points**: **Save as Block…** and **Insert Block…** appear in the
  **Capture → Clipboard** ribbon group, the schematic canvas context menu
  (inserting at the clicked grid point), and the Project Browser sheet context
  menu. Right-clicking a hierarchy object also offers **Save as Block…**.
- **Save as Block…**: opens a modal dialog to set the block name and choose
  between the active selection and the full addressed sheet. Capturing runs
  through `schematic.capture_block` without altering project revision, dirty
  state or undo history, then writes `.pcblock` atomically off the editor
  thread (refusing symlinks, non-regular destinations and payloads above 8 MiB;
  triggering a browser download on web).
- **Insert Block…**: reads a bounded `.pcblock` file off the editor thread,
  runs `schematic.insert_block` with `dry_run: true` to display the engine
  preview (name, revision, object counts, generated references, net labels with
  scope and sheet, hierarchical ports, child sheets and free text notes)
  alongside editable X/Y coordinates, leaves Cancel completely inert, and
  applies the insertion in one undo step via `schematic.insert_block`.
- **Live MCP and Assistant**: open desktop editors expose
  `schematic.capture_block` and `schematic.insert_block` with headless parity.
  Capture, dry-run preview and insert preparation run off the editor thread;
  the editor rechecks session revision, endpoint/turn lease, cancellation,
  modal state and the 16 MiB wire reply cap before publishing any change.

## Scope and limits

- Insertions are independent editable copies. Linked reusable circuits,
  repeated child sheet instances and library-catalog hosting remain deferred.
