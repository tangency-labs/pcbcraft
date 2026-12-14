# Check retained reference copper

Select a straight track and compare the retained zone copper under it against a copper layer and net you choose. The check reads the current fill; it does not refill, edit copper, or certify terminal continuity.

## In Layout

Select one straight track and open **Layout → Analyze → Reference copper**. Choose a [saved profile](reference-planes.md) or a reference layer and an expected net, then **Check reference copper**. Reveal a reported range on the selected reference layer without changing the selected track. After a board edit or repour, run the check again before relying on its earlier evidence.

## Through MCP

Use `pcb.check_reference_copper` in native live or headless MCP with the board ID, a straight track ID, the expected revision, and exactly one of a saved `profile` or explicit `references` with `above`, `below`, or both. A saved profile checks each side independently: a side whose saved binding needs review reports that review state instead of coverage evidence, while other sides still check. A side is an object with `layer` and `net` IDs. The only supported method is `zone_fill`, also the default.

## Reading the report

An evaluated row projects the track footprint onto the named layer. A known zone-free layer needs no refill; a layer with zones requires current retained fill. Pending describes the observed state, not a future verdict. Suppressed, failed, or unresolved fill is not evidence that copper is absent. A layer where the reference net has a [hatched zone](copper-zone-outlines.md#hatched-fill) is reported as unavailable, because the check only models solid planes. Reported bounds and component witnesses describe the modeled retained regions, not terminal continuity or high-frequency return. The browser does not provide this inspection card or its native worker. The check does not analyze finished openings or transitions.
