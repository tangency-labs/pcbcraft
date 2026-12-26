# Intentional no-connect markers

This work implements intentional pin and wire-end termination for #285 and #82.
A marker records that one actual part terminal or physical open wire end is
intentionally unused. It is independent of the library's `no_connect` electrical type, terminal-to-pad mappings, net identity
and physical board state. The electrical graph continues to come from wiring,
named anchors and hierarchy; a marker never disconnects a wire or suppresses
other checks.

## Accepted interaction scope

The [owner-requested acceptance requirements for #298](https://github.com/tangency-labs/pcbcraft/pull/298#issuecomment-6843727753)
extend #285 to physical wire-end intent, ordinary selection/Delete, and blocking
new wire attachments at placed marks. Dragging a wire-end X reuses the existing
endpoint reshape gesture; broader junction-editor work remains with #82.

The same native verification exposed missing selected-wire/group keyboard movement
and conflated Move/Grab behavior. M moves selected owners and routes, disconnecting
only contacts outside the selection; G retains external attachments. Internal
selected contacts and marker ownership survive both operations. Group selection
continues to represent whole wire routes. These are the required integration
behaviors for this PR, with ordinary shared commands, cancellation and Undo/Redo.

## Identity and edits

Each part instance owns sparse intent keyed by its exact logical terminal token,
with the electrical type captured when the intent is authored. The component ID
is the existing stable part-instance address used by wires and package mappings.
Coordinates, reference text and pin array positions are not identities. Every
placed appearance of the same logical terminal displays the same marker, using
the placement's resolved terminal position. Moves, rotations and placed-symbol
mirrors therefore require no separate marker transform. Removing an
appearance can leave an addressed missing-appearance finding until the intent
is removed or the unit is placed again; deleting the whole part deletes its
owned intent through the ordinary retirement path.

The shared set/remove command requires an expected revision. Adding intent
requires a live, placed terminal, while removing retained intent does not
require the terminal to remain compatible. Repeating an unchanged action is a
no-op. Marking a terminal that already carries intent is also a no-op, even
when its appearance is gone or its type has changed: the captured type stays
and the check keeps reporting it until the mark is removed and authored again. Marking an already connected terminal records the user's stated intent
and reports the conflict; it does not alter the graph. Undo/redo restores intent
with the owning part. Whole-part clipboard captures retain unresolved intent too;
partial-unit captures retain only intent for terminals in those units. Duplication
remaps the owning part through the existing component-ID mapping.
Hierarchy capture qualifies that intent across the complete selected subtree;
its internal sheet-by-sheet remapping preserves the resulting part records,
including intent owned by later units and unresolved records in a whole-part copy.
If a partial copy contains intent for an unknown terminal, resolve that intent or
copy all placed units; the engine refuses to guess which unit owns it.

Wire-end intent belongs to the live junction at a physical degree-one endpoint,
using its project-unique `junction-N` identity. It follows moves and fresh-ID
clipboard copies, including root routes and descendant sheets in a hierarchical
copy. Deleting the last owning wire removes the marker; Undo restores both.
New wires cannot start, finish or join at a marked pin or wire end, and a bus
entry's wire end cannot be placed or moved there. Remove the X before wiring
there, including with W, endpoint drops or MCP. The same rule
checks exact model positions, so coordinate and wire/at targets cannot bypass
intent. Existing wires may still move with their marked owner. Route healing
cannot silently drop or retarget a marker to accept a new connection. A net
name elsewhere on the net does not terminate its physical open end. An exact
named contact at an unmarked endpoint already supplies an electrical termination.

`schematic.set_no_connect` takes `target: {part, terminal}` or
`target: {junction: "junction-N"}`, plus `marked` and `expected_revision`.
A `targets` list of the same objects replaces `target` for a bulk edit: it is
all or nothing and one Undo step (see [board and schematic
commands](../automation/board-commands.md#intentional-no-connect-targets)).
`schematic.check_no_connects` is a read-only project query,
including when MCP requests `inspect:false`; both commands use project-owned
terminal or junction addresses. GUI and MCP share the same engine edits and
check implementation. The check is also the first rule of the ERC rule registry:
`schematic.run_erc` evaluates it with the same finding keys, and
`schematic.check_no_connects` evaluates only that rule with its original response.
`schematic.run_erc` leaves out findings that an [ERC waiver](erc-waivers.md) accepts;
`schematic.check_no_connects` ignores waivers and reports them.
The second rule, `bus`, checks bus names and bus entries; see
[bus wires and entries](net-labels.md#bus-wires-and-entries).
The remaining rules are `hierarchy_pairing`, `undriven_input`, `multiply_driven`, `pin_conflict`,
`voltage_rating`, `capacitor_polarity`, `no_connect_pin_connected` (reporting an error when a pin
whose effective type is `no_connect` is connected to any net, which a marker never suppresses), `net_names`, and
`label_names`. Both `no_connect` and `no_connect_pin_connected` use
the selected alternate pin function's electrical type when one is selected and
the primary library type otherwise.

## Native format review

Project/19 introduced a nonempty `no_connects` list on affected component
records. The current project format keeps that vocabulary. Each item contains
a terminal token and its captured electrical type, sorted by terminal.
The first marker adopts the existing board-folder and single-use occurrence
metadata, following the net registry's transaction precedent. Project/19 can
carry either existing instance vocabulary, depending on whether a net registry
exists. It adds no parallel instance home or derived connectivity records.
Sheet/8 introduced the `no_connect_ends` array. The
[current sheet format](../formats/native-project-storage.md#current-sheet-records)
stores live junction IDs in ascending order when there is wire-end intent.
It composes with mirrored placements, field appearance and generated contact-leg
provenance. Sheet versions before /8 reject the field, and cross-sheet or unknown
endpoint IDs are invalid. Removing the last wire-end flag omits the array.

Older headers must reject the new field, and the diagnostic single-document
encoder must refuse to drop it. Explicit null, empty or duplicate records,
malformed tokens and unknown fields are invalid. Retained records whose terminal
is missing or has changed type remain inspectable as unresolved intent rather
than silently retargeting. Folder and archive readers use the same native codec;
projects without markers omit the field and keep the current project format.

## Checks and presentation

The intent check returns source revision, stable rule/address keys and navigable
terminal/sheet positions. It distinguishes valid intentional disconnection,
unmarked unconnected terminals and dangling wire ends, connected marked targets,
missing targets and incompatible electrical types. The **Analyze → ERC** dialog shows
the session's ERC report, the same one MCP reads (covering no-connect markers,
bus names and entries, unmatched hierarchical labels, connected library
`no_connect` pins and multiple authored net names), and hides
its rows once the schematic changes until it is rerun. It does not claim the
complete type-conflict or power-driver checks tracked by #47, or incremental
scheduling under #245/#243.
Marking a wire end suppresses only that endpoint's `dangling_wire` warning;
`no_connect_not_dangling` reports retained connected ends from older projects. Normal netlist inspection
and physical board DRC continue to describe the actual connectivity.
There are at most 1,024 marker records per part and 4,096 per project. All
transactions, including compound pastes, validate these limits before publication.
Reports count every marker and finding but retain at most 256 detailed records
of each kind, with an explicit truncation flag and project/revision authority.
The UI shows that limit when reached. Marker-specific latency and large-design
ERC scheduling budgets are unmeasured; this focused reference does not certify
the responsiveness targets in the [performance guide](../testing/performance-testing.md).

Markers participate in the ordinary disposable selection model. Click an X,
combine hits with Shift/Ctrl, or include it in a window/crossing selection or
Select All. The No connects filter is independent of symbol and wire filters.
Delete/Backspace and context Delete remove selected intent atomically, without
removing its electrical owner; Undo/Redo restore the exact marker records.
Selection itself does not edit the project or create history. Dragging a
wire-end X stretches its attached routes through the ordinary junction edit,
retaining marker identity and selection. A free drop moves the termination;
Escape or a connection drop leaves the model unchanged. Pin marks follow their
symbols. Copying or translating an explicit group still requires each selected
marker's owner, because an X has no independent coordinate and cannot be left
detached. Markers also travel implicitly with copied owners. Q/Capture activation
and successful placement release the previous active selection, selected wire
segment and projected counterpart highlights. Normal marks use a dedicated blue canvas
token; selected outlines and red conflicts remain distinct.

The placed mark is an X centered on the attachment, with no added lead. Q and
the Capture tool use a larger X cursor in place of the arrow and snap to a pin
endpoint, the drawn pin lead, or a nearby open wire endpoint. Empty-space and
wire-interior clicks cannot author detached markers. The schematic marker is
original domain geometry. Controls and report surfaces reuse the pinned Craft
toolkit through chrome.

In selection mode, marked endpoints are excluded from automatic wire targets
throughout the magnetic radius, not only over the X strokes. Hover and fast clicks
there do not preview or start wires. Explicit Wire mode shows a blocked cursor
and rejects the click without changing the draft's starting point or the model.
The immutable model policy is captured once per engine edit or view target-cache
revision and reused for both source/destination checks and merges.
Interaction follows the published
[KiCad schematic editor manual](https://docs.kicad.org/10.0/en/eeschema/eeschema.html)
for intentionally unused pins; no implementation source, artwork or external
fixture is used.

## Verification brief

Exercise a multi-pin device, both shared and distinct multi-unit terminals,
add/remove/no-op, invalid and stale edits, direct and named connections, missing
unit appearances, incompatible retained intent, moves/rotations, duplication,
flat/hierarchical clipboard and undo/redo. Check exact folder/archive reopen and
stable bytes after migration, including projects with a net registry. Use real UI
input and rendered wide/narrow views in both themes. Mirror regressions cover
both axes at every quarter turn, marker drawing and picking, undo/redo and exact
folder/archive reopen with pin intent and mirrored placements.

Wire-end regressions additionally exercise nearby GUI picks, every rotated and
mirrored pin lead, report Show/Remove, invalid interior clicks, native Save/Open
completion, repeated save bytes, named-net endpoints, endpoint moves, later
connections, deletion, rotated flat copies and hierarchical copies. Native storage
recovery tests combine pin and wire intent, with and without a board/net registry.
Physical DRC findings and the actual netlist must remain unchanged by marker edits.
