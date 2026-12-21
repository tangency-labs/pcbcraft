# Route a track group

[Download the practice board](../../examples/track-group-spacing.pc), open it in PCBcraft and switch to **PCB Layout**.
The top two connections form a differential pair named USB_D. The bottom
connection runs from R3 to R6. You can move that third track farther away
without changing the spacing inside the pair.

## Pick the starting pads

Choose **Layout → Route → Track group** or press **Shift+X**.
On the left, drag a narrow box around **pad 2** of R1, R2 and R3.
These are the three pads where the thin horizontal lines begin.
You can also click each pad individually. Click a picked pad again to remove it.

[![Three horizontal airwires connect the right pads of R1, R2 and R3 to the left pads of R4, R5 and R6.](../book/images/track-group-before.png)](../book/images/track-group-before.png)

Move the pointer toward R5 and pause a little before you reach it.
Keep the pointer on the middle airwire. The three tracks follow it in a
preview. Leave the mouse button up while you try the spacing controls.

[![The three tracks converge near the left pads and run together toward the pointer.](../book/images/track-group-start.png)](../book/images/track-group-start.png)

## Compare the gaps

Press **Alt+.** to increase **Track gap** or **Alt+,** to decrease it.
You can also hold **Alt+Shift** and scroll. The gap moves in round steps of
the display unit. Try **40 mil**, as in these pictures, or **1 mm** when the
display is in millimetres. Watch the space between the middle and bottom tracks. The top two still
use **Pair gap**, about 7.87 mil (0.2 mm) in this example.

[![The gap readout shows 40 mil. The lower track pulls away while the top two remain close together.](../book/images/track-group-wide.png)](../book/images/track-group-wide.png)

Right-click the canvas and choose **Keep pad spacing**. Move back toward R5
and compare the bottom track in the two previews. With this option on,
it leaves R3 straight because its pad already gives it more room than
the requested gap. The differential pair still closes up around its midpoint.

[![With Keep pad spacing on, the R3 track runs straight from its pad below the tightly spaced pair.](../book/images/track-group-keep.png)](../book/images/track-group-keep.png)

If only one signal needs extra room, right-click its starting pad and choose
**Wider gap around this net**. On either member of a differential pair,
the extra space goes around the pair.

## Finish the route

Click **pad 1 of R5**, the left pad of the middle resistor on the right.
All three tracks finish on their matching pads. **Unrouted** in Properties
drops from 3 to 0. One **Undo** removes the whole route.

[![The pair spreads out to R4 and R5 while the third track reaches R6 directly. Properties shows zero unrouted connections.](../book/images/track-group-finish.png)](../book/images/track-group-finish.png)

**Keep pad spacing** stays on for later groups in this view. Choose it
again in the routing menu to turn it off. For bends, snapping and routes
started from both ends, see [Interactive group routing](route-planning.md#interactive-group-routing).
