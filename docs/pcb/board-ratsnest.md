# Accepted board connections

The PCB canvas can display a ratsnest after the board has an accepted update
baseline. Before the first accepted update, schematic connections do not produce
airwires or a zero-connection status that could imply the board is synchronized.
For the same reason, `pcb.check_design` on a board with footprints but no accepted
baseline reports one `unconnected_unavailable` finding instead of `unconnected` findings.
The Layers card's **Ratsnest** checkbox controls the overlay for that view;
`view.set_ratsnest_visibility` exposes the same presentation change to live MCP.
**Show all** and **Isolate active** preserve that overlay choice while changing physical layers.
Visibility survives local arrangement saves and leaves project bytes, electrical
revision and document Undo unchanged. Existing arrangements show it by default.

## Hiding one net's airwires

A ground pour can leave dozens of GND airwires that hide the few connections still
to route. Each PCB view can hide the airwires of chosen nets while keeping the rest:

- In **View → Nets**, the Net Inspector lists the board's nets, those with pads on
  the board. The eye beside a net hides or shows its airwires and is crossed out
  while they are hidden. While the view's filter hides a net or shows only chosen
  nets, "Ratsnest hidden for N of M nets" above the list counts the hidden ones,
  with **Show all ratsnest** to bring every net back. Clicking a net name
  highlights it, as Backtick over its copper does. The eyes appear once the board
  has accepted connectivity.
- Right-click a pad, track, via or a drawn airwire and choose **Hide ratsnest for
  NET** or **Show ratsnest for NET**, **Show only ratsnest for NET**, or **Show all
  ratsnest**. If a class filter hides the net, the menu explains why instead of
  offering per-net actions, and the inspector disables that net's eye. Changing or
  clearing the class filter restores nets hidden only by the class filter without
  clearing the per-net filter; choose the net-level **Show all ratsnest** to clear
  both filters.
- `view.set_ratsnest_net` with `action` `hide`, `show`, `only` or `all` (and `net`,
  the persistent net UUID, except for `all`) changes the net filter from live MCP.
  Only `all` also clears the class filter; `show` cannot override a hidden class.
  `hide` and `only` need a net with pads on the view's board; `show` also accepts a
  net the filter still lists after it left the board. Unknown views and nets are
  refused without changing the filter. `inspect_editor` reports the filter as
  `board.ratsnest_nets`: `{"only": false, "nets": [...]}` lists hidden nets, and
  after **Show only** `{"only": true, "nets": [...]}` lists the nets still drawn.

The filter is keyed by the persistent net ID, resolved for each airwire through the
accepted net of the pads it joins, never by the airwire's ratsnest index or the
net's name. Because each pad keeps its own accepted net, a net whose copper is
shorted to another, or whose pads have no copper layers before board setup, keeps
its row, eye and airwire filtering. A net renamed in the
schematic keeps its setting, and a new net does not inherit an old one's. IDs that no longer exist on the board are kept and ignored, so
an Undo that brings a net back restores its setting. **Show only** and **Show all
ratsnest** replace the whole list, so they drop entries kept for nets that left the
board. After **Show only**, nets added
later are hidden too, until **Show all ratsnest**. An airwire whose net has no
persistent ID is drawn unless the view shows only chosen nets or only chosen net classes.

Each view keeps its own filter, so a split view can keep the full ratsnest in the
other pane. A new pane opened beside a PCB view starts as a copy of that view's
filter. The filter is saved with the view's other display settings in local
arrangements, at most 1024 listed nets, and is cleared when the view opens another
project. It is never part of the project: hiding or showing airwires changes no
file, revision or Undo step. It changes only which airwires are drawn. The status
bar's airwire count, **Unrouted** in Properties, DRC's unconnected report, the
placement report, copper, connectivity and net highlighting all still include the
hidden nets, so hiding GND never makes the board look routed. While the filter is
not in its default state the status bar adds how many of those airwires the filter
matches, such as "12 airwires · 9 hidden"; a selected footprint's airwires that are
drawn despite the filter still count as hidden. While a footprint's reference is
selected, its own airwires are drawn even when their net is hidden or the Ratsnest
overlay is off, and right-clicking one that resolves to a persistent net offers its
net's rows.
The airwires previewed while placing parts from the schematic are not filtered.

## Per-net-class airwire colours and visibility

Each PCB view can also assign a custom airwire colour or hide/show airwires by net class:

