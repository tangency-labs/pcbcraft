# Object identity inventory

Checks, comparisons, waivers and change records need to name a design object in a
way that survives edits, saves and reopening. This page records how each kind of
object is identified in the current native format and which kinds still lack a
persistent UUID.

The inventory is enforced by `crates/engine/src/identity_tests.rs`. The test builds
a project through the shared commands, encodes it with the production document
encoder and classifies each record it saves by its `id` and `uuid` fields. A record that the
test cannot classify, a declared record that the fixture no longer saves, or a
kind whose identity no longer matches the gap list below fails the test.
When a kind moves to UUIDs, remove it from `EXPECTED_GAPS` in the same change.

The test registers the places in a saved document where an object of some kind
can be stored:
- every JSON object, however deeply nested and whether or not it has an `id`;
- every element of a list, including plain values such as the wire ends in a
  sheet's no-connect list;
- every value under a key that is an id;
- the element path of every empty list.

Each registered path must be declared in the test's `RECORDS` table, including
plain owned content such as positions, rule values and page settings. A list that
is empty in the fixture is declared with no forms, so the first element saved
there has to be classified. Only a named scalar field is left out: it holds one
value of its owner, not a collection of objects. Library definitions are
versioned as a whole, so only their document root is registered.

The test lists owned content path by path rather than recognising it by shape,
for example "any object with only coordinates is a point". A shape rule would let
a new kind with that shape in, unseen. Declaring every path costs one line per
new field, and that line is where the field's identity is decided. A separate
test adds a nested object without an id, lists of objects, plain values and
nothing, values under id keys and a new document, and checks that each is
reported.

## Identity forms

- **UUID**: a canonical lower-case UUID in the record's `id` field, allocated once
  and kept through edits, undo, save and reopen.
