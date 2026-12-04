//! Whole-track geometric coverage by modeled finished planar material, not electrical contact.
use super::*;
use crate::board::{
    clearance::{BoardGeometry, Cached, GeometryCache, index::Tree},
    post_machining::{NpthStack, ResolvedRecess},
    reference_intent::ReferenceTarget,
    view::BoardView,
    work::Source,
};
use pcbcraft_geometry::planar::TOLERANCE_NM;
use std::{cell::OnceCell, collections::BTreeMap, sync::Arc};

#[cfg(test)]
mod tests;
pub(in crate::board) mod transition;

/// Share the current fill's preparation, or prepare/capture the same ordinary geometry on the
/// worker for an unzoned layer. A browser-decoded fill can have material but no preparation.
pub(in crate::board) fn prepare(
    source: &Source,
    fill: Option<&Fill>,
    cache: &GeometryCache,
    canceled: &AtomicBool,
) -> Result<Arc<BoardGeometry>, String> {
    let budget = Budget::new(0, Some(canceled));
    budget.sample().map_err(Stop::message)?;
    let view = source.snapshot.board_view(source.target).ok_or("Captured board unavailable.")?;
    view.require_no_teardrops()?;
    if let Some(geometry) = fill.and_then(|fill| fill.geometry.as_ref()) {
        return Ok(geometry.clone());
    }
    if let Some(geometry) = Cached::geometry(cache, &source.snapshot, source.target) {
        return Ok(geometry);
    }
    view.require_pad_group_drc_support()?;
    let geometry = BoardGeometry::cancellable_physical_islands(view, &|| budget.sample().map_err(Stop::message))?;
    budget.sample().map_err(Stop::message)?;
    let geometry = Arc::new(geometry);
    Cached::offer(cache, &source.snapshot, source.target, &geometry);
    Ok(geometry)
}

/// Reuse retained regions and proved native copper in one material operation, with through
/// openings applied first so no overlapping positive can patch a bore. A `None` fill means the
/// caller proved there are no authored zones on this layer. All inputs must share one snapshot.
pub(in crate::board) fn analyze(
    view: BoardView<'_>,
    geometry: &BoardGeometry,
    fill: Option<&Fill>,
    track: &Track,
    reference: ReferenceTarget,
    canceled: &AtomicBool,
) -> Result<Coverage, String> {
    let mut budget = Budget::new(MAX_PROOF_BOOLEANS, Some(canceled));
    let (projected, mut report) = project(track, &budget, Method::ProjectedTrackCapsuleFinishedMaterial)?;
    report.fill_basis = Some(if fill.is_some() { FillBasis::Ready } else { FillBasis::NotRequiredNoAuthoredZones });
    report.net_basis = Some(if view.project().board.baseline.is_some() { NetBasis::AcceptedBoard } else { NetBasis::LegacyLiveSchematic });
    let projection = Projection { track, region: &projected };
    match prove(view, geometry, fill, reference, projection, &mut report, &mut budget) {
        Ok(()) => Ok(report),
        Err(Stop::WorkLimit) => {
            budget.sample().map_err(Stop::message)?;
            // A completed stock/drill subtraction is proof independent of any
            // later copper candidate. The remainder is not a proved deficit.
            report.findings.retain(|finding| matches!(finding.kind, FindingKind::OutsideStock | FindingKind::DrillOpening { .. }));
            Ok(report)
        }
        Err(error) => Err(error.message()),
    }
}

/// The nominal straight capsule and its planar operand describe the same checked track.
struct Projection<'a> {
    track: &'a Track,
    region: &'a Regions,
}

/// Preserve the full mouth for through-contact and inherited ownership, but resolve the
/// widest possible section of a non-plated recess for a specific planar copper layer.
struct RecessCut {
    mouth: Contour,
    recess: ResolvedRecess,
    non_plated: bool,
}

impl RecessCut {
    /// Capture the authored mouth without requiring physical stack depth.
    fn new(recess: ResolvedRecess, non_plated: bool) -> Option<Self> {
        let diameter = recess.diameter_at_depth(0, 0)?;
        Some(Self { mouth: Contour::capsule(recess.center, recess.center, diameter as f64 / 2.), recess, non_plated })
    }

