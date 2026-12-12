# Guide-catalog review replay

PR #1258's review found that each circular outline rebuilt the complete board outline.
The fix resolves it lazily once per catalog, while addressed lookup remains local.
This bounded replay uses the same command-generated, packed 32-circle board in both
states and asserts that each catalog contains all 32 guides. The archive retains the
fixture, replay helper and measured module sources; the JSON records hashes, revisions,
build/compiler details and all three raw samples per state.

The observed catalog times were 1.281, 1.243 and 1.245 ms before the change, and
0.873, 0.818 and 0.812 ms afterward. This is a small native CPU observation on a
shared host, with uncontrolled load. Main also advanced between the two states;
its outline change added a separate operation that this replay does not call.
These samples do not establish a portable speedup, a large-catalog latency bound,
GUI frame latency, browser performance, allocation behavior or endurance.

To reconstruct the measured after implementation, use the published checkout
`68d8c7624a72a363916b27e587e36fd634863f70`. Extract `catalog-replay.zip` under an
ignored on-disk task directory, then install its `after-circular_guide.rs` as
`crates/engine/src/board/circular_guide.rs` in that checkout. Verify the installed
module with `sha256sum`; its expected hash is
`cde9afd88df69561ba3e18a6514340b090ad40442431a8787f679a76bdc60e8f`.
The archive records a previously unpublished local measurement snapshot, while
this published checkout supplies the surrounding code and the same measured module.

Install the archived `review_catalog_perf.rs` temporarily in the engine's examples
and change its `root` to the extracted fixture directory. Run the JSON's recorded
command. The helper links the installed engine module; it does not load the archived
Rust module at runtime. For the original before state, use revision
`192314bf18247a5678981819e1d948b7c94b7d7a` and `before-circular_guide.rs`, checking
its hash against the JSON. Keep the archived native fixture unchanged for a matched
input. Stop after the single three-sample pair unless a concrete remaining question
calls for another workload.

The later [compound validation replay](compound-validation/README.md) records
request-local outline reuse across phase-4 batches and its separate source snapshot.
