//! Plan a directional pad-to-pad unroute without changing the source board.
use super::*;
use crate::board::{
    Board,
    ratsnest::Endpoint,
    view::{BoardTarget, CopperLayers, rectangle_points},
    work::yield_unit,
};
use std::{
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll, Waker},
};

mod index;

use index::Index;
use serde_json::Map;

type Prepared = Result<(Option<Project>, Value), CommandError>;

// Counts candidate items copied or checked, cooperative planning units, and extra delta
// walks, so a regression can bound per-step work and verify unrelated nets are skipped.
// Calling test thread only.
#[cfg(test)]
std::thread_local! {
    static CANDIDATE_ITEMS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static PLAN_ITEMS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static DELTA_WALKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Own the immutable inputs while any native or browser work queue advances the planner.
/// Dropping the continuation cancels all remaining work without producing a candidate.
pub(super) struct Planner {
    work: Pin<Box<dyn Future<Output = Prepared> + Send>>,
    completed: usize,
}

impl Planner {
    /// Capture only owned inputs; the first planning unit runs when polled.
    /// `command` selects pad-to-pad or part unroute; both share the contact walk and yields.
    pub(super) fn new(command: &str, snapshot: std::sync::Arc<Project>, target: BoardTarget, params: Value) -> Self {
        let work: Pin<Box<dyn Future<Output = Prepared> + Send>> = if command == part::UNROUTE_PART {
            Box::pin(async move { part::prepare(&snapshot, target, &params).await })
        } else {
            Box::pin(async move { prepare(&snapshot, target, &params).await })
        };
        Self { work, completed: 0 }
    }

    /// Consume at most `budget` units, retaining traversal state between polls.
    pub(super) fn step(&mut self, budget: usize) -> Option<Prepared> {
        let mut context = Context::from_waker(Waker::noop());
        for _ in 0..budget {
            match self.work.as_mut().poll(&mut context) {
                Poll::Ready(result) => return Some(result),
                Poll::Pending => self.completed = self.completed.saturating_add(1),
            }
        }
        None
    }

    /// Logical progress, not an estimate of total work on an overlapping board.
    pub(super) fn completed(&self) -> usize {
        self.completed
    }
}

pub(super) mod part;

/// Remove the copper arm leaving one pad, keeping the connections between other pads.
pub const UNROUTE_CONNECTION: &str = "pcb.unroute_connection";

/// Describe a land address local to the explicitly addressed board.
pub(crate) fn pad_address_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["footprint","pad"],"properties":{
        "footprint":crate::ParamKind::FootprintId.schema(),"pad":{"type":"string","pattern":"^[A-Za-z0-9+_-]{1,8}$"}
    }})
}

/// Parse a strict local land address; actual copper must still be resolved on the board.
pub(crate) fn pad_address(value: &Value) -> Option<super::super::Pad> {
    if value.as_object()?.len() != 2 {
        return None;
    }
    super::super::Pad::parse(value["footprint"].as_str()?, value["pad"].as_str()?)
}

impl Session {
    /// Plan against the requested revision, validate the same deletion for preview or apply,
    /// and publish at most one authored change, through the same job as the live editor.
    pub(crate) fn unroute_connection(&mut self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.prepare_copper_edit(UNROUTE_CONNECTION, params)?;
        while !job.step(1024) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Unroute preparation returned no result.".into()))?;
        self.commit_copper_edit_with_report(prepared)?.1.ok_or_else(|| CommandError::Unavailable("Unroute preparation returned no report.".into()))
    }
}

/// Plan and validate deletion against the captured board. A preview checks the same locks but
/// does not send a candidate for publication. No connectivity work runs during publication.
async fn prepare(project: &Project, target: BoardTarget, params: &Value) -> Prepared {
    let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let Cut { tracks, vias, unrouted, lands, contacts } = plan(view, &params["from"], &params["to"]).await?;
    let mut removed = Map::new();
    for (key, ids) in [("tracks", &tracks), ("vias", &vias)] {
        let mut report_ids = Vec::new();
        for id in ids {
            yield_unit().await;
            report_ids.push(Value::String(id.to_string()));
        }
        removed.insert(key.to_owned(), Value::Array(report_ids));
    }
    let candidate = delete_candidate(project, &tracks, &vias).await?;
    yield_unit().await;
    let dry_run = params["dry_run"].as_bool() == Some(true);
    let mut report = Map::new();
    report.insert("dry_run".into(), Value::Bool(dry_run));
    report.insert("removed".into(), Value::Object(removed));
    report.insert("requested".into(), json!({"from":params["from"],"to":params["to"]}));
    report.insert("unrouted".into(), Value::Array(unrouted));
    if candidate.is_some() {
        validate_unroute_tie_contacts(view, &lands, &contacts, None, None, (&tracks, &vias)).await?;
    }
    Ok((candidate.filter(|_| !dry_run), Value::Object(report)))
}

/// One unit of candidate construction, counted by the step-work regression.
async fn candidate_unit() {
    yield_unit().await;
    #[cfg(test)]
    CANDIDATE_ITEMS.with(|items| items.set(items.get() + 1));
}

/// One unit of cooperative board projection or membership resolution, counted by tests.
pub(super) async fn plan_unit() {
    yield_unit().await;
    #[cfg(test)]
    PLAN_ITEMS.with(|items| items.set(items.get() + 1));
}

