# Impedance estimate

`pcb.estimate_impedance` estimates the characteristic impedance of one
single-ended trace on an outer copper layer, bare or under solder mask. It also
reports the effective Dk and the propagation delay per millimetre, which length
matching needs to compare paths in time. It reads the board's stackup and
changes nothing. The report is identical headless and live and is kept with
`inspect: false`.

To find the width for a target impedance, use `inverse_width` in
[`pcb.calculate_impedance`](board-materials.md#outer-layer-microstrip), which runs the same model.

This is a closed-form estimate with a stated scope, not a field solver.
This command does not cover stripline, differential pairs, coplanar lines or field
solving yet ([#257](https://github.com/tangency-labs/pcbcraft/issues/257)).

## Request

Name the trace in one of two ways:

- `track`: a straight track's UUID. Its layer and width are used.
- `side` (`front` or `back`) with `width_nm`, for a trace that is not drawn yet.

Giving both, or only one of `side` and `width_nm`, is refused. `board` is the
explicit board UUID; omitting it uses the single-board default.

The remaining inputs come from the [stackup](board-materials.md) unless the
request overrides them:

| Input | From the stackup | Request override |
| --- | --- | --- |
| Substrate height `h` | The dielectric next to the outer copper: its finished thickness and tolerance (an absent tolerance counts as zero) | `section.height_nm` |
| Substrate Dk | That dielectric's pinned material: every core or ply must pin the same material, and all of its Dk reports must give one value | `section.dk_millionths` |
| Copper thickness `t` | The outer copper's finished thickness and tolerance (an absent tolerance counts as zero) | `section.copper_thickness_nm` |
| Cover | That side's solder mask entry, by the rule below | `cover`: `{thickness_nm, dk_millionths}`, or `"none"` |

An override is exact and carries no tolerance. An unknown height, Dk, copper
thickness or cover is never guessed. It gives `status: "missing_input"` and the
reasons say what to set. A stored height or copper thickness without a
tolerance is not missing: its tolerance counts as zero, so the spread does not
vary it. A material with Dk reports at several values is unknown
too, because the estimate does not choose a frequency. Pass `section.dk_millionths`
for the frequency of interest. An unrecorded solder mask is unknown, not bare
copper. Pass `cover: "none"` for an uncoated trace.

### Solder mask to cover rule

The stackup records one mask thickness per side. A real mask is thinner over the
copper than over the laminate, but the stackup does not say how much. The
estimate models the cover as a planar layer whose top lies `c` above the copper
top and which fills the space beside the trace.

The rule (`recorded_mask_thickness_as_cover_over_copper`) uses the recorded mask
thickness as `c`. That is the thickest cover the record supports, so the
impedance reads lower than a thinner real cover over the copper would give. When
you know the cover over the copper, pass it as `cover`. The report's
`inputs.cover` names the source (`request`, `stackup_mask` or `none`), and for
the stackup mask it gives the rule, the recorded thickness and the value used.

## Method

Name: `hammerstad_jensen_1980_coated_v1`.

- The uncoated line uses E. Hammerstad and Ø. Jensen, "Accurate Models for
  Microstrip Computer-Aided Design", IEEE MTT-S International Microwave
  Symposium Digest, 1980, pp. 407–409, doi:10.1109/MWSYM.1980.1124303. It uses
  the zero-thickness impedance and effective permittivity with the published
  strip-thickness correction to the width.
- A cover adds `(εc − 1)(1 − q)(1 − exp(−1.55 (t + c) / h))` to the effective
  permittivity, where `q` is the Hammerstad–Jensen filling factor. The decay
  rate 1.55 is the one in the IPC-2141 embedded-microstrip permittivity factor.
  A cover Dk of 1 gives the uncoated line exactly.
- The interpolation and a 2-D quasi-static FEM comparison grid were posted on
  [#257](https://github.com/tangency-labs/pcbcraft/issues/257) (data branch
  `Warmbird/pcbcraft@878bb70f`). The tests reproduce that reference script's
  values to rounding.
- Thick copper on thin dielectric (t/h 0.2 to 0.4) was checked against an
  independent 2-D quasi-static FEM grid over the same axes, posted on
  [#1657](https://github.com/tangency-labs/pcbcraft/issues/1657) (data branch
  `ed1pl1/pcbcraft@823ef5a9`). At t/h 0.125 that solver
  reproduces the #257 FEM to 0.023% on all 108 shared points.

The estimate is quasi-static. It does not change with frequency and has no
dispersion or loss. It assumes one rectangular trace over an unbroken reference
plane with no copper nearby, and a homogeneous, isotropic substrate. The
effective Dk is the squared ratio of the line's impedance in air to its
impedance on the board. The delay is `√εeff / c0`, about 3.336 ps/mm times
`√εeff`.

### Validated scope

The estimate runs only inside the box the FEM grids sample. A section outside
it gives `status: "unsupported"` with a reason for each axis it leaves, and no
impedance:

| Quantity | Range |
| --- | --- |
| `w / h` | 1 to 3 |
| `t / h` | 0.02 to 0.4 |
| `c / h` (covered) | 0.05 to 0.25 |
| Substrate Dk | 3.5 to 4.8 |
| Cover Dk | 3.0 to 4.2 |

A trace over a [hatched zone](copper-zone-outlines.md#hatched-fill) on the next
copper layer is `unsupported`, because that plane has openings. For a trace that
is not drawn yet, this applies when every zone on that layer is hatched.

A trace on an inner layer is `unsupported` because it is stripline. With a
`target` it still reports the undecided `band` described below.

Over the 648 grid points in this box, the largest deviation from the FEM
reference was +2.45% with a cover and 0.22% without one. The largest coated
deviations are at w/h 1, where they grow with t/h from +1.97% at 0.125 to
+2.45% at 0.4; at w/h 1.5 and above they stay within 1.3%. These figures come from
sampled points, not a proven bound over the whole box. The estimate applies no
error bound by default.

## Report

Both commands return `{revision, impedance}`. The report includes `version`,
`board`, `status`, `reasons` and `method`, with `estimate` only for a numeric
answer. An unsupported inner-layer `pcb.estimate_impedance` report omits `inputs`.
The report-level `width_nm` and `band` below are estimate-specific.
`pcb.calculate_impedance` puts trial dimensions in `trial`, adds `qualified`
and `external` states and reports `missing_inputs` for missing data. Unsupported
stack geometry yields no `cross_section`; an unsupported method for a complete
section returns that section for reuse, except for an
[outer-layer trace over hatched copper](board-materials.md#outer-layer-microstrip).

For `pcb.estimate_impedance` specifically, `impedance` can carry:

- `status`: `estimated`, `missing_input` or `unsupported`, with `reasons`.
- `width_nm`: the trace width as `{value, source}`, where `source` is `track`
  or `request`. It is not part of `inputs`.
- `inputs`: the height, copper thickness, substrate Dk and cover, each with its
  source, the stored tolerance for the stackup lengths and, for the Dk, the
  material and report.
- `method`: name, formula, sources, scope, sampled deviation and assumptions.
- `estimate`: `z0_ohms`, `effective_dk` and `delay_ps_per_mm`.
- `tolerance_spread`: the same figures at the two corners of the stored height
  and copper tolerances, with `applied` and `not_modeled` listing which inputs
  were varied. Width, Dk and cover are not varied. A height or copper thickness
  with no stored tolerance, or from the request, is not varied either and is not
  listed in `applied`. A corner outside the scope makes the spread
  `unsupported`.

### Band decision

Pass `target` (`{min_milliohm, max_milliohm}`) with `error_bound_millionths`, the
relative model error you accept. For example, `20000` is 2%. The interval is
`[low / (1 + r), high / (1 − r)]` over the tolerance spread, the convention
used on #257 for an error relative to the reference. `band.decision` is then
`keep`, `change` or `too_close_to_call`. The interval includes only the
variation listed in `applied`, so an input with no stored tolerance adds no
fabrication variation to the decision.

The decision is `null` with a reason whenever no qualified interval exists:
without an error bound, when the status is `missing_input` or `unsupported`, or
when a tolerance corner leaves the scope, even with a target and an error bound.
Check `band.decision` before using it. An unqualified point estimate is never
compared, and that is different from `too_close_to_call`.

```json
{"command": "pcb.estimate_impedance", "inspect": false, "params": {
  "board": "<board uuid>", "side": "front", "width_nm": 360000,
  "target": {"min_milliohm": 45000, "max_milliohm": 55000},
  "error_bound_millionths": 20000}}
```

## Routed nets (`pcb.solve_routed_net`)

`pcb.solve_routed_net` runs a read-only per-segment impedance solve across one
addressed routed net without mutating the board, revision or undo history. It
uses the same `{revision, routed_impedance}` report for direct engine calls,
headless MCP (`inspect: false`) and the live editor.

- **Grouping, paging and reply bounds:** Every non-zero-length straight track
  and circular arc on the resolved net is grouped deterministically by
  `(copper layer in stack order, width_nm)`. Groups are paged by `offset`
  (default `0`) and `limit` (`1` to `200`, default `100`). The engine includes
  the first available group so paging makes progress, then stops if adding
  another group would exceed its 12 MiB budget. If the reply still exceeds
  the 16 MiB live frame limit, the editor returns `cap_exceeded`. Retry
  with a smaller `limit` at the same `offset`. If even one group is too large,
  use the direct engine or headless MCP on the same project snapshot.
  `group_count` reports total groups across the net,
  `returned_groups` counts the current page, `next_offset` gives the next
  page's `offset` (or `null`), and `truncated` flags either remaining pages or
  capped per-group segment ID lists. Each group emits up to 1,024 track UUIDs
  and 1,024 arc UUIDs alongside exact `track_count`, `arc_count`,
  `segments_truncated` and total copper `length_nm` (matching
  `pcb.measure_routes`). `solved_groups`, `unsolved_groups` and `not_solved`
  describe the returned page. In the live editor, board-net resolution,
  geometry preparation, grouping, hatched-reference checks, solving and
  proximity scans run on the deferred snapshot worker off the UI thread.
  Repeated reads on the same snapshot can reuse cached clearance geometry.
  If the cache is busy or clearance queries don't support the board, the
  worker rebuilds the geometry instead. Compare `revision` between
  pages: if it changed, start again from `offset: 0`.
- **Per-group model dispatch:**
  - Outer copper layers with an adjacent reference plane (from an explicit
    board-local `profile` or an inward non-`signal` stackup copper stratum,
    excluding hatched zones) delegate to the same Hammerstad–Jensen
    coated/uncoated microstrip solver as `pcb.estimate_impedance`.
    If the adjacent material reports different Dk values, the group stays
    `missing_input`: `selector` applies only to inner-layer stripline. Update
    the stackup to supply an unambiguous Dk, or use `pcb.estimate_impedance`
    with `side` from the group's `result.side`, the group's `width_nm` and
    `section.dk_millionths` for the frequency of interest.
    `pcb.solve_routed_net` does not accept `section`.
  - Inner copper layers with bracketing reference planes (from an explicit
    board-local `profile` or adjacent non-`signal` stackup copper strata,
    excluding hatched zones) delegate to the same Cohn symmetric/asymmetric
    stripline solver as `pcb.calculate_impedance`.
  - Missing stackup setup, missing dielectric/thickness inputs, invalid or
    missing reference planes, hatched references or layers with no registered
    model return explicit `missing_input` or `unsupported` statuses with
    reasons and no `estimate` figure.
- **Unverified estimate status:** Built-in routed-net solves are closed-form
  estimates (`status: "estimated"`, `"partial"`, `"missing_input"`,
  `"unsupported"` or `"empty"` with `unverified: true`). They are never
  labeled `field-solved` or `qualified`.
- **Geometry-only neighbour proximity:** Each group's `coupling` object reports
  nearest edge-to-edge distances on the same layer within `search_nm` (default
  1 mm, max 100 mm), separating copper with an identified single foreign net
  (`nearest_gap_nm`) from copper with unknown net membership
  (`nearest_unknown_gap_nm`) and conflicting-net islands
  (`nearest_conflicting_gap_nm`). It always sets `basis: "geometry_only"` and
  `coupled_impedance_calculated: false`; no coupled or crosstalk impedance is
  computed. Each page has its own 65,536 segment–object visits,
  shared across its groups and including objects rejected by layer, distance or
  net. With `truncated: true`, the group may have closer neighbours than those
  reported, or a gap may be missing.
  Filled-zone copper is excluded. `zones_omitted: true` means the layer has a
  zone and proximity coverage is incomplete even when `truncated` is false.
  A null gap does not rule out nearby zone copper.
- **Not checked:** Differential impedance, via/pad discontinuities, reference
  plane fill coverage and return-path continuity, dispersion/loss and coupled
  impedance remain explicitly listed in `not_checked`.
