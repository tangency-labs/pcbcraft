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
| Board edge clearance | 0.3 mm | Minimum copper-to-outline spacing |
| Minimum annular ring | 0.1 mm | Minimum radial copper around the drill of a via or plated pad, or around a plated slot |
| Minimum / maximum via diameter | 0.050001 / 10 mm | Supported outer-diameter bounds |
| Minimum / maximum via drill | 0.05 / 9.999999 mm | Supported drill-diameter bounds |
| Minimum / maximum plated pad drill | 0 / 100 mm | Plated circular pad drill bounds (0 disables minimum) |
| Minimum / maximum plated slot width | 0 / 100 mm | Plated slot finished width bounds (0 disables minimum) |
| Minimum / maximum non-plated drill | 0 / 100 mm | Non-plated circular hole diameter bounds (0 disables minimum) |
| Minimum / maximum non-plated slot width | 0 / 100 mm | Non-plated mechanical slot finished width bounds (0 disables minimum) |
| Preferred track width | 0.25 mm | Initial width for upcoming routes |
| Preferred via diameter / drill | 0.6 / 0.3 mm | Initial dimensions for upcoming vias |
| Hole to hole (optional) | Overlap and contact only | Minimum drill edge to drill edge distance |
| Hole to copper (optional) | Not checked | Minimum drill edge to other-net copper distance |
| Minimum mask sliver (optional) | Not checked | Narrowest strip of solder mask between two openings on one side |
| [Parallel runs](#parallel-runs) (optional) | None | How long two nets may run side by side closer than a gap |

The broad built-in via bounds preserve the existing supported geometry range;
they are not a fabrication qualification. Preferred dimensions must satisfy all
hard limits, including the annular ring. Reversed or impossible bounds, invalid
units and unsupported sizes are refused without partial changes. Changing rules
does not resize or unlock existing copper: DRC reports any resulting violations.
Existing and unclassified explicit copper dimensions remain authored geometry,
so they can be inspected and checked even when they violate a saved limit.
Changed copper carrying dimensional classes must satisfy its effective hard
width/via limits. Obstacle clearance enforcement while routing remains separate work.

## Rounding slack

Board coordinates are whole nanometres, so a rotated pad's corners, an arc's
centre or a track's end each round by up to about 0.7 nm, and a rounded
rectangle pad is rounded twice. Two objects designed exactly at a spacing rule
can therefore measure up to about 2.8 nm closer at some rotations. The design
check allows 3 nm for this: a copper clearance, board edge clearance, hole to
hole or hole to copper gap within 3 nm of its rule passes, and so do two
courtyards that overlap by at most 3 nm (the courtyard test rounds its inset
outward, so an overlap less than 0.001 nm deeper can also pass). A finding still
reports the measured gap. Contact and crossing are not covered by the slack:
touching copper, copper crossing the Board Outline and touching holes are
reported as before. Interactive routing keeps the exact copper rule, fan-out
and escape keep the exact drill-spacing rules, and placement tools refuse any
courtyard overlap, so none of them accepts spacing that the check would report.

## Drill spacing

The two optional drill-spacing minimums are unset by default. An unset hole-to-copper
rule is not checked. An unset hole-to-hole rule still reports drilled holes that overlap
or touch, because they cannot be manufactured. On **Board defaults** they are under
**Drill spacing**; clear a field to stop checking its minimum. `pcb.check_design` and the resumable DRC job report them with their
own finding kinds. Each finding names both objects, states the measured distance and
the limit, and marks the middle of the gap. Equality passes.

- **Hole to hole** (`hole_to_hole_nm`, finding `hole_to_hole`) measures between the
  drill edges of any two drilled holes: vias, plated pad drills and slots, and
  non-plated holes and slots. Nets do not matter, so two vias of one net are checked
  too. Holes that overlap or touch always violate it, even at a zero limit. With the
  rule unset they are still reported, as `hole_to_hole` findings against a limit of 0
  with the message `Drilled holes overlap or touch`. Two vias that are identical
  apart from their IDs (position, layers, assigned or board-local net, size, protection,
  lock, stitch group and test point marks) are named in the message so that one can be
  removed. Any other stacked pair keeps the plain message. A hole is never compared
  with itself.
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

## Parallel runs

Clearance says how close two nets may get, not for how long. A parallel run limit says that
two nets may run side by side, closer than a gap, for at most a length. On **Board defaults**
the limits are under **Parallel runs**; **Add limit** adds one and **Remove** takes it away.
There are none by default, and without one nothing is checked. A board can have 64.

Each limit has:

- **two net classes**, in either order, or **Any net** for one or both;
- **the layers**: on one copper layer, or on neighbouring ones. Neighbouring layers have no
  copper layer between them, so a plane between two layers ends the check there;
- **the gap**, between copper edges as seen from above. A distance equal to the gap passes;
- **the length** allowed, equality included.

DRC and `pcb.check_design` report a `parallel_run` finding for each pair of nets that exceeds a
limit on a layer, or on a pair of neighbouring layers. It gives both nets, the layer or layers, the total
length and the smallest gap, names the tracks, and marks the middle of the longest stretch.
Separate stretches of the same two nets add up, also where the nets change places between the
two layers.

What counts:

- Tracks and arcs, each on one net. Pads, vias and zone fills do not, nor does copper that is on
  no net or joins several.
- The part of a track that directly faces the other one, where the two run within 45° of each
  other. A crossing at 45° or more is not a parallel run, whatever its gap. Arcs are measured
  as exact circles. Where tracks of one net lie over each other, the length counts once.
- The length along each of the two nets; the longer one is compared with the limit.

The two nets of one differential pair are never compared with each other, also while a schematic
change waits for Update PCB. A net class that a
limit names cannot be removed until the limit changes; rebinding the class to another one
changes the limit too. A `parallel_run_unavailable` finding says that a limit was not checked
because its class is missing.

On a board with arc tracks or teardrops the other board defaults cannot change yet, but these
limits can.

This is a limit on geometry. It does not estimate crosstalk, and routing does not enforce it.

### Resolving a parallel run

`pcb.propose_parallel_run_fix` proposes (and, with `dry_run: false`, applies in one undo step
through `pcb.replace_track_path`) a geometric spacing fix for a same-layer or
neighbouring-layer `parallel_run` DRC violation between two nets.

- **Addressing:** identify the pair with `nets` (two distinct scoped net targets) or `tracks`
  (distinct track UUIDs from both nets, such as the `items` list of a `parallel_run` finding).
  With `nets`, use `layer` to narrow the choice. If a same-layer finding and a neighbouring-layer
  finding share that layer, `layer` selects the same-layer finding. To target the neighbouring
  pair instead, pass that finding’s `items` as `tracks` rather than using `nets`. Also use `tracks`
  when multiple neighbouring pairs share the selected layer. Optionally pass `move_net` to choose
  which net to move.
- **Target gap band:** each saved `ParallelRun` rule carries one `gap_nm` where the rule stops
  applying (copper edges at `gap_nm` or farther pass). When several limits for the violated
  layer mode apply to the pair, the proposal picks the smallest applicable gap band at which
  every violated limit passes.
- **Minimal stretch:** where track length permits, the proposal reserves room for both 45°
  transitions in addition to the excess length so the full excess sits at the target gap, and
  reports the actual straight at-gap length (`moved_length_nm`). It checks copper clearance,
  board edge clearance, footprint rule areas, contact preservation and parallel-run
  regressions on the mover's physical layer, and self-verifies the resulting geometry against
  the parallel-run check before returning.
- **Dry run first:** `dry_run` defaults to `true`, returning the proposed path, before/after
  parallel lengths and target gap without changing the board, revision or history. Passing
  `dry_run: false` commits one undoable replacement and clears the targeted pair's violation
  (unrelated findings may remain).
- **Refusals:** the command requires a qualifying violation and a movable straight run with
  room, and leaves the board unchanged on refusal (including differential pairs, arc stretches,
  all movable tracks locked, or no clear side with room; if one side is locked or blocked, it
  can try the other net unless `move_net` pins the choice).

Like the check itself, this is a geometric spacing helper and estimates no coupling or crosstalk.

## Resolution and commands

Each property resolves from an authored board default when present, otherwise
from its built-in value. Board inspection includes `rules.authored` and
`rules.effective`, whose `values` and per-property `sources` identify `builtin`,
`board` (with the stable rule UUID), or a diagnostic `request`. The addressed
board supplies the scope. DRC reports the values and sources it actually used.

`pcb.set_rules` requires `board`, `expected_revision` and `rules`. The latter is
a complete object containing the eight core limit fields and three
`PREFERENCE_FIELDS` listed by command discovery, or explicit `null` to remove
authored defaults. You can edit `rules.effective.values` from project inspection
and pass that object directly as `rules`. The optional limits (`min_plated_drill_nm`,
`max_plated_drill_nm`, `min_plated_slot_width_nm`, `max_plated_slot_width_nm`,
`min_non_plated_drill_nm`, `max_non_plated_drill_nm`,
`min_non_plated_slot_width_nm`, `max_non_plated_slot_width_nm`) set per-hole-kind
drill size ranges. Supply each limit inside `rules` or at the top level, not
both. Omitted limits revert to built-ins. A `null` reset accepts no limits.
The optional `hole_spacing` parameter holds the drill-spacing
minimums `hole_to_hole_nm` and `hole_to_copper_nm`, integer nanometres from 0 to the
board coordinate range. A given `hole_spacing` replaces both: an omitted field (or
`{}`) leaves that rule unset, and explicit `null` fields are refused. Omitting the
parameter keeps the saved drill-spacing rules, so clients that only send `rules` do
not clear them; `rules: null` removes them with the other defaults, and refuses a
nonempty `hole_spacing`. The optional `solder_mask` parameter holds
`min_mask_sliver_nm` the same way: a given object replaces the saved mask rules, `{}`
leaves the rule unchecked, omitting it keeps the saved one, and `rules: null` removes it
and refuses a nonempty `solder_mask`. The optional `parallel_runs` parameter is the complete list
of [limits](#parallel-runs), such as
`[{"classes": ["<class UUID>", null], "layers": "same", "gap_nm": 300000, "length_nm": 20000000}]`;
null stands for any net and `layers` is `same` or `neighboring`. Omitting it keeps the saved
limits, `[]` removes them, and `rules: null` removes them and refuses a nonempty list. Inspection and DRC reports carry the set minimums in
separate `hole_spacing` and `solder_mask` objects, and the limits in `parallel_runs`, each
omitted when none is set. The form's **Use built-in defaults** performs that reset.
Changing values retains the saved rule UUID; identical values and repeated resets
do not create history steps. Changes are atomic and undoable.

`pcb.check_design` and `Session::clearance_query_with_rules` accept request-local
hard-limit overrides, including the two hole minimums and `min_mask_sliver_nm`. On a board with authored
defaults, minimums may only increase and maximums may only decrease; contradictions
are refused. A request may enable a hole or mask minimum the board leaves unset. Such an
override does not change the saved values or routing preferences. Without authored
defaults, diagnostic thresholds retain the earlier coordinate-range validation,
even when no legal routing dimensions could satisfy them. Request-local drill and
slot limits are the exception: with or without authored defaults, each minimum must
be 0 to 100 mm, each maximum 1 nm to 100 mm, and each maximum at least its minimum,
as for `pcb.set_rules`. Saved defaults still require feasible dimensions. Direct query overrides must be an object containing
recognized hard-limit fields; unknown keys are refused.
The older explicit-clearance query API follows the same resolver.

Pass a complete `fabrication_profile` document to `pcb.check_design` to raise the minimum
copper spacing, track width, copper-to-edge clearance, via land diameter and annular ring
for that check only. The stricter value wins. For each minimum the profile raises, `sources`
gives the profile ID, revision and entry. Nothing is saved. To check the profile alone,
without the board rules, use [`pcb.check_capability`](../manufacturing/fabrication-profile-check.md).

The report lists each looser rule once, even on an empty board. For example, a
`rule_below_profile` finding can say "Board rule 0.080 mm for copper clearance is below the
profile minimum 0.090 mm (copper.min_copper_spacing_nm)". A stricter request may win the
geometry check but does not hide or replace the saved value in this comparison. Without saved
rules, the check compares built-in dimensions or their request overrides.

Besides the five minimums above, the report compares saved hole-to-hole spacing, the minimum
via drill, enabled plated and non-plated drill and slot-width minimums, and silkscreen clearance
to mask openings. These comparisons do **not** raise geometry limits. Plated drills and slots
compare finished hole sizes only, not tool diameters. For non-plated holes and slots, the
stricter of the profile's finished-size and tool-drill minimums applies (preferring the
finished-hole entry on a tie) because non-plated tool and finished sizes coincide. Unset
spacing and disabled drill and slot limits are skipped. A zero hole spacing is set, not
omitted.

The finding names no object and has no place on the board. The report's `below_profile` list
gives `field`, `rule_nm`, `rule_source`, `profile_nm`, `profile`, `revision` and `entry`.
The source identifies a saved rule by UUID, a built-in default, a request or the board's
separate silkscreen settings. Equal or looser profile minimums add nothing. Without a profile
the report is unchanged. Net-class minimums and via-type-specific capabilities are not part of
this board-wide comparison. The GUI check does not pass a profile yet.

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

An authored board-default record normally has `format: "pcbcraft-rules/1"`, an independent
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

A non-default plated or non-plated drill diameter or slot width limit selects
`pcbcraft-rules/2` inside `pcbcraft-board/98` (`/99` when the board also has a blind or buried via). Only non-default bounds are written.
Older rule records reject these keys, even when set to their default values. Resetting
all eight bounds restores `pcbcraft-rules/1` and the board format required by the
remaining data. Via limits alone do not change the format.

The drill-spacing minimums are written as an optional `hole_spacing` object beside
`values`, only when at least one is set, under the same rule record and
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
bytes, and clearing it restores them. A board that also has a
[matching-group path member](../formats/matching-groups.md) saves as format 89.

Parallel run limits are a `parallel_runs` list after `solder_mask`, only when there is one. A
board that has them saves as [`pcbcraft-board/92`](../formats/native-project-storage.md#parallel-run-limits),
and removing the last one restores the format its other data needs. If nothing else
changed and the board already had authored rules, the bytes are the earlier ones too. When adding the limit created the rule
record, an empty list keeps that record with its ID; resetting to built-in defaults removes it.

An unchanged canonical board without authored rules round-trips byte-for-byte
through the codec. Clearing authored rules rewrites the board document and can
lower its format to the one required by the remaining data. Folder and `.pc`
archive saves preserve authored rule IDs and exact values; undo/redo restores
the same intent. The legacy diagnostic single-document encoder refuses to discard
rules. This slice does not change the project, board-folder or archive layout.

Scoped [design rules](design-rules.md), with a stable id, a kind, a project,
board, net-class or persistent-net scope, a priority and live/full enabling, are saved in the
project beside the net classes; they do not change these defaults.

The [net-class catalog and explicit-set resolver](../formats/net-classes.md) are available
through shared commands, along with [persistent assignments](../formats/net-class-assignments.md).
[Class-aware routing, queries and DRC](../formats/net-class-consumers.md) combine this board
baseline with applicable class limits and retain both sources. Relationship
constraints and fabrication profiles remain under #77 and its follow-on issues;
this does not claim impedance, current-capacity or manufacturing verification.
