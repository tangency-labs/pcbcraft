# Persistent net identity

Design recorded November 8, 2026; related work:
[#77](https://github.com/tangency-labs/pcbcraft/issues/77),
[#42](https://github.com/tangency-labs/pcbcraft/issues/42) and
[#122](https://github.com/tangency-labs/pcbcraft/issues/122).
This policy applies to schematic-only, single-board and multiboard projects.
The [implemented single-board/schematic-only registry](../formats/net-registry-storage.md)
covers persistent net-owned numbers and IDs, bounded anchors, reconciliation and
explicit ambiguity resolution.
The [assignment slice](../formats/net-class-assignments.md) adds saved classes and origins.
The broader multiboard, system and authored-rule contracts below remain
design work; the [path to the net registry](net-registry-path.md) orders those slices.

The electrical graph remains derived. The registry gives future reviewed board updates and authored rules stable
targets without making a second source of electrical connectivity. Wiring,
ports, labels and explicit system connections still determine the graph.

## Storage and addresses

Each board's `instances.json` owns its logical `net_registry`, including stable
net IDs, primary and fallback anchors, lineage, explicit net/class bindings and
unresolved reconciliation records. Its physical `board.json` owns that board's
accepted net/terminal baseline and pending physical removal information.
`project.json` owns the schematic-only registry under
`schematic_instances.net_registry`, plus a distinct system registry for system
connections when required. System continuity does not merge the separate board copper-net records.

Every meaningful net receives a persistent identity and presentation number when
created by an electrical transaction. A meaningful net has supported logical
connectivity or an authored electrical name; bare unused pins and anonymous
one-pin/orphan stubs do not receive competing identities. Numbers belong to the
net, so a surviving net keeps its name when a component is renamed or deleted.

Compatibility projects remain read-only during Open, inspection and unchanged
saves. Their first topology edit adopts the numbers shown by the before graph,
then reconciles the edited graph in the same transaction. Physical board baseline
acceptance does not itself promote legacy derived nets. Exports can still capture
revision-scoped derived addresses when opening those older projects.

A persisted registry record stores one primary anchor and at most three fallback
anchors: four anchors total, independent of net size. It stores no full or
canonical endpoint-membership list. Lineage/reconciliation records refer to
source snapshots, affected stable targets and resulting identities rather than
serializing another complete current netlist.

A registry address includes project, schematic/board/system scope and net ID. Anchors
use stable component terminal, label/port or junction identities, never display
names or coordinates. The immutable before/after graph provides transient
membership during an edit. If stored anchors vanish but there is one meaningful
continuation, choose a replacement from that continuation and store the bounded
result. If several continuations remain unanchored, expose the ambiguity.
A missing anchor is not permission to reconstruct a net from an unbounded saved
fallback list. Validate stored anchors against the graph before adoption.

Adding or disconnecting a non-anchor terminal does not refresh the fallback list
or rewrite the registry merely because membership/revision changed. Remove a
vanished fallback when necessary, but do not refill or sort the list on every
wire edit. Only anchor/binding/lineage changes modify the persisted record.

### Choosing and retaining the primary anchor

At creation, use a single explicitly selected identity anchor when present.
Otherwise apply fixed kind priority: named electrical label, hierarchical port,
component terminal, then authored junction. Select the lowest canonical key in
that order, and at most three additional distinct keys as fallbacks. Persist the
chosen primary and fallback order once. Adding a lower-sorted endpoint later
does not replace them. This tie-break assigns identity, not electrical privilege
or permission to retain a relationship constraint.

### Canonical anchor key encoding

Compare keys lexicographically as bytes with this fixed field order: kind tag,
project UUID, scope tag, scope UUID, occurrence UUID, numeric object ID, terminal
token length and token bytes. Kind tags are `0x01` label, `0x02` port, `0x03`
component terminal and `0x04` junction. Scope tags are `0x01` board, `0x02`
system and `0x03` schematic-only. System and schematic-only scopes use the project
UUID as scope UUID; their different tags prevent aliasing. No fake board UUID is
allocated for the schematic scope.

Encode tags as one byte, UUIDs as their 16 raw RFC-order bytes, every numeric
object ID as unsigned 64-bit big-endian, and token length as unsigned 32-bit
big-endian followed by the exact UTF-8 bytes of the opaque logical terminal ID.
A component-terminal key uses its physical component ID and a zero occurrence
UUID because its identity spans symbol units. A sheet-owned label/port/junction
uses its occurrence UUID and local object ID, with a zero-length token. Validate
these forms; do not locale-sort, normalize opaque IDs or compare rendered ID
strings. Numeric 9 encodes as `0000000000000009`, before numeric 10 encoded as
`000000000000000a`. A library declaring numeric terminal identity must encode it
as numeric data rather than silently treating display pin text as that identity.

Codec test vectors must cover 9 versus 10, UUID ordering, empty versus populated
tokens, all kind/scope tags and component terminals represented on different
sheets. Identical keys are one anchor, not distinct fallback entries.

If the primary is removed, retain the ID on a unique meaningful continuation and
use a surviving fallback in that continuation when available. If none survives,
choose a new primary from that continuation using the canonical creation rule;
record it and at most three new fallbacks in the same transaction. Do not require
a historical fallback to exist before retaining an otherwise unique continuation.
If several meaningful branches remain without a unique anchored or named continuation,
expose the ambiguity. Any user
resolution becomes stored state rather than being repeated on reopen.

Keeping the net ID does not authorize keeping relationship constraints by
accident. On every relevant membership change, revalidate differential partners,
matching groups and other relationship constraints on the continuation as well
as new branches. Preserve a relationship only when its type-specific continuity
check proves that its intended endpoints and partner still agree; otherwise
retain it as pending review. The numeric/UUID survivor alone is never evidence.

A net's name is not part of its identity record. Authored names come from its
labels, hierarchical labels and power symbols, so deleting the last of them
leaves the continuation with its generated name. Removing a label anchor is an
ordinary anchor loss: the unique continuation keeps the ID under the rule above.
Edits that leave a named net unnamed report it as `net_names_lost`; see
[removing the last label](../schematic/net-labels.md#removing-the-last-label).

## Ordinary edits and disconnected terminals

Moving geometry, renaming without changing connectivity, and a one-to-one
continuation preserve the net ID and its valid assignments. Connecting a new
previously unconnected pin to an existing net is a continuation, not a merge
with a fictional singleton net.

A bare unconnected terminal is an unconnected endpoint, not a competing net
for split/merge reconciliation. Disconnecting one pin from a classified network
therefore retains the remaining connected network's ID and class. The pin's
unconnected state is available to ERC, inspection and any terminal-specific
constraints, without forcing a net-class decision. If that pin was the primary
anchor, the sole meaningful remaining network keeps the old identity and adopts
a surviving fallback, or a canonically chosen replacement when no fallback
survives, in the same recorded transaction.

For reconciliation, collapse wire segments, bends and unnamed degree-two
junctions to endpoint connectivity. A meaningful network has at least two logical
component terminals, an authored electrical label/port defining a net, or a
constraint explicitly targeting a standalone endpoint/network. One terminal
with only an unnamed dangling wire stub and otherwise anonymous junctions is
still a lone unconnected terminal. A zero-terminal unnamed stub is orphan wire
geometry. Neither becomes a competing net just because the graph has edges.

A class binding on the original multi-terminal net does not turn every detached
pin into an explicitly constrained singleton. Terminal-specific constraints are
still validated separately. Thus deleting a middle segment that leaves one pin
and an anonymous stub preserves the meaningful remainder's identity and class.

An intentionally named singleton or a singleton with explicit authored net
constraints remains an authored net. Such intent cannot be discarded under the
unconnected-terminal rule. Likewise, a split into two connected branches needs
the actual split policy below. Ordinary disconnects must not be reported as
unresolved merely because the old registry contained that terminal.

## Splits and merges

When a net splits into several meaningful networks, the branch containing its
surviving primary anchor retains the old ID. Other branches receive fresh IDs
and lineage to the source net. If there is only one meaningful continuation,
it retains the ID even when the primary anchor is among the detached bare
terminals. If the primary anchor is lost and several branches remain, the one
branch that still carries the net's authored name (its surviving same-name
labels, ports or power symbols) retains the ID, before any fallback is
consulted: fallbacks are not refreshed when labels join, so a lone fallback can
be the pin that left with the deleted label. Deleting the primary label of a pin
that stays wired to other parts therefore leaves the ID on the other same-name
labels, and wiring that pin back later is a continuation, not a merge. When the
name does not pick one branch, the one branch holding the surviving fallbacks
retains the ID. If no persisted anchor or name establishes a unique
continuation, record that ambiguity instead of choosing the largest
branch or a UUID/traversal-order winner. Inspection must show which endpoint
memberships continued or moved to each new identity.

If no meaningful network remains, retire the old identity and retain its prior
intent in historical/review context; do not invent net records for orphan stubs.
For a purely derived network, the same classification rules apply without creating
persistent identities merely to describe the edit.

Class bindings and constraint types explicitly defined as shareable may inherit
on all split branches, with their origin recorded. Constraints whose meaning
depends on one net or a relationship, such as a differential partner or matching
group, require type-specific reconciliation. Unknown constraint types cannot
be copied automatically. The implementation rule contract must specify and test inheritance
per property; no implementation may blanket-copy every binding or discard it.

Wholly joining one or more unnamed networks (none of which splits across multiple
results) without authored net intent, class bindings, appearance overrides or
external pair, ambiguity, voltage or board references into a single named net
whose chosen continuation is the resulting network retains that named net's
persistent ID and retires the absorbed records as merged into it. Otherwise,
a merge receives a fresh ID with lineage to its sources. Equal/shareable class
bindings reconcile without a user task, and unclassified connectivity does not
by itself conflict with an existing class. Conflicting explicit classes or
non-combinable constraints remain unresolved, with their source assignments
retained. Many-to-many topology changes use the same anchor and property rules
on the affected subgraph. IDs retired by an actual merge are never reassigned
to another net.

Board references follow lineage, not names. In the transaction that retires an
identity with exactly one successor (a merge, or an explicit ambiguity resolution
retiring a provisional branch), zones and explicit via assignments in the same
project and scope move to that successor, or to the active end of a chain of
single successors. Locked vias keep their saved assignment. Undo restores the previous targets with the registry. An
ambiguous identity, a removal without successors and identities retired by an
earlier edit keep their references; their findings name the source UUID and any
current candidates or recorded successors. Differential pairs keep their exact
member UUIDs, as the [registry storage contract](../formats/net-registry-storage.md#differential-pair-records) describes.

## Ownership transfer reconciliation

Assignment/detach operations capture both source and destination derived graphs
and registries before the move. Preview connection losses and new joins caused
by global-name scope changes as well as explicit connections. A structural move
does not waive the split/merge, constraint or historical-reference rules above.

For a net wholly moved to an isolated destination network, move its persistent
record and requalify its owner/anchor addresses. Retain the net UUID only if its
destination key is free; an identity collision requires a fresh UUID and explicit
lineage, never overwriting or merging merely because IDs match. For a net whose
members split between owners, first reconcile the resulting branches with the
anchor policy, then transfer the selected branch records. Surviving source
records cannot retain live anchors in the moved ownership scope.

If transferred content joins an existing destination net by name or wiring,
apply the normal merge policy and revalidate both sets of bindings. Preserve
lineage to the source and destination identities. Destination rule definitions
and required layer/relationship targets must exist with compatible semantics;
an explicit rebind/import plan or typed unresolved rule record is required when
they do not. A source-board rule ID is not a valid destination reference merely
because its text or number matches. Refuse unsupported required transformations
rather than dropping a constraint.

Update current scoped references in variants, analysis targets, system links and
pending intent records in the same transaction. Historical baselines/artifacts
retain their original snapshot-qualified addresses. Validate source, destination
and project records together before publishing, and journal their changes as one
save. Cancel or rejection publishes none of the moved graph/registry state.

Test whole-net transfer, a net split across owners, a destination name merge,
net-ID collision, unavailable destination rule/layer targets and undo/reopen.
Include the case where every stored source anchor belongs to the moved group.

## Review and downstream behavior

Collect genuine reconciliation conflicts without a modal prompt for every wire
edit. An unresolved binding prevents operations that rely on that binding from
claiming a complete rules result; fabrication is gated only when the affected
job requires those unresolved constraints. A bare pin disconnect or a split
with fully valid inherited classes is not such a conflict. ERC and DRC may
independently report disconnected terminals or incomplete physical routing.
Unrelated boards and checks continue to operate.

Undo/redo and save/reopen restore anchors, lineage and unresolved intent together.
Each board retains the accepted source data needed to review physical changes
after a logical terminal or net has been removed. The project-wide numeric ID
watermark specified in the [storage contract](multiboard-storage.md#numeric-id-allocation)
protects any numeric object identities referenced by this registry; new net IDs
are independently allocated and stored.

## Acceptance before implementation

The implementation brief must exercise an isolated pin disconnect and reconnect,
a pin with a dangling unnamed wire stub, deletion of the primary anchor,
a named singleton, a classified two-branch split,
a compatible merge, a conflicting class merge and a lost-anchor ambiguous split.
Tests must distinguish ordinary continuation from a real unresolved rule choice,
including undo/reopen and a pending board update. The fixed anchor encoding above
and each per-constraint inheritance rule must be tested in the implementation
slice; an arbitrary graph traversal cannot supply them. Test the four-anchor cap
and a laid-out board with unnamed baseline nets: a non-anchor wire edit changes
its authored sheet without promoting all baseline nets or rewriting a saved
logical membership list.

A zero-board save/reopen test must retain the schematic registry without a board
file. Scope-key vectors must distinguish board, schematic and system anchors
and ensure a later board assignment updates affected typed scope references
without changing component identities or silently joining global labels.

Test a net created with primary A and fallback B that later gains C and D without
refreshing its stored anchors. Delete B, then disconnect A so C and D remain the
unique meaningful continuation. The net keeps its ID and valid class, selects a
new primary from C/D and persists that replacement across undo/reopen; no live
net-anchor reference to A/B or an unnecessary new net identity may remain.
