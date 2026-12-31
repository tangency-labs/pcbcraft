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

The dialog groups the report into **Errors**, **Warnings**, **Changes** and
**Details**. Each heading shows a count. Collapsing a group leaves its selection
intact. Use **Place new footprints after updating** to start placement on Apply
when no differences remain.
Legacy net renames and origin updates start checked like other changes. Uncheck a change
to leave it for the next review. Rows that would leave invalid connections or
mappings if separated share a checkbox choice. Missing packages and pad-override
conflicts skip the affected changes without blocking independent checked changes;
**Update PCB** stays enabled while at least one unblocked change remains checked.
A checked removal of a locked footprint refuses the whole update and names the
footprint; uncheck it to apply the rest. A package replacement keeps the footprint's lock.
Missing-package errors show **Assign footprint** without a checkbox. To highlight affected parts
without changing the plan, use **Reveal affected parts** on a selectable row or
activate the message on other rows. **Copy report** copies the complete report,
including collapsed groups. Closing the dialog cancels the preview without
authoring changes.

Assigning a package returns to the review. If you had unchecked any changes,
choose **Review again**. This checks unblocked rows again, so uncheck any changes
you still want to defer before applying the refreshed plan.
Compatible terminal and pad numbers are preselected, including named terminals;
revision-qualified library data handles known alternative numbering. Existing mappings for the
selected package take precedence, and every default remains editable. Terminal
functions stay visible beside the controls.
After Apply, the dialog lists the remaining differences so you can read or copy
them. Accepted changes disappear from this report. Deferred or blocked changes
remain, with reasons for blockers. Choose **Place footprints** to place the
accepted footprints, or **Review again** for a new selectable plan. If the
comparison is unavailable, the dialog says why.
With the placement option on, the dialog closes and the cursor tool starts at
once only when no differences remain and a footprint is ready to place.
Reference/value fields remain shared project data. Group transfer and selective
field synchronization are not options in this dialog. It does not remove locked
footprints.

Use **Relink by designator** only to recover lost part IDs. It is off whenever
the dialog opens. Changing the option starts a fresh preview and resets earlier
checkbox choices and removal confirmation. Review the proposed relinks before
applying them.

**Update PCB** accepts the captured plan. When automatic placement starts, it
opens PCB layout in the originating pane and accepted footprints follow the
cursor together in an initial spaced grid. Click to place, **R**/**Shift+R** to
rotate, or **Esc**/right-click to cancel.
The canvas click makes one atomic group-placement edit; cancelling retains the
accepted assignments without placing them. Reopen Update PCB and choose
**Place footprints** to resume unplaced work, including after save/reopen. If
unchecked changes are still pending, this action places only accepted footprints
and does not apply any remaining changes. Existing placements remain fixed.
The initial arrangement is not a clearance or manufacturing check. A group too
large to lay out from the board origin without crossing the board coordinate
range starts centred on the origin instead; the click still places it only where
it fits.

External edits or a replaced preview still require **Review again**. Re-review
stays within the same opening and original document; reopening or replacing the
source requires a fresh dialog. Closing the dialog cannot revoke another client's
newer preview. A stale canvas group, focus loss or switching documents cancels the
disposable placement without changing authored geometry.

`pcb.place_assigned_footprints` exposes the same atomic placement to live/headless
MCP. Pass explicit `components` (unique canonical IDs in placement order), `board`,
`x_nm`, `y_nm`, optional quarter-turn `rotation` and `expected_revision`. The engine
resolves pinned geometry, sizes each grid column and row by its own largest footprint
(its pad copper, and the full stroke width of its graphics and user layer artwork)
with a 2 mm gap and validates every
assignment and final origin before committing. Already placed, excluded, pending,
unknown or duplicate components refuse the whole group. The engine's disposable
`Session::preview_footprint_placement` uses that same candidate builder without
altering history or consuming an update preview token.

## Confirming removals

The board allows **10** checked part removals without confirmation by default,
regardless of board size. Open **Removal limit** in Update PCB, enter the number
of parts to allow and choose **Save removal limit**. This is a separate undoable
board edit and starts a fresh review. Recheck your choices before applying.
Zero requires confirmation for even one removal. Set 10 to restore the default.

