//! Atomic route replacements, preserving source identities, intent and physical connections.
use super::*;
use crate::board::{
    clearance::{self, BoardGeometry, ClearanceQuery, Object, ObjectKind},
    work::Source,
};
use std::{
    borrow::Borrow,
    sync::{Arc, Mutex, TryLockError},
};

/// One original segment replaced by a connected path of the same width and layer. The
/// original UUID stays with the first leg of an ordinary replacement. For a bent drag
/// it stays with the leg most closely aligned with the original segment, preferring the
/// longer leg when angular scores tie. Other legs receive fresh UUIDs.
/// Ordinary degree-two joins may move together; final validation independently preserves
/// trace continuity, free ends, branches and fixed pad/via/lock contacts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Replacement {
    pub track: Uuid,
    pub points: Vec<Point>,
}

/// Reject malformed paths before constructing any candidate or allocating replacement IDs.
pub(crate) fn parse(value: &Value) -> Result<Vec<Replacement>, CommandError> {
    let replacements: Vec<Replacement> = serde_json::from_value(value.clone()).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
    let ids: BTreeSet<_> = replacements.iter().map(|r| r.track).collect();
    if replacements.len() > MAX_TRACKS || ids.len() != replacements.len() || ids.contains(&Uuid::nil()) {
        return Err(CommandError::InvalidParams("Name each replacement track once, within board limits.".into()));
    }
    for replacement in &replacements {
        if !(2..=MAX_PATH_POINTS).contains(&replacement.points.len())
            || replacement.points.iter().any(|p| !crate::wire::valid_point(p))
            || replacement.points.windows(2).any(|p| p[0] == p[1])
        {
            return Err(CommandError::InvalidParams("A replacement needs 2–256 bounded points with distinct neighbors.".into()));
        }
    }
    Ok(replacements)
}

/// Displacements submitted with a new route or derived by the connected drag planner.
/// Keeping the accepted geometry typed lets preview and validation share the candidate.
#[derive(Default)]
pub(super) struct Changes {
    pub tracks: Vec<Replacement>,
    pub vias: Vec<ViaMove>,
}

impl Changes {
    /// An explicit empty replacement list still requests full compound clearance validation.
    pub(super) fn from_params(params: &Value) -> Result<Option<Self>, CommandError> {
        let paths = params.get("replacements").map(parse).transpose()?;
        let vias = params.get("via_moves").map(via_moves).transpose()?.unwrap_or_default();
        Ok((paths.is_some() || !vias.is_empty()).then(|| Self { tracks: paths.unwrap_or_default(), vias }))
    }
}

/// Apply paths to a private candidate and retain every fragment's original source for validation.
/// Locked/unknown originals fail before their geometry is changed; source dimensions are retained.
/// `fresh` receives the IDs of legs that do not keep their original's ID, in replacement order and
/// then leg order; a single-leg replacement adds none.
pub(super) fn apply(
    tracks: &mut Vec<Track>,
    replacements: &[Replacement],
    bent_drags: &BTreeSet<Uuid>,
    changed: &mut BTreeSet<Uuid>,
    fresh: &mut Vec<Uuid>,
) -> Result<BTreeMap<Uuid, Uuid>, CommandError> {
    let count = tracks.len() + replacements.iter().map(|r| r.points.len() - 2).sum::<usize>();
    crate::limits::check("tracks", MAX_TRACKS, count).map_err(CommandError::InvalidParams)?;
    let positions: BTreeMap<_, _> = tracks.iter().enumerate().map(|(i, t)| (t.id, i)).collect();
    for replacement in replacements {
        let index = positions.get(&replacement.track).ok_or_else(|| CommandError::InvalidParams("Unknown replacement track.".into()))?;
        if tracks[*index].locked {
            return Err(CommandError::InvalidParams("Locked tracks cannot be replaced.".into()));
        }
    }
    let mut origins = BTreeMap::new();
    for replacement in replacements {
        let index = positions[&replacement.track];
        let original = tracks[index].clone();
        let retained_leg = if bent_drags.contains(&replacement.track) { dragged_span(&original, &replacement.points) } else { 0 };
        for (leg, points) in replacement.points.windows(2).enumerate() {
            let id = if leg == retained_leg { original.id } else { crate::fresh_id()? };
            let track = Track { id, start: points[0], end: points[1], ..original.clone() };
            if leg == retained_leg {
                tracks[index] = track;
            } else {
                tracks.push(track);
                fresh.push(id);
            }
            changed.insert(id);
            origins.insert(id, original.id);
        }
    }
    Ok(origins)
}

/// Route edits leave pads and the stackup fixed. A logical pad's projections
/// share a name but occupy disjoint layer sets, so the first layer identifies
/// the exact contour, including a barrel on a layer without a land.
struct ObjectPositions<Name>(BTreeMap<Option<Uuid>, BTreeMap<Name, usize>>);

impl<Name: Borrow<str> + Ord> ObjectPositions<Name> {
    /// Index projected pads by layer and all other objects by their unique names.
    fn new<'a>(objects: &'a [Object]) -> Self
    where
        Name: From<&'a str>,
    {
        let mut positions = BTreeMap::<_, BTreeMap<_, _>>::new();
        for (index, object) in objects.iter().enumerate() {
            positions.entry(Self::pad_layer(object)).or_default().insert(Name::from(object.name.as_str()), index);
        }
        Self(positions)
    }

    /// Match an object to the same projection in the other route snapshot.
    fn get(&self, object: &Object) -> Option<usize> {
        self.0.get(&Self::pad_layer(object))?.get(object.name.as_str()).copied()
    }

    /// Look up an original track or one of its replacement fragments.
    fn track(&self, name: &str) -> Option<usize> {
        self.0.get(&None)?.get(name).copied()
    }

    /// Only pads share their display address across several copper projections.
    fn pad_layer(object: &Object) -> Option<Uuid> {
        if object.kind == ObjectKind::Pad { object.layers.first().copied() } else { None }
    }
}

/// Resumable final validation against immutable source intent, independent of any solver.
/// The source query is prepared in bounded batches; object checks yield between source contacts
/// and changed contours. Dropping the validator never changes authored state or history.
pub(super) struct Validation {
    source: Source,
    preparation: Arc<Mutex<clearance::preparation::Preparation>>,
    final_geometry: Arc<BoardGeometry>,
    origins: BTreeMap<Uuid, Uuid>,
    changed: BTreeSet<Uuid>,
    origin: Option<(Point, Uuid, i64)>,
    route_landing: Option<(Point, Uuid, i64)>,
    endpoint_contacts: bool,
    /// Request-local edge authority, resolved only when a changed contour reaches its edge check.
    outline: Option<crate::board::drc::Outline>,
    joints: BTreeSet<Uuid>,
    drag_ends: BTreeMap<String, [Point; 2]>,
    bent_drags: BTreeMap<String, Vec<Point>>,
    query: Option<Arc<ClearanceQuery>>,
    final_query: Option<ClearanceQuery>,
    final_positions: ObjectPositions<String>,
    split_fragments: BTreeMap<String, Vec<usize>>,
    final_origins: Vec<Option<usize>>,
    final_displaced: Vec<bool>,
    final_joint: Vec<bool>,
    collisions: Option<BTreeSet<String>>,
    direct_drag: bool,
    track_drag: bool,
    remove_loops: bool,
    allow_clearance: bool,
    allow_overlap: bool,
    clearance_collisions: BTreeSet<String>,
    blocked_candidate: bool,
    merge_same_net: bool,
    groups: BTreeMap<usize, usize>,
    cursor: usize,
    phase: u8,
    chain_job: Option<super::chains::Validation>,
    chains: Option<Arc<super::chains::Chains>>,
    chain_paths: Vec<Replacement>,
    chain_checked: bool,
    /// Vias the candidate moves, checked against the source's plane contacts.
    moved_vias: BTreeSet<Uuid>,
    planes: crate::board::route::pours::PlaneContacts,
}
/// Candidate geometry and identities carried from edit preparation into compound validation.
pub(super) struct CandidateGeometry {
    pub(super) geometry: Arc<BoardGeometry>,
    pub(super) origins: BTreeMap<Uuid, Uuid>,
    pub(super) changed: BTreeSet<Uuid>,
    pub(super) first_segment_width_nm: Option<i64>,
}

