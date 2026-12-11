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

To replay, extract the archive under an ignored on-disk task directory, place the
helper temporarily in the engine's examples, and change its `root` to the extracted
fixture directory. Run the command recorded in the JSON at the corresponding
revision. The helper reads the existing native fixture; do not regenerate or
hand-edit it for a matched comparison. Stop after the single three-sample pair
unless a concrete remaining question calls for another workload.
