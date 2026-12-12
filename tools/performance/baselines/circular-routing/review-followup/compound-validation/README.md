# Compound validation replay

The second PR #1258 review found repeated outline resolution across phase-4
validation batches, including batches with no changed copper. This replay uses
32 disjoint circular outlines, 31 stationary vias, one prefixed arc and a batch
budget of eight. It performs one warmup and three measured dry runs per state,
requires a prepared candidate, and checks unchanged authored document bytes.

Raw samples were 0.260, 0.257 and 0.260 ms before, and 0.213, 0.218 and 0.205 ms
after. The after state also adds per-operand source-contact permission checks. A later
zero-gap contact-tolerance guard was added after this measured snapshot.
The shared host had uncontrolled load, so these samples do not isolate the cache's
contribution or establish a large-board latency bound, UI/browser latency,
allocation behavior or endurance. No extra timing run was selected for its result.

Before changing revisions, copy both `replay.zip` and `samples.json` from this
directory to an on-disk task directory outside the checkout. Keep those copies
for the remaining steps, since the base commit does not contain either file.
For either state, check out the published base
`68d8c7624a72a363916b27e587e36fd634863f70` in a clean replay checkout, then extract
the preserved `replay.zip` into that external task directory.
For the after state, copy all three files from `after/`
into `crates/engine/src/board/track/`; for before, install the three `before/`
files. Verify each installed file with `sha256sum` against the preserved
`samples.json`.
Install `review_phase4_perf.rs` temporarily under `crates/engine/examples/` and
change its `root` to the extracted fixture directory. Keep `round2-phase4.pc`
present and unchanged; the helper reads it instead of generating a new fixture.
Run the command recorded in the JSON. Runtime revision tokens are captured from
the opened session. These instructions install the measured engine sources;
the helper does not dynamically load archived Rust files.
