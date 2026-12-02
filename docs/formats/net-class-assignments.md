# Persistent net-class assignments

Issue [#301](https://github.com/tangency-labs/pcbcraft/issues/301) attaches sets of
[project class IDs](net-classes.md) to the existing [net registry](net-registry-storage.md).
Newly authored meaningful nets already own an identity and generated number;
older files may still expose derived targets until their next topology edit.
Naming a net does not assign a class. Assignments belong to the current schematic
or board instance registry, with no saved endpoint membership graph and no lookup
by net or class name. This slice supports single-use sheet occurrences; repeated
instances and board ownership transfers remain under #307.

## Commands and inspection

`nets.inspect_classes` without parameters returns the current `revision` and
`net_assignments`, containing the registry scope, saved records and meaningful
derived networks. Each network exposes a nullable persistent ID and a canonical
typed `anchor`, including the project, owner, occurrence and object identities.
Inspection does not promote nets or change saved bytes, history or dirty state.

`nets.set_classes` requires `expected_revision`, `target` and the complete
`classes` UUID array. For a saved net, the target is
`{"kind":"persistent","project":"<uuid>","scope":{"kind":"schematic","id":"<uuid>"},"net":"<uuid>"}`;
board-owned targets use `scope.kind: "board"` and the exact board ID. For an
eligible derived network, wrap its inspected anchor as
`{"kind":"derived","anchor":<inspected anchor>}`. The command promotes that
network and sets its classes in one undoable transaction. An empty array removes
assignments; on an unpromoted derived network it is a no-op. Clearing a set keeps
an already promoted net ID. Identical class sets retain their origins and do not
create history steps.

`nets.set_classes_bulk` adds bulk assignment to command API 1. A request takes
`expected_revision` and a `targets` array of 1–4096 complete `{target, classes}`
entries. Bulk edits and all assignment previews require registered nets, whether
addressed by UUID or by an anchor on a registered net.
All targets and classes are checked before publication. A valid-size bulk array
reports one reason and zero-based index per refused row, including malformed rows.
Single-target errors are not indexed. Malformed envelopes, stale revisions and
final shared registry capacity failures are request-level. Discovery
specifies the shape; the reader also enforces canonical integer spelling, scoped
identity, anchor kind/occurrence/token compatibility, a 256 UTF-8 byte terminal
limit, and non-nil UUIDs and uniqueness after parsing. Duplicate targets, including a
derived and persistent address for the same net, are refused. One invalid target
refuses the whole request. Changed targets publish in one revision and one Undo step;
unchanged targets retain their origins, and an all-unchanged request adds no history.
Existing generated net numbers and unaddressed assignments are retained. In the
live desktop app, bulk assignment and bulk preview prepare off the editor thread
and require final commit authorization before publishing an effectful change.

`dry_run: true` on either assignment form returns `revision` and an `assignments`
array of `{target, before, after}` entries. The before/after arrays contain complete
bindings, including origins, even for unchanged entries. The after-bindings come
from the same candidate preparation used by publication. The candidate is not
published: the open snapshot, saved bytes, revision and history are unchanged. MCP returns this preview even with `inspect: false`,
subject to the [live reply limit](../automation/board-commands.md#explicit-net-class-rules).

Use bulk assignment when you know each net's complete desired set. Use
`nets.set_properties` for relative `add_classes` and `remove_classes` on up to
64 targets; it can promote eligible derived nets. The schematic Properties
panel supports relative class changes on selected nets.

Passing `target` to `nets.inspect_classes` instead returns that net's bindings,
identity status and dimensional resolution under `net_assignments`. Active status
is `ready` or `conflicted`; historical targets report `retired` or
`identity_ambiguous` without a live resolution. Unpromoted targets report
`derived`. General project inspection remains the registry's raw projection;
class resolution occurs only in the explicit target query. MCP returns query
data even with `inspect: false`. Both commands use the shared headless/live path
and the existing live modal/file-operation refusal policy.

Unknown classes, stale revisions, foreign owners, retired/ambiguous edit targets,
bare pins and unnamed one-pin stubs are refused without changing the snapshot,
history or pending board update. `Project::resolve_net_assignment(NetAddress)`
offers the same typed active resolution to native consumers, including the exact
project/owner/net address and binding origins.

## Pattern candidates

`nets.find_class_candidates` with `pattern` lists the current nets whose authored
names match a whole-name, case-sensitive pattern of 1–200 characters: `*`
matches any run of characters (including none), `?` exactly one, and every other
character only itself. Label, port and power names count, including every alias
of a net with several; generated numbers and display names never match. Each
registered match is returned under `candidates` with its persistent `target`, the
matching `names` and its current complete `classes`, sorted by name. Matching
meaningful nets without a saved identity are listed under `unregistered` with a
derived target. Including one in an explicit assignment can give it a saved
identity; review these matches separately before including them.

The query returns the unchanged `revision` and saves no pattern or history step.
To assign a class, pass the chosen `target` objects as `targets` to
`nets.set_properties`, the preview's `revision` as `expected_revision`, and
`changes: {"add_classes": ["<class UUID>"]}`. Existing memberships are retained.
One edit applies to at most 64 distinct nets, atomically. If the revision is
stale, refresh the preview and review the selection again. For more than 64
nets, refresh and review between batches; each batch is a separate edit.
Assignment is explicit: a net that later gains a matching name is not added,
and nothing is re-evaluated on edit or reopen.

## Topology and origin

A record's optional `class_bindings` array contains sorted, unique
`{"class":"<uuid>","origin":"<net uuid>"}` pairs. Origin identifies the net
where that class was explicitly assigned, within the same registry home. It is
retained through split/merge lineage; multiple origins of one class remain
explainable while the resolver evaluates that class once. New explicit classes
use the current net ID. Retained historical records keep origins resolvable.

Renames and geometry-only moves retain assignments. A detached bare pin or
unnamed one-pin stub acquires no class; the unique meaningful continuation keeps
its ID and bindings, including when the primary and fallback anchors disappear.
Every supported dimensional property explicitly permits inheritance onto
meaningful split branches. New property kinds must declare their own policy;
relationship, routing, electrical and thermal constraints are not represented or
implicitly propagated by this vocabulary.

A meaningful merge gets a fresh net ID and the union of source bindings. Hard
minimums combine by maximum, hard maximums by minimum, and differing preferences
at equal precedence remain conflicts through the #300 resolver. Names and UUID
order never choose a winner. The result retains class/revision/property
contributions plus original assignment sources. An explicit complete-set edit can
resolve the choice. Identity ambiguity is separate: resolving it adopts the
selected branch's current assignments, including edits made after the split.

Real removal of a definition with authored assignments using `net_classes.remove`
without `rebind` is refused, including assignments retained in historical records.
A preview without a rebind succeeds and lists those references instead.
An optional `rebind` UUID replaces that class on every current and historical
authored assignment with a different existing class, preserving each origin and
collapsing identical destination bindings, and removes the old definition atomically.
Undo/Redo restores the exact
definitions, bindings, origins and identities. A protection refusal preserves the
readable message and lists each authored referencing net record once, including
its project and registry scope, as a typed `net_assignment` reference. MCP returns these under
`structuredContent.error.details.references` with the existing `code: "invalid_params"` and `isError: true`.
`dry_run: true` on the removal command returns `references` and the unchanged
`revision`, even with `inspect: false`. It requires the current `expected_revision`
and validates the source and any supplied replacement, preserving the snapshot,
saved bytes and Undo/Redo on success or refusal. It does not
remove/rebind anything or simulate the eventual candidate's final validation;
callers must handle a later real edit's refusal normally. There is no cascade
deletion and no new saved field or format version for removal. Saves use the
current project and instance formats.

## Removal request validation

Both removal commands require an object with a non-nil source UUID and the
current `expected_revision`. `rebind`, when present, must be a non-nil UUID of a
different existing destination; `dry_run` is an optional boolean, not null.
Unknown keys, including `cascade`, are refused. Omitting `dry_run` and setting it
to false both request real removal. The inherited discovery schema for revisions
is `integer` with minimum zero and no maximum; UUID format alone also does not
express non-nil or existence checks. Runtime revision decoding instead requires
a nonnegative integer JSON literal representable as u64, and then equality with
the actual session revision. Thus `1.0`, `1e0` and `-0` are not accepted literal
revisions, even though JSON Schema can regard their numeric values as integers;
a positive integer past u64 is not admitted by runtime decoding either. Valid
large u64 literals still do not authorize a stale edit. The removal commands
use that inherited revision schema without tightening it.

## Storage and consumer boundary

The current project format stores bindings with a nonempty class catalog.
Schematic-only bindings remain under `schematic_instances.net_registry`.
Board-owned bindings use the [current instance format](native-project-storage.md#board-instance-records)
alongside optional numbers, memberships and pairs. First-board creation moves
the live registry and requalifies its anchors without changing net IDs or
binding origins. Physical `board.json` bytes and accepted connectivity baselines
remain independent of classification edits. Like other successful document edits,
a real classification edit clears a pending runtime board-update preview/plan;
it does not apply that plan or change the accepted physical board data.

Each record permits at most 4,096 binding pairs, with the existing 4,096-record
and 8 MiB registry limits still enforced. Missing classes/origins, duplicate or
unsorted bindings, empty/null stored arrays, old headers carrying bindings and
legacy assignment-only headers without bindings are refused. Removing the last
live binding does not downgrade either header: the writer still uses the current
project and instance formats. Native folder/archive reopen and interrupted
forward/inverse publication preserve the same authority.

### Retained history and temporary work

The 8 MiB registry limit bounds the serialized **admitted registry**, not its Rust
heap footprint or an edit candidate. A real rebind copies the registry's
record/binding vectors before final validation serializes the candidate. A
preview is not a reservation or proof that a later edit will pass
all validation.
The removal reference collector adds a bounded vector of referencing record
addresses for preview/refusal; a real rebind does not build a disposable list.
Registry copying/reconciliation predates this removal reporting extension.

History keeps shared project snapshots, not deltas. At 1,000 history slots plus
the current project there can be at most 1,001 distinct retained registry
allocations; equal shared allocations count once, while each actually copied
registry and its vectors counts again. Conditionally summing 1,001 separate
registries each at the serialized cap gives **8,008 MiB of serialized data**,
not an edit-RSS bound, a measurement or a demonstrated removal-only workload.
Reachable edit sequences, including inherited assignment operations, determine
how many distinct copies exist. Catalog allocations can also differ per edit.
Temporary candidate/rederivation/validation allocations are additional, rather
than part of that retained-history sum. Part groups similarly retain copied
membership-index allocations and catalog allocations, while untouched per-part
sets remain shared and each distinct changed UUID set adds its own payload.
Multiplying one current set or registry size by the history limit without
accounting for this sharing and these copies is not a heap estimate.

Matched edit latency, allocation totals, peak edit RSS, dense-edit throughput and
rendered-platform behavior have not been measured here. Build-process memory
limits and build/test wall time are not measurements of a class-removal edit.

[Class-aware routing, geometry queries and DRC](net-class-consumers.md) consume
current assignments through the shared resolver. Unresolved dimensions affect
only dependent operations, with provenance retained in queries and reports.
Editor controls remain under #303. Empty-rule classifications add no dimensional
requirement, and unclassified nets skip class graph preparation. Naming a net
does not classify it.
