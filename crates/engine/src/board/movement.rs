//! One immutable source and atomic translation for an explicit mixed board selection.
use super::{clipboard::BoardSelection, drawing::Drawings, view::BoardTarget};
use crate::{CommandError, HistoryEntry, Project, Session, schematic::Point};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

mod nudge;
pub use nudge::{ContactPreview, TrackDrag};
mod segment;
pub use segment::{dragged_ends, track_projection};

/// Translate selected footprints, graphics, zones, tracks, arcs and vias in one revision-checked edit.
pub const MOVE_ITEMS: &str = "pcb.move_items";

/// The optional canvas-nudge mode of [`MOVE_ITEMS`], declared beside the command it extends.
pub(crate) const PRESERVE_CONTACTS: crate::Param = crate::Param {
    name: "preserve_contacts",
    required: false,
    kind: crate::ParamKind::CreateBoard,
    summary: "On boards with linear copper, reshape attached track legs and refuse a move that would break a direct pad, track or via contact; zone fills are not checked",
};

/// Immutable geometry authority for a translation preview. Pad contacts are captured once;
/// previews are disposable and do not certify copper validity or publish history.
#[derive(Debug)]
pub struct MovePlan {
    source: Arc<Project>,
    target: BoardTarget,
    items: BoardSelection,
    carried: BTreeMap<Uuid, (bool, bool)>,
    /// Stationary-track index for contact-preserving reshapes, built once on first use so a
    /// preview at each pointer step does not rebuild it.
    stationary: std::sync::OnceLock<Result<nudge::StationaryTracks, String>>,
}
/// Report invalid group geometry without changing source authority.
fn invalid(message: impl ToString) -> CommandError {
    CommandError::InvalidParams(message.to_string())
}
impl MovePlan {
    /// Capture existing IDs on the explicit board and refuse empty, foreign or locked targets.
    /// Teardrop intents block moves, and so does a circular track that ends on a pad of a
    /// selected footprint: pads carry straight track ends only.
    pub fn new(source: Arc<Project>, target: BoardTarget, items: BoardSelection) -> Result<Self, CommandError> {
        let view = source.board_view(target).ok_or_else(|| invalid("Unknown board move target."))?;
        view.require_no_teardrops().map_err(CommandError::Unavailable)?;
        if items.is_empty()
            || view.drawings().iter().filter(|d| items.drawings.contains(&d.id)).count() != items.drawings.len()
            || view.zones().iter().filter(|z| items.zones.contains(&z.id)).count() != items.zones.len()
            || view.tracks().iter().filter(|t| items.tracks.contains(&t.id)).count() != items.tracks.len()
            || view.vias().iter().filter(|v| items.vias.contains(&v.id)).count() != items.vias.len()
            || view.arc_tracks().iter().filter(|a| items.arcs.contains(&a.id)).count() != items.arcs.len()
        {
            return Err(invalid("Select existing objects on this board to move."));
        }
        super::transform::require_unlocked_placements(&source, items.footprints.iter().map(|id| view.placement(id))).map_err(
            |error| match error {
                // A missing footprint uses the same invalid-selection error as other missing move targets.
                CommandError::NotFound(_) => invalid("Select existing objects on this board to move."),
                error => error,
            },
        )?;
        view.require_no_attached_arcs(&items.footprints).map_err(invalid)?;
        let carried = super::track::carried_ends(view, &items.footprints);
        if view.tracks().iter().any(|t| t.locked && (items.tracks.contains(&t.id) || carried.contains_key(&t.id)))
            || view.vias().iter().any(|v| v.locked && items.vias.contains(&v.id))
        {
            return Err(invalid("Unlock the affected copper before moving this selection."));
        }
        if let Some(tied) = view.zones().iter().find(|z| items.zones.contains(&z.id) && z.outline_tie.is_some()) {
            let outline = view.authored_outline();
            let owners = view.footprint_exterior_owners();
            let has_outline = !outline.is_empty() || !owners.is_empty();
            let outline_moves = outline.iter().all(|d| items.drawings.contains(&d.id)) && owners.iter().all(|id| items.footprints.contains(id));
            if !has_outline || !outline_moves {
                return Err(invalid(format!(
                    "Zone {} is tied to the Board Outline. Break the outline tie in Properties before moving it independently.",
                    tied.id
                )));
            }
        }
        Ok(Self { source, target, items, carried, stationary: std::sync::OnceLock::new() })
    }
    /// Translate from the original coordinates, never from a previous preview. Selected tracks
    /// move rigidly once; unselected track ends on selected pads follow the existing carry policy.
    /// Out-of-range coordinates refuse the whole disposable candidate.
    pub fn at(&self, delta: Point) -> Result<Arc<Project>, CommandError> {
        self.finish_preview(self.translated(delta)?, false)
    }
    /// Translate only the explicit selection. The profile may be temporarily invalid until
    /// dimension followers (including their footprint cutouts) reach their final positions.
    fn translated(&self, delta: Point) -> Result<Arc<Project>, CommandError> {
        if delta == (Point { x_nm: 0, y_nm: 0 }) {
            return Ok(self.source.clone());
        }
        let shift = |p: Point| -> Result<Point, CommandError> {
            let x_nm = p.x_nm.checked_add(delta.x_nm).ok_or_else(|| invalid("Move is outside the coordinate range."))?;
            let y_nm = p.y_nm.checked_add(delta.y_nm).ok_or_else(|| invalid("Move is outside the coordinate range."))?;
            let p = Point { x_nm, y_nm };
            if !crate::wire::valid_point(&p) {
                return Err(invalid("Move is outside the coordinate range."));
            }
            Ok(p)
        };
        let mut next = self.source.as_ref().clone();
        let drawings = if self.items.drawings.is_empty() {
            None
        } else {
            let view = self.source.board_view(self.target).ok_or_else(|| invalid("Board is unavailable."))?;
            let mut data = Drawings::capture(view);
            for d in data.items.iter_mut().filter(|d| self.items.drawings.contains(&d.id)) {
                d.points = d.points.iter().copied().map(shift).collect::<Result<_, _>>()?;
                for arc in &mut d.arcs {
                    arc.center = shift(arc.center)?;
                }
            }
            Some(data)
        };
        let board = Arc::make_mut(&mut next.board);
        for f in board.footprints.iter_mut().filter(|f| self.items.footprints.contains(&format!("footprint-{}", f.id))) {
            let at = shift(Point { x_nm: f.x_nm, y_nm: f.y_nm })?;
            (f.x_nm, f.y_nm) = (at.x_nm, at.y_nm);
        }
        if let Some(drawings) = drawings {
            board.drawings = Some(drawings);
            board.outline = None;
        }
        for z in board.zones.iter_mut().filter(|z| self.items.zones.contains(&z.id)) {
            for point in z.points.iter_mut().chain(z.holes.iter_mut().flatten()) {
                *point = shift(*point)?;
            }
        }
        for t in &mut board.tracks {
            let selected = self.items.tracks.contains(&t.id);
            let (start, end) = self.carried.get(&t.id).copied().unwrap_or_default();
            if selected || start {
                t.start = shift(t.start)?;
            }
            if selected || end {
                t.end = shift(t.end)?;
            }
        }
        for v in board.vias.iter_mut().filter(|v| self.items.vias.contains(&v.id)) {
            v.at = shift(v.at)?;
        }
        for a in board.arcs.iter_mut().filter(|a| self.items.arcs.contains(&a.id)) {
            a.center = shift(a.center)?;
            a.start = shift(a.start)?;
            a.end = shift(a.end)?;
        }
        Ok(Arc::new(next))
    }
    /// Disposable preview of the contact-preserving move (`preserve_contacts`): [`Self::at`]
    /// plus the attached track legs reshaped as the committed command would reshape them. A
    /// selection without tracks or vias, or a zero delta, previews exactly like [`Self::at`].
    /// The preview does not check detachment, locks or shorts; the command still does.
    pub fn connected_at(&self, delta: Point) -> Result<Arc<Project>, CommandError> {
        self.finish_preview(self.translated_with_contacts(delta)?, false)
    }
    /// Translate the explicit selection and reshape attached track legs for `preserve_contacts`.
    /// Like [`Self::translated`], the returned profile may remain unfinished until followers move.
    fn translated_with_contacts(&self, delta: Point) -> Result<Arc<Project>, CommandError> {
        let candidate = self.translated(delta)?;
        if Arc::ptr_eq(&candidate, &self.source) || self.items.tracks.is_empty() && self.items.vias.is_empty() {
            return Ok(candidate);
        }
        let mut next = Arc::unwrap_or_clone(candidate);
        self.reshape_tracks(&mut next, delta)?;
        Ok(Arc::new(next))
    }
    /// Preview the complete drag, moving dimension followers before synchronizing tied planes.
    /// Use this entry point when followers may be needed to keep a tied Board Outline valid.
    pub fn followed_at(&self, delta: Point, preserve_contacts: bool) -> Result<Arc<Project>, CommandError> {
        let translated = if preserve_contacts { self.translated_with_contacts(delta)? } else { self.translated(delta)? };
        self.followed(translated)
    }
    /// A preview from [`Self::at`] or [`Self::connected_at`] with the parts that follow the
    /// selection to keep driving dimensions (see `relations::follow`) and their track ends, placed
    /// as the committed move places them. On a board with outline-tied planes where followers are
    /// needed to keep the outline valid, call [`Self::followed_at`] instead so tied-plane sync
    /// runs after followers move. An error is the refusal the command would give.
    pub fn followed(&self, shown: Arc<Project>) -> Result<Arc<Project>, CommandError> {
        self.finish_preview(shown, true)
    }
    /// Optionally move dimension followers on `shown` and then synchronize outline-tied zones.
    fn finish_preview(&self, shown: Arc<Project>, follow: bool) -> Result<Arc<Project>, CommandError> {
        if Arc::ptr_eq(&shown, &self.source) {
            return Ok(shown);
        }
        let mut next = Arc::unwrap_or_clone(shown);
        if follow {
            self.follow_selection(&mut next)?;
        }
        super::plane_zone::sync_tied_zones(&self.source, &mut next)?;
        Ok(Arc::new(next))
    }
    /// Move the parts that follow the selection in `next`, a candidate of this plan, and bring the
    /// track ends that sat on their pads in the source with them. Ownership comes from the source:
    /// an end the selection already moved (a selected track, or an end on a selected pad) is not
    /// moved again, and an end that only reached a follower's pad by the move does not follow it.
    /// Refuses when a circular track ended on a follower's pad in the source.
    /// Returns the follower footprint IDs and the tracks whose ends followed them.
    fn follow_selection(&self, next: &mut Project) -> Result<(BTreeSet<String>, BTreeSet<Uuid>), CommandError> {
        if next.board.relations.is_none() {
            return Ok(Default::default());
        }
        let fixed = self.items.footprints.iter().filter_map(|id| crate::schematic::wiring::parse_id(id, "footprint-")).collect();
        let placed = next.clone();
        let followers: BTreeSet<String> =
            super::relations::follow(&self.source, next, &fixed)?.into_iter().map(|id| format!("footprint-{id}")).collect();
        if followers.is_empty() {
            return Ok((followers, BTreeSet::new()));
        }
        let view = self.source.board_view(self.target).ok_or_else(|| invalid("Board is unavailable."))?;
        view.require_no_attached_arcs(&followers).map_err(invalid)?;
        let owned = super::track::carried_ends(view, &followers);
        let dragged = super::track::install_carried_tracks(&placed, next, &followers)?;
        let tracks = &mut Arc::make_mut(&mut next.board).tracks;
        let mut followed = BTreeSet::new();
        for track in &dragged.tracks {
            let (Ok(index), Ok(old)) =
                (tracks.binary_search_by_key(&track.id, |t| t.id), placed.board.tracks.binary_search_by_key(&track.id, |t| t.id))
            else {
                continue;
            };
            let old = &placed.board.tracks[old];
            let selected = self.items.tracks.contains(&track.id);
            let (start, end) = owned.get(&track.id).copied().unwrap_or_default();
            let (carried_start, carried_end) = self.carried.get(&track.id).copied().unwrap_or_default();
            if !start || carried_start || selected {
                tracks[index].start = old.start;
            }
            if !end || carried_end || selected {
                tracks[index].end = old.end;
            }
            if tracks[index] != *old {
                followed.insert(track.id);
            }
        }
        Ok((followers, followed))
    }
}
/// The original undo entry of successive canvas nudge steps. Kept by the input owner;
/// the session still checks revision and undo-tip identity on every attempted repeat.
/// Board nudges and schematic arrow nudges (`schematic.move_items`) share it.
#[derive(Debug)]
pub struct NudgeBurst {
    origin: Arc<Project>,
    revision: u64,
}

