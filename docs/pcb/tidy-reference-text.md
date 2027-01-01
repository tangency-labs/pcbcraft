# Tidy reference text

A footprint's default reference sits above its pads and silkscreen outline in
the footprint's own frame. After a part is rotated or placed in a dense row, that
spot can land on a neighbour's pads, an open via or another reference. **Tidy Reference
Text** moves such references to a clear side of their footprint in one undo
step.

Select one or more footprints and choose **Layout → Modify → Tidy Reference
Text**. Agents use `pcb.tidy_footprint_references` with the same `footprints`
list. Each selected footprint is handled in turn:

- A reference that covers nothing stays where it is.
- Otherwise the reference is tried above, below, left of and right of the
  footprint's body (pads, courtyard, fabrication outline and silkscreen) as seen
  on the board, at the gap that the default reference leaves above the pads,
  which is the board's silkscreen pad clearance. The first clear side is used.
- When every side is blocked, the reference stays where it is.

A position is clear when the text's inked box keeps the silkscreen pad
clearance from every pad on its side of the board, including through-hole pads
and the footprint's own pads, and from every via that is open in the solder mask
on that side, does not overlap another reference on that side,
and lies inside the board outline without crossing it. The outline is the
one DRC and fabrication use, so concave notches, drawn cut-outs and cut-outs
that footprints carry count as off the board. Open outline paths block a
position that crosses them but never decide which side is inside. A board
without an outline has no edge to check.

Vias under solder mask don't block a position, and DRC has no finding for them
either. That includes vias with no [protection](via-protection.md) set, neither
on the via nor as the board default. Run the command again after opening vias
that references sit on.

The chosen position is saved as the footprint's reference offset, the same
value that dragging the reference or `pcb.set_footprint_reference_offset`
stores. Only the reference moves; the package, its pads and the text's
appearance stay as they are.

## What is left alone

- References that already have a saved offset, because they were moved by hand
  or by an earlier tidy, unless the MCP request sets `include_moved: true`.
- Hidden references and footprints without silkscreen reference lettering.
- Footprints that were not selected. Nothing runs during placement or when a
  project opens, so existing projects keep their references until you ask.

Footprints are handled in ascending ID order, each one seeing the references
already moved, so the same board and selection always give the same result,
whatever order the request lists them in. A locked or unknown footprint refuses
the whole edit, and a request that moves nothing adds no undo step.

## Not yet included

- The text keeps its rotation relative to the footprint; it is not turned
  upright for reading.
- New placements still use the library default position; run the command after
  placing or moving parts.
- Clearance to courtyards of other parts, silkscreen artwork and value text is
  not checked.
