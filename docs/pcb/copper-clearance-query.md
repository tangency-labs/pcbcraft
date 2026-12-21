# Snapshot copper queries

The engine's `board::geometry::Contour` represents convex copper as an integer
core expanded by a floating radius. Rectangular and rounded rectangular pads
retain their resolved cores. Circles, ovals, round-ended straight tracks and
through vias use point or segment cores. [Native circular tracks](circular-copper-records.md)
use their validated sweep and round ends. Shared queries evaluate that sweep
analytically against the other copper and through holes. Only DRC also checks
Board Outline edges (straight and circular-arc). A caller can build the same
contour for a disposable probe with `Contour::circular` and supply its intended
copper layers to the query. A probe checks only copper and through-hole
obstacles on those layers, so a clean probe result does not show that the
contour clears the Board Outline.

`Session::clearance_query(BoardTarget, clearance_nm)` captures an immutable
project snapshot, explicit board, session identity, opening, revision and effective
clearance. It validates the target and existing coordinate-range rule bounds
without editing project state. `Results::authority.is_current(session)` rejects
results after an edit, Undo/Redo, reopen or snapshot replacement, including a
second session opened on the same `Arc<Project>`. A changed request-local rule
requires a new query; its conservative broad-phase clearance is available on the
authority, while each decision reports its actual pair threshold.
Callers must check that authority before adopting a result into a current preview
or proposed edit. The ordinary command's revision and short validation still
apply at commit. No new worker, persisted membership graph or saved format is introduced by this
engine API. [Assigned net classes](../formats/net-class-consumers.md) supply per-object
requirements and inspectable provenance to pairs, probes, overlays and DRC.

`objects()` supplies source copper in pad/straight-track/via/arc order with resolved copper
layers, contours, item references and intended membership. A mapped pad retains
its own intended membership; routed copper inherits the sorted membership set of
its connectivity island. Membership comes from the accepted board baseline when
present, otherwise from snapshot electrical connectivity. Empty membership stays
unknown, equal display names never establish identity, and a conflicting island
retains multiple net indices. These indices and object indices are meaningful
only within their captured query and must never become saved bindings.

On different physical islands, empty or unresolved intended membership does not
establish a same-net exemption, even if the display labels match. Such copper
remains a clearance obstacle and produces a finding when its represented gap is
below the rule. Only one equal, resolved intended net proves that exemption;
the existing same-physical-island clearance exemption remains separate.

`pairs()` evaluates a conservative bounds sweep. `exhaustive_pairs()` bypasses
that spatial pruning and provides a small-fixture reference for later indexes.
Both evaluate actual contours on common copper layers. `candidates()` separately
returns a conservative obstacle set for a disposable contour on explicit
board copper layers. Single-layer copper uses layer-local packed Hilbert R-trees
from `geo-index` 0.4.0; spanning copper has one shared group, so a through via
is not duplicated 64 times. Groups below 128 objects retain a contiguous scan.
That crossover is a tuning choice, not a universal optimum. Results return in
source order after exact layer filtering. Extra candidates are permitted; the final gap/contact
predicate decides the result. DRC streams its candidates and skips its existing
same-island and known same-net clearance exemptions before evaluating distances,
so it does not allocate an intermediate all-pairs decision table.

`DirtyRegion::between_geometry_edits` identifies a local geometry neighborhood,
not a complete DRC recheck set. It includes added and modified objects and
neighbors on common copper layers within the captured maximum clearance of an
old or new footprint, and reports removed object labels. An edit to board rules,
net classes or intended net membership requires separate invalidation or a full
check. A copper edit that merges or splits physical islands can also change
checks outside this neighborhood. An empty region does not prove that existing
findings are still valid. The helper does not change the current DRC run path.

An `EditDelta` is bound to the after query it was built from: the same snapshot,
session, revision, prepared objects and rule capture. `DirtyRegion::from_delta`
refuses any other query, even one at the same board and revision, such as a query
from another session or one with a smaller diagnostic clearance. Build a new delta
for a different query. Pad drill and plated slot edits that leave the land contour
unchanged are not compared; only via drill sizes are.

`board::drc::CopperCheck` retains the clearance and short findings from one open
board. For straight-track and via edits with unchanged electrical and rule
inputs, it looks at both old and new neighborhoods and expands them to whole
contact islands. This lets it discard a vacated clearance or a split-island
short even if the previous marker lies far from the edit. It recomputes indexed
pairs and shorts only where findings can have changed. The snapshot still
prepares complete contact geometry. If the old detail page was truncated or
the check cannot reuse its findings (for example, after a rule change), it
runs a full copper check. Construction and updates need complete, canonical
queries; disposable routing and teardrop projections are refused even if they
refer to the current revision. A refused update keeps the previous report and
its authority. Boards with zones, circular copper or teardrops remain on the
ordinary design-check path. The report is capped separately
from other DRC checks; consumers must validate its snapshot authority before
showing it as current. This engine API does not schedule jobs or add a command.

`board::drc::PlacementCheck` does the same for courtyard overlaps, silkscreen
clearance (including openings it could not measure) and the optional
hole-to-hole and hole-to-copper rules. After every update its findings equal
the findings of those kinds in a full design check of the same snapshot and
rules. Each update captures the courtyards, legend ink, mask openings and holes
of the whole board again, which takes time at least linear in the board
(index builds are n log n); each changed courtyard queries same-face
courtyards with intersecting bounds, and any copper change repeats every
hole's copper window query, though not its measurements. The pair and gap
decisions are made again only where one of their inputs changed:

- A pair of courtyards is decided again only if one of them changed, appeared
  or moved.
- A legend object keeps its findings while its strokes, face and the clearance
  stay the same and no mask opening that changed, before or after, lies within
  the clearance of a stroke's bounds.
- A pair of holes is decided again only if one of them changed.
- A hole keeps its hole-to-copper findings while no copper in its window, of its
  own object or named by those findings changed. A change to copper counts for
  its whole old and new contact islands.

If captured order or drill-spacing rules change, that family is checked in
full. `report()` returns the default first capped page with exact totals, and
`report_page(Page)` reads later pages over the cached findings by `next`
cursor or `next_offset` without re-running the check. Courtyard rule-area
findings stay with the ordinary design check. The same refusals apply as for
`CopperCheck`: another board, session or opening, an earlier revision, or a
projection. A refused update keeps the previous report. Zones and circular
copper are accepted, because none of these checks read zone fill.

`probe()` replaces one source object when `intended_from` is given, or starts
with unknown membership otherwise. It combines the intended memberships of all
contacted obstacles before evaluating the result, so an initially unnamed probe
bridging two nets still reports conflicting contact at zero required clearance.
A probe retests contacts without assuming its old physical island remains joined.
`overlay()` adds disposable replacements, removals and UUID-addressed additions
over the same index. Replacements suppress their originals, retain source intent
and keep their source identity; added objects can inherit one source's intent.
Overlay probes use the same exact predicates and combine contacted memberships.
Dropping the overlay cancels it without editing the model. `OverlayResults::is_current`
checks source authority, overlay identity and its edit generation, so a changed
or replacement gesture cannot adopt old results. The overlay accepts at most
8,192 changed/added objects and never authorizes a model transaction by itself.

A session retains at most one prepared board geometry/index, keyed by the exact
snapshot and board target. Repeated queries across views reuse it; a changed
snapshot misses the cache and reopening clears it. The cache holds a weak project
reference rather than keeping undo snapshots alive. Contended cache readers
prepare independently instead of waiting, and cold index construction is charged
to query preparation rather than the first lookup. Current rules remain separate
captured inputs, and the existing revision-checked command path owns publication.

The [index comparison](../../tools/performance/baselines/issue244/README.md) records
the selection evidence and its limits. Native arcs use bounds that enclose the
actual sweep, including the authored round end. The DRC candidate walk also
uses the diagonal projections of the sweep.

Copper contact includes exact tangency (`gap <= 0`), independently of a strict
clearance violation (`gap < clearance`). Equality with required clearance passes.
The query and the tools that use it keep this strict comparison. The design
check reports a positive gap only when it is more than 2 nm short of the rule,
the [rounding slack](board-rules.md#rounding-slack) for whole-nanometre
coordinates; contact the query rejects is always reported.
Containment may return zero rather than penetration depth. Degenerate query
segments represent round points; authored zero-length tracks remain rejected.
Rotated pad cores retain their existing nearest-nanometer projection, while odd
track widths and circle/via diameters retain half-nanometer radii. The existing
floating distance and integer orientation predicates still govern linear pairs.
For pairs that include an arc, a difference within `1e-6` nm of tangency or
the required clearance counts as equality, consistent with the arc contact
tolerance. DRC continues to report
conflicting intended nets per physical island independently of clearance, and
its board-edge check distinguishes tangency from interior penetration.

The query regressions compare sweep/probe candidates and decisions with
exhaustive shared-layer pairs on original command-built fixtures. They cover all
supported pad shapes, rotations/reflections, fractional radii, equality and nearby
values, through vias, differing layers, equal-name distinct nets, connected copper,
conflicting islands, unset membership, long diagonals, coordinate limits and stale
source authority. A live-versus-full DRC equivalence harness runs `CopperCheck`
and `PlacementCheck` together across scripted and randomized board-edit sequences
(including moves, rotations, flips, drawings, via protection, via nets, net
classes, multi-layer copper, zones, circular arcs, multi-page over-cap reports,
rule edits, and undo/redo). After each accepted edit or query change, the harness
compares supported live reports with the corresponding findings and metadata from
synchronous full DRC. With zones or circular arcs it checks copper refusal and
preservation of the prior report while placement stays live. At selected steps it
also compares the resumable and synchronous checks’ fingerprints and ordered
findings for the seven live kinds. Existing DRC contour and scoped short-rejection
regressions remain part of the same board suite. The tests run natively and as WebAssembly
under WASI; the browser target is checked separately. This does not establish
browser interaction performance or native-window endurance.

To repeat WebAssembly execution from the repository root with Node 22 or later:

```sh
rustup target add wasm32-wasip1
node --test scripts/test-wasi-test-runner.cjs
CARGO_TARGET_WASM32_WASIP1_RUNNER="node --no-warnings $PWD/scripts/wasi-test-runner.cjs" \
  cargo test --locked -p pcbcraft-engine --target wasm32-wasip1 --lib board:: -- --test-threads=1
```

CI runs this board suite in addition to the ordinary native suite and packaged
browser build. WASI exercises the engine predicates and query behavior; it does
not substitute for the browser host or WebGL/WebGPU verification.
The runner regression compiles original programs that exit with zero and nonzero
statuses and requires Node to preserve both statuses for Cargo.