impl NudgeBurst {
    /// Apply the ordinary board move (or reference-offset) command, or the schematic group move,
    /// extending only this burst's exact undo tip. Keep the original below the history bound,
    /// even when a repeat is refused. Any other command is refused without applying it.
    pub fn step(state: &mut Option<Self>, session: &mut Session, command: &str, params: &Value) -> Result<u64, CommandError> {
        if !matches!(command, MOVE_ITEMS | crate::SET_FOOTPRINT_REFERENCE_OFFSET | crate::MOVE_ITEMS) {
            return Err(invalid("Not a nudge command."));
        }
        let before = session.revision();
        let origin = if let Some(burst) = state.take()
            && burst.revision == before
            && session.redo.is_empty()
            && matches!(session.undo.last(), Some(HistoryEntry::Project(Some(tip), _, _)) if Arc::ptr_eq(tip, &burst.origin))
        {
            session.undo.pop()
        } else {
            None
        };
        let continued = origin.is_some();
        let result = session.apply(command, params);
        let changed = session.revision() != before;
        if let Some(origin) = origin {
            if changed {
                session.undo.pop();
            }
            session.undo.push(origin);
        }
        if (changed || continued)
            && let Some(HistoryEntry::Project(Some(origin), _, _)) = session.undo.last()
        {
            *state = Some(Self { origin: origin.clone(), revision: session.revision() });
        }
        result
    }
}