- In **View → Nets**, the Net Inspector shows a **Net classes** section above **Board nets**
  whenever the project defines net classes. Each class row has a colour swatch button (opens the
  **Ratsnest Class Color** dialog, with **Use default color** to revert) and, once the board has
  accepted connectivity, an eye toggle that hides or shows that class's airwires.
- `view.set_ratsnest_class` (`action`: `hide`, `show`, `only` or `all`; `class`: net-class UUID
  except for `all`) and `view.set_ratsnest_class_color` (`class`: net-class UUID; `color`:
  `#RRGGBB` or `null` to revert) expose the same per-view settings to live MCP. `inspect_editor`
  reports them as `board.ratsnest_classes`: `{"only": bool, "classes": [...], "colors": {"<uuid>": "#RRGGBB"}}`.
- When a net belongs to more than one class with a custom colour, the view chooses deterministically
  by class name then class UUID. Hiding any of a net's classes hides its airwires (or in **Show only**
  mode, draws the net only if at least one of its classes is shown); clearing visibility with
  **Show all ratsnest** or `action: "all"` keeps configured class colours intact.
- Class colours and visibility are stored in the view's local arrangement setup (plain text,
  separate from design data) and survive saving and reopening arrangements or switching views.
  They never modify project files, revisions, DRC checks, outputs or document Undo.

`BoardView::ratsnest()` resolves the accepted baseline's component/terminal groups
through the actual placed footprints' pin-to-pad mappings and pinned geometry.
Its endpoint addresses include the project, board, component and terminal, along
with the board-qualified physical pad address and world coordinates. A component
whose schematic source is pending removal keeps its accepted connections until a
reviewed update accepts that removal. Proposed wire, name and package edits do
not change accepted membership before Apply.

For each accepted net, the ratsnest computes an exact Euclidean minimum spanning tree
(MST) over the net's unjoined copper islands. Copper tracks join pads into islands:
a pad and a track connect when they share a copper layer and the track's copper
overlaps the land, either with an end on the land or with its centerline within half
its width of a land edge; two tracks on one layer connect when their copper overlaps.
A through via connects, on every layer, to the tracks, vias and pad lands its round
pad overlaps; a blind or buried one does so on the layers it reaches. Prim's algorithm selects the shortest Euclidean pair of pads connecting
each remaining unjoined island to the growing tree (using exact overflow-free squared
distance and deterministic `(from, to)` tie-breaking), so K unjoined islands produce
K−1 shortest airwires and zero once fully routed. For P placed pads on a net this costs
O(P²) distance comparisons and O(P) working memory.

The ratsnest is recomputed after every committed edit (placement, routing, unrouting,
accepted updates and Undo/Redo), and updated live while routing a track or dragging a
footprint. A route that reaches its target merges islands touched by the draft copper
and rubber-bands the routed net's MST from the moving tip. A blocked guide does not
connect the destination: the ratsnest uses only the sections already fixed in the
draft, or the committed tree if there are none. A footprint drag recomputes the
affected nets' MST topology in real time before commit. Crossing a legacy marker or an
unconfigured pad with no copper land leaves its airwire outstanding, just as it
does after commit. Routing follows the snapped pad's net even when pads on
opposite sides share a center. During a drag, the preview
checks contacts against the existing ready fill regions without repouring them.
Airwire counts do not establish
fabrication readiness.

Unplaced terminals, missing mappings and unavailable physical pads are reported
separately with their logical addresses. They receive no invented coordinates and
are excluded from lines, so missing endpoints can reduce the displayed line count.
The board status reports both airwires and unavailable endpoints when present.

The app caches the engine result by view input authority, board target and document
revision. Placement, accepted updates and Undo invalidate it; panning, zooming and
visibility changes preserve authored state. Move and rotation previews recompute the
spanning trees of the footprint’s nets and of nets it may touch or leave. With a
ready fill, even an unconnected land can bridge two stationary pads on the same
layer, away from the pour. This also applies after an explicit refill on a board
with tracks, vias or arcs but no zones. The bridge does not become an airwire
endpoint. On a board with only pads, the accepted ratsnest and both move and
route previews ignore fill connectivity. Starting a route therefore keeps the
accepted airwires until the draft makes contact. Actual lands, including those
linked by internal jumpers, still count as contacts.
Thin chrome-owned strokes are painted behind pads, independently of physical
copper and technical-layer visibility.

## Placement report

