# DC voltage drop

`pcb.analyze_voltage_drop` accumulates the DC drop from one source pad to load
pads over one addressed net's routed copper. It answers the second-order power
question — how much voltage does the routing eat before the current arrives? —
and is designed for agents and reviewers iterating on routed power alongside
the [track current capacity](track-capacity.md) check.

The analysis is request-local like the capacity check: the load currents, the
temperature rise that scales copper resistivity and the optional drop limit are
the caller's hypothesis for that run, carried with `request` provenance, and
never presented as authored intent. Authored declarations from
[#305](https://github.com/tangency-labs/pcbcraft/issues/305) and calculated
currents from a later SPICE integration will join as further input modes
through the same provenance field.

## Method

Copper resistance follows `R = ρ(T) · L / (w · t)` per segment, with
`ρ(T) = ρ20 · (1 + α · ΔT)` scaled by the requested rise, `ρ20 = 1.724e-8 Ω·m`
and `α = 0.00393/K` for standard annealed copper (NBS Circular 31, reproduced
in the [smps.us PCB calculator page](https://www.smps.us/pcb-calculator.html)
and the [a2z.tools via calculator](https://a2z.tools/pcb-via-current-calculator)).
Straight tracks contribute their exact segment lengths; arc tracks contribute
their true swept length.

Via barrels contribute `R = ρ · h / (π · t · (d − t))`, where the hole wall
plating `t` spans the published fabrication range of 20–35 µm, so every barrel
reports a **pessimistic and an optimistic bound** and every load drop is
reported between those bounds. Drills at or below twice the plating ceiling
cannot carry the published range without plugging and report an unsupported
barrel instead of a guessed one; the plating range follows published
fabrication norms such as the
[poe-pcba plating overview](https://www.poe-pcba.com/blogs-detail/pcb-knowledge-blog/pcb-via-plating-thickness)
and the [JLCPCB capability page](https://jlcpcb.com/blog/pcb-plating-thickness).

Branch currents are resolved, unlike the capacity check: the routed copper is
built into a resistive tree, each load's current is accumulated back through
the shared trunk, and every segment reports the current it actually carries
under both plating bounds. The model's boundaries are explicit, never silent:

- **Parallel copper paths** — two routes between the same points, or shallow
  fan-outs that overlap — share current in a way a tree cannot split, and the
  net reports `unsupported` with that reason.
- **Zone copper** joins as an ideal equipotential node through the fill's
  contact lists; fill the zones before analyzing — authored zones without a
  current fill are named as a reason rather than reported as unreachable pads.
  A track crossing a zone without an endpoint inside it is `unsupported`,
  because the zone parallels only part of the track.
- **Mid-span contacts** split the resistance exactly where the track centerlines
  meet, whether a tap landing on or a straight crossing another's centerline: an
  arc involved in the junction splits at that angle into its true swept
  sub-lengths. Width-only overlaps on straight tracks are approximated with a
  shift bounded by the overlap length; width-only overlaps on arcs are
  `unsupported` as ambiguous.
- **Pad and pin barrels are not modeled**; vias are.
- A layer whose finished copper thickness or stackup distance is unspecified
  leaves the net's drops `unknown` with that reason, never a guessed value.
- A net with more than 4096 copper objects refuses: the contact walk is
  quadratic, and the cap keeps any single request well under a second.

## Commands

The request takes an addressed board, one scoped net target — persistent or
derived — a source pad, one to sixty-four load pads with their currents, the
allowed temperature rise, and an optional `max_drop` limit in volts.

```json
{
  "command": "pcb.analyze_voltage_drop",
  "inspect": false,
  "params": {
    "target": { "kind": "persistent", "project": "…", "scope": { "kind": "board", "id": "…" }, "net": "…" },
    "source": { "footprint": "footprint-5", "pad": "2" },
    "loads": [
      { "target": { "footprint": "footprint-7", "pad": "2" },
        "current": { "value": "0.5", "unit": "A" } }
    ],
    "temperature_rise": { "value": "10", "unit": "K" },
    "max_drop": { "value": "0.01", "unit": "V" }
  }
}
```

The reply is a versioned report: the resolved net, the request inputs with
their provenance, a method block naming formulas, constants, sources and the
assumption boundaries above, per-load drops between the plating bounds,
per-segment currents and voltage contributions for both bounds — so the
biggest drop segment is directly readable — and findings when the
**optimistic** bound exceeds the drop limit. Segment rows and findings share one listing
budget with totals and omitted counts, matching the capacity report's
truncation contract. The command is read-only: it changes no revision, history
or saved bytes, and is available to agents through MCP with the same contract
as the editor.
