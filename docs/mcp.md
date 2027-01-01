# AI assistants and MCP

PCBCraft offers an in-app Assistant and a live MCP connection on desktop.
The CLI can also run a separate headless session. Project edits use the
same engine commands and undo history within each session.

With `library.where_used`, omit `project_paths` to query only the open project.
Headless or opted-in external live MCP can supply `project_paths`, an explicit
list of up to eight absolute paths to saved native projects on the host. On
Windows, direct UNC (network share) paths are refused before any filesystem
access. Resolving a drive-letter path may itself contact a network share. If
its parent resolves to UNC, the project is reported unreadable without opening
it; if resolution fails, the report gives the resolution error. Use a local
disk for saved-project searches. The in-app Assistant cannot use that
filesystem mode. See
[the saved-project result and limits](libraries/native-library-sources.md#search-saved-projects).

`pcb.preview_board_setup` returns the [setup change review](pcb/board-materials.md#review-a-setup-edit)
with affected object IDs, consent/refusal and a session-local token, even with
`inspect: false`. `pcb.set_board_setup` optionally consumes that token;
`pcb.cancel_board_setup_preview` revokes it without an authored edit.
`pcb.inspect_layer_groups` returns derived outer/inner/plane/signal and user groups
with layer IDs and names, including with `inspect: false`. It is read-only and also
runs in a `--read-only` session. User
memberships are edited in the complete setup candidate, not a separate mutation.
Omitting `stackup.layer_groups` in a setup request preserves existing named groups
(pruning memberships only for removed copper); pass an explicit `[]` to clear them.
Mixed copper belongs to plane and signal. Preview reports
members of removed copper by proposed group UUID, even for newly added groups.
See [layer groups](pcb/board-materials.md#layer-groups).

`pcb.export_stackup_ipc2581` returns revision C stack-only XML and named unmapped
fields. It requires a caller-supplied UTC `timestamp` and does not write a file.
`pcb.preview_stackup_ipc2581` takes revision B/C `xml` and `expected_revision`, with
optional `board`, `stackup` selector and populated-board consent. Its result
includes the normalized `setup`, `warnings`, transient `reported_properties` and
`board_setup_preview`, also with `inspect: false`. Apply that exact candidate with
`pcb.set_board_setup` and its token; Cancel uses the ordinary setup-preview command.
Unqualified external Dk/Df/Tg values are reported, not stored. Both commands are
reads and also run in a `--read-only` session; that session still refuses the
`pcb.set_board_setup` adoption. See the
[exchange contract and qualification limits](stackup-ipc2581.md).

The built-in Assistant instructions and the server instructions sent to external
MCP clients ask agents working in a live editor to keep the area they are editing
visible, unless the user requests otherwise. Agents are asked to inspect the
views before starting, frame planned work with `view.center` and `view.zoom`,
and reframe after meaningful batches as needed. `view.fit` provides a
whole-document overview. Requests to keep the camera fixed take precedence,
and unrelated panes should be left alone. This is guidance for the agent;
the editor does not automatically move the camera when an agent edits.

When discovering commands, browse the catalog with `list_commands`
(`{"detail": false}`), which stays within 40,000 characters by listing the most
used commands with their opening summary sentences, less common ones by title,
and folding the rest into lines such as `"12 more pcb commands: use search"`
that a `filter` search reaches, and use `describe_commands` (`{"commands": [...]}`) when
inspecting multiple commands so their full descriptors are fetched in one round
trip (up to 64 IDs per call; keep batches small — around 8–10 commands, or fewer
for large schemas — in clients that cap tool output, such as the built-in API
Assistant's 20,000-character limit); keep `describe_command` for single-ID
lookups.

For all summaries, collect entries with both `id` and `summary`. While
`structuredContent.next_cursor` is present, pass it back as
`{"detail":false,"cursor":"..."}`. Each page stays within the same text
budget. Continuations expand title-only previews before folded commands.
On `catalog_changed` (revision, scope or eligible command order changed),
omit both `cursor` and `if_none_match` to restart from the first page.
Otherwise, a matching revision can give `unchanged` instead of commands.
A malformed cursor gives `invalid_params`.

A client that already holds the catalog passes its `catalog_revision` to
`list_commands` as `if_none_match`; while the catalog is unchanged the reply
is only `{"unchanged": true, "catalog_revision": "..."}` (with `scope` in a
headless session) instead of every command again; a call with a non-empty
`filter` always returns its search hits. With a live editor the MCP
bridge also caches the catalog by revision, so repeated discovery calls reuse
it until the editor's revision, the session scope or the connection changes; see
[the command API](automation/command-api.md).
`describe_commands` reads the catalog once, preserves the requested order, keeps
the same `"allowed": false` annotations and API/scope metadata, and reports
unknown, headless-only or live-only IDs per entry (`{"id", "error"}`) without
failing unrelated valid IDs.

## Design skills

PCBcraft bundles the same design guidance for the built-in Assistant and
external agents. The server advertises the relevant skill calls at initialization and in the tool descriptions. Clients that start with `list_commands` can pass an entry from `structuredContent.skill_reference` directly to the `skill_reference` tool. The same arguments appear in the second text part for text-only clients. Call `skill_reference` with `{}` to discover the available
skills. Request one by name, for example
`{"skill":"pcbcraft-schematic"}`. Clients with MCP resource support can also
read the corresponding Markdown directly.

| Skill | MCP resource | When to use it |
| --- | --- | --- |
| [pcbcraft-schematic](../skills/pcbcraft-schematic/SKILL.md) | `pcbcraft://skills/pcbcraft-schematic` | Organize a hierarchy, draw connected sheets and check the result on paper and electrically. |

Both interfaces read text embedded at build time and work without an open
project. They accept no file paths. The server instructions direct agents to
the relevant skill, but clients choose whether to follow it. Reading a skill
runs no design commands and grants no editing permissions.

For a new design, the MCP resource `pcbcraft://guides/schematic-to-pcb` is a short
Markdown guide from parts to a checked board: placing parts, wiring, footprint
assignment, board setup, the board update, placement, routing and checks. Each step
names its usual commands, and the guide ends with the `describe_commands` calls that
fetch their parameters: as few calls as keep each reply within the 40,000-character
list budget. The server instructions and the built-in Assistant instructions point
agents to it. Its command IDs come from the engine catalog, and a test fails if one
of them is renamed or removed.

## Project compatibility

Projects from the previous split layout can be copied into the current format
with `pcbcraft-cli convert SOURCE DESTINATION` before starting MCP. A `.pc`
destination creates a ZIP; other destinations create a new working folder. See
[conversion support and limits](formats/native-project-storage.md#convert-a-previous-split-project).

## Assistant in the desktop editor

Open **Assistant** from the chat icon next to Preferences or press
**Ctrl+Shift+A** (**Cmd+Shift+A** on Mac). Drag the title to switch sides,
drag the inside edge to resize, or use **Pop out Assistant** to move the chat
into its own window. **Dock Assistant** returns it to the workspace. The minimized strip shows
when the agent is working or waiting for your approval.
While a task runs, the status counts its time in the panel and on the minimized strip, also while
it waits for your approval. When the
task completes, is stopped or fails, the conversation keeps how long it ran.
Minimize folds the panel into the bottom-right strip. Close hides the panel
and keeps the conversation available when you reopen it.

Right-click the draft to cut or copy selected text, or paste at the cursor.
Right-click a message or reply to copy its full text, including Markdown formatting.
Each message and reply shows the local time it was sent or began and has a **Copy** button,
which Tab reaches and Enter or Space presses. **Copy** takes the same full text as the
right-click action, without times, status labels or controls. Drag across text to copy only
that part.

[![The native Assistant panel with the agent chooser and Connect button.](book/images/assistant.png)](book/images/assistant.png)

The Assistant talks to a coding agent you already have, over the
[Agent Client Protocol](https://agentclientprotocol.com) (ACP), as SolidCraft's agent chat does.
PCBCraft finds installed agents by itself: Claude Code (through
`npm install -g @agentclientprotocol/claude-agent-acp`), Codex
(`npm install -g @agentclientprotocol/codex-acp`), Gemini CLI, OpenCode, GitHub Copilot CLI,
Grok and Antigravity. Agents that aren't installed are listed with their install command. Pick an
agent in the dropdown and choose **Connect**; if it needs a sign-in, its own sign-in methods
appear. The agent's own options, such as its model, reasoning effort and mode, appear under the
dropdown when it lists them, and the chosen model is remembered for that agent.

The agent works on the open project through its own live MCP connection, which PCBCraft starts
for the chat and revokes when it disconnects. It runs the same commands as the menus and any MCP
client (see [Live MCP](#live-mcp-in-the-desktop-editor)), so every edit shows at once and is one
**Undo** step. Expand a group of completed actions to inspect each tool call and edit. Failed calls
show a short reason when the agent supplies one. The agent’s shell and file tools are turned off where
the agent allows it. `pcbcraft-cli` must be beside the PCBCraft program (as in `target/debug`)
for the agent to reach the project. The agent starts it as
`pcbcraft-cli mcp --connect PORT --token-file FILE --wait 300`: the endpoint's credential stays in a
file only you can read, in its own temporary folder apart from the agent's, so it is never in the
agent's session, command line or environment, and the file goes when the chat disconnects.

The permission mode decides what the agent may do without asking. **Auto-allow project edits**
(the default, as in SolidCraft) runs project and view commands at once, while saving, starting
a new project, closing windows and deleting arrangements wait for **Allow**, **Always allow** or **Deny** in the chat.
A call nobody answers within four minutes is declined, and the agent is told it didn't run.
**Ask every time** asks before any command; **Allow everything** asks before none. Reading the
project always runs. Questions the agent asks about its own tools appear in the chat too.
**Stop** (or **Esc** in the chat) ends the answer and denies anything waiting. Tool calls run
only while a message is being answered: after **Stop** or a new chat (switching projects starts
one), a call still on its way is refused. The agent's own questions about using PCBCraft's tools are
answered for it, since the permission mode still applies to each command, but only for this
chat's server, which gets a random name per connection. Turn off **Approve agents' requests to
use PCBCraft's tools automatically** in Preferences → AI to confirm those questions too.

Open **Preferences → AI** from Home or the gear in the app bar to set the permission mode for all
agents or one, choose the default agent, **Test** that an agent starts and answers, forget its
**Always allow** answers, **Refresh** the installed agents, and set where and when the Assistant
opens. **Add agent…** adds another ACP agent by its command line, which runs without a shell, or
a model endpoint: OpenAI-compatible (Ollama, LM Studio, OpenAI, OpenRouter and other presets) or
Anthropic-compatible, with its base URL, model, optional key, request timeout and reasoning
effort. For an endpoint PCBCraft runs the conversation itself and gives the model the same project
tools through the same permission gate. Its key is kept in the system keychain (Keychain on macOS,
Credential Manager on Windows, the Secret Service on Linux), never in PCBCraft's settings, and is
only sent over HTTPS or to this computer, and only to the address it was entered for: changing an
endpoint's address asks for its key again. **Test** lists an endpoint's models and checks that its
model answers.

## Live MCP in the desktop editor

Build the desktop and CLI binaries with `cargo build --locked -p pcbcraft -p pcbcraft-cli`.
Open a project in the desktop app and choose **Help (?) → Connect AI assistants…
→ Enable local connection**. In a narrow window, use the same row on **Home**. Copy the configuration into your MCP client. If `pcbcraft-cli`
isn't on your PATH, set its command to the full path of the binary in
`target/debug`. Close the setup dialog before editing. The copied configuration
grants access to this window until you disable the connection or close the app.
Give it only to a trusted local client: it can also request read-only where-used
against explicit saved native project paths.

The editor answers most requests within two seconds. Work it runs on a background
worker while the window keeps responding gets up to ten minutes: `pcb.check_design`,
prepared copper edits, `pcb.apply_footprint_revision`, `pcb.apply_footprint_revisions`,
`schematic.complete_packages` and saved-project `library.where_used`.
The copied configuration passes `--wait 630`, so the client outlasts that wait. If such a job
has not started applying its result when the wait ends, the reply is `cancelled` with the wait
in `details.wait_s`, and nothing changed. A job that was already applying its result when the
wait ended is allowed to finish, so a later `no_reply` from the client does not mean nothing
changed: inspect the project before retrying. Any other request that runs out of time closes
without a reply, which the client reports as `no_reply`, because it may already have run.
When you start the bridge yourself, with `--connect` or `--connection-file`, pass
`--wait 630` too: with a shorter wait, a long design check can end in `no_reply` before the
editor answers.

If a successful live edit would exceed the 16 MiB reply limit because of the
project inspection, the editor returns the revision and command results
(including created IDs) with `inspection_omitted: true`. **Do not repeat the
edit.** Use `pcb.inspect_region` or `schematic.inspect_sheet` to check the
affected area. Pass `inspect: false` up front to skip building the inspection.

If the remaining reply is still too large, the editor drops warnings first
(`warnings_omitted: true`). If the command report alone cannot fit, it returns
the revision with `inspection_omitted: true` and `report_omitted: true`.
Commands that check the limit before applying an edit can still refuse it
with `cap_exceeded`.

The editor also answers while its window is minimized, hidden or fully covered, when it
paints nothing. `ui.*` commands need a painted window, so they are refused at once as
`unavailable` with `details.blocker` set to `window_not_visible`; show the window and retry.

Large Board Setup Preview and Apply requests work with an updated native editor and
CLI. The CLI switches automatically when the complete request does not fit the
legacy 64 KiB first frame. For these requests, pass `inspect: false` and inspect
separately after Apply. The editor authenticates the small first frame before
accepting a body of at most 16 MiB, with one large Setup request in progress per
app. Preview and Apply still use their ordinary revision and review-token
checks, and Apply is one Undo step. Older editors refuse this transfer; use an
updated editor or a headless session. The CLI never retries an edit after a lost
reply.

Every other live request, token included, must fit that 64 KiB (65,536-byte) first
frame. A larger request is refused before it reaches the editor with
`connection_failed`, and the message gives the request's size and the limit in bytes.
Split the work into smaller requests, for example one `schematic.paste` per part.

### Start a local connection from the command line

For a script that needs the desktop editor, reserve a new connection file path
in a private local directory. With `MCP_CONNECTION` set to that path, launch the
editor.

```sh
pcbcraft --live-mcp-connection-file "$MCP_CONNECTION" path/to/project.pc
```

Once the file appears, start the CLI bridge in a separate process with its
standard input and output connected to your MCP client.

```sh
pcbcraft-cli mcp --connection-file "$MCP_CONNECTION"
```

The editor waits for the requested project to open before publishing the file.
Omit the project path to connect to the Home window.
If opening the project or creating the private file fails, the connection stays
off. PCBcraft never replaces an existing connection file.

The file contains the ephemeral loopback port and a credential that allows local
clients to inspect and edit the project and control editor windows. The flag
applies only to the current launch. **Help (?) → Connect AI assistants… →
Disable connection** revokes the credential and removes the file. Closing the
editor normally does the same. If a crash leaves a stale file, remove it before
reusing the path.

The bridge follows the file and outlives the editor. While the file is gone, every
tool answers `unavailable`; the bridge never starts, closes or raises a window.
When a new launch publishes the same path, the bridge reads the new port and
credential. Until `inspect_project` or `inspect_editor` succeeds, it refuses
everything but reads with `stale_revision`, because the new session may hold a
different project or revision. This refusal carries `details.session_changed`
set to `true` and no `current_revision`: a revision of the earlier session means
nothing in the new one. A preview that replaces a pending review
(`pcb.preview_board_setup`, `pcb.preview_stackup_ipc2581`, `pcb.preview_update`,
`annotate.preview`, `library.preview_adoption`) waits for the inspection like an edit, so a request
made for the earlier session cannot displace a proposal under review in the new one. A read of the
`pcbcraft://project` resource is a project inspection too. Send the inspection on its own and build the next edit from its
answer; an edit placed after it in the same batch runs without that check. An
edit or save cut off by the restart ends in
`no_reply` or `connection_failed` and is never sent again: inspect the project to
see whether it ran. The previous launch's credential stops working when that
editor closes.

### Editing through live MCP

For a quick check, open `crates/app/tests/fixtures/split/two-resistors/project.json`. Use
`inspect_project` to get R1's symbol ID and the current revision. Call `execute`
with `schematic.move_symbol` and pass the ID as `symbol`, coordinates as integer
`x_nm` and `y_nm`, and the inspected revision as `expected_revision`. Move R1 to
`(0, 5_080_000)` and watch the attached wire follow it. Undo and redo in the
editor, then inspect again to confirm the position. The edit stays unsaved
until you save the project. The move command also accepts optional absolute
`rotation` in degrees (0, 90, 180 or 270), applying movement and orientation in
one undo step; omitting it preserves the current orientation. `disconnect: true`
leaves the old wire paths in place while applying the new pose.
`schematic.mirror_symbol` reflects the addressed symbol about its center across
the screen's `horizontal` (left-to-right) or `vertical` (top-to-bottom) axis,
composes with its quarter-turn rotation, keeps attached wires on their terminals,
and is one undoable revision-checked edit. Applying the same axis twice restores
the original pose; inspection publishes `mirrored` on each affected symbol.
Rotating or mirroring in place keeps an attached wire on a net label or power pin
it passed, by keeping its old route to that point. An in-place rotation or mirror
that would lay an attached wire along another net's wire or across another
net's pin is refused unchanged; reroute the wire first.
`schematic.mirror_items` mirrors an `items` selection (the shape `schematic.move_items`
takes) across `axis` as one revision-checked undo step. The pivot is the center of
the box around the selected symbol origins, net-label and hierarchical label anchors, text
note anchors, drawing points, wire vertices, bus points, bus entry ends and sheet pins whose
sheet is not selected, snapped so grid points stay on the grid. Mirroring twice on the same
axis restores the group, with two exceptions, which can also shift the second mirror's
center: a selected sheet pin that landed elsewhere than its reflected position (off its sheet
outline, or snapped to the grid), and a selected wire with an end that is not selected, whose
route changes as only its other end moves. An
empty selection, an unknown ID or an item on another sheet is refused unchanged.
`schematic.rotate_items` turns the same kind of selection a quarter turn
counterclockwise, or clockwise with `clockwise: true` (which `schematic.rotate_symbol` takes
too), as R and Shift+R turn one symbol, about that center snapped to a grid point
(or to a point half a step off the grid on both axes), so grid points stay on the
grid. Both take hierarchical labels, which turn or flip their facing, and sheet pins,
which land back on their sheet outline; both refuse sheet symbols. See
[hierarchical sheets](schematic/hierarchical-sheets.md).
`schematic.move_symbol`, `schematic.rotate_symbol`, `schematic.mirror_symbol`,
`schematic.move_items`, `schematic.rotate_items` and `schematic.mirror_items` add a `net_changes` report of
the nets they split, join or rename and the persistent net IDs they retire or add, at most
64 KiB with total counts and a `truncated` flag. `dry_run: true` returns that report without changing the project.
See [net changes from schematic moves](automation/headless-mcp.md#net-changes-from-schematic-moves).
`schematic.align_symbols` lines `symbols` up on one coordinate (`anchor` or `at_nm`) and
`schematic.distribute_symbols` spaces them along `axis` by `pitch_nm` or `span_nm`, in one
undo step. Targets are on the grid (`grid_nm`, default 1.27 mm; the editor's menu sends
its active schematic grid), except that an off-grid anchor symbol keeps its
exact coordinate: alignment to `first`, `last`, `min` or `max` uses it, and distribution
leaves its `min` or `max` anchor in place. Ground stubs move with their symbols, T-junctions slide
along their rail and other wires stretch. `dry_run: true` reports planned positions,
landings and connectivity changes; a move that joins, splits or renames a net needs
`allow_connectivity_change: true`. See
[align and distribute symbols](schematic/align-distribute.md).

`schematic.replace_text` replaces text in labels, notes and part fields on one sheet or all of
them. `dry_run: true` lists every change and the nets that would join or split. See
[find and replace text](schematic/find-and-replace.md).

`schematic.place_fields` moves reference and value text that covers something to the first
clear spot around its symbol, for the given `symbols` or the whole sheet, and lists text it
cannot clear. `dry_run: true` previews it. See [place symbol fields](schematic/place-fields.md).

`schematic.label_pins` adds a short wire and a local, global or hierarchical label to the pins of
one symbol, named from the pins or a given list, and lists the pins it leaves alone and names
that join nets. `dry_run: true` previews it. See [label pins](schematic/label-pins.md).

`schematic.swap_units` exchanges two units of one component that its symbol declares equivalent and
lists every pin and pad that changes. `dry_run: true` previews it. See
[swap units](schematic/swap-units.md).

`schematic.route_wire` joins two pins with a new wire routed on the grid around symbol
bodies, labels, other pins and wires, and reports every crossing and whether two named nets
join; `dry_run` previews it. See
[headless MCP](automation/headless-mcp.md) for the reply and refusals.

`schematic.preview_wire_cleanup` and `schematic.clean_up_wires` redraw selected wires
between their endpoints; see [wire cleanup](schematic/wire-cleanup.md). Cleanup never
leaves the selection's weighted cost of crossings, bends and length higher than drawn,
except to move a wire out of a symbol, sheet symbol, label glyph or off a pin. Both replies
carry `wire_cleanup.obstructed`, the selected wires that still pass through or along a
symbol body or over a pin, each with the wire `id`, the `symbol` and its `reference`, and the
`pin` number for a pin. Apply reports the same list as the preview at that revision.

`schematic.set_symbol_fields` applies `reference`, `value`, `rotation`, `x_nm`
and `y_nm` together as one revision-checked undo step, matching the schematic
Properties inspector. Each is optional and an omitted one retains its value, so
`{symbol, value, expected_revision}` changes only the value. A request that names
none of `reference`, `value`, `designator_locked`, `metadata`, `field_layout`,
`rotation`, `x_nm` or `y_nm` is refused with `invalid_params`. Coordinates
are integer nanometres; GUI unit suffixes are converted before the same command
validation runs. Position changes retain attached wires and use the ordinary
exact-contact rules, with optional `auto_heal`. A failed field or contact check
leaves the whole project and history unchanged. Optional `metadata` replaces the
component's standard/custom fields and attributes. Its `fields` map uses stable IDs as
keys, not names: `datasheet`, `description`, `manufacturer`, `manufacturer_part_number`,
or a non-nil lowercase UUID that the client generates for a new custom field. Optional `field_layout`
replaces only the addressed unit's text appearance. Omission preserves either
map. Inspection publishes component metadata and each symbol's field layout;
positions remain symbol-local nanometres. With the `inspect_project` option
`effective_fields: true`, each symbol also reports `effective_fields`: every
drawn field (hidden or empty text is left out) with its `text`, sheet anchor
`x_nm`/`y_nm`, `rotation`, justification `align` (`start`, `middle`, `end`) and
`vertical_align` (`top`, `center`, `bottom`) before that rotation, `height_nm`,
and `automatic` when the field uses the default placement. The editor draws with
the same rule: reference above and value below a horizontal body, both to the
right of a quarter-turned one. Optional `designator_locked` sets the
lock for the entire part instance; omitting it retains the current lock.
`dry_run: true` previews the full changed native documents without applying the
edit or adding an undo step. See [designator locks and previews](quickstart.md#designator-locks)
for the response, revision requirements, and limits.

`schematic.place_net_label` and
`schematic.set_net_label` accept optional `text` with the same appearance schema;
omission preserves a marker's existing appearance. They also accept an optional
global label [`shape`](schematic/net-labels.md#global-label-shapes), or null to clear it. The strict schemas appear in the shared
command catalog, and dangling field layouts or invalid values reject the entire
transaction.

For a project with several sheets, pass its inspected sheet UUID as `sheet` to
schematic commands and footprint placement. Omission remains compatible with
single-sheet projects; ambiguous and unknown targets are refused. `sheet.create`,
`sheet.rename` and `sheet.delete` use the same project-wide undo history as edits.
`sheet.set_page` sets a sheet's `paper` (`a4` to `a0`) and `orientation`
(`landscape` or `portrait`), keeping the paper's top-left corner unless `at` moves
it; each inspected sheet reports its `page`. Sheet coordinates have no top-left
origin: `page.at_nm` is the paper's top-left corner. When `schematic.place_symbol`,
`schematic.place_part`, `schematic.place_unit` or `schematic.place_resistor` puts a
symbol's centre outside the paper (with `units`, only the anchor `x_nm`/`y_nm` is
checked), the placement is kept and the reply carries `off_sheet` with that point and
the paper's `top_left_nm` and `bottom_right_nm`.
`sheet.set_template` gives a sheet a frame template (`template`
`{library, name, revision}` from `template.list`) or a plain border (`template:
null`); the paper stays put. `template.list` needs no open project.
`comment.add`, `comment.reply`, `comment.set_resolved`, `comment.delete` and
`comment.list` keep [review comments](review-comments.md) pinned to parts, pins,
nets, tracks, zones or spots.
`simulation.set_setup` replaces one sheet’s saved Simulation settings in both
desktop and headless sessions. Pass the sheet UUID, the current
`expected_revision` and a `configuration` object containing `setup`, `probes`
and `playback_speed` as needed. Omitted fields use defaults. For example,
`"configuration": {"playback_speed": 2.0}` stores double-speed playback with
the default analysis and no probes. An empty configuration clears the saved setup.
To change one field while keeping the others, read the sheet's entry from
`project.inspect` at `project.simulation_setups[<sheet UUID>]`, edit the returned
configuration, and send it back with the revision from that inspection. Sheets
with default settings have no entry.

`parameter.set` sets, renames or removes (`value: null`) a project or sheet
parameter, with `scope` `project` or `sheet`; a `rename` keeps the value unless
`value` gives a new one, and refuses `value: null`; `parameter.list` returns a list's own
values and every parameter it offers with its source; `parameter.resolve`
replaces the `@project`, `@sheet` and `@instance` references in a `text` as a
given `sheet` shows it and lists unknown references.
Inspection includes each sheet's own schematic, while the legacy top-level
`schematic` is available only for single-sheet projects.

The live connection runs every project command in `list_commands`, such as
`schematic.delete_wire` or `edit.undo`, in the window's own session, so the
editor and the agent share one undo history and the status bar names each edit
(for example **Delete Wire through MCP**). An edit whose reply carries
`net_names_lost` also shows the editor's
[last-label warning](schematic/net-labels.md#removing-the-last-label) there.
`project.new` waits until the open
project's unsaved changes are saved or discarded in the editor. Headless-only
commands, such as the [KiCad schematic import](schematic/kicad-import.md) and the
[EasyEDA Pro board import](formats/easyeda-pro-reader.md), are not in the live
`list_commands` and fail with `unavailable` there. Commands normally
wait while an inline text edit, dialog or file operation is open. Addressed
`app.library_pin_remap` apply/cancel may resolve its own remap dialog; a new live
preview and other gated document/presentation commands still refuse that dialog.
Inspection remains available; separate `ui.*` automation uses its own input lifecycle.
`file.abandon` can release a stalled open, KiCad or EasyEDA import or template copy without waiting for the file job.
`inspect_editor` reports `text_editing`, `dialog_open` and `file_operation` so
clients can identify the state holding input. Its `dialog` field is null when no
dialog is open, otherwise `{"kind", "title", "window", "dismiss"}`: a stable
snake_case `kind` (such as `rename_project`, `preferences` or `save_as`), the
dialog's `title` when it is fixed, the `window` ID (as in `windows[].id`) that
draws it, and `dismiss`, a named UI target that cancels or closes the dialog
without applying it. `title` is omitted for dialogs whose heading depends on their
state. Every dialog reports `dismiss` except `add_library`, an anchored action menu
that Escape (`ui.key`) or a click outside closes, `kicad_import` or `easyeda_import` while
they load and `project_template` while it makes the copy: UI input or the form's Cancel waits
for the file job, so those reports give `abandon_operation`, the `file.operation.id` to pass
to `file.abandon` instead, and `project_template` reports `dismiss` again once the form is
editable. The target exists only while
the dialog is drawn; the completed and failed KiCad import reports name
`file:import:kicad:close` and also give `close_command`, `file.close_import_report`, which
closes them without UI input when the editor window lacks the focus `ui.click` needs. EasyEDA
import reports name `file:import:easyeda:close` and give `close_command`,
`file.close_easyeda_import_report`. Simple app-owned dialogs, such as Rename Project, About, the paste
options, Rules, Board Rules and Board setup, name their buttons
`dialog:<kind>:<action>` (for example `dialog:rename_project:cancel` and
`dialog:rename_project:ok`) beside the generic `button:<label>` names. Dialogs bound
to a view, sheet, board object or library document report their own scoped Cancel,
such as `sheet_edit:<view>:<command>:<sheet>:cancel`, `routing_size:<view>:width:cancel`
or `pin_remap:<document>:cancel`, so the target is unique while it is drawn. A few
dismiss targets do more than close: `copper_pour`'s cancels the running pour and
removes derived copper until the next explicit pour, as **Remove Pours** does
(outlines, revision and history are unchanged),
`board_color` and `agent` return to the Rules or Preferences dialog they came from,
and `library_pin_table` reports `pin_table:<document>:discard` while its
discard question replaces the footer. The Add agent form keeps its fields and Save
disabled for automated input; only its Cancel accepts it. A command refused while the
editor is held fails with `unavailable`, a message naming the blocker and
`details.blocker`: `dialog` (with `details.dialog`, the same object as
inspection), `file_operation` or `project_action` (a save decision or project
close in progress). A refusal for another reason that comes first, such as an
inline text edit in progress, has its own message and no `details.blocker`, even
while a dialog is open. To recover from a dialog, `ui.click` its `dismiss` target, or
find the dialog's controls with `ui.handles` for `window`, then retry the command. The
refusal for the Add library menu says to press Escape in its window, and the refusal
for a loading import or a template copy names `file.abandon` with its operation ID; the refusal for a finished
import report also names `file.close_import_report`.
Its `file` object gives
the open project's saved `location` (`path` and `format`), the
running `operation` (`id`, `kind` and known `destination`) and the `last`
result (`id`, `operation`, `status` `succeeded`/`failed`/`cancelled`/`abandoned`, `path`,
`error`). Jobs run one at a time; a `last.id` beyond the one a client started
means a later job replaced its result. `location` is null until the project has been
opened from or saved to a location, whatever its name: a renamed project that was
never saved has none, while a saved `Untitled.pc` has one. Use `file.save` when
`location` is present and `file.save_as` when it is null.

`file.archive_folder` takes the absolute `path` for a new compressed `.pc`
outside the active folder. It starts a save job, verifies the archive, and
switches to it. The original folder stays by default. Pass `trash_source: true`
to request system Trash after verification. If the archive is saved and only
the source move fails, `file.last.status` is `failed`, its `error` explains why,
and `file.location` reports the new archive.

For pin remapping, normal live execution/`inspect_editor` exposes the captured
token and report at `library_editors.pin_remap`; apply/cancel uses its string
`document`, `expected_revision` and `token`. The token is runtime correlation,
not an authentication secret. `inspect:false` on this window command returns only
an acknowledgement/project revision, not the capture. Native preview counts the
complete prospective inspection reply against the existing 16 MiB JSON limit
before publishing a new capture/modal; oversize refusal preserves the previous
capture. No report rows are silently truncated. This bounds encoded reply bytes,
not peak heap. All report routes enforce the common 4 MiB report budget. The
[editor guide](libraries/properties-and-library-editors.md#review-pin-renumbering) describes
conservative graph-input and path-text admission, which runs only for a
connectivity lookup on an associated, placed terminal.
A failed form refresh keeps its old token/map owned by the form, so its visible Cancel
or dismissal can retire it. Refresh can adopt a changed project snapshot while the
library revision is still current; if the library revision changed, cancel and reopen
the form at the current library revision. A project-close decision that displaces the form retires
its review even if closing is cancelled. Addressed apply/cancel cannot close another form;
changing typed numbers
withdraws the old capture. Unrelated later editor changes can affect inspection
size, so this is a capture-time check, not permanent transport availability.
Headless `library.preview_pin_remap` is a focused read-only query and preserves
its report even with `inspect:false`; it does not host the live editor documents.
Preparation is synchronous and can outlast a request deadline. After a lost/timed-out
reply, inspect both library revision and capture state before retrying. A successful
unchanged Apply consumes the token without advancing the library revision. If full
inspection is too large, use visible Cancel or send an addressed Cancel with known
routing fields and `inspect:false`. Disconnect does not roll back a captured review
or an applied edit, and cannot guarantee delivery of a returned error.

`library.read_symbol` reads one symbol definition's pins, drawings and default
field placement, either from a loaded library record or from a placed symbol's
definition pinned in the open project. It keeps its reply with `inspect:false`
and changes nothing; see
[reading a symbol definition](libraries/native-library-sources.md#reading-a-symbol-definition).

`library.prepare_category_publication` creates a category or prepares its next
revision, such as one that adds `pcbcraft:tolerance`, from a complete category
record and the destination's documents. It refuses a stale `base_revision` and
any change that would break a part pinning the base revision, keeps its reply
with `inspect:false` and writes nothing; see
[creating and revising a category](libraries/part-schema.md#creating-and-revising-a-category).

`library.prepare_model_import` prepares a 3D model record and its asset
identity from STEP bytes sent as `step_base64` (at most 8 MiB decoded). Its
reply includes an `inspection` of what the reader saw: the solid count, the
file's length units and the bounding box in the model frame. It
keeps its reply with `inspect:false`, never echoes the bytes and writes nothing.
It is headless only; an open editor refuses it as `unavailable` and names the
window command `app.library_import_model`, which imports a file of up to 64 MiB
by path, publishes it to a writable library on a worker thread and reports the
result in `library_editors.notice`. Headless MCP answers that command with
`needs_live_editor`; see
[importing a 3D model](libraries/native-library-sources.md#importing-a-3d-model).

It also lists presentation commands, marked `"scope": "window"`, which run through
the same handlers as the editor's own controls without editing the project, its
revision or undo history. `file.save` and `file.save_as` change the unsaved
state, and a completed save can also adopt project metadata without advancing the
revision: the first Save As of an Untitled project takes the destination's name,
and the session and its undo history adopt that name, the storage layout and sheet
occurrence IDs. Inspect the project again after every successful save, even when
the revision is unchanged. `file.open` replaces the project and `file.close`
unloads it, ending its undo history. The separate
`ui.` input commands described below can invoke authored edits. Call `inspect_editor` for the window,
view and arrangement IDs they take, with each view's workspace, selection, zoom, center and grid.
A pane lists every document it keeps, such as each schematic sheet it has shown; each view's
`displayed_view` is the ID of the one its pane displays now:

| Commands | Matching control |
|---|---|
| `view.focus`, `view.split`, `view.open_beside`, `view.close`, `view.open_window`, `view.detach`, `view.dock` | Project and definition pane headers and **View → Split / Detach / New window**. `view.open_beside` takes optional `beside` and `side` to open source `view` inside a destination pane. `view.open_window` opens a new window laid out like the one holding `view`, with the same panes, split and cameras as independent views, focused on `view`'s pane or on the window's focused pane when `view` is a cached document; a pane header's **Open in new window** opens that pane alone. `view.dock` accepts source `view`, destination `beside` and optional `side` (`top`, `bottom`, `left`, `right`) for an explicit move within or across windows; `scope: "window"` splits the entire destination window. |
| `view.fit`, `view.center`, `view.zoom` | **Fit** works in 3D Render and keeps the current orientation. Centering and percentage zoom apply to 2D canvases. |
| `view.zoom_to_selection` | **View → Zoom to selection**: frames the view's selected schematic or board objects, or in 3D Render the parts the pane outlines (its board's PCB Layout or schematic selection); fails when the view has nothing selected |
| `view.reveal_counterpart` | **Analyze → Reveal highlighted counterpart**, for any schematic or PCB view by ID: pans the view to the counterpart it highlights from another view's selection, inspected pin or pad, or report row. A schematic view may show the first sheet that holds a match, as another view ID that the addressed view's `displayed_view` then names. A cached document's ID addresses the document its pane displays. Zoom, focus, selections and history stay as they were. With no counterpart nothing moves and the command still succeeds; an inspected pin or pad without one puts its state in `message` |
| `view.open_sheet` | A sheet row in the Browser; takes the view ID and sheet UUID |
| `app.set_workspace` | Choose a workspace in an addressed pane, here, beside it or in a native window. Use `render` for the desktop board preview. |
| `app.set_render_board` | **Browse…** in 3D Render. Takes the view ID and a board UUID from the open project. |
| `view.set_render_orientation` | Set the compass to `isometric`, `top`, `bottom`, `front`, `back`, `left` or `right`. Call `view.fit` afterwards to reframe the board. |
| `view.set_render_card` | Collapse or expand the `browser`, `layers`, `visibility_filters` or `models` card in the addressed render pane. |
| `view.set_render_opacity` | Set `percent` from 0 to 100 in a 3D `view` for one `layer` UUID or one geometry `filter`. Layer and filter percentages multiply. Inspect `render.inspection` for the requested net, category percentages and layer overrides. `render.net_emphasis` reports `off`, `pending`, `applied` or `unavailable` independently of preview readiness. |
| `view.set_layer`, `view.set_render_visibility` | Show or hide a board layer by UUID, or set the render pane's substrate, geometry filters and layout copper color option. In 3D Render, `view.set_layer` takes `visible` and refuses drawing-layer activation. |
| `app.board_image` | Enable GPU ray tracing (`render`) or return to the raster preview (`preview` or `cancel`). `inspect_editor` reports the pane's `ray_tracing` status and current `ray_tracing_progress` message. Wait for `ready` before capturing a ray-traced frame. |
| `view.set_workspace` | Project view placement: schematic or PCB layout, here, beside or in a new window |
| `window.set_browser_node` | The disclosure arrow of one Browser row, by window ID. Takes `node`, the row's address, and `open`: `true` expands the row and `false` folds it. `inspect_editor` reports the folding rows each window's Browser shows, top to bottom, as `browser_nodes` entries `{node, open}`. It lists at most 64 rows of a window and counts the rest in `browser_nodes_omitted`. An address is the row's `ui.handles` name after `browser:<view>:`, such as `sheets`, `symbols:<sheet UUID>` or `footprints:<board UUID>`, so the command also reaches a shown row past that limit. The Browser must be open and expanded in a schematic or PCB Layout view and must show the row: an unknown address, a row of the other workspace and a row under a folded parent are refused and nothing changes. This also holds for a minimized or covered window, which draws nothing: a fold takes the rows below it out of `browser_nodes` at once, an expanded row lists the rows below it after the window's next draw, and a change of workspace, document, project content or the Pins or Pads filter leaves no rows until that draw. Keyboard focus, the selection, the project and its history stay as they were |
| `app.library_new`, `app.library_fork_selected`, `app.library_edit_selected`, `app.library_edit`, `app.library_focus`, `app.library_view`, `app.library_open`, `app.library_save`, `app.library_close` | Definition creation/forking, editing the library item of a selected placed part, revision-checked edits, document focus, per-pane authoring ribbon/panels/navigation and open/save/export/close |
| `app.library_pin_remap` | Library **Remap pins…**: preview explicit numbers/current pinned evidence, then apply/cancel the captured review; definition-only, no placed adoption |
| `pcb.choose_test_points` | Mark existing pads and vias as test points for `purpose` (`assembly` or `fabrication`) on one `side`, so that each net has `per_net` of them (default 1). `spacing_nm` and `land_nm` are required; `part_clearance_nm`, `edge_clearance_nm` and `nets` are optional. Existing marks are kept. One undo step; the result has `test_points` with the added points and the nets left short with reasons. `dry_run: true` changes nothing. See [choosing test points](pcb/test-points.md) |
| `pcb.align_footprints` | Align by bounds (`left`, `right`, `top`, `bottom`, `center_x`, `center_y`) or distribute along X or Y (`distribute_x`, `distribute_y`). Omit `pitch_nm` for equal gaps by bounds with the physical outermost footprints and span fixed; supply it for exact origin spacing. See [set-pitch distribution](pcb/set-pitch-distribution.md#set-pitch-distribution) and [fixed reference alignment](pcb/align-to-reference-footprint.md). Track ends follow moving pads in the same undo step; without `pitch_nm` the result lists them in `dragged_tracks` and lists courtyard overlaps with neighbours as warnings in `courtyard_overlaps`. `dry_run: true` returns those reports, also with `pitch_nm`, without changing anything |
| `pcb.arrange_on_circle` | Place 2 to 512 `footprints` at even angles around `center` at `radius_nm`, over the full circle or `step_mdeg` apart from `start_mdeg`, and with `facing` turn them to the center or outward. See [arrange footprints on a circle](pcb/arrange-on-circle.md#through-mcp). One undo step; `dry_run: true` returns the places, dragged tracks and courtyard overlaps without changing anything |
| `pcb.swap_footprints` | Exchange the position, rotation and side of the two `footprints`. Track ends follow moving pads in the same undo step and are listed in `dragged_tracks`; courtyard overlaps with neighbours are warnings in `courtyard_overlaps`. A locked part or a new short is refused. `dry_run: true` returns the reports without changing anything |
| `pcb.match_block_targets` | Read-only. Give the placed `footprints` of a source block (at most 256). Returns other copies of that block on the board by matching accepted parts and connectivity. A target includes decided source-to-target pairs, `undecided` source footprints without distinguishing connectivity (for example an unconnected part or a decoupling capacitor on shared rails) with a `suggested` counterpart where the copy is drawn alike in the schematic, and groups of pairs the connectivity could exchange (for example two equal resistors in parallel). Needs accepted board connectivity. See [matching repeated blocks](pcb/match-repeated-blocks.md) |
| `pcb.copy_block_layout` | Place and route matching blocks like a source block, in one undo step. `items` holds the source footprints and the tracks, vias and arcs to copy; each of the `targets` pairs source and target `parts`, with an optional `at` and `rotation`. `replace_routing: true` first deletes copper on nets that only the target uses. Returns `block_layout` with moved parts, added, removed, skipped and detached copper, and clearance findings; parts that differ and copper that would join two nets are refused. `dry_run: true` returns the report without changing anything. See [copying the layout](pcb/match-repeated-blocks.md#copy-the-layout) |
| `pcb.place_near_pad` | Move a footprint next to a pad of another footprint: its courtyard sits `gap_nm` beyond the anchor footprint's courtyard `left`, `right`, `above` or `below`, or the nearest free side with `auto`, with its pad in the anchor pad's net membership (or its origin when no pad shares it) level with the anchor pad. Refused with each direction's reason when the spot overlaps another same-side courtyard, a footprint rule area or the board edge. One undo step; the result adds `placement` and, like other moves, `dragged_tracks` and `courtyard_overlaps`. See [placing next to a pad](automation/board-commands.md#placing-a-footprint-next-to-a-pad) |
| `pcb.set_pad_properties` | Replace one placed pad's properties with a complete pad, or reset them with null. A refusal names the missing properties or the broken rule. See [Placed pad properties](automation/board-commands.md#placed-pad-properties) |
| `pcb.set_footprint_transform` | Set a footprint center, whole-degree orientation and optional `side` (`front` or `back`) through the same atomic command used by the PCB canvas; inspection reports each footprint's `side`. Track ends follow the pads that move on their layer, and the result lists those tracks in `dragged_tracks` and courtyard overlaps with neighbours in `courtyard_overlaps`, also with `inspect: false` ([footprint moves](automation/board-commands.md#footprint-moves-and-dragged-tracks)). `dry_run: true` returns those reports without changing anything. A live reply over the 16 MiB limit is refused with `cap_exceeded` before the move; retry with `inspect: false`. Edits that join two nets are refused |
| `pcb.set_footprint_reference_offset` | Move the reference of a placed footprint. `offset` is a local `{x_nm, y_nm}` displacement from the library default. A zero offset restores that default |
| `pcb.tidy_footprint_references` | Move each addressed footprint's default reference that covers a pad, an open via, another reference or the board edge to the first clear side of the footprint (above, below, left, right as seen on the board), in one undo step. Clear, hidden and, unless `include_moved` is true, already-offset references stay put. See [Tidy reference text](pcb/tidy-reference-text.md) |
| `pcb.set_footprint_reference_text` | Set sparse placement-local `appearance` fields for printed text, font, paired size/stroke, local rotation, alignment and visibility, with an optional `offset`. Null appearance resets inheritance. The component's reference and schematic use the separate shared reference edit |
| `pcb.set_footprint_reference_settings` | Change or reset shared reference text settings on several footprints in one undo step: `set` takes `visible`, `font`, `height_nm`, `stroke_width_nm`, `rotation` and `align`; `reset` lists `visible`, `font`, `size`, `rotation` or `align`. Only the named settings change, and positions and custom printed text stay. If any footprint cannot take the result, nothing changes and the refusal names each one. See [Edit the reference text of several footprints](pcb/bulk-reference-text.md) |
| `pcb.delete_footprints` | Delete the addressed board placements atomically; retain schematic components and pinned physical assignments for re-placement |
| `view.set_grid`, `view.select`, `view.select_footprints` | Status-bar grid spacing (`spacing_nm`) and snapping (`snap`; `false` places at the exact pointer position, while pins, pads, track ends and vias still attract), remembered separately for schematic and PCB views and reported per view as `grid_spacing_nm` and `grid_snap`; click and box selection in a schematic; footprint and Browser selection in a PCB view; optional `element: "reference"` selects one placement's text and Properties. `view.select_footprints` addressed to a 3D Render pane selects in a PCB Layout pane of the board it shows, as clicking the parts there does; `inspect_editor` reports the footprints the pane highlights as `selected_footprints`, even before the preview has drawable geometry. A current report highlight takes precedence over the PCB Layout selection or schematic cross-probe without changing the PCB Layout edit selection |
| `view.set_selection_filters` | Per-view Selection filters checkboxes, `collapsed` and `open` card state. On PCB views, optional `include_locked: false` excludes locked footprints, tracks and vias from selection (default: `true`); project inspection is unchanged. Selection commands refuse disabled targets |
| `view.set_panel_position` | `panel`: `browser`, `layers`, `properties`, `selection_filters`, `net_inspector`, `comments` or `pour_inspector` (PCB Layout only); `position`: `left`, `right` or `floating`, with optional logical `x`/`y` offsets when floating. A floating Browser or inspector also takes `width` and `height` together. `inspect_editor` reports each view's `panel_positions`. Properties also supports definition panes. |
| `window.set_net_inspector_row` | The arrow of one net row in the schematic Net Inspector, by window ID. Takes `section` (`connected` for a net under **Connected nets**, `across_sheets` for a net under **Across sheets**), `net`, the row's net name as the card shows it, up to 4096 characters, and `open`: `true` expands the row and `false` folds it. `inspect_editor` reports the folding rows each window's card shows, top to bottom, as `net_inspector_rows` entries `{section, net, open, folded}`. It lists at most 64 rows of a window, and the rows of all windows together take at most 1 MiB of a reply; a window counts the rows it shows but does not list in `net_inspector_rows_omitted`. A reply that still does not fit its frame lists no rows and counts them all there. The command also reaches a shown row that is not listed. While a search is active the card lists only the nets it matches and shows each of them open: `open` stays `true`, `folded` tells the recorded fold, and the fold shows once the search is cleared. The rows are those of the project as it is now, also when the card has not drawn since an edit. The card must be open and expanded in a schematic view and must show the row: an unknown name, a net the search hides, a connected net without pins and a net of the other section are refused, and so is a name that two or more shown connected nets share, and nothing changes. A search that hides all but one of the nets with that name leaves a single row, which the command accepts. The PCB Layout form of the card has no folding rows. Keyboard focus, the selection, the project and its history stay as they were |
| `arrangement.select`, `arrangement.create`, `arrangement.rename`, `arrangement.delete` | **File → Layouts**: **Activate**, **New arrangement**, **Duplicate…**, **Rename…** and **Delete…** |
| `window.set_catalog_collection` | The Parts Catalog's **Libraries** rows and its **Library** list, by window ID. `collection` is `all` for **All libraries** or `library:<ID>` for one loaded library, with the `library` ID that `library.list_sources` reports. It leaves the catalog as the control does: another library selects among its own parts, and the library the catalog already shows changes nothing. A library the catalog does not list is refused. The catalog must be showing in a schematic view, as the expanded chooser or the compact dock: a call is refused while a Parts Library, Manufacturing or 3D pane or Home covers the view, and while the compact dock is collapsed to its header (`window.set_catalog_mode` expands it). The command also runs while the expanded chooser holds other commands. Search text, category, presentation, keyboard focus, library sources, the project and its history stay as they were, and nothing is placed. `inspect_editor` reports each window's `catalog_collection`, also while its catalog is closed; a library whose source was removed stays reported until another is chosen |
| `window.set_catalog_mode`, `window.set_catalog_query` | The Parts Catalog's **Dock** and **Expand** controls and its **Search parts** field, by window ID. `window.set_catalog_query` takes `query`, one line of at most 512 UTF-8 bytes (the schema's `maxLength` counts characters, so a text with multibyte characters can pass it and still be refused); an empty text clears the search. It leaves the catalog as typing does: a new text selects among its own results, and the text the field already holds changes nothing. The catalog must be showing in a schematic view, as the expanded chooser or the compact dock: a call is refused while a Parts Library, Manufacturing or 3D pane or Home covers the view, and while the compact dock is collapsed to its header (`window.set_catalog_mode` expands it). The command also runs while the expanded chooser holds other commands. Library, category, presentation, keyboard focus, the project and its history stay as they were, and nothing is placed. `inspect_editor` reports each window's `catalog_mode`, `repeat_placement` and `catalog_query`, also while its catalog is closed |
| `ui.handles`, `ui.click` | In the PCB Layout Browser, expand `browser:<view>:zones:<board UUID>` and select `browser:<view>:zone:<board UUID>:<zone UUID>`. Each authored zone has one target across all its layers. |
| `window.set_net_inspector_query` | The Net Inspector's search field, by window ID: **Search nets or pins** in a schematic view, **Search nets** in PCB Layout. Takes `query`, one line of at most 512 UTF-8 bytes with no control character (a tab is one) and no Unicode line or paragraph separator; an empty text clears the search. It leaves the card as typing does: a search opens the nets it matches, and clearing it shows the rows folded as they were. The card must be open and expanded in a schematic or PCB Layout view, and Home must not cover the main window. Keyboard focus, the selection, the highlighted net, the project and its history stay as they were. `inspect_editor` reports each window's `net_inspector_query`, also while its card is closed or folded; the field keeps at most 512 bytes of typed or pasted text, so the reported text stays within the limit |
| `window.set_panel`, `window.set_ribbon_tab`, `window.close` | Browser/Parts/Nets/Comments/Properties/Selection filters toggles and card collapse (`open`, `collapsed` or both. PCB Layout also accepts `layers` and `pours` for the Layers and Pour Inspector cards. `collapsed` folds the focused view's Browser, Properties, Net Inspector, Comments or Selection filters card to its header as the card's header button does, and `inspect_editor` reports each window's `panels_collapsed`; the Parts Catalog has no card to collapse), ribbon tabs (Capture, Sheets, Analyze, Libraries and View for schematics; Layout, Draw, Analyze, Manufacture, Libraries and View for PCB; `manage` remains an alias for `sheets`, and PCB `route` remains an alias for `layout`), closing a non-last window |
| `app.set_preferences`, `app.set_home` | **Preferences** (theme, scale, units, panel style, grid opacity, PCB grid style, schematic grid outside paper, paper background mode, per-theme sheet/canvas colours, PCB canvas colour schemes, Auto-heal wires, selection following, navigation, recovery snapshot and save-to-project intervals) and **Home**. Explicit grid visibility takes precedence over an accompanying Off style or zero opacity |
| `file.save` | **File → Save** for a project that already has a location |
| `file.close` | **Close Project** returns to Home. If the project is dirty, the editor asks the user whether to save, discard, or cancel. Use `inspect_editor` to check the result. |
| `file.save_as`, `file.open` | **File → Save As** and **File → Open** with an absolute `path` instead of the picker. Save As takes `format` `folder` or `archive` (`.pc` is added when missing) and refuses an existing file or project folder, while an empty folder becomes the project folder; an Untitled project takes the destination's name. Open accepts a project folder, its entry point or a `.pc` archive and is refused while the project has unsaved changes. Both run in the background through the editor's file workers: keep the `file.operation.id` the reply reports and follow `inspect_editor` until `file.last.id` is at least that ID. Read `file.last.status` only when the IDs are equal; a greater `file.last.id` means a later job replaced the result, so report it as unavailable rather than taking that job's outcome as yours. A failed or abandoned job keeps the current design, unsaved state and history. An unavailable result says nothing about the outcome: the earlier job may have saved or opened, and that is not undone, so inspect the project and `file.location` before going on |
| `file.versions`, `file.restore_version` | **File → Version History…**. `file.versions` opens it on the Local History tab and reads both tabs' lists; `inspect_editor.versions.tab` is `local` or `git`, and the tabs are the live targets `versions:tab:local` and `versions:tab:git`. Git History is for a project saved in a Git repository. Read it from `inspect_editor.versions` once `busy` is false: `versions` has the `commit`, `date`, `author`, `message` and `tags` of each commit that changed the project, newest first. The list is empty when no commit has the project; `error` is `null` then, and says what went wrong only when the list could not be read. `file.restore_version` takes a full `commit` ID and replaces the project's content with that version as one undo step; close the list first. Keep the `version_restore.operation.id` from the command's reply, which carries the `inspect_editor` result unless `inspect` is `false`, since a quick restore may already have ended by the next `inspect_editor`; then follow it until `version_restore.last.id` equals it: `last.status` is `done` with the new `revision`, `failed` with the `error` (also shown in the list), or `cancelled` when the list was closed, replaced or left behind by a project change before the version was read. A greater `last.id` means a later restore replaced the result. Only commits of the checked-out branch's history are restored. A Git command that runs longer than 60 seconds is killed, and its list or restore fails; a Git process caught in a disk read that the system cannot interrupt ends only when that read returns, and the worker waits until then. The saved files change only with the next save |
| `file.restore_local_version` | Local History in **File → Version History…**: the versions that earlier saves replaced, kept on this computer by project UUID, also without Git or a repository. After `file.versions`, read `inspect_editor.versions.local` once its `busy` is false: `versions` has each version's `id`, `saved_until` (Unix milliseconds when a later save replaced it), `format` (`folder` or `archive`) and `copy_to`, the destination **Restore as Copy** would use beside the saved project (`null` for an unsaved project); `error` says why the list could not be read. `file.restore_local_version` takes an `id` and an absolute, unused `destination` and writes that version there as a separate project, in the stored format, or as a portable project folder when the optional `as_folder` is `true`; the open project and its files are not changed. Poll `versions.local` until `busy` is false, then read `copied` or `error`. The list rows are the live targets `versions:local:<id>`, and the button is `versions:restore_copy`. A copy whose dialog is closed is still written, but its result is then not reported. A [headless session](automation/headless-mcp.md#restore-a-version-from-local-history) has the same command and lists the versions with `file.local_versions` |
| `file.open_example` | **Home → Example projects**: open a fresh copy of the bundled example named by its stable `example` ID, `sensor-node`, `dual-led` or `stm32-led-controller`. The copy is unsaved and has no location, like an Untitled project: `file.save` is refused until `file.save_as` gives it one, and the bundled example never changes. Opening the same example again starts from the original. Refuses to replace a project with unsaved changes. Track the background result by `file.operation.id` as with `file.open`; `file.last.operation` is `open_example` and its `path` is `example:<id>`. The Home cards are also the live targets `home:example:sensor-node` and `home:example:dual-led` |
| `file.new_from_template` | **File → New from Template…**: start a new unsaved project from the project at the absolute `path`, called `name`. The copy has its own project ID and empty Revision and Date; everything else is as in the template, whose files are only read. Set other title block values with `parameter.set`. Refuses to replace a project with unsaved changes. Track the background result by `file.operation.id` as with `file.open`. The form opened by the editor has the live targets `project_template:name`, `project_template:revision`, `project_template:date`, `project_template:company`, `project_template:drawn_by`, `project_template:create` and `project_template:cancel` |
| `file.import_kicad` | Import an absolute `path` to a `.kicad_pro` with its companions, or to a root `.kicad_sch` and its child sheets, as a new unsaved project. An optional absolute `board` path selects the matching `.kicad_pcb`. Refuses to replace a project with unsaved changes. Track the background result by `file.operation.id` as with `file.open`. The desktop shows the conversion report when the import succeeds |
| `file.import_easyeda` | Import an absolute `.epru` row database or `.epro2` project archive board as a new unsaved native project. Refuses to replace unsaved changes. Track the background result by `file.operation.id` as with `file.open`. The desktop shows the EasyEDA conversion report when the import succeeds |
| `file.abandon` | **Stop waiting** in the Close Project wait: releases the editor from a running open, KiCad or EasyEDA import or New from Template job, such as one stalled on an unresponsive disk. Pass the observed `file.operation.id` as `operation`; a different running job is left alone. Other commands wait while a file job runs, but this one does not. The late result is discarded, the current project is unchanged and `file.last` reports `abandoned`. Saves are refused because they may still be writing; the editor's Close Project wait always offers **Close without waiting**, which warns that unsaved edits are lost and that a first save may leave nothing on disk. At most four abandoned jobs, counting opens, imports and New from Template reads and copies, may still be running before abandoning is refused |
| `file.close_import_report` | The KiCad import report's **Close**, without UI input or window focus: closes the completed or failed report so other commands can run. The imported project, revision and history are unchanged. Refused when no KiCad import report is open; a loading import is stopped with `file.abandon` instead |
| `file.close_easyeda_import_report` | The EasyEDA Pro import report's **Close**, without UI input or window focus. The imported project, revision and history are unchanged. Refused when no completed or failed EasyEDA import report is open |

Use `view.highlight_net` with a view ID, its `history_root_revision`, the
current `expected_revision`, and a `target` from the addressed document.
A schematic target is `{"kind":"wire","wire":"wire-5"}` or
`{"kind":"net","index":0}` using the sheet's inspected net order. A PCB or 3D Render
target is `{"kind":"pad","footprint":"footprint-4","pad":"1"}` or
`{"kind":"copper","id":"<track, arc, via or zone UUID>"}`. Use `{"kind":"clear"}`
to clear the probe. `inspect_editor.views[].highlighted_net` reports the
source view, display name, and counterpart state for panes showing the net.
The command uses the same probe handler and **Follow selection** preference as
the canvas. It preserves zoom, focus, edit selection, revision and history.

Use `pcb.resolve_connectivity` in the CLI, headless MCP or live editor with
`board`, `expected_revision` and a PCB `target` as above, or `{"kind":"net","index":0}`
using the board membership index, not schematic net order. It returns `board`,
`revision`, `membership`, qualified `pads` and UUID arrays `tracks`, `arcs`, `vias`
and `zones`. Pad and routed copper targets follow one physical connected copper
island—matching the editor's **U** action and including zones joined through the current
ready fill (run `pcb.refill_zones` first in headless sessions when pours should bridge
runs)—so disconnected runs on the same net stay excluded until physically joined. A
zone UUID resolves its single connected component (or just the zone when it has no
retained fill islands), and is refused when its fill spans multiple disconnected
components; pick a pad or route, or use a `net` target instead. Net targets explicitly
resolve the whole net across all pads, routed copper and zones (including unfilled zones). Isolated unassigned pads and islands
without a unique resolved membership return `membership: null`, whereas an unassigned pad
touching a uniquely assigned island returns that island's `membership` (and assigned
isolated pads keep their `membership`). Unknown or ambiguous copper UUIDs are refused.
Export these results without editing.
To replace a live PCB pane's selection instead, use `view.select_connectivity`
with `view`, `target`, `expected_revision` and `history_root_revision`. Pads are
inspection targets, not whole-footprint edit selections. `inspect_editor` reports
`inspection_selection` and `board.edit_selection` per view. Show the required
copper layers and enable the corresponding selection filters, including **Pads**
for pad inspection and locked items when needed. Hidden or filtered targets and
selections over the 256-pad inspection limit leave the selection unchanged. The read
command `pcb.resolve_connectivity` has no such inspection limit.

After `view.select_inspection` or a canvas pick of a pin or pad,
`inspect_editor.views[].inspection_counterparts` reports what each other
schematic or PCB view receives: the source view, every inspected target with
the resolver's status and its exact pin and pad addresses, and the addresses
that view paints. Reports that together pass 1 MiB are replaced by a
`truncated` marker, and a reply that would not fit with them leaves them out.
See [pin and pad counterparts](schematic/pin-pad-selection.md#live-commands).

Closing the last window stays in the editor, which asks about unsaved changes.
Headless sessions refuse window commands with a reason. The exceptions are
`file.save`, which an editable `pcbcraft-cli mcp --project` session runs to write
its snapshot back to that project, and `file.save_as`, which writes it as a new
project; see [saving a headless session](automation/headless-mcp.md#save-a-headless-session).

An editable headless session also runs `file.import_kicad` with the same `path` and
`board` parameters as the live command in the table above. It reads a `.kicad_pro`
with its companions, a root `.kicad_sch` with its child sheets or a standalone
`.kicad_pcb`, and returns when the import is done, with the new `revision` and the
conversion `report`. No dialog, operation ID or follow-up call is involved:

```json
{"command":"file.import_kicad","params":{"path":"/absolute/path/Amplifier.kicad_pro"}}
```

A refused import leaves the open project unchanged. See
[importing a KiCad project in headless MCP](automation/headless-mcp.md#import-a-kicad-project)
for the inputs, the reply and the refusals.

The native live connection also exposes `ui.handles`, `ui.at`, `ui.project`,
`ui.window`, `ui.resize`, `ui.screenshot` and queued pointer, keyboard, text and
wheel input through `execute`. `ui.screenshot` returns a PNG of the main window or one
of its views as MCP image content. See [UI automation](automation/ui-automation.md) for named targets,
window-local coordinates, window sizes, screenshots, completion tickets and cancellation.
These calls interact with ordinary controls, including dialogs, and may author
edits or reach file controls. Headless sessions cannot run them.

### Preferences and external updates

`app.set_preferences` changes personal editor settings, including the
Preferences → Saving intervals `autosave_minutes` and `save_to_project_minutes`;
it never changes project documents or project Undo, and writes no project file
during the call. Enabling `save_to_project_minutes` lets the editor later save
an eligible dirty project to its existing location on that schedule without
another command.

`auto_heal_wires` is the **Auto-heal wires** toggle of **Preferences → Schematic**
and the schematic Modify menu; `inspect_editor` reports it under `preferences`.
It is the value the editor's own tools pass. A project command a client sends
keeps its own optional `auto_heal`, which defaults to `true` whatever the
preference is.

### Inspecting large projects

Use `inspect_project_page` in a live connection or in headless MCP. Send an
object with a `kind` field. For example, `{"kind":"terminal","page_size":5000}` returns up to 5,000
schematic terminal addresses across the project sheets. Each item has a sheet
UUID and an `endpoint` object containing `symbol` and `terminal`. For
`cross_probe`, pass `item.endpoint` as `terminal`; do not include the sheet
in that object. For a schematic edit, use the endpoint in the command's
terminal field and pass the sheet UUID separately when required. For
`resolve_counterparts`, use `source: {"kind":"terminal", "project":..., "sheet":...,
"symbol":..., "terminal":...}` with the page's `project`, the item's `sheet`,
and the two endpoint fields. Pass the page's `revision` as `expected_revision`.

`kind: "track"` and `kind: "via"` return the same routed board track and via
records as `inspect_project`, with physical copper-island connectivity resolved
(`net`, `net_id`, `net_status`, and `connected_to_pad`, or `geometry_error`, plus
`assignment_mode`, `net_state`, `protection`, and `effective_protection` on
vias). These are collection filters, not general query expressions.

`page_size` defaults to 1,000 and accepts 1 through 5,000. The byte limit can
make a page shorter. For the first page, omit `cursor` from the MCP tool call;
MCP rejects an explicit null `cursor`. The direct `project.inspect_page`
method also accepts null for the first page. Continue with the same `kind` and
pass the reply's `next_cursor` object as `cursor`; a null `next_cursor` means
the collection is exhausted. Treat the cursor as opaque and reuse it only in
the session that issued it. If an edit, undo, redo, project reopen, close or
save metadata change invalidates it, restart without a cursor. Reads do not
change the revision or undo history. A copper fill can complete or be removed
without advancing the revision. As in whole-project inspection, routed rows
use ready zone fill when available and authored copper and pads otherwise, so
`connected_to_pad` can change. If that changes the requested track or via
records, the continuation returns `invalid_params`; discard the earlier pages
and restart without a cursor. Terminal pages do not depend on fill.

The existing `inspect_project` snapshot tool and `pcbcraft://project` resource
keep their prior behavior and limits (unlimited in headless MCP, 16 MiB live
reply limit in the desktop editor). Call `inspect_project_page` with
`{"kind":"summary"}` to retrieve that same JSON in bounded 256 KiB binary
(512 KiB hex) chunks, including wire and junction IDs, without hitting large
reply limits. Omit `page_size` for summary chunks. Decode each `chunk_hex`
string into bytes, append them in order, and parse the combined bytes as UTF-8
JSON only after `next_cursor` is null. A chunk can end inside a UTF-8 character
or JSON string. The session caches the serialized summary and SHA-256 once per
opening, revision, ready copper fill, board-update preview, and undo/redo
availability. Continuations slice the cached bytes instead of rebuilding and
re-hashing the summary on every call. If the summary changes between chunks,
discard what you collected and start again. This can happen at the same revision
when a fill changes connectivity, a new board-update preview appears, or a local
edit changes undo availability.
The 1 MiB limit covers each `inspect_project_page` reply, not `inspect_project`,
`pcbcraft://project`, a JSON-RPC batch containing many calls, or an arbitrarily
large caller-provided request ID. Other command results are unchanged.

## Net wire appearance

`nets.inspect_appearance` reports a logical net’s effective schematic wire
override and identity status. It is a query, so a `--read-only` session can run it. `nets.set_appearance` takes `expected_revision`,
a net `target` and an `appearance` patch. Send an RGB `color` array or a
`width_cp` integer from 50 to 800 hundredths of a point at 100% drawing zoom to
set those channels. Wire widths scale with zoom and retain a minimum visible
stroke in an overview. Clearing the width uses the 0.96-point default, matching
a standard 120 µm pin lead at the nominal drawing scale.
Use a nonempty `clear` array naming `color` or `width_cp` to remove individual
overrides, or use `{}` or `null` to reset both.

The edit promotes an eligible derived net in the same Undo step and rejects stale
revisions. The commands work in live and headless sessions and share the command
path used by schematic Properties. The overrides are persisted against the
[logical net registry](formats/native-project-storage.md#net-wire-appearance).
These commands were introduced as compatible additions in command API version 1.

Use `nets.set_properties` to edit up to 64 distinct current logical nets in one
Undo step. Send `targets`, `expected_revision` and a `changes` object with an
optional `appearance` patch, `add_classes` and `remove_classes`. Omitted fields
keep their values on each net. Class lists update assignments to existing rule
definitions. An invalid or repeated electrical target rejects the entire edit.

## Track current capacity

`pcb.analyze_track_capacity` checks every routed track of one addressed net
against a requested current and an allowed temperature rise with the published
IPC-2221 relationship by default. Select `method.name: ipc2152_v1` and supply
parsed JSON in `method.chart_file` for chart lookup instead. Missing data never
falls back to the formula. The request takes a scoped net target, persistent or
derived as the net-class chooser accepts, a current in exact amperes and a
temperature rise in exact kelvin. The versioned reply reports one row per segment — width, finished
copper thickness with basis, outer or inner class, typed capacity and status —
plus command-local findings for exceeded segments, with request provenance on
the inputs, named method sources, and totals and omitted counts when the
shared segment-and-finding listing budget truncates a very large net. Vias, pads and zone copper are
named as not checked, unknown copper thickness stays unknown, and branch
currents are not resolved, so every segment is checked against the full
requested current. The command is read-only, works headless and live, and
keeps its report with `inspect: false`. Charts whose live request (including
the envelope and token) exceeds the 64 KiB (65,536-byte) first-frame limit are
refused before reaching the editor with `connection_failed`; run headless
analysis on a saved copy instead of splitting the chart, because splitting
changes the lookup. See
[Track current capacity](pcb/track-capacity.md) for the method, sources and
net resolution.

`pcb.analyze_current_necks` scans every net with authored maximum continuous
current and allowed temperature rise, net intent over class intent, and
reports routed straight and arc tracks, entered pads and filled zone pours
narrower than the IPC-2221A width that intent requires on their layer.
Findings carry `actual_width_nm` and `required_width_nm` with the item and its
location. Conflicting class targets, incomplete intent, split nets, missing
board copper, unavailable zone fill and unknown copper thickness are per-net
statuses, never passes. Ambiguous routes, unsupported pad shapes and projected
pad artwork count as unchecked; failed pad artwork projection refuses the check.
A zone can be checked by net ID without a routed pad or
via. Vias are named as not checked. The command takes only
an optional `board`, is read-only, and keeps its report with `inspect: false`.
See
[Current necks](pcb/track-capacity.md#current-necks).

`pcb.analyze_voltage_drop` accumulates the DC drop from a source pad to load
pads over one addressed net's routed tree, with request-local currents and
temperature rise, via barrels bounded by the published plating range, zones as
ideal nodes, and branch currents resolved under both bounds. Parallel copper,
zone crossings, mid-arc contacts and unspecified thickness are explicit
statuses with reasons; the read-only, versioned report is identical headless
and live. See [DC voltage drop](pcb/voltage-drop.md) for the method, sources
and net resolution.

`pcb.route_quality_report` reviews routed copper for problems DRC does not
flag: a detour ratio of routed length to the pads' minimum spanning distance,
closed loops, acute and non-45° corners, dangling ends, vias whose tracks stay
on one layer and via pairs that hop to another layer and back. Each finding
names the track, arc or via IDs and a location. An optional net target and
region narrow it, and `limit` bounds the findings and net rows with totals
reported. The read-only report is identical headless and live and kept with
`inspect: false`; see [Route quality report](pcb/route-quality.md).

`pcb.board_statistics` reports what a fabrication quote asks for: board size
and area, thickness, holes by size, parts per side, object counts and the
smallest track, drill, annular ring and clearance with their location and
objects. `format` (`csv` or `json`) adds the report as file text; see
[Board statistics](pcb/board-statistics.md).

`pcb.board_mass` estimates the mass of the bare board, its parts and the
assembled board for Base or one assembly variant. Parts without a mass are
listed and mark the total incomplete; see [Board mass](pcb/board-mass.md).

`pcb.measure_routes` reports one addressed net's routed length: total and per
copper layer, track, arc and via counts, and via barrel lengths per layer pair
from the stackup. Given `from` and `to` pads of the net, it also reports the
routed path between them with its per-layer lengths, the vias it crosses and
the stubs that leave it. A track ending inside a pad is measured from its own
end, arcs by swept length, and barrels separately with a `with_vias_nm` total.
Parallel routes and pads joined through a pour are `ambiguous`, unrouted pads
`not_connected`. Given a saved differential `pair`, it also reports the pair's
skew and each bend both conductors take together, with its inner and outer
length and the skew it adds; `target` then defaults to the positive net. The
read-only report is identical headless and live and kept with
`inspect: false`; see [Route length](pcb/route-length.md).

`pcb.round_track_corners` replaces corners between selected straight segments
with tangent arcs of `radius_nm` or `radius_widths`, concentric for both
conductors of a differential pair, in one undo step. It is refused unchanged,
naming the corner, when the radius does not fit or clearance would break, and
`dry_run: true` previews the report. The report is kept with `inspect: false`;
see [Round track corners](pcb/round-corners.md).

`pcb.matching_group_report` evaluates a board's
[length-matching groups](formats/matching-groups.md#evaluating-groups), or one
`group`, against routed lengths: each member net's routed length between its
two pads, a path member's length through its series parts, or a differential
pair member's mean side length with its intra-pair skew, the target (the longest member, or the reference), each member's
deviation and whether it is within tolerance, each pair's skew against the
group's optional `max_pair_skew_nm`, and the group's `pass`, `fail` or
`incomplete` status. Members that cannot be measured keep a status and reasons.
A path member's row also lists each crossed net's routed length in `segments`
and, in `tuning`, the length it still needs and the track `pcb.tune_track_length`
meanders by default. The read-only report is identical headless and live for the same board and
zone fill state, and kept with `inspect: false`. Zone contacts come from the
current fill, so check that `pcb.inspect_zone_fill` reports `ready` first; see
[Evaluating groups](formats/matching-groups.md#evaluating-groups).

`pcb.measure_signal_path` measures a path from a `from` pad to a `to` pad on
another net through two-pad series parts, such as a termination resistor. It
reports each net's segment as `pcb.measure_routes` reports a path, each series
part's pad-centre to pad-centre span, and the total. The parts come from
`through` (footprint IDs) or from the only chain of two-pad parts between the
end nets; a second chain of any length, or a found chain crossing a net that
joins other pads (a possible shunt), is `ambiguous`, and a branching `through` list `unsupported`. See
[Signal paths](pcb/route-length.md#signal-paths-through-series-parts).

`pcb.estimate_impedance` estimates one outer-layer trace's characteristic
impedance, effective Dk and delay per millimetre, bare or under solder mask. The
trace is a `track` or a `side` with `width_nm`; height, Dk and copper thickness
come from the stackup unless `section` overrides them, and the cover from
`cover` or the stackup mask by a stated rule. Each input reports its source.
Unknown inputs are `missing_input`, and inner layers and sections outside the
validated scope `unsupported`, each with reasons and no impedance. With `target`
and an explicit `error_bound_millionths`, `band.decision` is `keep`, `change` or
`too_close_to_call`. The read-only report is identical headless and live and
kept with `inspect: false`; see [Impedance estimate](pcb/impedance.md).

`pcb.tune_track_length` replaces one straight track segment with a meander of
45° corners that adds `add_length_nm`, or brings the net or a pad-to-pad path
to `target_length_nm`, or a matching-group `member` to its `group`'s target as
`pcb.matching_group_report` computes it, in one undo step through `pcb.replace_track_path`.
`track` names the segment; for a signal path member it may be left out to tune
the path's default segment, the one the group report names.
`side` is seen looking from the segment's start point to its end point on
screen, and `from_nm`/`to_nm` keep the bumps within part of the segment. Bumps
that would break clearance, the spacing to same-net copper the segment does not
already touch, or the board edge clearance, or that would reach into a pad or via
the segment already joins, are
refused, naming what the bump would reach; [Length tuning](pcb/length-tuning.md)
lists each refusal and what it reports. A segment or range too short and a length outside the amplitude
limits are refused with a reason too. The reply reports the bumps, the
length added and the error; see [Length tuning](pcb/length-tuning.md).

`pcb.tune_pair_length` meanders both tracks of one straight run of a saved
differential pair together, keeping the pair's gap through every corner, to add
`add_length_nm`, bring the pair's mean length to `target_length_nm`, or bring
the pair's matching-group `member` to its `group`'s target, in one undo step.
The two tracks must be parallel segments of the pair's nets on one layer at one
width; a symmetric meander adds no skew, and the reply gives each track's added
length, the added skew and, for a target, both sides' lengths and skew before
and after. Refusals match `pcb.tune_track_length`; see
[Length tuning](pcb/length-tuning.md#differential-pairs).

`pcb.export_specctra_dsn` writes the board as a Specctra `.dsn` design for an
external autorouter: copper layers, the outline as the boundary, placed
footprints with their pads as padstacks, nets, the default rules, one
`(class ...)` block per distinct set of net-class rules, and locked tracks and vias
as fixed wiring, in micrometres with Y flipped up. Unlocked copper, zones, holes and pads it cannot write are listed in
`findings`, never dropped silently. It edits nothing, gives the same bytes for
the same board, and keeps its reply with `inspect: false`; see
[Specctra DSN export](formats/specctra-dsn-export.md).

`pcb.export_idf` writes the board as IDF 3.0 board (`.emn`) and library
(`.emp`) files for mechanical tools, in millimetres from the placement origin
with Y up: the outline with cutouts and thickness, drilled holes, keepouts from
footprint rule areas, and each part's placement with side and rotation. A
part's outline is its courtyard and its height comes from the courtyard's
recorded height band; a part without a recorded height is listed in `findings`
and left out, never given an invented height. Bottom-side rotations follow the
IDF rule (flip about the part's Y axis, then turn in its own frame). It edits
nothing, gives the same bytes for the same board and project name, and keeps
its reply with `inspect: false`; see [IDF export](formats/idf-export.md).
`pcb.export_ipc2581` writes the board as one IPC-2581 revision C file with its
layers, stackup, copper, mask, paste, legend, holes, nets, placements and BOM,
for Base or the assembly variant `variant` names. It is refused where the Gerber
or BOM export is, edits nothing and lists what the file renames or leaves out in
`findings`. Save the returned `contents` under its `name`; see [IPC-2581 export](manufacturing/ipc-2581.md).

`pcb.check_capability` checks the board against the limits of a fabrication profile, without
using or changing the board's rules; see
[Check a board against a fabrication profile](manufacturing/fabrication-profile-check.md).

`rules.export_set` returns a board's limits, the net classes and the scoped design rules as one
document. `rules.preview_set_import` compares such a document with the open project,
`rules.import_set` applies it in one undo step, and `rules.diff` compares two documents directly
without opening a project; see [Rule sets](formats/rule-sets.md). `rules.export_csv`,
`rules.preview_csv_import` and `rules.import_csv` provide the same preview-and-apply workflow in
versioned CSV (`pcbcraft-rules-csv/1`) including active net-class memberships. To share rules without object
names or IDs, use `rules.export_template` and save its [template](formats/rule-sets.md#templates-without-object-names)
object instead. Its slots are not bound to a project, so it cannot be imported as a rule set.

`pcb.route_pair` routes both tracks of a saved differential pair along one
centerline at multiples of 45°, `width_nm` wide and `gap_nm` apart edge to edge,
fanning each in from `start_positive`/`start_negative` and optionally out to
`end_positive`/`end_negative`, in one undo step. Bends are mitred so the gap
stays constant, or with `corner_radius_nm` become arcs about one centre,
and pad and via steps can use smaller arcs or stay sharp when space is tight.
Pair-side convergence keeps the pad fan sharp. A segment listed
in `sideways_steps` may have any angle: its second point says how far ahead and to the side
the route goes, and the bends are worked out. Optional `layer_changes` (as for `pcb.add_tracks`) put a through
via pair on a centerline vertex and continue on another copper layer. Pads off
the pair's nets, a gap below the clearance between the nets, a bend too tight
for the pitch, a via pair without room for its pitch or on a layer no via spans,
and copper or board edge within clearance are refused, naming the cause. The
reply reports both paths, coupled and fan-in lengths, the via pairs, lengths
with via barrels and each net's routed length; see
[Differential pairs](pcb/route-planning.md#differential-pairs).

`pcb.route_bundle` routes 2 to 32 nets side by side along one centerline, `gap_nm`
apart, in one undo step. `pair_gap_nm` gives the two nets of each saved differential pair
a gap of their own, `wide_gap_nm` goes on both sides of the nets in `wide_starts`, and
`keep_start_spacing` keeps the spacing of the starts until the tracks close up for their ends. `starts` lists a pad, via or track end for each net and
`ends` optionally the matching far ends. Tracks keep the order of their starts; an
order that would make two nets cross is refused and names them. See
[Several nets side by side](pcb/route-planning.md#several-nets-side-by-side).

`pcb.resolve_bus_connections` resolves a schematic bus (by `{"name", "sheet"?}`
or `{"sheet", "label"}`) to its board member connections (airwires) and pads in
written bus order. Each airwire endpoint carries `{"footprint", "pad", "at"}`
so callers can orient `starts` and `ends` consistently, then project each chosen
endpoint to `{"footprint", "pad"}` (dropping `at`, which `pcb.route_bundle`
rejects) for `pcb.route_bundle`. Members without a matched board net stay in the
list with an explicit `status` (`matched`, `pending_update`, `unavailable` or
`no_net`), and nets outside the bus are never included. It is read-only, works
headless and live, and keeps its result with `inspect: false`. See
[Select a bus for routing](pcb/route-planning.md#select-a-bus-for-routing).

## Board regions

`pcb.inspect_region` lists the footprints, pads, tracks, arcs, vias and zones of
one board that meet a rectangle, with their IDs, nets and geometry, optionally
on one copper layer and of chosen kinds. Use it to plan or check a local edit
without reading the whole project inspection. Pages are bounded by records and
bytes (by default 200 records and 32,000 bytes), and a continuation carries the
revision it belongs to, so a page from an older revision is refused with
`stale_revision`. The command is read-only, works headless and live, and keeps
its result with `inspect: false`. See
[region inspection](automation/board-commands.md#region-inspection).

## Design check progress and cancellation

Call `design_check_job` with `{"action":"start"}` to start the same read-only
`pcb.check_design` that `execute` runs. Put optional command arguments, such as
`board`, in `params`. Both headless MCP and the connected desktop editor return
`state: "running"`, a `job` ticket, and `progress` with `stage`, `completed`,
and `total`. The counters describe work in that stage, not overall percent or
time remaining. Keep the ticket private to the client that started the check.

Call with `{"action":"poll","job":"<ticket>"}` for progress or the final
`state: "completed"` response with `revision` and `design_check`. A headless
poll keeps checking for up to a quarter of a second, finishing the batch it is
in, then returns progress; the desktop runs the check on its checker worker and
answers each `start`, `poll` and `cancel` call within the ordinary command wait.
Call with `{"action":"cancel","job":"<ticket>"}` to discard unfinished work
or an uncollected report. Cancellation returns the tool error `cancelled` and
no report. It does not edit the design, add an undo entry or write project files.

There is one ticketed check per headless server or desktop editor. A second
start returns `busy` until the first is collected, canceled, retired or expires, and the
worker has released its slot. Tickets expire after 60 seconds without polling,
and a finished report can be collected only once. An edit or reopen invalidates
the captured check; polling its ticket returns `stale_revision` rather than an
old report. Revoking the desktop endpoint or stopping the Assistant turn also
discards its ticket. Blocking `execute` checks keep their request format and
deferred wait. In the desktop editor, a running or uncollected ticketed check
makes blocking board checks return `busy` until it is collected, cancelled,
retired or expires. The editor retires invalidated checks, including after a
fill change invalidates the captured source. Once the worker drains, another
check can start without waiting for the old owner to poll. The editor keeps
up to 64 recent stale tickets until collection, revocation or the original
inactivity deadline; older evicted tickets return `not_found`.
Copper pours and exports do not use this tool.

## Sheet inspection

`schematic.inspect_sheet` lists one schematic sheet's symbols, wires,
junctions, net labels, hierarchical labels, sheet symbols, buses, bus entries,
texts and drawings, optionally only those meeting a rectangle and of chosen kinds. Each
object carries, unchanged as `record`, the record project inspection reports
for that sheet, beside its `kind` and, with `bounds`, its `relation`. Use it to work on one sheet without reading
every sheet's schematic. Pages and continuations follow the same rules as
`pcb.inspect_region`. A symbol record's `id` can be passed to
`library.read_symbol` for its definition. The command is read-only, works
headless and live, and keeps its result with `inspect: false`. See
[sheet inspection](automation/board-commands.md#sheet-inspection).

## Placement report

`pcb.placement_report` sums up the airwires the ratsnest draws: total airwire
length and count, crossings between airwires overall and per pair of nets, and
per-net, per-net-class and per-footprint lengths with the longest airwires and their pads, and the
distance from each capacitor pad on a supply net to the nearest same-net pad of each IC. An
optional `footprints` list limits it to airwires touching those parts, and
`limit` caps the rows of every ranked list. A dense board can leave crossings as a lower bound,
flagged by `crossings_complete: false`. It is read-only, runs headless and live, and keeps its
report with `inspect: false`. See [Placement report](pcb/board-ratsnest.md#placement-report).

`pcb.placement_forces` lists, per placed footprint, the move that makes its airwires to
other parts shortest: its `position`, `target`, `vector`, `length_nm` and the airwire length
before and after. `footprints` and `limit` work as for the placement report. It is read-only,
runs headless and live, and keeps its report with `inspect: false`. See
[Force vectors](pcb/board-ratsnest.md#force-vectors).

## Swap proposals

`pcb.propose_swaps` previews pin and gate exchanges allowed by each placed part's
pinned symbol. It estimates savings using a minimum spanning tree over each net's
placed pad islands, not routed length. Each proposal shows the terminal assignments,
affected nets and saving after the preceding proposals. Check `complete` and the
`omitted` counts for search and output limits. Set `include_routed` to `true` to
include estimates for routed pins. The command is read-only, headless or live; it
never changes copper.

On desktop, live swap proposals have a separate queue and one worker slot per
process. They do not occupy the board-check queue or either shared snapshot
worker slot, so a proposal does not block starting a ticketed design check.
Connectivity checks, copper preparation and estimation run on a snapshot, even
for one footprint or one row. A disconnect or timeout requests cancellation;
connectivity reconstruction already in progress can finish before cancellation
takes effect. Another swap request can return `busy` until the first read drains.
A changed project or invalidated fill can return `stale_revision`. Retry against
the current board. See
[Swap proposals](pcb/board-ratsnest.md#swap-proposals).

## Desktop diagnostic logs

Open **Report a bug → Local diagnostics** and set **Log file** to **INFO**
before reproducing a problem. Choose **Review / refresh** to read the latest
events, then **Copy log** or **Export log** to share that snapshot. Logs stay
separate from the GitHub draft. While live MCP is enabled or the Assistant
is connected, the dialog only shows retained events from this desktop
session, including archived events, and disables **Clear**. This also applies
when the Assistant can chat without project access.

Disable live MCP and disconnect the Assistant to review earlier sessions.
**Clear** asks for confirmation. If the logs change or a new connection
attempt starts before the worker commits the deletion, review the logs
again before confirming. Once deletion starts, wait for it to finish before
connecting to live MCP or the Assistant. A connection attempt during deletion
returns a busy error immediately.

Recording continues until the worker applies **OFF** or you quit.
If a file write or a redirected stderr stream stalls, the dialog shows that
settings, review or deletion are pending. The editor can still accept edits.

For startup problems, launch the desktop with `pcbcraft --log-level warn --log-file info`.
The first option sets stderr verbosity. The second sets the level for the rotating
file in the desktop data directory. Each option overrides its corresponding
environment variable for this launch. When an agent launches PCBcraft, you can
also set the environment on the desktop process. For example, on Linux or macOS run

```sh
PCBCRAFT_LOG_FILE=info PCBCRAFT_LOG_STDERR=warn pcbcraft
```

Both settings accept `off`, `error`, `warn`, `info`, `debug` or `trace`.
The file defaults to off and stderr to warn. Each level includes more severe events.
WARN covers interrupted sessions, missed heartbeats and recovery, failed commands,
timeouts, disconnects, dropped events and failed saves. INFO adds session and
display details, live MCP requests, editor wait times, replies, project renames
and save progress. DEBUG adds successful MCP answers and TRACE adds the end
of synchronous editor dispatch. Diagnostic events never go to
stdout. The dialog shows the path under the desktop data directory. Two
128 KiB segments hold recent events and up to 256 KiB from the preceding
logged session is retained. Only one desktop at a time can write there.
If file logging fails, check stderr or the dialog. A full queue drops events
so a slow filesystem cannot block editing.

Timestamps are Unix milliseconds. Match `session` and `request` across MCP
and editor events, then follow `operation` from the save request to the
file worker result. A reply acknowledges starting a save. If the editor exits
before it observes completion, it records `outcome=unknown`. A timeout alone
also leaves the outcome unknown. A later `mcp.cancelled` for the same request
confirms the editor cancelled the request, even if it queued its reply just
after the socket stopped listening. For folder archives, `file.save` records publication
and `file.archive_cleanup` records the separate attempt to move the source to Trash.
Check the saved project before retrying. A missing shutdown marker leaves
the cause unknown. A late heartbeat means a paint or background logic callback
has run for at least five seconds. The focus flag records the window state
when that work began. A suspended desktop can also delay a callback. Idle
windows do not schedule redraws for diagnostics.

With the report dialog open, use `ui.handles` with the prefix
`dialog:report_issue:diagnostics`. Click that handle to expand the section.
The `:stderr` and `:file` menus expose choices such as `:stderr:warn` while
open. The `:review` action loads a snapshot for `:copy` or `:export`.
Export opens the native file picker. The `:clear` action stays disabled during
live automation.

KiCad import and native project open can read linked STEP files under
host-configured model directories, including network shares. This also applies
to CLI and live imports with embedding off. Before opening an untrusted design,
check the model roots in KiCad settings and the environment. On reopen, size
and digest checks protect against using changed geometry, but the file lookup
can already have contacted the share.

For a KiCad import, follow the same `operation` across `file.import_kicad`
events. WARN records the failed stage, error category, input kind, model
mode and elapsed time. INFO adds stage transitions, source byte counts,
sheet counts and the number of distinct conversion notes. A converted
result means the worker completed conversion. The editor still checks
whether the project changed before adopting it. Some entries identify the file or
record. Others, including unresolved models, give only counts. Review
**Copy report** in the import dialog separately before sharing.

The event log uses catalog names, stable error codes and numeric IDs. It
omits prompts, credentials, project contents, paths and raw arguments.
Review the snapshot before sharing it.

## Per-phase call timing

Per-phase call timing is off by default and changes no MCP tool result, error
shape or command catalog entry. To record where agent calls spend their time,
set `PCBCRAFT_MCP_TIMING` to a JSON Lines output file path before starting
`pcbcraft-cli mcp` (headless or live) or the desktop `pcbcraft` editor:

```sh
PCBCRAFT_MCP_TIMING=mcp-timing.jsonl pcbcraft-cli mcp --project path/to/project.pc
```

For a live session, setting `PCBCRAFT_MCP_TIMING` on `pcbcraft-cli mcp --connect`
(or `--connection-file`) automatically collects both the bridge phases and the
live editor's internal phases in one record per MCP call. Setting
`PCBCRAFT_MCP_TIMING` on `pcbcraft` itself also records direct loopback requests
that do not ask for inline timing (without duplicating records for MCP clients
that already record them).

Each completed call appends one JSON object with:

- `record_version`, `run_id` and `started_at`: the record format version (1;
  the format is versioned so a future exporter can tell layouts apart), one id
  shared by every record of a process, and the call's start time in UTC RFC 3339
  from the system clock
- `method`, optional `tool` and `command`, `session` (`headless`, `live` or
  `live_editor`), `ok`, `total_ns`, `request_bytes` and `reply_bytes`
- `phases`: the four top-level phase totals in nanoseconds:
  - `transport_ns`: stdio framing, and on the live path loopback connect,
    authentication, send and receive
  - `dispatch_ns`: JSON-RPC/request parsing, argument checks, and on the live
    path socket-to-UI wait until the editor thread takes the request
  - `command_execution_ns`: engine or window command execution, including a
    deferred background job's queue wait and run time
  - `response_preparation_ns`: post-edit project inspection, reply-size checks,
    catalog revision hashing and response serialization
- `details`: the granular sub-phase breakdown, including separate
  `deferred_queue_wait_ns` and `deferred_run_ns` values for deferred background
  jobs (`pcb.check_design`, prepared copper edits, footprint revisions, pair
  edits, `schematic.complete_packages` and `ui.screenshot`), plus
  `batch_begin_ns`, `batch_steps_ns`, `batch_commit_ns` and
  `stdio_queue_wait_ns` (plus per-step `steps` entries) for
  `engine.execute_batch`.
- `clamped_ns`: nanoseconds by which the measured sub-phases exceeded
  `total_ns` and were scaled down to fit. Phases are disjoint, so this is 0
  unless two of them overlapped; `timing-summary` reports any such calls.

A direct request to the editor that ends without a reply (it outlived its wait,
the client closed, or the editor stopped) is still recorded once, with `ok`
false and `reply_bytes` 0.

Summarize a recorded run into per-method/command and per-phase call counts and
totals with:

```sh
pcbcraft-cli timing-summary mcp-timing.jsonl
```

## Ordered batches

Headless MCP sessions offer `engine.execute_batch` to run 1 to 256 allowlisted
commands in order inside one transaction (live editor sessions do not expose it
in this release and refuse direct calls with `unavailable`). Every step runs
through the shared plugin-host transaction adapter (`SessionHost`): edits adopt
as one **Undo** / **Redo** step, a reads-only batch adds no history
(`committed: false`), and the first refused step rolls back the entire batch and
marks later steps `not_run`. Set `dry_run: true` to preview net changes by kind
without publication. CLI stdio accepts JSON-RPC 2.0 `notifications/cancelled` for the request
ID between commands and before publication, returning the stop index and steps.
`annotate.preview` inside a batch is display-only (no approval token) and
`annotate.apply` is excluded; any `model_not_embedded` publication warnings are
carried in `warnings` just as in `execute`.
Per-step results are bounded to 4 KiB and the total
batch reply payload to 256 KiB. See
[Ordered batches in Headless MCP](automation/headless-mcp.md#ordered-batches).

## MCP reference

- <a name="command-api-version"></a>[Command API version](automation/command-api.md#command-api-version),
  <a name="stating-a-version"></a>[version pins](automation/command-api.md#stating-a-version) and
  <a name="error-codes"></a>[error codes](automation/command-api.md#error-codes)
- <a name="headless-mcp"></a>[Headless MCP](automation/headless-mcp.md)
- <a name="native-part-definitions-and-quantities"></a>[Native part and quantity commands](automation/part-commands.md)
- [Board and connectivity commands](automation/board-commands.md)
- [Generate fabrication files and review a ZIP](manufacturing/fabrication-mcp.md)
- [Check a fabrication package's connectivity against the schematic](manufacturing/fabrication-mcp.md#check-connectivity-against-the-schematic)
- [Generate BOM and placement files](manufacturing/bom-and-placement.md)
- [Export a board as IPC-2581](manufacturing/ipc-2581.md)
- [Export a Specctra design for an external autorouter](formats/specctra-dsn-export.md)
- [Check a board against a fabrication profile](manufacturing/fabrication-profile-check.md)

`pcb.add_drawing` and `pcb.set_drawing` accept `arcs`, an optional array of
exact circular-arc edges with `edge`, `center` and `direction`. MCP rejects
repeated `arcs` arguments and repeated members of an arc or its center, in both
single requests and JSON-RPC batches. A closed path
without arcs needs at least three vertices; a closed curved path needs at least
two. `pcb.export_fabrication` plots closed outlines, mask, paste, adhesive and silkscreen
curves as native Gerber arcs (`G02`/`G03` with `G75*`). Export omits documentation-only
layers and, without footprint outline paths, open Board Outline paths. Any footprint
outline path, even a closed cutout, rules out curves in open or closed Board Outline
drawings. With an open footprint outline segment, all open outline paths must join
into closed loops. Gerber plots those loops, but export fails if even an
unrelated outline path has an unmatched endpoint. If two endpoints of a plotted arc
are less than 2 µm apart, export fails without returning partial files.
`app.open_fabrication_package` displays exported circular strokes as short
segments; the Gerber files themselves retain their circular interpolation.
