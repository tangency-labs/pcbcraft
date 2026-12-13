# Board rules

**Analyze → Rules** edits the physical board's saved dimensional limits and
preferred routing sizes. The same `pcb.set_rules` transaction is available to
headless and live MCP. Values are integer nanometres in storage; the form accepts
the configured display units or an explicit suffix. Opening, inspecting or
cancelling the form changes no project data.

| Property | Built-in value | Meaning |
| --- | --- | --- |
| Copper clearance | 0.2 mm | Minimum spacing between different intended nets |
| Minimum track width | 0.15 mm | Hard minimum checked against existing tracks |
| Board edge clearance | 0.3 mm | Minimum copper-to-outline spacing (exempt for castellated plated through-hole pads whose hole center lies on or inside the closed board outline within half the finished drill diameter of a closed outline edge) |
| Minimum annular ring | 0.1 mm | Minimum radial via copper around the drill |
| Minimum / maximum via diameter | 0.050001 / 10 mm | Supported outer-diameter bounds |
| Minimum / maximum via drill | 0.05 / 9.999999 mm | Supported drill-diameter bounds |
| Preferred track width | 0.25 mm | Initial width for upcoming routes |
| Preferred via diameter / drill | 0.6 / 0.3 mm | Initial dimensions for upcoming vias |
| Hole to hole (optional) | Not checked | Minimum drill edge to drill edge distance |
| Hole to copper (optional) | Not checked | Minimum drill edge to other-net copper distance |
| Minimum mask sliver (optional) | Not checked | Narrowest strip of solder mask between two openings on one side |

The broad built-in via bounds preserve the existing supported geometry range;
they are not a fabrication qualification. Preferred dimensions must satisfy all
hard limits, including the annular ring. Reversed or impossible bounds, invalid
units and unsupported sizes are refused without partial changes. Changing rules
does not resize or unlock existing copper: DRC reports any resulting violations.
Existing and unclassified explicit copper dimensions remain authored geometry,
so they can be inspected and checked even when they violate a saved limit.
Changed copper carrying dimensional classes must satisfy its effective hard
width/via limits. Obstacle clearance enforcement while routing remains separate work.

## Drill spacing

The two optional drill-spacing minimums are unset by default, and an unset rule is
not checked. On **Board defaults** they are under **Drill spacing**; clear a field to
stop checking it. `pcb.check_design` and the resumable DRC job report them with their
own finding kinds. Each finding names both objects, states the measured distance and
the limit, and marks the middle of the gap. Equality passes.

- **Hole to hole** (`hole_to_hole_nm`, finding `hole_to_hole`) measures between the
  drill edges of any two drilled holes: vias, plated pad drills and slots, and
  non-plated holes and slots. Nets do not matter, so two vias of one net are checked
  too. Holes that overlap or touch always violate it, even at a zero limit. A hole is
  never compared with itself.
- **Hole to copper** (`hole_to_copper_nm`, finding `hole_to_copper`) measures from a
  drill edge to pads, tracks, arcs and vias of another net, or of no net, on every
  copper layer, including inner layers where the hole has no land. The hole's own
  lands and barrel are excluded, and so is copper on the same physical copper island
  or the same single resolved net as them. A non-plated hole has no net, so all copper
  near it is measured.

