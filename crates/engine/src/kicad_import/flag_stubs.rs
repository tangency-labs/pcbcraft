//! Leave out the wire stubs and labels that only led to a left-out power flag (#2129).

use super::{LabelKind, Schematic, wiring};
use pcbcraft_kicad::Point;
use std::collections::{BTreeMap, BTreeSet};

/// A sheet without the stubs of its power flags.
pub(super) struct Pruned {
    pub(super) schematic: Schematic,
    /// The remaining wires, cut where they meet.
    pub(super) segments: Vec<wiring::Segment>,
    /// How many flags led to nothing but a stub.
    pub(super) stubs: usize,
    /// How many labels were left on nothing and went too.
    pub(super) labels: usize,
}

/// Follow the wire from each point in `flags` until it meets something else, and leave that
/// stretch out. The walk stops at every point in `held` (pins, sheet pins, hierarchical labels
/// and bus entry ends), at a label, and where more than one other wire piece
/// meets, so no pin loses a connection. A label left with no wire and nothing else under it goes
/// too, unless its name still joins nets on the sheet ([`only_link`]) or a label with another name
/// shares its point, which joins the two nets. So does a junction dot that no longer has three wires.
/// No-connect marks neither stop the walk nor cut a wire: a cut there would make the mark refuse. A hierarchical label's name counts through `interfaces`.
///
/// Returns `None` when no flag led to a stub or a lone label, so the sheet stays as read.
pub(super) fn prune(
    schematic: &Schematic,
    segments: &[wiring::Segment],
    flags: &BTreeSet<Point>,
    held: &BTreeSet<Point>,
    interfaces: &[(String, Point)],
) -> Option<Pruned> {
    let labels: BTreeSet<Point> = schematic.labels.iter().map(|label| label.at).collect();
    let dots: BTreeSet<Point> = schematic.junctions.iter().map(|dot| dot.at).collect();
    let cuts: BTreeSet<Point> = held.iter().chain(&labels).chain(&dots).copied().collect();
    let mut pieces: BTreeSet<wiring::Segment> = wiring::split(segments, &cuts).into_iter().collect();
    let mut at: BTreeMap<Point, BTreeSet<Point>> = BTreeMap::new();
    for &(a, b) in &pieces {
        at.entry(a).or_default().insert(b);
        at.entry(b).or_default().insert(a);
    }
    let mut lone = BTreeSet::new();
    let mut loose_dots = BTreeSet::new();
    let mut stubs = 0;
    for &flag in flags {
        let mut here = flag;
        let mut walked = false;
        while !held.contains(&here) && !labels.contains(&here) {
            let Some(next) = at.get(&here).filter(|others| others.len() == 1).and_then(|others| others.first().copied()) else { break };
            at.remove(&here);
            if let Some(others) = at.get_mut(&next) {
                others.remove(&here);
            }
            pieces.remove(&if here < next { (here, next) } else { (next, here) });
            loose_dots.insert(here);
            (here, walked) = (next, true);
        }
        stubs += usize::from(walked);
        let left = at.get(&here).map_or(0, BTreeSet::len);
        if walked && left < 3 {
            loose_dots.insert(here);
        }
        if left == 0 && labels.contains(&here) && !held.contains(&here) {
            lone.insert(here);
        }
    }
    let mut pruned = schematic.clone();
    let mut dropped = 0;
    // One at a time, so the last label that joins two kinds of the same name stays.
    let mut index = 0;
    while let Some(label) = pruned.labels.get(index) {
        let renames = || schematic.labels.iter().any(|other| other.at == label.at && other.name != label.name);
        if lone.contains(&label.at) && !only_link(&pruned, index, interfaces) && !renames() {
            pruned.labels.remove(index);
            dropped += 1;
        } else {
            index += 1;
        }
    }
    if stubs == 0 && dropped == 0 {
        return None;
    }
    if stubs > 0 {
        pruned.junctions.retain(|dot| !loose_dots.contains(&dot.at));
    }
    Some(Pruned { schematic: pruned, segments: pieces.into_iter().collect(), stubs, labels: dropped })
}

/// Whether the global label at `index` may be all that joins a local name on its sheet to the
/// global net of that name: a local label, hierarchical label or symbol value there shares the
/// name and no other global label does. A local label never is, since every other marker of its
/// name reaches the sheet's net by itself.
fn only_link(schematic: &Schematic, index: usize, interfaces: &[(String, Point)]) -> bool {
    let Some(label) = schematic.labels.get(index).filter(|label| label.kind == LabelKind::Global) else { return false };
    let mut same = schematic.labels.iter().enumerate().filter(|(other, l)| *other != index && l.name == label.name).map(|(_, l)| l.kind);
    if same.clone().any(|kind| kind == LabelKind::Global) {
        return false;
    }
    same.next().is_some()
        || interfaces.iter().any(|(name, _)| *name == label.name)
        || schematic.symbols.iter().any(|symbol| symbol.property("Value") == Some(label.name.as_str()))
}