impl Validation {
    /// The enclosing command owns this landing and activates per-operand source
    /// contact permissions while preserving the route's internal joints.
    pub(super) fn with_route_landing(mut self, at: Point, layer: Uuid, width: i64) -> Self {
        self.route_landing = Some((at, layer, width));
        self
    }
    /// Capture the final contact graph and replacement ownership, including each
    /// layer-specific pad projection. No result is accepted yet.
    pub(super) fn new(
        source: Source,
        preparation: Arc<Mutex<clearance::preparation::Preparation>>,
        candidate: CandidateGeometry,
        params: &Value,
        changes: &Changes,
    ) -> Result<Self, CommandError> {
        let CandidateGeometry { geometry: final_geometry, origins, changed, first_segment_width_nm } = candidate;
        let view = source.snapshot.board_view(source.target).ok_or_else(|| CommandError::Unavailable("Missing board.".into()))?;
        let moves = &changes.vias;
        let dragged: Vec<Ends> = params.get("tracks").map(|_| param(params, "tracks")).transpose()?.unwrap_or_default();
        let drag_ends: BTreeMap<_, _> = dragged.iter().map(|row| (row.track.to_string(), [row.start, row.end])).collect();
        let bent_drags = changes
            .tracks
            .iter()
            .filter_map(|row| {
                let name = row.track.to_string();
                (row.points.len() > 2 && drag_ends.contains_key(&name)).then(|| (name, row.points.clone()))
            })
            .collect();
        let mut joints: BTreeSet<_> = dragged.iter().map(|row| row.track).chain(moves.iter().map(|m| m.via)).collect();
        let allow_overlap = params["allow_copper_collisions"].as_bool() == Some(true);
        let allow_clearance = allow_overlap || params["allow_clearance_violations"].as_bool() == Some(true);
        let direct_drag = params["mode"] == "highlight" && !dragged.is_empty() && moves.is_empty();
        let track_drag = direct_drag || !dragged.is_empty() && matches!(params["mode"].as_str(), Some("shove" | "shove_vias"));
        let moved_vias = moves.iter().map(|m| m.via).collect();
        let mut chain_paths = changes.tracks.clone();
        let mut centers = BTreeMap::new();
        for movement in moves {
            let index =
                view.vias().binary_search_by_key(&movement.via, |v| v.id).map_err(|_| CommandError::InvalidParams("Unknown source via.".into()))?;
            let old = view.vias()[index].at;
            centers.insert((old.x_nm, old.y_nm), movement.at);
        }
        if !centers.is_empty() {
            let paths: BTreeMap<_, _> = chain_paths.iter().map(|r| (r.track, &r.points)).collect();
            for track in view.tracks() {
                let ends = [track.start, track.end].map(|p| centers.get(&(p.x_nm, p.y_nm)).copied().unwrap_or(p));
                if ends != [track.start, track.end] {
                    if paths.get(&track.id).is_none_or(|points| points.as_slice() != ends) {
                        return Err(CommandError::InvalidParams("All tracks ending on a moved via must follow its center.".into()));
                    }
                    joints.insert(track.id);
                }
            }
        }
        chain_paths.retain(|r| !joints.contains(&r.track));
        let origin = if params.get("points").is_some() {
            let points: Vec<Point> = param(params, "points")?;
            let width = first_segment_width_nm.ok_or_else(|| CommandError::Unavailable("Missing new route copper.".into()))?;
            Some((points[0], param(params, "layer")?, width))
        } else {
            None
        };
        let chain_checked = chain_paths.is_empty();
        let final_positions = ObjectPositions::new(&final_geometry.items);
        let mut split_fragments: BTreeMap<String, Vec<usize>> = BTreeMap::new();
        if !joints.is_empty() {
            for (fragment, original) in &origins {
                if fragment != original
                    && let Some(index) = final_positions.track(&fragment.to_string())
                {
                    split_fragments.entry(original.to_string()).or_default().push(index);
                }
            }
        }
        Ok(Self {
            moved_vias,
            planes: Default::default(),
            chain_paths,
            chain_checked,
            chain_job: None,
            chains: None,
            preparation,
            source,
            final_positions,
            split_fragments,
            final_geometry,
            final_origins: Vec::new(),
            final_displaced: Vec::new(),
            final_joint: Vec::new(),
            collisions: None,
            direct_drag,
            track_drag,
            remove_loops: params.get("remove_loops").and_then(Value::as_bool) == Some(true),
            allow_clearance,
            allow_overlap,
            clearance_collisions: BTreeSet::new(),
            blocked_candidate: false,
            merge_same_net: params.get("merge_same_net").and_then(Value::as_bool).unwrap_or(false),
            origins,
            changed,
            origin,
            route_landing: None,
            endpoint_contacts: params["endpoint_contacts"].as_bool() == Some(true),
            outline: None,
            joints,
            drag_ends,
            bent_drags,
            query: None,
            final_query: None,
            groups: BTreeMap::new(),
            cursor: 0,
            phase: 0,
        })
    }

    /// Retain all stationary source obstacles when an interactive caller needs visual feedback.
    pub(super) fn collect_collisions(mut self, enabled: bool) -> Self {
        self.collisions = enabled.then(BTreeSet::new);
        self
    }

    /// Take the copper addresses accepted under the explicit clearance override.
    pub(super) fn take_clearance_collisions(&mut self) -> BTreeSet<String> {
        std::mem::take(&mut self.clearance_collisions)
    }