Holes use their finished drill: a post-machined hole is measured at its drill, not its
counterbore or countersink. Filled zone copper is not measured by these rules; the zone
fill keeps its clearance to pads and vias, and copper clearance checks the fill. Net
classes, per-hole-type or inner/outer values, router and via-placement enforcement are
not part of this slice (#906).

## Solder mask sliver

The optional minimum solder mask sliver (`min_mask_sliver_nm`, finding `mask_sliver`) is
unset by default, and an unset rule is not checked. On **Board defaults** it is under
**Solder mask**; clear the field to stop checking it. When it is set, DRC and
`pcb.check_design` report each place where two openings on the same mask face leave a
strip of mask narrower than the limit. Fabricators commonly print 0.1 mm of green mask at
the least, and remove a narrower dam, which joins the openings and invites solder bridges.

- The openings are the ones the mask Gerber plots for that face: pad openings with their
  solder-mask expansion, mask artwork in footprints and on the board's mask layers, mask
  openings of mechanical slots, and vias whose [protection](via-protection.md) leaves the
  face open. Silkscreen clearance checks legend against the same openings, open via faces
  included.
- Front and back are checked separately; an opening is never paired with one on the other face.
- Openings that overlap or touch are already one opening and leave no strip; a gap of less
  than one nanometre counts as touching. A gap whose middle, halfway between the closest
  points of the two openings, is covered by another opening is open there and is not
  reported either. The strips
  between the contours of one object, such as the strokes of one mask drawing, are not compared.
- Each finding names both objects (pads as `footprint-N:pad`, mechanical slots as
  `footprint-N:slot:index`, vias and drawings by UUID, footprint mask artwork by the
  footprint), gives the narrowest strip between them and the limit, and marks the middle
  of that strip. Each pair of objects on a face is reported once. Equality passes.
- An opening that cannot be resolved (a board without setup, or a pad whose process
  opening cannot be derived) or a pair that cannot be measured gives a
  `mask_sliver_unavailable` finding with the reason, so an incomplete check never looks clean.

The rule does not change mask expansion or gang openings; that stays a design decision.
Copper slivers in zone fill are covered by the zone's minimum width.

## Resolution and commands

Each property resolves from an authored board default when present, otherwise
from its built-in value. Board inspection includes `rules.authored` and
`rules.effective`, whose `values` and per-property `sources` identify `builtin`,
`board` (with the stable rule UUID), or a diagnostic `request`. The addressed
board supplies the scope. DRC reports the values and sources it actually used.

`pcb.set_rules` requires `board`, `expected_revision` and `rules`. The latter is
a complete object containing the eight `LIMIT_FIELDS` and three
`PREFERENCE_FIELDS` listed by command discovery, or explicit `null` to remove
authored defaults. The optional `hole_spacing` parameter holds the drill-spacing
minimums `hole_to_hole_nm` and `hole_to_copper_nm`, integer nanometres from 0 to the
board coordinate range. A given `hole_spacing` replaces both: an omitted field (or
`{}`) leaves that rule unchecked, and explicit `null` fields are refused. Omitting the
parameter keeps the saved drill-spacing rules, so clients that only send `rules` do
not clear them; `rules: null` removes them with the other defaults, and refuses a
nonempty `hole_spacing`. The optional `solder_mask` parameter holds
`min_mask_sliver_nm` the same way: a given object replaces the saved mask rules, `{}`
leaves the rule unchecked, omitting it keeps the saved one, and `rules: null` removes it
and refuses a nonempty `solder_mask`. Inspection and DRC reports carry the set minimums in
separate `hole_spacing` and `solder_mask` objects, each omitted when none is set. The form's **Use built-in defaults** performs that reset.
Changing values retains the saved rule UUID; identical values and repeated resets
do not create history steps. Changes are atomic and undoable.

`pcb.check_design` and `Session::clearance_query_with_rules` accept request-local
hard-limit overrides, including the two hole minimums and `min_mask_sliver_nm`. On a board with authored
defaults, minimums may only increase and maximums may only decrease; contradictions
are refused. A request may enable a hole or mask minimum the board leaves unset. Such an
override does not change the saved values or routing preferences. Without authored
defaults, diagnostic thresholds retain the earlier coordinate-range validation,
even when no legal routing dimensions could satisfy them. Saved defaults still
require feasible dimensions. Direct query overrides must be an object containing
recognized hard-limit fields; unknown keys are refused.
The older explicit-clearance query API follows the same resolver.

Omitting dimensions from `pcb.add_tracks` or `pcb.add_via` uses the corresponding
board preferences, including layer-change vias, unless the starting contact has
applicable class preferences. The GUI initializes its sizes from those same
preferences and adopts contacted class defaults at pickup for dimensions without
an explicit ribbon choice. An explicit ribbon preset/custom size overrides the
upcoming geometry in that view until the board or its saved rules change;
ordinary edits do not reset that choice. Rule edits invalidate unfinished route
authority, prepared clearance results and previous DRC reports through the
existing session revision. They do not claim to implement background checking.

## Storage

An authored board-default record has `format: "pcbcraft-rules/1"`, an independent
UUID `id`, and the typed `values` object. It lives in `board.json` under board
format 19 or later. Zone outlines require at least 20, a placement origin 21,
assembly profile adoptions 22, and copper roles, base copper, copper thickness
qualifiers or finished board thickness 23. The [native storage rules](../formats/native-project-storage.md#assembly-profiles-and-stack-fields)
select a higher format when remaining data requires it, including explicit via
assignments (24), thermal/insulation material reports (25), circular copper arcs
(26) and footprint locks (34). Each accepts the earlier physical fields,
including track/via locks. Format 19 requires a valid rule record, older board
headers reject it, and higher compatible formats permit omission. An explicitly
null or invalid rule record is refused before adoption. Removing the record
returns to the format required by the board's remaining data.

The drill-spacing minimums are written as an optional `hole_spacing` object beside
`values`, only when at least one is set, under the same `pcbcraft-rules/1` record and
board format; they add no format number. An empty, null or out-of-range
`hole_spacing` is refused on load. A board whose rules leave them unset keeps its
exact bytes. Builds older than this field refuse a record that sets them as an
unknown field rather than dropping it.

The minimum solder mask sliver is written the same way, as an optional
`solder_mask` object (`{"min_mask_sliver_nm": 100000}`) after `hole_spacing`, only when
it is set. A board that sets it saves as
[`pcbcraft-board/88`](../formats/native-project-storage.md#solder-mask-rules), so builds
that only read earlier formats report a newer board file. An empty, null or out-of-range
`solder_mask` is refused on load. A board that leaves it unset keeps its format and exact
bytes, and clearing it restores them.

An unchanged canonical board without authored rules round-trips byte-for-byte
through the codec. Clearing authored rules rewrites the board document and can
lower its format to the one required by the remaining data. Folder and `.pc`
archive saves preserve authored rule IDs and exact values; undo/redo restores
the same intent. The legacy diagnostic single-document encoder refuses to discard
rules. This slice does not change the project, board-folder or archive layout.

The [net-class catalog and explicit-set resolver](../formats/net-classes.md) are available
through shared commands, along with [persistent assignments](../formats/net-class-assignments.md).
[Class-aware routing, queries and DRC](../formats/net-class-consumers.md) combine this board
baseline with applicable class limits and retain both sources. Relationship
constraints and fabrication profiles remain under #77 and its follow-on issues;
this does not claim impedance, current-capacity or manufacturing verification.

## Castellated holes

A circular plated through-hole pad marked `castellated: true` in its footprint
definition (`pcbcraft-footprint/24`) is exempt from both `outside_board` and
`edge_clearance` findings when its hole center lies on or inside the closed
Board Outline and within half its finished drill diameter (`drill_nm / 2`) of a
closed Board Outline edge. The edge may cross the finished hole or be tangent to
an interior hole at exactly that distance. Other pads on the same footprint,
copper-to-copper clearance, shorts, and annular-ring checks are not exempt. A
castellated hole whose center lies outside the Board Outline or farther than
`drill_nm / 2` inside from every closed Board Outline edge is reported as an
`outside_board` finding. Plated Excellon drill output keeps the holes as plated
hits and adds one `; CASTELLATED X.. Y..` header comment per castellated hole in
sorted board order; boards without castellated pads omit these comments.