`pcb.placement_report` sums up the airwires the ratsnest draws, so an agent can
compare two placements before routing. It reads the same lines as the overlay — the
exact Euclidean minimum spanning tree of each net's unjoined copper islands — so a
routed connection or an unplaced terminal changes the report in the same way. It is read-only: the revision, Undo and saved
bytes stay as they are, and a `--read-only` session can run it, headless or live.

The reply's `placement_report` holds:

- `airwires` and `length_nm`: the number of airwires and their total straight
  pad-to-pad length. Each length is rounded to the nearest nanometre before summing.
- `crossings`: pairs of airwires that cross at one point inside both. Airwires that
  share or touch an end, or overlap along one line, do not count.
- `crossings_complete` and `crossings_incomplete_reason`: whether every crossing was
  counted, and if not, why. See the work limit below.
- `nets`: per net, its airwires, length and crossings, longest first.
- `net_classes`: per net class, its `class` ID and `name`, the number of `nets` with a
  listed airwire, and their airwires and length, longest first. A net with several
  classes counts in each of them, so the rows can add up to more than the totals. `group`
  is `class` for these rows. Nets without a class share one `unclassified` row, and board
  nets that match no current schematic net, such as one waiting for Update PCB, share one
  `unresolved` row. Both have `null` for `class` and `name`.
- `footprints`: per placed footprint, with its `reference`, the airwires that have an
  end on it and their length, longest first.
- `crossing_net_pairs`: crossings counted per pair of nets, most first. A pair names
  one net twice when its own airwires cross.
- `longest_airwires`: the longest airwires with their net and both pads (footprint,
  reference, pad number and position).
- `decoupling`: for each capacitor pad on a supply net, the straight distance to the
  nearest pad on the same net of each IC there, farthest first, with the `net`,
  `distance_nm` and both pads (`capacitor` and `ic`: footprint, reference, pad number and
  position). A supply net is an accepted net that reaches a `power_in` terminal of a part
  that is not a capacitor, and each such part is an IC; a pin counts as `power_in` when
  its selected pin function is. A capacitor is a part whose symbol's reference prefix is
  `C`. A part whose schematic symbol was deleted keeps its accepted footprint until
  Update PCB removes it, and is classified from the symbol the accepted board names, by
  that symbol's primary pin types. Its pin function choice is gone with it, so when that
  symbol is not loaded, or a pin's supply role depends on the choice, that pin is left out
  and `decoupling_complete` is `false` with a `decoupling_incomplete_reason`: `decoupling`
  may then lack rows. A capacitor with one pad on a supply and one on
  ground gets a row for each pad. Pads are where the ratsnest draws them; unplaced or
  unmapped terminals are left out.
- `missing_endpoints`: terminals left out because they are unplaced or unmapped.
- `version` (1), `board`, `limit` and `footprint_filter`. `limit` is the number of rows
  each ranked list was capped at. `footprint_filter` echoes the requested `footprints`
  IDs as given, or `null` for the whole board; it does not filter anything further.

Each list has `rows` and `omitted`. `limit` (1 to 1000, default 20) sets the rows per
list. `footprints` limits the report to airwires with an end on those placements, and
lists only those placements; `decoupling` keeps rows whose capacitor or IC is one of
them. An unknown ID is `not_found`. Ties are broken by net or class name (net pairs by both
names, the smaller first), footprint ID or ratsnest order, and `decoupling` ties by
capacitor reference and pad, then IC reference, so the same placement always gives the
same report.

Crossings are found with a sweep over X that keeps the airwires still in reach ordered
by their lowest Y, so airwires with disjoint Y ranges are not compared. The sweep
examines at most 20,000,000 candidate pairs, counting every pair it looks at, including
pairs whose boxes turn out not to overlap. If another candidate remains after that
many, it stops there and the report still returns: `crossings_complete` is `false`, `crossings_incomplete_reason`
says why, and `crossings`, per-net crossings and `crossing_net_pairs` are lower bounds.
Airwire counts, lengths and the other lists stay exact. Otherwise `crossings_complete`
is `true` and `crossings_incomplete_reason` is `null`.

A board without accepted connectivity is refused as `unavailable`; it needs an
[accepted baseline](single-board-update.md), and narrowing with `footprints` does not
help there.
If one of the candidates the sweep examines adds a crossing between a 65,537th pair of
nets, the report is refused as `cap_exceeded` with no partial totals; if the sweep
stops at the candidate limit first, the report returns as described above instead.
`footprints` is applied before the sweep, so it helps with either limit only when it
leaves out enough airwires: selecting a footprint that every airwire touches keeps
them all.
The report does not cover a dry-run move; compare two
placements by running it before and after a move.

