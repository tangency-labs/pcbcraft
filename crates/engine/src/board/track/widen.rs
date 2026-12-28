//! Widen necked track sections back to their net's preferred width where it fits.
//!
//! A section is one straight track segment narrower than the preferred width of its net: the
//! net class's preferred width, or the board's when no class gives one. A section widens only to
//! the full preferred width, on its own centerline, and only when the wider copper keeps every
//! clearance the same query as routing uses: other copper and holes with the pair's class
//! clearance, the board edge with the net's edge clearance, and footprint rule areas that forbid
//! tracks. It may not touch copper it did not touch before, so connectivity stays as it is. When
//! the wider copper reaches a zone, the zones are filled with it as a check, and sections that
//! would separate pads or vias the zones joined stay narrow. Two sections that would only clash
//! with each other are taken in track-ID order: the first widens and the second is reported.
//!
//! A preview (`dry_run: true`) lists every section with its net, length, current and preferred
//! width, and either that it widens or the object and rule that keep it narrow. Applying takes
//! the reviewed `tracks` and the preview's revision, plans them again on the current board and
//! refuses the whole edit when any of them no longer widens; a stale revision is refused before
//! anything is planned. The edit is one undo step. Wider tracks are never narrowed and nothing
//! moves. Locked tracks, differential pairs and length-matched nets are left alone and reported,
//! as are tracks without one known net. A section that could widen along part of its length only
//! is reported as limited; splitting it is not part of this command.
use super::{
    straighten::{Accepted, Reserved, Skip, same_islands},
    *,
};
use crate::board::{
    clearance::{ClearanceQuery, Object, ObjectKind, index::Tree},
    drc::Outline,
    footprint_rule_area::Restriction,
    view::BoardTarget,
};
use crate::nets::ClassTarget;
use std::sync::Arc;

/// Preview or apply the widening of necked track sections to their net's preferred width.
pub const WIDEN_NECKS: &str = "pcb.widen_necks";

/// Added to a zone's clearance when asking whether wider copper can change its fill, as
/// Straighten Tracks does; a larger value only checks zones that did not change.
const FILL_RESERVE_NM: i64 = 1_000;

/// Why a narrow track is not considered. The reason names are stable for command callers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Excluded {
    Locked,
    DifferentialPair,
    LengthMatched,
    /// The track belongs to no known net, so it has no preferred width.
    NoNet,
    /// The track's copper joins more than one net.
    ConflictingNets,
    /// The net classes of the track's net disagree about its widths.
    UnresolvedWidth,
}

impl Excluded {
    /// The stable reason in the report.
    const fn reason(self) -> &'static str {
        match self {
            Self::Locked => "locked",
            Self::DifferentialPair => "differential_pair",
            Self::LengthMatched => "length_matched",
            Self::NoNet => "no_net",
            Self::ConflictingNets => "conflicting_nets",
            Self::UnresolvedWidth => "unresolved_width",
        }
    }
}

/// What keeps a section at its current width.
#[derive(Clone, Debug)]
enum Limit {
    /// Copper or a hole of another net, or without a net, would be closer than its clearance.
    Clearance { object: String, kind: &'static str, net: Option<String>, gap_nm: i64, required_nm: i64 },
    /// The wider copper would touch copper of its own net that it does not touch now.
    NewContact { object: String, kind: &'static str },
    /// A footprint rule area forbids tracks where the wider copper would be.
    RuleArea { area: String },
    /// The wider copper would come closer to the board edge than the net's edge clearance.
    BoardEdge { required_nm: i64 },
    /// With the wider copper, the zones would no longer join every pad and via they join now, or would join
    /// pads and vias they keep apart.
    ZoneConnectivity,
}

impl Limit {
    /// The stable kind name in the report.
    const fn kind(&self) -> &'static str {
        match self {
            Self::Clearance { .. } => "clearance",
            Self::NewContact { .. } => "new_contact",
            Self::RuleArea { .. } => "rule_area",
            Self::BoardEdge { .. } => "board_edge",
            Self::ZoneConnectivity => "zone_connectivity",
        }
    }

    /// The report's `limit` object: the kind, and the object and rule involved where there is one.
    fn value(&self) -> Value {
        match self {
            Self::Clearance { object, kind, net, gap_nm, required_nm } => {
                json!({"kind": self.kind(), "object": object, "object_kind": kind, "net": net, "gap_nm": gap_nm, "required_nm": required_nm})
            }
            Self::NewContact { object, kind } => json!({"kind": self.kind(), "object": object, "object_kind": kind}),
            Self::RuleArea { area } => json!({"kind": self.kind(), "area": area}),
            Self::BoardEdge { required_nm } => json!({"kind": self.kind(), "required_nm": required_nm}),
            Self::ZoneConnectivity => json!({"kind": self.kind()}),
        }
    }
}

/// The report's name for the kind of a query object.
fn object_kind(object: &Object) -> &'static str {
    if object.mechanical {
        return "hole";
    }
    match object.kind {
        ObjectKind::Pad => "pad",
        ObjectKind::Track => "track",
        ObjectKind::Via => "via",
        ObjectKind::Other => "other",
    }
}

