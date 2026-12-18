# Fabrication profiles

A fabrication profile is a portable, versioned JSON document (`pcbcraft-fabrication-profile/1`) that
records fabrication process capabilities, typed dimensional limits, via capability rules and
optional self-contained stackups with pinned material definitions. Optional fabricator and process
tier metadata are descriptive only; identity comes from `(id, revision)`, never from a manufacturer
name or a file path.

This document defines the portable profile schema (`pcbcraft-fabrication-profile/1`), validation
rules, canonical JSON import/export (`pcbcraft_engine::board::fabrication_profile::FabricationProfile`),
project-level immutable pinning (`pcbcraft-project/79`) and single-board profile pinning
(`pcbcraft-board/94`). Rule-floor resolution, re-pin rule diff previews and DRC rule attribution belong to
later slices. A board can be [checked against a profile](../manufacturing/fabrication-profile-check.md); see the
[PCB representation design](../design/pcb-representation.md#project-settings-and-fabrication-profiles).

## Canonical units and strict decoding

- Incoming payloads are bounded to 1 MiB (`MAX_PROFILE_BYTES = 1_048_576`) before parsing, and
  canonical pretty-printed JSON exports (including the trailing newline) are bounded to the same
  1 MiB limit. `decode`, `validate`, `new` and `encode` all enforce this canonical export bound,
  so a compact input that expands past 1 MiB in canonical JSON is refused on import rather than
  yielding a non-exportable profile.
- Every profile declares explicit canonical storage units: `units.length` must be `"nm"` and
  `units.ratio` must be `"1"`. Display units (`mm`, `mil`, `in`, `um`, `%`) are refused in saved
  files.
- Dimensional fields (`*_nm`) store whole signed 64-bit integer nanometres. JSON floating-point or
  exponent spellings (such as `100000.0` or `1e5`) are refused.
- Dimensionless aspect ratios use exact canonical decimal text in unit `"1"` (validated through
  [shared quantities and units](quantity-units.md)), strictly greater than `0` and at most `100`.
- `parse_profile_length` converts human-entered decimal lengths with an explicit unit (`nm`, `um`,
  `µm`, `μm`, `mm`, `mil`, `mils`, `th`, `thou`, `in`, `"`) into canonical nanometres and refuses
  bare numbers. It scales the decimal exactly and rounds once to the nearest whole nanometre, with
  half ties away from zero. For example, both `124.5 nm` and `0.0001245 mm` become `125 nm`.
- Unknown fields (`deny_unknown_fields`), explicit `null` on optional fields and duplicate JSON
  object keys at any nesting depth are refused on decode.
- The document and every record inside it must be keyed JSON objects, including records nested in
  an offered stackup's embedded setup (for example, material pins and provenance). JSON arrays are
  used for lists, not for positional records. This restriction is specific to the profile codec;
  it does not change the native board reader.
- Omitted fields remain unspecified (`None`). Explicit `0` is distinct from omission and is
  preserved on round-trip export for fields that permit zero: `copper_to_edge_clearance_nm`,
  `min_pad_or_mask_clearance_nm` and `min_annular_ring_nm` (on holes and via capabilities). All
  other dimensional limits, including `min_copper_spacing_nm` and
  `min_hole_to_hole_clearance_nm`, must be at least `1` nm.

## Top-level structure

```json
{
  "format": "pcbcraft-fabrication-profile/1",
  "id": "aaaabbbb-cccc-dddd-eeee-ffff00000001",
  "revision": 1,
  "name": "Synthetic 4-Layer Standard Process",
  "fabricator": "Synthetic Fab Co",
  "process": "4-layer standard",
  "version_date": "2026-11-26",
  "provenance": {
    "document": "Synthetic Process Capability Table",
    "revision": "2026.4",
    "locator": "https://example.invalid/capabilities/4l-standard"
  },
  "units": {
    "length": "nm",
    "ratio": "1"
  },
  "constraints": {},
  "offered_stackups": []
}
```

- `id` is a non-nil UUID and `revision` is a positive integer (`>= 1`).
- `version_date` must be a valid Gregorian calendar date in `YYYY-MM-DD` form (`1900-01-01` onward),
  including leap-year validation.
- `provenance` uses the offline material `Source` structure (`document`, optional `revision`,
  optional `locator`). Locators are descriptive citations only: machine-local and
  working-directory-relative paths (`file:`, leading `/`, `\`, `~`, `~/`, `~\`, explicit relative
  `.` / `..` / `./` / `.\` / `../` / `..\`, and Windows drive-absolute or drive-relative paths such
  as `C:\...` or `C:...`), URL userinfo credentials (`scheme://user@host`) and URL query strings
  (`?`, such as signed download links; use a stable citation URL instead) are refused on the
  profile, on materials embedded in `offered_stackups` and on the source of every nested material
  report (`tg`, `dielectric`, `thermal_conductivity`, `cte`, `dielectric_strength` and `cti`).

## Constraint groups

- `constraints.copper`: `min_trace_width_nm` (`1..=100_000_000`), `min_copper_spacing_nm`
  (`1..=100_000_000`) and `copper_to_edge_clearance_nm` (`0..=100_000_000`).
- `constraints.holes`: explicit finished-hole vs tool-drill minimums
  (`min_finished_plated_hole_nm`, `min_tool_drill_plated_nm`, `min_finished_unplated_hole_nm`,
  `min_tool_drill_unplated_nm`), `min_via_land_diameter_nm`, `min_annular_ring_nm` (`>= 0`) and
  `min_hole_to_hole_clearance_nm` (`>= 1`). When both fields of a plated or unplated pair are
  specified, the minimum finished hole must not exceed the minimum tool drill (equal is allowed).
  When both land diameter and annular ring are specified, land diameter must exceed twice the
  annular ring.
- `constraints.via_capabilities`: separate optional entries for `through`, `blind_buried` and
  `microvia`. An omitted entry stays unspecified and never implies permission. An entry with
  `"supported": false` must not declare spans, dimensions, aspect ratios or stacking policies.
  - Supported `blind_buried` requires at least one valid unique 1-based copper `ViaLayerSpan`
    (`1 <= start_copper_index < end_copper_index <= 64`), at least one minimum hole size
    (`min_drill_nm` or `min_finished_hole_nm`) and `min_land_diameter_nm`.
  - Supported `microvia` cannot be reduced to a bare boolean: it requires `permitted_spans`,
    `min_diameter_nm`, `min_land_diameter_nm` and `max_aspect_ratio`, and enforces consistency with
    `max_diameter_nm`, `min_annular_ring_nm`, `stacked`/`staggered` policies (`allowed`,
    `restricted`, `prohibited`) and `max_stacked_levels` (`1..=8`).
- `constraints.silkscreen`: `min_text_height_nm` (`1..=10_000_000`), `min_stroke_width_nm`
  (`1..=10_000_000`, and at most half `min_text_height_nm` when both are specified) and
  `min_pad_or_mask_clearance_nm` (`0..=10_000_000`).
- `offered_stackups`: up to 32 self-contained `OfferedStackup` entries with unique non-nil `id`,
  unique `name`, optional `min_finished_thickness_nm`/`max_finished_thickness_nm` bounds and an
  embedded `BoardSetup` whose materials are pinned inside the profile. When the embedded stackup
  declares `finished_thickness_nm`, it must lie within any declared offered thickness bounds.

## Project pinning and board adoption

- `pcb.set_fabrication_profile` pins immutable `pcbcraft-fabrication-profile/1` revisions into the
  project catalog (`project.fabrication_profiles`) or retires a profile identity (`content: null`)
  without invalidating any board's active pin. The catalog enforces at most `64` distinct profile
  identities (`MAX_PROFILES`), `64` retained revisions (`MAX_REVISIONS`) and `8 MiB` of combined
  canonical JSON (`MAX_CATALOG_BYTES`), in addition to the `16 MiB` native document limit.
- `pcb.pin_fabrication_profile` pins one exact `(profile, revision)` from the project catalog on
  the addressed board (or clears the pin with `pin: null`) in a single command and undo step. An
  optional `digest` field verifies the 64-character lowercase SHA-256 of the pinned revision's
  canonical JSON export. The board stores `{profile, revision, digest}` (`Adoption`), never mutates
  design rules, copper geometry, materials or output recipes, and never silently floats to a newer
  revision.
- Saving a project with a nonempty `fabrication_profiles` catalog writes `pcbcraft-project/79`,
  and saving a board with a pinned `fabrication_profile` writes `pcbcraft-board/94`. Projects and
  boards that do not use fabrication profiles continue writing their existing formats byte-identically.
  On open, the loader verifies every active head, board pin reference and canonical SHA-256 digest.
