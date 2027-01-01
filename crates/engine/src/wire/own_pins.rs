//! Keeps a wire that follows a moved part off that part's own unconnected pins.
//!
//! A following wire keeps its bends, or derives them from its ends, so turning a resistor can lay
//! its wire straight over the body and the opposite pin. The drawing then shows the part shorted
//! while the netlist has the pin unconnected (#967). Such a wire is led around the pin instead.

use super::{MAX_BENDS, MovedEnds, Point, Project, WireEndpoint, heal, path_contains_point};
use crate::{
    CommandError,
    schematic::{GRID_NM, orthogonal_path},
};
use std::{collections::BTreeSet, sync::Arc};

/// How far a detour goes off the wire's line, and how far past the pin it returns to it. Two grid
/// steps clear the body of a two-pin part.
const CLEAR_STEPS: i64 = 2;
/// Grid steps tried on each side of the wire's line before the edit is refused.
const MAX_STEPS: i64 = 32;

impl Project {
    /// Lead each wire that follows a moved pin around the unconnected pins of the same part that
    /// it would otherwise newly cross. Nets are those of `before`. A wire that can go straight to
    /// its other end does so; otherwise the leg over the pin leaves the line near the part and
    /// returns just past the pin, so the rest of the route and the labels on it stay. Wires listed
    /// in `moved` are left to the user, and so is a crossing the old route already had. Refused
    /// when no detour on the grid is clear of other pins, labels and wires.
    pub(crate) fn led_around_own_pins(&self, before: &Project, moved: &BTreeSet<String>) -> Result<Project, CommandError> {
        let ends = MovedEnds::between(before, self);
        let mut next: Option<Project> = None;
        for (index, wire) in self.wires.iter().enumerate() {
            let earlier = before.wires.binary_search_by_key(&wire.ordinal(), |wire| wire.ordinal()).ok().map(|index| &before.wires[index]);
            let Some(was) = earlier.filter(|_| !moved.contains(&wire.id()) && ends.may_reroute(earlier, wire)) else { continue };
            let pins = self.unconnected_pins_at_ends(before, was.endpoints());
            if pins.is_empty() {
                continue;
            }
            let (old, path) = (before.wire_path(was), self.wire_path(wire));
            let crossed = |path: &[Point]| pins.iter().any(|&(at, then)| path_contains_point(path, at) && !path_contains_point(&old, then));
            if path == old || !crossed(&path) {
                continue;
            }
            let bends = self.detour(before, index, &path, &crossed)?;
            let next = next.get_or_insert_with(|| self.clone());
            Arc::make_mut(&mut next.sheet_mut().wires)[index].bends = bends;
        }
        let Some(mut next) = next else { return Ok(self.clone()) };
        next.sheet_mut().connectivity = Arc::default();
        next.named_graph = Arc::default();
        Ok(next)
    }

    /// The pins without a net in `before` of the symbols that `ends` belong to: where each is now
    /// and where it was. A pin that did not move with its symbol's other pins is still listed.
    fn unconnected_pins_at_ends(&self, before: &Project, ends: [WireEndpoint; 2]) -> Vec<(Point, Point)> {
        let nets = before.connectivity();
        let owners: BTreeSet<u64> =
            ends.into_iter().filter_map(|end| if let WireEndpoint::Terminal(pin) = end { Some(pin.symbol) } else { None }).collect();
        owners
            .into_iter()
            .filter_map(|ordinal| self.symbols.iter().find(|symbol| symbol.ordinal == ordinal))
            .flat_map(|symbol| symbol.terminals().into_iter().zip(symbol.pins()))
            .filter(|(pin, _)| nets.net_index_for(*pin).is_none())
            .filter_map(|(pin, at)| Some((at, before.terminal_position(pin)?)))
            .collect()
    }