    /// Preserve each source island as one final physical island, including interior pad and
    /// branch contacts. Then check changed contours with original membership/island identities,
    /// so a newly created connection cannot grant its own same-net or same-island exemption.
    /// A moved via that touches a pour of its own net in the source is refused, judged by the
    /// source capture's current fill or, while that is unavailable, by the zone outline.
    pub(super) fn step(&mut self, budget: usize) -> Result<bool, CommandError> {
        if budget == 0 {
            return Ok(false);
        }
        if self.query.is_none() {
            self.query = match self.preparation.try_lock() {
                Ok(mut preparation) => preparation.step(budget)?,
                Err(TryLockError::WouldBlock) => return Ok(false),
                Err(TryLockError::Poisoned(_)) => return Err(CommandError::Unavailable("Replacement source preparation failed.".into())),
            };
            return Ok(false);
        }
        let source = self.query.as_ref().cloned().ok_or_else(|| CommandError::Unavailable("Missing replacement source query.".into()))?;
        if !self.chain_checked {
            if self.chain_job.is_none() {
                self.chain_job = Some(super::chains::Validation::new(source.clone(), std::mem::take(&mut self.chain_paths), self.merge_same_net));
            }
            if let Some(job) = &mut self.chain_job
                && let Some(result) = job.step(budget.min(16))
            {
                self.chains = Some(result?);
                self.chain_job = None;
                self.chain_checked = true;
            }
            return Ok(false);
        }
        if self.phase == 0 {
            for object in source.objects().iter().skip(self.cursor).take(budget.min(32)) {
                let position = self
                    .final_positions
                    .get(object)
                    .ok_or_else(|| CommandError::InvalidParams("A route replacement removed existing copper.".into()))?;
                // The planner pins the same vias; a submitted move must not drop a plane connection.
                if object.kind == ObjectKind::Via
                    && Uuid::parse_str(&object.name).is_ok_and(|id| self.moved_vias.contains(&id))
                    && self.planes.pins(source.authority(), object)?
                {
                    let message = "A via touching a copper pour of its own net cannot move. Use Remove pours first.";
                    return Err(CommandError::InvalidParams(message.into()));
                }
                if !self.joints.is_empty() && Uuid::parse_str(&object.name).is_ok_and(|id| self.joints.contains(&id)) {
                    for i in source.candidates(&object.contour, &object.layers)? {
                        let other = &source.objects()[i];
                        if other.name == object.name || !object.contour.touches(&other.contour) {
                            continue;
                        }
                        let items = &self.final_geometry.items;
                        let others =
                            self.final_positions.get(other).into_iter().chain(self.split_fragments.get(&other.name).into_iter().flatten().copied());
                        let kept = std::iter::once(position).chain(self.split_fragments.get(&object.name).into_iter().flatten().copied()).any(|i| {
                            others
                                .clone()
                                .any(|j| items[i].contour.touches(&items[j].contour) && self.retains_joint(object, other, &items[i], &items[j], 0.))
                        });
                        // A highlight drag can separate a short when the two formerly
                        // touching conductors resolve to distinct nets after the move.
                        let separates_short = self.direct_drag
                            && self.final_positions.get(other).is_some_and(|j| {
                                let (a, b) = (&items[position], &items[j]);
                                a.island != b.island
                                    && matches!((a.intended_nets.as_slice(), b.intended_nets.as_slice()), ([left], [right]) if left != right)
                            });
                        if !kept && !separates_short {
                            if self.direct_drag
                                && let Some(blockers) = &mut self.collisions
                            {
                                blockers.insert(other.name.clone());
                                continue;
                            }
                            return Err(CommandError::InvalidParams("Moving this joint would lose a protected copper contact.".into()));
                        }
                    }
                }
                let island = self.final_geometry.items[position].island;
                // Highlight changes only the explicit joints. The per-contact check above
                // protects every original edge incident to those joints, including branches.
                // Requiring one final island here would prevent separating a verified short.
                if !self.direct_drag && self.groups.insert(object.island, island).is_some_and(|old| old != island) {
                    return Err(CommandError::InvalidParams("A route replacement would disconnect existing copper.".into()));
                }
            }
            self.cursor = self.cursor.saturating_add(budget.min(32));
            if self.cursor < source.objects().len() {
                return Ok(false);
            }
            self.final_query = Some(self.with_source_intent(&source)?);
            self.cursor = 0;
            self.phase = 1;
            return Ok(false);
        }
        let query = self.final_query.as_ref().ok_or_else(|| CommandError::Unavailable("Missing replacement validation query.".into()))?;
        let view = self.source.snapshot.board_view(self.source.target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
        for (index, object) in query.objects().iter().enumerate().skip(self.cursor).take(budget.min(8)) {
            let changed = Uuid::parse_str(&object.name).is_ok_and(|id| self.changed.contains(&id));
            if !changed {
                continue;
            }
            let result = query.probe(&object.contour, &object.layers, Some(index))?;
            for decision in &result.decisions {
                let other = &query.objects()[decision.second];
                let same_net = object.intended_nets.len() == 1 && object.intended_nets == other.intended_nets;
                let same_island = object.island == other.island;
                let joint_contact = decision.touches
                    && !self.joints.is_empty()
                    && [index, decision.second].iter().any(|&i| {
                        self.final_origins[i]
                            .is_some_and(|original| Uuid::parse_str(&source.objects()[original].name).is_ok_and(|id| self.joints.contains(&id)))
                    });
                let needs_clearance = decision.gap_nm < decision.clearance_nm as f64 || joint_contact;
                // Resolve run membership only when two separate strokes on the
                // original island are actually within clearance of each other.
                if self.track_drag
                    && same_island
                    && needs_clearance
                    && (!decision.touches
                        || self.final_origins[index]
                            .zip(self.final_origins[decision.second])
                            .is_some_and(|(a, b)| self.replaced_corner_contact(&source, a, b)))
                    && object.kind == ObjectKind::Track
                    && other.kind == ObjectKind::Track
                    && self.chains.is_none()
                {
                    self.chain_checked = false;
                    return Ok(false);
                }
                let moved_via = (object.kind == ObjectKind::Via && self.final_displaced[index])
                    || (other.kind == ObjectKind::Via && self.final_displaced[decision.second]);
                let non_joint_displaced = (self.final_displaced[index] && !self.final_joint[index])
                    || (self.final_displaced[decision.second] && !self.final_joint[decision.second]);
                let drag_loop_merge = !self.drag_ends.is_empty()
                    && self.remove_loops
                    && !self.allow_overlap
                    && (self.final_joint[index] || self.final_joint[decision.second])
                    && !non_joint_displaced;
                let retained_only =
                    moved_via || !(self.merge_same_net || drag_loop_merge) && (self.final_displaced[index] || self.final_displaced[decision.second]);
                let explicit_landing =
                    self.route_landing.into_iter().chain(self.origin.filter(|_| self.route_landing.is_some())).any(|(at, layer, _)| {
                        let point = PadContour::capsule(at, at, 0.);
                        !object.mechanical
                            && !other.mechanical
                            && object.layers.contains(&layer)
                            && other.layers.contains(&layer)
                            && object.contour.touches(&point)
                            && other.contour.touches(&point)
                    });
                let route_contact = self.route_operand_contact(query, index, decision.second, decision.clearance_nm as f64);
                let unauthorized_touch = route_contact == Some(false) && decision.touches;
                let exempt = if let Some(allowed) = route_contact {
                    allowed
                } else if retained_only {
                    needs_clearance && self.preserves_local_contact(&source, query, index, decision.second, decision.clearance_nm as f64)
                } else {
                    same_net || same_island || explicit_landing
                };
                let tie_bridge = self.final_geometry.is_tie_bridge(decision.second);
                let violates = unauthorized_touch
                    || if tie_bridge {
                        // The disposable query retains original intent for displacement checks.
                        // Bridge contact instead needs the independently resolved final copper.
                        let exact = self
                            .final_geometry
                            .evaluate(index, decision.second, decision.clearance_nm)
                            .ok_or_else(|| CommandError::Unavailable("Missing copper pair in final net-tie validation.".into()))?;
                        exact.clearance_violation || exact.conflicting_nets
                    } else {
                        // Probe intent includes every net the candidate touches. A hit
                        // elsewhere must not blame this unchanged, proven same-net joint.
                        let retained_contact = self.track_drag && exempt && same_island && same_net;
                        (decision.conflicting_nets && !retained_contact)
                            || (other.mechanical && (decision.clearance_violation || joint_contact))
                            || (!exempt && needs_clearance)
                    };
                if violates {
                    if !tie_bridge && !other.mechanical && (self.allow_overlap || !decision.touches && !decision.conflicting_nets) {
                        if self.allow_clearance {
                            if let Some(original) = self.final_origins[decision.second] {
                                self.clearance_collisions.insert(source.objects()[original].name.clone());
                            }
                            continue;
                        }
                        // Allow working out of an existing tight gap one grid step at a time.
                        if self.track_drag
                            && self.final_origins[index].zip(self.final_origins[decision.second]).is_some_and(|(a, b)| {
                                let original = source.objects()[a].contour.gap(&source.objects()[b].contour);
                                original > f64::MIN_POSITIVE && decision.gap_nm >= original && original < decision.clearance_nm as f64
                            })
                        {
                            continue;
                        }
                    }
                    let Some(collisions) = &mut self.collisions else {
                        let message = if self.route_landing.is_some() {
                            format!(
                                "The compound route violates copper clearance or intended net membership: {} against {} (gap {} nm, required {} nm; conflicting nets {}).",
                                object.name,
                                other.name,
                                crate::board::gap_text::whole_nm(decision.gap_nm),
                                decision.clearance_nm,
                                decision.conflicting_nets
                            )
                        } else {
                            "The compound route violates copper clearance or intended net membership.".into()
                        };
                        return Err(CommandError::InvalidParams(message));
                    };
                    if !self.final_displaced[decision.second]
                        && let Some(original) = self.final_origins[decision.second]
                    {
                        collisions.insert(source.objects()[original].name.clone());
                    } else {
                        // Candidate-only geometry still invalidates the edit but has no source address.
                        self.blocked_candidate = true;
                    }
                }
            }
            let baseline = self.source.effective.values;
            let rules = result.probe_rules.as_ref().map_or(baseline, |p| p.hard_values(baseline));
            if let Ok(id) = Uuid::parse_str(&object.name)
                && self.joints.contains(&id)
                && !joint_sizes(view, id, &object.contour, rules)
            {
                return Err(CommandError::InvalidParams("The moved copper violates its dimensional rules.".into()));
            }
            if object.contour.track_centerline().is_some() && object.contour.radius * 2. < rules.min_track_width_nm as f64 {
                return Err(CommandError::InvalidParams("The compound route violates a minimum track width.".into()));
            }
            use crate::board::footprint_rule_area::Restriction;
            if let Some(restriction) = Restriction::for_copper(object.kind)
                // The nets the copper ends up on, as the design check will see it: new copper gains
                // a pad's net here, and a joint with a second net loses the exception.
                && let Some(area) = query.authority().restricted_area(
                    &object.contour,
                    &object.layers,
                    restriction,
                    &self.final_geometry.items[index].intended_nets,
                )?
            {
                return Err(CommandError::InvalidParams(format!("The compound route violates {area}.")));
            }
            if !self.outline.get_or_insert_with(|| view.outline_edges()).allows_copper(&object.contour, rules.edge_clearance_nm) {
                return Err(CommandError::InvalidParams("The compound route violates the Board Outline clearance.".into()));
            }
        }
        self.cursor = self.cursor.saturating_add(budget.min(8));
        if self.cursor < query.objects().len() {
            return Ok(false);
        }
        if let Some(blockers) = self.collisions.take()
            && (!blockers.is_empty() || self.blocked_candidate)
        {
            return Err(CommandError::CopperCollision { blockers });
        }
        Ok(true)
    }

    /// New circular-route and straight-edge copper retain class intent without inheriting
    /// permission to touch an entire source island. Each operand must meet a picked endpoint
    /// itself. Internal prefix/lead/arc joints keep the existing new-copper policy, including
    /// layer-change vias.
    fn route_operand_contact(&self, query: &ClearanceQuery, a: usize, b: usize, clearance: f64) -> Option<bool> {
        self.route_landing?;
        let (left, right) = (&query.objects()[a], &query.objects()[b]);
        let endpoints = |object: &Object| {
            object
                .contour
                .arc_geometry()
                .map(|arc| [arc.start_point(), arc.end_point()])
                .or_else(|| object.contour.track_centerline())
                .or_else(|| (object.kind == ObjectKind::Via).then_some([object.at, object.at]))
        };
        let layers_meet = left.layers.iter().any(|l| right.layers.contains(l));
        match (self.final_origins[a], self.final_origins[b]) {
            (Some(_), Some(_)) => None,
            (None, None) => None,
            (aa, _) => {
                let (new, old) = if aa.is_none() { (left, right) } else { (right, left) };
                Some(
                    !left.mechanical
                        && !right.mechanical
                        && layers_meet
                        && self.origin.into_iter().chain(self.route_landing).any(|(at, layer, _)| {
                            let point = PadContour::capsule(at, at, 0.);
                            endpoints(new).is_some_and(|ends| ends.contains(&at))
                                && left.layers.contains(&layer)
                                && right.layers.contains(&layer)
                                && left.contour.touches(&point)
                                && right.contour.touches(&point)
                                && (!self.endpoint_contacts || local_endpoint_contact(&new.contour, old, at, clearance))
                        }),
                )
            }
        }
    }

    /// Within a source run, the complete stroke validator checks bends and
    /// returns. Across runs, allow a bend to depart from retained source contact
    /// or the incoming pickup, while preserving spacing beyond the junction.
    fn preserves_local_contact(&self, source: &ClearanceQuery, final_query: &ClearanceQuery, a: usize, b: usize, clearance: f64) -> bool {
        let (shape_a, shape_b) = (&final_query.objects()[a].contour, &final_query.objects()[b].contour);
        let (old_a, old_b) = match (self.final_origins[a], self.final_origins[b]) {
            (Some(old_a), Some(old_b)) => (old_a, old_b),
            (Some(original), None) => return self.preserves_pickup(source, original, shape_a, shape_b, clearance),
            (None, Some(original)) => return self.preserves_pickup(source, original, shape_b, shape_a, clearance),
            (None, None) => return false,
        };
        if self.track_drag
            && (!shape_a.touches(shape_b) || self.replaced_corner_contact(source, old_a, old_b))
            && self.chains.as_ref().is_some_and(|chains| {
                chains.same_corner(old_a, old_b, |i| {
                    let object = &source.objects()[i];
                    if let Some(points) = self.bent_drags.get(&object.name) {
                        return Some(([points[0], points[points.len() - 1]], &points[1..points.len() - 1]));
                    }
                    let pos = self.final_positions.get(object)?;
                    Some((self.final_geometry.items[pos].contour.track_centerline()?, &[]))
                })
            })
        {
            return true;
        }
        if old_a == old_b && self.drag_ends.contains_key(&source.objects()[old_a].name) {
            // The planner checked the complete detour's self-spacing. Its bends
            // are local joins of one source track.
            return true;
        }
        let (original_a, original_b) = (&source.objects()[old_a], &source.objects()[old_b]);
        if self.bent_drags.contains_key(&original_a.name) && retains_bent_contact(original_a, original_b, shape_a, shape_b, clearance)
            || self.bent_drags.contains_key(&original_b.name) && retains_bent_contact(original_b, original_a, shape_b, shape_a, clearance)
        {
            // Returning legs can share the original joint's clearance envelope.
            // Phase zero has already verified the exact pad/via/branch contact.
            return true;
        }
        if !self.joints.is_empty()
            && [old_a, old_b].iter().any(|i| Uuid::parse_str(&source.objects()[*i].name).is_ok_and(|id| self.joints.contains(&id)))
        {
            return self.retains_joint(
                &source.objects()[old_a],
                &source.objects()[old_b],
                &final_query.objects()[a],
                &final_query.objects()[b],
                clearance,
            );
        }
        let Some(chains) = &self.chains else { return false };
        keeps_local_contact(chains, source.objects(), old_a, old_b, shape_a, shape_b, clearance)
    }

    /// Nearby portions of a retained source corner may still overlap at a
    /// detour's short connecting bend. Separate source strokes stay distinct.
    fn replaced_corner_contact(&self, source: &ClearanceQuery, a: usize, b: usize) -> bool {
        let (first, second) = (&source.objects()[a], &source.objects()[b]);
        a != b && (self.bent_drags.contains_key(&first.name) || self.bent_drags.contains_key(&second.name)) && first.contour.touches(&second.contour)
    }

    /// Check the same source contact during topology and final clearance validation. A split
    /// support retains the chain's fixed contact, so a fragment has no whole-track station.
    fn retains_joint(&self, old_a: &Object, old_b: &Object, a: &Object, b: &Object, clearance: f64) -> bool {
        // At an end-to-end joint, the copper disks at the corner already overlap.
        // A leg can pivot away from its stationary continuation without detaching it.
        if self.track_drag
            && let (Some(old_first), Some(old_second), Some(first), Some(second)) =
                (old_a.contour.track_centerline(), old_b.contour.track_centerline(), a.contour.track_centerline(), b.contour.track_centerline())
        {
            for i in 0..2 {
                for j in 0..2 {
                    if old_first[i] == old_second[j] && first[i] == second[j] {
                        let (left, joint, right) = (first[1 - i], first[i], second[1 - j]);
                        let dot = i128::from(left.x_nm - joint.x_nm) * i128::from(right.x_nm - joint.x_nm)
                            + i128::from(left.y_nm - joint.y_nm) * i128::from(right.y_nm - joint.y_nm);
                        if dot <= 0 || self.drag_ends.contains_key(&old_a.name) && self.drag_ends.contains_key(&old_b.name) {
                            return !super::chains::backtracks(left, joint, right);
                        }
                    }
                }
            }
            if old_a.kind == ObjectKind::Track
                && old_b.kind == ObjectKind::Track
                && retained_end_caps(old_first, old_second, first, second)
                && old_a.contour.touches(&old_b.contour)
                && within_contact(&a.contour, &b.contour, &old_a.contour, &old_b.contour, clearance)
                && within_contact(&b.contour, &a.contour, &old_b.contour, &old_a.contour, clearance)
            {
                return true;
            }
        }
        let split_drag = |object: &Object| self.drag_ends.contains_key(&object.name) && self.split_fragments.contains_key(&object.name);
        if split_drag(old_a) || split_drag(old_b) {
            if old_a.kind == ObjectKind::Track
                && old_b.kind == ObjectKind::Track
                && let (Some(first), Some(second), Some(leg_a), Some(leg_b)) =
                    (old_a.contour.track_centerline(), old_b.contour.track_centerline(), a.contour.track_centerline(), b.contour.track_centerline())
            {
                let requested_a = self.drag_ends.get(&old_a.name).copied().unwrap_or(leg_a);
                let requested_b = self.drag_ends.get(&old_b.name).copied().unwrap_or(leg_b);
                let station =
                    follows_station(first, second, requested_a, requested_b).or_else(|| follows_station(second, first, requested_b, requested_a));
                return station.is_some_and(|p| {
                    let joint = PadContour::capsule(p, p, 0.);
                    // A nearby continuation can depart within the junction's clearance
                    // envelope. Actual contact still has to occur at the protected station.
                    (!a.contour.touches(&b.contour) || (super::chains::on_leg(p, leg_a[0], leg_a[1]) && super::chains::on_leg(p, leg_b[0], leg_b[1])))
                        && local_departure(&a.contour, &b.contour, &joint, clearance)
                        && local_departure(&b.contour, &a.contour, &joint, clearance)
                });
            }
            return retained_joint(old_a, old_b, &a.contour, &b.contour, clearance);
        }
        if self.split_fragments.contains_key(&old_b.name) {
            return retained_split_joint(&old_a.contour, &old_b.contour, &a.contour, &b.contour, clearance);
        }
        if self.split_fragments.contains_key(&old_a.name) {
            return retained_split_joint(&old_b.contour, &old_a.contour, &b.contour, &a.contour, clearance);
        }
        retained_joint(old_a, old_b, &a.contour, &b.contour, clearance)
    }

    /// A manually submitted replacement may meet the first route leg at its
    /// original endpoint. Neither leg may double back or follow the other outside
    /// that pickup's clearance neighborhood.
    fn preserves_pickup(&self, source: &ClearanceQuery, original: usize, moved: &PadContour, incoming: &PadContour, clearance: f64) -> bool {
        let Some((pickup, layer, _)) = self.origin else { return false };
        let source = &source.objects()[original];
        let Some([a, b]) = source.contour.track_centerline() else { return false };
        if !source.layers.contains(&layer) || (a != pickup && b != pickup) {
            return false;
        }
        let opposite = |contour: &PadContour| match contour.track_centerline()? {
            [a, b] if a == pickup => Some(b),
            [a, b] if b == pickup => Some(a),
            _ => None,
        };
        let (Some(a), Some(b)) = (opposite(moved), opposite(incoming)) else { return false };
        let joint = PadContour::capsule(pickup, pickup, 0.);
        !super::chains::backtracks(a, pickup, b)
            && local_departure(moved, incoming, &joint, clearance)
            && local_departure(incoming, moved, &joint, clearance)
    }

    /// Final contours retain the original island and membership of the same object
    /// and layer projection. New route copper inherits pickup intent for class rules;
    /// source contact permission is checked separately for each operand.
    fn with_source_intent(&mut self, source: &ClearanceQuery) -> Result<ClearanceQuery, CommandError> {
        let source_positions = ObjectPositions::<&str>::new(source.objects());
        let mut contacts: Vec<_> = if let Some((at, layer, width)) = self.origin {
            let pickup = PadContour::segment(at, at, width)?;
            source.candidates(&pickup, &[layer])?.into_iter().filter(|i| source.objects()[*i].contour.touches(&pickup)).collect()
        } else {
            Vec::new()
        };
        if let Some((at, layer, width)) = self.route_landing {
            let landing = PadContour::segment(at, at, width)?;
            contacts.extend(source.candidates(&landing, &[layer])?.into_iter().filter(|i| source.objects()[*i].contour.touches(&landing)));
            contacts.sort_unstable();
            contacts.dedup();
        }
        let nets: Vec<_> =
            contacts.iter().flat_map(|i| source.objects()[*i].intended_nets.iter().copied()).collect::<BTreeSet<_>>().into_iter().collect();
        let island = contacts.first().map_or(usize::MAX, |i| source.objects()[*i].island);
        let mut items = self.final_geometry.items.clone();
        for item in &mut items {
            let id = Uuid::parse_str(&item.name).ok();
            let original = id.and_then(|id| self.origins.get(&id)).map(Uuid::to_string);
            let inherited = match &original {
                Some(original) => source_positions.track(original),
                None => source_positions.get(item),
            };
            self.final_displaced.push(id.is_some_and(|id| self.origins.contains_key(&id) || self.joints.contains(&id)));
            self.final_joint
                .push(id.is_some_and(|id| self.joints.contains(&id) || self.origins.get(&id).is_some_and(|origin| self.joints.contains(origin))));
            if let Some(index) = inherited {
                let original = &source.objects()[index];
                self.final_origins.push(Some(index));
                item.intended_nets = original.intended_nets.clone();
                item.island = original.island;
            } else {
                self.final_origins.push(None);
                item.intended_nets = nets.clone();
                item.island = island;
            }
        }
        source.with_objects(items)
    }
}

/// Placement's rule for displaced copper that ends within clearance of other copper while
/// same-net merging is off. `old_a` and `old_b` index the source `objects`; the shapes are their
/// final contours. Members of one source run pass here because the whole stroke is validated
/// separately. Copper of another run passes only when the two source objects touched and both
/// final shapes stay on their sources or depart locally from that original contact. The shove
/// planner asks the same question before it accepts a displacement.
pub(crate) fn keeps_local_contact(
    chains: &super::chains::Chains,
    objects: &[Object],
    old_a: usize,
    old_b: usize,
    shape_a: &PadContour,
    shape_b: &PadContour,
    clearance: f64,
) -> bool {
    if chains.same_run(old_a, old_b) {
        return true;
    }
    if !chains.contact(old_a, old_b) {
        return false;
    }
    let (original_a, original_b) = (&objects[old_a].contour, &objects[old_b].contour);
    if !original_a.touches(original_b) {
        return false;
    }
    (within_source(shape_a, original_a) && within_source(shape_b, original_b))
        || (within_contact(shape_a, shape_b, original_a, original_b, clearance)
            && within_contact(shape_b, shape_a, original_b, original_a, clearance))
}

/// Returning track fragments can clear an unchanged land together while they
/// leave its original contact neighborhood. A stationary trace also has a
/// direction of departure that the changed path must respect.
fn retains_bent_contact(original: &Object, stationary: &Object, moved: &PadContour, other: &PadContour, clearance: f64) -> bool {
    matches!(stationary.kind, ObjectKind::Pad | ObjectKind::Track | ObjectKind::Via)
        && original.contour.touches(&stationary.contour)
        && within_source(other, &stationary.contour)
        && within_contact(moved, other, &original.contour, &stationary.contour, clearance)
        && (stationary.kind != ObjectKind::Track || within_contact(other, moved, &stationary.contour, &original.contour, clearance))
}

/// Keep a pre-existing stationary contact only when both ends of the Stop interval
/// preserve its local geometry. The swept clearance neighborhood must also stay
/// inside the original contact's departure allowance.
pub(super) fn retains_swept_contact(
    original: &Object,
    stationary: &Object,
    sweep: &PadContour,
    from: &PadContour,
    to: &PadContour,
    clearance: f64,
) -> bool {
    let retained = |leg| {
        retained_joint(original, stationary, leg, &stationary.contour, clearance)
            || retains_bent_contact(original, stationary, leg, &stationary.contour, clearance)
    };
    if !retained(from) || !retained(to) {
        return false;
    }
    let Some([a, b]) = original.contour.track_centerline() else { return false };
    let other = &stationary.contour;
    let Some((start, end)) = other.track_proximity([a, b], original.contour.radius) else { return false };
    let at = |t| (a.x_nm as f64 + (b.x_nm - a.x_nm) as f64 * t, a.y_nm as f64 + (b.y_nm - a.y_nm) as f64 * t);
    let (p, q) = (at(start), at(end));
    let (dx, dy) = (q.0 - p.0, q.1 - p.1);
    let length = dx.hypot(dy);
    let reach = (original.contour.radius + other.radius + clearance) * std::f64::consts::SQRT_2;
    let bounds = other.bounds();
    // Only the portion of the swept centerline inside these conservative bounds
    // can violate spacing. The contact capsule is convex, so checking the clipped
    // vertices proves that the entire potentially affected portion stays local.
    let margin = sweep.radius + clearance;
    let mut points: Vec<_> = sweep.vertices().iter().map(|p| [p.x_nm as f64, p.y_nm as f64]).collect();
    for (axis, sign, limit) in [(0, 1., bounds[0] - margin), (1, 1., bounds[1] - margin), (0, -1., bounds[2] + margin), (1, -1., bounds[3] + margin)]
    {
        points = clip_contact_core(&points, axis, sign, limit);
    }
    points.into_iter().all(|[x, y]| {
        let (x, y) = (x - p.0, y - p.1);
        let along = if length > 0. { ((x * dx + y * dy) / (length * length)).clamp(0., 1.) } else { 0. };
        (x - along * dx).hypot(y - along * dy) <= reach
    })
}

/// Clip a closed centerline hull against one side of a conservative obstacle box.
fn clip_contact_core(points: &[[f64; 2]], axis: usize, sign: f64, limit: f64) -> Vec<[f64; 2]> {
    let mut clipped = Vec::new();
    for (&a, &b) in points.iter().zip(points.iter().cycle().skip(1)) {
        let da = sign * (a[axis] - limit);
        let db = sign * (b[axis] - limit);
        if da >= 0. {
            clipped.push(a);
        }
        if (da >= 0.) != (db >= 0.) {
            let t = da / (da - db);
            clipped.push([a[0] + t * (b[0] - a[0]), a[1] + t * (b[1] - a[1])]);
        }
    }
    clipped
}

/// Short continuation legs can bring two distinct track ends within copper contact.
/// Preserve that contact when both ends stay fixed and both legs still depart from it.
fn retained_end_caps(old_a: [Point; 2], old_b: [Point; 2], new_a: [Point; 2], new_b: [Point; 2]) -> bool {
    let departs = |end: Point, far: Point, other: Point| {
        i128::from(far.x_nm - end.x_nm) * i128::from(other.x_nm - end.x_nm) + i128::from(far.y_nm - end.y_nm) * i128::from(other.y_nm - end.y_nm) <= 0
    };
    (0..2).any(|i| {
        (0..2).any(|j| {
            let (a, b) = (old_a[i], old_b[j]);
            a != b
                && a == new_a[i]
                && b == new_b[j]
                && departs(a, old_a[1 - i], b)
                && departs(b, old_b[1 - j], a)
                && departs(a, new_a[1 - i], b)
                && departs(b, new_b[1 - j], a)
        })
    })
}

/// An unmodified fragment or subset preserves the clearance of the original pair.
fn within_source(shape: &PadContour, original: &PadContour) -> bool {
    if shape.resolved_regions().is_some() || original.resolved_regions().is_some() {
        return shape == original;
    }
    match (shape.track_centerline(), original.track_centerline()) {
        (Some(leg), Some([a, b])) => leg.into_iter().all(|point| super::chains::on_leg(point, a, b)),
        _ => shape.vertices() == original.vertices() && shape.radius == original.radius,
    }
}

/// Keep only the part of the original centerline that touches the other original
/// contour. This excludes long nearby spans after a shared endpoint.
fn within_contact(shape: &PadContour, other: &PadContour, original: &PadContour, old_other: &PadContour, clearance: f64) -> bool {
    let Some([a, b]) = original.track_centerline() else { return within_source(shape, original) };
    let Some((start, end)) = old_other.track_proximity([a, b], original.radius) else { return false };
    let at =
        |t: f64| Point { x_nm: a.x_nm + ((b.x_nm - a.x_nm) as f64 * t).round() as i64, y_nm: a.y_nm + ((b.y_nm - a.y_nm) as f64 * t).round() as i64 };
    local_departure(shape, other, &PadContour::capsule(at(start), at(end), 0.), clearance)
}

/// True when two straight centerlines are collinear and share a positive-length span.
fn collinear_overlap([a, b]: [Point; 2], [c, d]: [Point; 2]) -> bool {
    let (vx, vy) = (b.x_nm as i128 - a.x_nm as i128, b.y_nm as i128 - a.y_nm as i128);
    let len_sq = vx * vx + vy * vy;
    if len_sq == 0 {
        return false;
    }
    let cross = |p: Point| vx * (p.y_nm as i128 - a.y_nm as i128) - vy * (p.x_nm as i128 - a.x_nm as i128);
    if cross(c) != 0 || cross(d) != 0 {
        return false;
    }
    let proj = |p: Point| vx * (p.x_nm as i128 - a.x_nm as i128) + vy * (p.y_nm as i128 - a.y_nm as i128);
    let (tc, td) = (proj(c), proj(d));
    tc.min(td).max(0) < tc.max(td).min(len_sq)
}

/// Unclipped line-parameter roots where `a + t*d` lies within `radius` of `center`.
fn line_disk_roots(a: (f64, f64), d: (f64, f64), len_sq: f64, center: (f64, f64), radius: f64) -> Option<(f64, f64)> {
    let (fx, fy) = (a.0 - center.0, a.1 - center.1);
    // A quadratic discriminant loses the small clearance margin at a distant
    // tangency. Use the perpendicular foot and half chord, as in ArcGeometry.
    let foot = -(fx * d.0 + fy * d.1) / len_sq;
    let h = d.0.mul_add(foot, fx).hypot(d.1.mul_add(foot, fy));
    if h > radius {
        return None;
    }
    let half = ((radius - h) * (radius + h)).sqrt() / len_sq.sqrt();
    Some((foot - half, foot + half))
}

/// Closed-form interval of `t in [0, 1]` where `a + t*d` lies within `radius` of `center`.
fn segment_disk_interval(a: (f64, f64), d: (f64, f64), len_sq: f64, center: (f64, f64), radius: f64) -> Option<(f64, f64)> {
    let (raw_lo, raw_hi) = line_disk_roots(a, d, len_sq, center, radius)?;
    let (lo, hi) = (raw_lo.max(0.), raw_hi.min(1.));
    (lo <= hi).then_some((lo, hi))
}

enum IntervalKind {
    Contact,
    ClearanceViolation,
}

/// Verify every component is attached to `t = 0` or an independently authorized
/// `t = 1`. Clearance violations are open: two spans meeting only at a point
/// exactly at minimum clearance are separate. Copper contact includes tangency.
fn intervals_attached_to_endpoints(mut intervals: Vec<(f64, f64)>, end_authorized: bool, kind: IntervalKind) -> bool {
    let overlaps = |lo, hi| match kind {
        // Arc radii already include the physical tolerance. Slack in t would
        // bridge a real inner-disk gap just by extending the far end of the leg.
        IntervalKind::Contact => lo <= hi,
        IntervalKind::ClearanceViolation => lo < hi,
    };
    intervals.sort_by(|x, y| x.0.total_cmp(&y.0).then_with(|| x.1.total_cmp(&y.1)));
    let mut merged: Vec<(f64, f64)> = Vec::with_capacity(intervals.len());
    for (lo, hi) in intervals {
        if let Some(last) = merged.last_mut()
            && overlaps(lo, last.1)
        {
            last.1 = last.1.max(hi);
        } else {
            merged.push((lo, hi));
        }
    }
    // Intervals are clipped to the leg, so an attached component reaches its endpoint exactly.
    merged.into_iter().all(|(lo, hi)| lo <= 0. || (end_authorized && hi >= 1.))
}

/// Return true only when `regions` is a single hole-free, provably convex
/// line/arc loop (so any straight segment touching it at an endpoint has one
/// connected contact and clearance-violation interval).
fn is_convex_region(regions: &pcbcraft_geometry::planar::Regions) -> bool {
    use pcbcraft_geometry::planar::Edge;
    use std::f64::consts::{PI, TAU};

    let Ok(boundaries) = regions.boundaries() else { return false };
    let [boundary] = boundaries.as_slice() else { return false };
    if !boundary.holes.is_empty() || boundary.outer.is_empty() {
        return false;
    }
    let start_of = |edge: &Edge| match *edge {
        Edge::Line { start_nm } | Edge::Arc { start_nm, .. } => start_nm,
    };
    let n = boundary.outer.len();
    let mut tangents = Vec::with_capacity(n);
    let mut total_turn = 0.0_f64;
    for (i, edge) in boundary.outer.iter().enumerate() {
        let next = start_of(&boundary.outer[(i + 1) % n]);
        match *edge {
            Edge::Line { start_nm } => {
                let (dx, dy) = (next[0] - start_nm[0], next[1] - start_nm[1]);
                let len = dx.hypot(dy);
                if !len.is_finite() || len <= 0.0 {
                    return false;
                }
                let t = (dx / len, dy / len);
                tangents.push((t, t, false));
            }
            Edge::Arc { start_nm, center_nm, radius_nm, sweep_rad } => {
                if !radius_nm.is_finite() || radius_nm <= 0.0 || !sweep_rad.is_finite() || sweep_rad <= 0.0 || sweep_rad > TAU + 1e-6 {
                    return false;
                }
                let (rx, ry) = (start_nm[0] - center_nm[0], start_nm[1] - center_nm[1]);
                let rlen = rx.hypot(ry);
                if !rlen.is_finite() || rlen <= 0.0 {
                    return false;
                }
                let t_in = (-ry / rlen, rx / rlen);
                let (s, c) = sweep_rad.sin_cos();
                let t_out = (t_in.0 * c - t_in.1 * s, t_in.0 * s + t_in.1 * c);
                total_turn += sweep_rad;
                tangents.push((t_in, t_out, true));
            }
        }
    }
    for i in 0..n {
        let (_, a, a_arc) = tangents[i];
        let (b, _, b_arc) = tangents[(i + 1) % n];
        let cross = a.0 * b.1 - a.1 * b.0;
        let dot = a.0 * b.0 + a.1 * b.1;
        let turn = cross.atan2(dot);
        if !turn.is_finite() || turn >= PI - 1e-9 {
            return false;
        }
        if a_arc || b_arc {
            if turn < -1e-9 {
                return false;
            }
        } else if cross < 0.0 || turn < 0.0 {
            return false;
        }
        total_turn += turn.max(0.0);
    }
    (total_turn - TAU).abs() <= 1e-4
}

/// Verify that an authorized straight-edge endpoint contact does not excuse a
/// disconnected mid-span crossing of a track, concave polygon pad, or compound land.
fn local_endpoint_contact(shape: &PadContour, old: &Object, at: Point, clearance: f64) -> bool {
    if old.kind == ObjectKind::Track {
        return local_track_joint(shape, &old.contour, at, clearance);
    }
    if old.contour.rounded_core().is_some() {
        return true;
    }
    if let Some(regions) = old.contour.resolved_regions() {
        return is_convex_region(regions);
    }
    if old.contour.arc_geometry().is_some() {
        return false;
    }
    let Some([a, b]) = shape.track_centerline() else { return false };
    let end = if a == at { b } else { a };
    let end_authorized = old.contour.touches(&PadContour::capsule(end, end, 0.));
    // Clearance can bridge a notch that physically separates two contacts.
    // Check actual copper first, then look for any detached clearance violations.
    let attached = |gap, kind| {
        let intervals = old.contour.polygon_proximity_intervals([at, end], shape.radius, gap);
        intervals_attached_to_endpoints(intervals, end_authorized, kind)
    };
    attached(0., IntervalKind::Contact) && (clearance == 0. || attached(clearance, IntervalKind::ClearanceViolation))
}

/// Intersect the leg with the sweep's annulus and three endpoint disks.
/// Copper contact includes tangency; a clearance violation excludes equality,
/// using the same numerical tolerance as `Contour::clearance_gap`.
fn arc_proximity_attached_to_endpoints(
    arc: &crate::board::arc::geometry::ArcGeometry,
    at: Point,
    end: Point,
    track_radius: f64,
    clearance: f64,
    end_authorized: bool,
) -> bool {
    use crate::board::arc::geometry::CONTACT_TOLERANCE_NM;
    let strict = clearance > 0.;
    let copper = track_radius + arc.half_width();
    let contact_radius = if strict { copper + clearance - CONTACT_TOLERANCE_NM } else { copper + CONTACT_TOLERANCE_NM };
    let a = (at.x_nm as f64, at.y_nm as f64);
    let d = ((end.x_nm - at.x_nm) as f64, (end.y_nm - at.y_nm) as f64);
    let len_sq = d.0 * d.0 + d.1 * d.1;
    if len_sq == 0. {
        return true;
    }
    let mut intervals = Vec::with_capacity(10);
    for cap in [arc.start(), arc.circular_end(), arc.end()] {
        if let Some(span) = segment_disk_interval(a, d, len_sq, cap, contact_radius) {
            intervals.push(span);
        }
    }
    let center = arc.center();
    let radius = arc.radius();
    if let Some((o_lo, o_hi)) = segment_disk_interval(a, d, len_sq, center, radius + contact_radius) {
        let mut annulus = Vec::with_capacity(2);
        // A tangent to the inner circle separates two strict violations at
        // equality, but does not disconnect closed copper contact.
        if radius >= contact_radius
            && let Some((raw_i_lo, raw_i_hi)) = line_disk_roots(a, d, len_sq, center, radius - contact_radius)
            && (strict || raw_i_lo < raw_i_hi)
        {
            if o_lo <= raw_i_lo {
                annulus.push((o_lo, o_hi.min(raw_i_lo)));
            }
            if raw_i_hi <= o_hi {
                annulus.push((o_lo.max(raw_i_hi), o_hi));
            }
        } else {
            annulus.push((o_lo, o_hi));
        }
        let end_angle = (arc.circular_end().1 - center.1).atan2(arc.circular_end().0 - center.0);
        let mut splits = Vec::with_capacity(5);
        for (lo, hi) in annulus {
            splits.clear();
            splits.push(lo);
            splits.push(hi);
            let tc = -((a.0 - center.0) * d.0 + (a.1 - center.1) * d.1) / len_sq;
            if lo < tc && tc < hi {
                splits.push(tc);
            }
            for angle in [arc.start_angle(), end_angle] {
                let (nx, ny) = (-angle.sin(), angle.cos());
                let denom = d.0 * nx + d.1 * ny;
                if denom.abs() > 1e-12 {
                    let t = -((a.0 - center.0) * nx + (a.1 - center.1) * ny) / denom;
                    if lo < t && t < hi {
                        splits.push(t);
                    }
                }
            }
            splits.sort_by(f64::total_cmp);
            let first = intervals.len();
            for pair in splits.windows(2) {
                let mid = 0.5 * (pair[0] + pair[1]);
                let (px, py) = (a.0 + mid * d.0 - center.0, a.1 + mid * d.1 - center.1);
                if px.hypot(py) <= 1e-9 || arc.contains_angle(py.atan2(px)) {
                    // Ray and foot splits within one annulus piece are not
                    // clearance boundaries. Rejoin them before the strict union.
                    if let Some(last) = intervals[first..].last_mut()
                        && last.1 == pair[0]
                    {
                        last.1 = pair[1];
                    } else {
                        intervals.push((pair[0], pair[1]));
                    }
                }
            }
        }
    }
    if strict {
        intervals.retain(|(lo, hi)| lo < hi);
        intervals_attached_to_endpoints(intervals, end_authorized, IntervalKind::ClearanceViolation)
    } else {
        intervals_attached_to_endpoints(intervals, end_authorized, IntervalKind::Contact)
    }
}

/// A legal endpoint joint must not authorize a second crossing of the same source
/// track or collinear backtracking. Establish that actual contact stays attached
/// to authorized endpoints, then check clearance beyond the departure envelope.
fn local_track_joint(shape: &PadContour, other: &PadContour, at: Point, clearance: f64) -> bool {
    let Some([a, b]) = shape.track_centerline() else { return false };
    let Some(arc) = other.arc_geometry() else {
        if other.track_centerline().is_some_and(|leg| collinear_overlap([a, b], leg)) {
            return false;
        }
        return local_departure(shape, other, &PadContour::capsule(at, at, 0.), clearance);
    };
    let end = if a == at { b } else { a };
    let end_authorized = other.touches(&PadContour::capsule(end, end, 0.));
    // Clearance can bridge two contacts, or the arc can return within clearance
    // without touching again. Check both before clipping either departure.
    let attached = |gap| arc_proximity_attached_to_endpoints(arc, at, end, shape.radius, gap, end_authorized);
    if !attached(0.) || (clearance > 0. && !attached(clearance)) {
        return false;
    }
    let (dx, dy) = ((end.x_nm - at.x_nm) as f64, (end.y_nm - at.y_nm) as f64);
    let length = dx.hypot(dy);
    let reach = (shape.radius + other.radius + clearance) * std::f64::consts::SQRT_2;
    // Both ends may independently land on this arc.
    let stop = if end_authorized { length - reach } else { length };
    if stop <= reach {
        return true;
    }
    let point = |d: f64| (at.x_nm as f64 + dx * d / length, at.y_nm as f64 + dy * d / length);
    let gap = arc.distance_to_segment_f64(point(reach), point(stop)) - shape.radius - other.radius;
    other.clearance_gap(shape, gap, 0.) > 0. && other.clearance_gap(shape, gap, clearance) >= clearance
}

/// The clearance interval on a leg must fit inside the contact region, with
/// room for the normal departure of a 45-degree turn.
fn local_departure(shape: &PadContour, other: &PadContour, contact: &PadContour, clearance: f64) -> bool {
    // A resolved region can have several contact intervals. The single-interval
    // shortcut cannot establish that its clearance violation is local to contact.
    if other.resolved_regions().is_some() || contact.resolved_regions().is_some() {
        return false;
    }
    let Some(leg) = shape.track_centerline() else { return false };
    let Some((start, end)) = other.track_proximity(leg, shape.radius + clearance) else { return true };
    let reach = (shape.radius + other.radius + clearance) * std::f64::consts::SQRT_2;
    contact.track_proximity(leg, reach).is_some_and(|(lo, hi)| lo <= start + 1e-12 && end <= hi + 1e-12)
}

/// Bounded additive command schema; an empty list requests strict compound-route validation.
pub(crate) fn schema() -> Value {
    json!({"type":"array","maxItems":MAX_TRACKS,"items":{"type":"object","properties":{
        "track":{"type":"string","format":"uuid"},"points":path_schema()
    },"required":["track","points"],"additionalProperties":false}})
}

/// A translated through via keeps its identity, span, net assignment, diameter and drill.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ViaMove {
    pub via: Uuid,
    pub at: Point,
}

