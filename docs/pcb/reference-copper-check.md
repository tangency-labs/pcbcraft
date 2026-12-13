# Check retained reference copper

Select a straight track and compare the retained zone copper under it against a copper layer and net you choose. The check reads the current fill; it does not refill, edit copper, or certify terminal continuity.

## In Layout

Select one straight track and open **Layout → Analyze → Reference copper**. Choose a [saved profile](reference-planes.md) or a reference layer and an expected net, optionally enter a request-local **Min edge margin** (leave empty to check coverage only), then **Check reference copper**. Reveal a reported range or edge-margin site on the selected reference layer without changing the selected track. After a board edit or repour, run the check again before relying on its earlier evidence.

## Through MCP

Use `pcb.check_reference_copper` in native live or headless MCP with the board ID, a straight track ID, the expected revision, and exactly one of a saved `profile` or explicit `references` with `above`, `below`, or both. A saved profile checks each side independently: a side whose saved binding needs review reports that review state instead of coverage evidence, while other sides still check. A side is an object with `layer` and `net` IDs. The only supported method is `zone_fill`, also the default. Optionally pass `minimum_edge_margin_nm` (a nonnegative, request-local length in nanometres; not stored on the board) to check the minimum separation from the track edge to the united expected-net reference copper boundary.

## Reading the report

An evaluated row projects the track footprint onto the named layer. A known zone-free layer needs no refill; a layer with zones requires current retained fill. Pending describes the observed state, not a future verdict. Suppressed, failed, or unresolved fill is not evidence that copper is absent. When `minimum_edge_margin_nm` is supplied, each evaluated row's `geometry.edge_margin` reports `pass`, `below_minimum` (with up to 64 `insufficient_edge_margin` findings, one per connected margin-deficit region, or a single finding framing the nearest witness when the deficit collapses below kernel tolerance; `evidence_truncated` marks omitted regions; each finding carries its region's `bounds_nm` and that region's own nearest witness `measured_nm`, `minimum_nm`, `centerline_offset_nm`, `centerline_point`, and `boundary_point`), `coverage_gap` when coverage has a deficit, or `incomplete`/`unavailable` without discarding the proved coverage state. Edge margin is measured from the track edge, including its round end caps, to the nearest outer or void boundary of the united expected-net zone fill so internal same-net seams do not count as edges; omitting `minimum_edge_margin_nm` omits `edge_margin`. Reported bounds and component witnesses describe the modeled retained regions, not terminal continuity or high-frequency return. The browser does not provide this inspection card or its native worker. The check does not analyze finished openings or transitions.
