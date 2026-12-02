# Circular copper clearance verification

For [#259](https://github.com/tangency-labs/pcbcraft/issues/259), the native
release CPU harness replayed the same [dense linear fixture](../../fixtures/dense-v1.json.gz)
ten times per runner. The fixture's decompressed SHA-256 is
`df1731d2e45075cf29c595d9e8c997bb284bbcc51e144ae99d49b0a25eec55da`. The baseline was `71a9814694c9914386b842896fb45ef567059692`
and the candidate was `5318c8f4ccaa0d38dec3351f765602d7ee273a12`. The candidate's
base adds a test-only fix and a documentation contract refresh to the measured
baseline. The workload passed its exhaustive query checks and its synchronous
and incremental DRC reports agreed on both revisions.

| Boundary | Before p50 / p95 (ms) | After p50 / p95 (ms) |
| --- | ---: | ---: |
| Clearance preparation | 5.751 / 6.184 | 5.689 / 6.114 |
| Indexed clearance pairs | 3.936 / 4.967 | 4.019 / 4.746 |
| Crowded probe | 0.020 / 0.020 | 0.020 / 0.021 |
| Synchronous DRC | 11.818 / 11.899 | 11.830 / 12.219 |
| Incremental DRC engine total | 7.725 / 7.926 | 7.801 / 8.161 |

These runs share a workstation and have ten samples each, so the p95 is the
slowest observation in each run. The complete CPU reports contain a route-reversal aggregate with several
values per iteration, which the comparator rejects. The table uses the unchanged
clearance and synchronous DRC metrics that pass the comparator's checks when
selected from both reports, plus the equivalent incremental checker boundary.
The original samples are retained below.

- [Baseline CPU report](before-run.json.gz) and [candidate CPU report](after-run.json.gz)
- [Baseline checker report](before-checks.json.gz) and [candidate checker report](after-checks.json.gz)
- Baseline executable SHA-256 `202667ecb3cc696bf4df7e0a5f251e4a58405309e35863c6c103a2e557e9d2b3`
- Candidate executable SHA-256 `8ff05ef02f778e1cd184496e0672a1a85044d8910a4248dc46f2f1e88841eada`

Build with `cargo build --offline --locked --release -p pcbcraft-app --features
performance-harness --example board_perf`. Run `board_perf run` and
`board_perf checks` with the decompressed fixture, the matching environment
record from the raw report, ten iterations and an output path. See the
[CPU replay guide](../../../../docs/testing/performance-testing.md#record-native-evidence).

The arc fixture in [the engine regressions](../../../../crates/engine/src/board/arc/tests/clearance.rs)
uses 272 long sweeps over two layers and checks candidate completeness,
overlay probes and local invalidation. The timing series uses straight copper
because the baseline refuses arc clearance. The measurements cover native CPU work on the linear workload.