/// Decode source-addressed via motion before applying any part of the compound edit.
pub(crate) fn via_moves(value: &Value) -> Result<Vec<ViaMove>, CommandError> {
    if value.as_array().is_none_or(|v| v.len() > MAX_VIAS) {
        return Err(CommandError::InvalidParams("Via displacements exceed the board capacity.".into()));
    }
    let moves: Vec<ViaMove> = serde_json::from_value(value.clone()).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
    let mut ids = BTreeSet::new();
    if moves.iter().any(|m| m.via.is_nil() || !ids.insert(m.via) || !crate::wire::valid_point(&m.at)) {
        return Err(CommandError::InvalidParams("Each via needs a unique UUID and a bounded center.".into()));
    }
    Ok(moves)
}

/// Publish the same bounded, source-addressed rows accepted by confirmation.
pub(crate) fn via_moves_schema() -> Value {
    json!({"type":"array","maxItems":MAX_VIAS,"items":{"type":"object","properties":{"via":{"type":"string","format":"uuid"},"at":crate::point_schema()},"required":["via","at"],"additionalProperties":false}})
}

/// Use source feature types to distinguish an oval land from a trace. Pad contacts
/// keep their fixed ends, and tracks following a moved via must follow its center.
pub(crate) fn retained_joint(a: &Object, b: &Object, new_a: &PadContour, new_b: &PadContour, clearance: f64) -> bool {
    if !a.contour.touches(&b.contour) || !new_a.touches(new_b) {
        return false;
    }
    match (a.kind, b.kind) {
        (ObjectKind::Track, ObjectKind::Track) => retained_track_joint(&a.contour, &b.contour, new_a, new_b, clearance),
        (ObjectKind::Pad | ObjectKind::Via, ObjectKind::Track) => retained_land_contact(b, a, new_b, new_a),
        (ObjectKind::Track, ObjectKind::Pad | ObjectKind::Via) => retained_land_contact(a, b, new_a, new_b),
        _ => false,
    }
}

