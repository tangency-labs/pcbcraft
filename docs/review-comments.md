# Review comments

A review comment is a note pinned to an object or a spot on a sheet or the board, with
replies and an open or resolved state.

## In the editor

**View → Panels → Comments** opens the Comments panel on sheets and in PCB Layout. It has its
own place below Properties and the Net Inspector, so all three can be open together. Like the
other side panels it can dock left or right, or float, and you can drag its edge to resize it.

- The list shows open, resolved or all comments. Click one to center its object and read the
  thread. A comment on another sheet or on the board opens that document.
- **Add comment…** attaches to the selected part, pin, pad, track, via or zone. With nothing
  selected, click a spot on the canvas. While a net is highlighted, the comment is on that net and
  marked at the spot. This needs a net that the project stores something about, such as a net
  class or a pair; on any other net the comment is on the spot. The card shows what the comment
  will be on.
- In a thread you can reply, resolve, reopen and delete. Each is one undo step.
- A speech bubble marks each comment in the list on the canvas. Resolved ones are outlines.
  Click a bubble to open its thread. Comments on the same point share one bubble with their number, and
  clicking it lists them. **Show on canvas** hides the bubbles.
- A comment whose object was deleted stays in the list, as `Deleted footprint` for example.

The name you enter is kept in this computer's preferences for the next comment.

## Commands

The commands work in headless and live MCP sessions. Each edit takes `expected_revision`
and is one undo step.

| Command | What it does |
| --- | --- |
| `comment.add` | Pin a comment and return its ID in `comment` |
| `comment.reply` | Add a reply to `comment` |
| `comment.set_resolved` | Set `resolved` to true, or to false to reopen |
| `comment.delete` | Delete a comment with its replies |
| `comment.list` | List comments, oldest first, all or by `resolved`. Comments written in the same second follow in ID order. Also runs in read-only sessions |

```json
{"command": "comment.add", "params": {
  "expected_revision": 42,
  "board": "<board uuid>",
  "object": {"footprint": "footprint-3"},
  "text": "Move this closer to U1.",
  "author": "Ada"}}
```

`board` or `sheet` says where the comment is; giving both is refused. Both can be left out when the project has one
sheet and the comment is on it. `text` is 1 to 4000 characters and cannot be blank. Line breaks and
tabs are kept; other control characters are refused. `author` is a name of 1 to 100 characters on one
line, without spaces around it, control characters or Unicode line and paragraph separators.
It is not checked against any account.

`object` names one object:

| On a sheet | On the board |
| --- | --- |
| `{"symbol": "symbol-4"}` | `{"footprint": "footprint-3"}` |
| `{"pin": {"symbol": "symbol-4", "terminal": "1"}}` | `{"pad": {"footprint": "footprint-3", "pad": "1"}}` |
| `{"net": "<uuid>"}` | `{"net": "<uuid>"}` |
| | `{"track": "<uuid>"}`, or `arc`, `via` or `zone` |

Leave `object` out to comment on a spot. A spot or a net needs `at`, a point in sheet or
board coordinates. A net must have a pin, label or sheet
pin on the named sheet, or a pad or a via assignment on the named board. A net is named by its
persistent UUID, the `net_id` that inspection gives. A board-local net without one, such as a
local net of a standalone imported KiCad board (`net_id` is null), cannot take a net comment:
comment on one of its tracks or pads, or on a spot, instead. For other objects `at` is optional.

`comment.list` gives each comment's `text`, `author`, `created`, `resolved` state, `replies`
and `object`, and:

- `place`: the sheet or board. A symbol that moved to another sheet takes its comments along;
- `at`: where the object is now. A track is marked at its middle and a zone at its first
  corner;
- `exists`: false when the object, or its sheet or board, has been deleted, and when a net has left
  that sheet or board. The comment stays, and `place` and `at` then say where it was written.

`project.inspect` gives the number of open and resolved comments in `review_comments`.

## Storage

Each comment is a file of its own, `comments/<comment-uuid>.json`, with its replies. Its
`format` is `pcbcraft-comment/1`. Adding a comment changes no sheet or board file, and
moving an object changes no comment.

From the first saved comment on, `project.json` owns the `comments` folder without listing the
comments. `pcbcraft-project/79` implies ownership. While a net class overrides a plated drill or
slot width limit, the project uses `pcbcraft-project/84`. With matching groups and no board it uses
`pcbcraft-project/85`, with a current or temperature-rise target on a net or class
`pcbcraft-project/86`, and with a panel recipe `pcbcraft-project/87`. While a net class sets a
maximum via count it uses `pcbcraft-project/88`. Clearing the last such record selects the format
that the remaining data needs: `/87` while a panel recipe remains, `/86` while a current or
temperature-rise target remains, `/85` while the matching groups remain, `/84` while a class drill
or slot limit remains, and otherwise, for
a project that owns comments, `pcbcraft-project/79`, `/80` with decoupling data, `/81` with
voltage rating rules, `/82` with ERC waivers, or `/83` with custom placement columns.

Two branches that each add a comment therefore change `project.json` in the same way
and add two different files, so Git merges them. Two branches that reply to the same comment
can still conflict in that comment's file. Deleting the last comment keeps ownership, so a
comment that another branch adds is still there after a merge.

A project that needs a newer format, `pcbcraft-project/80` through `/88`, has `"comments": true` in
`project.json` from its first saved comment on, also after the last one is deleted. The field is
omitted while the project does not own the `comments` folder; `false` is refused, and so is the
field in `/79` and earlier formats.

When one branch adds the first comment and another makes the project need the newer format, Git
reports a conflict in `project.json`. Keep the newer format and add `"comments": true`. Without it
the comment files stay in the folder, but PCBCraft does not read them.

Builds that do not know the format refuse the project instead of dropping the comments. A
project folder is reported as a newer project. A packed `.pc` export is refused with an
unexpected project path, the first `comments/` entry, because those builds check paths before
they read the project format.
In a project that never had comments, a `comments` folder belongs to you: its files are left alone,
and the first comment is not saved while a file there has a comment's name.

A project holds at most 1000 comments, 100 replies each and 4 MiB together. The 4 MiB are measured on
the comments as PCBCraft writes them, with resolved ones counted as if they were open, not on the
files as they are on disk. Comments also count towards the size limits of the whole project, and an edit that
would put the project over those is refused. The limits also apply to
comments that Git brought together: two branches can merge without a conflict and still have too many
in total, and the project then does not open. Remove comment files in Git until it is within both limits.

Comments are never part of fabrication, assembly, netlist or PDF output. Copying or pasting
objects does not copy their comments.