    /// Return no secondary cut when the shared stack model proves only the pilot reaches
    /// this layer. Missing depth and plated mouths remain conservative.
    fn secondary_on(&self, view: BoardView<'_>, layer: Uuid, stack: &OnceCell<Result<NpthStack, String>>) -> Option<Contour> {
        if self.non_plated
            && let Ok(stack) = stack.get_or_init(|| NpthStack::capture(view))
            && let Some(width) = stack.recess_width_on(self.recess, layer)
        {
            return (width > self.recess.pilot_nm).then(|| Contour::capsule(self.recess.center, self.recess.center, width as f64 / 2.));
        }
        Some(self.mouth.clone())
    }
}

/// Clip stock and all openings independently of copper ownership. Each disjoint physical cut
/// contributes its own deficit witness. Only query ordinary copper if enclosing retained zones
/// leave a residual in the stock outside every bore. If ordinary candidate collection hits
/// its bound, the already collected retained islands can still prove the whole residual;
/// a partial residual cannot diagnose a copper gap. Attribution cannot spend the proof budget.
fn prove(
    view: BoardView<'_>,
    geometry: &BoardGeometry,
    fill: Option<&Fill>,
    reference: ReferenceTarget,
    projection: Projection<'_>,
    report: &mut Coverage,
    budget: &mut Budget<'_>,
) -> Checked<()> {
    let Projection { track, region: projected } = projection;
    let (_, stock) = view.strict_stock().map_err(Stop::Unavailable)?;
    let outside = budget.boolean(projected, &stock, Operation::Difference)?;
    let mut inside = if outside.is_empty() { projected.clone() } else { budget.boolean(projected, &stock, Operation::Intersection)? };
    let mut any_physical_deficit = !outside.is_empty();
    let mut plated = Vec::new();
    let mut plated_owners = Vec::new();
    let mut recesses = Vec::new();
    record_deficit(report, budget, FindingKind::OutsideStock, &outside)?;
    if !inside.is_empty() {
        let envelope = bounds(&inside)?;
        // Local projection may rule out the non-plated recess at this depth, but leave
        // the full mouth available to certify groups that can contact other copper strata.
        let stack = OnceCell::new();
        let plated_recesses = view.machined_recesses_for(Some(true)).map(|recess| (recess, false));
        let non_plated_recesses = view.machined_recesses_for(Some(false)).map(|recess| (recess, true));
        for (recess, non_plated) in plated_recesses.chain(non_plated_recesses) {
            budget.sample()?;
            if let Some(cut) = RecessCut::new(recess, non_plated) {
                if near(cut.mouth.bounds(), envelope)
                    && let Some(local) = cut.secondary_on(view, reference.layer, &stack)
                    && !budget.boolean(&inside, &contour_region(&local)?, Operation::Intersection)?.is_empty()
                {
                    return Err(Stop::Unavailable("Finished-material coverage cannot resolve a secondary recess in this projection.".into()));
                }
                recesses.push(cut);
            }
        }
        // Pad drills and slots span all copper strata, even where their positive land is omitted.
        for opening in view.plated_openings() {
            budget.sample()?;
            let opening = opening.map_err(Stop::Unavailable)?;
            let contour = opening.contour();
            if near(envelope, contour.bounds()) {
                budget.scan()?;
                any_physical_deficit |= cut_opening(&mut inside, &contour, opening.object.clone(), report, budget)?;
                if inside.is_empty() {
                    break;
                }
            }
            plated.push(contour);
            plated_owners.push(opening.object);
        }
    }
    if inside.is_empty() {
        report.state = State::Uncovered;
        return budget.sample();
    }
    let envelope = bounds(&inside)?;
    for item in geometry.mechanical_candidates(envelope, &[reference.layer], cuts::BOUND_RESERVE_NM) {
        budget.scan()?;
        any_physical_deficit |= cut_opening(&mut inside, &item.contour, item.name.clone(), report, budget)?;
        if inside.is_empty() {
            report.state = State::Uncovered;
            return budget.sample();
        }
    }
    budget.sample()?;
    let zones = || fill.into_iter().flat_map(|fill| on_layer(fill, reference.layer).map(|(_, zone)| zone));
    let mut deferred = Vec::new();
    // As in the zone-only method, do not spend the proof budget on redundant partial zones
    // before a larger retained region has a chance to prove complete coverage.
    for zone in zones().filter(|zone| zone.net == reference.net) {
        for island in &zone.islands {
            budget.scan()?;
            let material = &island.region;
            let candidate = bounds(material)?;
            if !near(candidate, envelope) {
                continue;
            }
            if encloses(candidate, envelope) {
                inside = budget.boolean(&inside, material, Operation::Difference)?;
                if inside.is_empty() {
                    break;
                }
            } else {
                deferred.push(material);
            }
        }
        if inside.is_empty() {
            break;
        }
    }
    if inside.is_empty() {
        report.state = if any_physical_deficit { State::Uncovered } else { State::Covered };
        return budget.sample();
    }
    budget.sample()?;
    let (mut ordinary, ordinary_complete) = match ordinary_candidates(geometry, bounds(&inside)?, reference.layer, track, budget) {
        Ok(nodes) => (nodes, true),
        // Do not use an arbitrary prefix of ordinary copper. The deferred regions were
        // already admitted by the scan budget and can use the remaining Boolean budget.
        Err(Stop::WorkLimit) => (Vec::new(), false),
        Err(error) => return Err(error),
    };
    let mut ownership = Ownership {
        stock: &stock,
        plated: &plated,
        plated_owners: &plated_owners,
        recesses: &recesses,
        geometry,
        view,
        certified_groups: BTreeMap::new(),
        plated_index: OnceCell::new(),
    };
    // Use only accepted singleton material. A circular operand (or a circular edge in its
    // ownership proof) cannot contribute, but may turn out not to be needed. Keep the bounds
    // of the attempted contributor, not the bounds of an arc elsewhere in its contact group.
    // Keep node identities in candidate order so a contributor proved irrelevant here also
    // stays out of advisory attribution.
    let mut unresolved = Vec::new();
    for &node in &ordinary {
        if inside.is_empty() {
            break;
        }
        let item = &geometry.items[node];
        let envelope = item.contour.bounds();
        if !near(bounds(&inside)?, envelope) {
            continue;
        }
        let operand = ownership
            .net(node, Some(reference.net), budget)
            .and_then(|net| if net == Some(reference.net) { contour_region(&item.contour).map(Some) } else { Ok(None) });
        match operand {
            Ok(Some(material)) => inside = budget.boolean(&inside, &material, Operation::Difference)?,
            Ok(None) => (),
            Err(Stop::UnsupportedCircularContour) => unresolved.push((node, envelope)),
            Err(error) => return Err(error),
        }
    }
    for material in deferred {
        if inside.is_empty() {
            break;
        }
        if near(bounds(&inside)?, bounds(material)?) {
            inside = budget.boolean(&inside, material, Operation::Difference)?;
        }
    }
    budget.sample()?;
    if !ordinary_complete && !inside.is_empty() {
        return Err(Stop::WorkLimit);
    }
    if !unresolved.is_empty() && !inside.is_empty() {
        // A single enclosing box may include supported copper between separate gaps.
        // Require clearance from each actual residual piece, using the proof scan budget.
        for piece in inside.islands() {
            budget.sample()?;
            let residual = bounds(&piece)?;
            for &(_, envelope) in &unresolved {
                budget.scan()?;
                if near(residual, envelope) {
                    return Err(Stop::UnsupportedCircularContour);
                }
            }
        }
        let mut irrelevant = unresolved.into_iter().map(|(node, _)| node).peekable();
        ordinary.retain(|node| irrelevant.next_if_eq(node).is_none());
    }
    report.state = if inside.is_empty() && !any_physical_deficit { State::Covered } else { State::Uncovered };
    if !inside.is_empty() {
        append_findings(report, budget, FindingKind::MissingExpected, &inside)?;
        let mut advisory = Budget::new(MAX_EVIDENCE_BOOLEANS, budget.canceled);
        match attribute(&inside, &mut ownership, ordinary, zones(), reference, report, &mut advisory) {
            Ok(()) => (),
            Err(Stop::WorkLimit) => report.evidence_truncated = true,
            Err(error) => return Err(error),
        }
    }
    budget.sample()
}

