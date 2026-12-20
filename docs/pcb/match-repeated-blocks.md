# Match repeated blocks

Reusing the layout of one channel on its copies starts by finding the copies.
In MCP, call `pcb.match_block_targets` with the placed `footprints` of the
laid-out source block. The query reads the board's accepted parts and nets (the
state after the last board update), so pending schematic edits do not change the
answer. It needs accepted connectivity: on a board that has none, it is
refused with `unavailable`.

Deleting a part keeps its last visible shared fields in the accepted state. A
deletion after a pending value edit can therefore change the match.

Two footprints can pair when their accepted part, revision, value, terminals and
package agree, and each named terminal lands on a corresponding net. Terminals
are always compared by name (pin 1 with pin 1, pin 2 with pin 2), so a part with
swapped terminals prevents a match only when that swap violates the connectivity
rules below (for example, a one-resistor block can still match a resistor whose
input and output roles are reversed when those roles sit on distinct external
nets that do not touch the source block):

- an open terminal pairs only with an open terminal;
- a net that stays inside the source block pairs only with a net that stays
  inside the target;
- a net that also leaves the block pairs only with a net that also leaves the
  target, and if the target's net touches the source block it must be the
  same net (for example, a shared ground).

Matching grows each copy from one anchored group of the source block through
nets that correspond to a different net, such as the copy's own internal node
or input. A footprint tied to that group only by nets it shares with the rest
of the board (for example a decoupling capacitor on the supply and ground, or
a separate sub-block that meets it only on ground) or with no connected
terminals could pair with any such footprint anywhere on the board, so the
result lists it under `undecided` with no pairing; it is never paired by
footprint order. Match separate sub-blocks joined only by shared nets in
separate calls. A block in which no net corresponds to a different net has no
copies.

An undecided part can come with a suggestion. Copies of a circuit are usually
drawn alike, so the part drawn at the same offset from the copy as the undecided
part is from the source block is named in `suggested` and `suggested_reference`.
The decided pairs drawn on that part's sheet must agree on the offset to the
copy. The suggested part must be the only free one at that place that is the
same accepted part on corresponding nets, and belong to no other copy. A suggestion comes from the drawing, not from connectivity: check it before
using it as a pair.

Each copy uses footprints outside the source block and outside the copies
found before it; copies are found in footprint order. For each copy the result
lists the decided pairs under `parts`, the source footprints it leaves
`undecided`, and, under `ambiguous`, the groups of decided pairs that the
connectivity could exchange, such as two equal resistors in parallel. A layout
copy must pick one pairing for these.

The query does not use schematic sheet instances yet, so it cannot tell which
copy belongs to which channel. It is bounded: a source block of at most 256
footprints, a fixed search budget, and a reply size limit; exceeding either
refuses the request with `cap_exceeded` rather than returning a partial answer.

## Copy the layout

`pcb.copy_block_layout` places and routes the copies like the source block, in
one undo step. It takes the source as `items` (placed `footprints` with the
`tracks`, `vias` and `arcs` to copy) and one entry in `targets` per copy. The
`parts` of an entry are the pairs that the query returned, with a pairing added
for every part that should follow and was `undecided`.

Each copy is arranged round one part, the `anchor`. Without `at` and `rotation`
the anchor's counterpart stays as it stands and the others take their places
round it. With them, the counterpart goes to `at` and the whole block turns by
`rotation` degrees counterclockwise against the source. A copy lies on the same
side of the board as the source. Without `anchor`, the part with the most pads
that every target pairs is used.

- Parts take the side, rotation and the place and looks of the reference text of
  their source part. Words that replace a reference stay with their own part. A
  locked part that would have to move is refused.
- Paired parts must be the same accepted part, with pads on corresponding nets.
- Copper is copied when its net has a counterpart in the target. Other copper
  of the source is listed in `skipped_copper`. Copper that is already there is
  not added twice, so repeating the command changes nothing.
- Copies are unlocked, and copied vias are not test points or members of a
  stitch group.
- Existing copper of a target stays. `replace_routing: true` deletes the copper
  on nets that only the target's own parts use, except the selected copper and
  copper that already matches the copy. A net with a pin on another part, placed or not, is left alone.
  Tracks that ended on a pad that moved away are listed in `detached_copper`.
- A different via that stays at the center of a copied one is listed in
  `conflicting_vias`, and no second via is made there. A via without a chosen
  net is different from a copy that has one. A via copied for another
  target is named `SOURCE@TARGET` there too.
- A copied via with a chosen net gets the corresponding net. If that net cannot
  be assigned and no copper there gives it to the via, the copy is refused.
- A copy that would connect two nets, or lie on copper of another net, is
  refused. So is copper that is kept in place of a copy. Copies too close to other copper are made; the `clearance` list in the
  result names each place. New copper is named `SOURCE@TARGET` there, after the
  object it copies and the number of the target, counted from 1. Zone fills are
  not checked, so refill the zones and run the design check afterwards.

The result is `block_layout`, with `moved`, `added`, `removed` and the lists
above. Parts that a live driving dimension moves along with the paired parts,
also outside the targets, are in `moved` and listed again in `followed`, each
with its `footprint` and `reference`. Each list gives its full `count` and at
most 50 entries.
`dry_run: true` returns the same report and changes nothing. Zones and drawings
are not copied.
