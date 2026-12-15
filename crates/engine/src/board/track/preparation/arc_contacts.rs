//! Resumable arc-aware contact building for a route candidate on a board with circular copper.
use super::*;
use crate::board::view::ProjectionIndex;

/// Completed physical and logical contacts of one arc-board candidate, in the node order
/// lands, tracks, vias, arcs. Each value is built once and shared by every check that needs it.
pub(super) struct Contacts {
    /// Validated pad lands of the candidate, in footprint order.
    pub(super) lands: Vec<Land>,
    /// Validated circular sweeps of the candidate's arc tracks, in arc order.
    pub(super) arcs: Vec<ArcGeometry>,
    /// Physical island identity maps.
    pub(super) copper: Copper,
    /// Physical islands' member nodes.
    pub(super) members: Vec<Vec<usize>>,
    /// Physical islands joined by direct pad contacts, keeping intentional net-tie edges apart.
    pub(super) merged: Vec<Vec<usize>>,
}

/// Bounded projection and island walk over one candidate's pads, tracks, vias and arcs. It
/// yields the same contacts as [`BoardGeometry::try_with_arcs`] builds in one call, so a
/// cooperative host can repaint and cancel between batches. Dropping it discards the work.
#[derive(Default)]
pub(super) struct Build {
    next: usize,
    /// The accepted terminal index, built on the first projection batch and kept for the rest.
    projection: ProjectionIndex,
    lands: Vec<Land>,
    arcs: Vec<ArcGeometry>,
    builder: Option<IslandBuilder>,
}

impl Build {
    /// Whether footprint projection has finished and the island walk is underway.
    pub(super) fn walking(&self) -> bool {
        self.builder.is_some()
    }

    /// Project at most 32 footprints, or advance the mixed-copper island walk by `budget`
    /// pair units, then return. Returns `Ok(None)` while work remains and the completed
    /// contacts once the walk finishes. Projection completion (material and arc validation,
    /// primitive capture) and the final grouping and direct pad join are input-sized units.
    /// Unsupported post-machining, unresolved land material or an invalid arc fails before
    /// any contact is tested, with the same message as the synchronous arc-aware geometry.
    /// `view` must be the same candidate board on every call; `budget` must be non-zero.
    pub(super) fn step(&mut self, view: BoardView<'_>, budget: usize) -> Result<Option<Contacts>, String> {
        let Some(builder) = self.builder.as_mut() else {
            if self.next == 0 {
                view.require_post_machining_support()?;
            }
            let count = budget.min(32);
            self.lands.extend(lands_from_footprints(view.footprints_batch(&mut self.projection, self.next, count)));
            self.next = self.next.saturating_add(count);
            if self.next < view.project().board.footprints.len() {
                return Ok(None);
            }
            self.lands.iter().try_for_each(Land::validate_material)?;
            self.arcs = view.arc_tracks().iter().map(ArcGeometry::from_track).collect::<Result<Vec<_>, _>>()?;
            let items = CopperItems { lands: &self.lands, tracks: view.tracks(), vias: view.vias(), arcs: view.arc_tracks() };
            self.builder = Some(IslandBuilder::with_arc_geometries(items, &self.arcs));
            return Ok(None);
        };
        if !builder.step(budget) {
            return Ok(None);
        }
        let Some(builder) = self.builder.take() else { return Ok(None) };
        let lands = std::mem::take(&mut self.lands);
        let items = CopperItems { lands: &lands, tracks: view.tracks(), vias: view.vias(), arcs: view.arc_tracks() };
        let (copper, members) = builder.finish_with_arcs(items);
        let merged = with_logical_pad_contacts(&lands, &copper, members.clone(), &DirectPadTies::capture(view));
        Ok(Some(Contacts { lands, arcs: std::mem::take(&mut self.arcs), copper, members, merged }))
    }
}
