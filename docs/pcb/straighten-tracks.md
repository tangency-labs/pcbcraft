# Straighten tracks

**Straighten Tracks** removes the detours and corners a route no longer needs,
for example after a part has moved. In the editor, select tracks and choose
**Layout → Modify → Straighten Tracks…**. Agents use `pcb.straighten_tracks`; see
the [command's parameters](../automation/headless-mcp.md).

## What changes

A route is a run of segments with one width on one layer. Straightening joins two
of the route's own corners with at most one straight and one 45° piece. It keeps
the result when the route gets shorter, or stays as long with fewer corners, and
the new copper passes the same checks as a new track. It repeats until nothing
improves, so running it again changes nothing.

These points stay where they are:

- both ends of the route;
- every contact with a pad, via, branch or locked track.

Widths, layers and nets stay the same. Other nets and parts never move, so a route
that another net holds in place stays as it is. Vias are not removed.

## What is left alone

| Reason | Tracks |
| --- | --- |
| `locked` | Locked tracks |
| `differential_pair` | Tracks of a net in a differential pair |
| `length_matched` | Tracks of a net in a matching group, also as part of a signal path |
| `own_zone` | Tracks that touch a zone of their own net. Other copper can divide the zone, and the track can be what joins the parts |
| `divides_zone` | Tracks of a route whose shorter path would cut a zone so that pads or vias it joins come apart |
| `unsupported_route` | Tracks in a loop, or in a route too long to check |

A shorter path through a zone is checked by filling the zones with the new tracks. If that
separates pads or vias that were joined, every selected route whose shorter path crosses a zone
stays as it is, and the others are straightened. Select fewer tracks to find the route that
divides the zone. This takes longer on a board with large zones.

A net with a schematic change that waits for Update PCB keeps the protection of its zones,
pair and matching group.

If a signal path in a matching group can no longer be followed, for example because an
end part was removed, nothing is straightened and the message names the group. Update or
remove the group first.

A net tuned by hand without a matching group has nothing that says its length
matters. Lock its tracks, or put it in a matching group, before straightening.

## Review first

The dialog lists each net that changes, with its length, corners and segments before and
after. These count the connected runs of tracks that hold a selected track. Other tracks of the
net, separate from those runs, are left out. The canvas shows the new routes in the accent
colour. Nothing changes until you press **Straighten**, which is one undo step. A corner is a
point where two segments meet at an angle; a branch is not one. If the project changes while the dialog is
open, only **Cancel** is left. Agents get the same report with `dry_run: true`.
