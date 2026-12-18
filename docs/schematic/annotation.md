# Preview and apply schematic annotation

Use `annotate.preview` to review reference designators without editing the
schematic. It is a shared project command available in headless and live MCP,
including a read-only headless session, where `annotate.apply` is refused.
The command does not need a PCB. Its query result is returned even with
`inspect: false`:

```json
{"command":"annotate.preview","params":{},"inspect":false}
```

Pass `sheet` with the sheet UUID from project inspection to limit preview rows
to that sheet. Pass `part_instances` instead, a list of part instance IDs such
as `["component-3","component-7"]`, to limit rows to those parts on any sheet. A
part with several units is chosen as a whole. The list must not be empty and
must not repeat an ID; an unknown ID is refused, and `sheet` and
`part_instances` cannot be combined. Omitting both covers the whole project,
independent of the active view. The optional `expected_revision` rejects a
preview of a more recent project state. The reply contains `revision` and `annotation_preview`, with
`rows` and `errors`, plus an opaque `token` for applying that specific proposal
in the same session. The numeric `revision` describes the previewed state and
cannot authorize Apply.

## Order and reference point

Previews follow Browser page order. `options.order` controls traversal within
each sheet. If `options` is omitted or empty, the defaults below apply. Apply
uses the order from its preview. Schematic X increases rightward and Y
increases downward.

| Order | Traversal |
| --- | --- |
| `across_then_down` (default) | Left to right in each row, starting with the top row |
| `across_then_up` | Left to right in each row, starting with the bottom row |
| `up_then_across` | Bottom to top in each column, starting with the left column |
| `down_then_across` | Top to bottom in each column, starting with the left column |

Rows and columns are grouped by the nearest 1.27 mm schematic grid line on
the first sort axis (midpoints round toward the larger coordinate). Within a
row or column, the other coordinate is used as-is. Stable part ID breaks
remaining ties. `options.origin` is `part_center` (default) or `designator`.
The latter uses the physical reference text anchor shown on the canvas.
Explicit offsets are transformed with symbol rotation and mirroring.
An automatic anchor is above a horizontal symbol body or to the right of a
vertical one. Zoom does not change the anchor or the order.

Each row gives the stable `part_instance` ID, the representative `symbol` ID,
its `sheet` and `occurrence` UUIDs, `sheets` with every sheet that holds a unit
of the part in project order (also outside a sheet scope, because Apply renames
the shared designator of every unit), its selected reference point `at` in
integer nanometers, `locked`, and the `current` and `proposed` designators. A
part with several placed units still has one designator and one row. Its lowest
unit ID in scope supplies the representative `sheet` and location. Locked and
unchanged rows repeat the current designator.

## Numbering

By default only unlocked parts whose displayed designator is exactly the symbol
prefix followed by `?`, such as `R?`, can change. Ordinary placement already
gives a numbered designator; gaps alone do not cause renumbering. Set
`options.renumber_unlocked` to `true` (or turn on **Renumber all unlocked part
instances**) to include eligible parts that already have numbers or custom
references. Existing references that will stay unchanged, including locked and
out-of-scope references, reserve their literal displayed strings.

By default numbering uses the lowest free positive number for each prefix
across sheets. Add `options.sheets` entries keyed by hyphenated sheet UUID to
give a sheet its own sequence per prefix. Use each sheet UUID only once;
hyphenated spellings that differ only in letter case count as duplicates. A
sheet may specify `start` (1–1,000,000) and/or `suffix`. A suffix is appended
literally and the full reference must be valid (1–32 characters, without
whitespace or control characters). For example, adding the following to preview
parameters starts the indicated sheet's resistors at `R300_B`, then `R301_B`,
without advancing the default numbering on subsequent sheets:

```json
{"options":{"renumber_unlocked":true,"sheets":{"83412461-db36-4d54-914c-1df106a102b6":{"start":300,"suffix":"_B"}}}}
```

Explicit starts are reserved before automatic numbering. A start that matches
a kept reference or another sheet's explicit start reports `start_collision`.
Other occupied names are skipped. If a row cannot get a number, it keeps its
reference and reports `no_available_reference`.

## Repair duplicate references

Interactive edits and paste still refuse duplicate displayed references, so
duplicates normally arrive from outside the editor (for example, a Git merge
where one branch renamed an existing part to `R5` while another branch added
`R5`). Opening a project whose only fault is
duplicate displayed references succeeds instead of refusing the file; every
other decode check still rejects invalid files. Saving such a project is
allowed, while BOM and assembly exports refuse outputs that include duplicate
references and name them until they are repaired. Project inspection reports the groups in `project.duplicate_references`,
headless MCP startup describes them, live `file.open` includes them in
`file.last.duplicate_references`, and the editor keeps a notice naming them
(the first eight, then a count) until the duplicates are gone. `pcbcraft-cli mcp --project` also warns on
stderr. If the warning cannot be written, the MCP session still starts.

Ordinary annotation and **Renumber all unlocked part instances** leave
duplicates unchanged. A duplicate involving the scope always reports
`duplicate_reference` with all claimant IDs. If the preview proposes any
rename, it also reports duplicates entirely outside the scope: Apply checks
uniqueness across the project before publishing an edit. These errors disable
**Annotate** without adding out-of-scope parts to `rows`.

To repair those duplicates, choose **Entire project** and **Reset duplicates
only** (omit `sheet` and `part_instances` and set `options.reset_duplicates`
to `true`). This leaves every non-duplicate reference unchanged.
`reset_duplicates` cannot be combined with `renumber_unlocked`.

