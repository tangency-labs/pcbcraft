//! Local through-barrel witnesses over the same finished-copper geometry as track coverage.
use super::*;
use crate::board::{clearance::ObjectKind, track::Via};
use pcbcraft_geometry::planar::TOLERANCE_NM;
use std::collections::BTreeSet;

#[cfg(test)]
mod tests;

/// Failure to admit this scoped model is distinct from inability to calculate it.
pub(in crate::board) enum Failure {
    Unsupported(String),
    Unavailable(String),
}

impl From<Stop> for Failure {
    /// Keep work-limit and kernel refusals out of unsupported/topological verdicts.
    fn from(error: Stop) -> Self {
        Self::Unavailable(error.message())
    }
}

/// The physically identified pair and a single accepted signal-net owner.
pub(in crate::board) struct Legs<'a> {
    pub tracks: [&'a Track; 2],
    pub net: Uuid,
}

/// Exact, result-local identity of the finished zone piece. The source island can split after cuts.
#[derive(Debug, Serialize)]
pub struct PieceWitness {
    pub zone: Uuid,
    /// Zero-based index in this zone's captured fill.
    pub island: usize,
    /// Zero-based island of the source region after applying the modeled physical cuts.
    pub piece: usize,
    pub bounds_nm: [f64; 4],
    pub projection_bounds_nm: [f64; 4],
}

/// Evidence about one entire finished piece and the nominated annulus on the same layer.
#[derive(Debug, Serialize)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum Contact {
    PositiveArea {
        bounds_nm: [f64; 4],
        area_nm2: f64,
    },
    Separated {
        gap_nm: f64,
    },
    /// No positive-area intersection nor separation beyond the analytic tolerance was proved.
    Unproven,
}

/// Stock, plated through cuts and unsupported recess mouths captured once on the worker.
pub(in crate::board) struct LocalMaterial<'a> {
    view: BoardView<'a>,
    geometry: &'a BoardGeometry,
    stock: Regions,
    plated: Vec<Contour>,
    plated_owners: Vec<String>,
    recesses: Vec<RecessCut>,
    stack: OnceCell<Result<NpthStack, String>>,
    canceled: &'a AtomicBool,
}

impl<'a> LocalMaterial<'a> {
    /// Resolve the shared board model; no step reads the live board or rebuilds connectivity.
    pub(in crate::board) fn new(view: BoardView<'a>, geometry: &'a BoardGeometry, canceled: &'a AtomicBool) -> Result<Self, Failure> {
        let budget = Budget::new(0, Some(canceled));
        budget.sample()?;
        let (_, stock) = view.strict_stock().map_err(Stop::Unavailable)?;
        let (mut plated, mut plated_owners, mut recesses) = (Vec::new(), Vec::new(), Vec::new());
        for opening in view.plated_openings() {
            budget.sample()?;
            let opening = opening.map_err(Stop::Unavailable)?;
            plated.push(opening.contour());
            plated_owners.push(opening.object);
        }
        let plated_recesses = view.machined_recesses_for(Some(true)).map(|recess| (recess, false));
        let non_plated_recesses = view.machined_recesses_for(Some(false)).map(|recess| (recess, true));
        for (recess, non_plated) in plated_recesses.chain(non_plated_recesses) {
            budget.sample()?;
            recesses.extend(RecessCut::new(recess, non_plated));
        }
        Ok(Self { view, geometry, stock, plated, plated_owners, recesses, stack: OnceCell::new(), canceled })
    }