```json
{"command": "pcb.placement_report", "params": {"limit": 5}}
```

## Swap proposals

`pcb.propose_swaps` proposes the gate and pin swaps that would shorten a board's
connections, without making them. It only considers exchanges the pinned symbol of a
placed part declares in its swap groups: whole units of a gate group (an amplifier of a
quad op-amp for another) and terminals of a pin group (two equivalent inputs). It is
read-only: the revision, Undo and saved bytes stay as they are, and a `--read-only`
session can run it, headless or live. There is no apply, back-annotation or reroute action.

**Electrical contract.** Only the placed component's pinned symbol and its validated
`swap_groups` grant equivalence. Matching names, numbers, electrical types, drawing,
pad positions, net labels or a shorter route never authorize an exchange. Without a
declaration there is no proposal. Each exchange is local to one component and group:
a pin pair trades only its net assignments; a gate pair trades every role by declared
position, not physical order. Opposite inputs do not trade places just because both are
inputs. Shared gate roles and unrelated assignments stay fixed. The command compares
the accepted symbol and package (including pad mapping) and terminal memberships to
the current project by identity, not by reference. It skips mismatches and parts on
nets with unresolved endpoints rather than estimating partial connections.

Connection length is measured per accepted net as the exact Euclidean minimum spanning
tree over the net's placed pad islands, each edge rounded to the nearest nanometre before
summing: the airwires the ratsnest would draw if the board had no copper. Pads joined by
a footprint's accepted internal jumper groups form one island at 0 nm, matching the
ratsnest and placement report. Copper never counts as joining pads, so a routed net is
measured the same way as an unrouted one, and clearance or routability is not considered.
This is not a prediction of routed length. Only schematic-origin accepted nets transfer
between swapped terminals; pad-only ties joining an unwired multi-land terminal's own
pads stay bound to that physical terminal (reported as `null` in `assignments`). When a
swap makes a multi-land terminal unwired or wires an unwired one, its inter-land spanning
length (respecting internal jumpers) is preserved in the before/after lengths and totals
so unwired multi-land pins cannot fabricate savings. Legacy baselines with an unnamed
singleton net of unknown origin skip affected parts as `incompatible_mapping`.

For each placed part with swap groups, the search tries every exchange the groups allow,
gate groups first and members in declared order, measures the nets the exchange would
move, and keeps the exchange that saves the most length (the first one on a tie). It
removes exchanges touching any terminal already used and repeats on the result until
no remaining exchange saves at least one nanometre or a limit is reached. Proposals are
listed in the order they apply, and each one's lengths are measured after the earlier
ones. A gate exchange trades the nets on matching terminal roles; a role every unit of the
group shares, such as a supply pin, stays where it is.

A member is left out and listed in `skipped` when one of its pads (or any pad internally
jumpered to it) has routed copper (a track, arc, via, filled zone or touching pad joins
the pad, or it shares a copper island, respecting declared direct pad ties), unless
`include_routed` is `true`; when a moving terminal shares an internal jumper group with
another terminal (`incompatible_mapping`, preventing an internal short; single-land
jumpered terminals also never swap onto an unwired net); when a moving terminal's pad (or
any pad sharing an accepted internal jumper group with it) participates in a footprint
`net_tie` (`incompatible_mapping`, even when `include_routed` is `true`, so a swap never
redirects a permanent copper bridge); when one of its terminals maps to no pad of the
footprint; or, for a whole part, when it has swap groups but no placement on the board. A proposal that moves a routed pin is marked `routed`: inclusion
is for estimation only, and does not change copper. On boards with zones, the query
captures one ready fill; if pours are pending, removed or failed, or zone contacts cannot
be resolved, the query is unavailable. On zero-zone boards, invalid pad copper, invalid
net ties, conflicting or unassigned internal jumpers, and unsupported post-machining are
refused as `unavailable`. The routed contact walk and direct pad contact walk each
have a separate limit of 50,000,000 work units (including index visits and pair
checks). On zoned boards the ready-fill scan instead allows up to 50,000,000
islands across all layers. Exceeding a limit returns `unavailable` rather than
treating a partially checked pad as unrouted. Neither `limit` nor `footprints`
narrows these board-wide checks.

Before reconstructing connectivity, the query applies the pin-remap preview's
whole-project graph limits: 1,048,576 modeled input and fanout units and 64 MiB of
modeled path and name text. Exceeding a limit returns `unavailable`, whether or
not the graph was cached. These are input limits, not wall-clock estimates.