A non-default limit requires [board format 102](../formats/native-project-storage.md#removal-limit),
even in desktop recovery snapshots or browser recovery entries taken before Save or Download.
Before switching to an older build, recover and save unsaved work in a compatible build (on
desktop, or copy the recovery files elsewhere; in the browser, keep a verified `.pc` download).
**Keep for later** does not protect desktop entries from automatic cleanup, and listing browser
recovery entries can prune unlocked entries older than 14 days or outside the newest 8.

Above the limit, review each reference and part ID and check **Confirm part
removals**, or uncheck changes until the count is at or below the limit. Changing
the selection clears confirmation. A shared choice can remove several parts;
blocked and unchecked choices, net changes and relinks never count. Confirmation
does not bypass locks, blockers or relation consent.

For MCP, `pcb.set_removal_limit` takes `expected_revision`, optional `board` and
`limit` (integer 0–4294967295). `pcb.preview_update` reports `removal_safety`
with `limit`, `accepted_parts` and `parts`. Each selected removal has its accepted
`reference`, canonical `part_id` and `choice`. Preview exclusions are already
omitted from this list. If you further narrow the selection on `pcb.apply_update`,
ignore entries whose `choice` is in the additional `exclude_changes`. When the
remaining count exceeds `limit`, Apply refuses without `confirm_removals: true`.
Show that list to the user before requesting confirmation. `can_apply` describes
blockers, not consent. A refusal leaves the plan available for a retry.

## Preview and Apply

Stable IDs always win. In recovery mode an accepted part whose ID is missing
from the live project can pair with a board-eligible live part not already in
accepted state. The designator must match exactly (including case), be unique
on both sides and have no `?` placeholder. The pinned symbol revision must
match, and the accepted terminal set must equal the live symbol's pin numbers.
If the terminals differ, even at the same symbol revision, the preview lists an
addition and a removal instead of a relink. Any explicitly chosen package and
mapping must equal the accepted ones. A native Part with no selected package
remains an ordinary addition with a missing-package blocker; recovery does not
override that choice.
Recovery requires pinned packages and captured net display names and does not
guess between duplicate matches. A `relinked` change gives
`previous_part_instance` and the live `component`; its accepted metadata is
shown under the live component key for comparison. Changes to connectivity,
net origin or authored names that touch that link share its choice. If only
the displayed name changes, uncheck the paired net removal and addition (or
pass their shared ID in `exclude_changes`) to repair the link and leave the
rename for later. Apply retains the existing footprint ID, pose,
package, lock and board-local geometry, and adopts the new schematic address.
An accepted relink also restores a missing package assignment at that address,
whether placed or unplaced; deferred links keep their prior state.
The accepted links use the existing saved records; the recovery option itself
is not saved.

`pcb.preview_update` takes `board`, `expected_revision`, and optional
`remap_choices`, `exclude_changes` and `relink_by_designator` (default `false`). It freezes the
current authored input and returns `board_update_preview` with an opaque
`plan_token`, captured source identity, complete component/connectivity changes,
and package or pad-override blockers. It changes no project bytes, revision,
dirty state or undo history. This query returns its requested data even when MCP
uses `inspect:false`.
Ordinary project inspection includes a smaller cached-preview summary.
`can_apply` means the entire preview is unblocked, including for a no-op.
`change_choices` parallels `changes.components`, then `changes.removed_nets`, then
`changes.added_nets`, then `changes.promoted_nets` (when present). Each entry has a positive `id` valid only within this plan;
rows with the same ID are one choice. A `blocked_by` component ID links to a
blocker in the report, such as a missing package or pad-override conflict.

For UI automation, report handles ending in `:row:<index>:choice` identify
visible checkboxes. A missing footprint has an assignment action without a
checkbox, so a list with no disabled choices can still have blockers. Read
`changes.blockers` from the preview for the complete list. The status line
counts each selected or applied choice ID once, even when it spans several rows.

When `exclude_changes` is passed to `pcb.preview_update` with unique choice IDs,
the preview still reports the full `changes` and `change_choices`. A checked
candidate can include `candidate_digest` and `intent_digest` for the selected
subset. The preview omits `relation_detail` when there is nothing to disclose.
A board without relations or remap choices can defer preparation until Apply;
that preview and a no-op preview excluding every choice include neither relation
details nor digests.
Nets compare by membership, authored names, origin and the name the board shows.
A baseline saved before `/4` shows each net under its smallest authored name, so a
named net whose membership is unchanged is not proposed again after reopening.

Boards saved before `/4` store no generated names, and before `/5` no origin for
an unnamed net with one terminal. When nothing else differs, the preview lists such
a net in `changes.promoted_nets` instead of as a removed and an added net. The list is
left out when it is empty. Each
entry has the `terminals`, the name shown now (`from`) and after Apply (`to`), for
example `R1.1` → `Net-0001`. `records_origin` is present when the accepted origin of
a one-terminal net is unknown: it is the origin in the current schematic, and it is
recorded only by Apply. The dialog shows these as **Rename net** rows. Net identity
and routing stay as they are. A changed connection or authored name is still listed
under `removed_nets` and `added_nets`.

`pcb.apply_update` takes the same board, current `expected_revision` and the
preview's `plan_token`. It revalidates the immutable input, constructs the complete
physical candidate, checks native document budgets and publishes the candidate
with its matching baseline in one undo step. Unchanged footprint IDs, positions,
rotations, setup and board graphics survive. Added parts remain unplaced with
accepted assignments.
Preview selects all unblocked choices by default and discloses their relation
effects when available. If a blocker exists and the default subset fails relation
checks, the report stays available so you can defer more rows. Apply accepts
the previewed selection when valid, including any subset already
bound to the token.

When the preview has no blockers, omitting `exclude_changes` and passing `[]`
are equivalent. When it has blockers, Apply would leave the blocked rows
pending, so it applies only with your consent: name `exclude_changes` on
`pcb.preview_update` or on `pcb.apply_update`. An empty list is enough; it
defers only the blocked rows. If both calls omit it, Apply refuses with the
blocker's message, changes neither the board nor the revision, and keeps the
token, so you can apply again with `exclude_changes`. The **Update PCB** dialog
always sends its checkboxes, so it applies the checked unblocked rows. If every
change is blocked, Apply refuses and keeps the report open.

The Apply reply includes `board_update_result`, for example
`{"complete": false, "remaining_changes": 1}`. `complete` is true when no
preview row was left pending. `remaining_changes` counts the rows Apply left
blocked or excluded; `board_update_residual` lists them. Pass unique choice IDs to exclude more rows. Apply adds
these exclusions to the preview's exclusions; repeating an ID from the preview
is harmless. To restore a deferred row, request a new preview. Explicitly
excluding all remaining choices succeeds as a no-op: it consumes the token
and changes nothing. Unknown IDs are
refused. On a board with relations, a partial Apply requires `accept_loss` and
`confirm_remaps` matching the subset's losses and remaps when that subset has
relation effects. If deferring a change restores the original reference and
binding, Apply ignores a staged `keep_lost`, `correspond`, or `repick` of that
same reference. A fresh preview still rejects those redundant choices.
Apply accepts matching IDs already disclosed by the current preview. If the
subset introduces undisclosed losses or remaps, Apply refuses it. Preview
that subset with `pcb.preview_update` (`exclude_changes` and any
`remap_choices`) and apply with its disclosed consent IDs. Any accepted removal
of a locked footprint refuses the whole Apply with the footprint named, without
partial changes. Skipped package choices remain pending and skipped connectivity
remains unchanged. A partial acceptance records the source of the proposal, not an assertion that the entire
proposal was accepted. A no-op consumes the token without changing bytes, history,
accepted capture identity or revision.

The reply also includes `board_update_residual`. The engine compares the
committed board with the current schematic and package intent, using the applied
preview's relink option. A successful comparison has `status: "compared"`,
`change_count`, `changes` and `component_details`. The count covers component and
net rows, including `promoted_nets`, but not the blockers that explain them. It
is zero when the board matches the schematic. The report is read-only: it has
neither a plan token nor choice IDs. If the comparison cannot be returned, it has
`status: "unavailable"` and a `reason`; Apply has still succeeded. Request a fresh
preview to review or apply anything further. Live and headless MCP return the
same report. Set `inspect` to `false` to omit the full project inspection on a
large design. If the combined live reply exceeds the transport limit, it returns
the revision and both reports with `inspection_omitted: true` instead of the full
inspection.

A partial Apply can be refused on an older board if it would mix net records
with and without saved display names, or keep an unnamed one-pin net with no
recorded origin while adding another with an origin. The board is unchanged.
Choose legacy net renames together with any net replacements and additions that
require stored names, or defer those rows together. The same rule applies to
origin updates and new unnamed singleton nets. Independent footprint changes
can still be applied separately. To upgrade everything at once, resolve
blockers, check all changes and apply the whole update once to record
net names or origins before selecting individual changes again. For MCP, omit
`exclude_changes` to apply the whole update; a blocked update is then refused
instead of being applied in part.

A partial preview or Apply is also refused without changing the board if keeping
deferred removals alongside accepted additions would exceed the board baseline's
capacity limits (at most 4,096 parts or 262,144 nets). Include enough pending
removals (resolving any blockers on them) or defer corresponding additions so
the combined baseline stays within those limits, or apply removals before
accepting the new additions.

Update PCB keeps a placed-pad override when a newer revision of the same
footprint leaves the pad definition, its terminal assignment, and footprint
process defaults unchanged. The preview lists overrides that cannot carry
forward as blockers, marks only the affected component's choice group as
blocked, and skips it during selective Apply while keeping **Update PCB**
enabled for any independent checked changes. A pad-override conflict disables
**Update PCB** only when no unblocked checked choices remain. Reset the listed overrides in **Pad Properties**
and preview again to apply the affected replacement. MCP clients receive the
same conflicts in `changes.blockers` as `pad_override_conflict` entries with the
component and footprint IDs and the affected pad numbers.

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

## Swap eligibility

A pinned [symbol definition](../libraries/symbol-schema.md#pin-and-gate-swap-groups)
can declare interchangeable logical pins and gate units. Eligibility checks
refuse exchanges outside the declared groups. They do not change board nets,
accepted state or the Update PCB dialog. Applying and back-annotating the swap
remain separate work.

## Reveal parts from the review

Use **Reveal affected parts** on a selectable change row, or activate the
message on non-selectable rows. The dialog shows each affected symbol’s sheet
and coordinates, along with its PCB position or **Not placed on PCB**.
The same action highlights the affected symbols and existing
footprints in open editors without selecting them for editing. Clicking a
selectable change row's text toggles its checkbox instead. Connection
messages reveal the parts at their ends, not the net itself. A proposed
addition has no board geometry before it is placed. A proposed relink shows the
footprint it would recover; if Apply skips that relink, the applied report still
shows it. Another schematic pane can reveal the owning sheet; the pane that
opened the review stays on its original document. The frozen plan remains open and **Assign footprint**
is still a separate action. If the design changes while the applied report
is open, its rows can still be read, collapsed and copied. Choose **Review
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

## Renumber by board position

Open **Layout → Board → Renumber by position…** from the PCB workspace, or
**Renumber by position…** from the board's Project Browser context menu. A
separate **Renumber by Position** preview lists one row per change in aligned
**Before** and **After** columns, with internal component, footprint, sheet and
symbol IDs collapsed under **Details**. **Cancel** discards the preview without
changing the design. **Apply** updates shared references in one undo step.
Editing a single placed reference in Properties (including **Rename…**) remains
separate. Moving printed text or overriding it does not change a part reference.

Numbering starts at 1 for each symbol definition's reference prefix and continues
across both sides. Top precedes bottom. On each side, sort footprint origins by
increasing board Y, then increasing X within an exact Y row, then numeric footprint
ID. Neither position nor printed text identifies a part: the addressed board's
placements must map to live component IDs and compatible terminals and pads.

This whole-board operation refuses missing counterparts (including board-only
placements), pending removals, duplicate references, incompatible mappings,
changes to locked designators and outstanding forward updates. Resolve those
first. Swaps are allowed when the final references are unique. An existing
accepted baseline follows reference and derived net display changes only; no
package, connectivity, placement, routing or artwork edits are accepted here.

For automation, call `pcb.preview_reference_renumber` with the explicit `board`
UUID and `expected_revision`. Review `back_annotation_preview.changes` and pass
its sibling `token`, the same `board` and the same `expected_revision` to
`pcb.apply_reference_rename`. The token covers the saved input and ordered
review, not just the revision number. After an edit, preview again. Discarding
the token cancels the proposal. An empty batch adds no history or saved changes.

## Preview a reference rename from the board

Select a placed reference on the PCB and choose **Rename… → Preview rename** in
Properties. The preview shows the current shared reference and the proposed
replacement without changing the design. **Cancel rename** discards the proposal;
**Rename part** remains the existing direct shared-field edit, not an Apply
operation for this preview.

`pcb.preview_reference_rename` takes an explicit `board` UUID, placed `footprint`
ID, proposed `reference`, and `expected_revision`. It returns `revision` and
`back_annotation_preview` with `board` and `changes`. An unchanged reference
returns no rows. A change returns one `kind: "reference"` row with `part_instance`,
`footprint`, `before` and `after`. The placement's stable part-instance identity
is the link to the schematic. Printed silkscreen words and historical display
labels are not alternate references. The command refuses unknown targets, stale
revisions, board-only footprints, footprints pending removal, and invalid or
already occupied references.

The preview does not replace the cached forward review, consume an Apply token,
or change saved bytes or undo. It is available through live and headless MCP,
even with `inspect: false`. It handles one explicit reference proposal; bulk
renumbering, selectable Apply, value/field/package/population proposals and
connectivity changes are not part of this preview.

## Following slices

The engine normalizes all-sheet connectivity to stable component/terminal
addresses without persisting every derived net as a stable ID. The native review,
unplaced-part handoff and ratsnest use that accepted state; routing and
manufacturing readiness remain separate milestones.

Broader design boundaries are recorded in the [circuit instance contract](../design/circuit-instances.md#package-intent-and-physical-acceptance)
and [storage design](../design/multiboard-storage.md). Repeated circuits, multiple boards,
partial-use assignment and general net rules are not implemented by this foundation.