/// Whether `params` ask [`MOVE_ITEMS`] for a contact-preserving move of tracks and vias only:
/// `preserve_contacts` is true and every other selection kind is absent or empty. Only the JSON
/// shape is inspected, so this stays cheap on the input thread; the move itself still parses and
/// refuses the selection exactly as the synchronous command does. Such moves are prepared off
/// the input path through the copper-edit job; selections with footprints, graphics, zones or
/// arcs, and rigid moves, stay on the synchronous command.
pub(crate) fn is_copper_contact_move(command: &str, params: &Value) -> bool {
    command == MOVE_ITEMS
        && params["preserve_contacts"].as_bool() == Some(true)
        && params["items"].as_object().is_some_and(|items| {
            items.iter().all(|(kind, ids)| matches!(kind.as_str(), "tracks" | "vias") || ids.as_array().is_some_and(Vec::is_empty))
        })
}

/// The validated candidate of a [`MOVE_ITEMS`] edit against `source`, and the footprints it
/// moves (the selection and the parts that follow it to keep driving dimensions, see
/// `relations::follow`), or `None` when the move changes nothing. Shared by the synchronous command and the
/// prepared copper-edit job so both publish the same document and refuse with the same errors:
/// locked geometry, detached contacts (with `preserve_contacts`), shorts, out-of-range points
/// and invalid references. Reads only `source`; the caller checks the revision and publishes.
pub(crate) fn move_candidate(source: &Arc<Project>, params: &Value) -> Result<Option<(Project, BTreeSet<String>)>, CommandError> {
    let target = source.resolve_board(params["board"].as_str())?;
    let items = BoardSelection::parse(&params["items"]).ok_or_else(|| invalid("Invalid board selection."))?;
    let delta = Point {
        x_nm: params["dx_nm"].as_i64().ok_or_else(|| invalid("Invalid X displacement."))?,
        y_nm: params["dy_nm"].as_i64().ok_or_else(|| invalid("Invalid Y displacement."))?,
    };
    let preserve_contacts = params["preserve_contacts"].as_bool() == Some(true);
    if preserve_contacts {
        // The nudge contact checker covers pads, straight tracks and vias, not arcs.
        let view = source.board_view(target).ok_or_else(|| invalid("Board is unavailable."))?;
        view.require_linear_copper().map_err(CommandError::Unavailable)?;
    }
    let plan = MovePlan::new(source.clone(), target, items)?;
    let candidate = plan.translated(delta)?;
    if Arc::ptr_eq(&candidate, source) {
        return Ok(None);
    }
    let mut next = Arc::unwrap_or_clone(candidate);
    let reshaped = if preserve_contacts { plan.reshape_tracks(&mut next, delta)? } else { BTreeSet::new() };
    if preserve_contacts && next.board == source.board {
        return Ok(None);
    }
    let (followers, followed) = plan.follow_selection(&mut next)?;
    super::plane_zone::sync_tied_zones(source, &mut next)?;
    let mut footprints = plan.items.footprints.clone();
    footprints.extend(followers);
    let (mut tracks, mut vias) = (next.board.tracks.clone(), next.board.vias.clone());
    super::track::validate(&next, &mut tracks, &mut vias).map_err(invalid)?;
    super::arc::validate(&next, &next.board.arcs).map_err(invalid)?;
    super::track::protect_locked(source, &next)?;
    let affected: BTreeSet<_> = plan
        .items
        .tracks
        .union(&plan.items.vias)
        .copied()
        .chain(plan.items.arcs.iter().copied())
        .chain(plan.carried.keys().copied())
        .chain(reshaped)
        .chain(followed)
        .collect();
    if preserve_contacts && (!affected.is_empty() || !footprints.is_empty()) {
        let before = source.board_view(target).ok_or_else(|| invalid("Board is unavailable."))?;
        let after = next.board_view(target).ok_or_else(|| invalid("Board is unavailable."))?;
        if super::track::loses_contact(before, after, &affected, &footprints) {
            return Err(invalid("This move would detach existing copper. Move the anchor with the selection or choose a different direction."));
        }
    }
    if (!affected.is_empty() || !footprints.is_empty())
        && let Some(join) = super::track::short_for_copper_edit(&next, &affected, &footprints).map_err(invalid)?
    {
        return Err(join.refuse(|a, b| format!("This move would connect nets {a} and {b}."), &Default::default()));
    }
    {
        let board = Arc::make_mut(&mut next.board);
        board.tracks = tracks;
        board.vias = vias;
    }
    let next = crate::clipboard::validate_candidate(next)?;
    Ok(Some((next, footprints)))
}

impl Session {
    /// Rebuild against the requested revision and validate the complete translated candidate,
    /// including locked geometry, references and shorts, before one shared history publication.
    /// A contact-preserving copper-only move ([`is_copper_contact_move`]) is dispatched to the
    /// prepared copper path instead, which builds its candidate through the same [`move_candidate`].
    pub(crate) fn move_board_items(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let source = self.snapshot().ok_or_else(|| invalid("No project is open."))?;
        let Some((next, footprints)) = move_candidate(&source, params)? else { return Ok(()) };
        self.change_with_native_poses(next, footprints.iter().filter_map(|id| crate::schematic::wiring::parse_id(id, "footprint-")))
    }
}

#[cfg(test)]
mod tests;
