//! Reusable, bounded contact projection for captured route queries.
use super::*;
use crate::board::{
    track::{Copper, CopperItems, IslandBuilder, lands_from_footprints},
    work::Source,
};

/// Shared projection survives superseded pointer work; a canceled search publishes nothing.
pub(crate) struct Preparation {
    source: Source,
    phase: u8,
    next: usize,
    /// The accepted terminal index, built on the first projection batch and kept for the rest.
    projection: crate::board::view::ProjectionIndex,
    lands: Vec<Land>,
    builder: Option<IslandBuilder>,
    copper: Copper,
    members: Vec<Vec<usize>>,
    /// Validated circular sweeps of an arc board, in arc order, held until the mixed-copper
    /// island walk finishes. `None` selects the straight-copper phases.
    arcs: Option<Vec<ArcGeometry>>,
    ready: Option<Arc<ClearanceQuery>>,
    failed: Option<String>,
}
impl Preparation {
    /// Read only an already prepared query; never project geometry or wait for another builder.
    pub(crate) fn cached(&self) -> Result<Option<Arc<ClearanceQuery>>, CommandError> {
        if let Some(error) = &self.failed {
            return Err(CommandError::Unavailable(error.clone()));
        }
        Ok(self.ready.clone())
    }
    /// Capture authority without projecting pads or constructing connectivity on the caller.
    pub(crate) fn new(source: Source) -> Self {
        Self {
            source,
            phase: 0,
            next: 0,
            projection: Default::default(),
            lands: Vec::new(),
            builder: None,
            copper: Copper::default(),
            members: Vec::new(),
            arcs: None,
            ready: None,
            failed: None,
        }
    }
    /// Project at most 32 footprints or advance `budget` island work units; yield between phases.
    /// A neighbor lookup can scan and sort results for the whole board in one unit. Projection
    /// completion and final contour/class/index construction are input-sized, not time budgets.
    ///
    /// Phase 0 projects footprints and validates land material. A board without arcs then walks
    /// straight-copper islands (phase 1) and direct pad contacts (phase 2). A board with circular
    /// copper validates every arc once at the end of phase 0, walks the mixed pad, track, via and
    /// arc islands in phase 1, and then joins direct pad contacts and projects the query in one
    /// input-sized unit, publishing the same query as a synchronous arc-aware clearance query.
    /// Any failure, including an invalid arc, is retained and reported by every later call.
    pub(crate) fn step(&mut self, budget: usize) -> Result<Option<Arc<ClearanceQuery>>, CommandError> {
        if let Some(error) = &self.failed {
            return Err(CommandError::Unavailable(error.clone()));
        }
        if let Some(query) = &self.ready {
            return Ok(Some(query.clone()));
        }
        if budget == 0 {
            return Ok(None);
        }
        let view = self.source.snapshot.board_view(self.source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable".into()))?;
        match self.phase {
            0 => {
                if self.next == 0
                    && let Err(message) = view.require_post_machining_support().and_then(|()| view.require_pad_group_drc_support())
                {
                    self.failed = Some(message.clone());
                    return Err(CommandError::Unavailable(message));
                }
                self.lands.extend(lands_from_footprints(view.footprints_batch(&mut self.projection, self.next, budget.min(32))));
                self.next = self.next.saturating_add(budget.min(32));
                if self.next < self.source.snapshot.board.footprints.len() {
                    return Ok(None);
                }
                if let Err(message) = self.lands.iter().try_for_each(super::Land::validate_material) {
                    self.failed = Some(message.clone());
                    return Err(CommandError::Unavailable(message));
                }
                if view.arc_tracks().is_empty() {
                    self.builder = Some(IslandBuilder::new(&self.lands, view.tracks(), view.vias()));
                } else {
                    let arcs = match view.arc_tracks().iter().map(ArcGeometry::from_track).collect::<Result<Vec<_>, _>>() {
                        Ok(arcs) => arcs,
                        Err(message) => {
                            self.failed = Some(message.clone());
                            return Err(CommandError::Unavailable(message));
                        }
                    };
                    let items = CopperItems { lands: &self.lands, tracks: view.tracks(), vias: view.vias(), arcs: view.arc_tracks() };
                    self.builder = Some(IslandBuilder::with_arc_geometries(items, &arcs));
                    self.arcs = Some(arcs);
                }
            }
            1 => {
                if !self.builder.as_mut().is_some_and(|builder| builder.step(budget)) {
                    return Ok(None);
                }
                if self.arcs.is_some()
                    && let (Some(arcs), Some(builder)) = (self.arcs.take(), self.builder.take())
                {
                    let query = Self::arc_query(&self.source, view, builder, std::mem::take(&mut self.lands), arcs);
                    return self.adopt(query);
                }
                if let Some(builder) = self.builder.take() {
                    (self.copper, self.members) = builder.finish(&self.lands, view.tracks(), view.vias());
                }
                let ties = DirectPadTies::capture(view);
                self.builder = Some(
                    IslandBuilder::pad_contacts(&self.lands, view.tracks(), view.vias(), &self.members).with_direct_pad_ties(&self.lands, &ties),
                );
            }
            _ => {
                if !self.builder.as_mut().is_some_and(|builder| builder.step_pads(self.lands.len(), budget)) {
                    return Ok(None);
                }
                if let Some(builder) = self.builder.take() {
                    let (_, merged) = builder.finish(&self.lands, view.tracks(), view.vias());
                    let geometry = Arc::new(BoardGeometry::from_contacts(
                        view,
                        std::mem::take(&mut self.lands),
                        std::mem::take(&mut self.copper),
                        std::mem::take(&mut self.members),
                        merged,
                    ));
                    match ClearanceQuery::from_geometry(&self.source, geometry, Coverage::Complete) {
                        Ok(query) => self.ready = Some(Arc::new(query)),
                        Err(error) => {
                            self.failed = Some(error.to_string());
                            return Err(error);
                        }
                    }
                }
                return Ok(self.ready.clone());
            }
        }
        self.phase += 1;
        Ok(None)
    }

    /// Finish an arc board from its completed mixed-copper island walk: canonicalize the
    /// islands, join direct pad contacts and project contours in one input-sized unit. This is
    /// the projection [`BoardGeometry::try_with_arcs`] applies, so the query equals a
    /// synchronous one. `builder` must have finished stepping over `lands` and `arcs`, which
    /// are the validated geometries of `view`'s arc tracks in order.
    fn arc_query(
        source: &Source,
        view: BoardView<'_>,
        builder: IslandBuilder,
        lands: Vec<Land>,
        arcs: Vec<ArcGeometry>,
    ) -> Result<ClearanceQuery, CommandError> {
        let items = CopperItems { lands: &lands, tracks: view.tracks(), vias: view.vias(), arcs: view.arc_tracks() };
        let (copper, members) = builder.finish_with_arcs(items);
        let merged = with_logical_pad_contacts(&lands, &copper, members.clone(), &DirectPadTies::capture(view));
        let geometry = BoardGeometry::project_contacts(view, lands, copper, members, merged, arcs);
        ClearanceQuery::from_geometry(source, Arc::new(geometry), Coverage::Complete)
    }

    /// Retain a completed query, or the failure that every later request on this captured
    /// source reports.
    fn adopt(&mut self, query: Result<ClearanceQuery, CommandError>) -> Result<Option<Arc<ClearanceQuery>>, CommandError> {
        match query {
            Ok(query) => {
                self.ready = Some(Arc::new(query));
                Ok(self.ready.clone())
            }
            Err(error) => {
                self.failed = Some(error.to_string());
                Err(error)
            }
        }
    }
}