/// An unchanged track end may stay inside a stationary land, including off the pad axis.
/// A displaced via can keep contact only by moving its original centered endpoint with it.
fn retained_land_contact(track: &Object, land: &Object, new_track: &PadContour, new_land: &PadContour) -> bool {
    let (Some(old), Some(moved)) = (track.contour.track_centerline(), new_track.track_centerline()) else { return false };
    let stationary = if land.contour.resolved_regions().is_some() || new_land.resolved_regions().is_some() {
        land.contour == *new_land
    } else {
        land.contour.vertices() == new_land.vertices() && land.contour.radius == new_land.radius
    };
    (0..2).any(|i| {
        if stationary {
            old[i] == moved[i] && PadContour::capsule(old[i], old[i], track.contour.radius).touches(&land.contour)
        } else {
            land.kind == ObjectKind::Via && old[i] == land.contour.core[0] && moved[i] == new_land.core[0]
        }
    })
}

/// Preserve a trace-to-trace station and its clearance departure in both directions.
fn retained_track_joint(a: &PadContour, b: &PadContour, new_a: &PadContour, new_b: &PadContour, clearance: f64) -> bool {
    let (Some(first), Some(second), Some(moved), Some(other)) =
        (a.track_centerline(), b.track_centerline(), new_a.track_centerline(), new_b.track_centerline())
    else {
        return false;
    };
    let station = follows_station(first, second, moved, other).or_else(|| follows_station(second, first, other, moved));
    station.is_some_and(|point| {
        let joint = PadContour::capsule(point, point, 0.);
        local_departure(new_a, new_b, &joint, clearance) && local_departure(new_b, new_a, &joint, clearance)
    })
}

