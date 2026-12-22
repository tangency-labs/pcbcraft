# Voltage ratings

The electrical rules check can compare the voltage rating of parts with the
[working voltages](../formats/electrical-intent.md) declared on their nets. It
compares entered values and does not simulate the circuit.

## Capacitor polarity

A 25 V electrolytic or tantalum capacitor on a 12 V rail can be within its
rating and still be backwards. Declare the working voltages of the nets as
**DC** against Earth or a common reference net. Run **Analyze → ERC**. If + is
on GND (0 V) and − on VCC (12 V), use **Show** to locate the reversed part,
swap its connections and run again. Equal potentials are not reversed.
Negative rails retain their sign: −12 V is lower than −2 V. The displayed
voltages use the first shared reference, which can itself be floating.

The bundled `basic-components/capacitor-polarized` revision 1 defines + on
terminal 1 and − on 2. For a custom two-terminal symbol open **Capacitor
polarity** in the generic part draft, choose the terminal pair by ID, review
the draft and publish it. **Undo** reverses the draft choice in one step.
Choose **Polarized, roles unknown** if necessary. See the
[part record](../libraries/part-schema.md#capacitor-polarity) for automation.
Without either declaration ERC skips the part; names and package markings
do not establish polarity.

Polarity needs no rating or category rule. Missing roles, disconnected pins,
unclear or circular declarations, peak AC in place of a DC step, and rails
without a common reference are reported as **not checked**, not as passes.
The check does not simulate ripple or transients. A polarity waiver does not
waive overvoltage, or vice versa.

## Rating rules

A project has one rule per part category. The rule names the category field that
holds the voltage rating and the percentage of the rating that may be used: 50
for 50 % derating, 100 for the full rating. Categories without a rule are not
compared.

Choose **Analyze → ERC**, then **Voltage ratings…**. Each category of the project
that has a voltage field is listed with a **Rating field** and **Use up to (%)**.
**Not compared** leaves the category out. **OK** stores all choices as one undo
step and runs the check again.

`schematic.inspect_rating_rules` returns the `rules` and the `categories` used in
the project that have a voltage field, with each field's ID and name and the
number of parts. `schematic.set_rating_rules` replaces the whole list as one undo
step:

```json
{
  "expected_revision": 12,
  "rules": [
    {"category": {"library": "my-parts", "id": "capacitor"}, "field": "my-parts:voltage-rating", "percent": 50}
  ]
}
```

A rule applies to every revision of its category. A new or changed rule must name
a category that the project uses and one of its voltage fields. A rule kept as it
was stays valid after its last part is deleted. `dry_run: true` checks the list
without changing the project.

## What is compared

Run the check with `schematic.run_erc` or **Electrical rules check** in the
schematic. For each part in a category with a rule it takes:

- **The rating.** With a manufacturer part chosen, that part's specification;
  otherwise the fixed value of the reusable part. A
  [requirement](../automation/part-commands.md) on the part is not a rating. The
  sign of a rating is ignored.
- **The applied voltage.** The highest declared voltage between any two of its
  connected pins. A net uses its own declaration, or the one its net classes
  agree on. Two voltages are compared through the first reference net they share,
  or through Earth. A peak AC voltage counts in both directions.

A part over the usable percentage is a warning; over the full rating it is an
error. Each finding gives the rating, the limit, the applied voltage, the margin
and the two nets, as exact decimal volts; a derated limit keeps every digit.

## Parts that are not checked

A part is listed as not checked, and never counted as within its limit, when:

| `reason` | Meaning |
| --- | --- |
| `field_missing` | Its category revision has no voltage field of that name. |
| `rating_missing` | No rating is recorded. |
| `rating_only_required` | The project requires a rating, but no chosen part states one. |
| `unconnected` | Fewer than two of its pins are connected. |
| `voltage_unknown` | No voltage is declared between two of its nets. |
| `declaration_unclear` | A declaration [needs review](../formats/electrical-intent.md#requirement-status), leads back to itself, or comes from classes that disagree. |
| `out_of_range` | A voltage is too large to compare exactly. |

A part with one voltage over its limit is a finding even if other voltages are
unknown. It is then also listed as not checked, with the first pair of nets it
could not compare. A [waiver](erc-waivers.md) of the finding accepts only the
compared voltage, so the part stays listed as not checked.

The check does not cover the supply input ranges of device terminals, or
substitute parts in assembly variants.