/// Build the shared deletion command's candidate one item per unit. Retained copper gets the
/// same checks in the same order as `validate`, then removed locked copper gets the refusal
/// of `protect_locked`. Preview and apply both run all of it, so they refuse alike.
async fn delete_candidate(project: &Project, tracks: &[Uuid], vias: &[Uuid]) -> Result<Option<Project>, CommandError> {
    if tracks.is_empty() && vias.is_empty() {
        return Err(CommandError::InvalidParams("name at least one track or via to delete".into()));
    }
    let source = &*project.board;
    let mut gone = BTreeSet::new();
    for id in tracks.iter().chain(vias) {
        candidate_unit().await;
        gone.insert(*id);
    }
    let invalid = CommandError::InvalidParams;
    validate_counts(source.tracks.len().saturating_sub(tracks.len()), source.vias.len().saturating_sub(vias.len())).map_err(invalid)?;
    let copper = copper_layer_ids(project);
    let mut ids = BTreeSet::new();
    let mut locked = None;
    // Saved and edited boards keep ID order, so the retained subsequence normally stays sorted.
    let mut ordered = true;
    let mut kept_tracks: Vec<Track> = Vec::with_capacity(source.tracks.len());
    for track in &source.tracks {
        candidate_unit().await;
        if gone.contains(&track.id) {
            if track.locked && locked.is_none() {
                locked = Some(("Track", track.id));
            }
        } else {
            check_track(track, &copper, &mut ids).map_err(invalid)?;
            ordered &= kept_tracks.last().is_none_or(|last| last.id < track.id);
            kept_tracks.push(track.clone());
        }
    }
    let mut kept_vias: Vec<Via> = Vec::with_capacity(source.vias.len());
    for via in &source.vias {
        candidate_unit().await;
        if gone.contains(&via.id) {
            // As in `protect_locked`, a locked track is reported before any via.
            if via.locked && locked.is_none() {
                locked = Some(("Via", via.id));
            }
        } else {
            ordered &= kept_vias.last().is_none_or(|last| last.id < via.id);
            kept_vias.push(via.clone());
        }
    }
    check_via_layers(!kept_vias.is_empty(), &copper).map_err(invalid)?;
    for via in &kept_vias {
        candidate_unit().await;
        check_via(via, &mut ids).map_err(invalid)?;
    }
    // Like `validate`, store the candidate in ID order.
    if !ordered {
        kept_tracks.sort_by_key(|track| track.id);
        kept_vias.sort_by_key(|via| via.id);
    }
    // Every cut ID names an item of this board, so equal counts mean nothing was removed.
    if kept_tracks.len() == source.tracks.len() && kept_vias.len() == source.vias.len() {
        return Ok(None);
    }
    if let Some((kind, id)) = locked {
        return Err(super::locks::locked(kind, id));
    }
    let board = Board {
        relations: source.relations.clone(),
        dimension_follow: source.dimension_follow,
        removal_limit: source.removal_limit,
        reference_intent: source.reference_intent.clone(),
        local_nets: source.local_nets.clone(),
        zones: copy_items(&source.zones).await,
        pour_keepouts: copy_items(&source.pour_keepouts).await,
        ownership: source.ownership.clone(),
        pad_override_format: source.pad_override_format,
        baseline: source.baseline.clone(),
        assignments: copy_map(&source.assignments).await,
        outline: source.outline,
        drawings: copy_drawings(source.drawings.as_ref()).await,
        setup: source.setup.clone(),
        silkscreen: source.silkscreen,
        rules: source.rules.clone(),
        waivers: source.waivers.clone(),
        placement_origin: source.placement_origin.clone(),
        assembly_profiles: copy_items(&source.assembly_profiles).await,
        tracks: kept_tracks,
        vias: kept_vias,
        via_protection: source.via_protection,
        arcs: copy_items(&source.arcs).await,
        teardrops: copy_items(&source.teardrops).await,
        matching_groups: source.matching_groups.clone(),
        definitions: copy_map(&source.definitions).await,
        footprints: copy_items(&source.footprints).await,
        by_component: copy_map(&source.by_component).await,
    };
    let mut next = project.clone();
    next.board = Arc::new(board);
    Ok(Some(next))
}

/// Copy a board collection one element per unit.
async fn copy_items<T: Clone>(items: &[T]) -> Vec<T> {
    let mut copy = Vec::with_capacity(items.len());
    for item in items {
        candidate_unit().await;
        copy.push(item.clone());
    }
    copy
}

/// Copy a board index one entry per unit.
async fn copy_map<K: Clone + Ord, V: Clone>(map: &BTreeMap<K, V>) -> BTreeMap<K, V> {
    let mut copy = BTreeMap::new();
    for (key, value) in map {
        candidate_unit().await;
        copy.insert(key.clone(), value.clone());
    }
    copy
}

/// Copy authored board drawings, their layers, and their vertices and arcs one item per unit.
async fn copy_drawings(drawings: Option<&crate::board::drawing::Drawings>) -> Option<crate::board::drawing::Drawings> {
    let drawings = drawings?;
    let layers = copy_items(&drawings.layers).await;
    let mut items = Vec::with_capacity(drawings.items.len());
    for drawing in &drawings.items {
        candidate_unit().await;
        let points = copy_items(&drawing.points).await;
        items.push(crate::board::drawing::Drawing {
            id: drawing.id,
            layer: drawing.layer,
            points,
            closed: drawing.closed,
            filled: drawing.filled,
            stroke_nm: drawing.stroke_nm,
            arcs: copy_items(&drawing.arcs).await,
            text: drawing.text.clone(),
            code: drawing.code.clone(),
        });
    }
    Some(crate::board::drawing::Drawings { layers, items })
}