/// Collect ordinary candidates in stable order under the shared scan bound. A failed
/// collection has no usable prefix for coverage or attribution. A circular stroke proved
/// clear of the entire nominal capsule cannot affect any of its clipped subsets, but may
/// still affect inherited ownership of other local candidates in the original graph.
fn ordinary_candidates(geometry: &BoardGeometry, envelope: [f64; 4], layer: Uuid, track: &Track, budget: &mut Budget<'_>) -> Checked<Vec<usize>> {
    let mut ordinary = Vec::new();
    for node in geometry.on_layer(envelope, layer, cuts::BOUND_RESERVE_NM) {
        let item = &geometry.items[node];
        if !item.mechanical {
            budget.scan()?;
            if barrel_only(geometry, node) {
                continue;
            }
            if let Some(arc) = item.contour.arc_geometry() {
                let gap = arc.distance_to_segment(track.start, track.end) - arc.half_width() - track.width_nm as f64 / 2.;
                if gap.is_finite() && gap > TOLERANCE_NM {
                    continue;
                }
            }
            ordinary.push(node);
        }
    }
    Ok(ordinary)
}

/// Attribute only the proved residual; an unknown contributor never counts as a wrong net.
fn attribute<'a>(
    missing: &Regions,
    ownership: &mut Ownership<'_>,
    ordinary: Vec<usize>,
    zones: impl Iterator<Item = &'a ZoneFill>,
    reference: ReferenceTarget,
    report: &mut Coverage,
    budget: &mut Budget<'_>,
) -> Checked<()> {
    let envelope = bounds(missing)?;
    for zone in zones.filter(|zone| zone.net != reference.net) {
        for island in &zone.islands {
            budget.scan()?;
            if near(envelope, bounds(&island.region)?) {
                let overlap = budget.boolean(missing, &island.region, Operation::Intersection)?;
                append_findings(report, budget, FindingKind::WrongNet { net: zone.net, zone: zone.id }, &overlap)?;
            }
        }
    }
    for node in ordinary {
        budget.scan()?;
        let item = &ownership.geometry.items[node];
        if near(envelope, item.contour.bounds()) {
            match attribute_conductor(missing, ownership, node, reference.net, report, budget) {
                Ok(()) => (),
                Err(Stop::UnsupportedCircularContour) => report.evidence_truncated = true,
                Err(error) => return Err(error),
            }
        }
    }
    Ok(())
}

