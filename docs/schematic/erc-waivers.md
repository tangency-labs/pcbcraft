# Waived ERC findings

Accept one finding of the electrical rules check (ERC) with a reason, such as a pin that is left
open on purpose. The finding leaves the counts and stays in the report with its reason, so a clean
result means that nothing new was found.

## When a waiver stops applying

A waiver accepts the finding together with what the table below lists for it. When any of that
changes, the finding counts again and the waiver is listed as stale. Other changes keep the waiver:
a part rewired to another net with the same declared voltage, for example, keeps its voltage rating
waiver.

| Finding | What the waiver depends on |
| --- | --- |
| Open pin | The pin's name and electrical type |
| No-connect marker that conflicts | The same, the type the marker recorded, and every pin on the net |
| Open wire end, or a marker on a connected one | The names of the net and every pin on it |
| Bus without a name, or with labels that disagree | Its joined bus lines and label texts |
| Bus entry | The names on its wire and the members of its bus |
| Hierarchical label without a parent | The label's name and direction |
| Net with inputs but no driver, or with conflicting drivers | The names of the net, and every pin on it with its electrical type |
| Pin types or interfaces that conflict | The names of the net, and every pin and interface on it with its electrical type. A conflict with an interface covers its sheet only |
| Voltage rating | The rating field and percentage, the rating, the limit and the applied voltage |

Moving or renumbering parts does not change a circuit. Waivers also work for findings that the
report counts but does not list.

Two outputs on one net are reported by both the driver rule and the pin conflict rule. Each finding
has its own key and needs its own waiver.

A stale waiver has one of these statuses:

| Status | Meaning |
| --- | --- |
| `changed` | The circuit changed, so the finding counts again. Waive it again to accept it as it is now. |
| `not_found` | The check no longer has this finding. If the finding comes back with the same circuit, the waiver applies again. |

Parts listed as not checked for their voltage rating are not findings and cannot be waived. A part
can also have an over-limit finding for the nets that could be compared. That finding can be
waived, and the part stays listed as not checked for the nets that could not.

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

`schematic.run_erc` leaves waived findings out of every rule's list and counts. It lists them in
`waived`, each with its `id`, `reason` and the `finding`, and stale waivers in `stale_waivers`,
each with its `status` and `waiver`. Both lists are omitted when empty. When a report is too
large for one reply, `waived` is shortened last, and `waived_truncated` is then true. `pcbcraft-cli check` uses
the same report, so a waived finding does not fail it. `schematic.check_no_connects` runs only the
no-connect rule and ignores waivers, so it still reports a waived no-connect finding. Use it when a
decision about open pins, markers and wire ends must ignore waivers. It does not run the bus,
hierarchy, driver, pin conflict or voltage rating rules. For a count of every rule that ignores waivers, use
`schematic.run_erc` and add the entries in `waived` to `total_findings`, unless `waived_truncated` is true.

A project holds up to 1000 waivers. They are
[saved with the project](../formats/native-project-storage.md), one per line.
The first waiver changes the project format, so a release without waivers,
including one that runs [checks in continuous integration](../automation/command-line-checks.md#github-actions),
refuses the saved project. Update those releases before you save a waiver.