The reply's `swap_proposals` holds:

- `proposals`: each with `component` and `footprint` IDs, `reference`, `kind` (`gate` or `pin`),
  `from` and `to` (unit IDs for a gate swap, terminal IDs for a pin swap),
  `terminal_map` (pairs of terminals whose nets trade places), `assignments` (each
  `terminal`, its `pads`, `old_net` and `proposed_net`, null for unwired), `net_indices`
  and corresponding `nets` display names, `routed`, and `length_before_nm`,
  `length_after_nm` and `drop_nm` over those nets. Net numbers are zero-based accepted
  net indices scoped to this board and the reply's `revision`, not persistent IDs.
- `totals`: `nets`, `length_before_nm`, `length_after_nm` and `drop_nm` over every net
  any proposal changes, before the first proposal and after the last, including
  proposals past `limit`.
- `skipped`: each with `footprint` (or `null` for an unplaced part), `reference`, `unit`
  or `terminal`, and `reason` (`routed`, `missing_pad`, `unplaced`, `stale_mapping`
  for changed symbol, package or connectivity, or `incompatible_mapping` for missing,
  ambiguous or incompatible counterparts).
- `parts`: placed parts admitted before candidate expansion stopped.
- `complete` and `incomplete_reason`: whether the search ran to the end. Expansion
  reserves up to 16,384 pair slots (one per pin pair or gate-pair role including shared
  roles). Each evaluation costs one plus the number of terminal pairs, and each measured
  net costs its pad count squared (minimum one). At 50,000,000 work units, the
  listed proposals still apply in order, but more swaps might save more. Narrow the
  search with `footprints`.
- `version` (1), `board`, `limit`, `include_routed` and `footprint_filter`.

`proposals` and `skipped` each have `rows` and `omitted`; `limit` (1 to 1000, default
20) sets the rows per list. `footprints` limits the search to those placements and
leaves unplaced parts out of `skipped`; an unknown ID is `not_found`. A board without
accepted connectivity, or with teardrops, is refused as `unavailable`.

```json
{"command": "pcb.propose_swaps", "params": {"include_routed": false, "limit": 5}}
```

## Force vectors

Force vectors show where each placed part would make its connections shortest. Turn on
**Layers → Force vectors**, shown once the board has accepted connectivity, and every
footprint with an airwire to another part gets an arrow from its origin. The arrow's tip
is where the footprint's origin would sit if it moved, with its rotation and side kept,
to make the total straight length of those airwires as short as possible. The choice is
local to the view and saved with it, like the other Layers overlays. A footprint being
moved shows its live airwires instead of an arrow. When you move a single footprint,
stationary parts on its affected nets also hide their arrows until you place it or cancel
the move. Otherwise their arrows would still use the footprint's old position.

The tip is the geometric median of the offsets from each of the part's pads to the pad
at the other end of its airwire. When every point along a line between two offsets is
equally short, as for a part whose two pads join parts straight above and below one
point, the tip is the point on that line nearest the part, so a part already there gets
no arrow. Airwires between two pads of the same part keep their length under a move and
are ignored. `airwire_length_at_target_nm` measures the part's current airwires with the
part at its tip; after the move the ratsnest is rebuilt and may join the pads differently.

The arrows are advice. They ignore courtyards, keep-outs and other parts, so a tip may
lie on another part, and they consider one part at a time with the others held still.
Showing them changes no project data, revision, Undo or saved bytes.

`pcb.placement_forces` returns the same moves for an agent. Its reply's
`placement_forces` holds `version` (1), `board`, `limit`, `footprint_filter` and
`footprints` with `rows` and `omitted`. Each row has the `footprint` and its
`reference`, the origin `position` and `target`, the `vector` (`dx_nm`, `dy_nm`) and its
`length_nm`, the number of `airwires` with one end on the part, and their total length
now (`airwire_length_nm`) and at the target (`airwire_length_at_target_nm`). Rows are
ordered by `length_nm`, longest first, then by footprint ID. A move shorter than 1 µm, or
one that would not shorten the rounded total, is reported as zero. `footprints` lists
only those placements, an unknown ID is `not_found`, and `limit` (1 to 1000, default 20)
caps the rows. Like the placement report it is read-only and refused as `unavailable` on
a board without accepted connectivity. `view.set_force_vectors` turns the arrows on or
off in one view.

```json
{"command": "pcb.placement_forces", "params": {"limit": 5}}
```