/// One straight track narrower than its net's preferred width.
struct Section {
    /// The track's index in the query's objects.
    index: usize,
    track: Track,
    /// The net's display name, when it has one.
    net: Option<String>,
    /// The track's single intended net membership.
    nets: Vec<usize>,
    preferred_nm: i64,
    /// What keeps the section narrow; `None` when it widens.
    limit: Option<Limit>,
}

impl Section {
    /// The section's copper at the preferred width, on the same centerline.
    fn widened(&self) -> PadContour {
        PadContour::capsule(self.track.start, self.track.end, self.preferred_nm as f64 / 2.)
    }

    /// The report row of this section.
    fn value(&self) -> Value {
        let (dx, dy) = ((self.track.end.x_nm - self.track.start.x_nm) as f64, (self.track.end.y_nm - self.track.start.y_nm) as f64);
        json!({
            "track": self.track.id,
            "net": self.net,
            "layer": self.track.layer,
            "start": self.track.start,
            "end": self.track.end,
            "length_nm": dx.hypot(dy).round() as i64,
            "width_nm": self.track.width_nm,
            "preferred_width_nm": self.preferred_nm,
            "widens": self.limit.is_none(),
            "limit": self.limit.as_ref().map(Limit::value),
        })
    }
}

/// Which tracks a request addresses.
enum Scope {
    /// Every track of the board.
    Board,
    /// The listed track IDs.
    Tracks(BTreeSet<Uuid>),
    /// Every track of these net memberships.
    Nets(Vec<usize>),
}

impl Scope {
    /// Resolve `tracks` or `target`, or the whole board when neither is given.
    ///
    /// A persistent net `target` of this project takes the board copper accepted for it, as
    /// Straighten Tracks does, so a net whose schematic change waits for Update PCB is still found.
    ///
    /// # Errors
    /// `InvalidParams` when both are given, when `tracks` is empty, repeats an ID or names a track
    /// that is not on the board, and the net resolution's error when `target` resolves to no copper.
    fn new(project: &Project, view: BoardView<'_>, accepted: &Accepted, params: &Value) -> Result<Self, CommandError> {
        match (params.get("tracks"), params.get("target")) {
            (None, None) => Ok(Self::Board),
            (Some(_), None) => {
                let known = |id: &Uuid| view.tracks().binary_search_by_key(id, |track| track.id).is_ok();
                let listed = ids(params, "tracks", known)?;
                if listed.is_empty() {
                    return Err(CommandError::InvalidParams("name at least one track to widen".into()));
                }
                Ok(Self::Tracks(listed))
            }
            (None, Some(target)) => {
                let target = ClassTarget::parse(target)?;
                let resolved = crate::board::power::resolve_net_membership(project, view, &target);
                let memberships = match &target {
                    ClassTarget::Persistent { project: owner, scope, net } if *owner == project.id && *scope == project.net_scope() => {
                        let accepted = accepted.of(project, view, *net);
                        if accepted.is_empty() { vec![resolved?.0] } else { accepted }
                    }
                    _ => vec![resolved?.0],
                };
                Ok(Self::Nets(memberships))
            }
            (Some(_), Some(_)) => Err(CommandError::InvalidParams("give tracks or target, not both".into())),
        }
    }

