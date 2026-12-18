# Label pins

Connectors and controllers often need a short wire and a label on almost every pin. **Label
Pins…** adds them to one placed symbol in one undo step.

1. Select one symbol and choose **Label Pins…** from the Modify group's menu, or right-click the
   symbol and choose it there.
2. Choose the label style: **Local**, **Global** or **Hierarchical**. A hierarchical label takes
   its direction from the pin type.
3. Check the names. Each pin starts with its own name. **Prefix** and **Suffix** go around every
   name.
4. Choose **Add Labels**.

Each wire starts at the pin and runs straight away from the body, so labels on grid pins are on
the grid when **Wire length** is a whole number of grid steps. It is 2.54 mm unless you change it.
Length 0 puts a local or global label on the pin itself, without a wire.

**Names from a list** fills in names you paste, one per line. A line that starts with a pin number,
such as `12 SDA` or `12,SDA`, names that pin; if that pin is left alone, so is its line. Other lines
name the free pins in order. A list that names one pin twice is refused.

## Pins that are left alone

| Shown as | Meaning |
| --- | --- |
| Connected | A wire, label or power symbol already connects the pin |
| No connect | The pin is marked no-connect, or its type says so |
| No name | The pin has no name and none was given |
| No pin direction | The symbol's drawing does not show which way is away from the body |
| Something is in the way | Another pin, wire or label lies where the new wire or label would go |

A new wire may cross another wire, since a crossing does not connect. Text and symbol bodies are
not checked.

## Names that join nets

Labels with the same name connect. The form lists names that are on several of the new labels, and
names the labels would share with a net that exists already. That is often what you want, as for
several GND pins. Change the name if it is not.

A sheet can have one hierarchical label of each name. With the **Hierarchical** style, the first pin
of a name gets the hierarchical label and the others get a local label, which joins it. The same
applies when the sheet already has a hierarchical label of that name.

## Through MCP

`schematic.label_pins` is the same command.

| Parameter | Meaning |
| --- | --- |
| `symbol` | The placed symbol. |
| `style` | `local`, `global` or `hierarchical`. |
| `pins` | Pins to label, as `[{"pin": "12", "name": "SDA"}]`. Without `name`, the pin's own name is used. Omit the list to label every pin of the symbol. |
| `prefix`, `suffix` | Text around every name. |
| `length_nm` | Wire length from 0 to 50800000. Default 2540000. |
| `dry_run` | Report the result without editing. |
| `sheet` | Sheet UUID; required when the project has several sheets. |
| `expected_revision` | The revision the request was made for. |

The reply's `pin_labels` has `labels` with each pin's `name`, `style`, `at` and `rotation`, and once applied
the new `label` and `wire` IDs; `skipped` with a `reason` (`connected`, `no_connect`, `unnamed`,
`no_direction` or `blocked`); `repeated` with the pins that share a name; and `existing` with
the names already in use. An unknown pin, a pin listed twice, a given name a label cannot have, or more
labels than the sheet has room for refuses the whole request.

A symbol of a multi-unit part labels the pins of the placed unit only.