In each duplicate group intersecting the scope, one part keeps the displayed
reference. The planner assigns the remaining parts new references in the
chosen order using the selected anchor. Each new reference uses the prefix
from the part's definition rather than from the duplicated reference. The
planner picks the lowest free number starting at 1 or the sheet's `start`
and appends the sheet's `suffix`. For example, if a resistor and a capacitor
both display `R5` and the resistor keeps it, the capacitor gets `C1` if its
prefix is `C`, `C1` is free and the sheet uses the default numbering settings.

A locked part keeps the reference; if none is locked (and none is fixed outside a
narrower scope), the first part in the chosen annotation order keeps it. A
group with two or more locked parts reports `duplicate_locked_reference` with
all claimants. Like any preview error, it blocks **Annotate** for the whole
preview, so no group is repaired until all but one of those parts are unlocked.
Multi-unit physical parts move as a whole (one rename per part, never per unit).

**Reset duplicates only** lists conflicts outside the selected scope even if
no renames are proposed, but never proposes edits outside it. A part
outside the scope keeps its reference. If two or more claimants are fixed
(locked or outside the scope), the group cannot be repaired in that preview.
Expand the scope or unlock parts as needed and preview again.

Preview does not write files, change the project revision, add an undo entry,
clear redo or change any board link.

## Apply the reviewed proposal

Call `annotate.apply` with the `token` from the latest preview in the same
session. No scope or settings are accepted; the token already binds that
proposal and its revision. A new preview replaces the previous token. A
successful apply consumes the token, even when there are no renames. Opening a
project again discards outstanding tokens. Desktop recovery records the edit's
resulting documents, not the token.

Apply refuses a proposal with errors or a revision that changed even if Undo
has since restored the same design. A stale-token refusal carries
`details.current_revision` and `details.part_instances`, with IDs for parts
added, removed, renamed, locked or unlocked, or with moved, rotated, mirrored,
added or removed units or units whose selected reference point changed. An
empty list means no such differences remain; it does not make the token valid.
Preview again before applying.

All proposed renames publish as one edit and one undo step; empty proposals do
not change the revision or history. Part instance IDs, placements and native
file formats are unchanged. Apply writes only display names, leaving the
internal numbers used to allocate new parts unchanged. Apply refuses any proposal
whose preview reports errors, including duplicates that existed before it, and
any edit that would leave a duplicate. With **Reset duplicates only**, a proposal
that repairs every duplicate group applies even though those duplicates existed
before it. There is no automatic save. Sheet-set
scope, repeated block occurrences, ranges and board-position annotation are not
covered here.

## Review in the editor

**Analyze → Annotate** opens the **Annotate Schematic** review, which runs
`annotate.preview` at once for the **Entire project**. When an open project has
duplicate displayed references, a persistent notice lists them and offers
**Repair duplicates…**, which opens the same review with **Reset duplicates
only** enabled. Choose **Current sheet**
to preview only the sheet the view showed when the review opened. When parts
were selected on the canvas as the review opened, **Selection** previews only
those parts; selecting any unit of a part includes the whole part. Pick an
**Order** and **Reference point**, toggle **Renumber all unlocked part
instances** or **Reset duplicates only**, or expand **Sheet numbering** to enter
per-sheet **Start** numbers and **Suffix** strings. Changing scope, order,
reference point, renumbering or duplicate-reset mode previews again at once;
editing **Sheet numbering** text clears the preview and disables **Annotate**
until you choose **Preview again**. Opening the review or changing settings does
not edit the project.

The report lists each proposed change with every sheet its shared designator
changes on, such as `R? → R2 · Main` or `U? → U1 · Main, Second` for a part
with units on two sheets, even when the scope is one sheet, every duplicate
reference, locked duplicate conflict, start collision and missing number from
the preview's `errors`, and locked placeholders that stay unnumbered. The row
above it says what **Annotate** will do or why it is unavailable. **Annotate**
sends `annotate.apply` with the review's token, so every rename is one undo
step; the review stays open and reports how many parts it annotated.

**Annotate** is unavailable, with the reason, when the scope has nothing to
annotate, when settings were edited without a fresh preview, when the preview
has errors, in a read-only session, and when the design changed after the
preview. **Preview again** makes a new preview; the review also asks for one
when the engine refuses a token that a later preview replaced, and **Annotate**
stays unavailable until that new preview. A scope whose only placeholders are
locked reports that no unlocked placeholder can be annotated. **Close**, the
title bar's close button and Escape change nothing.

## What changes on an existing PCB

A footprint follows the stable part instance, not the reference text. When
annotation changes a live part's designator, the board shows the new reference
immediately. No **Update PCB** step is needed for annotation alone. Where
preview is available, a reference-only change reports no part or net changes
against the [accepted board baseline](../pcb/single-board-update.md). Other
pending changes still appear in the preview. Boards with stored via teardrops
do not currently support Update PCB preview. Generated net
numbers, footprint placement and board-local reference text position and style
are unchanged. Explicitly overridden silkscreen words stay as entered. A
footprint retained after deleting its source keeps the last visible designator
until its pending removal is accepted.

## Preview timing check

The ignored engine test `annotation_preview_2000_part_budget` measures one
preview of 2,000 synthetic parts, excluding fixture construction. On the
chosen reference machine use:

```sh
cargo test --locked --release -p pcbcraft-engine annotation_preview_2000_part_budget -- --ignored --nocapture
```

Record the machine and build with any timing. The two-second budget is not a
portable CI limit; this test does not measure live Apply or rendered review.
