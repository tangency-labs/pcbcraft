# Compare two saved board revisions

## See the changes in the desktop app

Choose **File → Compare Boards…**, enter the before and after packed project
paths (`.pc` archives), and select **Compare saved boards**. Both saves must
have the same board identity. Use regular files, not links or split project
folders or their entry points. On Windows, use a drive-letter path rather than
a UNC path. This opens a read-only comparison, not either project for editing;
your current project, unsaved changes and undo history stay as they are.

The canvas draws the after revision's outline for context. Green shows added
objects, pink shows removed ones, and yellow shows changed ones. If a changed
object moved or changed shape, its previous geometry is shown in muted amber.
Toggle categories to see overlapping marks. Use **Zoom in**, **Zoom out** and
**Fit comparison**; drag the canvas when zoomed in. The legend gives complete
counts even when only the first 256 changes are drawn, ordered by object ID.
The overlay covers the authored objects listed below, not electrical deltas,
footprints, rules or library changes. It is not available in the browser.

## Get a machine-readable report

```sh
pcbcraft-cli compare before.pc after.pc
```

Pass two packed native `.pc` archives in before/after order. The saved board
address (project ID and board ID) must match in both inputs. Paths and board
names are not identities. The command reads each archive without opening an
editor or modifying either input. Split project folders and their entry points
are refused: a folder read could mix files from different saves. Use a completed
packed save for each revision.

On success, stdout contains one JSON object with `objects` and `electrical`
reports. The object report retains up to 256 detail rows with full counts.
On an input or comparison error there is no report; the CLI prints a diagnostic
to stderr and exits with status 1.

