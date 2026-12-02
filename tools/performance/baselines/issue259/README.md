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

## Native circular copper

The same [command-generated archive](dense-arc-v1.pc) contains 272 long
concentric sweeps on two copper layers. Its SHA-256 is
`d90408e8960a0307bc93b0f48de8cfaae37c21f4cba29dcb6b732013ad1dd8f2`. Both release builds ran the same
[measurement source](../../../../crates/engine/examples/arc_clearance_perf.rs)
for ten iterations. The base at `e0a886aed92e290d5f24f5348f007d4ca625281e` measured its
existing arc bounding boxes and returned the documented refusal for arc
clearance and DRC. The candidate at `d8d215cad3c00e4a1d30dd50440669fd9cc12e79` completed
the new operations.

| Boundary | Base p50 / p95 (ms) | Candidate p50 / p95 (ms) |
| --- | ---: | ---: |
| Bounds for all 272 arcs | 0.01162 / 0.01594 | 0.01127 / 0.01239 |
| Fresh-session clearance preparation | Refused | 2.21560 / 2.29617 |
| Indexed clearance pairs | Refused | 1.84229 / 2.35639 |
| Indexed local candidates | Refused | 0.00360 / 0.01408 |
| Local probe | Refused | 0.01684 / 0.01991 |
| Local invalidation across an arc edit | Refused | 0.21163 / 0.22620 |
| Synchronous DRC | Refused | 4.65330 / 4.70431 |

Each block of four arcs has three same-layer gaps of 180 µm. Outside the
timers, the runner requires all 204 expected pairs, checks the local
candidates against exhaustive geometry, verifies the two intended probe
neighbors and the DRC clearance count, and checks that flipping one sweep
invalidates its old neighborhood. The invalidation timer starts with two
prepared queries that share the same board history. The archive generation,
edit, re-preparation, and correctness checks sit outside that timer.

The native CPU [base report](arc-base.json), [candidate report](arc-candidate.json)
and [environment and binary hashes](arc-environment.json) retain the samples
and provenance. The candidate ran first on a shared workstation, so the
bounds timings can reflect run order and background load. The linear timing
series above independently checks the pre-existing workload.

### Run on the checked-out revision

From the repository root, rebuild the runner and use the saved archive.

```sh
cargo build --offline --locked --release -p pcbcraft-engine --example arc_clearance_perf
target/release/examples/arc_clearance_perf run \
  tools/performance/baselines/issue259/dense-arc-v1.pc 10 \
  "$(git rev-parse HEAD)" arc-timing-new.json
```

### Reproduce the base report

The base build used a detached worktree at `e0a886aed92e290d5f24f5348f007d4ca625281e`
with the exact benchmark source from `d8d215cad3c00e4a1d30dd50440669fd9cc12e79`.
The commands below copy that single example into the base checkout, build it
with the base lockfile, and feed it the same saved archive. The report stays
in the new output directory after the checkout is removed.

```sh
(
set -eu
repo=$(git rev-parse --show-toplevel)
base=e0a886aed92e290d5f24f5348f007d4ca625281e
measured=d8d215cad3c00e4a1d30dd50440669fd9cc12e79
example=crates/engine/examples/arc_clearance_perf.rs
fixture=tools/performance/baselines/issue259/dense-arc-v1.pc
mkdir -p "$repo/target"
output=$(mktemp -d "$repo/target/arc-clearance-base.XXXXXX")
git -C "$repo" worktree add --detach "$output/source" "$base"
git -C "$repo" show "$measured:$example" > "$output/source/$example"
(
  cd "$output/source"
  CARGO_BUILD_JOBS=2 CARGO_TARGET_DIR="$repo/target" cargo build --offline --locked --release \
    -p pcbcraft-engine --example arc_clearance_perf
  "$repo/target/release/examples/arc_clearance_perf" run \
    "$repo/$fixture" 10 "$base" "$output/arc-base.json"
)
rm -- "$output/source/$example"
git -C "$repo" worktree remove "$output/source"
)
```