    /// Discover local contacts in the ordinary copper model before applying caller reference choices.
    /// More than two identities, two on one layer, non-end attachments and unsupported adjacent
    /// copper prevent identifying the two legs. Track contact uses the drilled annulus. Retained
    /// zones are not checked here, so this does not rule out filled-zone branches.
    pub(in crate::board) fn signal_legs(&self, via: &Via) -> Result<Legs<'a>, Failure> {
        let mut budget = Budget::new(MAX_PROOF_BOOLEANS, Some(self.canceled));
        let via_node = self.via_node(via)?;
        let annulus = self.intact_annulus(via, via_node, &mut budget)?;
        let land = &self.geometry.items[via_node];
        let tracks = self.view.tracks();
        let track_start = self.geometry.lands.len();
        let mut seen = BTreeSet::new();
        let mut legs = Vec::new();
        for &layer in &land.layers {
            for node in self.geometry.on_layer(land.contour.bounds(), layer, cuts::BOUND_RESERVE_NM) {
                budget.scan()?;
                let item = &self.geometry.items[node];
                if node == via_node || item.mechanical || !seen.insert(node) {
                    continue;
                }
                if let Some(arc) = item.contour.arc_geometry() {
                    // The finished annulus is contained in the nominal round land. Proving the
                    // swept copper clear of that disk can exclude an AABB-only candidate without
                    // requiring a finished arc operand or accepting an uncertain extra branch.
                    let center = (via.at.x_nm as f64, via.at.y_nm as f64);
                    let gap = arc.distance_to_point(center) - arc.half_width() - via.diameter_nm as f64 / 2.;
                    if gap.is_finite() && gap > TOLERANCE_NM {
                        continue;
                    }
                    return Err(unsupported("A circular track may contact the signal via; this check requires two straight end legs."));
                }
                let material = contour_region(&item.contour)?;
                match contact(&annulus, &material, &mut budget)? {
                    Contact::Separated { .. } => continue,
                    Contact::Unproven => return Err(unsupported("Copper near the signal annulus has ambiguous contact.")),
                    Contact::PositiveArea { .. } => (),
                }
                let Some(track) = node.checked_sub(track_start).and_then(|index| tracks.get(index)) else {
                    return Err(unsupported("Copper other than a straight track contacts the signal via."));
                };
                if track.start != via.at && track.end != via.at {
                    return Err(unsupported("A track contacts the signal via away from a centered endpoint."));
                }
                legs.push((track, node));
                if legs.len() > 2 {
                    return Err(unsupported("More than two straight tracks contact the signal via."));
                }
            }
        }
        let [(first, a), (second, b)] = legs.as_slice() else {
            return Err(unsupported("The signal via does not have two proven straight end legs."));
        };
        if first.layer == second.layer {
            return Err(unsupported("Both signal-via legs are on the same layer."));
        }
        if self.view.project().board.baseline.is_none() {
            return Err(unsupported("Apply an accepted board netlist before checking a signal-via transition."));
        }
        let mut ownership = self.ownership();
        let net = ownership.net(via_node, None, &mut budget)?.filter(|&id| self.view.zone_net_state(id) == "active");
        let Some(net) = net else { return Err(unsupported("The signal via does not have one accepted active net owner.")) };
        for node in [*a, *b] {
            if ownership.net(node, Some(net), &mut budget)? != Some(net) {
                return Err(unsupported("Both signal legs must have the same unambiguous accepted signal net as the via."));
            }
        }
        let setup = self.view.setup().ok_or_else(|| Stop::Unavailable("The captured board has no copper stack.".into()))?;
        let first_above =
            setup.copper_stack().find(|copper| copper.layer == first.layer || copper.layer == second.layer).is_some_and(|c| c.layer == first.layer);
        Ok(Legs { tracks: if first_above { [first, second] } else { [second, first] }, net })
    }

    /// The nominated via must carry its own active, accepted reference assignment, not just a
    /// net inherited from other routing. Its finished barrel must survive on the board.
    pub(in crate::board) fn return_annulus(&self, via: &Via, net: Uuid) -> Result<Regions, Failure> {
        let node = self.via_node(via)?;
        let memberships = self.geometry.material_nets(self.view);
        if !via.net_assignment.is_some_and(|assignment| assignment.net == net)
            || self.view.zone_net_state(net) != "active"
            || memberships.owners[node] != Some(net)
            || memberships.inherited_groups[node].is_some()
        {
            return Err(unsupported("The nominated return via must be assigned to the same active accepted reference net."));
        }
        self.intact_annulus(via, node, &mut Budget::new(MAX_PROOF_BOOLEANS, Some(self.canceled)))
    }

    /// Require one source-qualified finished piece with positive projection overlap, then check
    /// contact on the whole piece. The nominated positive land never contributes to this operand.
    pub(in crate::board) fn contact_on_leg(
        &self,
        fill: &Fill,
        track: &Track,
        reference: ReferenceTarget,
        annulus: &Regions,
    ) -> Result<(PieceWitness, Contact), Failure> {
        let mut budget = Budget::new(MAX_PROOF_BOOLEANS, Some(self.canceled));
        let (projected, report) = project(track, &budget, Method::ProjectedTrackCapsuleFinishedMaterial).map_err(Stop::Unavailable)?;
        let mut witness = None;
        for zone in &fill.zones {
            budget.scan()?;
            if zone.layer != reference.layer || zone.net != reference.net {
                continue;
            }
            for (island, retained) in zone.islands.iter().enumerate() {
                budget.scan()?;
                let envelope = bounds(&retained.region)?;
                if !near(report.projected_bounds_nm, envelope) || budget.boolean(&projected, &retained.region, Operation::Intersection)?.is_empty() {
                    continue;
                }
                let finished = self.finish_piece(&retained.region, envelope, reference.layer, &mut budget)?;
                for (piece, region) in finished.islands().enumerate() {
                    budget.scan()?;
                    if !near(report.projected_bounds_nm, bounds(&region)?) {
                        continue;
                    }
                    let overlap = budget.boolean(&projected, &region, Operation::Intersection)?;
                    if overlap.is_empty() {
                        continue;
                    }
                    if positive_area(&overlap)?.is_none() {
                        return Err(unsupported("A finished reference-zone piece has ambiguous overlap with the signal leg."));
                    }
                    if witness.is_some() {
                        return Err(unsupported("More than one finished reference-zone piece overlaps a signal leg."));
                    }
                    witness = Some((
                        PieceWitness { zone: zone.id, island, piece, bounds_nm: bounds(&region)?, projection_bounds_nm: bounds(&overlap)? },
                        region,
                    ));
                }
            }
        }
        let Some((piece, material)) = witness else {
            return Err(unsupported("No finished reference-zone piece overlaps a signal leg; the nominated contact is not determined."));
        };
        Ok((piece, contact(&material, annulus, &mut budget)?))
    }

    /// Clip the whole retained source region against physical cuts, not ordinary copper.
    /// A remote cut may split this piece, so the query is not cropped to the signal or return via.
    fn finish_piece(&self, retained: &Regions, envelope: [f64; 4], layer: Uuid, budget: &mut Budget<'_>) -> Result<Regions, Failure> {
        let mut result = if self.stock.covers_box(envelope).map_err(geometry_error)? {
            retained.clone()
        } else {
            budget.boolean(retained, &self.stock, Operation::Intersection)?
        };
        for cut in &self.recesses {
            budget.sample()?;
            if near(envelope, cut.mouth.bounds()) {
                budget.scan()?;
                if let Some(local) = cut.secondary_on(self.view, layer, &self.stack)
                    && !matches!(contact(&result, &contour_region(&local)?, budget)?, Contact::Separated { .. })
                {
                    return Err(unsupported("A secondary recess may affect the finished reference-zone piece."));
                }
            }
        }
        for hole in &self.plated {
            budget.sample()?;
            if result.is_empty() {
                return Ok(result);
            }
            let hole_bounds = hole.bounds();
            if near(envelope, hole_bounds) {
                budget.scan()?;
                // A clearance void can already exclude the whole bore. Only a proved
                // exclusion skips the exact cut, which may split the island far from the via.
                if result.may_intersect_box(hole_bounds).map_err(geometry_error)? {
                    result = budget.boolean(&result, &contour_region(hole)?, Operation::Difference)?;
                }
            }
        }
        for opening in self.geometry.mechanical_candidates(envelope, &[layer], cuts::BOUND_RESERVE_NM) {
            budget.scan()?;
            if !result.is_empty() {
                result = budget.boolean(&result, &contour_region(&opening.contour)?, Operation::Difference)?;
            }
        }
        Ok(result)
    }

    /// Require stock around the entire nominal land. Nearby through or secondary cuts must be
    /// proved separate from the disk; ordinary copper cannot obstruct the plated opening.
    fn intact_annulus(&self, via: &Via, node: usize, budget: &mut Budget<'_>) -> Result<Regions, Failure> {
        via.validate().map_err(Stop::Unavailable)?;
        let contour = &self.geometry.items[node].contour;
        let envelope = contour.bounds();
        if !self.stock.covers_box(envelope).map_err(geometry_error)? {
            // An empty box corner can meet a stock cut without affecting the round land.
            // A strict center-to-boundary margin proves containment without Boolean snapping
            // at tangency. The already resolved stock bounds this single boundary scan.
            budget.scan()?;
            let center = [via.at.x_nm as f64, via.at.y_nm as f64];
            let margin = self.stock.signed_point_margin_nm(center).map_err(geometry_error)?;
            if !margin.is_some_and(|margin| margin < -(via.diameter_nm as f64 / 2. + TOLERANCE_NM)) {
                return Err(unsupported("The complete round via land is not strictly inside proven board stock."));
            }
        }
        let via_name = &self.geometry.items[node].name;
        let disk = contour_region(contour)?;
        let mut bore = None;
        for (hole, owner) in self.plated.iter().zip(&self.plated_owners) {
            budget.sample()?;
            if owner == via_name {
                bore = Some(hole);
            } else {
                ensure_cut_separate(envelope, &disk, hole, budget)?;
            }
        }
        for cut in &self.recesses {
            budget.sample()?;
            ensure_cut_separate(envelope, &disk, &cut.mouth, budget)?;
        }
        for &layer in &self.geometry.items[node].layers {
            for opening in self.geometry.mechanical_candidates(envelope, &[layer], cuts::BOUND_RESERVE_NM) {
                budget.scan()?;
                ensure_cut_separate(envelope, &disk, &opening.contour, budget)?;
            }
        }
        let bore = bore.ok_or_else(|| Stop::Unavailable("The captured via's through opening is missing.".into()))?;
        let annulus = budget.boolean(&disk, &contour_region(bore)?, Operation::Difference)?;
        if positive_area(&annulus)?.is_none() || annulus.region_count() != 1 {
            return Err(unsupported("The modeled land does not form one positive-area through annulus."));
        }
        Ok(annulus)
    }

    /// Resolve by the prepared geometry's documented pad/straight-track/via source order.
    fn via_node(&self, via: &Via) -> Result<usize, Failure> {
        let view = self.view;
        let index = view.vias().binary_search_by_key(&via.id, |via| via.id).map_err(|_| Stop::Unavailable("Captured via unavailable.".into()))?;
        let node = self.geometry.lands.len() + view.tracks().len() + index;
        if self.geometry.items.get(node).is_none_or(|item| item.kind != ObjectKind::Via || item.name != via.id.to_string()) {
            return Err(Stop::Unavailable("Captured via geometry unavailable.".into()).into());
        }
        Ok(node)
    }

    /// Reuse the ordinary finished-material owner's original-group certification, not a new graph.
    fn ownership(&self) -> Ownership<'_> {
        Ownership {
            stock: &self.stock,
            plated: &self.plated,
            plated_owners: &self.plated_owners,
            recesses: &self.recesses,
            geometry: self.geometry,
            view: self.view,
            certified_groups: BTreeMap::new(),
            plated_index: OnceCell::new(),
        }
    }
}

