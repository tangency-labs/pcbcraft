# Via net assignments

Standalone vias support **Automatic** mode and an explicit net target. While the
Via tool is active, the ribbon's Via net button shows its placement choice. In
Properties, select one or more vias and click Net. Both buttons open the same
searchable chooser: type part of a net name, select a result and confirm Use net.
Results have at most 50 net rows per page, with Automatic always available to
clear explicit intent. Canceling preserves the previous choice. Locked vias must
be unlocked before assignment edits.

Automatic vias inherit the single resolved intent of contacted copper. A via in
empty space has no net unless explicitly assigned. Routing inserts automatic
vias that follow the route's contacted net. Conflicting contacts do not choose
an arbitrary net, and new geometry or reassignment that would join distinct
intended nets is refused without a partial edit.

A via placed without a chosen net inside authored zone outlines takes the
zones' net as an explicit assignment when every zone containing its center, on
any copper layer, belongs to one active net. Cutouts are outside the zone. The
inherited net class supplies the default diameter and drill, and preset sizes
must still meet the class limits. Copper the via touches decides
first: a via on a netted pad stays Automatic. When zones of different nets
contain the point, or a zone's net is retired, missing or ambiguous, placement
is refused and nothing changes; choose the via net in the ribbon (or pass
`target` to `pcb.add_via`) and place it again. The refusal names each net with
its UUID and shows the persistent `target` form filled in with the project and
board scope, for example
`{"kind":"persistent","project":"<project>","scope":{"kind":"board","id":"<board>"},"net":"<net>"}`;
`pcb.add_via` has no `net` parameter. A retired, missing or ambiguous net has no
current name, because registry records keep none, so it is named by its UUID
alone. A via outside every zone keeps the behavior above. The assignment is
intent only: an unfilled zone outline makes no copper connection.

An explicit target survives movement and physical disconnection. It does not
create copper connections: an assigned island without a pad connection remains
unconnected and is reported by DRC, which names the via's net in the message and in
the finding's `nets`. Copper names, routing contacts, clearance
queries and dimensional class rules consume the same transient membership,
including islands containing only vias and tracks.

## Identity and board review

Assignments use the existing persistent registry, qualified by project and board
scope; names are presentation only. Renaming or uniquely continuing a net retains
its identity. When an edit merges the assigned net into a fresh identity, or an
ambiguity resolution retires it in favor of the resolved net, the assignment moves
to that single recorded successor in the same undoable edit. A locked via keeps
its saved target, because the assignment is part of the locked record; it then
produces the unresolved-via finding below until it is unlocked and repaired. Retired targets
without a successor, ambiguous, missing and foreign saved targets remain
inspectable and produce an unresolved-via DRC finding; an ambiguous finding names
the candidate nets. They never select a successor by name or among several
branches. Choose a reviewed current target or Automatic to repair them.

Accepted pad connectivity remains separate from current schematic topology. An
explicit target aliases an accepted net only when the complete accepted
membership and current identity agree uniquely. Pending splits or merges retain
distinct intent until reviewed Update PCB; assignments do not accept an update.

## Commands and native storage

`pcb.add_via` accepts optional `target`, using the same scoped persistent or typed
derived target as the net-class chooser. Omission selects Automatic.
`pcb.set_via_net` accepts a nonempty unique `vias` array and exactly one of
`target` or `automatic: true`. Both commands accept `board` and require
`expected_revision`. A derived target is promoted inside the same transaction;
invalid targets, stale requests and canceled preparation do not change history.
GUI, live MCP and headless MCP share these commands.

Board inspection includes `net_assignment` when authored, `assignment_mode`,
`net_state`, resolved `net`, `net_id`, `net_status` and `connected_to_pad`, the last four
shared with tracks and arcs (see [resolved nets of routed copper](../automation/board-commands.md#resolved-nets-of-routed-copper)).
`connected_to_pad` describes physical pad contact; an assignment alone never
makes it true. A conflicting island has no single resolved display net
(`net_status: conflict`), while DRC retains its complete conflicting intent.
On a board with teardrop records, geometry is unsupported: authored
assignment and registry state remain inspectable, but `net` and `connected_to_pad`
are null with a `geometry_error`. Neither a false disconnection nor a partial
membership is reported.

`connected_to_pad` is decided by the board-profile-clipped physical model whenever
the board has an authored Board Outline; boards without one keep the authored
island answer. The physical model clips copper to the resolved stock, subtracts
non-plated bores and certifies plated annuli, so a bridge severed by a profile
cutout reports `false` even when a bypass would repair it, and a bridge that
survives only as a fragment still reports `true`. Three row shapes exist: `true`
or `false` for proven contact or severance, `null` without `geometry_error` for
an unknown (boundary-sensitive contact such as a point pinch, or, when authored
zones have no current Ready fill or a zone could not pour, a disconnect that
unseen zone copper could heal — a connection proven without zone copper stays
`true`, and a via with no land inside the stock stays decidable because zone
copper is clipped to the stock), and `null` with `geometry_error` when the
physical geometry cannot be resolved: an open or crossing outline, an
unconfigured stackup, teardrops, unsupported footprint cuts, boards past the
source budget, or a failed zone pour slot, whose message says why the pour broke
instead of reading as a merely unfilled board. `net` still comes from the authored
channel, so on an unfilled zones board it can be resolved while
`connected_to_pad` is `null`. Ratsnest and design checks keep the authored
island model during this transition, so a severed bridge may report `false`
while drawing no airwire; the two will converge as the shared model migrates.
Saves use the [current board format](../formats/native-project-storage.md#current-board-records).
A via's optional `net_assignment` contains `project`, `scope` and `net`.
Automatic mode omits the address and keeps the same board header. Explicit
null and nil identities are rejected. Historical format 24 requires at least
one assignment. Derived island membership is computed from copper and is
omitted from storage.

**pcbcraft-clipboard/4** carries explicit targets unless a newer [board clipboard
format](../schematic/clipboard.md#pcb-canvas) is required for other copied content. Copy,
duplication and relocation within the same board preserve those addresses. Foreign destinations or foreign
saved scopes are refused rather than silently reusing IDs; cross-project net
remapping is not implemented. Native Undo/Redo and folder/archive codecs preserve
authored intent, including unresolved historical targets.

Whether a via is open, tented, plugged or filled is a separate property; see
[via protection](via-protection.md).

An anchored chooser for overlapping zones and a preview of the zone that will
be used (#370), filled-zone connections (#232), plane defaults
(#263), stitching arrays and advanced via constructions remain separate work.