struct Cut {
    tracks: Vec<Uuid>,
    vias: Vec<Uuid>,
    unrouted: Vec<Value>,
    lands: Vec<Land>,
    contacts: Contacts,
}

/// Project placed footprints' physical lands one footprint and one pad per unit, skipping
/// graphics, display net names, and board-wide baseline scans. Pads with layer-specific
/// lands, overrides, or compound copper resolve per pad and attach pad-owned copper artwork
/// per footprint, preserving split-layer projections and plated barrels where a land is omitted.
async fn project_lands(view: BoardView<'_>) -> Result<Vec<Land>, CommandError> {
    let mut lands = Vec::new();
    let project = view.project();
    for footprint in project.board.footprints() {
        plan_unit().await;
        // Match the resolved footprint view, but skip graphics and unused display-net names.
        if footprint.reference_on(project).is_none() {
            continue;
        }
        let Some(definition) = project.board.definition_for(footprint) else { continue };
        let id = format!("footprint-{}", footprint.id);
        let has_pad_copper = super::super::pad_groups::has_pad_copper(definition);
        if !footprint.pad_overrides.is_empty() || definition.has_padstacks() || has_pad_copper {
            let mut pads = Vec::with_capacity(definition.pads.len());
            for pad in &definition.pads {
                plan_unit().await;
                if let Some(resolved) = view.resolve_copper_pad(footprint, definition, pad) {
                    pads.push(resolved);
                }
            }
            if has_pad_copper {
                plan_unit().await;
                view.attach_footprint_pad_copper(footprint, definition, &mut pads).map_err(CommandError::Unavailable)?;
            }
            for pad in pads {
                for land in super::split_lands(&id, pad) {
                    plan_unit().await;
                    land.validate_material().map_err(CommandError::Unavailable)?;
                    lands.push(land);
                }
            }
            continue;
        }
        for pad in &definition.pads {
            plan_unit().await;
            let Some(number) = crate::schematic::PinNumber::new(&pad.number) else { continue };
            let number = number.as_str();
            let CopperLayers::Resolved { layers, .. } = CopperLayers::resolve(view.setup(), pad.copper, footprint.bottom) else { continue };
            let center = footprint.point(pad.center);
            let land = Land {
                key: (id.clone(), number.to_owned()),
                corners: rectangle_points(footprint, pad.center, pad.width_nm, pad.height_nm, pad.rotation),
                layers,
                net: None,
                role_membership: None,
                group: 0,
                round_drill: None,
                plated_slot: pad.plated_slot.and_then(|slot| slot.resolve(center, footprint.rotation, footprint.bottom)),
                center,
                shape: pad.land().place_on(pad.center, footprint).shape,
                analytic: pad.land().analytic_at(center, footprint.rotation, footprint.bottom),
                corner_radius_nm: pad.corner_radius_nm,
                size_nm: (pad.width_nm, pad.height_nm),
            };
            land.validate_material().map_err(CommandError::Unavailable)?;
            lands.push(land);
        }
    }
    Ok(lands)
}

/// Build the accepted baseline terminal-to-net index one net and one terminal per unit.
async fn build_accepted_cooperative(project: &Project) -> Option<BTreeMap<(u64, &str), usize>> {
    let baseline = project.board.baseline.as_ref()?;
    let mut index = BTreeMap::new();
    for (net_index, net) in baseline.nets.iter().enumerate() {
        plan_unit().await;
        for terminal in &net.terminals {
            plan_unit().await;
            index.insert((terminal.component, terminal.terminal.as_str()), net_index);
        }
    }
    Some(index)
}