/// Reject bore interference, including contacts too close to separate reliably.
fn ensure_cut_separate(envelope: [f64; 4], disk: &Regions, cut: &Contour, budget: &mut Budget<'_>) -> Result<(), Failure> {
    if near(envelope, cut.bounds()) {
        budget.scan()?;
        let gap = disk.material_gap_nm(&contour_region(cut)?).map_err(geometry_error)?;
        if gap.is_none_or(|gap| gap <= TOLERANCE_NM) {
            return Err(unsupported("Another drill opening or secondary recess may interfere with the via barrel or land."));
        }
    }
    Ok(())
}

/// Checked area establishes overlap; checked separation beyond tolerance establishes a gap.
/// No result from a failed Boolean or distance query is classified as boundary or separated.
fn contact(a: &Regions, b: &Regions, budget: &mut Budget<'_>) -> Checked<Contact> {
    if a.is_empty() || b.is_empty() {
        return Ok(Contact::Unproven);
    }
    // Distance uses the analytic input boundaries, not the Boolean's tolerance. Never
    // promote a known positive gap into contact because the kernel snapped a tiny crossing.
    budget.scan()?;
    match a.material_gap_nm(b).map_err(geometry_error)? {
        Some(gap_nm) if gap_nm > TOLERANCE_NM => return Ok(Contact::Separated { gap_nm }),
        Some(gap_nm) if gap_nm > 0. => return Ok(Contact::Unproven),
        None => return Ok(Contact::Unproven),
        _ => (),
    }
    if near(bounds(a)?, bounds(b)?) {
        let overlap = budget.boolean(a, b, Operation::Intersection)?;
        if let Some(area_nm2) = positive_area(&overlap)? {
            return Ok(Contact::PositiveArea { bounds_nm: bounds(&overlap)?, area_nm2 });
        }
    }
    Ok(Contact::Unproven)
}

/// Refuse an intersection whose measured area cannot be distinguished from zero.
fn positive_area(region: &Regions) -> Checked<Option<f64>> {
    let area = region.area().map_err(geometry_error)?;
    Ok((area.value_nm2 > area.error_bound_nm2.max(TOLERANCE_NM.powi(2))).then_some(area.value_nm2))
}

/// Preserve a checked analytic error in the transition's unavailable path.
fn geometry_error(error: pcbcraft_geometry::GeometryError) -> Stop {
    Stop::Unavailable(format!("Reference transition geometry: {error}"))
}

/// Preserve a scope refusal without implying a disconnection.
fn unsupported(reason: &str) -> Failure {
    Failure::Unsupported(reason.into())
}