    /// Whether the track `id`, whose query object is `object`, is addressed.
    fn includes(&self, id: Uuid, object: &Object) -> bool {
        match self {
            Self::Board => true,
            Self::Tracks(listed) => listed.contains(&id),
            Self::Nets(memberships) => object.intended_nets.iter().any(|net| memberships.contains(net)),
        }
    }
}

/// The preferred width of a track of these nets: the net class's when a class gives the net
/// dimensions, otherwise the board's.
///
/// # Errors
/// `Unavailable` or `InvalidParams` from the class resolution when the classes conflict or the
/// preferred width would weaken a class minimum.
fn preferred_width(query: &ClearanceQuery, nets: &[usize]) -> Result<i64, CommandError> {
    match query.probe_policy(nets)? {
        Some(applied) if applied.has_dimensions() => applied.track_width(None),
        _ => Ok(query.authority().rules().values.preferred_track_width_nm),
    }
}

/// What keeps `section` from its preferred width against the board as it is, checked in this
/// order: a rule area that forbids tracks, the board edge, then the closest copper or hole that
/// is too close or newly touched. `None` when the wider copper fits.
///
/// # Errors
/// The query's error when the rule areas or the probe cannot be evaluated.
fn probe_limit(query: &ClearanceQuery, outline: &Outline, section: &Section) -> Result<Option<Limit>, CommandError> {
    let contour = section.widened();
    let layers = [section.track.layer];
    let own = &query.objects()[section.index];
    if let Some(area) = query.authority().restricted_area(&contour, &layers, Restriction::Tracks, &own.intended_nets)? {
        return Ok(Some(Limit::RuleArea { area }));
    }
    let probe = query.probe(&contour, &layers, Some(section.index))?;
    let rules = query.authority().rules().values;
    // The edge clearance is the net class's when it has one, as in DRC.
    let edge = probe.probe_rules.as_ref().map_or(rules, |applied| applied.hard_values(rules)).edge_clearance_nm;
    if !outline.allows_copper(&contour, edge) {
        return Ok(Some(Limit::BoardEdge { required_nm: edge }));
    }
    let mut closest: Option<(f64, Limit)> = None;
    for decision in &probe.decisions {
        let object = &query.objects()[decision.second];
        let kind = object_kind(object);
        let limit = if decision.conflicting_nets || decision.clearance_violation {
            Limit::Clearance {
                object: object.name.clone(),
                kind,
                net: object.net.clone(),
                gap_nm: decision.gap_nm.round() as i64,
                required_nm: decision.clearance_nm,
            }
        } else if decision.touches && own.contour.gap(&object.contour) > 0. {
            Limit::NewContact { object: object.name.clone(), kind }
        } else {
            continue;
        };
        if closest.as_ref().is_none_or(|(gap, _)| decision.gap_nm < *gap) {
            closest = Some((decision.gap_nm, limit));
        }
    }
    Ok(closest.map(|(_, limit)| limit))
}

