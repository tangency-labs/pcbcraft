# Circular-routing development evidence

These bounded implementation measurements retain the saved inputs, raw samples,
source fingerprints, build/compiler/hardware metadata and correctness results.
They were collected during development before the final integration onto main
at `73c9889b0d87c110256e62009b899664bb1ef9ff`; they are historical observations,
not a matched performance comparison against that newer main. Final integration
was checked separately with engine/UI/MCP tests and real GPU rendering. No
performance improvement, portable latency bound or release qualification is claimed.

- `ordinary-before.json.gz` and `ordinary-radius-candidate.json.gz`: five CPU
  replay iterations of the identical saved reference-v1 artifact before numeric
  radius routing and on its initial candidate. Both include complete raw metrics.
- `pointer-before.json.gz` and `pointer-offset-candidate.json.gz`: one five-iteration
  pointer-feedback comparison around the later preserved-offset/atomic-prefix work.
  Both preserve authored bytes after cancellation and observe the final target
  after one extra frame; neither shows the final preview in its input frame.
- `command-replays.zip`: original command-generated fixtures, exact requests and
  raw 25 cold / 25 reused-context samples for numeric-radius and offset-prefix
  preparation. These are absolute new-command observations, not before/after
  measurements. Source archive bytes and snapshot identity remained unchanged.

The reference artifact SHA256 is
`ecd7cd83034ff6aeab0deb2f8ba56208969202abcf661985f579366ffda04cc0`.
The reports retain the measured revisions or dirty-source fingerprints; their
source states precede the final combined feature. Upstream changes, the later
default-on preference and the final integration prevent attributing these
measurements to the current PR alone. Hardware power/load was uncontrolled on a
shared host. Five iterations do not establish tail latency, compositor latency,
allocation behavior, maximum-guide-catalog performance or endurance; browser
compilation is not browser-rendering qualification. No statistical replay was
repeated to obtain a favorable comparison.

To inspect a compressed report, use `gzip -dc REPORT.json.gz`. Reproduce the
workloads through `pcbcraft-app`'s `board_perf` example and the engine's
`radius_route_perf [guide|board|offset] NEW_DIRECTORY` example. Generate command
fixtures through those examples; do not hand-edit native project files. The
current fixture/query schema and UUIDs may differ when regenerated, so those
runs are new observations rather than identical archived-input comparisons.

The [guide-catalog review replay](review-followup/README.md) records a separate,
bounded before/after observation for the later request-local outline reuse fix.
