# Select objects that match

A late change often concerns every via of one size, or every track of one width on a net.
**Select matching…** selects them from one example, and Properties then edits them together.

1. In PCB Layout, right-click a track, arc, via or footprint and choose **Select matching…**.
   Right-clicking empty space uses the selected object when only one is selected.
2. Check the properties the others must share. Each row shows the value of the object you
   clicked.
3. Read how many match, then choose **Select**. It replaces the selection; the board does
   not change.

| Object | Properties |
| --- | --- |
| Track or arc | Net, net class, layer, width |
| Via | Net, net class, diameter, drill |
| Footprint | Footprint, value, side |

Only objects of the same kind match. Tracks and arcs are one kind, because one route uses
both. With no property checked, every object of that kind matches. Check **Net** to stay on
one net. When several objects are selected, **Only in the current selection** searches just
those.

Objects on hidden layers, locked objects when the selection filter leaves them out, and kinds
turned off in the selection filter are counted in the dialog but not selected.

Nets, net classes and layers are compared by identity, so two nets with the same name do not
match each other. A net assigned to several classes matches nets with exactly the same classes.
Copper that touches no net, or joins several, has no net or net class to compare; the dialog
says so. Contacts come from drawn copper, not from zone fills.

## From an agent

`pcb.find_matching_objects` answers the same question without changing the project or any
selection. Pass `object`, a track, arc or via UUID or a placed footprint ID:

```json
{"object": "6f9c…", "properties": ["diameter", "drill"]}
```

- Without `properties` the reply lists only what the object can be compared by, in
  `available`, with sizes in nanometres. A property the object does not have is refused.
- `within` limits the search to a board selection, the shape `items` has.
- `items` holds the matching IDs, the object included, `total` their number and `locked` how
  many an edit would refuse. Layer visibility and selection filters belong to an editor view,
  so they do not affect the reply.

The command works in an open editor through live commands and in a headless session.