/// Resolve intrinsic pad, track, and via net memberships cooperatively, including internal
/// jumper-group pads (even on omitted-land plated barrels) and active explicit via intent.
/// Without an accepted baseline, pads read the snapshot's electrical connectivity; if that
/// cache is cold, building it for the whole project runs inside one unit.
async fn build_membership_cooperative<'a>(
    view: BoardView<'a>,
    lands: &[Land],
    accepted: Option<&BTreeMap<(u64, &'a str), usize>>,
) -> (Vec<Option<usize>>, crate::board::via_nets::Memberships) {
    let project = view.project();
    let (tracks, vias) = (view.tracks(), view.vias());
    let local = &project.board.local_nets;
    let mut has_assigned_via = false;
    for via in vias {
        plan_unit().await;
        if via.net_assignment.is_some() {
            has_assigned_via = true;
            break;
        }
    }
    let intent = if has_assigned_via { project.board_intent_memberships_cooperative(accepted).await } else { Default::default() };
    let mut jumpers = BTreeMap::new();
    if let Some(accepted) = accepted
        && view.has_accepted_connectivity()
    {
        let mut any_jumper_def = false;
        for definition in project.board.definitions.values() {
            plan_unit().await;
            if !definition.jumper_groups.is_empty() {
                any_jumper_def = true;
                break;
            }
        }
        if any_jumper_def {
            for footprint in project.board.footprints() {
                plan_unit().await;
                let Some(groups) = project.board.definition_for(footprint).map(|d| &d.jumper_groups).filter(|g| !g.is_empty()) else { continue };
                let terminals = footprint.terminals_by_pad();
                let sets = super::super::pad_groups::jumper_sets(groups, |pad| accepted.get(&(footprint.component, *terminals.get(pad)?)).copied());
                if !sets.is_empty() {
                    jumpers.insert(footprint.id, sets);
                }
            }
        }
    }
    let graph = accepted.is_none().then(|| project.borrowed_electrical_connectivity());
    let mut membership = Vec::with_capacity(lands.len() + tracks.len() + vias.len());
    for land in lands {
        plan_unit().await;
        let net = super::super::Pad::parse(&land.key.0, &land.key.1)
            .and_then(|pad| {
                local
                    .pad(pad)
                    .map(|(member, _)| member)
                    .or_else(|| {
                        project.board.component_pin_for(pad).and_then(|(component, terminal)| {
                            if let Some(accepted) = accepted {
                                accepted.get(&(component, terminal)).copied()
                            } else {
                                graph?.net_index_for(project.component_terminal(component, terminal)?)
                            }
                        })
                    })
                    .or_else(|| jumpers.get(&pad.footprint)?.iter().find(|set| set.pads.contains(pad.number.as_str())).map(|set| set.net))
            })
            .or(land.role_membership);
        membership.push(net);
    }
    if local.is_empty() {
        membership.resize(lands.len() + tracks.len(), None);
    } else {
        for track in tracks {
            plan_unit().await;
            membership.push(local.copper(track.id));
        }
    }
    for via in vias {
        plan_unit().await;
        let net = if let Some(address) = via.net_assignment {
            (project.via_net_state(address) == "active").then(|| intent.ids.get(&address.net).copied()).flatten()
        } else {
            local.copper(via.id)
        };
        membership.push(net);
    }
    (membership, intent)
}

/// Return true when at least one placed footprint's definition declares a net tie, and false
/// when no definition declares one or every declaring definition is unplaced. Yields before each
/// definition, then before each footprint, and stops at the first match in either scan.
async fn has_placed_net_ties_cooperative(project: &Project) -> bool {
    let board = &project.board;
    let mut any_def = false;
    for definition in board.definitions.values() {
        yield_unit().await;
        if !definition.net_ties.is_empty() {
            any_def = true;
            break;
        }
    }
    if !any_def {
        return false;
    }
    for footprint in board.footprints() {
        yield_unit().await;
        if board.definition_for(footprint).is_some_and(|definition| !definition.net_ties.is_empty()) {
            return true;
        }
    }
    false
}

struct IslandEval<'a> {
    project: &'a Project,
    lands: &'a [Land],
    vias: &'a [Via],
    via_start: usize,
    contacts: &'a Contacts,
    ties: &'a DirectPadTies,
    membership: &'a [Option<usize>],
}

impl IslandEval<'_> {
    /// Walk one logical island (routed contacts plus non-exempt direct pad contacts) under
    /// `remove`, caching its cleanly resolved singleton net (or `None` when empty, conflicting,
    /// or containing a non-active assigned via) for every visited node.
    async fn resolve_logical_island(
        &self,
        start: usize,
        remove: &[bool],
        seen: &mut [bool],
        resolved: &mut [Option<Option<usize>>],
    ) -> Option<usize> {
        if let Some(cached) = resolved[start] {
            return cached;
        }
        seen[start] = true;
        let mut queue = vec![start];
        let mut cursor = 0;
        let mut single_net: Option<usize> = None;
        let mut conflict = false;
        let mut unresolved_via = false;
        while let Some(&node) = queue.get(cursor) {
            yield_unit().await;
            cursor += 1;
            if let Some(net) = self.membership.get(node).copied().flatten() {
                match single_net {
                    None => single_net = Some(net),
                    Some(existing) if existing != net => conflict = true,
                    Some(_) => {}
                }
            }
            if let Some(via) = node.checked_sub(self.via_start).and_then(|index| self.vias.get(index))
                && via.net_assignment.is_some_and(|address| self.project.via_net_state(address) != "active")
            {
                unresolved_via = true;
            }
            for neighbor in self.contacts.contacts(node, false).await {
                yield_unit().await;
                if !remove[neighbor] && !seen[neighbor] {
                    seen[neighbor] = true;
                    queue.push(neighbor);
                }
            }
            if node < self.lands.len() {
                for neighbor in self.contacts.contacts(node, true).await {
                    yield_unit().await;
                    if !seen[neighbor] && !allows_direct_pad_tie(self.ties.member(&self.lands[node].key), self.ties.member(&self.lands[neighbor].key))
                    {
                        seen[neighbor] = true;
                        queue.push(neighbor);
                    }
                }
            }
        }
        let result = (!conflict && !unresolved_via).then_some(single_net).flatten();
        for node in queue {
            yield_unit().await;
            resolved[node] = Some(result);
        }
        result
    }
}

