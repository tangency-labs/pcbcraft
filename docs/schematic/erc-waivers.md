# Waived ERC findings

Accept one finding of the electrical rules check (ERC) with a reason, such as a pin that is left
open on purpose. The finding leaves the counts and stays in the report with its reason, so a clean
result means that nothing new was found.

## Waive a finding

1. Choose **Analyze → ERC**.
2. Choose **Waive…** under the finding and enter the reason. The check runs again.

If a save changes net names while the form is open, for example a label that uses
`${PROJECTNAME}` after the project takes its file name, **Waive** asks you to run the check again
instead of accepting the finding.

Waived findings stay at the end of the list with their reasons. **Remove waiver** counts a finding
again. Each is one Undo step.

## When a waiver stops applying

A waiver accepts a finding together with the details in the table below. If the same finding
still exists but those details change, the waiver is marked `changed` and the finding counts
again. **Waive…** then offers the old reason. If the finding disappears, the waiver is marked
`not_found` and there is nothing to count. For example, changing a net's only open-collector
pin to an input removes its missing-pull warning if it has no open-emitter pins.

Other changes keep the waiver: a part rewired to another net with the same declared voltage,
for example, keeps its voltage rating waiver.

| Finding | What the waiver depends on |
| --- | --- |
| Open pin | The pin's name and electrical type |
| No-connect marker that conflicts | The same, the type the marker recorded, and every pin on the net |
| Open wire end, or a marker on a connected one | The names of the net and every pin on it |
| Bus without a name, or with labels that disagree | Its joined bus lines and label texts |
| Bus entry | The names on its wire and the members of its bus |
| Hierarchical label without a parent | The label's name and direction |
| Net with undriven inputs, conflicting drivers, open-collector/emitter pins without a pull resistor (`missing_pull`), a single pin (`single_pin_net`), or only passive pins (`passive_only_net`) | The names of the net, and every pin on it with its electrical type |
| Pin types or interfaces that conflict | The names of the net, and every pin and interface on it with its electrical type. A conflict with an interface covers its sheet only |
| Voltage rating | The rating field and percentage, the rating, the limit and the applied voltage |
| Power budget | The rail, its source and rated current, and each consumer with its load current. The warning margin is not included |
| Supply range | The part, pin and rail, the rail voltage, and the limit it breaks (`supply_min`, `supply_max` or UVLO) |
| Net with more than one name | Every power, global and local name on the net, and which conflicting names come from power symbols |
| Case-only, local/global or lone global label finding | Each participating spelling, its source, sheet and object, including placements omitted from the list |

Moving or renumbering parts does not change a circuit. Waivers also work for findings that the
report counts but does not list.

Two outputs on one net are reported by both the driver rule and the pin conflict rule. Each finding
has its own key and needs its own waiver.

Waivers for passive-only nets are checked only in strict mode, and waivers for lone global labels
are checked only when `severities.lone_global_label` is `warning` or `error`. A default run leaves
them saved and omits them from both `waived` and `stale_waivers`. In the same way, a power budget
waiver is omitted when the run's warning margin does not report that load.

A stale waiver has one of these statuses:

| Status | Meaning |
| --- | --- |
| `changed` | The circuit changed, so the finding counts again. Waive it again to accept it as it is now. |
| `not_found` | The check no longer has this finding. If the finding comes back with the same circuit, the waiver applies again. |

Parts listed as not checked for their voltage rating are not findings and cannot be waived. A part
can also have an over-limit finding for the nets that could be compared. That finding can be
waived, and the part stays listed as not checked for the nets that could not. Items listed as not
checked by the power budget and supply range rules cannot be waived either.

## Commands

| Command | Parameters | Result |
| --- | --- | --- |
| `schematic.waive_erc_finding` | `expected_revision`, `finding`, `reason` | Waives one finding in one undo step. Waiving a finding again replaces its reason. |
| `schematic.remove_erc_waiver` | `expected_revision`, `finding` | Removes one waiver in one undo step. |

`finding` holds the `key` of a finding from `schematic.run_erc`:

```json
{"finding": {"key": "dangling_wire/junction-12"}, "reason": "Reserved for the next revision", "expected_revision": 31}
```

For a bus finding, add `sheet` with the sheet's UUID from the finding.

The waiver records the circuit as it is when the command runs. A save can change net names that use
project variables without a new revision, so run the check again after a save before waiving a
finding listed earlier.

`schematic.run_erc` leaves waived findings out of every rule's list and counts. It lists them in
`waived`, each with its `id`, `reason` and the `finding`, and stale waivers in `stale_waivers`,
each with its `status` and `waiver`. Both lists are omitted when empty. When a report is too
large for one reply, `waived` is shortened last, and `waived_truncated` is then true. `pcbcraft-cli check` uses
the same default (non-strict) report, so a waived finding does not fail it; `single_pin_net` runs in the CLI,
while `passive_only_net` and its waivers are opt-in and only evaluated in strict mode (`schematic.run_erc` with
`{"strict":true}` or **Strict (passive-only nets)** in the ERC dialog). `schematic.check_no_connects` runs only the
no-connect rule and ignores waivers, so it still reports a waived no-connect finding. Use it when a
decision about open pins, markers and wire ends must ignore waivers. It does not run the bus,
hierarchy, driver, pin conflict, voltage rating, capacitor polarity, net name, missing pull resistor,
single-pin net, passive-only net, label name, power budget or supply range rules. For a count of every registered rule (including `single_pin_net`, `passive_only_net` and
`lone_global_label`) that ignores waivers, run `schematic.run_erc` with
`{"strict":true,"severities":{"lone_global_label":"warning"}}` (or `"error"`) and add the entries in
`waived` to `total_findings`, unless `waived_truncated` is true; on a default run,
`passive_only_net` reports `enabled: false` (disabled, not zero findings) and `lone_global_label`
is `ignore`, omitting their findings and waivers.

In the ERC dialog, live MCP clients can use these targets, where `KEY` is the finding's key. For a
bus finding, `@` and the sheet's UUID follow the key.

| Target | Control |
| --- | --- |
| `dialog:no_connect_check:waive:KEY` | **Waive…** |
| `dialog:no_connect_check:remove_waiver:KEY` | **Remove waiver** |
| `dialog:waive_erc_finding:reason`, `:waive`, `:cancel` | The fields and buttons of the Waive Finding form |

A project holds up to 1000 waivers. They are
[saved with the project](../formats/native-project-storage.md), one per line.
The first waiver changes the project format, so a release without waivers,
including one that runs [checks in continuous integration](../automation/command-line-checks.md#github-actions),
refuses the saved project. Update those releases before you save a waiver.
