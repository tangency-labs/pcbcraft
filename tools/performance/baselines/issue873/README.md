# Zone fill cliff past the arrangement loop limit (#873)

Question: why does filling one zone take about 100 times longer when one more
crossing track pushes its result past 1,024 boundary loops, and does lifting the
cause remove the cliff without changing the fill?

## Fixture

`grid-32.pc` and `grid-33.pc` were written by
`cargo run -p pcbcraft-engine --example zone_fill_grid_fixture -- DIR K`, which
writes `DIR/zone-fill.pc` (renamed here), using
shared commands only: three resistors whose pads carry the zone's net, a two-layer
board, one front-copper zone, and `K` horizontal plus `K` vertical unconnected
0.25 mm tracks at 1 mm pitch inside the zone. The fill keeps `(K - 1)²` small
islands inside the grid, so `K = 32` has 963 result loops and `K = 33` has 1,026.

| File | SHA-256 |
| --- | --- |
| `grid-32.pc` | `17bb0c2ce25d38d147072f41ba4ed47defe9c9b2d5644f05c6ed79e74f343c8e` |
| `grid-33.pc` | `ef426e412d69b3dab3641ca371f37204332d886cf028844ab78f652b306b8d7d` |

## Method

`zone_fill_perf ARCHIVE REPORT` (three fill calculations per run) was run four
times per fixture, alternating `K = 32` and `K = 33`, for 12 samples per fixture
and build. The sample count was fixed before the baseline. Both builds use the
`ci` profile (workspace crates at opt-level 1 with debug assertions,
dependencies at opt-level 2); release builds were not used. Same machine, idle
apart from the run: AMD Ryzen 7 PRO 7840U, Linux 7.3.6 (Fedora), rustc 1.99.1.

- Before: `61ce6207` (main) plus the fixture example.
- After: the same plus the change to `crates/geometry/src/planar/arrangement.rs`.

## Cause

One instrumented `K = 33` run (not retained) showed that the analytic
`difference_many` declined after 13 ms. The grouped fallback then united the 66
crossing tracks: the analytic union also declined in 9 ms, and the balanced
fallback's last pairwise union (241 + 241 loops in, 1,025 out) went to the general
kernel and took 48–56 s, about 95% of the fill. Both analytic declines came from
one check: `stitch` accepted at most 1,024 loops and refused the 1,025th. The arrangement
already caps result pieces at 8,192 segments, and every loop has at least one
piece, so that check limited nothing the piece limit and the work budget do not
already bound.

## Results

`compute_ms`, all 12 samples per cell:

| Build | K | Median (ms) | Range (ms) |
| --- | ---: | ---: | ---: |
| Before | 32 | 506.6 | 471.7–533.3 |
| Before | 33 | 53,729.9 | 49,090.9–58,327.7 |
| After | 32 | 556.0 | 470.0–814.7 |
| After | 33 | 564.8 | 525.7–645.7 |

`K = 32` runs the same code before and after, since it never reached the
removed check; its wider after range is run-to-run noise on this laptop.

Raw reports are in [before](before) and [after](after).

## Correctness

Every sample has one zone, the same island count (962 for `K = 32`, 1,025 for
`K = 33`) and 3 pad contacts, and the runner confirmed that the saved project and
revision were unchanged. For `K = 33`, [islands-k33-before.txt](islands-k33-before.txt)
and [islands-k33-after.txt](islands-k33-after.txt) list each island's bounds (nm),
area (nm²), loop count and contacts. They match island for island, within 1 nm
on bounds and 4.25 nm² on area; total copper is 1.928573 × 10¹⁵ nm² in both.
The display mesh has 7,892 triangles before and 8,020 after. The general kernel
and the arrangement split the same boundary at different points, so it is
triangulated differently.

## Not covered

The issue's via case (1,023 vias past an L-shaped cutout) and its segment case
(about 8,200 boundary segments) hit different limits: the arrangement's limit
on input loops, and its segment limit. Neither is changed or measured here.
