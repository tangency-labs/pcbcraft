//! Resumable validation of straight-via intent over an already reconciled private candidate.
use super::{
    Error as ShapeError, Record,
    command::{contour, edge_block},
    edit::{self, Addition, Rule, RuleBlock},
    spatial::{Hit, Index, Search},
};
use crate::{
    CommandError, Project,
    board::{
        class_rules::NetRules,
        clearance::BoardGeometry,
        drc::{MoveEdge, MoveOutline, Outline},
        geometry::Contour,
        view::BoardView,
        work::Source,
    },
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

/// Work counters count visited nodes (not just returned matches) and completed setup and prune records.
#[cfg(test)]
#[derive(Default)]
pub(super) struct Work {
    pub indexed: usize,
    pub visited: usize,
    pub checked: usize,
    pub kept: usize,
    pub released: usize,
    pub swapped: bool,
}

/// Working-state entries (index nodes, outline-builder entries, attachment sites, outline paths,
/// net rules and contact geometry) freed by one release unit, the same bound as a probe unit's node visits.
const RELEASE_PER_UNIT: usize = 16;

#[cfg(test)]
thread_local! { static WORK: std::cell::RefCell<Work> = Default::default(); }

#[cfg(test)]
pub(super) fn take_work() -> Work {
    WORK.with(|count| count.take())
}

struct Probe {
    source: usize,
    island: usize,
    shape: Contour,
    search: Option<Search>,
    contacted: BTreeSet<usize>,
    members: Vec<usize>,
    clearance: i64,
    // Geometry order, followed by approved intent ID order; preserve the stable first
    // contact/spacing report independently of the spatial tree's traversal order.
    obstacles: BTreeMap<usize, f64>,
    spacing: Option<RuleBlock>,
}

/// Stages approved contours only, so a later taper is never checked against a future edit.
/// No reference to the candidate board survives independently of the private project.
pub(in crate::board) struct Regeneration {
    project: Project,
    source: Source,
    geometry: Arc<BoardGeometry>,
    /// The contact geometry's item count, fixed before its tables are released.
    items: usize,
    records: usize,
    derive_next: usize,
    sites: BTreeSet<(Uuid, Uuid)>,
    retained: Vec<Addition>,
    kept: Vec<Record>,
    indexed: usize,
    index: Index,
    /// The outline builder stays after its outline is taken: its edge index, resolved profile and
    /// union-find lists grow with the outline, so release units free them, not the completing unit.
    building_outline: Option<Box<MoveOutline>>,
    rules: Option<NetRules>,
    outline: Option<Outline>,
    clearance: i64,
    /// Search margin: the greatest class rule, raised to every indexed authored pad clearance.
    margin: i64,
    check_next: usize,
    probe: Option<Probe>,
    edge: Option<MoveEdge>,
    /// Release units that freed working state after the last check.
    released: usize,
}

impl Regeneration {
    /// Start without walking the board: derive intent and insert base envelopes in separate units.
    pub(in crate::board) fn new(project: Project, source: Source, geometry: Arc<BoardGeometry>, rules: Option<NetRules>) -> Self {
        let records = project.board.teardrops.len();
        let capacity = records.min(edit::MAX_INTENTS);
        let clearance = rules.as_ref().map_or(source.effective.values.clearance_nm, NetRules::max_clearance);
        Self {
            project,
            source,
            items: geometry.items.len(),
            geometry,
            records,
            derive_next: 0,
            sites: BTreeSet::new(),
            retained: Vec::with_capacity(capacity),
            kept: Vec::with_capacity(capacity),
            indexed: 0,
            index: Index::new(),
            building_outline: None,
            rules,
            outline: None,
            clearance,
            margin: clearance,
            check_next: 0,
            probe: None,
            edge: None,
            released: 0,
        }
    }

    /// Count completed records and keep progress monotone while a local probe is in flight.
    /// Release units are counted as they run, with one more unit outstanding until the swap.
    pub(in crate::board) fn progress(&self) -> (usize, usize) {
        let total = self.records.saturating_mul(2).saturating_add(self.items).saturating_add(2).saturating_add(self.released);
        let pruned = self.derive_next.saturating_sub(self.retained.len());
        let completed = self
            .derive_next
            .saturating_add(self.indexed)
            .saturating_add(usize::from(self.outline.is_some()))
            .saturating_add(self.check_next)
            .saturating_add(pruned)
            .saturating_add(self.released);
        (completed.min(total), total)
    }

    /// The base geometry projects pads, then tracks in board order, then vias. Use the sorted
    /// authored IDs instead of building a second map from every formatted geometry name.
    fn track_source(&self, board: BoardView<'_>, id: Uuid) -> Result<usize, CommandError> {
        let track = board
            .tracks()
            .binary_search_by_key(&id, |track| track.id)
            .map_err(|_| CommandError::NotFound("teardrop track is absent from the clearance query".into()))?;
        Ok(self.geometry.lands.len() + track)
    }

    /// Advance bounded construction and probe batches, then swap in the already-built record list.
    pub(in crate::board) fn step(&mut self, budget: usize) -> Result<bool, CommandError> {
        for _ in 0..budget {
            if self.unit()? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Free at most [`RELEASE_PER_UNIT`] working-state entries. Returns true once nothing is
    /// left to free, so the final unit's drop is one deallocation per emptied container plus
    /// the contact geometry's query index (one group per copper layer and one spanning group).
    fn release_unit(&mut self) -> bool {
        let mut left = self.index.release(RELEASE_PER_UNIT);
        if let Some(builder) = &mut self.building_outline {
            left = builder.release(left);
            if left > 0 {
                // Only emptied containers and the four-point legacy rectangle remain.
                self.building_outline = None;
            }
        }
        while left > 0 && self.sites.pop_first().is_some() {
            left -= 1;
        }
        if let Some(outline) = &mut self.outline {
            while left > 0 && outline.polygons.pop().is_some() {
                left -= 1;
            }
        }
        if let Some(rules) = &mut self.rules {
            left = rules.release(left);
        }
        // A shared geometry is only a reference count here; its owner releases its tables.
        if let Some(geometry) = Arc::get_mut(&mut self.geometry) {
            left = geometry.release(left);
        }
        #[cfg(test)]
        WORK.with_borrow_mut(|work| work.released += RELEASE_PER_UNIT - left);
        left > 0
    }

    /// A unit derives or indexes one item, visits at most 16 probe nodes/decisions, or frees at
    /// most [`RELEASE_PER_UNIT`] working-state entries after the last check.
    fn unit(&mut self) -> Result<bool, CommandError> {
        let board = self.project.board_view(self.source.target).ok_or_else(|| CommandError::NotFound("board is unavailable".into()))?;
        if self.derive_next < self.records {
            if self.derive_next == 0 {
                if self.records > edit::MAX_INTENTS {
                    return Err(CommandError::InvalidParams("too many or non-unique teardrop identities".into()));
                }
                if !self.project.board.arcs.is_empty() {
                    return Err(CommandError::InvalidParams("teardrop checking does not support boards with circular copper arcs".into()));
                }
                if board.setup().is_none() {
                    return Err(CommandError::InvalidParams("teardrops require a copper board setup".into()));
                }
            }
            // Derive from the board, then update only the disjoint continuation fields.
            let record = *board.teardrops().get(self.derive_next).ok_or_else(|| CommandError::Unavailable("teardrop record disappeared".into()))?;
            let result = record.on(self.source.target).derive(board);
            let duplicate_id = board.tracks().binary_search_by_key(&record.id, |track| track.id).is_ok()
                || board.vias().binary_search_by_key(&record.id, |via| via.id).is_ok();
            self.retain(record, result, duplicate_id)?;
            self.derive_next += 1;
            return Ok(false);
        }
        if self.retained.is_empty() || self.check_next == self.retained.len() {
            // Free the index, attachment sites and contact tables in bounded units first, so the
            // completing unit and `finish` release no whole structure at once.
            if !self.release_unit() {
                self.released += 1;
                return Ok(false);
            }
            if self.kept.len() != self.records {
                // The candidate board is already an owned copper edit; no clearance query holds a clone.
                Arc::make_mut(&mut self.project.board).teardrops = std::mem::take(&mut self.kept);
                #[cfg(test)]
                WORK.with_borrow_mut(|work| work.swapped = true);
            }
            return Ok(true);
        }
        if let Some(item) = self.geometry.items.get(self.indexed) {
            self.index.insert(&item.contour, &item.layers, self.indexed);
            self.margin = self.margin.max(item.local_clearance_nm);
            self.indexed += 1;
            #[cfg(test)]
            WORK.with_borrow_mut(|work| work.indexed += 1);
            return Ok(false);
        }
        let Some(outline) = self.outline.as_ref() else {
            let builder = self.building_outline.get_or_insert_with(|| Box::new(MoveOutline::new(board)));
            let Some(outline) = builder.step(board)? else { return Ok(false) };
            if outline.polygons.is_empty() {
                return Err(CommandError::Unavailable("teardrops require a closed Board Outline".into()));
            }
            self.outline = Some(outline);
            return Ok(false);
        };
        let addition = self.retained.get(self.check_next).ok_or_else(|| CommandError::Unavailable("teardrop addition disappeared".into()))?;
        let mut probe = match self.probe.take() {
            Some(probe) => probe,
            None => {
                let source = self.track_source(board, addition.intent.track)?;
                let item = self.geometry.items.get(source).ok_or_else(|| CommandError::Unavailable("missing teardrop clearance source".into()))?;
                let shape = contour(addition);
                let search = Search::new(&self.index, &shape, addition.copper.layer, self.margin as f64);
                Probe {
                    source,
                    island: item.island,
                    shape,
                    search: Some(search),
                    clearance: self.clearance,
                    contacted: item.intended_nets.iter().copied().collect(),
                    members: Vec::new(),
                    obstacles: BTreeMap::new(),
                    spacing: None,
                }
            }
        };
        if let Some(edge) = &mut self.edge {
            let Some(decision) = edge.step(outline, &probe.shape)? else {
                self.probe = Some(probe);
                return Ok(false);
            };
            let policy = self.rules.as_ref().map(|rules| rules.resolve(&self.project, &probe.members)).transpose()?.flatten();
            if let Some(block) = edge_block(board, policy.as_ref(), decision.outside, decision.edge) {
                return Err(blocked(addition.intent.id, block));
            }
            self.index.insert(&probe.shape, std::slice::from_ref(&addition.copper.layer), self.geometry.items.len() + self.check_next);
            self.check_next += 1;
            self.edge = None;
            return Ok(false);
        }
        if self.probe_unit(board, &mut probe)? {
            if let Some(block) = probe.spacing.take() {
                return Err(blocked(addition.intent.id, block));
            }
            self.edge = Some(MoveEdge::new(outline));
        }
        self.probe = Some(probe);
        Ok(false)
    }

    /// Recover an indexed obstacle's identity and intended membership without duplicating the
    /// board's item table. Added copper inherits its source track's island and intended nets.
    fn obstacle(&self, board: BoardView<'_>, position: usize) -> Result<Obstacle<'_>, CommandError> {
        if let Some(item) = self.geometry.items.get(position) {
            return Ok(Obstacle { source: position, layer: &item.layers, shape: item.contour.clone(), added: None });
        }
        let added_idx =
            position.checked_sub(self.geometry.items.len()).ok_or_else(|| CommandError::Unavailable("teardrop obstacle out of range".into()))?;
        let addition = self.retained.get(added_idx).ok_or_else(|| CommandError::Unavailable("teardrop obstacle disappeared".into()))?;
        Ok(Obstacle {
            source: self.track_source(board, addition.intent.track)?,
            layer: std::slice::from_ref(&addition.copper.layer),
            shape: contour(addition),
            added: Some(addition.intent.id),
        })
    }

    /// Collect all exact contacts before applying spacing. Then consume candidate decisions in
    /// identity order; physical island joins take precedence over any earlier spacing report.
    fn probe_unit(&self, board: BoardView<'_>, probe: &mut Probe) -> Result<bool, CommandError> {
        let addition = self.retained.get(self.check_next).ok_or_else(|| CommandError::Unavailable("teardrop addition disappeared".into()))?;
        let layer = addition.copper.layer;
        for _ in 0..16 {
            if let Some(search) = &mut probe.search {
                #[cfg(test)]
                WORK.with_borrow_mut(|work| work.visited += 1);
                match search.next(&self.index)? {
                    Hit::Pending => (),
                    Hit::Candidate(position) if position != probe.source => {
                        let obstacle = self.obstacle(board, position)?;
                        if obstacle.layer.contains(&layer) {
                            let item = self
                                .geometry
                                .items
                                .get(obstacle.source)
                                .ok_or_else(|| CommandError::Unavailable("missing teardrop obstacle source".into()))?;
                            let gap = probe.shape.gap(&obstacle.shape);
                            if gap <= 0. {
                                probe.contacted.extend(item.intended_nets.iter().copied());
                            }
                            if item.island != probe.island {
                                probe.obstacles.insert(position, gap);
                            }
                        }
                    }
                    Hit::Candidate(_) => (),
                    Hit::Done => {
                        probe.search = None;
                        probe.members = std::mem::take(&mut probe.contacted).into_iter().collect();
                        if let Some(rules) = &self.rules {
                            probe.clearance = rules.clearance(&probe.members);
                        }
                    }
                }
            } else if let Some((position, gap)) = probe.obstacles.pop_first() {
                #[cfg(test)]
                WORK.with_borrow_mut(|work| work.checked += 1);
                let obstacle = self.obstacle(board, position)?;
                let item =
                    self.geometry.items.get(obstacle.source).ok_or_else(|| CommandError::Unavailable("missing teardrop obstacle source".into()))?;
                // As in authoring, a net-tie bridge is spaced by its member nets' classes and an
                // authored pad clearance raises the requirement for that pad.
                let spacing = self.geometry.spacing_memberships(obstacle.source);
                let required_nm =
                    self.rules.as_ref().map_or(probe.clearance, |rules| rules.between(&probe.members, spacing)).max(item.local_clearance_nm);
                let block = |rule| RuleBlock {
                    rule,
                    other_object: obstacle.added.map_or_else(|| item.name.clone(), |id| id.to_string()),
                    required_nm,
                    actual_nm: gap,
                };
                if gap <= 0. {
                    return Err(blocked(addition.intent.id, block(Rule::ConflictingContact)));
                }
                let same_net = probe.members.len() == 1 && probe.members == item.intended_nets;
                if !same_net && too_close(&probe.shape, &obstacle.shape, gap, required_nm) && probe.spacing.is_none() {
                    probe.spacing = Some(block(Rule::CopperClearance));
                }
            } else {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Save a surviving record during derivation, not in a concentrated final rebuild.
    fn retain(&mut self, record: Record, result: Result<super::StraightCopper, ShapeError>, duplicate_id: bool) -> Result<(), CommandError> {
        let intent = record.on(self.source.target);
        match result {
            Ok(copper) => {
                if self.kept.last().is_some_and(|previous| previous.id >= record.id) {
                    return Err(CommandError::InvalidParams("too many or non-unique teardrop identities".into()));
                }
                if duplicate_id || !self.sites.insert((record.via, record.track)) {
                    return Err(CommandError::InvalidParams("duplicate teardrop attachment or copper identity".into()));
                }
                self.retained.push(Addition { intent, copper });
                self.kept.push(record);
                #[cfg(test)]
                WORK.with_borrow_mut(|work| work.kept += 1);
            }
            Err(
                ShapeError::MissingTrack
                | ShapeError::MissingVia
                | ShapeError::NotCentered
                | ShapeError::TrackTooShort
                | ShapeError::NoTaper
                | ShapeError::WidthLimit
                | ShapeError::UnrepresentableContour,
            ) => (),
            Err(error) => return Err(CommandError::InvalidParams(format!("invalid teardrop {}: {}", intent.id, super::reason_name(error)))),
        }
        Ok(())
    }

    /// Consume the validated candidate project only after the final unit completes. The working
    /// state was already released in bounded units, so this drops emptied containers only.
    pub(in crate::board) fn finish(self) -> Project {
        self.project
    }
}

struct Obstacle<'a> {
    source: usize,
    layer: &'a [Uuid],
    shape: Contour,
    added: Option<Uuid>,
}

/// Decide spacing as authoring does: on an analytic contour a gap within the contact tolerance
/// of the requirement meets it, so both paths accept or refuse the same taper.
fn too_close(probe: &Contour, obstacle: &Contour, gap: f64, required_nm: i64) -> bool {
    probe.clearance_gap(obstacle, gap, required_nm as f64) < required_nm as f64
}

/// Report the stable blocking object without publishing any candidate copper.
fn blocked(id: Uuid, block: RuleBlock) -> CommandError {
    CommandError::InvalidParams(format!(
        "teardrop {id} blocked by {} at {} (gap {} nm; required {} nm)",
        super::reason_name(block.rule),
        block.other_object,
        block.actual_nm,
        block.required_nm
    ))
}

#[cfg(test)]
mod tests {
    use super::{Contour, too_close};
    use crate::schematic::Point;
    use pcbcraft_geometry::planar::Regions;
    use std::sync::Arc;

    /// Authoring counts a gap within the contact tolerance of the requirement on an analytic
    /// contour as meeting it. The regeneration decision does the same, keeps the raw comparison
    /// between straight contours and still refuses a gap that is short by more than the tolerance.
    #[test]
    fn spacing_decision_normalizes_an_analytic_boundary_like_authoring() {
        let at = Point { x_nm: 0, y_nm: 0 };
        let taper = Contour::quadrilateral([at; 4]);
        let analytic = Contour::from_regions(Arc::new(Regions::default()), at);
        let required_nm = 200_000;
        let in_band = required_nm as f64 - 5e-7;
        assert!(!too_close(&taper, &analytic, in_band, required_nm));
        assert!(too_close(&taper, &taper, in_band, required_nm));
        assert!(too_close(&taper, &analytic, required_nm as f64 - 2e-6, required_nm));
        assert!(!too_close(&taper, &analytic, required_nm as f64, required_nm));
    }
}
