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
Copying the placement and routing onto the matched copies is separate work.