/// Check the sections that fit on their own against each other, all at their preferred width.
/// In track-ID order, a section that would come too close to an earlier widening section of
/// another net, or newly touch one of its own net, stays narrow and names that track.
fn mutual_limits(query: &ClearanceQuery, sections: &mut [Section]) {
    let open: Vec<usize> = (0..sections.len()).filter(|&at| sections[at].limit.is_none()).collect();
    let bounds: Vec<[f64; 4]> = open.iter().map(|&at| sections[at].widened().bounds()).collect();
    let tree = Tree::new(bounds.clone());
    let reach = query.authority().clearance_nm() as f64;
    let mut widening = vec![false; open.len()];
    for (slot, &at) in open.iter().enumerate() {
        let limit = {
            let ours = &sections[at];
            let contour = ours.widened();
            let mut limit = None;
            for other_slot in tree.candidates(bounds[slot], reach) {
                if other_slot >= slot || !widening[other_slot] {
                    continue;
                }
                let theirs = &sections[open[other_slot]];
                if theirs.track.layer != ours.track.layer {
                    continue;
                }
                let gap = contour.gap(&theirs.widened());
                let object = theirs.track.id.to_string();
                if ours.nets == theirs.nets {
                    let before = query.objects()[ours.index].contour.gap(&query.objects()[theirs.index].contour);
                    if gap <= 0. && before > 0. {
                        limit = Some(Limit::NewContact { object, kind: "track" });
                        break;
                    }
                } else {
                    let required_nm = query.membership_clearance(&ours.nets, &theirs.nets);
                    // Copper of different nets never touches, even where no clearance applies.
                    if gap < required_nm as f64 || gap <= 0. {
                        limit = Some(Limit::Clearance { object, kind: "track", net: theirs.net.clone(), gap_nm: gap.round() as i64, required_nm });
                        break;
                    }
                }
            }
            limit
        };
        match limit {
            Some(limit) => sections[at].limit = Some(limit),
            None => widening[slot] = true,
        }
    }
}

/// Whether the wider copper of `section` comes near enough to a zone on its layer to change
/// that zone's fill.
fn reaches_zone(view: BoardView<'_>, section: &Section, clearance_nm: i64) -> bool {
    let contour = section.widened();
    let track = &section.track;
    view.zones().iter().filter(|zone| zone.layers.contains(&track.layer)).any(|zone| {
        let margin = (zone.options.clearance_nm.unwrap_or_default().max(clearance_nm) + FILL_RESERVE_NM) as f64;
        zone.contains(track.start)
            || zone.contains(track.end)
            || std::iter::once(&zone.points)
                .chain(&zone.holes)
                .any(|ring| ring.iter().zip(ring.iter().cycle().skip(1)).any(|(a, b)| PadContour::capsule(*a, *b, 0.).gap(&contour) <= margin))
    })
}

/// The project with every section that has no limit at its preferred width, checked as a saved
/// board is; `None` when no section widens.
///
/// # Errors
/// `InvalidParams` when the board validation refuses the tracks, and the lock check's error if a
/// locked track would change.
fn widened(project: &Project, sections: &[Section]) -> Result<Option<Project>, CommandError> {
    let widths: BTreeMap<Uuid, i64> = sections.iter().filter(|section| section.limit.is_none()).map(|s| (s.track.id, s.preferred_nm)).collect();
    if widths.is_empty() {
        return Ok(None);
    }
    let mut tracks = project.board.tracks.clone();
    for track in &mut tracks {
        if let Some(&width_nm) = widths.get(&track.id) {
            track.width_nm = width_nm;
        }
    }
    let mut vias = project.board.vias.clone();
    validate(project, &mut tracks, &mut vias).map_err(CommandError::InvalidParams)?;
    let mut next = project.clone();
    let board = Arc::make_mut(&mut next.board);
    board.tracks = tracks;
    board.vias = vias;
    protect_locked(project, &next)?;
    Ok(Some(next))
}

/// Keep narrow every widening section that reaches a zone when the zones, filled with all the
/// widened sections, would no longer join every pad and via they join now, or would join pads and
/// vias they keep apart (a new contact through a zone). A fill that cannot be
/// calculated counts as such a loss. Boards without zones near the sections skip the fill.
///
/// # Errors
/// The board check's error from [`widened`].
fn zone_limits(
    project: &Project,
    view: BoardView<'_>,
    target: BoardTarget,
    query: &ClearanceQuery,
    sections: &mut [Section],
) -> Result<(), CommandError> {
    let clearance_nm = query.authority().clearance_nm();
    let reaching: Vec<usize> =
        (0..sections.len()).filter(|&at| sections[at].limit.is_none() && reaches_zone(view, &sections[at], clearance_nm)).collect();
    if reaching.is_empty() {
        return Ok(());
    }
    let Some(next) = widened(project, sections)? else { return Ok(()) };
    /// The board's zones filled anew; `None` when the fill fails.
    fn fill(view: BoardView<'_>) -> Option<Arc<crate::board::fill::Fill>> {
        crate::board::fill::compute_cancellable(view, None, &mut |_| {}).ok()
    }
    let before = match view.filled_zones() {
        Some(Ok(current)) => Some(current),
        _ => fill(view),
    };
    let after = next.board_view(target).and_then(fill);
    let joined = matches!((&before, &after), (Some(before), Some(after)) if same_islands(&before.copper, &after.copper));
    if !joined {
        for at in reaching {
            sections[at].limit = Some(Limit::ZoneConnectivity);
        }
    }
    Ok(())
}