/// A displaced chain can split around a protected contact. Verify the fixed source station
/// on the actual final fragment, including its clearance departure from the moved joint.
fn retained_split_joint(joint: &PadContour, track: &PadContour, moved: &PadContour, fragment: &PadContour, clearance: f64) -> bool {
    let (Some(old), Some(support), Some(new), Some(piece)) =
        (joint.track_centerline(), track.track_centerline(), moved.track_centerline(), fragment.track_centerline())
    else {
        return false;
    };
    let on_leg = |point, line: [Point; 2]| super::chains::on_leg(point, line[0], line[1]);
    let at_source_end = (0..2).filter_map(|i| (old[i] == new[i] && on_leg(old[i], support)).then_some(old[i]));
    at_source_end.chain(follows_station(support, old, support, new)).any(|point| {
        if !on_leg(point, piece) || new.iter().any(|a| piece.iter().any(|b| super::chains::backtracks(*a, point, *b))) {
            return false;
        }
        let contact = PadContour::capsule(point, point, 0.);
        local_departure(moved, fragment, &contact, clearance) && local_departure(fragment, moved, &contact, clearance)
    })
}

/// A branch end on another segment must follow the same longitudinal station.
/// Check displacement in widened integer arithmetic, allowing half a nanometre per axis
/// for the editor's interpolation to the nearest lattice point. A branch cannot fold back
/// along the supporting segment after it moves.
fn follows_station(branch: [Point; 2], support: [Point; 2], moved: [Point; 2], new_support: [Point; 2]) -> Option<Point> {
    let delta = |a: i64, b: i64| i128::from(a) - i128::from(b);
    let dx = delta(support[1].x_nm, support[0].x_nm);
    let dy = delta(support[1].y_nm, support[0].y_nm);
    let length = dx * dx + dy * dy;
    (0..2)
        .find(|&i| {
            if !super::chains::on_leg(branch[i], support[0], support[1]) {
                return false;
            }
            let projection = delta(branch[i].x_nm, support[0].x_nm) * dx + delta(branch[i].y_nm, support[0].y_nm) * dy;
            let follows = |a: i64, b: i64, x: i64| 2 * (delta(x, a) * length - projection * delta(b, a)).abs() <= length;
            follows(new_support[0].x_nm, new_support[1].x_nm, moved[i].x_nm)
                && follows(new_support[0].y_nm, new_support[1].y_nm, moved[i].y_nm)
                && new_support.iter().all(|p| !super::chains::backtracks(moved[1 - i], moved[i], *p))
        })
        .map(|i| moved[i])
}

/// Validate the dimensions that a moved joint retains against the resolved rules on its layers.
pub(crate) fn joint_sizes(view: BoardView<'_>, id: Uuid, contour: &PadContour, rules: crate::board::rules::Values) -> bool {
    if contour.track_centerline().is_some() {
        return contour.radius * 2. >= rules.min_track_width_nm as f64;
    }
    view.vias().binary_search_by_key(&id, |via| via.id).ok().is_some_and(|index| {
        let via = &view.vias()[index];
        rules.validate_sizes(rules.min_track_width_nm, via.diameter_nm, via.drill_nm).is_ok()
    })
}

#[cfg(test)]
mod tests;
