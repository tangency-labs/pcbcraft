# Single board update review

The engine command `pcb.initialize_update_baseline` explicitly adopts the current
board's package choices and schematic connectivity as an accepted baseline. This
is the storage and retention foundation for [reviewed board updates](https://github.com/tangency-labs/pcbcraft/issues/55).
The engine also provides preview, Apply and Cancel commands for later schematic
differences, through headless and live MCP. The native Update PCB dialog uses
those same commands, and the [ratsnest](board-ratsnest.md) displays accepted
connections.

## Update dialog

Open **Capture → PCB → Update PCB** from the schematic, or **Layout → Board → Update PCB**
from the PCB workspace. Sheet and board Browser rows also offer
**Update PCB from schematic…** in their context menus. Live MCP can open this same
dialog with `app.update_pcb`, addressing the originating `view`; approval still
uses the engine commands below.

Package selection and pin mapping can be authored and saved before a board exists.
Creating the first board adopts those exact choices; reviewed updates and physical
placement then use the existing board-owned assignment path.

Opening or cancelling the review changes no authored data. If the project has no
board, **Create board** explicitly creates its first PCB as a separate undoable
edit. Existing footprints without an accepted baseline require **Use current
state**, which records today's logical/package inputs; it cannot reconstruct an
earlier accepted state. Cancelling a later preview does not undo either action.

The dialog has an Options section above one scrollable **Changes to Be Applied**
report. Errors, warnings, actions and infos have independent Show filters;
unfiltered totals remain visible even when errors are hidden. Uncheck a change
to leave it for the next review. Rows that would leave invalid connections or
mappings if separated share a checkbox choice. Missing packages skip the
affected changes without blocking independent checked changes. A checked removal
of a locked footprint refuses the whole update and names the footprint; uncheck
it to apply the rest. A package replacement keeps the footprint's lock.
Missing-package errors provide **Assign footprint**. To highlight affected parts
without changing the plan, use **Reveal affected parts** on a selectable row or
activate the message on other rows. **Copy report** copies the complete report,
including hidden categories. Closing the dialog cancels the preview without
authoring changes.

Assigning a package returns to the review. If you had unchecked any changes,
choose **Review again** and reselect them before applying the refreshed plan.
Compatible terminal and pad numbers are preselected, including named terminals;
revision-qualified library data handles known alternative numbering. Existing mappings for the
selected package take precedence, and every default remains editable. Terminal
functions stay visible beside the controls.
The current placement option controls whether acceptance starts the cursor tool.
If placement is off or no footprints are ready to place, **Remaining differences**
stays open so you can read or copy the re-compare. Accepted changes disappear
from this report. Deferred or blocked changes remain, with reasons for blockers.
An unavailable comparison also stays visible rather than starting placement.
Choose **Review again** for a new selectable plan.
Reference/value fields remain shared project data. Group transfer and selective
field synchronization are not options in this dialog. It does not remove locked
footprints.

Use **Relink by designator** only to recover lost part IDs. It is off whenever
the dialog opens. Changing the option starts a fresh preview and resets earlier
checkbox choices and removal confirmation. Review the proposed relinks before
applying them.

If the checked changes would exceed the removal limit, the dialog shows the
count and disables **Update PCB** until you uncheck enough removals or check
**Confirm part removals**. Changing the selection or reviewing a new plan clears
that confirmation. It does not override locks or other blockers.

**Update PCB** accepts the captured plan. When automatic placement starts, it
opens PCB layout in the originating pane and accepted footprints follow the
cursor together in an initial spaced grid. Click to place, **R**/**Shift+R** to
rotate, or **Esc**/right-click to cancel.
The canvas click makes one atomic group-placement edit; cancelling retains the
accepted assignments without placing them. Reopen Update PCB and choose
**Place footprints** to resume unplaced work, including after save/reopen. If
unchecked changes are still pending, this action places only accepted footprints
and does not apply any remaining changes. Existing placements remain fixed.
The initial arrangement is not a clearance or manufacturing check.

External edits or a replaced preview still require **Review again**. Re-review
stays within the same opening and original document; reopening or replacing the
source requires a fresh dialog. Closing the dialog cannot revoke another client's
newer preview. A stale canvas group, focus loss or switching documents cancels the
disposable placement without changing authored geometry.

`pcb.place_assigned_footprints` exposes the same atomic placement to live/headless
MCP. Pass explicit `components` (unique canonical IDs in placement order), `board`,
`x_nm`, `y_nm`, optional quarter-turn `rotation` and `expected_revision`. The engine
resolves pinned geometry, spaces conservative cells by 2 mm and validates every
assignment and final origin before committing. Already placed, excluded, pending,
unknown or duplicate components refuse the whole group. The engine's disposable
`Session::preview_footprint_placement` uses that same candidate builder without
altering history or consuming an update preview token.

## Preview and Apply

`pcb.preview_update` takes `board`, `expected_revision` and optional
`relink_by_designator` (default `false`). It freezes the
current authored input and returns `board_update_preview` with an opaque
`plan_token`, captured source identity, complete component/connectivity changes,
and package or pad-override blockers. `removal_safety` gives the count of
previously `accepted_parts`, the unconfirmed `limit`, and `unblocked_removals`
before excluding any choices. It changes no project bytes, revision, dirty state
or undo history. This query returns its requested data even when MCP uses
`inspect:false`.
Ordinary project inspection includes a smaller cached-preview summary.
`can_apply` means the entire preview has no row blockers, including for a no-op;
it does not imply that an over-limit removal was confirmed.
`change_choices` parallels `changes.components`, then `changes.removed_nets`, then
`changes.added_nets`. Each entry has a positive `id` valid only within this plan;
rows with the same ID are one choice. A `blocked_by` component ID links to a
blocker in the report, such as a missing package.
Nets compare by membership, authored names, origin and the name the board shows.
A baseline saved before `/4` shows each net under its smallest authored name, so a
named net whose membership is unchanged is not proposed again after reopening.

Stable IDs always win. In recovery mode an accepted part whose ID is missing
from the live project can pair with a board-eligible live part not already in
accepted state. The designator must match exactly (including case), be unique
on both sides and have no `?` placeholder. The pinned symbol revision must
match and any explicitly chosen package and mapping must equal the accepted
ones. A native Part with no selected package remains an ordinary addition
with a missing-package blocker; recovery does not override that choice.
Recovery requires pinned packages and captured net display names and does not
guess between duplicate matches. A `relinked` change gives
`previous_part_instance` and the live `component`; its accepted metadata is
shown under the live component key for comparison. Changed nets that touch
that link share its choice. Apply retains the existing footprint ID, pose,
package, lock and board-local geometry, and adopts the new schematic address.
An accepted relink also restores a missing package assignment at that address,
whether placed or unplaced; deferred links keep their prior state.
The accepted links use the existing saved records; the recovery option itself
is not saved.

`pcb.apply_update` takes the same board, current `expected_revision` and the
preview's `plan_token`. It revalidates the immutable input, constructs the complete
physical candidate, checks native document budgets and publishes the candidate
with its matching baseline in one undo step. Unchanged footprint IDs, positions,
rotations, setup and board graphics survive. Added parts remain unplaced with
accepted assignments. With no `exclude_changes`, Apply accepts the entire plan
or refuses it if there are blockers. Pass `exclude_changes`
with unique choice IDs to omit those choices and skip blocked groups;
`[]` explicitly accepts all unblocked choices. Unknown IDs are
refused. Any accepted removal of a locked footprint refuses the whole Apply
with the footprint named, without partial changes. Skipped package choices remain
pending and skipped connectivity remains unchanged. A partial acceptance records
the source of the proposal, not an assertion that the entire proposal was
accepted. A no-op consumes the token without changing bytes, history, accepted
capture identity or revision.

The Apply response adds `board_update_residual` alongside the resulting revision.
The engine compares the committed board with the current schematic and package
intent using the applied preview's relink option. A successful comparison has
`status: "compared"`, `change_count`, `changes` and `component_details`. The count
is for component and net rows, not for dependency groups or their explanatory
blocker messages. A full acceptance reports zero remaining differences when both
inputs agree. The report is read-only: it has neither a plan token nor choice IDs.
If a complete re-compare cannot be returned, it has `status: "unavailable"` and a
`reason`; Apply has still succeeded. Request a fresh preview to review or apply
anything further. Live and headless MCP return the same report; set `inspect` to
`false` to omit full project inspection while retaining the result on a large design.
If the combined live reply exceeds the transport limit, it returns the revision
and report with `inspection_omitted: true` instead of full inspection.
The added result does not change Apply's inputs or command API version.

A partial Apply can be refused on an older board if it would mix net records
with and without saved display names, or keep an unnamed one-pin net with no
recorded origin while adding another with an origin. The board is unchanged.
Resolve blockers, check all changes and apply the whole update once to record
net names or origins before selecting individual changes again. For MCP, omit
`exclude_changes` to apply the whole update.

If the update would remove more than `max(10, floor(accepted_parts / 4))` part
instances, including previously accepted but unplaced parts, Apply refuses
unless `confirm_removals` is `true`. Count each selected removal row, even if
several share one choice ID; blocked and excluded rows are not counted.
Additions do not change the denominator. An over-limit refusal preserves bytes,
revision, history and the current preview token so the caller can revise the
selection or explicitly retry. Confirmation does not unlock a footprint, skip
other validation, or allow a stale token. This changes command API behavior
(version 2), not a project file format.

Update PCB keeps a placed-pad override when a newer revision of the same
footprint leaves the pad definition, its terminal assignment, and footprint
process defaults unchanged. The preview lists overrides that cannot carry
forward and disables **Update PCB**. Reset the listed overrides in **Pad Properties**
and preview again. MCP clients receive the same conflicts in
`changes.blockers` as `pad_override_conflict` entries with the component and
footprint IDs and the affected pad numbers.

`pcb.cancel_update` takes `plan_token` and revokes only that runtime preview.
There is one cached plan per session. A new preview replaces its predecessor;
authored edits, undo/redo, opening another snapshot and save-name adoption
invalidate it. UUID capabilities cannot be replayed in another session even when
project IDs and numeric revisions match. Tokens and preview captures are never
saved; real acceptance persists the captured source without forcing a save.

Complete reports are bounded to 8 MiB, below the live reply budget. Larger
change sets are refused explicitly rather than returning a truncated review with
an Apply token. Native UI can borrow `Session::cached_board_update()` for the typed
report, including captured metadata for removed components; it still submits
Apply/Cancel through the shared commands.

A new board with no placements can preview against an empty accepted predecessor.
An existing placed board without a baseline needs explicit adoption through the
initialization command below, because its earlier accepted state is unavailable.

`pcb.export_netlist` returns accepted connectivity as a [netlist](../formats/netlist-format.md)
with `basis: accepted`. Its findings summarize pending updates using this preview's
counts when comparison is available. The exported connections exclude unapplied
schematic wiring changes; board-only pad nets and live reference/value annotations
follow the distinctions in the format guide.

## Initializing accepted state

The command takes the addressed `board` and `expected_revision`, through the same
engine command path as other board edits. Every board-eligible component must have
a supported pinned physical assignment or an existing compatible legacy marker.
Unplaced components excluded from the board need no package. An excluded component
that is already placed is adopted with its actual physical package, so initialization
preserves that predecessor until a reviewed update removes it.
Missing choices, incompatible mappings and stale targets fail without changing
the project. Initialization is one undo step; a repeated invocation is a no-op
and does not accept subsequent schematic changes.

Without an enabled baseline, existing deletion and file-encoding behavior is
preserved. Once enabled, deleting a component through single-symbol, group or
sheet deletion removes its live schematic representation but retains accepted
footprints. Board views render those footprints using historical component
fields when the live source is absent. Inspection reports `pending_removals`,
and each retained footprint exposes its `accepted_component` and
`pending_removal` state. No missing live symbol is fabricated for cross-probing.

Reference/value fields follow the live component while it exists. At deletion,
their last visible values become descriptive display metadata for the retained
footprint. This overlay changes neither accepted terminal/package mappings nor
connectivity or source identity, and is not an authority for reconstructing the
captured source schematic. Other physical edits share the immutable baseline
across undo snapshots; the display overlay copies it only when values differ.

Unchanged accepted assignments can still be placed, moved and rotated. Package
selection in baseline mode stages desired intent without changing accepted
geometry. Pending choices must be applied before placement. Pending footprint
removal is not performed by calling initialization again. Ordinary explicit PCB
footprint deletion remains available
and undoable; accepted history and its package assets remain until reconciled.

## Reveal parts from the review

Activate a change message to highlight its affected symbols and existing
footprints in open editors without selecting them for editing. Connection
messages reveal the parts at their ends, not the net itself. A proposed
addition has no board geometry before it is placed. Another schematic pane
can reveal the owning sheet; the pane that opened the review stays on its
original document. The frozen plan remains open and **Assign footprint**
is still a separate action. If the design changes while the applied report
is open, its rows can still be read, filtered and copied. Choose **Review
again** before navigating from a report on the changed design.

## Physical membership and exclusion

This single-board slice forwards all live components except those with
`exclude_from_board`. Population, BOM, simulation and position-file filters do
not change physical membership. Connectivity is resolved across the complete
schematic before excluded terminals are removed from the board input, preserving
connections that meet at an excluded terminal.

With an accepted baseline, excluding a placed component stages a physical removal;
the footprint retains its pose and is marked `pending_removal` until Apply.
Uninitialized legacy boards continue to refuse exclusion of placed components.
Excluded components can retain or change a desired package choice, with the same
live-symbol and pinned-pad validation as other choices. That intent stays saved
with its assets, without becoming a pending physical package change. Apply removes
the accepted physical part while preserving its live excluded choice. Unexcluding
it later proposes an addition using that choice, which remains unplaced after Apply.

## Persisted records

The [current board format](../formats/native-project-storage.md#current-board-records)
stores the optional accepted `baseline` alongside desired `assignments`.
The desired mapping must cover the live component and exact pinned package.
The baseline and placement keep the accepted package and mapping independently.
Inspection reports `pending_update` when the desired package for a board-eligible
part differs from accepted history. Apply or resetting the intent clears that
difference while keeping the same board header.

Historical format 10 requires a baseline, and format 11 requires both a baseline
and pending package intent. Excluded-only choices do not count as pending.

| Baseline field | Meaning |
| --- | --- |
| `format` | `pcbcraft-board-baseline/1`, `/2` for extended mappings, `/3` for retained typed quantities, `/4` for accepted net display names, or `/5` for explicit origin on unnamed one-terminal nets |
| `project`, `board` | Explicit owners; both must match the loaded design |
| `source` | Frozen source `capture_id` UUID and lowercase SHA-256 `content_digest` |
| `components` | Canonical positive numeric ID keys, with historical symbol identity, reference/value, sorted terminal tokens and accepted package |
| `components.<id>.primary_quantity` | Optional exact native quantity in baseline/3, used to display a retained part's value after deletion; older/untyped history keeps stored text |
| `nets` | Canonically ordered accepted component/terminal groups and authored names; these are historical membership, not persistent net IDs |

Each physical package keeps its pinned library/item/revision and exact
terminal-to-pad mapping. A legacy marker has a null library and its explicit
two-pad mapping; it cannot become an unplaced catalog package by implication.
Historical component records need no live schematic placement or installed symbol
library to validate their accepted terminal set. When the exact symbol identity and
revision are still live, their terminal sets must agree. Physical assets remain pinned
while any placement, assignment or accepted record references them.

Proposed inputs may have unresolved package choices so a preview can report
blockers; persisted accepted board records require a package for every component.

The baseline has at most 4096 component records with at most 1,024 terminal tokens
per component, within a 16 MiB serialized bound and the existing project/document
budgets. Validation rejects duplicate/noncanonical numeric keys, foreign owners,
unknown or multiply assigned terminals, invalid capture addresses and incompatible
package mappings. Named single-terminal groups can retain their display names;
unnamed isolated terminals are not stored as connections.

Source capture hashes the complete canonical pre-Apply bundle, including prior
accepted history and current desired intent. The new capture is attached only
after hashing, so it is not self-referential. Hash documents in sorted path order,
beginning with
`pcbcraft-board-source-bundle/1` followed by a NUL byte. Each document contributes
its UTF-8 path byte length as unsigned 64-bit big-endian, path bytes, document
byte length with the same encoding, and exact document bytes. A fresh capture
UUID distinguishes byte-identical sources captured from different allocation
histories. The source address does not promise that a full historical schematic
snapshot remains available; the retained baseline supplies the information needed
to inspect the accepted physical state.

## Following slices

The engine normalizes all-sheet connectivity to stable component/terminal
addresses without persisting every derived net as a stable ID. The native review,
unplaced-part handoff and ratsnest use that accepted state; routing and
manufacturing readiness remain separate milestones.

Broader design boundaries are recorded in the [circuit instance contract](../design/circuit-instances.md#package-intent-and-physical-acceptance)
and [storage design](../design/multiboard-storage.md). Repeated circuits, multiple boards,
partial-use assignment and general net rules are not implemented by this foundation.