/// The sections of one request and the narrow tracks left alone.
struct Plan {
    sections: Vec<Section>,
    skipped: BTreeMap<Excluded, Vec<Uuid>>,
}

/// Find the addressed narrow tracks and decide for each whether it widens, on one board snapshot.
/// Nothing is published here.
///
/// # Errors
/// The addressing errors of [`Scope::new`], `Unavailable` when a matching group's signal path can
/// no longer be followed so its tracks can't be protected, and query errors.
fn plan(project: &Project, view: BoardView<'_>, target: BoardTarget, query: &ClearanceQuery, params: &Value) -> Result<Plan, CommandError> {
    let accepted = Accepted::new(project)?;
    let scope = Scope::new(project, view, &accepted, params)?;
    let reserved = Reserved::new(project, view, query, &accepted)?;
    let objects: BTreeMap<&str, usize> = query
        .objects()
        .iter()
        .enumerate()
        .filter(|(_, object)| object.kind == ObjectKind::Track)
        .map(|(at, object)| (object.name.as_str(), at))
        .collect();
    let board_preferred = query.authority().rules().values.preferred_track_width_nm;
    let mut skipped: BTreeMap<Excluded, Vec<Uuid>> = BTreeMap::new();
    let mut sections = Vec::new();
    for track in view.tracks() {
        let Some(&index) = objects.get(track.id.to_string().as_str()) else { continue };
        let object = &query.objects()[index];
        if !scope.includes(track.id, object) {
            continue;
        }
        let nets = object.intended_nets.clone();
        // A track without one net is reported only when it is narrower than the board's width.
        let (preferred, excluded) = match nets.len() {
            1 => match preferred_width(query, &nets) {
                Ok(width_nm) => (width_nm, None),
                Err(_) => (board_preferred, Some(Excluded::UnresolvedWidth)),
            },
            0 => (board_preferred, Some(Excluded::NoNet)),
            _ => (board_preferred, Some(Excluded::ConflictingNets)),
        };
        if track.width_nm >= preferred {
            continue;
        }
        let excluded = excluded.or_else(|| {
            if track.locked {
                return Some(Excluded::Locked);
            }
            match reserved.skip(object) {
                Some(Skip::DifferentialPair) => Some(Excluded::DifferentialPair),
                Some(_) => Some(Excluded::LengthMatched),
                None => None,
            }
        });
        if let Some(excluded) = excluded {
            skipped.entry(excluded).or_default().push(track.id);
            continue;
        }
        sections.push(Section { index, track: track.clone(), net: object.net.clone(), nets, preferred_nm: preferred, limit: None });
    }
    let outline = view.outline_edges();
    for section in &mut sections {
        section.limit = probe_limit(query, &outline, section)?;
    }
    settle_limits(project, view, target, query, &mut sections)?;
    Ok(Plan { sections, skipped })
}