To use the same comparison in an MCP client, launch
`pcbcraft-cli mcp --compare before.pc after.pc` and call `compare_boards` with
no arguments. Its text result contains the same JSON object. The server reads
both snapshots at launch; restart it to select different revisions or pick up
new saves. The [comparison session](../mcp.md#compare-two-saved-board-revisions)
has no edit tools or open project.

## Compare a board with a schematic and its saved library

```sh
pcbcraft-cli compare-design board.pc schematic.pc
```

Use the first save for the board and the second for the schematic and its
pinned project library. The board needs an [accepted schematic baseline](single-board-update.md);
without one, the command refuses rather than treating the board revision's
current schematic as accepted history. The two saves must belong to the same
project. The second save can be schematic-only, but if it contains a board,
that board must match the first save's board address.

On desktop, choose **Compare board with schematic and library** in
**File → Compare Boards…** with the same input order and packed paths. Read the
summary and component details in the dialog, or copy the JSON. In the
read-only MCP session, launch `pcbcraft-cli mcp --compare board.pc schematic.pc`
and call `compare_design` with `{}`. It returns the same JSON as the CLI.

- **Components:** compare board-eligible intent with the accepted baseline,
  using stable component UUIDs rather than references or placement coordinates.
  Rows list the changed fields and both saved states, including the reference,
  value, symbol, terminals, footprint pin and terminal-to-pad mapping. An
  absent state means the component occurs only on the other side. A historical
  board part instance with no recoverable UUID appears under
  `unresolved_board_part_instances`; its numeric handle does not establish a
  cross-revision match. Baseline formats 1 and 2 compare only stored value text.
  From format 3, adding or removing a typed quantity also counts as a value
  change, even if its stored text stays the same.
- **Connections:** compare complete groups of two or more logical terminals,
  using component UUID plus logical pin number. A changed group's old membership
  is removed and its new membership added. Label text and single-terminal groups
  are not reported, but labels that join or separate distinct terminals do
  change membership. Physical copper continuity is not part of this report.
  If a historical group of two or more terminals lacks a resolvable component
  UUID, connections are reported as unavailable, not as agreement or removal.
- **Saved library:** check the board's accepted real footprint pins against
  the footprint definitions embedded in the second save. Missing exact pins,
  different content at the same revision and newer embedded revisions are
  reported without substituting a definition. A missing pin says nothing about
  an installed or remote library. Standalone libraries, supplier records and
  unpinned items are not searched.

Each category counts all differences and retains up to 64 detail rows. A changed
connection group includes its full terminal count and at most 16 terminal
addresses. This report is read-only: it does not run Apply, change history, or
migrate either input. The desktop reads and compares on the preview worker.

## Compare authored objects by ID

The engine's `board::diff::compare` takes two immutable project revisions and
an explicit board address. This Rust API does not open files or change either
revision, the saved files or undo history.

It compares authored track segments, through vias, board drawings and zone
outlines. An object is matched by its authored UUID within its kind, never
by geometry. Deleting and redrawing an object at the same coordinates reports
one removal and one addition. Comparing a revision with itself reports no
changes. The [identity inventory](../formats/object-identity.md) explains why placements
with counter-only identities are not compared. A saved legacy rectangular
outline is compared using the same drawing ID and properties it gets when
an edit converts it to a layer-addressed drawing.

Circular arc tracks and via teardrops are not compared yet. If either revision
stores an arc or a teardrop, the comparison returns an error naming that kind
instead of a report, so such an edit is never reported as no change.

The report can be serialized to JSON. It gives the board address and complete
added, removed and changed counts. Each detail identifies the object's kind
and UUID. Added and removed details include the new or old authored properties;
changed details include only the top-level properties that differ, with their
before and after values. A missing side means the property was absent. For
example, moving a via reports its `at` point, with coordinates in nanometres.
Via test-point marks appear under `test_point` when present, with the marked
assembly and fabrication purposes and their faces.

Callers can request 0–256 detailed changes. The report keeps the first changes
in UUID byte order, using kind for ties, and sets `truncated` if any details
were omitted. A limit of zero asks for counts only. Larger limits are refused.
The engine walks the sorted authored records and serializes properties only
for details it keeps. This object comparison does not resolve copper geometry.

## Compare routed length and connectivity

`board::diff::electrical::compare` takes the same two revisions and board
address. It returns a separate JSON-serializable report. Like the object
comparison, it refuses boards that store circular arc tracks or via teardrops.
When a board has an accepted baseline, an accepted schematic net (not a pad-only
or unknown-origin singleton) must have the same complete eligible terminal group
in the current schematic before its existing registry UUID can be used for
comparison. The baseline does not itself store a net UUID. A new board without
an accepted baseline uses current board-eligible schematic intent. Terminal
evidence across revisions uses persistent component UUIDs and logical terminal
numbers. Shared terminals and saved branch lineage can rule out a one-to-one
match but cannot create one. The lineage check follows replaced intermediate
branches without crossing an already shared branch. The only pairing key is the
scoped persistent net UUID: neither display names, terminal-set equality, nor
list positions are substitutes. Pending topology changes, missing identities,
absent counterparts and ambiguous matches have explicit reasons in `unmatched`.
A schematic group with no board-eligible terminals (such as a standalone label
or power-symbol-only net) can match another terminal-free group by persistent
UUID and receive copper from an explicitly assigned via, without standing in for
an accepted terminal group or an accepted baseline component.

For matched nets, the engine compares the centreline length of straight
segments, rounded per segment to a nanometre and reported in millimetres.
Each stored segment counts in full. Splitting a segment into collinear pieces
does not change the length beyond that rounding, but a stacked duplicate or
overlapping segment adds its whole length again. `pcb.merge_tracks` can merge
collinear and stacked duplicate segments first.
Length only includes islands attributed unambiguously by their pad contacts or
an existing explicit via assignment. An isolated track has no net of its own.
Copper that cannot be attributed (for example, a detached track or an island
contacting competing nets) is listed by revision and object UUID in
`physical_only`, with its reason and, for a track, its physical length. Use
the object comparison to see whether that copper was added, removed or changed.
A length delta describes the attributable subtotal, not all copper that might
have been intended for the net.

A split counts an old island whose shared pads are on more than one new
island; a join counts the reverse. Pads must exist on both sides under the
same component, terminal and pad token. Missing lands and added pads are not
treated as connections that broke. These are physical changes within one
matched intent, not inferred logical continuity through a schematic split or
merge. Comparing a revision with itself gives no change rows; diagnostics
can still describe unmatchable intent on each side.

The electrical comparison is on demand and uses physical lands, tracks and
through vias. It searches overlapping bounds before checking exact contacts.
Dense overlapping bounds can still produce many candidates. It does not
include filled zones, via-barrel length, rules or manufacturing checks.
Neither engine API provides an overlay or rendering.