/// Cooperatively reject a copper deletion that causes any retained track or via touching a
/// placed net-tie bridge to lose its previously approved singleton member-net ownership.
async fn validate_unroute_tie_contacts<'a>(
    view: BoardView<'a>,
    lands: &[Land],
    contacts: &Contacts,
    accepted: Option<&BTreeMap<(u64, &'a str), usize>>,
    membership: Option<&[Option<usize>]>,
    (removed_tracks, removed_vias): (&[Uuid], &[Uuid]),
) -> Result<(), CommandError> {
    let project = view.project();
    if !has_placed_net_ties_cooperative(project).await {
        return Ok(());
    }
    let owned_accepted = if accepted.is_none() { build_accepted_cooperative(project).await } else { None };
    let accepted = accepted.or(owned_accepted.as_ref());
    let ties = DirectPadTies::capture_cooperative(view, accepted).await;
    if ties.bridges.is_empty() {
        return Ok(());
    }
    let (tracks, vias) = (view.tracks(), view.vias());
    let pads = lands.len();
    let via_start = pads + tracks.len();
    let nodes = via_start + vias.len();
    let mut removed_track_ids = BTreeSet::new();
    for &id in removed_tracks {
        yield_unit().await;
        removed_track_ids.insert(id);
    }
    let mut removed_via_ids = BTreeSet::new();
    for &id in removed_vias {
        yield_unit().await;
        removed_via_ids.insert(id);
    }
    let mut removed = vec![false; nodes];
    for (index, track) in tracks.iter().enumerate() {
        yield_unit().await;
        if removed_track_ids.contains(&track.id) {
            removed[pads + index] = true;
        }
    }
    for (index, via) in vias.iter().enumerate() {
        yield_unit().await;
        if removed_via_ids.contains(&via.id) {
            removed[via_start + index] = true;
        }
    }
    let copper_layers: Vec<_> =
        view.layers().into_iter().filter(|layer| layer.purpose == super::super::setup::LayerPurpose::Copper).map(|layer| layer.id).collect();
    let mut touching = Vec::new();
    for (bridge_index, bridge) in ties.bridges.iter().enumerate() {
        yield_unit().await;
        let contour = PadContour::polygon(bridge.points.clone().into(), 0);
        for node in contacts.index.query(contour.bounds()).await {
            yield_unit().await;
            if node < pads || removed[node] {
                continue;
            }
            let shares_layer = if node < via_start {
                tracks[node - pads].layer == bridge.layer
            } else {
                copper_layers.contains(&bridge.layer) && vias[node - via_start].reaches(bridge.layer)
            };
            if !shares_layer {
                continue;
            }
            let gap = contour.clearance_gap(&contacts.contours[node], contour.gap(&contacts.contours[node]), 0.0);
            if gap <= 0.0 {
                let other_name = if node < via_start { tracks[node - pads].id.to_string() } else { vias[node - via_start].id.to_string() };
                touching.push((bridge.name.as_str(), other_name, bridge_index, node));
            }
        }
    }
    if touching.is_empty() {
        return Ok(());
    }
    touching.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
    let owned_membership = if membership.is_none() { Some(build_membership_cooperative(view, lands, accepted).await.0) } else { None };
    let membership = membership.or(owned_membership.as_deref()).unwrap_or(&[]);
    let eval = IslandEval { project, lands, vias, via_start, contacts, ties: &ties, membership };
    let mut cand_seen = vec![false; nodes];
    let mut cand_resolved = vec![None; nodes];
    let mut source_cache: Option<IslandCache> = None;
    for (bridge_name, other_name, bridge_index, node) in touching {
        yield_unit().await;
        let approved_nets = &ties.bridges[bridge_index].member_nets;
        let cand_net = eval.resolve_logical_island(node, &removed, &mut cand_seen, &mut cand_resolved).await;
        if cand_net.is_some_and(|net| approved_nets.contains(&net)) {
            continue;
        }
        let cache = source_cache.get_or_insert_with(|| IslandCache::new(nodes));
        let src_net = eval.resolve_logical_island(node, &cache.removed, &mut cache.seen, &mut cache.resolved).await;
        if src_net.is_some_and(|net| approved_nets.contains(&net)) {
            return Err(CommandError::InvalidParams(format!("Copper {other_name} makes an unauthorized contact with net tie {bridge_name}.")));
        }
    }
    Ok(())
}

struct IslandCache {
    removed: Vec<bool>,
    seen: Vec<bool>,
    resolved: Vec<Option<Option<usize>>>,
}

impl IslandCache {
    fn new(nodes: usize) -> Self {
        Self { removed: vec![false; nodes], seen: vec![false; nodes], resolved: vec![None; nodes] }
    }
}

