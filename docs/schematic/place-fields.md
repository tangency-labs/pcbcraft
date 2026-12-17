# Place symbol fields

A symbol's reference and value sit at an automatic spot beside its body. In a
dense row that text can land on the next part, a wire or a label.
`schematic.place_fields` moves such text to a clear spot around its own symbol
in one undo step. It is available over MCP; the editor has no button for it yet.

| Parameter | Meaning |
| --- | --- |
| `symbols` | Symbol IDs on the sheet. Omit to check every symbol on it. |
| `include_moved` | Also move text that already has a saved position. Default `false`. |
| `dry_run` | Report the result without editing. |
| `sheet` | Sheet UUID; required when the project has several sheets. |
| `expected_revision` | The revision the request was made for. |

Only the reference and value move. Text that covers nothing stays where it is.
Other text is tried above, below and beside the symbol's body, nearest first,
and the first clear spot is used. The reference tries above first and the value
below; on an upright part both try the right side first. The size and rotation
of the text do not change.

A spot is clear when the text covers no symbol body, pin, pin number or name,
wire, bus, bus entry, sheet symbol, net or hierarchical label, note, drawn
line, rectangle edge or other field. Drawn lines count with their width, and
the gaps of dashed and dotted lines are clear. Text inside a drawn rectangle is
clear.

The position is saved as the field's `offset` in `field_layout`, as when the
text is dragged, so a moved field no longer follows automatic placement.
Symbols are handled in ID order and each text sees the ones already moved, so
the same sheet always gives the same result.

## Reply

`field_placement` holds:

- `checked_count`: visible reference and value texts looked at.
- `moved` and `moved_count`: each with `symbol`, `field`, the text anchor before
  (`at`) and after (`to`), and what it covered.
- `blocked` and `blocked_count`: text that covers something but has no clear
  spot. It stays where it is.
- `kept_count`: text that covers something but was left alone because it has a
  saved position.

`covers` names at most four objects by `kind`, `id` and, for text of a symbol,
`field`; `covers_count` is the total. Each list holds at most 256 entries, and
the counts cover all of them.

## Limits

- Text width is estimated at 0.6 of its height per character, so drawn text can
  be slightly wider or narrower than the box that is checked.
- Optional fields, such as a manufacturer, are avoided but not moved.
- The edge of the drawing frame and its title block are not checked.