- **Counter**: a positive project counter, saved as a number and shown in inspection
  as `symbol-N`, `wire-N`, `footprint-N` and similar. New counters are allocated
  above the saved [numeric watermark](../design/multiboard-storage.md#numeric-id-allocation),
  so a deleted counter is not reused within the project's own history. Counters
  from separately edited copies of a project can still collide.
- **Counter with UUID**: a schematic object keeps its counter as its handle and
  also has a persistent UUID; see [Schematic object UUIDs](#schematic-object-uuids).
- **Owner token**: an owner's id plus a name, for objects that cannot exist without
  their owner, such as pins and pads.
- **Name**: an authored text key, such as a library definition's library, id and
  revision.

## Current inventory

| Kind | Saved record | Identity today |
| --- | --- | --- |
| Board | `project.json` `boards[]` | UUID |
| Sheet | `project.json` `sheets[]` and the sheet document | UUID |
| Sheet instance | sheet `subsheets[]` (sheet symbol); `sheet_occurrences[]` | Counter with UUID for the sheet symbol; UUID for the occurrence |
| Component | `project.json` `components[]` | Counter with UUID |
| Symbol unit, power port | sheet `symbols[]` | Counter with UUID |
| Wire | sheet `wires[]` | Counter with UUID |
| Junction | sheet `junctions[]` | Counter with UUID |
| Net label | sheet `net_labels[]` | Counter with UUID |
| Port | sheet `labels[]` (hierarchical labels and their sheet pins) | Counter with UUID |
| Pin | placed symbol plus pin number, `{"symbol":"symbol-N","terminal":"1"}` | Owner token on a counter with UUID |
| Net | `net_registry.records[]` | UUID |
| Net class | `project.json` `net_classes.definitions[]` | UUID |
| Part group | `project.json` `part_groups.groups[]` | UUID |
| Footprint instance | `board.json` `footprints[]` | Counter |
| Pad | footprint plus pad number, `{"footprint":"footprint-N","pad":"1"}` | Owner token on a counter |
| Track segment | `board.json` `tracks[]` | UUID |
| Via | `board.json` `vias[]` | UUID |
| Zone outline | `board.json` `zones[]` | UUID; vertices and fill settings are owned content |
| Board drawing item | `board.json` `graphics.items[]` | UUID |
| Layer | `board.json` `setup.layers[]` | UUID |
| Rule set | `board.json` `rules` (one per board; its values have no id of their own) | UUID |
| Library item | library definition documents | Name |
| Arc track, pour, keepout, text, dimension | none yet | Not stored |

Schematic wire appearance is owned content of the Net record
(`net_registry.records[].appearance`), not a separate object kind: it carries no
new identifier and follows the net UUID through rename, split/merge and
undo/redo.

The stackup, its dielectric strata, circuit uses and the project itself also carry
UUIDs. Copper strata are addressed by their layer. Wire bends, drawing vertices,
zone vertices and fill settings, no-connect intent on pins and wire ends, package choices, accepted board
connections, net anchors, class bindings and part-group memberships belong to their owner
and have no id of their own. A part-group membership names its part instance's counter
and its group's UUID; the display name and designator are not identity. Compact
membership storage uses a local UUID dictionary and numeric references, expanded
back to those same IDs before adoption; dictionary positions are not identities.
The inventory exercises both expanded and compact instance envelopes.

Pins are addressed differently by different consumers. Commands and inspection
name a pin by its placed symbol unit, while net anchors and the accepted board
baseline name it by component and pin number. Pad numbers are distinct within a
footprint definition, so a pad token names one pad.

## Schematic object UUIDs

Part instances, placed symbol units (power ports included), wires, junctions, net
labels, hierarchical labels and sheet symbols each have a UUID that does not
change while the object exists and is not given to another object of the
project, within the limits listed under [Gaps and limits](#gaps-and-limits).
Native records still use counters for internal references such as wire endpoints,
net anchors and no-connect intent. For public commands, use the object's `uuid`
from inspection, not its display `id` such as `symbol-3` or `wire-12`. This also
applies inside endpoint objects and selection arrays. Command API 2 requires
canonical lower-case, hyphenated UUIDs at these positions and refuses display
IDs. Requests that state command API version 1, or no version, accept either
form, with identical results for one object; see
[stating a version](../automation/command-api.md#stating-a-version). A UUID in free text, such as a
name or value, remains text. The same version rule applies to live-window
schematic selection, as described under [Gaps and limits](#gaps-and-limits).

An object a command creates gets a random UUID (version 4) when the edit is
committed. The project holds it, so undo, redo and saves keep it. Independent
branches sample independently from 122 random bits; they do not coordinate and
a collision across branches is not ruled out. The ids do not sort by creation
time, and nothing may
rely on their order. Allocation checks the preceding snapshot's schematic ids,
the current project and sheet ids, and the other ids drawn by the same edit.
The current table keeps only live objects; Undo
owns the older snapshots that restore deleted objects. Each kind uses a
counter radix tree, so changing one id copies at most sixteen branches and a
leaf, not the whole table. Empty paths are pruned on deletion.

Opening a project that saved no schematic UUIDs allocates a fresh UUID for
each existing object without changing the source files. Opening that same
unsaved source again allocates independently. The next Save persists the IDs
even if no edit was made. Subsequent opens of that saved project retain them.
The first Save upgrades the file: it writes the current project format and adds
an optional `uuid` to every component and sheet object record. The UUIDs do not
change the current project or sheet format numbers. A build
without UUID support refuses a file that carries them, because the native
documents deny unknown fields. See [native project storage](native-project-storage.md#object-uuid-records).

## Gaps and limits

UUID parameter resolution follows the command schema before dispatch. Each
address is looked up in the snapshot's reverse UUID index. Resolution may
copy the parameter object, but it does not rewrite free text that looks like a UUID. MCP stdio limits a
request line to 16 MiB; the live editor's first socket request is limited to 64 KiB.
Both parse JSON with its container-nesting limit before dispatch. Direct Rust
callers supply already-built `Value`s instead of framed JSON; the session adds no
general byte or depth limit before this scan, so those callers must bound their
inputs. Temporary parameter copies are separate from the shared identity tables
retained in Undo.

Command API 2 and its published schemas require UUIDs in live `view.select`
for `symbols`, `wires`, `net_labels` and no-connect owners (`part` or
`junction`), and in `view.select_inspection` for the terminal owner `symbol`.
Version 1 and unversioned requests also accept display IDs at those positions.
Pad targets still use `footprint-N` and the pad token, and `view.highlight_net`
wire targets still use `wire-N`: these owners have not moved to UUIDs. The separate `cross_probe` and `resolve_counterparts` tools accept a symbol
UUID (or a canonical `symbol-N` display handle during the compatibility window)
and return symbol UUIDs; see [pin/pad correspondence](pin-pad-correspondence.md).

The kinds without a persistent UUID are footprint instance and library item, plus
pad, whose token rests on the footprint counter. Footprint counters will follow the
schematic scheme in a later change.

Copies made by copy, paste and duplicate get new ids but do not record which
object they were copied from yet. The current snapshot and saved file keep only
the ids of live objects. Deleted ids are not permanently reserved, either in the
session or after reopening; new objects draw independent random ids rather than
reusing a deleted counter's UUID. A permanent no-reuse ledger is not implemented.

Kinds that are not stored yet must be classified when their first record is
added. The audit fails on such a record, unclassified, once the fixture saves
it. The fixture does not produce every optional record the encoder can write,
such as net lineage after a split or generated named-contact legs. Those records
are not checked by the audit until a fixture saves them; the empty lineage list
is declared, so its first entry will be.