/// Find an exclusive arm on a stable shortest contact path using the resolved copper of
/// each pad layer, including plated barrels where a land is omitted. Reserve the paths
/// back to `to` from every other pad and refuse alternate routes or collateral breaks.
async fn plan(view: BoardView<'_>, from: &Value, to: &Value) -> Result<Cut, CommandError> {
    let lands = project_lands(view).await?;
    let addresses = [from, to].map(|value| (value["footprint"].as_str(), value["pad"].as_str()));
    let mut endpoints = [None; 2];
    for (index, land) in lands.iter().enumerate() {
        plan_unit().await;
        for (endpoint, address) in endpoints.iter_mut().zip(addresses) {
            if address == (Some(land.key.0.as_str()), Some(land.key.1.as_str())) {
                endpoint.get_or_insert(index);
            }
        }
    }
    let [Some(from), Some(to)] = endpoints else {
        return Err(CommandError::NotFound("Both endpoints must be pads with copper on the addressed board.".into()));
    };
    if lands[from].key == lands[to].key {
        return Err(CommandError::InvalidParams("Choose two distinct pads.".into()));
    }
    let (tracks, vias) = (view.tracks(), view.vias());
    let Some(affected) = same_net(view.project(), [&lands[from], &lands[to]]).await else {
        return Err(CommandError::InvalidParams("Both pads must belong to the same intended net.".into()));
    };
    let contacts = Contacts::new(&lands, tracks, vias).await;
    let no_removals = vec![false; contacts.bounds.len()];
    let mut before = vec![None; no_removals.len()];
    let original = contacts.walk(to, &no_removals, &mut before).await;
    let from_key = &lands[from].key;
    let same_from = |pad: usize| lands.get(pad).is_some_and(|land| &land.key == from_key);
    let Some(mut first) = before[from] else {
        return Err(CommandError::InvalidParams("The pads are not joined by routed copper.".into()));
    };
    while same_from(first) {
        let Some(parent) = before[first] else { break };
        first = parent;
    }
    // Routed islands don't count direct pad-on-pad overlaps, and no track cut separates a
    // pad from one it touches. Overlaps elsewhere get the post-cut connectivity checks.
    for pad in contacts.pad_nodes(from) {
        if !contacts.contacts(pad, true).await.is_empty() {
            return Err(CommandError::InvalidParams("The pad to detach overlaps another pad; delete copper explicitly.".into()));
        }
    }
    let mut protected = no_removals.clone();
    for pad in (0..lands.len()).filter(|&pad| !same_from(pad)) {
        yield_unit().await;
        let mut node = pad;
        while let Some(parent) = before[node] {
            yield_unit().await;
            if protected[node] {
                break;
            }
            protected[node] = true;
            node = parent;
        }
    }
    let via_start = lands.len() + tracks.len();
    // An explicitly assigned via anchors its copper even on the selected path, so the cut
    // stops before it and keeps it with the copper on its far side.
    let assigned = |node: usize| node >= via_start && vias[node - via_start].net_assignment.is_some();
    let mut remove = no_removals.clone();
    let mut node = first;
    while node >= lands.len() && !protected[node] && !assigned(node) {
        yield_unit().await;
        remove[node] = true;
        let Some(parent) = before[node] else { break };
        node = parent;
    }
    if assigned(first) {
        return Err(CommandError::InvalidParams("An assigned via joins the pad to detach; it cannot be kept while separating them.".into()));
    }
    if !remove[first] {
        return Err(CommandError::InvalidParams("No exclusive routed arm leaves the first pad.".into()));
    }
    let mut after = vec![None; remove.len()];
    contacts.walk(to, &remove, &mut after).await;
    for pad in 0..lands.len() {
        yield_unit().await;
        let retained = if same_from(pad) { after[pad].is_none() } else { before[pad].is_none() || after[pad].is_some() };
        if !retained {
            return Err(CommandError::InvalidParams("Cannot separate these pads without cutting another connection.".into()));
        }
    }
    // A pad overlap elsewhere can still join the detached side to the retained copper,
    // which routed walks don't cross. Follow such overlaps before claiming separation.
    let mut reached = no_removals.clone();
    reached[from] = true;
    let mut queue = vec![from];
    let mut i = 0;
    while let Some(&node) = queue.get(i) {
        yield_unit().await;
        i += 1;
        let mut neighbors = contacts.contacts(node, false).await;
        if node < lands.len() && node != from {
            neighbors.extend(contacts.contacts(node, true).await);
        }
        for neighbor in neighbors {
            yield_unit().await;
            if remove[neighbor] || reached[neighbor] {
                continue;
            }
            if after[neighbor].is_some() {
                return Err(CommandError::InvalidParams("Cannot separate these pads: they stay joined through overlapping pads.".into()));
            }
            reached[neighbor] = true;
            queue.push(neighbor);
        }
    }

    // Contour overlap at the pad can let BFS skip part of a segmented arm. Follow
    // the cut into the now-exclusive from side, without crossing the pad onto
    // unrelated copper that only used to touch the arm through that pad.
    let mut from_side = vec![None; remove.len()];
    contacts.walk(from, &remove, &mut from_side).await;
    let mut stubs = cut_frontier(&original, &remove).await;
    let mut i = 0;
    while let Some(&node) = stubs.get(i) {
        i += 1;
        for neighbor in contacts.contacts(node, false).await {
            yield_unit().await;
            // Assigned vias and the copper beyond them stay for the anchor check below.
            if neighbor >= lands.len() && !assigned(neighbor) && from_side[neighbor].take().is_some() {
                stubs.push(neighbor);
                if neighbor < via_start {
                    remove[neighbor] = true;
                }
            }
        }
    }

    // End caps can also shortcut a segment between two cut segments. Only walk
    // residual components touching the cut; copper isolated before it is unrelated.
    // The retained side is already marked and none of the stub removals touched it.
    for cut in cut_frontier(&original, &remove).await {
        for node in contacts.contacts(cut, false).await {
            yield_unit().await;
            if remove[node] || after[node].is_some() {
                continue;
            }
            let component = contacts.walk(node, &remove, &mut after).await;
            // Retained pads and locked or explicitly assigned vias anchor the group.
            // A required locked track is refused by shared deletion.
            let mut anchored = false;
            for &n in &component {
                yield_unit().await;
                if n < lands.len() || (n >= via_start && (vias[n - via_start].locked || vias[n - via_start].net_assignment.is_some())) {
                    anchored = true;
                    break;
                }
            }
            if !anchored {
                for n in component {
                    yield_unit().await;
                    remove[n] = true;
                }
            }
        }
    }

    let mut track_ids = Vec::new();
    let mut via_ids = Vec::new();
    for (i, track) in tracks.iter().enumerate() {
        yield_unit().await;
        if remove[lands.len() + i] {
            track_ids.push(track.id);
        }
    }
    for (i, via) in vias.iter().enumerate() {
        yield_unit().await;
        if remove[via_start + i] {
            via_ids.push(via.id);
        }
    }
    let unrouted = airwire_delta(view, &contacts, &lands, (from, to), &affected, &no_removals, &mut before).await;
    Ok(Cut { tracks: track_ids, vias: via_ids, unrouted, lands, contacts })
}