    /// New bends for the wire at `index`, whose route `path` is `crossed` by an unconnected pin of
    /// its own part; `None` for the automatic route, used when that is clear and the wire passes
    /// no label. Otherwise the leg over the pin steps aside, tried from either end of the wire.
    fn detour(&self, before: &Project, index: usize, path: &[Point], crossed: &dyn Fn(&[Point]) -> bool) -> Result<Option<Vec<Point>>, CommandError> {
        let ends = self.wires[index].endpoints();
        let nets = before.connectivity();
        let net = ends.into_iter().find_map(|end| nets.net_index_for_endpoint(end));
        let own = |end: WireEndpoint| net.is_some() && nets.net_index_for_endpoint(end) == net;
        let labels: Vec<Point> =
            self.wire_markers().filter(|&(end, _, at, _)| own(end) && path_contains_point(path, at)).map(|(_, _, at, _)| at).collect();
        if labels.iter().all(|at| path.first() == Some(at) || path.last() == Some(at)) && matches!(self.end_route(ends), Ok(None)) {
            return Ok(None);
        }
        let points: Vec<Point> = self
            .named_contact_endpoints()
            .chain(self.wire_markers().map(|(end, _, at, _)| (end, at)))
            .filter(|&(end, _)| !ends.contains(&end) && !own(end))
            .map(|(_, at)| at)
            .collect();
        let routes: Vec<Vec<Point>> = self
            .wires
            .iter()
            .enumerate()
            .filter(|&(other, wire)| other != index && !wire.endpoints().into_iter().any(own))
            .map(|(_, wire)| self.wire_path(wire))
            .collect();
        let clear = |route: &[Point], aside: &[Point]| {
            !crossed(route)
                && labels.iter().all(|at| path_contains_point(route, *at))
                && points.iter().all(|at| !path_contains_point(aside, *at))
                && route.windows(3).all(|run| (run[0].x_nm == run[1].x_nm) != (run[1].x_nm == run[2].x_nm))
                && routes.iter().all(|other| {
                    other.iter().all(|at| !path_contains_point(aside, *at))
                        && aside.iter().all(|at| !path_contains_point(other, *at))
                        && aside.windows(2).all(|leg| other.windows(2).all(|run| heal::overlap(leg, run).is_none()))
                })
        };
        for reversed in [false, true] {
            let mut from: Vec<Point> = path.to_vec();
            if reversed {
                from.reverse();
            }
            let Some(leg) = from.windows(2).position(crossed) else { continue };
            for aside in asides([from[leg], from[leg + 1]], crossed) {
                let route = orthogonal_path(from[..=leg].iter().chain(&aside[1..]).chain(&from[leg + 1..]).copied(), true);
                if route.len() > MAX_BENDS + 2 || !route.iter().all(super::valid_point) || !clear(&route, &aside) {
                    continue;
                }
                let mut bends = route[1..route.len() - 1].to_vec();
                if reversed {
                    bends.reverse();
                }
                return Ok(Some(bends));
            }
        }
        Err(CommandError::InvalidParams(
            "A wire that follows the moved pins would run over an unconnected pin of the same part, and there is no room around it. Reroute the wire first."
                .into(),
        ))
    }
}

/// Detours for the leg `a`-`b`, which is `crossed`, nearest first: aside from `a`, along the leg,
/// and back to it [`CLEAR_STEPS`] past the last crossed point, or at `b`. Each starts at `a`.
fn asides([a, b]: [Point; 2], crossed: &dyn Fn(&[Point]) -> bool) -> Vec<[Point; 4]> {
    let level = a.y_nm == b.y_nm;
    let along = |point: Point, by: i64| if level { Point { x_nm: point.x_nm + by, ..point } } else { Point { y_nm: point.y_nm + by, ..point } };
    let across = |point: Point, by: i64| if level { Point { y_nm: point.y_nm + by, ..point } } else { Point { x_nm: point.x_nm + by, ..point } };
    let span = if level { b.x_nm - a.x_nm } else { b.y_nm - a.y_nm };
    let length = span.abs();
    // The first grid step from `a` after which the rest of the leg is clear.
    let past = (1..=length / GRID_NM).map(|step| step * GRID_NM).find(|&done| !crossed(&[along(a, done * span.signum()), b]));
    let mut returns: Vec<Point> = past.map(|done| along(a, (done + (CLEAR_STEPS - 1) * GRID_NM).min(length) * span.signum())).into_iter().collect();
    if returns.last() != Some(&b) {
        returns.push(b);
    }
    let steps = (CLEAR_STEPS..=MAX_STEPS).chain(1..CLEAR_STEPS).flat_map(|step| [-step * GRID_NM, step * GRID_NM]);
    steps.flat_map(|by| returns.iter().map(move |&back| [a, across(a, by), across(back, by), back])).collect()
}

#[cfg(test)]
mod tests;
