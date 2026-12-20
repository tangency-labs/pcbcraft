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