/// Attribute one local conductor only after its overlap and ownership are both supported.
/// A circular operand can be refused here or deeper in inherited ownership certification.
fn attribute_conductor(
    missing: &Regions,
    ownership: &mut Ownership<'_>,
    node: usize,
    expected: Uuid,
    report: &mut Coverage,
    budget: &mut Budget<'_>,
) -> Checked<()> {
    let item = &ownership.geometry.items[node];
    let overlap = budget.boolean(missing, &contour_region(&item.contour)?, Operation::Intersection)?;
    if overlap.is_empty() {
        return Ok(());
    }
    let net = ownership.net(node, None, budget)?;
    if net == Some(expected) {
        return Ok(());
    }
    let object = item.name.clone();
    let kind = match net {
        Some(net) => FindingKind::WrongNetCopper { net, object },
        None => FindingKind::UnresolvedCopper { object },
    };
    append_findings(report, budget, kind, &overlap)
}

/// Only the pad resolver can tell a barrel proxy from real planar copper at this index.
fn barrel_only(geometry: &BoardGeometry, node: usize) -> bool {
    geometry.lands.get(node).is_some_and(|land| land.barrel_only)
}

/// Accepted ordinary intent plus a conservative check on its original contact groups. This does
/// not infer new edges or create a second graph. If any affected vertex or edge loses its proof,
/// the inherited group cannot provide material ownership; intrinsic pad/via intent is distinct.
struct Ownership<'a> {
    stock: &'a Regions,
    plated: &'a [Contour],
    plated_owners: &'a [String],
    recesses: &'a [RecessCut],
    geometry: &'a BoardGeometry,
    view: BoardView<'a>,
    certified_groups: BTreeMap<usize, GroupCertificate>,
    plated_index: OnceCell<Tree>,
}

