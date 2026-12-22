# Declare voltage, current and temperature-rise targets

Record the working DC or peak AC voltage of an existing persistent net or net class, with the Earth or net it is measured against. The same owner can declare maximum continuous current and allowed temperature rise, with or without voltage. These are unverified targets, not ERC drivers, ampacity checks, terminal requirements or isolation claims. Assigning a class does not copy its declaration to the net. [Minimum track width](../pcb/design-rules.md#current-based-minimum-width) uses the current and rise for an estimate only. The electrical rules check compares declared voltage with [part voltage ratings](../schematic/voltage-ratings.md), but does not verify it. The intent report marks declarations `unverified`; voltage rating findings do not carry that mark.

## In Rules

**Analyze → Rules → Working voltage** authors and inspects the requirement from the schematic or PCB; see [net classes in the editors](../pcb/net-class-editor.md). The page uses the commands below, so GUI and MCP edits share revision checks, Undo/Redo and native save/reopen.

## Commands

Use `electrical_intent.inspect` and `electrical_intent.set` through the shared command API, including headless and live MCP. Use `project.inspect` or `nets.inspect_classes` to find persistent net addresses, and `net_classes.inspect` for class UUIDs. A net selector is `{"kind":"net","address":{"project":"…","scope":{"kind":"schematic","id":"…"},"net":"…"}}`; use the returned `board` scope on a physical project. A class selector is `{"kind":"net_class","project":"…","class":"…"}`.

Inspect takes `version: 1` and `target`. Set takes those parameters plus `expected_revision` and `intent`. The version inside `params` identifies this authored-data contract; it is separate from an optional [MCP command API pin](../automation/command-api.md#command-api-version), which sits beside `command`. Set replaces voltage (omitted or null clears it) and records the current owner and reference split counts for voltage. For compatibility with voltage-only clients, omitting both sizing keys preserves current, rise and their pending owner split review independently, so a voltage-only client can still reaffirm working voltage for ERC after a split while sizing stays flagged until reviewed. Supplying either sizing key replaces the sizing pair; a missing or null member of that pair is unset. To clear the entire declaration, send `{"maximum_continuous_current":null,"allowed_temperature_rise":null}`. Only `working_voltage`, `maximum_continuous_current` and `allowed_temperature_rise` are accepted. Preserve the other fields from Inspect when changing just one. Current and rise each take a strictly positive canonical decimal string with unit `A` and `K` respectively, for example `{"maximum_continuous_current":{"value":"1.25","unit":"A"},"allowed_temperature_rise":{"value":"10","unit":"K"}}`. Either can be stored alone; sizing requires both on one owner. The target, intent, voltage, reference, magnitude, net address and its scope are objects with named fields; positional arrays are refused. Over MCP, a Set request that repeats a member anywhere in its parameters is refused with `invalid_params`, rather than keeping only its last copy; Inspect requests are not checked for repeated members. This intent declares an explicit zero:

```json
{
  "working_voltage": {
    "magnitude": {"value": "0", "unit": "V"},
    "basis": "dc",
    "reference": {"kind": "earth"}
  }
}
```

Use canonical decimal text without rounding (at most 36 digits, including at most 18 fractional places) and the unit `V`. DC can be signed; peak AC (`peak_ac`) is nonnegative. An Earth reference has no other fields; one that still carries an `address` is refused. A reference may instead be `{"kind":"net","address":{…}}`, using the same scoped address as a net target. A newly selected reference must be an existing named active net in the same registry; a net cannot reference itself. Renaming a reference does not retarget it. Newly allocated split or merge identities do not inherit a declaration.

## Requirement status

Inspect returns the scoped `target` with source IDs, session `revision`, authored `intent` (unset voltage is null; unset current and rise are omitted) and a `requirement` report, which is null when nothing is declared:

```json
{
  "source": "authored_on_net",
  "verification": "unverified",
  "review": "needs_review",
  "reasons": ["reference_retired"]
}
```

`source` is `authored_on_net` or `authored_on_net_class`. `verification` is always `unverified` in this slice. `review` is `current`, or `needs_review` with a reason for the owning net (`net_…`) or the reference net (`reference_…`):

- `_split`: the net was split after the declaration was last saved, and it kept its identity on one branch while another branch received a new one;
- `_ambiguous`: the net was split and no branch kept its identity;
- `_merged`: the net was merged into another net;
- `_resolved`: resolving an ambiguous split restored the original identity on this branch. This retired the provisional identity without removing the conductors;
- `_retired`: the net was removed.

A flagged declaration keeps its original value and reference; it is not redirected to a replacement net. A split that kept both identities is cleared by setting the declaration again after review, even unchanged; that save is one Undo step. When a reference is no longer current, setting a new value with the same retained reference keeps the flag. Choosing a current reference, such as the restored net if it still applies, clears it. A declaration on an ambiguous or retired net can be inspected and cleared, but not given a new value. After resolution, re-declare on the restored identity if needed.

Set returns the session revision. A successful change is one Undo step, and Undo restores the earlier report. A stale or invalid request changes neither the document nor history. MCP reports a stale revision as `stale_revision`, with `current_revision` in the error details. `dry_run: true` performs the same validation but does not publish; an unchanged edit is a no-op. Declarations are saved in [native projects and archives](native-project-storage.md#authored-electrical-intent). A current or temperature-rise target makes the project need `pcbcraft-project/86`, which earlier builds refuse as newer; see [how to reopen it there](native-project-storage.md#opening-a-project-with-sizing-targets-in-an-earlier-build).
