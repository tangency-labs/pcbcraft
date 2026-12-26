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
is refused and nothing changes.

In the editor, the Via tool opens a menu at the via's point when the click
covers zones of several nets and at least one of them is active. Each row
names one active net and the copper layers of its zones that contain the point,
for example `GND (Top zone)` and `VCC (Bottom zone)`. Zones count on every copper
layer, hidden layers included. Choosing a row places the via on that net as one
Undo step, through `pcb.add_via` with that net's `target`. Escape or a click
outside closes the menu and changes nothing. A retired, missing or ambiguous net
is never offered. If the board changes while the menu is open (an edit, a zone
change or a net change, also from MCP), the menu closes and nothing is placed:
the choice keeps the click's `expected_revision`, so it cannot apply to the
changed board. Choosing a net in the ribbon before the click places the via
without the menu. If the click covers only zones of inactive nets, the editor
refuses placement. Select an active net in the ribbon before placing the via.

Automation gets the same choices: the refusal is `invalid_params` with
`details.reason` `choose_via_net` and `details.choices`, one entry per active
net with its persistent `target`, its `name` (null when it has none) and
`zones` with one entry per copper layer of each containing zone, in board order and
then each zone's layer order. Every entry has `zone`, `layer`, and `layer_name`, so
one zone ID can appear more than once. Pass one `target` back
to `pcb.add_via`. A zone of an inactive net alone has no choices and empty
details. The refusal message names each net with
its UUID and shows the persistent `target` form filled in with the project and
board scope, for example
`{"kind":"persistent","project":"<project>","scope":{"kind":"board","id":"<board>"},"net":"<net>"}`;
`pcb.add_via` has no `net` parameter. A retired, missing or ambiguous net has no
current name, because registry records keep none, so it is named by its UUID
alone. A via outside every zone keeps the behavior above. The assignment is
intent only: an unfilled zone outline makes no copper connection.

On boards with [straight via teardrop records](teardrop-records.md), the editor
blocks board editing before the Via tool can open the chooser. Remove the saved
intents with `pcb.edit_teardrops` to resume editing. In automation, if an
Automatic via touches copper inside a zone on such a board, `pcb.add_via`
returns `invalid_params` without chooser details because it cannot resolve
the copper's net. Pass an explicit active `target` to choose the via's net.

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

Use `pcb.inspect_via_contacts` with `vias` (UUIDs from board inspection), and an
optional `board` and `expected_revision`, for board-profile-clipped pad contact.
Ordinary project inspection (including paged inspection) and edit replies that
recompute routed islands use ready zone fill when available, otherwise authored
copper and pads. Prepared edits can instead return their captured candidate
contacts. In particular, `connected_to_pad` can change at the same revision
when a pour completes or is removed. This is derived connectivity, not a change
to `net_assignment` or a guarantee of board-profile-clipped contact.
The opt-in query reports `revision`, `board`, `fill_state`, and one `vias` row per requested
UUID. Each row contains `id` and `connected_to_pad`, plus `geometry_error` if
the geometry cannot be resolved. The physical model requires an authored or
footprint-owned Board Outline, clips copper to the resolved stock, subtracts
non-plated bores and certifies plated annuli. Arc clipping and bore subtraction
include the authored end cap even when it lies off the sweep circle. A bridge severed by a profile
cutout reports `false` even when a bypass would repair it, and a bridge that
survives only as a fragment still reports `true`. Three row shapes exist: `true`
or `false` for proven contact or severance, `null` without `geometry_error` for
an unknown (boundary-sensitive contact such as a point pinch or a disconnect
that omitted zone copper could heal). A via wholly outside the stock stays
disconnected. For omitted pours, the query uses each zone's bounds on its
authored layers, clipped to the board stock. A distant unfilled zone leaves a
proven disconnection intact. Refill to resolve cases where these bounds leave
contact possible. The reply uses `null` with `geometry_error` when the
physical geometry cannot be resolved: an open or crossing outline, an
unconfigured stackup, teardrops, unsupported footprint cuts, boards past the
source budget, or a failed
zone pour slot, whose message says why the pour broke
instead of reading as a merely unfilled board. Use ordinary inspection for the
via's resolved `net`. Ratsnest and design checks keep the authored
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

A preview of the zone that will be used, filled-zone connections (#232), plane defaults
(#263), stitching arrays and advanced via constructions remain separate work.
