//! Suggest counterparts for parts that connectivity leaves undecided, such as decoupling
//! capacitors on shared rails, from where the copies are drawn.
//!
//! Copies of a circuit are usually drawn alike. A part is suggested when it is drawn at the same
//! offset from a copy's decided parts as the undecided part is from theirs. It must also be the
//! same accepted part with its terminals on corresponding nets, and belong to no other copy.
use super::{Graph, Target};
use crate::Project;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Where one unit of a part is drawn: its sheet and position.
type Place = (Uuid, i64, i64);

/// The first drawn unit of each component, by component ID: its unit index and place.
fn drawn(project: &Project) -> BTreeMap<u64, (usize, Place)> {
    let mut drawn: BTreeMap<u64, (usize, Place)> = BTreeMap::new();
    for sheet in project.sheets.iter() {
        for symbol in sheet.symbols.iter() {
            let unit = (symbol.unit_index, (sheet.sheet_id, symbol.position.x_nm, symbol.position.y_nm));
            drawn.entry(symbol.component).and_modify(|first| *first = unit.min(*first)).or_insert(unit);
        }
    }
    drawn
}

/// Whether each terminal of `to` is on the net that corresponds to that of `from`: the one
/// `nets` gives, or the same net where the decided parts say nothing about it.
fn nets_agree(graph: &Graph, nets: &BTreeMap<usize, usize>, from: usize, to: usize) -> bool {
    let (from, to) = (&graph.parts[from].pins, &graph.parts[to].pins);
    from.len() == to.len() && from.iter().zip(to).all(|((_, from), (_, to))| from.map(|net| nets.get(&net).copied().unwrap_or(net)) == *to)
}

/// The one place that the decided pairs drawn on `sheet` say its copy is drawn at: the copy's
/// sheet and offset. None when no pair on that sheet says, or when the pairs disagree.
fn agreed_offset(offsets: &BTreeSet<(Uuid, Place)>, sheet: Uuid) -> Option<Place> {
    let mut ways = offsets.iter().filter(|(on, _)| *on == sheet).map(|(_, way)| *way);
    let way = ways.next()?;
    ways.next().is_none().then_some(way)
}

/// For each target, the part suggested for each source position that the target leaves undecided.
/// `owners` gives the component of every part of `graph`. A position stays without a suggestion
/// when the decided pairs of its sheet disagree on the offset to the copy, or when more than one
/// free part of the same kind on corresponding nets is drawn at that place.
pub(super) fn suggest(project: &Project, graph: &Graph, owners: &[Option<u64>], source: &[usize], targets: &[Target]) -> Vec<Vec<Option<usize>>> {
    if targets.iter().all(|target| target.parts.iter().all(Option::is_some)) {
        return targets.iter().map(|target| vec![None; target.parts.len()]).collect();
    }
    let drawn = drawn(project);
    let place = |part: usize| owners.get(part).copied().flatten().and_then(|owner| drawn.get(&owner)).copied();
    // Every part drawn at a place, so that one taken or of another kind does not hide another.
    let mut by_place: BTreeMap<(usize, Place), Vec<usize>> = BTreeMap::new();
    for part in 0..graph.parts.len() {
        if let Some(at) = place(part) {
            by_place.entry(at).or_default().push(part);
        }
    }
    let mut taken: BTreeSet<usize> = source.iter().copied().chain(targets.iter().flat_map(|target| target.parts.iter().flatten().copied())).collect();
    targets
        .iter()
        .map(|target| {
            let decided = || source.iter().zip(&target.parts).filter_map(|(&from, to)| Some((from, (*to)?)));
            let nets: BTreeMap<usize, usize> = decided()
                .flat_map(|(from, to)| graph.parts[from].pins.iter().zip(&graph.parts[to].pins))
                .filter_map(|((_, from), (_, to))| Some(((*from)?, (*to)?)))
                .collect();
            // Each decided pair drawn the same way round gives a source sheet and the offset to its copy.
            let offsets: BTreeSet<(Uuid, Place)> = decided()
                .filter_map(|(from, to)| {
                    let ((from_unit, (from_sheet, x, y)), (to_unit, (to_sheet, to_x, to_y))) = (place(from)?, place(to)?);
                    (from_unit == to_unit).then_some((from_sheet, (to_sheet, to_x - x, to_y - y)))
                })
                .collect();
            source
                .iter()
                .zip(&target.parts)
                .map(|(&from, to)| {
                    if to.is_some() {
                        return None;
                    }
                    let (unit, (sheet, x, y)) = place(from)?;
                    let (to_sheet, dx, dy) = agreed_offset(&offsets, sheet)?;
                    let mut hits: BTreeSet<usize> = by_place
                        .get(&(unit, (to_sheet, x + dx, y + dy)))
                        .into_iter()
                        .flatten()
                        .copied()
                        .filter(|&to| !taken.contains(&to) && graph.parts[to].class == graph.parts[from].class && nets_agree(graph, &nets, from, to))
                        .collect();
                    let only = hits.pop_first().filter(|_| hits.is_empty())?;
                    taken.insert(only);
                    Some(only)
                })
                .collect()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pairs on one sheet that agree give their offset; pairs that disagree, or none, give none.
    /// Pairs on another sheet do not count.
    #[test]
    fn only_an_agreed_offset_is_used() {
        let (sheet, other, copy) = (Uuid::from_u128(1), Uuid::from_u128(2), Uuid::from_u128(3));
        let agreed = BTreeSet::from([(sheet, (copy, 30, 0)), (other, (copy, 32, 0))]);
        assert_eq!(agreed_offset(&agreed, sheet), Some((copy, 30, 0)));
        let split = BTreeSet::from([(sheet, (copy, 30, 0)), (sheet, (copy, 32, 0))]);
        assert_eq!(agreed_offset(&split, sheet), None);
        assert_eq!(agreed_offset(&agreed, copy), None);
    }
}
