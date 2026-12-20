# Find and replace text

Find and Replace changes text in net labels, hierarchical labels, text notes,
part values and component fields, on one sheet or on all of them. Use it to
rename a signal family such as `SPI1_` to `FLASH_` without opening every label.

Choose **Find and Replace…** in the Modify menu of the schematic ribbon, or press
**Ctrl+Alt+F** (Cmd+Option+F on macOS) in the desktop app. A browser keeps Ctrl+Alt
with a letter for AltGr text, so use the ribbon there.

1. Enter the text to find and the text to put in its place. An empty
   replacement removes the found text.
2. Choose what to search and where: the selected items, the current sheet or
   every sheet.
3. Review the list. Each row shows the sheet, the object, the old text and the
   new text. Clear a row's checkbox to leave that text as it is.
4. Choose **Replace**. All ticked rows change in one undo step.

**Match case** is on at first. **Whole text only** finds texts that equal the
searched text from end to end.

## What is searched

- **Net labels**: local, global and bus labels.
- **Hierarchical labels**: a hierarchical label is also the pin of its sheet
  symbol, so both get the new name. A search of the current sheet includes the
  pins of its sheet symbols. An imported sheet can repeat such a label as a net
  label; the repeated labels are listed and change with it.
- **Notes**: free text on the sheet. Line breaks are kept; a search matches
  within one line.
- **Values and fields**: the value of a part and its component fields. A power
  symbol's value is its net name. A part with several units is listed once.

References are not searched; use [annotation](annotation.md). Text variables
such as `${SHEETNAME}` are searched as they are written, not as they are shown.

## Nets that join or split

A new name can connect two nets, or take one apart when only some of its labels
change. The form names those nets before anything is replaced. Only the ticked
rows count, and nets are compared over the whole project.

A text that cannot take its new content is marked with the reason, for example
a net name that would be empty or two hierarchical labels of one sheet that
would get the same name. Clear its checkbox, or change the replacement.

## Command

`schematic.replace_text` does the same over MCP.

| Parameter | Meaning |
| --- | --- |
| `find`, `replace` | One line each, at most 200 characters. `replace` may be empty. |
| `kinds` | Any of `net_labels`, `hierarchical_labels`, `notes` and `fields`. Omit to search all. |
| `match_case` | Default `true`. |
| `whole` | Match only texts that equal `find`. Default `false`. |
| `sheet` | Search only this sheet and the pins of its sheet symbols. Omit to search every sheet. |
| `items` | Change only these texts: `{id, field}` for one field of a part, `{id}` for anything else. A part without `field` stands for all its fields. |
| `dry_run` | List the changes without editing. |
| `expected_revision` | The revision the request was made for. |

`text_replacement` in the reply holds:

- `changes`: each with `id`, `kind`, `sheet`, `sheet_name`, `old` and `new`. Part
  fields add `field`, `field_name` and `reference`. A dry run adds `refusal` to
  a text that cannot change. `follows` is on a net label that changes with the
  hierarchical label it names.
- `joined`: `{count, nets}` with the nets that become one. Each entry of `nets` has
  its new `net` name, the number of old names in `count` and those names in `from`.
- `split`: `{count, nets}` with the nets that come apart. Each entry of `nets` has
  its old `net` name, the number of new names in `count` and those names in `into`.

`nets` lists at most 256 nets with 32 names each; each `count` is the full
number. One text that cannot change refuses the whole edit. One step changes at
most 4096 texts.
