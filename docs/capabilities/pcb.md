# PCB layout and rules capabilities

## Board rules

### Available

- Saved board-scoped hard dimensional limits and preferred routing sizes, with dimension
  illustrations beside the shared Rules fields, through Board Setup → Design rules or Analyze →
  Rules → Board defaults and shared GUI/live/headless MCP.
- Stable rule identity, effective values/provenance, diagnostic overrides that cannot weaken
  authored limits, DRC/query integration and undo/save/reopen.
- Project-owned scoped [design rules](../pcb/design-rules.md), each with a stable id, a kind, a
  project, board, net-class or persistent-net scope, a value, a priority and separate live/full enabling.
  Shared commands support edits with undo, save/reopen and inspection of the winning rule for one object.
- [Rule sets](../formats/rule-sets.md): export a board's limits, the net classes and the scoped rules
  as one file through shared commands/MCP, then preview and import it into another project.
  Net scopes require matching active net IDs in the destination.

- Project-level [class definitions and dimensional resolution](../formats/net-classes.md), plus [persistent
  assignments](../formats/net-class-assignments.md), are available through shared commands/MCP.
- [class-aware routing, queries and DRC](../formats/net-class-consumers.md) use effective dimensions with
  per-object provenance. The [shared editor form](../pcb/net-class-editor.md) creates/edits classes,
  assigns supported current nets and inspects effective values and conflicts without requiring a
  board. [Net-name pattern candidates](../formats/net-class-assignments.md#pattern-candidates)
  preview matches for an explicit bulk assignment.
- [Class thermal settings](../formats/net-classes.md#class-thermal-settings) set the zone connection,
  thermal gap and spoke width for pads of a class's nets; pad and footprint overrides still win.
### Remaining scope

- Advanced electrical and manufacturing analyses remain under #77.

## Layout

### Available

- `pcb.preroute_check` and `pcbcraft-cli preroute-check` run a read-only pre-route check catalogue
  (`pad.unreachable`, `pad.layer_enclosed`, `board.no_outline`, and `pad.off_grid` when `grid_nm` is supplied) with
  per-severity counts and nanometre measurements where applicable, without editing or blocking routing.
  The CLI exits 0 when clean, 1 for findings and 2 on failure, including report write errors.
  A grid of 1–987300000 nm checks physical pad centres even before stackup setup, excluding legacy
  centre-only markers. Omit command parameters to run without a grid on the sole board. The sorted list
  stops at 1000 findings; `truncated` indicates omissions and counts include all findings.
  A closed barrier of foreign pads (including plated barrels where a through-hole land is omitted)
  on every occupied copper layer is evaluated using minimum legal trace width, not preferred width.
  On a multi-layer board, this is a `pad.layer_enclosed` warning unless foreign copper excludes
  even the minimum legal via inside the barrier on every occupied layer (including for pads on
  all copper layers, whose per-layer barriers can differ). The check splits each barrier bounding
  box into eight triangles and requires each tile to lie strictly inside one via exclusion disk.
  It does not validate via escapes inside the barrier (including dog-bones or vias in pads). On a
  single-copper-layer board, or when via exclusion is proven on every occupied layer, it yields a
  `pad.unreachable` error. The reported gap is one link in the barrier. Failed pad copper
  projection aborts the report.
  This local check searches within twice the width-plus-two-clearances distance
  (using the largest pad clearance). It considers only convex, non-analytic lands and cannot
  certify routability. `blocked_checks` lists limitations. Above 32768 lands (counting an
  unconfigured physical pad as one), 64 nearby
  foreign candidates per land or 2000000 index and pair steps, the command returns an error
  rather than a partial result.

- The desktop [3D render workspace](../pcb-layout-workflow.md#preview-the-board-in-3d)
  shows the board substrate, cutouts, round through holes, copper, solder mask, silkscreen and
  placed parts from their pinned STEP models with a navigable camera and GPU ray tracing.

- [Single-layer zone outlines](../pcb/copper-zone-outlines.md) with net selection/promotion,
  polygon/rectangle creation, edge resizing, vertex insertion/removal, axis alignment, boundary
  hatching, modifier/box/mixed selection and atomic Delete, Properties, layer/filter visibility,
  shared commands and undo/save/reopen.
- [Split, subtract from, merge and copy zones](../pcb/copper-zone-outlines.md#splitting-merging-and-copying)
  from the canvas menu or shared commands, keeping net and settings.
- Cancellable derived copper pours, solid or [hatched](../pcb/copper-zone-outlines.md#hatched-fill), and personal net colors shared by zones, connected tracks and SMD
  pads across layers.
- Closer initial empty-board drawing scale with independent saved navigation.
- Schematic-only projects and explicit creation of the first board, with optional board targets and
  compatible migration of supported implicit-board schemas.
- Core-resolved physical pad-layer membership with per-layer copper rendering, editable
  copper/technical layer swatches, ribbon color patches, keyboard layer navigation and a local
  palette shared across views.
- Built-in and personal [view presets](../pcb/view-presets.md) that set a view's layer visibility,
  overlays, selection filters and active layer on any board.
- Layer-addressed Board Outline lines and rectangles with canvas creation, selection,
  vertex/whole-graphic movement and deletion, shared GUI/live/headless MCP transactions, undo,
  stable folder/archive persistence, layer visibility and Fit.
- X starts routing on any configured copper layer, with explicit width, 45° posture, a route
  context menu and support for up to 65,536 segments and 16,384 vias within the board document limit.
- Routing supports bounded clearance-aware walkaround and opt-in
  [track shove](../pcb/route-planning.md#track-shove). Shove keeps pads and locked copper fixed,
  protects branch and free-end contacts, and can move ordinary bends in uniform traces.
  It can displace through vias, preserves spacing by default and can merge same-net copper.
- A route retains its starting net through vertices and vias and refuses foreign-net adoption
  from unconnected pads. Routes, `pcb.add_tracks` and `pcb.add_via` refuse new tracks and vias
  inside a footprint rule area that forbids them on that layer. An area can
  [allow the nets of some pads](../libraries/footprint-schema-v14.md#allow-the-nets-of-some-pads). Layer-colored previews remain stable during background preparation and
  show a clearance halo and pointer-following crosshair. Held Ctrl overrides proximity-based grid
  snapping, which also recognizes pads, track ends and vias.
- V places a through via with an explicit diameter and drill and switches the routing layer.
  Place › Via (Ctrl+Shift+X, or Command+Shift+X on macOS) places a standalone via, with a native
  physical-X fallback for non-Latin keyboards.
- MCP can place [blind and buried vias](../automation/headless-mcp.md#blind-and-buried-vias) and
  change which layers a via runs between. The editor has no control for it yet, and fabrication
  output refuses a board with such a via.
- MCP can place [linear and circular arrays of standalone plated vias](../pcb-layout-workflow.md#place-a-via-array)
  in one edit.
- `pcb.fence_route` places one or two rows of grouped shielding vias along a routed track chain
  (straight segments and/or circular arcs) or an active differential pair (strictly on the outward
  sides) at a requested centerline offset and row-measured pitch in one undo step, skipping sites
  that would add a design-check finding (counted separately from occupied via centers) and
  supporting `dry_run` preview and group removal through `pcb.remove_stitch_group`
  ([Stitch groups](../pcb/stitch-groups.md)). It is available through live and headless MCP (no
  PCB Layout editor control yet). Boards with teardrops or unfilled zones are not supported yet
  and return `unavailable`.
- Modify › Place Array… and `pcb.place_footprint_array` repeat a selection of unlocked footprints
  in a bounded grid (rows, columns, signed row/column pitch and corner anchor) or circular
  (count, center, even or set angle step, direction and optional copy rotation) array in the
  board-zero or saved placement-origin frame. Each copy receives a fresh stable footprint
  identity and its own new schematic counterpart with paste-renumbered references. Copies keep
  the source side. Grids preserve rotation; circular arrays rotate copies by default. Set
  `rotate_copies: false` to preserve rotation in a circle. Dry run and apply both report
  new symbols, wires, junctions and net labels by sheet in `placement.schematic_additions`.
  If a preview exceeds the live MCP reply limit, reduce the selection or array size. An
  oversized apply can return just the committed revision and omission flags (`report_omitted`);
  inspect the project instead of repeating the edit.
  The command refuses locked or out-of-bounds/off-board placements by name, applies in one
  undo step and survives save and reopen. Arrays of tracks,
  zones, drawings and linked parametric array objects are not supported.
- [Explicit via net assignments](../pcb/via-net-assignments.md) use searchable placement and
  Properties choosers with bounded result pages, automatic contact inheritance, a net menu at the
  click point when zones of several nets overlap, unresolved-target diagnostics and same-board
  clipboard preservation.
- [Via protection](../pcb/via-protection.md) marks vias open, tented on one or both faces,
  plugged, filled, or filled and capped (IPC-4761 types), per via in Properties or as a board
  default through `pcb.set_via_protection`. Mask openings and a fabrication schedule follow it.
  A via-in-pad design check and a board-default control are not included yet.
- Box, U and click select tracks and vias in lighter copper colors matching pads. Picking favors
  active-layer tracks, and Shift+Space cycles through overlapping visible objects.
- With top or bottom copper active, clicks on overlapping footprints favor the active side.
  Fixed silkscreen and courtyard outlines on the opposite side appear beneath active copper.
  A thin centerline keeps selected and dragged tracks visible where they cross pads.
- [Arrow nudges](../pcb/board-keyboard-shortcuts.md#selection-and-editing-keys) use the
  board grid, support fine/coarse steps and undo a held key as one action. They carry track
  neighbors where possible and refuse to break direct pad, track or via contacts or move locked
  objects. Connections made only through zone fills are left to refill and DRC.
- M and group drags move the selected copper rigidly. When an unselected track ends exactly at
  a moved via's centre, the move keeps that end on the via, as an arrow nudge does
  (`pcb.move_items` with `preserve_contacts`), and refuses a move that would detach direct pad,
  track or via contacts or join nets. Connections made only through zone fills are not
  checked; refill and inspect them after moving copper. In such a move, a selected track whose end meets the middle of an unselected
  track keeps that end there and pivots, so it does not move rigidly, unless an end of that
  unselected track also touches the selected one; then that unselected end follows instead. The
  [dockable Router Settings](../pcb/route-planning.md#track-shove) apply Walkaround, Shove and
  Highlight collisions to new routes, D and held drags on a single track with its neighbors
  attached (`pcb.reshape_tracks`). Properties edits track width and via size, and
  [`pcb.set_property`](../automation/headless-mcp.md#set-one-property-on-many-objects) sets one
  property on a list of tracks and vias in one undo step. Footprint moves,
  rotations, flips and alignments carry attached track ends and refuse new shorts.
- On a board with placement dimensions, footprint moves, turns and alignments keep the driving
  and edge-to-edge dimensions: the [connected parts follow](../pcb/placement-dimensions.md#turn-and-move-that-keep-dimensions),
  and a part held to the board origin refuses the edit with that dimension named. Dragging a
  part on the canvas [moves its whole dimension-connected group](../pcb/placement-dimensions.md#drag-that-moves-the-whole-group).
  With [Keep layout](../pcb/placement-dimensions.md#keep-layout) (Place › Keep layout or
  `pcb.set_dimension_follow`), a quarter turn turns the whole dimension-connected group rigidly
  with its driving dimensions; board format 90 stores the setting.
- Select matching… in the canvas menu and `pcb.find_matching_objects` find the tracks, arcs, vias
  or footprints that [share chosen properties](../pcb/select-matching.md) with one object.
- Modify › Merge Tracks and `pcb.merge_tracks` merge collinear and stacked duplicate segments with
  free shared ends in one undo step.
- [`pcb.gloss_tracks`](../automation/headless-mcp.md) shortens selected unlocked track chains
  without crossing obstacles or detaching copper. It supports a dry run and applies in one undo step.
- [`pcb.retrace_tracks`](../automation/headless-mcp.md) reapplies rule widths to selected
  tracks without moving their centerlines, with optional widening steps and dry-run reports.
- Reviewable routing proposals (engine API `board::routing_proposal::RoutingProposal`) project added tracks
  and through vias onto the shared disposable clearance overlay, compare candidate DRC findings
  against the captured snapshot without editing, and commit all added copper in a single undo
  step. Each proposal can add up to 8,192 tracks and through vias combined, subject to the
  remaining board limits. Overlay preview returns an error instead of a partial report if it
  would retain more than 65,536 obstacle decisions across all probes, including clean contacts.
  Existing circular arcs stay in place and participate in clearance and
  connectivity checks. The overlay report follows declared and contacted nets through both new and existing
  routes and checks class spacing even for the first assigned via on an unplaced net. A via
  inside an authored zone on any layer needs an explicit net unless the completed route already
  gives it one. A source hint alone cannot supply that connection. Recapture after removing or refilling pours
  before previewing a candidate. Apply checks the final copper against source net intent (not
  display labels). It rejects new net connections to unassigned pads and bridges between separate
  unassigned pad islands, including through existing stubs. It requires current authority, matching
  board limits, free via centers and an unambiguous closed outline with resolved footprint cutouts.
  Shorts, new violations and incomplete DRC comparisons prevent publication, even when the same
  outline ambiguity appears before and after the proposed edit.
  Diagnostic rule overrides can be previewed but cannot change the limits used for apply.
  Apply enforces a before-and-after board census gate inside the atomic publication check
  (`apply_routing_proposal` and `apply_routing_proposal_with_census`), proving by SHA-256
  record digests, object/layer/lock counts and resolved net memberships that existing
  footprints, drawings, zones, circular arcs, retained tracks and vias stay untouched and that
  only the declared tracks and vias are published; any mismatch rolls back publication with no
  partial edit or history change.
  Removing pours after apply keeps them off through undo and redo until an explicit refill.
- `Session::routing_job_report` takes ownership of the proposal. For a finished run it records
  baseline and candidate DRC (including resolved rules, parallel-run limits and unavailable
  checks), remaining airwires before and after, added through vias and added track centerline
  length in nanometres. `drc.connectivity_before_after` records airwire and missing-terminal
  counts for each snapshot (null if its ratsnest is unavailable). Isolated assigned vias are
  DRC findings, not airwires. Missing terminals or incomplete checks on either snapshot leave
  `unrouted_before_after` and the reference comparison null. DRC totals cover every page.
  A clean candidate needs no full baseline listing; comparing nonzero findings for apply
  requires both listings to fit on one page each. Finished reports reject proposed copper
  touching an unassigned pad. An `incomplete` outcome lists unresolved connections by net
  and endpoints, distinguishing `blocked` from `budget_exhausted` (search stopped before
  determining feasibility). Incomplete, canceled and failed runs retain partial geometry
  counts for diagnosis but cannot match reference limits or apply. Only the live report
  handle can apply its reviewed proposal; a serialized report cannot authorize edits.
  The caller supplies run time, optional peak memory, workload details and reviewed limits.
  `within_reference` is null without a complete comparison, configuration, measurements or
  named limits. A match requires zero candidate findings, no unmet milestones and all four
  measured values at or below their limits. This comparison is not a package qualification,
  a measurement of interactive performance or a fabrication sign-off. The report lists
  unsupported checks separately; no HDI or large-package workload is qualified by this API.
- `Session::routing_job` captures the same review as a resumable job, so a long review can run
  on the shared bounded snapshot queue or behind a receipt. Building the candidate, checking the
  baseline, checking the candidate and assembling the report are four phases (incomplete,
  canceled and failed runs only assemble); one budget unit is one phase, at most one full design
  check of a proposal within the 8,192-item limit. `Session::routing_job_report` runs the same
  job at once, so both give equal reports. A host-owned `RoutingJobs` returns `done` when a
  submit finishes within its budget. Otherwise it returns `pending` with an opaque UUID receipt
  and stage progress; later asks advance the job by their own budget and return `pending` or
  `done`. A report can be collected at most once. An edit, undo, redo, reopen or pour change
  since capture makes the job stale, so the store discards it without publishing a report.
  The store remembers the last 64 collected or stale receipts. While a record is retained, a
  repeat ask from the owning session returns “already collected” or `StaleRevision`. The oldest
  record is evicted first; asking for an evicted receipt returns `NotFound`. Sessions sharing a
  store share four live slots. A submit retires only that session’s stale jobs and is refused if
  the store is still full. Asking from another session returns `NotFound` for both live and
  closed receipts without disturbing the review. Hosts should cancel outstanding receipts when a
  session closes. Receipts are
  runtime state only: never saved, never in undo history, with no format number. Requesting and
  asking are read-only. No MCP command exposes routing receipts yet.
- Modify › Straighten Tracks… and `pcb.straighten_tracks` remove detours and needless corners from
  selected tracks, or from a whole net through the command, between the points a route must keep.
  The change of each net is shown first. See [Straighten tracks](../pcb/straighten-tracks.md).
- `pcb.widen_necks` returns straight segments narrower than their net's preferred width to that
  width where the full width keeps every clearance, the board edge and rule areas, without moving
  the centerline. A preview lists each section with the object or rule that keeps it narrow;
  applying takes the reviewed tracks and the preview's revision in one undo step. It has no menu
  item yet. See [Widen necked tracks](../pcb/widen-necks.md).
- `pcb.replace_track_path` replaces one connected run of segments with a new path between the
  same two ends, such as a meander, in one undo step, with the short, lock and rule-area checks
  of `pcb.add_tracks`. It has no canvas tool yet.
- Properties › Corner radius and `pcb.round_track_corners` replace corners between selected
  segments with tangent arcs in one undo step; differential pairs bend concentrically with a
  constant gap and the report gives each bend's skew. See [Round track corners](../pcb/round-corners.md).
- Loop removal after re-route in the same undo step: `pcb.add_tracks` with `remove_loops`,
  optional `remove_vias` (default true) and optional `dry_run` splits straight segments at
  interior loop contacts to keep outer tails, removes redundant arcs whole, works alongside
  `replacements` and `via_moves` without removing displaced copper, and keeps and reports wider old
  paths, paths with locked copper, paths that touch a copper pour that may carry the same net,
  paths with internal vias that have an explicit net assignment
  (including board-local net assignments) or a test-point mark, and (when `remove_vias` is false)
  paths containing an internal old via; teardrops on removed copper are reported in
  `removed_teardrops`.
- Inspect › DRC and `pcb.check_design` check shorts (including direct pad and via-mediated contact),
  internal footprint jumper net conflicts, clearance to resolved pad contours, width, annular ring, optional hole-to-hole and
  hole-to-copper spacing (see [Board rules](../pcb/board-rules.md#drill-spacing)), an optional
  minimum [solder mask sliver](../pcb/board-rules.md#solder-mask-sliver) between same-side mask
  openings, optional limits on [parallel runs](../pcb/board-rules.md#parallel-runs) of two nets,
  the distance from [decoupling capacitors](../pcb/decoupling.md) to the pins they are tied to,
  [matching group](../formats/matching-groups.md#design-check-findings) lengths and pair skew,
  unrouted connections, board edges and courtyard overlap. Findings appear in the results card, canvas and status.
  A reviewed finding can be [waived](../pcb/waivers.md) with a reason.
- `pcb.census` counts footprints, pads, tracks, vias, drawings and zones without editing the board.
  Layer counts cover pads, tracks, vias, drawings and zones; net counts cover pads, tracks, vias
  and zones. `by_net` contains only resolved names, including a literal `no net`; `unresolved`
  counts objects with no unambiguous name. Track and via nets ignore poured copper.
  Lock counts cover footprints, tracks and vias.
  SHA-256 digests cover footprint, track, via, drawing and zone records, not individual pads,
  pour keepouts, fill results or board settings. Arc tracks and via teardrops are unsupported.
- `pcb.calculate_impedance` is read-only. To resolve Dk from the board stackup, supply
  `selector.report_index` or conditions such as `selector.frequency_hz` to select one pinned report,
  even when only one report contains Dk. An empty `selector` object selects nothing. Omit unused
  criteria rather than setting them to `null`. Frequency must be a positive integer in Hz and
  `report_index` is a 0-based `u32` index. When supplied, `width_nm`
  and `gap_nm` must be positive integer nanometers within the board coordinate range; `forward` requires
  `width_nm` (plus `gap_nm` for differential topologies), `inverse_width` requires `target_z0_milliohm` for
  single-ended topologies or `gap_nm` and `target_zdiff_milliohm` for differential topologies, and
  `inverse_gap` requires a differential topology with `width_nm` and `target_zdiff_milliohm`. A missing
  or invalid request parameter, such as `width_nm` in `forward` mode, an inverse target, or an
  unknown copper layer UUID, is refused with an invalid-parameters error. Missing or
  ambiguous stackup, material or cover inputs return `missing_input` with `reasons`, structured
  `missing_inputs` and no `estimate`. A request gives either `cross_section` or `signal_layer`,
  `reference_layers` and `topology`, never both. The
  [published command contract](../schemas/command-contracts.json) describes both forms.
  The command also checks relationships the schema cannot express. For a stackup request,
  `signal_layer` must not occur in `reference_layers`. For a confirmed `symmetric_stripline`
  section, the front and back spans must have equal `dielectric_thickness_nm`. Violating either
  requirement is an invalid-parameters error. When present, `selector`, each `reference_spans`
  entry and the `cover.coated` payload must be objects, not positional arrays. A bare surface uses
  `cover: "uncoated"` in a confirmed section.
  Surface microstrip requires an outer signal layer; stripline references must bracket the signal. Each
  reference must be separated from the signal by exactly one dielectric gap and no copper. Stripline
  provenance identifies each reference and gap by physical side, with separate heights; symmetric
  stripline requires equal heights. Stack geometries that break those rules, crossed spans and
  embedded microstrip (which needs the other side's dielectric model) return `unsupported` with
  `reasons`, no `estimate` or `cross_section`, and never reach a solver. For single-ended
  [`symmetric_stripline` and `asymmetric_stripline`](../pcb/board-materials.md#single-ended-stripline),
  and outer-layer [`surface_microstrip`](../pcb/board-materials.md#outer-layer-microstrip),
  use `forward` with `width_nm` or `inverse_width` with `target_z0_milliohm`. For
  [`edge_coupled_stripline`](../pcb/board-materials.md#edge-coupled-stripline), use `forward` with
  `width_nm` and `gap_nm` or `inverse_gap` with `width_nm` and `target_zdiff_milliohm` to obtain
  `estimate.zdiff_ohms`, `estimate.even_ohms`, `estimate.odd_ohms` and `estimate.gap_nm`. Other
  complete structures—including `edge_coupled_microstrip` (unsupported until follow-up work builds
  on #1235's single-ended microstrip model)—return `unsupported`. A complete result, except the refusal for an outer trace over hatched copper, returns the typed `cross_section` it used: signal copper thickness, Dk, one
  dielectric span per reference side, and for surface topologies the cover. Pass that `cross_section`
  back with a new `width_nm` or `gap_nm` to try another trial without resolving the stackup again; it
  replaces `signal_layer`, `reference_layers`, `topology`, `selector` and the cover inputs.
  The error names a missing required field in `cross_section`, but a value of the wrong type
  can produce an error without the field name. For a coated surface in a stackup request, the cover
  height and Dk come from `cover_height_nm` and `cover_dk_millionths` when given (source `request`),
  otherwise from that side's
  solder mask recorded in the [stackup](../pcb/board-materials.md) (source `stackup_mask`, rule
  `recorded_mask_thickness_as_cover_over_copper`); an unrecorded mask is `missing_input`, never zero.
  A cover value that is known keeps its value and source in `inputs.cover` (with `source: "unknown"`)
  even while the other is missing. Set `uncoated` to declare a bare surface (`inputs.cover.source: "none"`).
  Both commands return `{revision, impedance}` with `version`, `board`, `status`, `reasons` and
  `method`. An unsupported inner-layer estimate omits `inputs`. Report-level `width_nm` and `band`
  belong to `pcb.estimate_impedance` only. For `pcb.calculate_impedance`, `status` is `estimated` (a
  built-in closed-form estimate), `qualified` (field-solved for this cross-section), `external` (an
  imported value), `missing_input` or `unsupported`; only the first three carry an `estimate`. Its
  `method` block lists the method's name, sources, assumptions, scope/validity, any stated error limits,
  supported structures, accuracy and the laminate-to-cover rule; a structure the method does not list
  is `unsupported` without running it, and a section the method reports outside its validity range is
  `unsupported` with no `estimate`. An optional `model` input is returned separately as
  `requested_model`; it does not select a method.
- `pcb.placement_report` reports total airwire length, crossings between airwires and
  per-net, per-net-class and per-footprint airwire lengths, and capacitor-to-IC distances on supply
  nets, from the accepted ratsnest, read-only, so
  agents can compare placements before routing; see
  [Placement report](../pcb/board-ratsnest.md#placement-report).
- `pcb.propose_swaps` previews pin and gate swaps within each placed part's declared
  groups that shorten its estimated connections. It reports each saving in order and
  the total, excluding routed pins by default. See
  [Swap proposals](../pcb/board-ratsnest.md#swap-proposals).
- `pcb.placement_forces` suggests, for each placed footprint, the move that makes its
  airwires shortest, read-only; **Layers → Force vectors** draws the same moves as arrows. See
  [Force vectors](../pcb/board-ratsnest.md#force-vectors).
- `pcb.analyze_track_capacity` checks every routed track of one addressed net, straight or arc,
  against a requested current and allowed temperature rise with the published IPC-2221
  relationship by default, or with an IPC-2152 chart the caller supplies in the request; no chart
  data is bundled. Vias, pads and zones are named as not checked, unknown copper thickness stays
  unknown, and the read-only report is identical headless and live for requests within live MCP's
  64 KiB first-frame limit (larger charts run headless on a saved copy rather than splitting the
  chart); see [Track current capacity](../pcb/track-capacity.md).
- `pcb.analyze_current_necks` scans every net with authored current intent and reports routed
  tracks, arcs, entered pads and filled zones narrower than the IPC-2221A width that intent
  requires, with actual and required widths. Conflicts, split nets, unavailable fill and unknown
  thickness are statuses, never passes; vias are named as not checked; see
  [Current necks](../pcb/track-capacity.md#current-necks).
- `pcb.inspect_region` lists the footprints, pads, tracks, arcs, vias and zones of one board that
  meet a rectangle, optionally on one copper layer, in pages bounded by records and bytes whose
  continuations are tied to one revision; see
  [region inspection](../automation/board-commands.md#region-inspection).
- One command accumulates the DC voltage drop of one addressed net from a source
  pad to load pads over the routed tree: straight and arc tracks at true lengths,
  via barrels bounded by the published plating range with both bounds reported,
  zones as ideal nodes, and branch currents resolved. Parallel copper, zone
  crossings and unspecified thickness are explicit statuses with reasons, never
  guesses; see [DC voltage drop](../pcb/voltage-drop.md).
- `pcb.measure_routes` reports one addressed net's routed length per copper layer with via barrels
  per layer pair, and the routed path between two of its pads with stubs listed separately.
  Parallel routes and pour-joined pads are `ambiguous`, never guessed; track inspection
  carries `length_nm`. With a differential `pair` it reports the skew each bend of the pair adds.
  A bend with no partner counts as uncoupled; the pair is `unmatched` when the pairing is
  ambiguous (a bend runs beside two), out of order, or one conductor bends on its own between two
  paired bends. See [Route length](../pcb/route-length.md).
- `pcb.measure_signal_path` measures one path from a pad to a pad across nets through two-pad
  series parts: each segment, each part's pad-centre span and the total. Two candidate chains of any length,
  a branching `through` list or a part with more than two pads are statuses with reasons. See
  [Signal paths](../pcb/route-length.md#signal-paths-through-series-parts).
- `pcb.estimate_impedance` estimates one outer-layer trace's impedance, effective Dk and delay per
  millimetre, bare or under solder mask, with Hammerstad–Jensen and a stated mask-to-cover rule.
  Inputs come from a track or a width and the stackup, each with its source. Inner layers and
  sections outside the validated scope are `unsupported`, never extrapolated. A band decision
  needs an explicit error bound. See [Impedance estimate](../pcb/impedance.md).
- `pcb.tune_track_length` replaces one straight segment with a 45° meander that adds a length
  or reaches a net, pad-to-pad or matching-group target, in one undo step, refusing bumps that would break
  clearance. A signal path member is tuned on its longest unshared segment unless a track is
  named. **Route › Tune length** runs it and `pcb.tune_pair_length` from the canvas, with the
  meander's height and side following the pointer. See [Length tuning](../pcb/length-tuning.md).
- `pcb.tune_pair_length` meanders both tracks of a straight differential-pair run together,
  keeping the gap and adding no skew, to add a length or reach a mean-length or matching-group
  target, in one undo step. See [Length tuning](../pcb/length-tuning.md#differential-pairs).
- `pcb.route_pair` routes both tracks of a saved differential pair along a 45° centerline at a
  constant gap, with fan-in from the start pads and optional fan-out to end pads, in one undo
  step, with bends as arcs about one centre when a corner radius is given, changing layers through symmetric through-via pairs at `layer_changes` vertices with
  lengths and skew that count the via barrels when the stackup gives their thickness. Pads off the pair's nets, a gap below the nets'
  clearance, too-tight bends, via pairs without room for their pitch and copper within clearance
  are refused. **Route › Pair** (6) drives it from the canvas: start on a pair pad, click
  where the pair joins (/ chooses where the tracks converge), click centerline vertices, press V for a via pair, and finish on the far pads, with a live dry-run
  preview. No blind or buried via pairs or automatic path search yet. See
  [Differential pairs](../pcb/route-planning.md#differential-pairs) and
  [Interactive pair routing](../pcb/route-planning.md#interactive-pair-routing).
- `pcb.route_bundle` routes 2 to 32 nets side by side along a 45° centerline at a constant gap,
  from pads, vias or track ends and optionally out to matching ends, in one undo step. Orders
  that would cross, too-tight bends and copper within clearance are refused. Saved differential
  pairs in the bundle can keep a gap of their own, chosen nets can get a wider one on both sides, and the
  tracks can keep the spacing of their starts until they close up for their ends. Bends can be
  arcs about one centre, and a segment can step sideways. **Route › Track group** (Shift+X) drives it
  from the canvas: pick the pads, click centerline vertices and finish on the far pads; its canvas menu keeps the
  spacing of the pads or widens the gap around a net. No layer
  changes yet. See [Several nets side by side](../pcb/route-planning.md#several-nets-side-by-side).
- `pcb.resolve_bus_connections` resolves a schematic bus label by name (or sheet and label ID) to
  its board-side member airwires (`{footprint, pad, at}`) and pads (`{footprint, pad}`) in written
  bus order so callers can orient and project chosen endpoints to `{footprint, pad}` for
  `pcb.route_bundle`, reporting unmatched members with an explicit status and excluding all nets
  outside the bus. It is read-only. See
  [Select a bus for routing](../pcb/route-planning.md#select-a-bus-for-routing).
- `pcb.route_quality_report` lists, per net, routed length against the pads' minimum spanning
  distance, closed loops, acute and non-45° corners, dangling ends, vias whose tracks stay on one
  layer and via pairs that hop to another layer and back, each with object IDs and a location.
  It is read-only and bounded by `limit`. A net filter limits the report to one net; a region
  filter keeps only findings located inside it, while net rows and their per-net finding counts
  still cover the whole net. See [Route quality report](../pcb/route-quality.md).
- `pcb.export_specctra_dsn` writes the board as a Specctra `.dsn` design for an external
  autorouter, with net-class rules as `(class ...)` blocks and locked tracks and vias as fixed
  wiring; content it cannot write is listed in
  its findings. Reading routes back from `.ses` and a GUI entry are not available yet. See
  [Specctra DSN export](../formats/specctra-dsn-export.md).
- `pcb.export_idf` writes the board as IDF 3.0 board and library files for mechanical tools: outline,
  cutouts, drilled holes, keepouts and placements with side and rotation, and each part's courtyard
  outline with its recorded height. Parts without a height are listed, not given one. Importing IDF
  and a GUI entry are not available yet. See [IDF export](../formats/idf-export.md).
- **File → Export EasyEDA Pro Board…** and `pcb.export_easyeda_pro` write the board as an EasyEDA Pro `.epru` row database: outline,
  top-side footprints with pad nets, tracks and vias; content it cannot write is listed in its
  findings, and footprints or pads it cannot express exactly refuse the export. See
  [EasyEDA Pro board export](../formats/easyeda-pro-export.md).
- Closed outlines use even-odd nesting for cutouts. Meeting outlines form one union component and
  report `ambiguous_outline`, while disjoint cutouts stay cutouts.
- Native background and browser incremental DRC support cancellation, stage progress, coalesced
  reruns, stale-completion rejection and deferred live MCP checks.
- Backtick highlights nets in the layer color. Starting a route from a trace emphasizes its copper
  automatically. Copper edits that would short nets are refused. The desktop shows a message
  naming both nets; the [command API](../automation/command-api.md#error-codes) error also gives
  the edited object, the copper it touches and, where found, the layer and a contact point. A join
  that cannot be traced to one touch, or lies in a very large copper island, keeps only the two
  net names.
- Footprint reference text can be selected and moved with owner highlighting and airwires.
  Properties can set board-local text appearance or rename the shared designator. The changes
  appear in silkscreen output. Footprints without silkscreen reference lettering show an
  editor-only label that grows with zoom up to a fixed size. Modify › Tidy Reference Text and
  `pcb.tidy_footprint_references` move default references clear of pads, open vias, other references and
  the board edge ([Tidy reference text](../pcb/tidy-reference-text.md)). With several footprints
  selected, Properties and `pcb.set_footprint_reference_settings` change or reset visibility,
  font, height, stroke width, rotation and alignment on all of them in one undo step, keeping
  each position and custom text
  ([Edit the reference text of several footprints](../pcb/bulk-reference-text.md)).
- [Preview one proposed shared reference from a placed footprint](../pcb/single-board-update.md#preview-a-reference-rename-from-the-board)
  in PCB Properties or live/headless MCP, without changing the schematic or printed text.
  Selectable Apply, positional renumbering, other fields and board-driven pin or gate swapping
  remain outside this preview's scope ([#148](https://github.com/tangency-labs/pcbcraft/issues/148)).
- With one unlocked footprint selected, enter a polar radius (for example `100mil`)
  and angle in degrees in Properties. Apply polar moves its anchor from the saved
  placement origin or board zero. Zero degrees points along +X; 90° points along +Y.
  The footprint keeps its rotation and side. Cancel polar discards both inputs.
- In PCB Properties, type a reference (`U1`) or reference and pad (`U1-6`) in
  Go to part or pin and press Enter. `view.go_to_part_or_pin` takes `view` and `query`
  for the same read-only navigation. Enable Pads in Selection Filters for pin inspection;
  hidden or filtered pads aren't selected.
- Properties accepts exact footprint X, Y, rotation and side. The Modify menu and
  `pcb.align_footprints` align or distribute footprints, with
  [exact origin pitch](../pcb/set-pitch-distribution.md) and
  [fixed-reference alignment](../pcb/align-to-reference-footprint.md) available through MCP.
  **Swap Parts** and `pcb.swap_footprints` exchange the position, rotation and side of two.
- **Arrange on Circle…** and `pcb.arrange_on_circle` place footprints at even angles around a
  point and can turn them to face it ([details](../pcb/arrange-on-circle.md)).
- `pcb.place_near_pad` places a footprint next to a named pad of another footprint, with a
  courtyard gap and orientation, and refuses a spot that is blocked or off the board
  ([placing next to a pad](../automation/board-commands.md#placing-a-footprint-next-to-a-pad)).
- Read-only [matching of repeated blocks](../pcb/match-repeated-blocks.md) by accepted parts and
  connectivity (`pcb.match_block_targets`), and `pcb.copy_block_layout` to
  [place and route them like the source](../pcb/match-repeated-blocks.md#copy-the-layout),
  also from Modify › **Copy Layout to Matching Blocks…**.
- F, Modify › Flip or `pcb.set_footprint_transform` flips footprints onto back copper and technical
  layers. Board format 14 stores the side.
- The view-only ruler (Analyze › Measure, Ctrl+Shift+M on desktop) snaps to pads, track ends and vias.
  Design › Flip view and `view.set_board_flipped` give a mirrored bottom view.
- Place › Dimension picks the board origin or a feature of a part, then a feature of another part,
  and adds a [placement dimension](../pcb/placement-dimensions.md#dimension-tool) through
  `pcb.add_relation`, as a driving one when Driving is on.
- Copper supports click selection and deletion. Completing a connection clears its airwire.
  A route is one Undo step. Board formats 12 and 13 added track and via persistence.
- PCB workspace with the shared project Browser, grouped Layers, placement Properties and Board
  setup with board-local physical silkscreen text/stroke/clearance settings, and physical SMD
  pad/body/courtyard rendering alongside legacy pad-center markers.
- Separate package assignment and coordinate-based initial placement through a shared chooser in
  either workspace, with explicit terminal mappings and pinned offline packages.
- Directional footprint box selection with modifier combinations, single-footprint move/quarter-turn
  rotation and selected-footprint deletion through canvas, ribbon and shared GUI/live/headless MCP
  commands, with snapping, cancellation, undo and offline persistence.
- Engine commands for starter SMD packages, a legacy two-pad marker and explicit terminal-to-pad
  lookup.
- One complete Craft Board setup form on first and subsequent opens, with two-layer FR-4/1 oz/1.6 mm
  starting settings, generic material families, a physical silkscreen preview and shareable
  `.pcsetup.json` setup snapshots, for every even copper count from 2 through 64, explicit
  compatible populated-board resolution, layer names/optional membership, cross-section aligned to
  the table and a laminate total, exact optional thickness/tolerance and locked-gap fitting,
  core/prepreg construction and sourced Tg/Dk/Df material revisions.
- Copper-layer roles, base copper and finished copper tolerance/basis, and declared finished board
  thickness with tolerance and minimum through `pcb.set_board_setup` (at least board format 23).
- Front and back [solder mask entries](../pcb/board-materials.md#solder-mask-entries) with
  thickness, Dk, optional loss tangent, material label and source, edited on the Physical stackup
  page or through `pcb.set_board_setup` (board format 59 or later, setup profile 6).
- Sourced thermal conductivity, thermal expansion, dielectric strength and CTI material reports with
  read-only technical details and at least board format 25/setup profile 3 persistence.
- Validated layer catalog and uniform rigid stackup, custom materials, sourced Tg/Dk/Df reports,
  core/prepreg plies, undo and offline persistence through headless commands.
- System clipboard copy/cut/paste and duplicate across panes/windows/instances for mixed footprints,
  outlines, tracks and vias, excluding selections with active footprint locks, explicit
  schematic/layer choices, cut relocation, rotation and atomic undo.
- Explicit CSV/TSV coordinate conversion to Board Outline polylines with units, closure and Y
  inversion.

### Remaining scope

- Manufacturing-profile editors, differential-pair impedance and general layer bindings
  [#76](https://github.com/tangency-labs/pcbcraft/issues/76), shared nets/rules
  [#77](https://github.com/tangency-labs/pcbcraft/issues/77), editable board canvas
  [#54](https://github.com/tangency-labs/pcbcraft/issues/54) and the rest of basic track/via editing
  (push-and-shove, clearance checks) [#95](https://github.com/tangency-labs/pcbcraft/issues/95).

## Unroute a connection

### Available

- [Pad-to-pad unroute](../pcb/unroute.md#unroute-one-connection) via shared headless/live MCP
  commands: preview or remove one routed arm without dropping connections between the other pads.
- [Part unroute](../pcb/unroute.md#unroute-a-part) via shared headless/live MCP: preview or
  remove the eligible routed arms of one placed footprint without breaking retained paths,
  reporting removed and kept copper by net and any lock-blocked pads.
- Lock protection and one-step Undo.

### Remaining scope

- No canvas tool or net-wide removal.

## Pin/pad correspondence

### Available

- [Complete read-only counterpart resolver](../formats/pin-pad-correspondence.md) in the engine and
  headless/live MCP, including shared symbol units, multiple pads per terminal, accepted package
  mappings and explicit unavailable/stale states.
- Legacy `cross_probe` remains compatible. [Per-view inspection selection](../schematic/pin-pad-selection.md)
  through Pins/Pads filters, canvas, Browser and live commands.

### Remaining scope

- Exact cross-view highlighting/Reveal #398.

## Test-point marks and reports

### Available

- [Shared command](../automation/board-commands.md#test-point-marks) to mark placed pads and vias
  for assembly or bare-board testing, independently by board face, with undo/redo and native
  save/reopen.
- [Shared CSV and JSON reports](../automation/board-commands.md#test-point-csv-and-json-report)
  list marked test points for each test purpose with board revision, coordinate origin, units,
  same-side probe clearance and spacing findings, optional density findings, and digest
  metadata for checking staleness.
- [Plot Test Points](../automation/board-commands.md#test-point-plot) exports a vector PDF
  with one page per marked side, viewed from above or below.
- [Choose test points](../pcb/test-points.md) for many nets at once from existing pads and vias
  (Manufacture › **Test Points** or `pcb.choose_test_points`),
  with limits for probe spacing, land size, parts and the board edge, and the kept and new points
  of each net.
- [Rings round marked pads and vias](../pcb/test-points.md#see-the-marked-points) in PCB Layout,
  shown or hidden per view, and [manual marks](../pcb/test-points.md#mark-a-single-pad-or-via)
  from Properties and the canvas context menu.

### Remaining scope

- No variant filtering, IPC-D-356A output, or editor controls to export the report yet.

## Footprint locks

### Available

- [Native storage, inspection and direct placement
  protection](../pcb/locks.md#placed-footprint-locks).
- move, rotate, flip, align/distribute and delete refuse locked targets atomically.
- Active locks are supported in board formats 34, 35 (arcs), and 37 (teardrops). Each PCB view can
  exclude locked footprints, tracks and vias from selection without hiding them.

### Remaining scope

- No footprint lock/unlock command, GUI lock-authoring toggle or routing-obstacle policy yet.
- Clipboard and diagnostic single-file codecs refuse active footprint locks.

## Copper locking

### Available

- Shared GUI/MCP track/via lock command, explicit inspection, atomic protection for
  movement/reshape/size/delete and indirect copper transforms.
- Lock-preserving clipboard copies, undo/redo and native reopen.

### Remaining scope

- Zones and board graphics do not have lock flags (zone locks remain in #81).
- Walkaround treats existing copper as fixed, track shove honors copper locks, and [via displacement
  and connected drag](../pcb/route-planning.md#through-vias-and-connected-segment-drags) preserve locked
  neighbors across layers.
- Further propagation and zone integration remain in #248.

## 3D board snapshots

### Available

- The desktop 3D render workspace supports named-view and fit keyboard shortcuts (`1`–`6` for
  `top`, `bottom`, `front`, `back`, `left`, `right`; `0` for `isometric`; `F` for `fit`) matching
  `StandardView`.
- `pcbcraft-cli snapshot` and headless MCP `pcb.render_snapshot` reuse the shared 3D render
  workspace scene and CPU software rasterizer to produce deterministic PNG snapshots of named views
  without a window, with copper pours filled as in the desktop 3D view; undeclared board thickness
  is labelled nominal. `pcbcraft-cli snapshot` and `pcbcraft-cli mcp --read-only` open the project
  without taking a writer lock or recovering an interrupted save (editable
  `pcbcraft-cli mcp --project` startup still opens through the in-place reader, which can acquire
  the writer lock and run recovery).

- **File → Export STEP…**, `pcbcraft-cli export-step` and headless MCP `pcb.export_step` write
  the [board assembly as STEP](../pcb/step-export.md): the board solid, each placed footprint's
  bound model named by reference designator and, optionally, the outer copper. Do-not-populate
  parts can be left out; parts without a readable model are listed. The CLI and headless MCP read
  models from your own library folders with `--library`. A board without an outline
  is refused, and the same project gives the same bytes.

### Remaining scope

- Part bodies, picking, measuring and sectioning, and variant-aware STEP export
  ([#86](https://github.com/tangency-labs/pcbcraft/issues/86)).

## Implementation notes

**Analyze → Reports → Compare** and headless MCP [compare the board with an earlier copy of the project](../pcb/board-object-diff.md).
The card marks the changes on the canvas and lists them. `file.compare_board` lists added, removed and changed tracks, arcs, vias, teardrops,
drawings, zone outlines and placements, and names other board data that differs.
A Git commit cannot be chosen yet
([#1457](https://github.com/tangency-labs/pcbcraft/issues/1457)).

The physical stack also exposes [derived and named layer groups](../pcb/board-materials.md#layer-groups).
Physical stackup stages copper roles and named memberships; `pcb.inspect_layer_groups`
reads the same IDs/names headlessly. Rule-scoping consumers and live simulation links
remain future work.

Setup edits can be reviewed through `pcb.preview_board_setup` before the shared
Apply command: layer removals/renumbering, affected objects and consent/refusal
are returned with a disposable session-local token. Preview does not dirty the
project or add history. See [setup review](../pcb/board-materials.md#review-a-setup-edit).
The detailed review is available to native command clients and live/headless MCP;
the Board setup form does not yet present it.

DRC and the engine's [snapshot copper query](../pcb/copper-clearance-query.md)
share contact and clearance predicates for pads, straight and circular tracks,
and vias. Queries retain board, snapshot, revision and rule authority, with
conservative candidates and an exhaustive reference.
[Exact circular copper records](../pcb/circular-copper-records.md) support
revision-checked replacement, dry-run diffs, native save and reopen, exact
integer transforms (`pcb.transform_arc_tracks`, `pcb.move_items`) and board
clipboard (`pcbcraft-clipboard/14`). Their geometry contributes to
connectivity, ratsnest, via inspection, clearance, DRC, zone refill and
[native Gerber fabrication export](../pcb/circular-copper-records.md#gerber-export).
PCB Layout offers [circular guide routing](../pcb/radius-routing.md) through
Layout → Route → Follow circle and `pcb.route_circular_guide`. Select a native round
footprint hole, circular graphic or complete circular Board Outline, then connect
endpoints with tangent leads and a concentric arc at a copper-edge clearance.
Alt following is enabled by default and preserves the current route offset.
The optional Radius track tool and `pcb.route_radius`
construct an arc at an explicit centerline radius. Both use validated previews
and one-step Undo.
The Track tool can also route on boards with circular copper.
Walkaround and Shove treat arcs as fixed obstacles through the same route
planner and validated track edit available to MCP. Ordinary straight-track and via
selection and editing, including Drag Track, remain enabled beside arcs, and the canvas
[selects and edits existing arcs](../pcb/circular-copper-records.md#editing-circular-tracks-in-pcb-layout):
click and box selection, move, rotate, delete, clipboard, snapping and
width/layer in Properties. Other board edits work beside arcs too, including
footprint moves, zones, graphics, rules, board setup and Update PCB. A footprint cannot move
while an arc ends on one of its pads. Track merging, unrouting, the voltage-drop context and teardrops still refuse boards containing arcs.
[Straight via teardrop intents](../pcb/teardrop-records.md) use a shared
revision-checked add/remove command with dry-run, per-site rule reports, one
undo step and native save/reopen. Shared native track and via edits regenerate or
remove these intents in the same undo step; browser copper edits refuse active
intents. PCB rendering, routing queries,
connectivity, board DRC and fabrication still refuse boards with active intents.
[Walkaround route planning](../pcb/route-planning.md) (`pcb.plan_route`) uses the same query
to plan single-layer H/V/45° routes round existing copper, including circular arcs, with
class-aware widths, clearances and board-edge clearance without editing. The route
tool uses resumable searches, magnetic target hysteresis and full-path validation
before adopting clicked vertices or vias; final publication still uses one shared
copper transaction. Full preview/commit latency qualification remains under #246.
Captured local queries
now reuse a layer-aware packed index and support disposable geometry overlays;
see the [query contract](../pcb/copper-clearance-query.md) and
[measurement limits](../../tools/performance/baselines/issue244/README.md).

The engine [persistent net registry](../formats/net-registry-storage.md) preserves independent
UUIDs and neutral numbers for meaningful nets, with bounded anchors, split/merge
lineage and explicit ambiguity resolution through shared headless/live MCP
commands. It survives undo, save/reopen and first-board creation without storing
a second connectivity graph. [Differential pair records](../formats/net-registry-storage.md#differential-pair-records)
retain explicit positive and negative net UUIDs and stored review intent.
[Rules](../pcb/net-class-editor.md#differential-pairs) and shared MCP commands can create,
edit and remove them, with one Undo per change. A read-only review lists literal
suffix suggestions and skipped nets without creating pairs. Route › Pair and
`pcb.route_pair` route both nets of a saved pair along the path you give; they do not search for one.
[Length-matching groups](../formats/matching-groups.md) record sets of
persistent nets, signal paths through series parts or differential pairs, with an optional reference member and an absolute or reference-relative
tolerance, authored through shared headless/live MCP commands with Undo, dry runs and
named refusals, or in the PCB editor's
[Matching groups window](../pcb/net-class-editor.md#matching-groups), which shows the
report beside each member. They can be
authored before there is a board and go over to it when it is created. A board saves them in `board.json`. Groups of nets leave the format unchanged;
a group with a signal path needs `pcbcraft-board/89`, and one with a pair or a pair skew
limit `pcbcraft-board/93`, which earlier versions refuse to open.
`pcb.matching_group_report` evaluates them read-only against routed lengths: each
member's length, the target, the deviation and pass/fail, with unmeasurable members
named; a path member adds each segment's length, the length it still needs and its default
tuning segment. DRC reports the same verdicts as
[findings](../formats/matching-groups.md#design-check-findings); the router does not use them yet.
[Net-class assignments](../formats/net-class-assignments.md)
can be authored through shared commands, with retained origins, split inheritance,
merge conflicts and protected class removal. [Class-aware routing, clearance
queries and DRC](../formats/net-class-consumers.md) consume those bindings with effective
dimensions and per-object provenance. A [working-voltage requirement](../formats/electrical-intent.md)
can be declared on persistent nets or classes in Rules or through shared commands. It is reported as
unverified and does not affect routing or checks. [Editor controls](../pcb/net-class-editor.md) use the same commands and scoped identities. Zones,
repeated instances and system registries remain separate work.
[Part groups](../formats/part-groups.md) collect part instances by stable part-instance
ID through shared headless/live MCP commands, with a project-wide catalog,
explicit membership, protected removal, undo and save/reopen. Dense membership
uses compact native storage without reducing the supported set of 4,096 part
instances in 256 groups. Copy/Cut leave groups project-owned; pasted independent
parts start ungrouped. Rules that consume groups are later work. Net-class and
part-group removal commands expose referencing record identities, support
read-only `dry_run` previews, and can explicitly rebind references in one undo
step without cascade deletion. Bulk assignment commands accept 1–4096 complete
target sets, subject to transport byte limits, with per-target dry-run previews.
A changed, accepted request creates one Undo step; a no-op creates none and a bad
target refuses all entries. The schematic Properties panel supports relative class
changes on multiple nets. There is no part-group multi-select widget.

The boardless PCB workspace explains setup, footprint updates and routing, with
explicit Create board and Open schematic actions. Create board opens a disposable
setup draft; Apply creates the board and settings together, while Cancel leaves
the project unchanged. Board defaults and net classes are available after creation.

The engine [single-board update workflow](../pcb/single-board-update.md) previews and
atomically accepts footprint/package and connectivity changes through shared
commands and headless/live MCP. Desired assignments and accepted geometry remain
distinct across offline reopen; package choices can be assigned and saved before
any board exists, then adopted by explicit first-board creation. Deleted schematic parts retain their footprints
until acceptance. The [PCB ratsnest](../pcb/board-ratsnest.md) displays only accepted
logical connections, with per-view visibility, per-net hiding keyed by persistent
net ID, live MCP control and explicit unavailable endpoints. The Update PCB dialog reviews those typed changes from
either workspace in a scrollable change report, with category filters, unfiltered
warning/error totals and clipboard export. Use **Reveal affected parts** on a
selectable row, or activate the message on other rows, to highlight the affected
symbols and existing footprints without approving the update or selecting
objects for editing. Current DRC rows select and frame their reported
footprints, tracks, vias, zones and board graphics in the owning view and highlight
linked schematic parts; findings without bounded objects center the PCB on the
marker, and out-of-date rows do not navigate. Uncheck individual changes to leave
them for a later review. Rows needed together share a choice, missing footprint
choices and pad-override conflicts do not block independent updates, and checked
removals of locked footprints are refused by name. Above the undoable per-board
[removal limit](../pcb/single-board-update.md#confirming-removals) (default 10), the dialog and MCP list the selected parts and require explicit confirmation.
**Relink by designator** optionally recovers lost IDs for unique matching parts
without replacing their existing footprints. By default, the dialog hands
accepted unplaced parts to a spaced cursor group for one-click placement, with
quarter-turn rotation and cancellation. Package assignment returns to the review;
previously unchecked choices require a fresh review. Compatible pad numbers are
preselected for named and unnamed terminals, with
saved choices taking precedence over revision-qualified library defaults. Full change
records remain available in the report, and a placement option can leave the
updated report open. Atomic group placement shares the engine and
live/headless MCP command, while the individual X/Y chooser remains available. Stale or replaced previews require
re-review; legacy current-state adoption and board creation remain separate
explicit edits.

Typed primary quantities captured in accepted board history remain SI-formatted
in PCB Properties and Browser after schematic deletion, until reviewed footprint
removal. Older and untyped history retains its stored text; see the
[native storage contract](../formats/native-project-storage.md).