/// Search only for the two mapped terminals; the accepted baseline keeps last-match precedence.
/// When they share a net, return every accepted net containing the first terminal, in index
/// order: only their display can change when its pad is detached. A pad belongs to one
/// terminal, so no other net resolves an endpoint there. Without an accepted baseline,
/// retain the existing authoritative electrical graph fallback, which displays no airwires.
async fn same_net(project: &Project, lands: [&Land; 2]) -> Option<Vec<usize>> {
    let terminals = lands.map(|land| {
        let pad = super::super::Pad::parse(&land.key.0, &land.key.1)?;
        project.board.component_pin_for(pad)
    });
    let [Some(a), Some(b)] = terminals else { return None };
    if let Some(baseline) = &project.board.baseline {
        let mut membership = [None; 2];
        let mut affected = Vec::new();
        for (index, net) in baseline.nets.iter().enumerate() {
            yield_unit().await;
            for terminal in &net.terminals {
                yield_unit().await;
                let key = (terminal.component, terminal.terminal.as_str());
                if key == a {
                    membership[0] = Some(index);
                    if affected.last() != Some(&index) {
                        affected.push(index);
                    }
                }
                if key == b {
                    membership[1] = Some(index);
                }
            }
        }
        (membership[0].is_some() && membership[0] == membership[1]).then_some(affected)
    } else {
        yield_unit().await;
        let graph = project.borrowed_electrical_connectivity();
        let [a, b] = [a, b].map(|(component, pin)| project.component_terminal(component, pin).and_then(|end| graph.net_index_for(end)));
        (a.is_some() && a == b).then(Vec::new)
    }
}

/// Collect removed nodes in the original component's breadth-first order.
async fn cut_frontier(original: &[usize], remove: &[bool]) -> Vec<usize> {
    let mut cut = Vec::new();
    for &node in original {
        yield_unit().await;
        if remove[node] {
            cut.push(node);
        }
    }
    cut
}

/// Indexed contour contacts, with the same predicate and stable order as routed islands.
struct Contacts {
    contours: Vec<PadContour>,
    bounds: Vec<[f64; 4]>,
    /// The layers of each node; `None` for a via through the whole board.
    layers: Vec<Option<Vec<Uuid>>>,
    index: Index,
    pads: usize,
    pad_group: Vec<Option<usize>>,
    pad_groups: Vec<Vec<usize>>,
}
impl Contacts {
    /// Project one geometry node at a time and build the hierarchy cooperatively.
    /// Store each plated pad's layer groups once, even when the board has many layers.
    async fn new(lands: &[Land], tracks: &[Track], vias: &[Via]) -> Self {
        let mut contours = Vec::new();
        let mut bounds = Vec::new();
        let mut layers = Vec::new();
        for land in lands {
            yield_unit().await;
            contours.push(land.contour());
            layers.push(Some(land.layers.clone()));
        }
        for track in tracks {
            yield_unit().await;
            contours.push(PadContour::capsule(track.start, track.end, track.width_nm as f64 / 2.));
            layers.push(Some(vec![track.layer]));
        }
        for via in vias {
            yield_unit().await;
            contours.push(PadContour::capsule(via.at, via.at, via.diameter_nm as f64 / 2.));
            layers.push(via.span_layers());
        }
        for contour in &contours {
            yield_unit().await;
            bounds.push(contour.bounds());
        }
        let index = Index::new(&bounds).await;
        let mut by_pad = BTreeMap::<_, Vec<_>>::new();
        for (index, land) in lands.iter().enumerate() {
            yield_unit().await;
            by_pad.entry(&land.key).or_default().push(index);
        }
        let mut pad_group = vec![None; lands.len()];
        let mut pad_groups = Vec::new();
        for group in by_pad.into_values().filter(|group| group.len() > 1) {
            for &index in &group {
                yield_unit().await;
                pad_group[index] = Some(pad_groups.len());
            }
            pad_groups.push(group);
        }
        Self { contours, bounds, layers, index, pads: lands.len(), pad_group, pad_groups }
    }

