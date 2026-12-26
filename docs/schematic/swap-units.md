# Swap units

Two gates of a quad op-amp or logic chip often do the same job. Swapping them can untangle the
board. **Swap Unit…** exchanges two placed units of one component. Both drawings and their wires
stay where they are, and the physical pins behind them change.

The symbol decides which units are equivalent, in its
[gate swap groups](../libraries/symbol-schema.md#pin-and-gate-swap-groups). Units that only look
alike are not offered.

1. Right-click a unit and choose **Swap Unit…**. The row appears when the component has another
   placed unit in the same group, on any sheet.
2. Choose the other unit in **Swap with**.
3. Check the list. It shows each drawn pin with its pin number now and after the swap, and its net.
   A footprint pad is named when its number differs from the pin's.
4. Choose **Swap Units**. One Undo restores both units.

![The Swap Unit form lists the pins of both drawings before and after the swap](images/swap-units.png)

Nets keep their names and classes with their wires. Review comments, simulation probes, accepted
open-pin findings and decoupling ties stay with the drawn pin too. Other accepted ERC findings on
the changed pins count again until you review them. The board does not change until you review the
new pad nets in **Update PCB**.

## What prevents a swap

The form names the reason and leaves the project unchanged:

- The component's designator is locked.
- A pin that would change has a no-connect mark or a selected alternate function.
- The two units are drawn differently, so the wires could not stay on their pins.
- A board relation refers to a pin that would change. Delete the relation, swap, and add it again.

A pin that both units share, such as a common supply, keeps its number. A mark or alternate function
on it does not prevent a swap.

## Through MCP

`schematic.swap_units` is the same command.

| Parameter | Meaning |
| --- | --- |
| `symbol` | The first placed unit's symbol ID. |
| `with` | The other unit's symbol ID, on any sheet. |
| `dry_run` | Report the change without editing. |
| `expected_revision` | The revision the request was made for. |

The reply's `unit_swap` has the `component` and `reference`; `units` with each `symbol`, its `sheet`,
`from_unit` and `to_unit`; `pins` with each changed pin's `symbol`, `from`, `to`, `from_pads`,
`to_pads` and `net`; and `shared_pins`. The pad lists are empty while the component has no
footprint, and `net` is left out for an unconnected pin.
