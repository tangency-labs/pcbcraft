# Exact circular copper records

Part of [#259](https://github.com/tangency-labs/pcbcraft/issues/259). Native
storage, validation, numeric-radius arc routing (`pcb.route_radius_arc`) and
concentric offset arc routing (`pcb.route_offset_arc`) are available;
conductive geometry consumers (connectivity, DRC, clearance, rendering and
fabrication) remain separate work.

`pcb.set_arc_tracks` replaces the complete arc list of the addressed board.
Supply `board`, `expected_revision` and `arcs`; `dry_run: true` validates and
returns the full `before` and `after` lists without changing the project,
revision or undo history. Apply is one undo step, and an equal list is a no-op.
Caller-supplied UUIDs make replay and external parametric updates explicit;
inspect the current revision before retrying a stale request. An empty list
removes all arcs.

`pcb.route_radius_arc` routes one exact circular copper arc between two bounded
anchors (`start`, `end`) at a requested integer-nanometre centerline radius
(`radius_nm`), sweep `direction` (`clockwise` or `counterclockwise`), and
optional `major` flag (`false` by default for the minor arc `<= 180°`; `true`
for the major arc `>= 180°`). Track width (`width_nm`) defaults to the board's
preferred track width and cannot weaken the board's minimum track width. The
center is solved using pure integer `i128`/`u128` arithmetic (no floats or
platform trigonometry) and rounded to the nearest valid integer-nanometre
lattice point within the 1 nm endpoint rule; when an exact integer center
exists, `stored_radius_squared_nm2` equals `radius_nm^2` exactly
(`exact_center: true`). `dry_run: true` solves, validates and reports the full
diff without changing revision or undo history; apply is one undo step.

`pcb.route_offset_arc` routes one concentric circular copper arc around an
existing circular board drawing (closed polygon of at least 8 vertices within
1 nm of its circle) or an existing circular copper arc (`guide`), on either
`side` (`inside` or `outside`) at a requested integer-nanometre edge clearance
(`offset_nm`), spanning the radial rays from the guide center through `start`
and `end` in `direction`. The target centerline radius is
`guide_radius ± (offset_nm + width_nm / 2)` for circular drawings and also
accounts for `guide_width_nm / 2` when following an existing copper arc; odd
nanometre widths round away from the guide edge so requested clearance is never
weakened. Both endpoints are projected onto the target circle using pure
integer `i128`/`u128` arithmetic within the 1 nm endpoint rule. `dry_run: true`
reports the full diff without changing revision or undo history; apply is one
undo step. All three commands are shared by live and headless MCP; there is no
interactive curved-route tool yet.

Both routing commands report `status: "routed"` when they store an arc. A
centerline radius below half the copper width would fold the arc's inner edge
across its center, so either command instead answers `status: "blocked"` with
`changed: false` and a `blocker` naming `width_nm`, `radius_nm` and the
smallest radius that fits (`min_radius_nm`, half the width rounded up), with
reason `radius_below_half_width`. For `pcb.route_offset_arc` the radius is the
target radius the offset would give, and the blocker also names the `guide` and
`requested_offset_nm`. A blocked answer, applied or dry run, stores nothing and
leaves the revision and undo history unchanged.

Each record has these fields:

- `id`: non-nil UUID, unique across arcs, straight tracks and vias on this board.
- `layer`: an existing copper-layer UUID in this board's setup.
- `width_nm`: integer nanometres, from 10,000 through 10,000,000 inclusive.
- `center`, `start`, `end`: bounded integer-nanometre points, each with `x_nm`
  and `y_nm`, using the existing board coordinate range.
- `direction`: `clockwise` or `counterclockwise`, from start to end in board
  coordinates (X right, Y down). The direction chooses between complementary
  sweeps; opposite endpoints describe a semicircle in either direction.

All nanometre fields require JSON integer tokens. Fractional, exponent and
negative-zero spellings (for example `250000.0`, `2.5e5` or `-0`) are refused by
commands and native storage, even if their mathematical value is integral.
This preserves the existing point parser; JSON Schema's `type: integer` alone
cannot express that lexical restriction and is not complete numeric equivalence.

The circle is defined by center and start. Its radius is the exact square root
of their squared integer distance, not an independently editable saved value.
The end's radial distance may differ by at most 1 nm, inclusive, to accommodate
integer endpoints. Validation compares squared integer expressions, not rounded
radii or trigonometry; accepted coordinates are never snapped or rewritten.
Equal endpoints, either endpoint at the center, and distinct endpoints on the
same positive radial ray are rejected. Full circles are unsupported, rather
than interpreting equal endpoints as either zero or a complete turn.

A board holds at most 4,096 arcs, in UUID order. Unknown fields, explicit null,
invalid directions, duplicate identities, foreign/non-copper layers and invalid
dimensions fail before any project or history change. This is geometric record
validation, not a manufacturing tolerance or a claim that a route is safe.

## Unsupported consumers

While any arc exists, board rendering/picking and PCB editing explain that
circular copper is unsupported. Connectivity, ratsnest, clearance queries,
route-rule contact queries, route planning, copper preparation, group transforms, clipboard
capture/paste and fabrication refuse instead of omitting arcs or treating their
endpoints as a straight segment. Session DRC refuses; the direct board-view
DRC report contains an `unsupported_geometry` finding and no partial checks.
Inspection exposes the exact `arcs` list and `geometry_supported: false`.
Via inspection retains authored `net_assignment`, `assignment_mode` and registry
`net_state`, but returns null for derived `net` and `connected_to_pad`, with a
`geometry_error` rather than a false disconnected result. Logical schematic
inspection remains independent of physical geometry.

Saving, reopening, undo/redo, `pcb.set_arc_tracks`, `pcb.route_radius_arc` and
`pcb.route_offset_arc` remain available. Native
folder/archive saves preserve exact records. The diagnostic single-document
writer refuses arcs. Clearing the last arc restores the format required by the
remaining board data. Arc-bearing boards use format 26 unless they also have
an active footprint lock, in which case they use format 35. Both formats retain
the released profile-adoption (22),
extended-stack (23), explicit via-intent (24), thermal/insulation material-report
(25) and earlier board fields without changing those records. Boards without arcs keep the format and bytes
required by their remaining authored data.

Connectivity, DRC, conservative query bounds, hit testing, snapping, bounded
render approximations, transforms, clipboard and native Gerber arcs remain
follow-up work. There is no flattening or polyline conversion in this contract.

## External updates

These are ordinary board-owned records under the existing immutable project
snapshot and shared revision-checked command path, not a second geometry store.
An external caller can retain UUIDs, inspect and dry-run an exact replacement,
and submit only against the revision it read. SolidCraft/FieldCraft exchange
must use the same board identity and snapshot authority. A future externally
driven outline update remains an outline edit, not an implicit change to these
arc records. No plugin protocol or simulation bridge is introduced here.