    /// Visit the addressed land and every other projection of the same physical pad.
    fn pad_nodes(&self, node: usize) -> impl Iterator<Item = usize> + '_ {
        let group = self.pad_group.get(node).copied().flatten();
        std::iter::once(node).chain(group.into_iter().flat_map(|group| self.pad_groups[group].iter().copied()).filter(move |&other| other != node))
    }

    /// Prune disjoint subtrees and decide exact contacts in increasing source-ID order.
    /// Direct pad overlap remains strict; routed contacts remain inclusive.
    async fn contacts(&self, node: usize, pads_only: bool) -> Vec<usize> {
        let group = self.pad_group.get(node).copied().flatten();
        let mut result = Vec::new();
        if !pads_only {
            for other in self.pad_nodes(node).skip(1) {
                yield_unit().await;
                result.push(other);
            }
        }
        for other in self.index.query(self.bounds[node]).await {
            yield_unit().await;
            if other == node || group.is_some_and(|group| self.pad_group.get(other) == Some(&Some(group))) || (pads_only && other >= self.pads) {
                continue;
            }
            let touching = if pads_only {
                shares_layer(self.layers[node].as_ref(), self.layers[other].as_ref()) && self.contours[node].overlaps(&self.contours[other])
            } else {
                node.max(other) >= self.pads && routed_contact(&self.layers, &self.bounds, &self.contours, node.max(other), node.min(other))
            };
            if touching {
                result.push(other);
            }
        }
        if !pads_only && group.is_some() {
            result.sort_unstable();
        }
        result
    }

    /// Mark and return one component in breadth-first order. Reusing marks avoids
    /// revisiting components while enumerating disconnected pads for the report.
    async fn walk(&self, root: usize, remove: &[bool], parent: &mut [Option<usize>]) -> Vec<usize> {
        parent[root] = Some(root);
        self.walk_from(vec![root], |node, neighbor| {
            if remove[neighbor] || parent[neighbor].is_some() {
                return false;
            }
            parent[neighbor] = Some(node);
            true
        })
        .await
    }

    /// Traverse contacts from premarked roots. `discover` marks a candidate and returns true
    /// only when it is eligible and has not already been reached.
    async fn walk_from(&self, mut queue: Vec<usize>, mut discover: impl FnMut(usize, usize) -> bool) -> Vec<usize> {
        let mut i = 0;
        while let Some(&node) = queue.get(i) {
            yield_unit().await;
            i += 1;
            for neighbor in self.contacts(node, false).await {
                yield_unit().await;
                if discover(node, neighbor) {
                    queue.push(neighbor);
                }
            }
        }
        queue
    }
}

/// Reuse the accepted display's ordering rather than inventing an airwire from the requested
/// endpoints. Only `from` changes pad connectivity: stubs cannot touch the retained side and
/// orphan components touch no pads. All other islands keep their original membership, so
/// only the `affected` nets, which contain the detached pad, are built before and after.
async fn airwire_delta(
    view: BoardView<'_>,
    contacts: &Contacts,
    lands: &[Land],
    (from, to): (usize, usize),
    affected: &[usize],
    no_removals: &[bool],
    parent: &mut [Option<usize>],
) -> Vec<Value> {
    if affected.is_empty() || !view.has_accepted_connectivity() {
        return Vec::new();
    }
    let Some(baseline) = &view.project().board.baseline else {
        return Vec::new();
    };
    let mut affected_terminals = BTreeSet::new();
    for &net in affected {
        yield_unit().await;
        let Some(state) = baseline.nets.get(net) else { continue };
        for terminal in &state.terminals {
            yield_unit().await;
            affected_terminals.insert((terminal.component, terminal.terminal.as_str()));
        }
    }
    // Canonical display islands depend only on equality, not on the numeric IDs.
    let mut copper = Copper::default();
    for (node, land) in lands.iter().enumerate() {
        yield_unit().await;
        if parent.get(node).copied().flatten().is_some() {
            // Before any other walk, these are precisely the original component.
            copper.pads.insert(land.key.clone(), to);
        }
    }
    for (node, land) in lands.iter().enumerate() {
        yield_unit().await;
        let in_affected = super::super::Pad::parse(&land.key.0, &land.key.1)
            .and_then(|pad| view.project().board.component_pin_for(pad))
            .is_some_and(|terminal| affected_terminals.contains(&terminal));
        if in_affected && parent.get(node).copied().flatten().is_none() {
            #[cfg(test)]
            DELTA_WALKS.with(|walks| walks.set(walks.get() + 1));
            for member in contacts.walk(node, no_removals, parent).await {
                yield_unit().await;
                if let Some(land) = lands.get(member) {
                    copper.pads.insert(land.key.clone(), node);
                }
            }
        }
    }
    let edge = |from: &Endpoint, to: &Endpoint| (from.pad.footprint, from.pad.number, to.pad.footprint, to.pad.number);
    let mut old = BTreeSet::new();
    for line in view.build_ratsnest::<true>(&copper, Some(affected)).await.into_iter().flat_map(|r| r.lines) {
        yield_unit().await;
        old.insert((line.net, edge(&line.from, &line.to)));
    }
    if let Some(land) = lands.get(from) {
        copper.pads.insert(land.key.clone(), lands.len());
    }
    let address = |end: &Endpoint| json!({"footprint":end.footprint,"pad":end.pad.number.as_str()});
    let mut delta = Vec::new();
    for line in view.build_ratsnest::<true>(&copper, Some(affected)).await.into_iter().flat_map(|r| r.lines) {
        yield_unit().await;
        if !old.contains(&(line.net, edge(&line.from, &line.to))) {
            delta.push(json!({"from":address(&line.from),"to":address(&line.to)}));
        }
    }
    delta
}

#[cfg(test)]
mod tests;
