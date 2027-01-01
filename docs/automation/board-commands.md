# MCP board and connectivity commands

## Creating a board

`pcb.create_board` adds the project's first board. Without `setup` the board has
only its Board Outline layer and no copper. Initialize the setup before adding
tracks, zones or footprints that require a stackup. Simple footprints can be
placed before initialization. The reply carries `next`:
`{"command":"pcb.initialize_board_setup","board":"<board uuid>","reason":"..."}`,
also when `inspect: false` reduces the reply to the revision. Call
`pcb.initialize_board_setup` with an even `copper_layers` count from 2 through 64
and the current `expected_revision` next. A board created with `setup` already has
its layers and its reply has no `next`.

When `setup` is omitted, initializing keeps the IDs of the technical layers the
board already reports, including the Board Outline layer, so outline drawings stay
on it and an ID read before initializing still addresses the same layer. A
complete `setup` supplied by the caller is adopted as given: keep those layer IDs
in it to preserve them. Only the board document changes.

## Board reference renumbering

[`pcb.preview_reference_renumber`](../pcb/single-board-update.md#renumber-by-board-position)
returns `back_annotation_preview` with the project and board IDs, ordered changes
and a review token. Call `pcb.apply_reference_rename` with that `token` and the
same explicit `board` and `expected_revision` to apply the entire batch or none.

## Board reference rename preview

[`pcb.preview_reference_rename`](../pcb/single-board-update.md#preview-a-reference-rename-from-the-board)
returns one proposed shared part-reference change (or no rows) by explicit board
and placed footprint ID. `inspect: false` still returns the report. The command
never edits the project or issues an Apply token.

## Placement origin

`pcb.set_placement_origin` requires an explicit `board`, `expected_revision` and
`origin`: `{"kind":"board_zero"}`, `{"kind":"outline_lower_left"}` (the lower-left
corner of the Board Outline's bounds, following later outline edits), or
`{"kind":"point","x_nm":...,"y_nm":...}` in board coordinates. `null` removes the saved
origin. It is one undo step, keeps the origin's UUID while its anchor changes, and
ignores a repeat of the current value. Board inspection reports `placement_origin`
with the `authored` record and the `effective` origin outputs use, which is null when
an outline-attached origin has no outline yet.

Fabrication outputs shift every coordinate to this origin and write Y up, as seen
from the top; rotations are unchanged. The export result's `fabrication.origin` names
the `anchor`, its `source` (`{"kind":"builtin"}` without a saved origin, otherwise
`{"kind":"board","origin":"<uuid>"}`), the resolved `at` point in board coordinates, and `axes: "x_right_y_up"`. Without a saved origin, outputs
are measured from board zero. Gerber and Excellon coordinates are both exact
nanometres (Excellon writes six decimal millimetres), so moving the origin by any
whole number of nanometres shifts every written coordinate by exactly that amount.

## Assembly output profiles

`pcb.set_assembly_profile` pins immutable project-owned content. It requires
`expected_revision` and `content`. Omit `profile` to create a UUID, or supply an
existing or portable profile UUID. Content has a positive 32-bit `revision`, a
`name`, and `provenance: {"kind":"authored"}` or
`{"kind":"imported","source":"<human source hint>"}`. The optional `vendor` is
metadata, never a behaviour selector. Names, source hints and vendor metadata
have 1–64 characters without surrounding whitespace or controls; available
profiles have unique names. `bottom_side` defaults to `viewed_from_top`, or is
`viewed_from_bottom`. The schema version (`pcbcraft-assembly-profile/1`) is
independent of content revisions. The command currently requires a project with a
board; it is unavailable in schematic-only projects even though the catalog is
project-owned.

Optional `corrections` has one entry per `library` and footprint `definition`,
with a `rotation` (0–359 whole degrees, counterclockwise from the component side)
and/or a nonzero `centroid` (`x_nm`, `y_nm` in library footprint coordinates, Y
down, each within 100 mm). Each entry must change something. Commands sort entries
and omit zero rotation; an empty array is refused. Integer-valued numbers already
parsed by serde_json are accepted without further rounding. Digits beyond what
the JSON parser keeps are not preserved. Corrections apply across definition revisions; legacy
markers never match. See [placement conventions](../libraries/footprint-schema.md#placement-output-conventions).

An existing ID and content revision is a no-op only for identical content;
different content is a conflict. New content must exceed that identity's revision
watermark. `content: null` retires the named identity without changing existing
adoptions. Reusing an already cleaned revision is refused, even with identical
content; choose a greater revision instead. Undo/Redo also retain issued revision watermarks. An undone pin whose payload is no longer present cannot reuse that revision, even after Save/Open; a higher revision is required. This reservation is local to the saved project lineage, not a global registry across independently edited copies.

`pcb.preview_assembly_profile` requires `board`, `expected_revision`, `profile`
and `revision` (a pinned content revision, or null to clear that board's adoption).
It returns the old/new adoption, changed corrections, bottom convention and actual
affected placement rows before and after, plus an `acceptance` digest. It edits
nothing. `pcb.adopt_assembly_profile` accepts the same parameters and that digest,
recomputing the preview atomically. A stale revision or altered review is refused.
Pinning is not adoption; only explicit adoption changes which profile revision the
board's rows use.
Each edit is one undo step and repeated unchanged adoptions are no-ops. Pinning on
a supported older project adopts the folder, occurrence and allocation metadata
required by the catalog's saved format in that same undo step; existing project,
board and object identities and registered storage roots are preserved. Undo restores profile choices but keeps revision reservations and the storage metadata needed to save them.

Inspection exposes project `assembly_profiles` (identity watermarks and pinned
revisions) and board `assembly_profiles` (explicit revision adoptions), sorted by
identity. Limits are 64 identities including retired and watermark-only ones, 128 retained revisions
and 4096 corrections across retained revisions. Cleanup on edits releases only
unadopted superseded or retired payloads; adopted revisions survive retirement,
offline save/reopen and Undo/Redo. Undo shares immutable payloads. Profiles change
no board geometry or fabrication output. `pcb.export_assembly` applies an adopted
profile to the [placement file](../manufacturing/bom-and-placement.md#assembly-profiles)
only when its `assembly_profile` names it. No import/export wrapper or
profile-management UI is provided here.

## Installed height check

Run `pcb.check_heights` through `execute`, including in a read-only session:

```json
{"command":"pcb.check_heights","params":{"max_nm":2000000,"heights":{"footprint-1":2300000},"side":"front","area":{"min":{"x_nm":0,"y_nm":0},"max":{"x_nm":10000000,"y_nm":8000000}}}}
```

Supply `board` by UUID or omit it for the single board. `max_nm` and the
`heights` object are required. Map up to 4096 placed footprint IDs from that
board to installed heights measured outward from the mounting face. The limit
and heights are whole nonnegative nanometers within the board coordinate range.
Unknown IDs are errors. Omit unavailable measurements, not the placement itself.
Optional filters intersect: `group` is a project part-group UUID, `side` is
`front` or `back`, and `area` is a positive rectangle including its edges.
It selects footprint origins, not body intersections.

`height_check` contains the board target, `max_nm` and matching `rows` in placement
order. Each row reports board, footprint, origin, side and `outcome`:
`within_limit` (including equality), `exceeds_limit`, or `unknown` for an omitted
height. Only known rows include `height_nm`. The query saves no rule or heights,
does not derive dimensions from artwork and does not verify solid clearance.

## Assembly orientation check

`pcb.check_assembly` checks the addressed board, or the only board when `board` is
omitted, without editing it; `execute` returns `assembly_check` with the `board`
target and `findings`. It is a query, so a read-only [headless session](headless-mcp.md)
can run it. There is one warning per polarized package revision placed on
the board that shows no pin 1 or polarity mark and states no zero orientation (see
[assembly orientation](../libraries/footprint-schema.md#assembly-orientation)). Packages without an
orientation statement, unpolarized ones and legacy marker footprints are not reported.
The check is about the library package; adopting an [assembly output profile](#assembly-output-profiles)
can change output coordinates and rotation but does not declare or prove package orientation.
Each finding has a `key` that depends only on the check and the package identity, a
`fingerprint` of the definition and placement IDs and references, `check_kind`
(`assembly.orientation`), `rule_id`, `rule_source` (IPC-7351 sections 7.3.1 and 16),
`severity` (`warning`), `objects` (each placement as `{"id","kind":"footprint","role":"placement","reference"}`
in board order), the `package` (`library`, `id`, `revision`, `name`), `locations`
(one `point` per placement and one `bounds` box) and a `message`. Keys and
fingerprints are the first 128 bits of a SHA-256 digest, in hex. These findings are
not part of `pcb.check_design` yet and cannot be waived.

## Test-point marks

Use `pcb.set_test_point` with the board UUID and `expected_revision` from
inspection. Set `target` to `{"kind":"pad","footprint":"footprint-7","pad":"1"}`
or `{"kind":"via","via":"<via-uuid>"}` using IDs from that board. Set `purpose`
to `assembly` or `fabrication` and `sides` to `top`, `bottom`, `both`, or `null`
to clear that purpose. A pad or via can carry both purposes. The face is relative
to the board, not the footprint's orientation.

Each change is one undo step, and repeating the same mark does not advance the
revision. A marked pad must be a real land, not a legacy placeholder. `pcb.set_test_point`
is currently refused on boards with stored straight via teardrops (`teardrops`). Inspection
includes `test_point` on marked pads and vias, and native save/reopen preserves
it. To relocate a marked object, use Move, not Cut. The marks describe intent,
not checked probe access. On a board with relations, changing test-point marks
is a metadata-only edit and is never refused as `affected_short`.
In the editor, [Properties and the canvas context menu](../pcb/test-points.md#mark-a-single-pad-or-via)
use this command.
[Native storage](../formats/native-project-storage.md#test-point-records)
describes the saved records and compatibility.

`pcb.choose_test_points` marks points for many nets in one step. It picks from the
pads and vias that meet the given probe limits and lists the nets it could not
serve. See [choosing test points](../pcb/test-points.md).

## Test-point CSV and JSON report

Execute `pcb.export_test_points` with the board UUID and `purpose: "assembly"`
or `purpose: "fabrication"`. The result includes `test_points.header`, `test_points.findings`,
and `test_points.files` with two named UTF-8 outputs: the marked pads and vias CSV,
and a structured JSON file with the same header, rows, and findings. `dry_run: true`
returns the same header, file names, and findings without file text. Neither mode
writes files or advances project history, so a read-only session can run both.
File names start with the sanitized project name, board name and purpose. When
these names are long, the project and board names are shortened and followed by an
eight-character hexadecimal hash of the full names, before the purpose
(`<project>-<board>-<hash>-<purpose>`), so every returned name fits in 255 bytes.

The CSV holds only the probe rows and their per-row gaps. The board revision,
origin metadata and finding records, including optional density findings, are only
in the JSON file and the command result. Save the JSON file when you need them.

The test-point columns are `net_index,net,kind,object,reference,pad,side,x_mm,y_mm,width_mm,height_mm,under_part,nearest_part_gap_mm,nearest_probe_gap_mm`.
Pads are ordered by footprint identity and pad label (string order, e.g. `1`,
`10`, `2`), then vias by UUID. Each
object appears once, including points marked `both`. X is right and Y is up,
viewed from the top and measured from the same [origin](#placement-origin) as a
generic placement row. Distances are millimetres to six decimal places; size is
the pad's nominal land width and height or the via diameter in both columns.
Via rows leave `reference` and `pad` empty. CSV text fields are quoted when
needed and rows end with CRLF. By default, an apostrophe prefixes authored
text that resembles a spreadsheet formula. Use `raw_csv: true` only for
interchange that needs exact text; the CSV file name then ends in `-raw.csv`.
Do not open raw CSVs from untrusted projects as spreadsheets with formula
interpretation enabled. Import authored text columns as text if your spreadsheet
does not honor the apostrophe prefix.

Probe-access checks compare each probe against other footprints on the same board
side (using each footprint's courtyard graphic when present, otherwise its body
outline; `header.part_outline` records `courtyard`, `body`, `mixed`, or `none`)
and against other probes sharing a board side. Circular outlines use the authored
radius. Body checks combine ordinary and technical-layer fabrication shapes,
falling back to silkscreen shapes and then the pad envelope. Text and dimensions
are not body outlines. Open outline paths use a conservative bounding box.
Optional parameters are
`min_probe_spacing_mm` (default `1.27`), `min_part_gap_mm` (default `0.5`),
`allow_under_part` (default `false`), `max_probes_per_cm2` (default off), and
`density_cell_mm` (default `10`, rounded to the nearest nanometre with a 1 nm
minimum; the effective size is reported in the header). Each probe-access finding (`probe_under_part`,
`probe_too_close_to_part`, `probes_too_close`, `density_exceeded`) carries `x_mm`
and `y_mm` coordinates for navigation. A probe on the bottom under a top part
does not trigger a finding. With `allow_under_part: true`, `under_part` remains
populated and `nearest_part_gap_mm` stays zero for a probe under a part.
The report omits `probe_under_part` but still checks the nearest same-side part
that does not contain the probe and reports its gap in `probe_too_close_to_part`.
At most 1,000
`probes_too_close` pairs are emitted per report in deterministic row-pair order;
when additional violating pairs exist, `header.probes_too_close_truncated` is
`true` while every row still reports `nearest_probe_gap_mm`. Spacing and part
clearance are checked against the configured whole-nanometre limits before
rounding distances for display. A gap just below a limit can therefore display
as equal to it and still trigger a finding; exact equality does not.

The report header records `purpose`, `units` (`mm`), `origin`, `opening` (an
opaque identity of the session's current opening of the project), `board_revision`
(current session revision) and a canonical `board_digest` (SHA-256 of board
inputs), so positions can be reproduced and staleness can be checked.

An exported report always has `header.stale: false`. Editing the board does not
update a saved report or reply, so the saved flag alone does not show that a
report is current. Callers must run `Session::check_test_point_report_staleness`
on the saved JSON or reply; it sets `header.stale` in the value it is given. In
the opening that exported the report, any later revision makes it stale. In any
other opening, including another session or a reopening of the same file, only
changed board inputs make it stale, so revisions spent on other projects do not
matter.

The one-based `net_index` distinguishes accepted nets that happen to have
identical names and is local to the accepted snapshot. A point without a
resolved net still appears, with both net fields blank. A pad with no accepted
terminal of its own takes the net of its internal jumper group when that group
has exactly one accepted net. A via's net comes from copper islands connecting
it to accepted pads (directly or through tracks and other vias), including such
jumper pads; an explicit via net assignment alone is not used, and a via not
connected through copper to any pad with an accepted net stays blank. A via
connected through copper to several accepted nets is reported as
`ambiguous_via_net` with its net fields left blank. Pending schematic
connections are not used. A board with placements and no accepted baseline, or
with an unresolved placement origin, cannot produce the report. When a marked
via needs net resolution, both export and dry run refuse boards with more than
256 total pads, tracks and vias (legacy placeholders and zero-pad footprints
count as one per placement). The same 256-object limit also applies to the sum
of projected copper lands, tracks and vias: layer overrides can split one pad
into several lands. Pad-only reports skip both limits. All reports (pad-only,
via-only, and mixed, in both export and dry run) enforce a synchronous cap of at
most 8,192 marked test points and a deterministic probe-access work budget
(8,000,000 units across part-outline projection and spatial clearance/spacing
queries), refusing boards that exceed either limit rather than blocking the
caller. Stored circular copper arcs or straight via teardrops also prevent via
net resolution in either mode. A purpose that does not need a via walk can still
report from accepted pad membership.

This covers marked test-point export and geometric probe access, not per-net
coverage, copper exposure, or assembly variants. It does not generate a
bare-board electrical netlist.

## Test-point plot

Run **Plot Test Points** in command search or execute `pcb.export_test_point_plot`
with the board UUID and `purpose` (`assembly` or `fabrication`). It uses the
[report](#test-point-csv-and-json-report) positions and default checks without
editing the project. Mark at least one point for that purpose first. The same
baseline and placement-origin requirements as the report apply.

The vector PDF shows closed board outlines when available and a dot at each probe
center. Only sides with marks get a page, top first. The bottom view mirrors X
as seen from below. A `both` mark appears on both pages but is one report row.
The pages share a scale fitted to the board and marks, not a 1:1 print scale.

The reply includes `revision`, `file` (`name`, `encoding: "base64"`, `contents`),
`sides` (`front` and/or `back`) and `points` (dot counts in page order). Save the
decoded file as the suggested `…-test-points.pdf`. Live MCP replies are limited
to 16 MiB, including base64 encoding and the JSON reply envelope; if a live call
returns `cap_exceeded`, use **Plot Test Points** in the desktop editor or run
`pcb.export_test_point_plot` in a headless session.

## Via protection

Use `pcb.set_via_protection` with the board UUID, `expected_revision`, a
`protection` of `open`, `tented_top`, `tented_bottom`, `tented`, `plugged`,
`filled`, `filled_capped` or `null`, and either `vias` or `board_default: true`.
It is one undo step, a repeat does not advance the revision, and locked vias
accept it. It is refused on boards with stored `teardrops`. See [via protection](../pcb/via-protection.md) for the mask openings,
the `-Via-Protection.csv` fabrication schedule and storage.

## Saved board defaults

`pcb.set_rules` requires an explicit `board`, `expected_revision` and complete
`rules` values, or `rules: null` to restore built-in defaults. Board inspection
reports authored records and effective values with stable rule IDs and per-field
provenance. DRC resolves saved limits; request overrides can tighten authored
minimums/maximums but cannot weaken them or persist a change. It also reports via
diameter and drill bounds. Omitted dimensions on track/via creation use the same
preferred sizes as the GUI. See [board-rules.md](../pcb/board-rules.md) for the full
property, precedence, compatibility and undo contract.

## Overlapping symbols

`schematic.check_overlaps` takes no parameters and returns a read-only,
revision-qualified `overlap_check`, also with `inspect:false` and in read-only
sessions. Its `sheets` array lists only sheets with overlaps; each entry names
the `sheet`, its `name` and `groups`, and each group lists its `symbols` (stable
`symbol` ID and displayed `reference`) with the `bounds` covering them in
nanometres. `total_groups` and `total_symbols` count every group. A symbol's body
is its own drawing after rotation, mirror and position; pin leads, fields and
wires are excluded, and bodies that only touch do not overlap. Text inside the
drawing counts by its anchor point only. This is the rule behind the editor's
[overlap badge](../editor-guide.md#overlapping-symbols); free text, labels and pin
names are not checked yet.

## Intentional no-connect targets

`schematic.set_no_connect` uses `target: {"part":"component-N","terminal":"1"}`
for a logical pin, or `target: {"junction":"junction-N"}` for a physical open
wire end, plus `marked` and `expected_revision`. Both forms use the same edits
as Q and the Capture tool. To mark or clear many at once, send `targets`, a
list of 1 to 4096 such objects, instead of `target`; every listed target gets
the same `marked` state. The published parameter schema requires exactly one
of `target` and `targets` with a top-level `oneOf`, so a schema validator
refuses a call with both or neither, as the command does. The list is checked
as a whole before anything changes and is one revision and one Undo step. An unknown or malformed target
refuses the whole call with an error that starts `targets[N]` and the target's
value, and the revision stays the same. With `marked: true`, so does a wire end
that is not dangling or a target past the marker limit. Removing marks
(`marked: false`) has no dangling-end requirement, so a list can clear retained
marks whose wire end has since been connected. A target
already in the requested state, or listed twice, is left unchanged, and a list
that changes nothing is a no-op. This includes a marked pin whose placed
appearance was removed or whose electrical type changed after it was marked:
marking it again keeps the stored mark and its captured type, and
`schematic.check_no_connects` keeps reporting the conflict. To capture the new
type, remove the mark and add it again. `schematic.check_no_connects` returns a read-only,
revision-qualified report even with `inspect:false`; its `markers`/`findings`
arrays describe pins and `wire_markers`/`wire_findings` describe wire ends.
Totals and truncation cover both. These markers record intent without changing
the real netlist or physical DRC. See the [contract](../schematic/no-connect-markers.md).

Schematic selections may include an optional `no_connects` array of the same
pin/wire target objects. `view.select` exposes marker selection and
`view.set_selection_filters` accepts `no_connects`. Passing these targets to
`schematic.delete_items` removes only the selected markers, or combines them
with ordinary owner deletion in one undoable transaction. Target validation is
sheet-scoped and revision-checked. Copy/group-move selections must include each selected marker's owner; standalone
marker geometry is not persisted. A direct wire-end X drag uses the existing
`schematic.move_junction` command and preserves marker identity.

A placed no-connect mark blocks new wire attachments at that point. Shared
wire drawing, pin connection and endpoint attachment commands reject the edit
atomically with “Remove the no-connect marker before connecting a wire.” This
also covers coordinate and wire/at aliases. Remove the mark through the same
commands or Delete before connecting; saved conflicts from older projects are
preserved and remain reportable.

## Electrical rules check

`schematic.run_erc` runs every rule in the ERC registry in a fixed order and
keeps the result as the session's ERC report. Both ERC commands require an
open project, work with `inspect:false` and do not change project data,
revision or undo history. A successful run returns `revision`, `status` (set to
`"current"`) and `erc_report`. Pass `{"strict":true}` to `schematic.run_erc` to
include passive-only nets, or toggle **Strict** in the ERC dialog to rerun in
that mode (`erc_report.strict` defaults to `false`). A run also accepts an
optional `severities` object, for example
`{"severities":{"lone_global_label":"warning"}}`. The rule accepts `ignore`
(default), `warning` or `error`. Leaving out the object or its rule uses the
default; unknown rule names or values are rejected without replacing the
previous report. `power_budget_margin_percent` (an integer from 1 to 100,
default 80) sets when `power_budget` warns; the ERC dialog has the same
setting. `schematic.erc_report` takes no parameters.

The `erc_report` object contains `project`, the `revision` it ran on, `strict`,
`severities` (including defaults), `total_findings` and a `rules` array. [Waived findings](../schematic/erc-waivers.md)
are left out of the rules and the counts; the report lists them in `waived` and
waivers that no longer apply in `stale_waivers`, both omitted when empty. Each rule has a stable `rule` id,
`title`, `total_findings`, `truncated` and a `result` keyed by result kind.
The rules, in this order, are:

- `no_connect`: `result.no_connect_check` matches what `schematic.check_no_connects`
  returns under that key, except that waived findings are left out of its lists and
  counts and appear in `waived`. `schematic.check_no_connects` ignores waivers, so use
  it when a decision must count every no-connect finding; use `schematic.run_erc`
  for the result after accepted findings.
- `bus`: `result.bus_check` lists bus and bus entry findings with `key`, `rule`,
  `severity`, `sheet`, `object` and `at`. A finding also has `names` when it has
  any: the bus label IDs for `bus_label_conflict`, otherwise the net or member
  names involved (see
  [bus wires and entries](../schematic/net-labels.md#bus-wires-and-entries)).
- `hierarchy_pairing`: `result.hierarchy_pairing` contains
  `unmatched_hierarchical_label` errors for hierarchical labels on sheets without a
  parent sheet-symbol placement. Findings name the label and give its sheet path and
  position. The result includes at most 256 detailed findings, with the exact
  `total_findings` and a `truncated` flag.
- `undriven_input`: `result.undriven_input_check` warns once per wired or named net
  with an `input` but no `output`, `bidirectional`, `tri_state`, `open_collector`,
  `open_emitter` or `power_out` driver. The selected function determines the
  type, falling back to the primary type. A power symbol on the net supplies its
  inputs. So does a resistor, recognised as for `missing_pull` below and not
  marked do-not-populate, whose other end is on a net with a driver or a power
  symbol, such as a pull-up, pull-down or series resistor; a capacitor or a chain
  of resistors does not. Each finding names the net and lists up to 64 receiving
  terminals with sheet positions, `total_receivers` and `receivers_truncated`. The
  report keeps up to 256 findings with exact totals. Pins sharing a contact without a wire or name stay in the no-connect check.
- `multiply_driven`: `result.multiply_driven_check` checks the same six physical
  driver types against the [default conflict table](../schematic/erc-pin-conflict-table.md).
  A net gets one finding at the highest non-OK severity, with `conflicting_pairs`
  listing the type pairs. Sheet interfaces connect nets without adding drivers.
  Power-symbol terminals name the net and do not count as drivers, even when
  declared as `power_out`. Ordinary component `power_out` pins still count.
  Each finding lists up to 64 involved `drivers` with sheet positions,
  `total_drivers` and `drivers_truncated`. The report keeps up to 256 findings
  with exact `total_findings` and `total_errors`.
- `pin_conflict`: `result.pin_conflict_check` evaluates pin-type and
  hierarchical-interface conflicts from connection-kind counts against the
  [pin-type conflict table](../schematic/erc-pin-conflict-table.md), with exact
  totals and bounded participating-endpoint lists. A conflicting driver pair can
  appear here as a cell and in `multiply_driven` as part of the net summary.
- `voltage_rating`: `result.voltage_rating` compares part voltage ratings with the
  declared net voltages, for the part categories that have a
  [rating rule](../schematic/voltage-ratings.md). `findings` lists the parts over
  their limit, `not_checked` the parts that could not be compared, each with a
  `reason`. Unchecked parts do not count as findings or as passes. A part over its
  limit with a pair of nets that could not be compared is in both lists (or in
  `waived` and `not_checked`).
- `capacitor_polarity`: `result.capacitor_polarity` independently checks
  [polarized capacitors](../schematic/voltage-ratings.md#capacitor-polarity).
  A reversed part has one error with `positive` and `negative` terminal IDs,
  net names, net UUIDs and signed decimal volts, plus navigable `appearances`.
  `not_checked` gives reasons separately. Each list holds up to 256 entries
  before the shared reply budget; totals count beyond the lists.
- `multiple_net_names`: `result.multiple_net_names_check` reports once per net
  that carries [more than one name](../schematic/net-labels.md#several-names-on-one-net).
  Each finding has `severity` (`error` when two power symbol names meet,
  otherwise `warning`), `net_id`, `net_name` (the resolved display name: the
  chosen primary alias, qualified as `<path>::<primary>`—and `~<digest>` if
  equal paths also collide—when another net in the project shares that primary
  name), `resolution` (`"bytewise_smallest_name"`, the primary alias selection
  rule that picks the UTF-8 bytewise smallest authored name before project-wide
  qualification), the sorted `names` and `power_names`, and up to 64 `anchors`,
  each with `kind` (`power`, `global_label` or `local_label`), `name`, `sheet`,
  `object` and `at`, plus `total_anchors` and `anchors_truncated`. The report
  keeps up to 256 findings with exact `total_findings` and `total_errors`.
- `missing_pull`: `result.missing_pull_check` warns once per wired or named net
  with an `open_collector` or `open_emitter` pin and no pull resistor. An
  `output` or `power_out` pin on the net exempts it, since it drives both
  levels; `tri_state` and `bidirectional` pins do not. A net with a declared
  supply is held by it. A pull resistor is a part with exactly two `passive`
  pins and positive resistor identity — either an explicit `simulation` binding
  with `model: "resistor"`, or a bundled `resistor` / `resistor-iec` definition
  from `basic-components` (including legacy `starter` saves) — with one pin on
  the net and the other on a net with a declared supply. Without a simulation
  binding, the saved definition must match the bundled revision, not just its
  library address. Older copies can omit source attribution. An explicit
  non-resistor model disqualifies the part. A declared supply is a power
  symbol's terminal or a `power_out` pin, never a net or label name.
  Non-resistive two-terminal passives (such as capacitors, inductors, diodes,
  fuses and switches), custom symbols without a `resistor` simulation binding,
  and passives with more than two pins (such as resistor arrays) are not
  recognised, regardless of reference prefix or display name. Rail polarity and
  `do_not_populate` are not checked. Each finding lists up to 64 open pins with
  sheet positions,
  `total_open_pins` and `open_pins_truncated`. The report keeps up to 256
  findings with exact totals.
- `single_pin_net`: `result.single_pin_net_check` warns when a wire or name
  reaches just one logical component pin. Look for a stub or a misspelled
  label. Unwired, unnamed pins stay with the no-connect check. A power symbol's
  declared supply terminal and pins of type `no_connect` do not count as
  physical connections.
- `passive_only_net`: `result.passive_only_net_check` is disabled by default
  (`enabled: false`). Strict mode warns once per wired or named net with at
  least two pins, all passive. Such nets can be intentional, for example a
  junction between two resistors. Both rules list up to 256 findings and 64
  addressed `pins` per finding with `total_pins` and `pins_truncated`.
- `label_names`: `result.label_names` reports project-wide label-name findings,
  even without a wire between the labels. `case_only_names` groups distinct
  local, global and power names whose Unicode lowercase spellings match, such as
  `CLK` and `clk`. `local_global_same_name` groups local and global text labels
  with the same exact spelling, excluding power symbols. When enabled via
  `severities.lone_global_label`, `lone_global_label` identifies one global
  label by sheet and object ID if no other global label or power symbol uses its
  exact spelling; local labels and differently cased spellings do not count as
  partners. All three compare resolved names and ignore bus and hierarchical
  labels. The `key` is the rule followed by `/` and the percent-escaped
  lowercase (case-only) or exact (local/global and lone global) spelling. Keys
  longer than 256 bytes use `long/` and a fingerprint instead of the escaped
  spelling. `findings` lists up to 256 findings in key order, each with up to 64
  `names` in byte order and 16 `placements` per name (`source`, `sheet`,
  `object`, `at`). `total_findings`, `total_errors`, `total_names` and
  `total_placements` count omitted entries; `truncated` flags shortened lists.
- `power_budget`: `result.power_budget` compares the stated load currents on each rail
  with the [rated output current](../schematic/power-budget-and-supply-range.md) of
  its one source. A sum above the rating is an error; a sum above `margin_percent` of
  it is a warning. Each finding has `rated_output_amps`, `load_sum_amps`, `percent`
  and its `contributors`. `total_within_budget` counts the rails that pass.
- `supply_range`: `result.supply_range` compares the declared DC voltage of a rail with
  the `supply_min`, `supply_max` and UVLO of each consumer input. Findings are
  `supply_above_max`, `supply_below_min` and `supply_below_uvlo` errors with the rail
  voltage and `bound_volts`. `total_within_range` counts the inputs that pass.
  Both rules list what they could not compare in `not_checked`, each with a `reason`;
  these entries are neither findings nor passes. Each list holds up to 256 entries
  before the shared reply budget; totals count beyond the lists.

Two runs on one revision with the same options and equal severities return
identical bytes.

`schematic.erc_report` reads the cached report without running anything.
Before the first run it returns `status: "not_run"`. After an edit, Undo or
Redo it returns `status: "stale"`, `report_revision`, `strict` and `severities`
(the previous run's mode and severities), and `rerun_params`
(`{"strict": ..., "severities": ...}`, plus `power_budget_margin_percent` when
it was not 80), with no findings. In both cases `rerun` names the command to
run next; pass `rerun_params` on a stale report to repeat the previous options.
Closing, opening,
creating or importing a project discards the previous project's report. The
ERC dialog shows the same report and allows live MCP to read it while the
dialog is open; edits remain blocked by the dialog.

## Differential pairs

`nets.propose_pairs` reads `expected_revision` (encoded as an unsigned 64-bit
JSON integer token without a fraction or exponent) and returns `revision` and
`pair_proposal` even with `inspect: false`. It is also available in a
`--read-only` session and runs through the live editor's deferred worker queue
without consuming a commit grant. The proposal has `pairs` (each with `name`,
`positive` and `negative` net UUIDs, and the two literal suffixes in `pattern`)
and `skipped` (each with a matched `name`, `net` UUID or `null`, typed `anchor`,
and `reason`). Omit both suffix arguments for `_P`/`_N`, `+`/`-`, `_DP`/`_DN`;
supply both `positive_suffix` and `negative_suffix` to replace the defaults with
one custom pattern. Suffixes are case-sensitive literal text of 1–32 Unicode
code points, without surrounding Unicode whitespace or control characters, and
neither suffix can end with the other. Names without a matching suffix are not
listed. Local labels and ports match only within their declaring sheet
occurrence; explicitly global labels and power names use the project-wide
namespace.

Skipped reasons are `missing_partner`, `already_paired`, `partner_already_paired`,
`needs_persistent_id`, `partner_needs_persistent_id`, `ambiguous_match` or
`invalid_pair_name`. Competing spellings and distinct electrical partners are
ambiguous, even when one partner is local and the other is global. Equivalent
local, hierarchical cross-sheet, or global declarations for the same two
electrical nets count as one match. More than 4096 matching nets returns
`cap_exceeded` instead of an incomplete list. The query never creates a pair,
changes history, or promotes a derived net; create any reviewed pair separately
with `nets.create_pair` and a current revision.

`nets.create_pair`, `nets.update_pair` and `nets.remove_pair` take
`expected_revision` and a `pair` UUID. Encode the revision as an unsigned
64-bit JSON integer token without a fraction or exponent: for instance, `1`,
not `1.0` or `1e0`. JSON Schema's `integer` type checks the numeric value, not
its original token. Use a fresh UUID to create a pair, or read its saved UUID
from `project.inspect` (`project.net_registry.pairs`) for updates and removal.
Create and update also take `name`, `positive` and `negative`. A name must be
trimmed, control-free, and contain 1–200 Unicode code points. UUIDs are non-nil
hyphenated strings; the engine compares parsed identities regardless of letter
case. The two members must be distinct persistent net UUIDs in the open
project's registry and cannot belong to another pair; new pairs and changed
endpoints require active (live) net members. Display names do not
identify pairs or nets. Remove takes only the pair UUID and revision and leaves
both member nets in place. Update preserves the pair UUID; renaming without
changing endpoints keeps stored review state, while changing an endpoint or
passing `reviewed: true` clears `NeedsReview` back to `Active` once both
resulting member nets are active (passing `reviewed: true` when either member
is inactive returns `invalid_params`). Identical edits do not advance the
revision. All three commands
require an edit-scoped session; read-only sessions return `out_of_scope` on both
direct and prepared edit entry points.

Set `dry_run: true` on any of the three commands to validate it and return a
`pair_change` with `changed`, `before` and `after`, even with `inspect: false`.
A missing record on either side is `null`. Dry runs do not publish state or add
history. To apply the proposed edit, send the same parameters without `dry_run`.
These commands honor the caller's command API version pin, including dry runs.
For live MCP and Assistant requests, cancellation before the commit grant
leaves the document and history unchanged. Previews and identical updates do
not consume the grant.
When an applied create is answered with `inspect: false`, the reply carries
`revision` and `pair`: the stored record in the same shape as
`project.net_registry.pairs` (`id`, `name`, `positive`, `negative`, and `state`
when review is needed).
A stale revision returns `stale_revision`; a missing pair on update or removal
returns `not_found`; exceeding the pair count, registry byte limit, or native
per-file or project byte budget returns `cap_exceeded`. Each applied change has
one Undo step, and none alters
connectivity or copper. See the
[native relationship contract](../formats/net-registry-storage.md#differential-pair-records).
To route both tracks of a saved pair, pass its UUID to `pcb.route_pair`; see
[Differential pairs](../pcb/route-planning.md#differential-pairs). To route up to 32 nets next
to each other along one centerline, use `pcb.route_bundle`; see
[Several nets side by side](../pcb/route-planning.md#several-nets-side-by-side).

## Explicit net-class rules

`net_classes.create`, `net_classes.update` and `net_classes.remove` author the
project catalog with `expected_revision`, without creating a physical board.
`net_classes.inspect` reads that catalog, while `net_classes.resolve` combines
explicit `classes` and optional `other_classes` UUID sets with built-ins or an
explicitly addressed `board`. Both queries return their data with `inspect: false`.
See the [property, conflict and storage contract](../formats/net-classes.md) for examples
and precedence. Both authoring commands accept an optional sparse `thermal` object
(`connection`, `thermal_gap_nm`, `spoke_width_nm`) that zone fill applies to pads
of the class's nets; project inspection reports each zone's `effective_thermal`. `nets.inspect_classes` discovers current typed targets without
promotion; with a target it returns bindings, origins and conflicts.
`nets.find_class_candidates` previews authored names matching a `*`/`?` pattern
and returns typed targets and current classes in strictly bounded pages
(`offset`, `name_offset`, `limit`, `max_bytes`, `expected_revision`) across
`candidates` then `unregistered`, with a revision-pinned `next` continuation
when more matches or split aliases remain. It returns data with `inspect: false`
and does not edit the project. See
[pattern candidates](../formats/net-class-assignments.md#pattern-candidates)
for applying reviewed choices with `nets.set_properties`.
`part_instances.find_group_candidates` likewise previews part instances whose named
part field matches a value pattern, with their complete group sets, and does not edit
the project. See [field candidates](../formats/part-groups.md#field-candidates) for
applying reviewed choices with `part_instances.set_groups`.
`nets.set_classes` takes `target` and `classes`; only a real single edit can
promote an eligible derived target. `nets.set_classes_bulk` takes
`targets: [{target, classes}, …]` for distinct registered nets. For relative
add/remove edits, use `nets.set_properties`, which accepts up to 64 targets and
can promote eligible derived nets. `part_instances.set_groups` takes
`part_instance` and `groups`; `part_instances.set_groups_bulk` takes
`part_instances: [{part_instance, groups}, …]`. The bulk commands are additive
to command API 4. The engine accepts arrays of 1–4096 rows; transport byte limits may
require fewer rows. An authenticated live request must fit in 64 KiB including
the authentication envelope, and a stdio request must fit in 16 MiB. Both limits
exclude the line terminator. The 1,000 persistent-net engine fixture is not a
single live request. A valid-size bulk array reports one reason and zero-based
index per refused row, including malformed rows. A malformed envelope, stale
revision or failure of final candidate validation is a request-level error. A
changed, accepted request adds one Undo step; an all-unchanged request adds none.
`dry_run: true` returns per-target `assignments` with `before` and `after` sets
and the unchanged `revision`; net entries contain full bindings with origins.
Assignment previews and queries retain their payload with `inspect: false`.
Live assignment previews must fit in the editor's 16 MiB JSON reply, including
its result envelope but excluding the line terminator. If the reply would exceed
that limit, MCP returns a readable tool error with
`structuredContent.error.code` set to `cap_exceeded` and the limit in
`structuredContent.error.details.max_reply_bytes`.
The project is unchanged; preview fewer targets per request. This reply limit
also applies to single-target previews, but does not change engine limits,
headless previews or how edits are applied. In the live desktop app, both bulk
assignment commands prepare off the editor thread with cancellation points and
recheck snapshot currency, modal guards and the final commit grant before
publishing an effectful edit. See the [assignment contract](../formats/net-class-assignments.md) for target shapes
and protected removal/rebind. Removal commands for net classes
and [part groups](../formats/part-groups.md) accept `dry_run: true` to return references
without editing, including with `inspect: false`; the current `expected_revision`
is still required, and a supplied `rebind` must name a different existing destination.
A preview without rebind succeeds. Real class/group removal with authored references
and no rebind is an MCP tool error with readable text and
`structuredContent.error = {code: "invalid_params", message, details: {references}}`;
the code is unchanged from earlier builds and `details.references` is the added key.
Net references are `net_assignment` records with `{project, scope, net}` addresses;
group references are `part_membership` records with `part_instance` addresses.
The preview and `details.references` list only authored net assignments and
part memberships. Board parallel run limits also block net class removal unless
`rebind` updates them. A `clearance_to` entry in another class that names the
source blocks removal even with `rebind`.
Preview success/refusal preserves the snapshot and both history stacks;
it queries references rather than simulating final edit validation. Both live and
headless calls use the same coded failure contract. Only the engine's typed
refusal supplies references; diagnostic text is never parsed as error data.
These are command-response records, not saved project formats. Live calls additionally obey the
editor's refusal policy; loopback transport coverage does not establish OS-window
or rendered-platform behavior.
`pcb.route_rules` inspects effective
sizes, clearance and conflicts at an addressed copper contact without mutation,
including with `inspect: false`. Omitted routing sizes use that contact's class
preferences; explicit changed copper must satisfy applicable hard dimensions.
Queries and DRC retain per-object class IDs, revisions and assignment origins.
See the [consumer contract](../formats/net-class-consumers.md) for parameters, provenance,
stale authority and operation-specific conflict behavior.

Standalone via net intent uses `pcb.add_via` with optional `target`, or
`pcb.set_via_net` with `vias` and either `target` or `automatic: true`. Both share
revision-checked GUI transactions. See [via net assignments](../pcb/via-net-assignments.md)
for target qualification, inspection and unresolved-state behavior.

`pcb.add_via_array` places 2 to 16,384 standalone plated vias in one edit, within
remaining board capacity, in either a headless session or the open editor. Set
`origin` to the first linear center and supply a nonzero signed `step` vector,
or set `origin` to the circle center and supply `radius_nm`.
Supply `count`, `via_diameter_nm`, `via_drill_nm` and `expected_revision` in both
cases. The new vias have independent IDs and no explicit net assignment; they
follow contacted copper. See [via arrays](../pcb-layout-workflow.md#place-a-via-array).

## Resolved nets of routed copper

Tracks carry no net of their own: their net follows from the copper they touch.
Board inspection reports it on every record in `tracks`, `arcs` and `vias`,
from the same copper islands that resolve via nets, computed once per board:

- `net`: the island's display net name, or null.
- `net_id`: the UUID of the active persistent net behind that same name, for
  persistent targets and `nets.*` commands. It comes from the membership that
  named `net`, and must have the same registry name. It is null when `net` is
  null, when the net has no single active persistent identity (see
  `net_registry`), and for board-local nets such as those from KiCad import,
  which have none; it never names a different net.
- `net_status`: `resolved` when `net` is set; `none` when the island reaches no
  net (floating copper, or pads without a net); `conflict` when the island's pads,
  board assignments or via targets name two or more nets (a short, which
  `pcb.check_design` reports in full); `unresolved` when an explicit
  [via net assignment](../pcb/via-net-assignments.md) on the island targets a
  net that is not active; `geometry_error` when the board's copper cannot be
  resolved yet, such as with saved teardrops, with the reason in `geometry_error`.
  Only `resolved` sets `net`; the inspection never picks one net for a conflict.
- `connected_to_pad`: whether the island reaches a pad, or null with a
  `geometry_error`.

These fields are derived and read-only. `pcb.set_arc_tracks` accepts and
ignores `net`, `net_id`, `net_status`, `connected_to_pad` and `geometry_error`
on its records, so inspected arcs can be sent back unchanged; any other unknown
field is still refused. Saved records never contain them.

## Footprint moves and dragged tracks

`pcb.set_footprint_transform`, `pcb.place_near_pad`, `pcb.align_footprints`,
`pcb.swap_footprints` and
[`pcb.arrange_on_circle`](../pcb/arrange-on-circle.md#through-mcp) carry the ends of tracks
that sit on a moved pad on the track's layer; the rest of each track stretches
(see [align to a reference footprint](../pcb/align-to-reference-footprint.md)).
Their result names those tracks in `dragged_tracks`, taken from the same pass
that moves them:

```json
{"revision": 12, "dragged_tracks": {
  "board": "<board uuid>", "count": 1, "truncated": false,
  "tracks": [{"id": "<track uuid>", "layer": "<layer uuid>", "width_nm": 250000, "locked": false,
              "start": {"x_nm": 1000000, "y_nm": 1000000}, "end": {"x_nm": 0, "y_nm": 2000000},
              "length_nm": 1414214}]}}
```

Each entry gives the track's committed fields and its `length_nm` in track-ID
order. Length is measured from start to end and rounded to the nanometre.
Identity, layer and width stay the same. Read the board back for the
[resolved net](#resolved-nets-of-routed-copper), or use
[`pcb.measure_routes`](../pcb/route-length.md) for a net's routed length.
`count` is the total
number of dragged tracks. The list stops at 256 entries (`truncated: true` when
more moved); read the board back for the rest. A move that drags nothing, or an
unchanged transform that makes no edit, reports `count: 0` and an empty list.

To move one part and leave its tracks as drawn, add `drag_tracks: false` to
`pcb.set_footprint_transform`. `dragged_tracks` is then empty, and `detached_tracks`
lists the track ends that lost a pad:

```json
{"detached_tracks": {"board": "<board uuid>", "count": 1, "truncated": false,
  "ends": [{"track": "<track uuid>", "end": "start", "at": {"x_nm": 1000000, "y_nm": 1000000},
            "footprint": "footprint-3", "pad": "1"}]}}
```

An end that still touches its pad after the move is not listed. The list stops at 256
ends, with `count` and `truncated` as above. Circular tracks stay in place too, so a part
that holds one can move this way. A move whose pads would join two nets is still refused.
The list covers track ends only. A via under the pad, or a track that crosses it, can lose
the pad without an entry, so also check the airwires or run `pcb.check_design`. Those in
turn show only pads that the move disconnected, not a stub that ends at no other pad.
Add `dry_run: true` to see the list before moving.

The same result lists courtyard overlaps between the moved footprints and
their neighbours in `courtyard_overlaps`. These are warnings: the move is still
made. Each entry is the `courtyard_overlap` finding that `pcb.check_design`
reports for that pair, with the same `items` (earlier placement first),
`message` and `at` point:

```json
{"courtyard_overlaps": {
  "board": "<board uuid>", "count": 1, "truncated": false,
  "overlaps": [{"kind": "courtyard_overlap", "message": "Footprint courtyards overlap",
                "at": {"x_nm": 1075000, "y_nm": 500000}, "items": ["footprint-3", "footprint-5"]}]}}
```

Only pairs that include a moved footprint are checked, and only neighbours
whose courtyard can reach a moved courtyard on the same side are resolved, so
the cost follows the moved set rather than the board. Zones are not refilled
and nothing else from the design check runs: footprint rule areas, silkscreen
and copper findings still need `pcb.check_design`. The list is in the design
check's report order (by `at` point, then `items`) and stops at the first 256
entries in that order, with `count` and `truncated` as for `dragged_tracks`. A move that
changes nothing reports `count: 0`.

[`pcb.copy_block_layout`](../pcb/match-repeated-blocks.md#copy-the-layout) moves parts
without their tracks, because it brings its own copper: `dragged_tracks` is empty, and
tracks left behind are listed in `block_layout.detached_copper`.

With the default `inspect: true`, `dragged_tracks` and `courtyard_overlaps` are
added beside the project inspection. With `inspect: false` the result is only
`revision`, `dragged_tracks` and `courtyard_overlaps`, plus `placement` for
`pcb.place_near_pad` and `pcb.arrange_on_circle`, and `block_layout` for
`pcb.copy_block_layout`. Undo restores the tracks with the footprints in one step.

For `pcb.set_footprint_transform`, `pcb.align_footprints`, `pcb.swap_footprints`,
`pcb.arrange_on_circle` and `pcb.copy_block_layout`, `dry_run: true` plans the move and
refuses it exactly as the edit would (a stale revision, a locked footprint or a new short),
then returns `revision`,
`"dry_run": true`, `dragged_tracks` and `courtyard_overlaps` without the
project inspection. The project, revision and Undo/Redo do not change.

In an open editor, a move whose complete reply (the inspection with both
reports) would exceed the 16 MiB live reply limit is refused with
`cap_exceeded` before anything changes; retry it with `inspect: false`.
Set-pitch distribution (`pitch_nm`) runs as a prepared copper edit and does not
report its dragged tracks or courtyard overlaps yet; a set-pitch `dry_run`
does report both. `pcb.move_items` reports neither.

Placing footprints drags no tracks, so `pcb.place_footprint`,
`pcb.place_assigned_footprint` and `pcb.place_assigned_footprints` add only
`courtyard_overlaps`, with or without inspection. It lists the pairs that include a
footprint the command placed, also two of one group, in the same form and with the same
limit. The placement is still made.

## Placed pad properties

`pcb.set_pad_properties` replaces the properties of one pad on one placed
footprint, or resets them with `properties: null`. It is the command behind
**Pad Properties** in PCB Layout. `properties` is the complete pad. Lengths are
integer nanometres and `rotation` is whole degrees. Only names ending in `_mdeg`
are millidegrees: a slot at 90 degrees has `"rotation_mdeg": 90000`.

```json
{
  "footprint": "footprint-1",
  "pad": "1",
  "properties": {
    "number": "1",
    "center": {"x_nm": -825000, "y_nm": 0},
    "width_nm": 800000,
    "height_nm": 950000,
    "rotation": 0,
    "shape": "rectangle",
    "copper": "component_side"
  },
  "expected_revision": 12
}
```

All seven properties in the example are required. `number`, `center` and
`copper` must match the pad in the footprint definition. The remaining
properties are optional; leave one out instead of sending null. An optional
property that you leave out is removed from the pad, so repeat the ones to keep.
`process` and `finished_hole` are the exception: they come from the footprint
definition, stay in effect when you leave them out, and can only be changed there.

`describe_command` lists the properties. `$defs/pad` in the
[footprint schema](../schemas/footprint-v26.schema.json) defines the structure of
all of them except `opposite_copper`, which that format replaces with `pad_stack`.
The command still takes it; its structure is `$defs/land` in the
[format 14 schema](../schemas/footprint-v14.schema.json).

A refusal names all missing required properties, the first property that can't be
read, the one that differs from the footprint definition, or the geometry rule
the pad breaks.

## Placing a footprint next to a pad

`pcb.place_near_pad` moves one footprint next to a pad of another footprint, so
an agent can put a decoupling capacitor, series resistor or pull-up at the pin it
serves without working out coordinates:

```json
{"footprint": "footprint-12", "anchor_footprint": "footprint-3", "anchor_pad": "8",
 "direction": "auto", "gap_nm": 200000, "rotation": 90, "expected_revision": 41}
```

- The moved part's courtyard sits `gap_nm` (default 0, touching) beyond the
  anchor footprint's courtyard on the `direction` side: `left`, `right`, `above`
  or `below`, as seen from the top with Y pointing down. Parts without a
  courtyard are measured by their effective pad copper: every land the pad has
  on any copper layer, including per-layer overrides and pad-owned copper
  artwork. A legacy center-only pad counts its center.
- Across that direction, the moved part's first pad in the same net membership
  as the anchor pad is level with the anchor pad. Membership is the board's net
  identity, not its display name: two separate unwired terminals that both show
  `Unconnected` do not match. When no pad shares the membership, the origin is
  level with the anchor pad.
- `rotation` and `side` (`front` or `back`) set the moved part's orientation;
  omitted, it keeps its own. The position is computed at that orientation.
- `auto` (the default) tries the four directions nearest first, by the distance
  from the anchor pad to the aligned pad, and takes the first free one.

A spot is free when the moved courtyard overlaps no other same-side courtyard
(touching is allowed, as in DRC), enters no footprint rule area that forbids
footprints, does not bring the part's own such rule areas over another
courtyard, and stays inside a closed board outline when one exists. A rule
area that cannot be resolved refuses every spot, and so does a board outline
whose footprint cut-outs or outline paths cannot be resolved. A part without a courtyard is
not checked for courtyard overlaps or for entering rule areas, since DRC does
not check those either. It is still checked against the board outline, by the
bounds of its effective pad copper, and still refused when its own rule areas would cover another
courtyard or when a rule area cannot be resolved. A part with neither a
courtyard nor pads is not checked against the board outline. When no
tried spot is free, the command is refused as `unavailable` and nothing
changes. The message names each direction and its reason, for example
`No free spot next to U1 (footprint-3) pad 8. right: courtyard overlaps R4 (footprint-9).`

The move uses the same transform as `pcb.set_footprint_transform`: a locked
part is refused, track ends on its pads follow ([dragged tracks](#footprint-moves-and-dragged-tracks)),
moves that would join two nets are refused, and Undo restores it in one step.
The result adds `placement` with the chosen `x_nm`, `y_nm`, `rotation`, `side`,
`direction`, `gap_nm`, `anchor` and `aligned_pad` (null when no pad shares the
anchor pad's net membership), also with `inspect: false`. Like the other moves,
it also reports `dragged_tracks` and `courtyard_overlaps`; the chosen spot is
already free of same-side courtyard overlaps, so that list is normally empty.
`pcb.place_near_pad` takes no `dry_run`.

Not yet covered: choosing which pad faces the anchor, a distance limit, a list
of anchor pads, a dry run that lists the candidates, and batch placement
([#969](https://github.com/tangency-labs/pcbcraft/issues/969)).

## Route planning and connected drags

`pcb.plan_route` reads the current board and returns points, a planning outcome,
and any proposed copper displacements. In `highlight` mode it tests the preferred
path and returns blocked geometry for display. `shove` can move eligible tracks,
and `shove_vias` can move eligible through vias with their attached track ends.
Submit a reached plan's `replacements` and `via_moves` with the route and its
captured revision.

`pcb.reshape_tracks` accepts the same explicit modes and `expected_revision` for
up to 256 directly dragged segments. A track row can include intermediate `bends`
when rerouting between fixed contacts. Highlight validates the requested geometry,
Walkaround can add detour legs, and Shove can also move eligible neighboring copper.
On boards with enabled pours, connected drags support Highlight and both Shove modes. See the
[route planning and drag contract](../pcb/route-planning.md#through-vias-and-connected-segment-drags).

## Region inspection

`pcb.inspect_region` lists what lies in one rectangle of one board, so an agent
planning or checking a local edit can read the copper there instead of the whole
project inspection. It is a read: the revision, Undo history and saved files do
not change. It works headless and in a live editor, is admitted by read-only
sessions, and keeps its result with `inspect: false`.

Send `bounds` as `{"min":{"x_nm":…,"y_nm":…},"max":{"x_nm":…,"y_nm":…}}` in
integer nanometres, edges included; `min` may not exceed `max` on either axis.
Optional parameters:

- `board`: the board UUID. Omitting it uses the single-board compatibility
  default, and an unknown ID is refused with `not_found`.
- `layer`: one copper layer UUID of that board. Other layers are refused.
  Tracks, arcs and zones must be on the layer (a zone on any of its layers) and
  pads must have copper on it.
  Vias must reach it, as a through via always does. A footprint is
  included when the box around its pads' copper on that layer meets the
  rectangle, so a region between two of its pads still lists it.
- `kinds`: a nonempty list from `footprints`, `pads`, `tracks`, `arcs`, `vias`
  and `zones`. Omit it for all of them.
- `limit`: at most this many records per page, 1 to 1000, default 200.
- `max_bytes`: at most this many bytes of serialized records per page, 16000 to
  1000000, default 32000. A page always holds at least one record while any
  remain, and the rest of the reply adds less than 1 KiB, so a default page stays
  well below 50,000 characters and far below the live editor's 16 MiB reply
  limit.
- `offset` and `expected_revision`: continue from a previous page.

The reply is `{"revision":…, "region":{…}}`. `region` carries `version` (1),
`board`, the echoed `bounds`, `layer` and `kinds`, the `total` number of
matching records, this page's `offset`, `returned`, `returned_by_kind` and
`bytes`, the `objects`, and `next`. `next` is null on the last page. Otherwise
it is `{"offset":…, "expected_revision":…}`: copy both fields into the request
for the next page. A nonzero `offset` without `expected_revision` is refused
with `invalid_params`. If the project has changed since the first page, the
continuation is refused with `stale_revision` and the current revision; start
again from offset 0.

Records are ordered by kind (footprints, pads, tracks, arcs, vias, zones), then
in board order: footprints in placement order, pads by footprint and pad, and
tracks, arcs, vias and zones in their stored order. All pages read at one revision
together give the full result once each. Every record has a `kind` and a
`relation`: `inside` when its copper bounds lie wholly in the rectangle,
otherwise `crossing`.

- `footprint`: `id`, `component`, `reference`, `value`, `definition`,
  `position`, `rotation`, `bottom`, `locked`, `pad_count` and `copper_bounds`.
- `pad`: `footprint`, `reference`, `pad` (the pad number; with `footprint` it
  is the pad address edit commands accept), `center`, `corners`, `size_nm`,
  `shape`, `corner_radius_nm`, `layers`, `through_hole`, `drill_nm` and `net`.
  With `layer`, the geometry is the pad's effective land on that layer. Without
  it, the geometry is the default land, and a pad whose pad stack overrides
  copper adds `copper_overrides`: one `{layer, land}` per overridden layer, with
  `land` null where the override omits copper.
- `track` and `arc`: the corresponding geometry and identity fields from
  project inspection, plus the resolved `net`.
- `via`: its ID, position, diameter, drill, lock state and resolved `net`.
  The record includes authored net assignment, test-point markings and
  protection when present. Full project inspection reports the effective
  protection and pad connectivity.
- `zone`: the stored zone with `net_state` and its `layers` list, as in project
  inspection.

Straight tracks and vias are selected only when their round-ended copper
reaches the rectangle. Footprints, pads, arcs and zones are selected when their
copper bounding box meets it, which can include an object that only comes near
a corner. A pad's box covers its effective copper: the land on `layer`, or
every land when no layer is given, including pad-stack overrides and pad-owned
copper artwork joined to a land. A layer
whose override omits copper contributes nothing, so the pad is not listed for
that layer. A footprint's `copper_bounds` is the union of its pads' boxes.
Net names are the snapshot-local connectivity labels that project inspection
reports. Like the other copper reads, the command refuses a board with active
teardrops with `unavailable` before listing anything.

## Sheet inspection

`schematic.inspect_sheet` lists the items of one schematic sheet, or only those
meeting one rectangle of it, so an agent working on one sheet or one area does
not have to read the whole project inspection, which reports every sheet's full
schematic. Like [region inspection](#region-inspection) it is a read: the
revision, Undo history and saved files do not change. It works headless and in a
live editor, is admitted by read-only sessions, and keeps its result with
`inspect: false`.

Parameters, all optional:

- `sheet`: the sheet UUID. It may be omitted only when the project has exactly
  one sheet; otherwise omission is refused with `invalid_params`. An unknown ID
  is refused with `not_found`.
- `bounds`: `{"min":{"x_nm":…,"y_nm":…},"max":{"x_nm":…,"y_nm":…}}` in sheet
  coordinates, integer nanometres, edges included; `min` may not exceed `max`
  on either axis. Omit it for the whole sheet.
- `kinds`: a nonempty list from `symbols`, `wires`, `junctions`, `net_labels`,
  `hierarchical_labels`, `sheet_symbols`, `buses`, `bus_entries`, `texts` and
  `graphics` (standalone lines and rectangles).
  Omit it for all of them.
- `limit`, `max_bytes`, `offset` and `expected_revision`: the same page limits
  (default 200 records and 32,000 bytes of records, at least one record per
  page while any remain) and the same continuation rule as region inspection.
  A nonzero `offset` without `expected_revision` is refused with
  `invalid_params`, and a continuation after the project changed is refused
  with `stale_revision` and the current revision; start again from offset 0.

The reply is `{"revision":…, "sheet":{…}}`. `sheet` carries `version` (1), the
sheet's `id` and `name`, the echoed `bounds` (null without them) and `kinds`,
the `total` number of matching records, this page's `offset`, `returned`,
`returned_by_kind` and `bytes`, the `objects`, and `next` (null on the last
page, otherwise `{"offset":…, "expected_revision":…}`).

Each object is `{"kind":…, "record":…}`, plus `"relation"` when `bounds` is
given. `record` is the sheet's own record from project inspection
(`project.sheets[].schematic`), unchanged; it is wrapped because a symbol record
already has a `kind` of its own (its definition). `kind` is `symbol`, `wire`,
`junction`, `net_label`, `hierarchical_label`, `sheet_symbol`, `bus`,
`bus_entry`, `text` or `graphic`. `relation` is `inside` when the item lies wholly in the
rectangle, otherwise `crossing`. Objects are ordered
by kind in the list above, then in the sheet's stored order, and all pages read
at one revision together give the result once each. A symbol meets the
rectangle by the box of its drawn body and pin ends, a sheet symbol by its box,
a wire or bus by its drawn path, a line or rectangle by its outline without the
line width, and a junction, label, bus entry or text by its anchor point.

A symbol record keeps the placed symbol `id`. To read the symbol's definition
(pins, drawings and default fields), pass that ID as `symbol` to
`library.read_symbol`; see
[reading a symbol definition](../libraries/native-library-sources.md#reading-a-symbol-definition).
The project netlist and `effective_fields` stay in project inspection.

## Outline corners

`pcb.edit_outline_corners` takes a closed `drawing` UUID, `expected_revision`,
`style` and a positive integer `size_nm`. For `"chamfer"` the size is the
distance along each line. For `"fillet"` (also accepted as `"round"`) it is
the tangent arc radius on Board Outline. The response echoes the supplied style. Supply an optional `board` UUID and zero-based `corners` array
or omit the array to edit every join between straight edges.

With `dry_run: true` the command previews the edit without changing history.
Both preview and commit return `revision` and `outline_corners` with `drawing`,
`style`, `size_nm`, `corners`, `dry_run`, `changed`, `before`, `after` and
`arcs`, even with `inspect: false`. Arc indices address the `after` vertices.
All corners commit in one Undo step. Overlapping trims, invalid joins and
stale revisions leave the drawing unchanged. Rounded outlines use the existing
arc format and export as native Gerber arcs. They still block whole-board zone generation.

## Artwork import

`pcb.import_artwork` adds SVG or DXF artwork to a non-copper board layer as
ordinary drawings, or imports a board outline from closed contours, in one undo
step. It takes `format` (`"svg"` or `"dxf"`), `text` (the file's UTF-8 text, at
most 4 MiB), `layer` (a non-copper layer UUID) and `expected_revision`, plus
optional `board`, `units` (`mm`, `cm`, `m`, `in`, `mil`, `ft`, `um`, `pt` or
`px`; omit to use the file's own units), `scale` (0.001 to 1000), `anchor`
(`file_origin`, `center`, `top_left`, `top_right`, `bottom_left` or
`bottom_right`), `origin` (`{x_nm, y_nm}`), `mirror`, `fill` (`outline` or
`solid`; solid on silkscreen only), `stroke_nm` (required off Board Outline
unless `fill` is `solid`; solid fill makes filled drawings without a stroke, so
the artwork keeps its exact size, and a passed width is noted as unused),
`tolerance_nm` (curve chord tolerance, 1000 to 1000000, default 10000),
`source_layers` (names of file layers to import; an empty name is SVG artwork
outside the listed groups), `replace_outline` (Board
Outline only), `skip_unsupported` and `dry_run`.

The reply's `artwork_import` reports the placement (`units`, `mm_per_unit`,
`units_source`, `scale`, `anchor`, `origin`, `mirror`, `bounds`), the
`drawings` with their points, `stroked_points`, `filled_points`, `replaced`,
`skipped` elements with their locations, `notes`, the file's `source_layers`
and `dry_run`; an applied import adds `drawing_ids`. A refusal changes nothing
and names each reason with its location: elements the import can't represent
(unless `skip_unsupported`), open, crossing or touching contours on Board
Outline, contact with an existing outline on any outline layer, a resulting outline that
fabrication can't use (open drawings, a contour over 256 points, or a footprint cutout
outside board material), and imports
beyond the board drawing limits, with their counts. A refused file's source
layers are named too when it has several. Copper arcs on the board don't block
an import; teardrops block only an outline import (`unavailable`). See [Artwork import](../pcb/artwork-import.md) for
what each format reads. The dialog publishes `artwork_import:VIEW_ID:` targets
`browse`, `path`, `load`, `format`, `layer`, `units`, `scale`, `anchor`, `x`,
`y`, `stroke`, `fill`, `tolerance`, `mirror`, `replace_outline`,
`skip_unsupported`, `source_layer:INDEX`, `ok` and `cancel`; dropdown options
append their key, such as `:anchor:center`.

## Outline dimensions

`pcb.set_outline_dimension` sets one dimension of a closed outline drawing
(outer contour, cut-out, or other closed non-text drawing) by moving its
vertices. A drawing with arc edges, such as a board with rounded corners, takes
only `width` and `height`: the straight edges along that axis change length,
everything between them moves as one piece, and every radius stays. It keeps the vertex count and order, so edge and corner indices stay
the same, and it writes ordinary vertices with no file-format change: the
dimension itself is not stored. It takes `drawing` (UUID), `dimension`, and
`expected_revision`, plus optional `board` (UUID) and `dry_run`:

| `dimension` | Parameters | Effect |
| --- | --- | --- |
| `edge_length` | `edge`, `value_nm`, optional `anchor` | Edge `i` runs from vertex `i` to the next vertex. The free vertex moves along the edge's own line; only that vertex moves. |
| `width`, `height` | `value_nm`, optional `anchor` | Every vertex strictly past the midline of the drawing's extent on the free side moves by the same distance along X or Y, so chamfers and notches near that side keep their shape. |
| `corner` | `vertex`, `x_nm`, `y_nm` | Moves one vertex to the exact position. |

`anchor` is `start` (default: the edge's first vertex, or the side with the
smaller coordinate) or `end`. A parameter that belongs to another dimension is
refused rather than ignored.

Both previews and applied edits return `revision` and `outline_dimension`
(`drawing`, `dimension`, `value_nm`, `moved`, `dry_run`, `changed`, `before`,
`after`), including when `inspect: false` is set. `value_nm` is the resulting
length: exact for width, height and axis-aligned edges, and the rounded length
of a diagonal edge whose moved vertex was rounded to whole nanometres; it is
`null` for `corner`. A value equal to the current one changes nothing. An
applied change is one undo step. The command refuses atomically when the
drawing is open or text, an index is out of range, a stretch would fold the
outline so the requested extent is not reached, an edge would collapse, the
outline would cross itself, or `expected_revision` is stale. For a drawing on a
Board Outline layer it also refuses a result that makes the board profile
invalid when it was valid before, a changed edge that touches or crosses an
edge of another outline drawing the original outline did not already touch,
and an edit that moves a cut-out or another outline across this one.
