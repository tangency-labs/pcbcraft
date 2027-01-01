# Length-matching groups

A matching group records that a set of nets should have matched
routed lengths: for example the six RGMII receive lines and their clock, with
the clock as the reference and ±1 mm allowed. This covers the first two slices of
[#306](https://github.com/tangency-labs/pcbcraft/issues/306): authoring,
storage and inspection, and a read-only
[evaluation against routed lengths](#evaluating-groups).
[Length tuning](../pcb/length-tuning.md#tuning-to-a-matching-group) can bring a
net or path member to its group's target, and a
[pair member](../pcb/length-tuning.md#differential-pairs) with both tracks together. The
[design check](#design-check-findings) reports members out of tolerance; the router does not read groups.
Groups are authored through the shared commands below, from headless or live MCP, or in the
PCB editor's [Matching groups window](../pcb/net-class-editor.md#matching-groups), which issues
the same commands.

## Groups before there is a board

A project without a board can have groups too, so whoever draws an interface can record which
signals must match. The same commands create, edit, remove and inspect them, and the replies have
a null `board`. Net and pair members work as they do on a board. A path member names placed pads,
so it needs a board and is refused as `path_needs_board`. `pcb.matching_group_report` is
unavailable, because nothing is routed yet.

Creating the board moves the groups to it with the same IDs, members and tolerances, and Undo of
that step moves them back. There is never a second copy.

The Matching groups window opens from the PCB editor only, so these groups are authored through the
commands.

## The record

Each group belongs to the project's board, or to the schematic until there is one, and has:

- `id`: an independent UUID, kept through renames and member edits.
- `name`: display text, trimmed, nonempty, without control characters and at
  most 200 characters. It is not an identity, and two groups may share a name.
- `members`: 2 to 128 distinct members. A member is one of:
  - `{"kind":"net","net":"<persistent net UUID>"}`: a whole net, using the
    board's [persistent net registry](net-registry-storage.md) identity, the
    same one [differential pair records](net-registry-storage.md#differential-pair-records)
    use;
  - `{"kind":"path","from":<pad>,"to":<pad>}`: a signal path from one pad to
    another through two-terminal series parts such as termination resistors
    ([#909](https://github.com/tangency-labs/pcbcraft/issues/909)). Each pad is
    `{"footprint":"footprint-N","pad":"<number>"}`, the placed footprint ID and
    pad number that [`pcb.measure_signal_path`](../pcb/route-length.md#signal-paths-through-series-parts)
    takes. The footprint ID is the placement's identity, kept through moves and
    re-annotation; reference designators are not used. `from` and `to` must
    differ, and their order is kept, so a path and its reverse are different
    members;
  - `{"kind":"pair","pair":"<differential pair UUID>"}`: a differential pair
    counted as one member, such as a USB or Ethernet pair in a bus. The UUID is
    the pair's stable `id` from its
    [record](net-registry-storage.md#differential-pair-records), as
    [`nets.create_pair`](../automation/board-commands.md#differential-pairs)
    stores it in the board's net registry; the pair's name is never used. Its
    length is the mean of its two sides, and its intra-pair skew is reported
    beside it and checked against `max_pair_skew_nm` when the group sets one
    (see [pair members](#pair-members)).

  Members are never matched by net name or position. They are kept in
  canonical order: net members by UUID first, then path members by `from` and
  `to`, then pair members by UUID.
- `reference`: optional. When present it must be one of the members.
- `tolerance`: one of
  - `{"kind":"absolute","length_nm":N}`: the longest and shortest members may
    differ by at most N nanometres;
  - `{"kind":"relative_to_reference","length_nm":N}`: every member may differ
    from the reference by at most N nanometres. The group must have a
    reference.

  N is a whole number from 1 nm to 1 m.
- `max_pair_skew_nm`: optional. The largest intra-pair skew, as an absolute
  value, that each pair member may have; a whole number from 1 nm to 1 m.
  Omitted when unset, and net and path members ignore it. A group without
  pair members may keep it, so members can change without losing the limit.

Every record, member and tolerance is a JSON object with named fields;
positional arrays, unknown fields and an explicit null `reference` or
`max_pair_skew_nm` in a saved file are refused.

**A net may belong to several groups.** Each group is a separate requirement on
the lengths of its own members, so overlapping groups are not ambiguous: a data
line can be matched within its byte lane and, in another group, against a
strobe. Within one group a net appears at most once, and a pair cannot be
listed with either of its own nets, because that net's length would count
twice.

A member whose net later retires or becomes ambiguous keeps its exact UUID; the
group does not follow successors and is not changed automatically, as with
differential pairs. Inspection lists such members under `historical_members`.
An edit can keep them, but cannot add a net that is not current.

A path member is checked against the board only when an edit adds it: both
pads must be placed and on a net, and one chain of two-pad series parts must
join their nets, chosen as `pcb.measure_signal_path` chooses it without
`through`. The edit does not read copper, so unrouted or invalid copper is left to
the report. A path whose footprint is later removed,
or whose chain later becomes ambiguous, stays in the group and is reported as
unmeasured.

A pair member is checked when an edit adds it: the pair must be stored in the
board's net registry and have active intent, not `needs_review`. The pair
records live in the registry of the board the group belongs to, so a pair UUID
from another board's or project's registry is `unknown_pair`. A pair that is
later removed, or whose sides change, stays in the group by its UUID. A removed
pair is listed under `historical_members` and reported as unmeasured, and
`nets.create_pair` refuses its UUID while a group lists it; a pair
that later needs review is still measured, with the review reason listed. Every
create and update checks that no pair is listed with one of its own nets, so a
group that a later pair edit made overlap must drop one of them at its next
change. Until repaired, the report sets `membership_error` to
`pair_net_in_group` and withholds the tuning target. The group is
`incomplete` unless a skew violation independently proves failure.
Reopening the board repeats this check against the current pair assignments.

## Commands

All four commands take an optional `board` UUID; omitting it uses the single
board. In a project without a board, omit it: the commands then edit and list
the groups saved with the project, and replies have a null `board`. They go
through the shared engine command path, so GUI, headless MCP, live MCP and
future plugins get the same revision checks and Undo/Redo.

| Command | Parameters | Result |
| --- | --- | --- |
| `matching_groups.create` | `expected_revision`, `name`, `members`, optional `reference`, `tolerance`, optional `max_pair_skew_nm`, optional `dry_run` | One Undo step. Reports the new group with its UUID. |
| `matching_groups.update` | as create, plus `group` | Replaces the whole record and keeps its UUID. An update equal to the stored group publishes nothing. |
| `matching_groups.remove` | `expected_revision`, `group`, optional `dry_run` | One Undo step. Reports the removed group. |
| `matching_groups.inspect` | optional `group` | Every group on the board as `matching_groups`, or one as `matching_group`. Read-only, allowed in read-only sessions. |

Edits return `revision`, `board`, `dry_run` and `matching_group`, also when the
request sets `inspect: false`. `dry_run: true` validates the same edit and
reports it without changing the project, its revision or Undo; a dry-run create
reports a provisional UUID that a later create does not reuse. Members may be
given in any order. An omitted or null `reference` or `max_pair_skew_nm` means
none.

```json
{"command": "matching_groups.create", "params": {
  "expected_revision": 41,
  "name": "RGMII RX",
  "members": [{"kind": "net", "net": "…RXD0…"}, {"kind": "net", "net": "…RX_CLK…"}],
  "reference": {"kind": "net", "net": "…RX_CLK…"},
  "tolerance": {"kind": "relative_to_reference", "length_nm": 1000000}
}}
```

Use `project.inspect` (`project.net_registry`) to find persistent net UUIDs,
and the footprint IDs and pad numbers of `boards[].footprints` for path members.
Project inspection also lists a board's groups under
`boards[].matching_groups`, or under the project's own `matching_groups` without a board, only
when there are any.

### Refusals

A refused edit changes nothing. Validation refusals use the code
`invalid_params` and name the rule in `details.reason`:

| `details.reason` | Rule |
| --- | --- |
| `invalid_name` | The name is empty, padded, longer than 200 characters or has control characters. |
| `too_few_members` | Fewer than two members. |
| `too_many_members` | More than 128 members. |
| `duplicate_member` | The same member is listed twice. |
| `unknown_net` | A member is not a persistent net of the project's registry. |
| `inactive_net` | A member the edit adds is a retired or ambiguous net. |
| `same_pad` | A path member starts and ends at the same pad. |
| `path_needs_board` | A path member the edit adds names pads, but the project has no board. |
| `unknown_pad` | A path member the edit adds names a pad that is not placed on the board. |
| `pad_without_net` | A path member the edit adds names a pad on no net. |
| `unknown_pair` | A pair member the edit adds is not a differential pair in the project's registry. |
| `pair_needs_review` | A pair member the edit adds is marked `needs_review`. |
| `pair_net_in_group` | The group lists a pair and one of that pair's own nets. |
| `no_series_chain` | A path member the edit adds has no single chain of two-pad series parts between its pads: none, or a tie. The message carries the reasons. |
| `reference_not_member` | The reference is not one of the members. |
| `reference_required` | `relative_to_reference` without a reference. |
| `non_positive_tolerance` | `length_nm` is zero or negative. |
| `tolerance_too_large` | `length_nm` is above 1 m. |
| `non_positive_pair_skew` | `max_pair_skew_nm` is zero or negative. |
| `pair_skew_too_large` | `max_pair_skew_nm` is above 1 m. |

A malformed parameter shape is `invalid_params` without a reason. An unknown
`group` or `board` is `not_found`, a 257th group is `cap_exceeded`,
and a stale `expected_revision` is `stale_revision`. A `board` UUID in a
project without a board is `unavailable`. An edit whose saved board
document would exceed the 18 MiB native limit is `invalid_params`; without a
board, the same applies to a create or update whose saved project would exceed
the native limits. A dry run runs the same exact size check and reports the
same refusal.

### Live editor

When the live editor receives create, update or remove (dry runs included)
from MCP or the Assistant, it prepares the edit on the same background worker
as copper edits. The exact board size check walks the whole board through the
Save writer's steps, so it runs on that worker and not in the editor frame.
Without a board the edit runs at once in the editor frame, size check included;
a request that has expired or disconnected by then is `cancelled`.
Command search still runs these commands inline, as it does copper edits.

The job works on the snapshot captured when the request was admitted. If the
project changes before it finishes, the request is refused as `stale_revision`
with `details.current_revision` and nothing is published. An explicit zone
pour or fill removal while the edit is pending counts as a change too, as it
does for copper edits, even though the revision stays the same; retrying at
that revision succeeds. A request that expires or disconnects first is
`cancelled`. The worker prepares one edit at a time, copper edits included; a
request arriving meanwhile is `busy`. Dry runs and updates equal to the stored
group publish nothing.

Inspection runs inline: it resolves each member by binary search in the
registry's UUID order.

## Evaluating groups

`pcb.matching_group_report` compares each group with the routed copper. It is
read-only: it changes no revision, history or saved bytes, works headless and
in the live editor, is allowed in read-only sessions, and keeps its report with
`inspect: false`.

```json
{"command": "pcb.matching_group_report", "params": {"board": "<board uuid>", "group": "<group uuid>"}}
```

Both parameters are optional. Without `group` every group on the board is
evaluated; an unknown `group` is `not_found`. A board without groups reports an
empty list. One request shares the board's copper geometry and schematic-to-board
net correspondence across groups. It measures each distinct member net once,
including a scan for zones on that net.

To bring a short member to the target, give the group and member to
[`pcb.tune_track_length`](../pcb/length-tuning.md#tuning-to-a-matching-group), or
for a pair member to
[`pcb.tune_pair_length`](../pcb/length-tuning.md#differential-pairs); both read
the target from this same evaluation.

The reply carries `revision` and `matching_group_report` with `version`,
`board`, `groups` and `conventions`. Reports use version 2 when any requested
group contains a pair or sets a pair skew limit. A version 2 group can fail
on skew alone, so read each member’s `failures` to distinguish skew from
length. Other reports keep version 1 and its length-only verdict.

Each entry of `groups` has:

| Field | Meaning |
| --- | --- |
| `group`, `name`, `tolerance`, `reference`, `max_pair_skew_nm` | The stored group; `max_pair_skew_nm` is `null` when unset. |
| `status` | `pass`, `fail` or `incomplete`; see below. |
| `target` | `basis` (`longest_member` or `reference`) and `length_nm`, `null` when no member it depends on is measured. |
| `spread_nm` | Longest minus shortest measured member, `null` when none is measured. |
| `unmeasured` | Number of members without a length. |
| `members` | One row per member, in stored order. |

Each member row has `member`, `reference` (whether it is the reference),
`net_name` (`null` for a path or a pair), `status`, `reasons`, `pads`,
`length_nm`, `with_vias_nm`, `stubs`, `series_parts` (footprint IDs a path
crosses, in order; empty otherwise), `pair` (`null` unless the member is a
pair), `deviation_nm`, `within_tolerance`, `pair_skew` (`null` unless the
member is a pair and the group sets `max_pair_skew_nm`; see
[pair members](#pair-members)), `failures`, the checks the member is proven
to fail: `length` when `within_tolerance` is `false`, and `pair_skew`,
`segments` and `tuning`. `segments` and `tuning` describe a path member; a net
or pair member has an empty `segments` and a `null` `tuning`.

**Path segments and tuning.** `segments` lists each net a path crosses, in order
from its `from` pad, with `index`, `net_name`, `net` (the persistent net UUID,
`null` when it has none), `from` and `to` (the pads the path enters and leaves
the net by), `status` and `length_nm`, that net's own routed length. The path's
`length_nm` is their sum plus the series parts' spans. `tuning` has:

| Field | Meaning |
| --- | --- |
| `needed_nm` | The group target less the member's length, `0` when the member already reaches it, `null` while the target is not settled (an `absolute` group with an unmeasured member, or no measured reference). |
| `track` | The straight track [`pcb.tune_track_length`](../pcb/length-tuning.md#tuning-to-a-matching-group) meanders when the request names none: the longest one on the path that is not locked, that no other member of the group uses (a track on a net where another member is not measured counts as used), and that other copper joins only at its ends; the first from the `from` pad among equals. `null` with a `reason` when none qualifies or the member is not measured. |
| `track_length_nm` | That track's length. |
| `segment` | The `index` of the segment the track is on. |
| `reason` | Why there is no `track`; otherwise `null`. |

A request may name another track of the path to tune instead.

**Member length.** A net member is measured between the net's only two pads,
exactly as [`pcb.measure_routes`](../pcb/route-length.md#report) measures
`path`, with the same conventions for pad entry, arcs, junctions and stubs. The
compared length is the routed track and arc `length_nm`; `with_vias_nm` adds
the via barrels crossed and is reported but not compared.

A path member is measured exactly as `pcb.measure_signal_path` measures it
without `through`: each net crossed between the pads the path enters and leaves
it by, plus the straight pad-centre span of each series part. `stubs` counts
the stubs of every segment. A pair member is the mean of its two sides; see
[pair members](#pair-members).

A member's `status` is `measured`, or one of:

- `not_connected`: no routed copper joins the two pads and the two sides do not
  both touch zones of this net, or a path segment is unrouted.
- `ambiguous`: parallel copper or a same-net zone makes the length uncertain.
  This includes pads with no routed path between them when both sides touch same-net zones.
- `unsupported`: the net has other than two pads, a path's series chain cannot
  be followed, or the copper model refuses a contact;
- `unavailable`: the net is retired or ambiguous in the registry, has no board
  counterpart, or a board update is pending; or a path's pad is no longer
  placed or on a net.

A path whose chain is tied between two candidates is `ambiguous`.

Zone contacts are judged as in
[`pcb.measure_routes`](../pcb/route-length.md#zone-contact): by the board's
current zone fill, or, while no fill is current, by each same-net zone's
outline on its layers. The report does not fill zones itself, and a member
does not need a refill to report `ambiguous` for a pour it touches. Without a
current fill the outline errs towards `ambiguous` where the fill would leave a
gap, so a member can become `measured` after a refill.

An unmeasured member has `reasons` and `null` lengths, deviation and verdict. When the place
that stops the measurement is known, `faults` gives it, as `fault` does in the
[route report](../pcb/route-length.md); otherwise `faults` is empty.

**Target and deviation.** `deviation_nm` is the member's length minus the
target.

- `absolute`: the target is the longest measured member, so deviations are zero
  or negative. A member further below the target than the tolerance is out
  (`within_tolerance: false`), whether or not every member is measured. It is
  within (`true`) only when every member is measured; otherwise its verdict is
  `null`.
- `relative_to_reference`: the target is the reference's length and deviations
  are signed. Each measured member is within or out on its own. When the
  reference is unmeasured, no member is judged.

**Group status.** `fail` when any member fails a check (its `failures` is not
empty), `incomplete` when any member is unmeasured or cannot be judged and none
fails, and `pass` otherwise. A group can fail while some members are unmeasured, because the
measured members already exceed the tolerance.

Each member is measured once per request, even when several groups share it.

### Pair members

A pair member's length is the **mean of its two sides**, each side measured as
a net member between its two pads, rounded down to a whole nanometre.
`with_vias_nm` is the mean of the sides' via-inclusive lengths. The mean is the
length of the pair as a whole: the receiver sees the differential signal
cross where both sides have arrived, roughly at the average of the two side
delays. The longer side would fold the pair's own skew into the comparison with
other members, and intra-pair skew is a separate requirement with a much
smaller limit, so it is reported on its own instead.

The row's `pair` object has the pair's `name`, `skew_nm` (the positive side's
length minus the negative side's, signed) and a `positive` and a `negative`
object with that side's `net`, `net_name`, `status`, `length_nm`,
`with_vias_nm` and `reasons`. Without a `max_pair_skew_nm`, the skew is
reported, not compared: pass and fail use only the member length, under the
group's tolerance. `pads` lists the
positive side's two pads, then the negative side's, and `stubs` adds both
sides.

The pair is `measured` only when both sides are. Otherwise it takes the first
unmeasured side's status, positive side first, and has no length or skew. Its
`reasons` prefix each side's reasons with `positive: ` or `negative: `. A
pair that is no longer stored is `unavailable` with every `pair` field
`null`.

**Skew limit.** When the group sets `max_pair_skew_nm`, each pair row's
`pair_skew` is `{"limit_nm", "skew_nm", "within_limit"}`. A pair whose
`|skew_nm|` is above the limit has `within_limit: false` and `pair_skew` in
`failures`, and the group fails, even when its mean length is within the
tolerance. At or below the limit it is `true`. A pair with an unmeasured side,
or one no longer stored, has an unknown skew: `skew_nm` and `within_limit` are
`null`, and the group is `incomplete` unless another check fails. Rows of net
and path members have `pair_skew: null`.

## Design check findings

**Analyze → Checks → DRC** and `pcb.check_design` report each group from the same evaluation
as `pcb.matching_group_report`, so a member the report fails is a finding and a
member the report cannot judge is never passed. Each message names its group
as `Matching group "<name>" (id <group uuid>)`: names need not be unique, and the
UUID is the `group` that `matching_groups.update` takes.

- `matching_group_length`: a member outside its group's tolerance. The message
  names the group, the member, its length, the target and what the target is
  (the longest member or the reference), the signed deviation and the
  tolerance. `measure.value` is the deviation's size and `measure.limit` the
  tolerance, both in nanometres.
- `matching_group_pair_skew`: a pair member whose `|skew_nm|` is over the
  group's `max_pair_skew_nm`. The message gives the signed skew and the limit;
  `measure` holds the skew's size and the limit.
- `matching_group_unchecked`: a member that is not `measured`, with its status
  and reasons (an unrouted net, a net without exactly two pads, an ambiguous
  route, a removed pair), or a group without a settled target: an unmeasured
  reference, no measured member, or a pair net also listed as a member. The
  matching group checks count as incomplete while one is listed; a waiver of
  another kind whose finding is gone is still reported as `resolved`.

A measured member whose verdict waits for an unmeasured member, under an
`absolute` tolerance, gives no finding of its own; the unmeasured member's
`matching_group_unchecked` finding already keeps the group from passing.
Findings point at the member's first pad, and list its pads and then the
tracks, arcs and vias of its measured route as `items`, so selecting a finding
frames that copper. A group-level finding points at the reference, or at the
first member. Matching group findings cannot be [waived](../pcb/waivers.md):
tune the route or change the group's tolerance instead. A board without groups
does no extra work; with groups, one check prepares the copper once for all of
them, with the same copper pour state as its other findings. A page's `next`
cursor stays short when it ends on a matching group finding, however many
tracks its route has.

## Storage

A board with groups saves as `pcbcraft-board/71`, as `pcbcraft-board/72` when
its stackup also records a solder mask entry, as `pcbcraft-board/79` when it
also has a [zone on several copper layers](native-project-storage.md#current-board-records),
and as `pcbcraft-board/75` when a zone also sets a fill minimum width. A zone's
unconnected-island area limit moves it to `pcbcraft-board/73`, to
`pcbcraft-board/81` with a multi-layer zone, or to `pcbcraft-board/82` with a
zone fill minimum width or a driving relation. A board drawing with circular-arc
edges keeps it in `pcbcraft-board/85`, which accepts all of these records. It stores a nonempty
`matching_groups` array in `board.json`, one group per line in UUID order.
A board that also has [via stitch groups](../pcb/stitch-groups.md) saves as
`pcbcraft-board/86`. Boards without groups keep their earlier format and bytes. Removing the last
group restores the format required by the board’s other records. Older builds
identify a board saved with groups as a newer board format. Path and pair
members use the same array; a pair member stores only its `kind` and `pair` UUID. A
board with a path member saves as
[`pcbcraft-board/89`](native-project-storage.md#matching-group-path-members), and one with
a pair member or `max_pair_skew_nm` as
[`pcbcraft-board/93`](native-project-storage.md#matching-group-pair-members), unless
another record needs a later format: a board with both kinds of member saves as `/93`,
and one that also has a [hatched zone](native-project-storage.md#hatched-zones) as
`/95`. Builds that only read earlier formats report a newer board file. `max_pair_skew_nm` is written after `tolerance` only when set,
so groups without it keep their bytes. The reader applies the same rules as the
commands, apart from those that check what an edit adds or depend on the pair
records (`inactive_net`, `unknown_pad`, `pad_without_net`, `no_series_chain`,
`unknown_pair`, `pair_needs_review` and `pair_net_in_group`), refuses a
`max_pair_skew_nm` that is not a whole number from 1 nm to 1 m, and also
requires canonical member and group order. The reader does not require a pair
member's pair to exist, so removing a pair through `nets.remove_pair` never
makes a saved board unreadable. See
[native project storage](native-project-storage.md#matching-groups).

## Next steps

Members measured between chosen pads of a branched net, path members with
explicitly named series parts, delay targets with package pin delays, skew limits
from pair classes and pair classes are separate work. The Matching groups window does not yet add path members or
highlight a member's copper on the canvas.