/// Decide the mutual and zone limits together. A section the zone check keeps narrow no longer
/// limits its neighbours, so the mutual check runs again from the probe results with every
/// zone-rejected section held narrow, and the zones are checked against that candidate. Each
/// round either adds zone-rejected sections or ends, so this stops within one round per section.
///
/// # Errors
/// The board check's error from [`zone_limits`].
fn settle_limits(
    project: &Project,
    view: BoardView<'_>,
    target: BoardTarget,
    query: &ClearanceQuery,
    sections: &mut [Section],
) -> Result<(), CommandError> {
    let probed: Vec<Option<Limit>> = sections.iter().map(|section| section.limit.clone()).collect();
    let mut zoned = vec![false; sections.len()];
    loop {
        for ((section, probe), &zone) in sections.iter_mut().zip(&probed).zip(&zoned) {
            section.limit = if zone { Some(Limit::ZoneConnectivity) } else { probe.clone() };
        }
        mutual_limits(query, sections);
        zone_limits(project, view, target, query, sections)?;
        let mut grew = false;
        for (section, zone) in sections.iter().zip(zoned.iter_mut()) {
            if !*zone && matches!(section.limit, Some(Limit::ZoneConnectivity)) {
                *zone = true;
                grew = true;
            }
        }
        if !grew {
            return Ok(());
        }
    }
}

impl Plan {
    /// The tracks a request listed that would not widen, each with its reason, for a refusal.
    fn refusals(&self) -> Vec<String> {
        let limited =
            self.sections.iter().filter_map(|section| section.limit.as_ref().map(|limit| format!("{} ({})", section.track.id, limit.kind())));
        let skipped = self.skipped.iter().flat_map(|(excluded, tracks)| tracks.iter().map(move |id| format!("{id} ({})", excluded.reason())));
        limited.chain(skipped).collect()
    }

    /// The command's `widen_necks` report.
    fn report(&self, target: BoardTarget, dry_run: bool, changed: bool) -> Value {
        let widened: Vec<Uuid> = self.sections.iter().filter(|section| section.limit.is_none()).map(|section| section.track.id).collect();
        let skipped: Vec<Value> = self.skipped.iter().map(|(excluded, tracks)| json!({"reason": excluded.reason(), "tracks": tracks})).collect();
        json!({
            "board": target.board,
            "dry_run": dry_run,
            "changed": changed,
            "widened": widened,
            "sections": self.sections.iter().map(Section::value).collect::<Vec<_>>(),
            "skipped": skipped,
        })
    }
}

impl Session {
    /// Preview or apply the widening of necked sections; see the module documentation. The reply
    /// carries `revision` and `widen_necks` with `sections` (each narrow track with its net,
    /// length, widths and limit), `widened` (the tracks that take their preferred width) and
    /// `skipped`. Applying needs `tracks`, the reviewed sections, and refuses the whole edit when
    /// any of them no longer widens. A preview, a refusal and an edit with nothing to widen leave
    /// revision and history unchanged; otherwise the edit is one undo step.
    ///
    /// # Errors
    /// `StaleRevision` when `expected_revision` is not the current revision, `InvalidParams` for an
    /// apply without `tracks`, for bad addressing or for listed tracks that no longer widen,
    /// `Unavailable` without an open project or when the board can't be queried, and `CapExceeded`
    /// when the report would be too large for a reply.
    pub(crate) fn widen_necks(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.check_revision(params)?;
        let project = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let dry_run = params.get("dry_run").and_then(Value::as_bool) == Some(true);
        if !dry_run && params.get("tracks").is_none() {
            return Err(CommandError::InvalidParams("Applying needs `tracks`: the sections reviewed in a preview with `dry_run: true`.".into()));
        }
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        let query = self.clearance_query_with_rules(target, &json!({}))?;
        let plan = plan(&project, view, target, &query, params)?;
        if !dry_run {
            let refused = plan.refusals();
            if !refused.is_empty() {
                return Err(CommandError::InvalidParams(format!(
                    "These tracks no longer take their preferred width, so nothing was changed; preview again: {}",
                    refused.join(", ")
                )));
            }
        }
        let next = widened(&project, &plan.sections)?;
        let report = plan.report(target, dry_run, next.is_some());
        if !super::merge::report_fits(&report, MERGE_REPORT_MAX_BYTES) {
            return Err(CommandError::CapExceeded(format!("the report would exceed {MERGE_REPORT_MAX_BYTES} bytes; widen fewer tracks at a time")));
        }
        if !dry_run && let Some(next) = next {
            self.change(next)?;
        }
        Ok(json!({"revision": self.revision(), "widen_necks": report}))
    }
}

#[cfg(test)]
mod tests;