/// Immutable outcome of checking a group's inherited ownership. Transient failures do not
/// belong in this cache; an unsupported circular edge must not be retried for every member.
#[derive(Clone, Copy)]
enum GroupCertificate {
    Intact(bool),
    UnsupportedCircular,
}

impl Ownership<'_> {
    /// In the proof stage, skip work on nonmatching contributors. Advisory attribution can
    /// request any known owner, and then uses exactly the same topology and membership policy.
    fn net(&mut self, node: usize, expected: Option<Uuid>, budget: &mut Budget<'_>) -> Checked<Option<Uuid>> {
        let nets = self.geometry.material_nets(self.view);
        let net = nets.owners[node];
        if net.is_none() || expected.is_some_and(|expected| net != Some(expected)) {
            return Ok(None);
        }
        if let Some(group) = nets.inherited_groups[node] {
            let certificate = if let Some(&certificate) = self.certified_groups.get(&group) {
                certificate
            } else {
                let certificate = match self.group_intact(group, budget) {
                    Ok(intact) => GroupCertificate::Intact(intact),
                    Err(Stop::UnsupportedCircularContour) => GroupCertificate::UnsupportedCircular,
                    Err(error) => return Err(error),
                };
                self.certified_groups.insert(group, certificate);
                certificate
            };
            match certificate {
                GroupCertificate::Intact(true) => (),
                GroupCertificate::Intact(false) => return Ok(None),
                GroupCertificate::UnsupportedCircular => return Err(Stop::UnsupportedCircularContour),
            }
        }
        Ok(net)
    }

    /// Compare affected members/contacts to the pre-cut input. Positive-area surviving contact
    /// suffices; if a cut leaves only tangency or unsupported geometry, do not certify it.
    fn group_intact(&self, group: usize, budget: &mut Budget<'_>) -> Checked<bool> {
        let members = &self.geometry.members[group];
        for &node in members {
            budget.scan()?;
            let item = &self.geometry.items[node];
            let envelope = item.contour.bounds();
            let proxy = barrel_only(self.geometry, node);
            let cut_tolerance = if proxy { TOLERANCE_NM } else { 0. };
            for cut in self.recesses {
                budget.scan()?;
                if near(envelope, cut.mouth.bounds()) && item.contour.gap(&cut.mouth) <= cut_tolerance {
                    return Ok(false);
                }
            }
            let index = self.plated_index.get_or_init(|| Tree::new(self.plated.iter().map(Contour::bounds).collect()));
            let openings = index.candidates(envelope, cuts::BOUND_RESERVE_NM);
            for opening in self.geometry.mechanical_candidates(envelope, &item.layers, cuts::BOUND_RESERVE_NM) {
                budget.scan()?;
                if item.contour.gap(&opening.contour) <= cut_tolerance {
                    // A mechanical cut makes membership potentially layer-dependent; do
                    // not re-solve the contact graph for that group in this bounded method.
                    return Ok(false);
                }
            }
            if proxy {
                if !self.barrel_proxy_intact(node, members, &openings, budget)? {
                    return Ok(false);
                }
                continue;
            }
            let needs_stock = !self.stock.covers_box(envelope).map_err(|error| Stop::Unavailable(error.to_string()))?;
            if !needs_stock && openings.is_empty() {
                continue;
            }
            let original = contour_region(&item.contour)?;
            if needs_stock && !budget.boolean(&original, self.stock, Operation::Difference)?.is_empty() {
                // In particular, stock can remove a plated barrel without visibly splitting
                // any of its lands. Never certify existing through joins on clipped stock.
                return Ok(false);
            }
            let mut intersecting_openings: Vec<&Contour> = Vec::new();
            let mut remaining = original.clone();
            for opening in openings {
                budget.scan()?;
                let hole = &self.plated[opening];
                if !item.contour.touches(hole) {
                    continue;
                }
                // Overlapping plated bores can destroy the original through-join even
                // when the remaining planar land is connected. This check has no shared
                // barrel model for intersecting bores, so do not certify the inherited net.
                for previous in &intersecting_openings {
                    budget.scan()?;
                    if previous.touches(hole) {
                        return Ok(false);
                    }
                }
                intersecting_openings.push(hole);
                remaining = budget.boolean(&remaining, &contour_region(hole)?, Operation::Difference)?;
                if remaining.is_empty() {
                    return Ok(false);
                }
            }
            if remaining.region_count() != original.region_count() {
                return Ok(false);
            }
            if remaining == original {
                continue;
            }
            // Look for original local edges, not a second pass over the whole group for
            // every cut member. Sorted membership comes from the existing contact graph.
            for other in self.geometry.contact_candidates(envelope, &item.layers, cuts::BOUND_RESERVE_NM) {
                budget.scan()?;
                if node == other || members.binary_search(&other).is_err() {
                    continue;
                }
                let other = &self.geometry.items[other];
                if !item.contour.touches(&other.contour) {
                    continue;
                }
                // Every plated opening reaches both members on every shared layer. If an
                // overlap survives the already cut operand, it is also outside the other
                // member's through cuts. Secondary operations and stock were refused above.
                let contact = budget.boolean(&remaining, &contour_region(&other.contour)?, Operation::Intersection)?;
                if contact.is_empty() {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    /// A proxy needs its own unchanged barrel and no same-layer contact that would require
    /// a barrel-to-copper proof. The pre-cut graph supplies only the pad's through join.
    fn barrel_proxy_intact(&self, node: usize, members: &[usize], openings: &[usize], budget: &mut Budget<'_>) -> Checked<bool> {
        let item = &self.geometry.items[node];
        let envelope = item.contour.bounds();
        if !self.stock.covers_box(envelope).map_err(|error| Stop::Unavailable(error.to_string()))? {
            let land = &self.geometry.lands[node];
            let center = [land.center.x_nm as f64, land.center.y_nm as f64];
            let margin = self.stock.signed_point_margin_nm(center).map_err(|error| Stop::Unavailable(error.to_string()))?;
            if !margin.is_some_and(|margin| margin < -(item.contour.radius + TOLERANCE_NM)) {
                return Ok(false);
            }
        }
        let mut own = false;
        for &opening in openings {
            budget.scan()?;
            let hole = &self.plated[opening];
            if self.plated_owners[opening] == item.name && *hole == item.contour && !own {
                own = true;
            } else if item.contour.gap(hole) <= TOLERANCE_NM {
                return Ok(false);
            }
        }
        if !own {
            return Ok(false);
        }
        for other in self.geometry.contact_candidates(envelope, &item.layers, cuts::BOUND_RESERVE_NM) {
            budget.scan()?;
            if other != node && members.binary_search(&other).is_ok() && item.contour.touches(&self.geometry.items[other].contour) {
                return Ok(false);
            }
        }
        Ok(true)
    }
}

/// Subtract only the new contribution of this cut. An overlapping later opening can neither
/// erase the earlier witness nor count the same deficit twice.
fn cut_opening(inside: &mut Regions, contour: &Contour, object: String, report: &mut Coverage, budget: &mut Budget<'_>) -> Checked<bool> {
    let opening = contour_region(contour)?;
    let removed = budget.boolean(inside, &opening, Operation::Intersection)?;
    if removed.is_empty() {
        return Ok(false);
    }
    *inside = budget.boolean(inside, &opening, Operation::Difference)?;
    record_deficit(report, budget, FindingKind::DrillOpening { object }, &removed)?;
    Ok(true)
}

/// One physical deficit contributes to both generic absence and specific physical attribution.
fn record_deficit(report: &mut Coverage, budget: &Budget<'_>, cause: FindingKind, missing: &Regions) -> Checked<()> {
    append_findings(report, budget, FindingKind::MissingExpected, missing)?;
    append_findings(report, budget, cause, missing)
}

/// Share the board-coordinate contour adapter. No clearance reserve is applied to the material.
fn contour_region(contour: &Contour) -> Checked<Regions> {
    if contour.arc_geometry().is_some() {
        return Err(Stop::UnsupportedCircularContour);
    }
    super::super::region(contour, 0).map_err(Stop::Unavailable)
}

/// Overinclusive shortlisting; only the checked Boolean computes the exact deficit.
fn near(a: [f64; 4], b: [f64; 4]) -> bool {
    cuts::near(a, b, cuts::BOUND_RESERVE_NM)
}
