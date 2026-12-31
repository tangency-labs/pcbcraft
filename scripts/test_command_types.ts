// Compile only. This stand-in checks the payload signatures, not a transport.
import type { CommandSignatures } from "../docs/schemas/pcbcraft_commands";

declare const client: CommandSignatures;
client["edit.undo"]({});
client["comment.list"]({ resolved: false });
client["annotate.preview"]({
  part_instances: ["component-1"],
  options: { order: "across_then_down", sheets: { sheet: { start: 1 } } },
});
const target = { part: "component-1", terminal: "A" };
client["part_instances.set_pin_function"]({ expected_revision: 1, target, function: null });
client["parameter.set"]({ expected_revision: 1, scope: "project", name: "A", value: null });
client["window.set_ribbon_tab"]({ window: 1, tab: "view" });
const waiver = { board: "27b22cbc-faea-4fb3-8cd5-2fa4a5415385", expected_revision: 1, reason: "Reviewed" };
client["pcb.waive_finding"]({
  ...waiver,
  finding: { kind: "short", items: ["a", "b"], at: { x_nm: 0, y_nm: 0 }, message: "Short", nets: [] },
});
interface Finding {
  kind: "short";
  items: string[];
  at: { x_nm: number; y_nm: number };
  message: string;
}
declare const finding: Finding;
client["pcb.waive_finding"]({ ...waiver, finding });
// @ts-expect-error extra display fields do not replace required items
client["pcb.waive_finding"]({ ...waiver, finding: { kind: "short", at: { x_nm: 0, y_nm: 0 }, message: "Short" } });
// @ts-expect-error only the finding is open, not its coordinates
client["pcb.waive_finding"]({ ...waiver, finding: { kind: "short", items: ["a"], at: { x_nm: 0, y_nm: 0, z_nm: 0 } } });
const profile = {
  format: "pcbcraft-fabrication-profile/1", id: waiver.board, revision: 1,
  name: "Synthetic", version_date: "2026-11-26", provenance: { document: "Example" },
  units: { length: "nm", ratio: "1" },
};
client["pcb.check_capability"]({ profile: {
  ...profile, constraints: {}, fabricator: "Example", process: "standard", offered_stackups: [],
} });
// @ts-expect-error extra profile keys cannot substitute for constraints
client["pcb.check_capability"]({ profile: { ...profile, fabricator: "Example" } });

interface TerminalTarget {
  kind: "terminal";
  project: string;
  sheet: string;
  symbol: string;
  terminal: string;
}
declare const terminal: TerminalTarget;
const inspection = { view: 1, expected_revision: 1, history_root_revision: 1 };
const pad = { project: terminal.project, board: waiver.board, footprint: "footprint-1", pad: "1" };
client["view.select_inspection"]({ ...inspection, targets: [terminal, { ...pad, kind: "pad" }] });
// @ts-expect-error terminal addresses reject unknown fields
client["view.select_inspection"]({ ...inspection, targets: [{ ...terminal, extra: true }] });
// @ts-expect-error pad addresses reject unknown fields
client["view.select_inspection"]({ ...inspection, targets: [{ ...pad, kind: "pad", extra: true }] });

const edit = { document: 1, expected_revision: 1 };
client["app.library_edit"]({ ...edit, action: { operation: "generate_courtyard", clearance_nm: 1000 } });
interface PinChange { name: string }
declare const change: PinChange;
client["app.library_edit"]({ ...edit, action: { operation: "edit_pins", changes: [change, { name: "A" }, {}] } });
client["app.library_edit"]({ ...edit, action: { operation: "insert", item: {} } });
client["app.library_edit"]({ ...edit, action: {
  operation: "generate_from_pin_table",
  pins: [{ number: "1", electrical_type: "input", unit: "A", side: "left", name: null }],
} });
client["app.library_edit"]({ ...edit, action: {
  operation: "set_footprint_pad_groups", net_ties: [{ id: "a", pads: ["1", "2"] }], jumper_groups: [],
} });
// @ts-expect-error direct then requires clearance_nm
client["app.library_edit"]({ ...edit, action: { operation: "generate_courtyard" } });
// @ts-expect-error clearance is numeric
client["app.library_edit"]({ ...edit, action: { operation: "generate_courtyard", clearance_nm: "1" } });
// @ts-expect-error allOf then requires changes
client["app.library_edit"]({ ...edit, action: { operation: "edit_pins" } });
// @ts-expect-error changes must contain records
client["app.library_edit"]({ ...edit, action: { operation: "edit_pins", changes: [1] } });
client["app.library_source"]({ action: "refresh", source: "library-1" });
client["app.library_source"]({ action: "refresh", source: "library-1", wait: true });
client["app.library_source"]({ view: 3, action: "remove" });
client["app.library_source"]({ view: 3, action: "refresh" });
// @ts-expect-error only a refresh that names its source runs without a Library view
client["app.library_source"]({ action: "remove" });
// @ts-expect-error a refresh without a view needs its source
client["app.library_source"]({ action: "refresh" });
// @ts-expect-error a source alone does not exempt other actions from the view
client["app.library_source"]({ action: "add", source: "library-1" });
// @ts-expect-error undefined cannot satisfy a required view branch
client["app.library_source"]({ action: "remove", view: undefined });
// @ts-expect-error undefined cannot satisfy a required refresh source branch
client["app.library_source"]({ action: "refresh", source: undefined });
const fenceCommon = {
  board: waiver.board,
  expected_revision: 1,
  target: { kind: "persistent" as const, project: waiver.board, scope: { kind: "board" as const, id: waiver.board }, net: waiver.board },
  offset_nm: 500_000,
  pitch_nm: 1_000_000,
  group: waiver.board,
};
client["pcb.fence_route"]({ ...fenceCommon, tracks: ["track-1"] });
const fencePair = {
  ...fenceCommon,
  pair: waiver.board,
  positive_tracks: ["track-p"],
  negative_tracks: ["track-n"],
};
client["pcb.fence_route"](fencePair);
// @ts-expect-error both track lists still require a pair ID
client["pcb.fence_route"]({ ...fencePair, pair: undefined });
// @ts-expect-error the positive chain cannot be undefined
client["pcb.fence_route"]({ ...fencePair, positive_tracks: undefined });
// @ts-expect-error the negative chain cannot be undefined
client["pcb.fence_route"]({ ...fencePair, negative_tracks: undefined });
// @ts-expect-error at least one route form is required
client["pcb.fence_route"]({ ...fenceCommon });
// @ts-expect-error undefined cannot satisfy the required tracks branch
client["pcb.fence_route"]({ ...fenceCommon, tracks: undefined });
// @ts-expect-error undefined cannot satisfy the required differential-pair branch
client["pcb.fence_route"]({ ...fenceCommon, pair: undefined, positive_tracks: undefined, negative_tracks: undefined });
// @ts-expect-error tracks and pair forms are mutually exclusive
client["pcb.fence_route"]({ ...fenceCommon, tracks: ["track-1"], pair: waiver.board });
const shared = { name: "Isolation", values: { clearance_nm: 300_000 } };
const unscoped = {
  name: "Spacing",
  kind: "clearance_nm" as const,
  priority: 1,
  enabled: { live: true, full: true },
};
const scoped = { ...unscoped, scope: {} };
client["rules.create"]({ expected_revision: 1, definition: shared });
client["rules.create"]({ expected_revision: 1, definition: { ...scoped, value_nm: 300_000 } });
client["rules.create"]({ expected_revision: 1, definition: { ...scoped, rule_set: waiver.board } });
// @ts-expect-error an inline value and a set reference are mutually exclusive
client["rules.create"]({ expected_revision: 1, definition: { ...scoped, value_nm: 300_000, rule_set: waiver.board } });
// @ts-expect-error a scoped rule needs a value source
client["rules.create"]({ expected_revision: 1, definition: scoped });
// @ts-expect-error a rule needs a scope
client["rules.create"]({ expected_revision: 1, definition: { ...unscoped, value_nm: 300_000 } });
client["rules.update"]({ expected_revision: 1, rule: waiver.board, definition: shared });
// @ts-expect-error a named set has no scope
client["rules.update"]({ expected_revision: 1, rule: waiver.board, definition: { ...shared, scope: {} } });
const variant = { expected_revision: 1, variant: "27b22cbc-faea-4fb3-8cd5-2fa4a5415385" };
client["project.set_variant_overrides"]({
  ...variant,
  overrides: { "component-1": null, "component-2": { Value: "10k", MPN: null } },
});
// @ts-expect-error a nested override must be string or null
client["project.set_variant_overrides"]({ ...variant, overrides: { "component-1": { Value: 10 } } });

// @ts-expect-error even an empty options object is required
client["edit.undo"]();
// @ts-expect-error no parameters in this schema
client["edit.undo"]({ unrelated: true });
// @ts-expect-error no second options object
client["comment.list"]({}, {});
// @ts-expect-error optional is not nullable
client["comment.list"]({ resolved: null });
// @ts-expect-error nullable but required
client["part_instances.set_pin_function"]({ expected_revision: 1, target });
// @ts-expect-error nested record values have a numeric start
client["annotate.preview"]({ options: { sheets: { sheet: { start: "one" } } } });
// @ts-expect-error array elements are strings
client["annotate.preview"]({ part_instances: [1] });
// @ts-expect-error unsupported literal
client["window.set_ribbon_tab"]({ window: 1, tab: "fake" });
// @ts-expect-error exact dotted command names only
client["comment_list"]({});
