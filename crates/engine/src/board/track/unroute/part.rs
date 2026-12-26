//! Remove part-side arms while reserving routed paths between retained contacts.
use super::*;
use std::collections::BTreeMap;

#[cfg(test)]
std::thread_local! {
    static RESERVE_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static RESERVE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Unroute copper leading from the pads of one placed footprint on an explicit board.
pub const UNROUTE_PART: &str = "pcb.unroute_part";

#[derive(Default, serde::Serialize)]
struct NetCopper {
    net: usize,
    name: Option<String>,
    tracks: Vec<Uuid>,
    vias: Vec<Uuid>,
}

#[derive(Clone, Eq, PartialEq, Ord, PartialOrd, serde::Serialize)]
struct PadRef {
    footprint: String,
    pad: String,
}

#[derive(Eq, PartialEq, Ord, PartialOrd, serde::Serialize)]
struct LockBlocked {
    net: usize,
    name: Option<String>,
    pads: Vec<String>,
    locked_tracks: Vec<Uuid>,
    locked_vias: Vec<Uuid>,
    connected_pads: Vec<PadRef>,
}

impl Session {
    /// Plan all affected pads against one revision; preview validates the same candidate
    /// and a nonempty apply publishes a single authored change for every affected net.
    pub(crate) fn unroute_part(&mut self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.prepare_copper_edit(UNROUTE_PART, params)?;
        while !job.step(1024) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Part unroute preparation returned no result.".into()))?;
        self.commit_copper_edit_with_report(prepared)?
            .1
            .ok_or_else(|| CommandError::Unavailable("Part unroute preparation returned no report.".into()))
    }
}

struct Planned<'a> {
    removed_by_net: Vec<NetCopper>,
    kept_by_net: Vec<NetCopper>,
    lock_blocked: Vec<LockBlocked>,
    context: Option<PartContext<'a>>,
}

struct PartContext<'a> {
    lands: Vec<Land>,
    contacts: Contacts,
    accepted: Option<BTreeMap<(u64, &'a str), usize>>,
    membership: Vec<Option<usize>>,
}

/// Validate the same prospective deletion for preview and apply. Only apply returns a candidate.
/// Planning yields per footprint, pad, membership, contact, and traversal step, as pad-to-pad unroute does.
pub(super) async fn prepare(project: &Project, target: BoardTarget, params: &Value) -> Prepared {
    let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let footprint = params["footprint"].as_str().unwrap_or_default();
    if !view.placement(footprint).is_some_and(|placement| placement.reference_on(project).is_some()) {
        return Err(CommandError::NotFound("Unknown placed footprint on the addressed board.".into()));
    }
    let Planned { removed_by_net, kept_by_net, lock_blocked, context } = plan(view, footprint).await?;
    let dry_run = params["dry_run"].as_bool() == Some(true);
    let mut candidate = None;
    if !removed_by_net.is_empty() {
        let mut tracks = Vec::new();
        let mut vias = Vec::new();
        for group in &removed_by_net {
            yield_unit().await;
            for &id in &group.tracks {
                yield_unit().await;
                tracks.push(id);
            }
            for &id in &group.vias {
                yield_unit().await;
                vias.push(id);
            }
        }
        candidate = delete_candidate(project, &tracks, &vias).await?;
        if candidate.is_some()
            && let Some(context) = &context
        {
            validate_unroute_tie_contacts(
                view,
                &context.lands,
                &context.contacts,
                context.accepted.as_ref(),
                Some(&context.membership),
                (&tracks, &vias),
            )
            .await?;
        }
    }
    Ok((
        candidate.filter(|_| !dry_run),
        json!({
            "dry_run": dry_run,
            "footprint": footprint,
            "removed_by_net": removed_by_net,
            "kept_by_net": kept_by_net,
            "lock_blocked": lock_blocked,
        }),
    ))
}

/// Resolve by intrinsic membership, never by the display name, and only walk islands
/// reached from the part's assigned pads. An overlapping land or conflicting intent
/// makes an island ambiguous; leave that island alone without blocking other nets.
async fn plan<'a>(view: BoardView<'a>, footprint: &str) -> Result<Planned<'a>, CommandError> {
    let lands = project_lands(view).await?;
    let (tracks, vias) = (view.tracks(), view.vias());
    if tracks.is_empty() && vias.is_empty() {
        return Ok(Planned { removed_by_net: Vec::new(), kept_by_net: Vec::new(), lock_blocked: Vec::new(), context: None });
    }
    let project = view.project();
    let local = &project.board.local_nets;
    let accepted = build_accepted_cooperative(project).await;
    let (membership, intent) = build_membership_cooperative(view, &lands, accepted.as_ref()).await;
    let pads = lands.len();
    let via_start = pads + tracks.len();
    let nodes = membership.len();
    // Node IDs come from the same projection, but out-of-range lookups skip rather than panic.
    let member = |node: usize| membership.get(node).copied().flatten();
    let selected = |node: usize| lands.get(node).is_some_and(|land| land.key.0 == footprint && member(node).is_some());
    let mut any_selected = false;
    for node in 0..pads {
        plan_unit().await;
        if selected(node) {
            any_selected = true;
            break;
        }
    }
    if !any_selected {
        return Ok(Planned { removed_by_net: Vec::new(), kept_by_net: Vec::new(), lock_blocked: Vec::new(), context: None });
    }
    let contacts = Contacts::new(&lands, tracks, vias).await;
    let track = |node: usize| node.checked_sub(pads).and_then(|index| tracks.get(index));
    let via = |node: usize| node.checked_sub(via_start).and_then(|index| vias.get(index));
    let is_locked = |node: usize| {
        if node < pads {
            false
        } else if node < via_start {
            track(node).is_some_and(|track| track.locked)
        } else {
            via(node).is_some_and(|via| via.locked)
        }
    };
    let retained = |node: usize| {
        if node < pads {
            !selected(node)
        } else if node < via_start {
            false
        } else {
            via(node).is_some_and(|via| via.net_assignment.is_some() || local.copper(via.id).is_some())
        }
    };
    let anchor = |node: usize| retained(node) || is_locked(node);
    let net_name = |net: usize| {
        local.name(net).map(str::to_owned).or_else(|| intent.names.get(&net).cloned()).or_else(|| {
            if let Some(baseline) = &project.board.baseline {
                baseline.net_name(net)
            } else {
                Some(project.borrowed_electrical_connectivity().net_name(net))
            }
        })
    };

    let mut seen = vec![false; nodes];
    let mut parent = vec![None; nodes];
    let no_removals = vec![false; nodes];
    let mut protected = vec![false; nodes];
    let mut in_cut = vec![false; nodes];
    let mut comp_seen = vec![false; nodes];
    let mut removed_report = BTreeMap::new();
    let mut kept_report = BTreeMap::new();
    let mut lock_blocked = Vec::new();
    for root in 0..pads {
        yield_unit().await;
        if !selected(root) || seen.get_mut(root).map(|seen| std::mem::replace(seen, true)) != Some(false) {
            continue;
        }
        let mut island = contacts.walk_from(vec![root], |_, node| seen.get_mut(node).is_some_and(|seen| !std::mem::replace(seen, true))).await;
        // `selected` admits only pads with membership; skip defensively rather than panic.
        let Some(net) = member(root) else {
            continue;
        };
        let mut ambiguous = false;
        for &node in &island {
            yield_unit().await;
            if member(node).is_some_and(|member| member != net)
                || (via(node).is_some_and(|via| via.net_assignment.is_some()) && member(node).is_none())
            {
                ambiguous = true;
                break;
            }
        }
        if ambiguous || overlaps_pad(&contacts, &island, pads).await {
            // Report the island once under the first selected pad's net, without inferring ownership.
            for &node in &island {
                yield_unit().await;
                if node >= pads {
                    push_copper(&mut kept_report, net, node, &net_name, track, via);
                }
            }
            continue;
        }
        island.sort_unstable();
        if !reserve_paths(&contacts, &island, anchor, &no_removals, &mut parent, &mut protected).await {
            continue;
        }
        let mut cut = exclusive_arms(&contacts, &lands, tracks, vias, &island, &protected, selected).await;
        prune_surviving_vias(&contacts, &island, &protected, via_start, selected, &mut cut).await;
        for &removed in &cut {
            yield_unit().await;
            if let Some(slot) = in_cut.get_mut(removed) {
                *slot = true;
            }
            push_copper(&mut removed_report, net, removed, &net_name, track, via);
        }
        let mut lock_count = 0;
        for &node in &island {
            yield_unit().await;
            if node >= pads && in_cut.get(node) != Some(&true) {
                lock_count += usize::from(is_locked(node));
                push_copper(&mut kept_report, net, node, &net_name, track, via);
            }
        }
        if lock_count > 0 {
            // Find surviving components of `island \ cut` that still touch a selected pad and a lock.
            let mut locked_comps = Vec::new();
            for &node in &island {
                yield_unit().await;
                if !selected(node) || comp_seen.get_mut(node).map(|seen| std::mem::replace(seen, true)) != Some(false) {
                    continue;
                }
                let comp = contacts
                    .walk_from(vec![node], |_, next| {
                        in_cut.get(next) != Some(&true) && comp_seen.get_mut(next).is_some_and(|seen| !std::mem::replace(seen, true))
                    })
                    .await;
                let mut has_comp_lock = false;
                for &member in &comp {
                    yield_unit().await;
                    if is_locked(member) {
                        has_comp_lock = true;
                        break;
                    }
                }
                if has_comp_lock {
                    locked_comps.push(comp);
                }
            }
            if !locked_comps.is_empty() {
                // Compare against the cut with locks ignored so locks on shared trunks or
                // multi-attachment detours are not blamed when they did not block detachment.
                if reserve_paths(&contacts, &island, retained, &no_removals, &mut parent, &mut protected).await {
                    let mut unlocked_cut = exclusive_arms(&contacts, &lands, tracks, vias, &island, &protected, selected).await;
                    // A via can survive pruning through contact with a retained pad yet its lock
                    // can change the junction test and prevent the pad-side track from being cut.
                    let mut arm_locks = BTreeSet::new();
                    for &node in &unlocked_cut {
                        yield_unit().await;
                        if is_locked(node) {
                            arm_locks.insert(node);
                        }
                    }
                    prune_surviving_vias(&contacts, &island, &protected, via_start, selected, &mut unlocked_cut).await;
                    for comp in locked_comps {
                        let mut comp_pads = BTreeSet::new();
                        let mut locked_tracks = BTreeSet::new();
                        let mut locked_vias = BTreeSet::new();
                        let mut connected_pads = BTreeSet::new();
                        // The surviving component joins these pads to copper. Only report pads
                        // that would actually lose their last contact without locks.
                        let detached = detached_pads(&contacts, &comp, pads, selected, &unlocked_cut).await;
                        if detached.is_empty() {
                            continue;
                        }
                        // Every lock touching a blocked pad is independently sufficient. Strip
                        // these together, then check the remaining anchors as a group: a via
                        // on the pad must not mask a pair of locks on opposite arms.
                        let mut blockers = BTreeSet::new();
                        for &node in &detached {
                            yield_unit().await;
                            if let Some(land) = lands.get(node) {
                                comp_pads.insert(land.key.1.clone());
                            }
                            for land in contacts.pad_nodes(node) {
                                yield_unit().await;
                                for neighbor in contacts.contacts(land, false).await {
                                    yield_unit().await;
                                    if arm_locks.contains(&neighbor) {
                                        blockers.insert(neighbor);
                                    }
                                }
                            }
                        }
                        let mut remaining = BTreeSet::new();
                        for &member in &comp {
                            yield_unit().await;
                            if let Some(land) = lands.get(member)
                                && (land.key.0 != footprint || !comp_pads.contains(&land.key.1))
                            {
                                connected_pads.insert(PadRef { footprint: land.key.0.clone(), pad: land.key.1.clone() });
                            }
                            if arm_locks.contains(&member) && !blockers.contains(&member) {
                                remaining.insert(member);
                            }
                        }
                        let mut blocks = async |locks: &BTreeSet<usize>| {
                            let keep = |item| retained(item) || locks.contains(&item);
                            if !reserve_paths(&contacts, &island, keep, &no_removals, &mut parent, &mut protected).await {
                                return false;
                            }
                            let mut trial = exclusive_arms(&contacts, &lands, tracks, vias, &island, &protected, selected).await;
                            prune_surviving_vias(&contacts, &island, &protected, via_start, selected, &mut trial).await;
                            detached_pads(&contacts, &detached, pads, selected, &trial).await.len() < detached.len()
                        };
                        if !remaining.is_empty() && blocks(&remaining).await {
                            // Grow a set known to allow full detachment. Each rejected addition
                            // has a concrete witness: the same set detached without it. Then
                            // start with the rejected locks to expose the opposite endpoints of
                            // joint blockers (including redundant stars). At most three linear
                            // passes; an entire harmless chain costs only the group probe.
                            let mut free = BTreeSet::new();
                            let mut rejected = BTreeSet::new();
                            for &item in &remaining {
                                yield_unit().await;
                                free.insert(item);
                                if blocks(&free).await {
                                    free.remove(&item);
                                    rejected.insert(item);
                                    blockers.insert(item);
                                }
                            }
                            let mut alternate = BTreeSet::new();
                            let mut residual = BTreeSet::new();
                            for &item in rejected.iter().chain(&free) {
                                yield_unit().await;
                                alternate.insert(item);
                                if blocks(&alternate).await {
                                    alternate.remove(&item);
                                    blockers.insert(item);
                                } else if free.contains(&item) {
                                    residual.insert(item);
                                }
                            }
                            // Removing an anchor can change the reserved path. Don't assume
                            // that a subset of a detachable set must also detach.
                            if !residual.is_empty() && residual.len() < free.len() && blocks(&residual).await {
                                let mut verified = BTreeSet::new();
                                for item in residual {
                                    yield_unit().await;
                                    verified.insert(item);
                                    if blocks(&verified).await {
                                        verified.remove(&item);
                                        blockers.insert(item);
                                    }
                                }
                            }
                        }
                        for member in blockers {
                            yield_unit().await;
                            if let Some(track) = track(member) {
                                locked_tracks.insert(track.id);
                            } else if let Some(via) = via(member) {
                                locked_vias.insert(via.id);
                            }
                        }
                        // The real versus unlocked cut proves blockage independently of
                        // whether a particular lock could be isolated as a witness.
                        lock_blocked.push(LockBlocked {
                            net,
                            name: net_name(net),
                            pads: collect_set(comp_pads).await,
                            locked_tracks: collect_set(locked_tracks).await,
                            locked_vias: collect_set(locked_vias).await,
                            connected_pads: collect_set(connected_pads).await,
                        });
                    }
                }
            }
        }
    }
    let removed_by_net = finalize_groups(removed_report).await;
    let kept_by_net = finalize_groups(kept_report).await;
    lock_blocked.sort();
    let context = (!removed_by_net.is_empty()).then_some(PartContext { lands, contacts, accepted, membership });
    Ok(Planned { removed_by_net, kept_by_net, lock_blocked, context })
}

/// A pad is detached only when none of its projected lands still touches routed copper.
async fn detached_pads(contacts: &Contacts, nodes: &[usize], pads: usize, selected: impl Fn(usize) -> bool, cut: &BTreeSet<usize>) -> Vec<usize> {
    let mut detached = Vec::new();
    'pads: for &node in nodes {
        yield_unit().await;
        if !selected(node) {
            continue;
        }
        for land in contacts.pad_nodes(node) {
            yield_unit().await;
            for neighbor in contacts.contacts(land, false).await {
                yield_unit().await;
                if neighbor >= pads && !cut.contains(&neighbor) {
                    continue 'pads;
                }
            }
        }
        detached.push(node);
    }
    detached
}

fn push_copper<'a>(
    report: &mut BTreeMap<usize, NetCopper>,
    net: usize,
    node: usize,
    net_name: &impl Fn(usize) -> Option<String>,
    track: impl Fn(usize) -> Option<&'a Track>,
    via: impl Fn(usize) -> Option<&'a Via>,
) {
    let group = report.entry(net).or_insert_with(|| NetCopper { net, name: net_name(net), ..NetCopper::default() });
    if let Some(track) = track(node) {
        group.tracks.push(track.id);
    } else if let Some(via) = via(node) {
        group.vias.push(via.id);
    }
}

async fn collect_set<T>(set: BTreeSet<T>) -> Vec<T> {
    let mut items = Vec::with_capacity(set.len());
    for item in set {
        yield_unit().await;
        items.push(item);
    }
    items
}

async fn finalize_groups(report: BTreeMap<usize, NetCopper>) -> Vec<NetCopper> {
    let mut groups = Vec::with_capacity(report.len());
    for mut group in report.into_values() {
        yield_unit().await;
        group.tracks.sort_unstable();
        group.vias.sort_unstable();
        groups.push(group);
    }
    groups
}

/// Automatic vias on an arm can still be attached to copper that stays, even
/// indirectly through another via. Only delete vias that lose those contacts.
async fn prune_surviving_vias(
    contacts: &Contacts,
    island: &[usize],
    protected: &[bool],
    via_start: usize,
    selected: impl Fn(usize) -> bool,
    cut: &mut BTreeSet<usize>,
) {
    let mut survivors = Vec::new();
    for &node in island {
        yield_unit().await;
        if !cut.contains(&node) && (protected.get(node) == Some(&true) || !selected(node)) {
            survivors.push(node);
        }
    }
    contacts.walk_from(survivors, |_, via| via >= via_start && cut.remove(&via)).await;
}

/// Strict pad overlap on a shared layer makes membership ambiguous, so the island is left alone.
async fn overlaps_pad(contacts: &Contacts, island: &[usize], pads: usize) -> bool {
    for &node in island {
        yield_unit().await;
        if node < pads && !contacts.contacts(node, true).await.is_empty() {
            return true;
        }
    }
    false
}

/// Keep the union of stable shortest paths from the first retained contact to all
/// others, as the pad-to-pad operation does. Returns false if a retained contact has
/// no path to the root, so the caller leaves that island untouched. Scratch arrays
/// use board-wide node IDs; reset just this island before each lock comparison.
async fn reserve_paths(
    contacts: &Contacts,
    island: &[usize],
    anchor: impl Fn(usize) -> bool,
    no_removals: &[bool],
    parent: &mut [Option<usize>],
    protected: &mut [bool],
) -> bool {
    #[cfg(test)]
    RESERVE_CALLS.with(|calls| calls.set(calls.get() + 1));
    let mut anchors = Vec::new();
    for &node in island {
        yield_unit().await;
        if let Some(slot) = protected.get_mut(node) {
            *slot = false;
        }
        if let Some(slot) = parent.get_mut(node) {
            *slot = None;
        }
        if anchor(node) {
            anchors.push(node);
        }
    }
    let Some(&root) = anchors.first() else { return true };
    let Some(mark) = protected.get_mut(root) else { return false };
    *mark = true;
    if anchors.len() < 2 {
        return true;
    }
    contacts.walk(root, no_removals, parent).await;
    for mut node in anchors.into_iter().skip(1) {
        loop {
            yield_unit().await;
            #[cfg(test)]
            RESERVE_CHECKS.with(|checks| checks.set(checks.get() + 1));
            match protected.get(node) {
                Some(true) => break,
                Some(false) => {}
                None => return false,
            }
            let Some(&Some(predecessor)) = parent.get(node) else { return false };
            if let Some(mark) = protected.get_mut(node) {
                *mark = true;
            }
            node = predecessor;
        }
    }
    true
}

/// Remove only selected-pad branches with at most one attachment to the reserved network.
/// Preserve a component that may bypass retained copper, including any spur. Count
/// physical junctions, not graph vertices: multiple copper items can meet at one site.
async fn exclusive_arms(
    contacts: &Contacts,
    lands: &[Land],
    tracks: &[Track],
    vias: &[Via],
    island: &[usize],
    protected: &[bool],
    selected: impl Fn(usize) -> bool,
) -> BTreeSet<usize> {
    let pads = lands.len();
    let track = |node: usize| node.checked_sub(pads).and_then(|index| tracks.get(index));
    let mut candidates = BTreeSet::new();
    for &node in island {
        yield_unit().await;
        if protected.get(node) == Some(&false) {
            candidates.insert(node);
        }
    }
    let mut cut = BTreeSet::new();
    while let Some(root) = candidates.pop_first() {
        yield_unit().await;
        let mut boundary = BTreeMap::<_, Vec<_>>::new();
        let branch = contacts
            .walk_from(vec![root], |node, neighbor| {
                if protected.get(neighbor) == Some(&true) {
                    boundary.entry(neighbor).or_default().push(node);
                }
                candidates.remove(&neighbor)
            })
            .await;
        let edges: usize = boundary.values().map(Vec::len).sum();
        let needs_junction = edges > 1 && (boundary.len() > 1 || boundary.first_key_value().is_some_and(|(&node, _)| track(node).is_some()));
        if needs_junction && !one_junction(contacts, lands, tracks, vias, &boundary).await {
            continue;
        }
        let mut touches_selected = false;
        for &node in &branch {
            yield_unit().await;
            if selected(node) {
                touches_selected = true;
                break;
            }
        }
        if !touches_selected {
            for &node in boundary.keys() {
                yield_unit().await;
                if selected(node) {
                    touches_selected = true;
                    break;
                }
            }
        }
        if touches_selected {
            for node in branch {
                yield_unit().await;
                if node >= pads {
                    cut.insert(node);
                }
            }
        }
    }
    cut
}

/// Certify every boundary edge at one junction on the retained copper. Adjacency alone is
/// insufficient: adjacent retained items can still be contacted at different sites,
/// and coincident items on disjoint layers are separate electrical contacts unless
/// retained copper at that site (such as a plated pad or spanning via) joins them.
async fn one_junction(contacts: &Contacts, lands: &[Land], tracks: &[Track], vias: &[Via], boundary: &BTreeMap<usize, Vec<usize>>) -> bool {
    let track = |node: usize| node.checked_sub(lands.len()).and_then(|index| tracks.get(index));
    let via = |node: usize| node.checked_sub(lands.len() + tracks.len()).and_then(|index| vias.get(index));
    let mut site = None;
    let mut pad_hits = Vec::new();
    let mut boundary_layers = BTreeSet::<Option<Vec<Uuid>>>::new();
    for (&node, hits) in boundary {
        yield_unit().await;
        let trunk = track(node);
        let pad = lands.get(node);
        let junction = via(node);
        let center = pad.map(|land| land.center).or_else(|| junction.map(|via| via.at));
        let here = if let Some(pad) = pad {
            Some(pad_junction_layers(contacts, lands, node, pad.center).await)
        } else if let Some(track) = trunk {
            Some(vec![track.layer])
        } else if let Some(via) = junction {
            via.span_layers().map(|mut span| {
                span.sort_unstable();
                span
            })
        } else {
            return false;
        };
        boundary_layers.insert(here);
        // A cap contact needs a common land. Find it once per retained track,
        // independently of the order in which the branch reached its edges.
        let mut landing = None;
        if trunk.is_some() {
            for &hit in hits {
                yield_unit().await;
                if hit < lands.len() {
                    if landing.is_some() {
                        landing = None;
                        break;
                    }
                    landing = Some(&contacts.contours[hit]);
                }
            }
        }
        for &hit in hits {
            yield_unit().await;
            let at = if let Some(arm) = track(hit) {
                if let Some(trunk) = trunk {
                    junction_site(trunk, arm).or_else(|| cap_junction(trunk, arm, landing?))
                } else {
                    center.filter(|p| *p == arm.start || *p == arm.end)
                }
            } else if let Some(arm) = via(hit) {
                (center == Some(arm.at) || trunk.is_some_and(|t| on_centerline(t, arm.at))).then_some(arm.at)
            } else if let Some(arm) = lands.get(hit) {
                if let Some(trunk) = trunk {
                    // The outgoing track may establish a shared endpoint inside this
                    // land, even if the retained track stops short of its center.
                    pad_hits.push((hit, arm, trunk));
                    continue;
                }
                // The contact graph already checked that the retained via spans this land.
                center.filter(|&p| p == arm.center || (junction.is_some() && contacts.contours[hit].covers_point(p)))
            } else {
                None
            };
            let Some(at) = at else { return false };
            if site.is_some_and(|site| site != at) {
                return false;
            }
            site = Some(at);
            if lands.get(hit).is_some() {
                boundary_layers.insert(Some(pad_junction_layers(contacts, lands, hit, at).await));
            }
        }
    }
    // Resolve pad hits after the other contacts so traversal order cannot choose
    // the junction. The contacted land itself stays even if the arm is removed.
    let established = site;
    for (hit, land, trunk) in pad_hits {
        yield_unit().await;
        if let Some(at) = established
            && at != land.center
            && (at == trunk.start || at == trunk.end)
            && land.layers.contains(&trunk.layer)
            && contacts.contours[hit].covers_point(at)
        {
            boundary_layers.insert(Some(pad_junction_layers(contacts, lands, hit, at).await));
            continue;
        }
        if !on_centerline(trunk, land.center) || site.is_some_and(|at| at != land.center) {
            return false;
        }
        site = Some(land.center);
        boundary_layers.insert(Some(pad_junction_layers(contacts, lands, hit, land.center).await));
    }
    if site.is_none() || boundary_layers.is_empty() {
        return false;
    }
    // Coincident items on separate layers need retained copper at the exact site to
    // form one connected component across their resolved layers and via spans.
    let items: Vec<_> = boundary_layers.into_iter().collect();
    let mut visited = vec![false; items.len()];
    visited[0] = true;
    let mut queue = vec![0usize];
    let mut head = 0;
    while let Some(&current) = queue.get(head) {
        head += 1;
        for next in 0..items.len() {
            yield_unit().await;
            if !visited[next] && shares_junction_layer(items[current].as_deref(), items[next].as_deref()) {
                visited[next] = true;
                queue.push(next);
            }
        }
    }
    visited.into_iter().all(|seen| seen)
}

async fn pad_junction_layers(contacts: &Contacts, lands: &[Land], node: usize, site: Point) -> Vec<Uuid> {
    // An off-center contact proves the layers of this projection only. A single
    // plated land can join both faces; don't borrow layers from an offset sibling.
    if let Some(land) = lands.get(node)
        && land.center != site
    {
        let mut layers = land.layers.clone();
        layers.sort_unstable();
        return layers;
    }
    let mut pad_layers = Vec::new();
    for other in contacts.pad_nodes(node) {
        yield_unit().await;
        if let Some(land) = lands.get(other)
            && (land.center == site || land.round_drill.is_some_and(|(drill, _)| drill == site))
        {
            for &layer in &land.layers {
                if !pad_layers.contains(&layer) {
                    pad_layers.push(layer);
                }
            }
        }
    }
    pad_layers.sort_unstable();
    pad_layers
}

fn shares_junction_layer(a: Option<&[Uuid]>, b: Option<&[Uuid]>) -> bool {
    match (a, b) {
        (None, None) => true,
        (None, Some(layers)) | (Some(layers), None) => !layers.is_empty(),
        (Some(a), Some(b)) => a.iter().any(|layer| b.contains(layer)),
    }
}

fn cross(a: Point, b: Point, c: Point, d: Point) -> i128 {
    i128::from(b.x_nm - a.x_nm) * i128::from(d.y_nm - c.y_nm) - i128::from(b.y_nm - a.y_nm) * i128::from(d.x_nm - c.x_nm)
}

fn on_centerline(track: &Track, p: Point) -> bool {
    cross(track.start, track.end, track.start, p) == 0
        && (track.start.x_nm.min(track.end.x_nm)..=track.start.x_nm.max(track.end.x_nm)).contains(&p.x_nm)
        && (track.start.y_nm.min(track.end.y_nm)..=track.start.y_nm.max(track.end.y_nm)).contains(&p.y_nm)
}

/// Certify a single transverse endpoint junction on the retained centerline. Parallel
/// overlaps, contour-only contacts, and crossings without an endpoint are ambiguous.
fn branch_site(trunk: &Track, arm: &Track) -> Option<Point> {
    if cross(trunk.start, trunk.end, arm.start, arm.end) == 0 {
        return None;
    }
    [arm.start, arm.end].into_iter().find(|&p| on_centerline(trunk, p))
}

/// For touching collinear capsules with disjoint centerlines the overlap lies
/// in the union of the facing end disks. Require both disks inside one land,
/// then use the retained endpoint for comparison with the other boundary hits.
fn cap_junction(trunk: &Track, arm: &Track, land: &PadContour) -> Option<Point> {
    if cross(trunk.start, trunk.end, trunk.start, arm.start) != 0 || cross(trunk.start, trunk.end, trunk.start, arm.end) != 0 {
        return None;
    }
    let ordered = |track: &Track| {
        let mut ends = [track.start, track.end];
        ends.sort_unstable_by_key(|p| (p.x_nm, p.y_nm));
        ends
    };
    let [a, b] = ordered(trunk);
    let [c, d] = ordered(arm);
    let (at, other) = if (b.x_nm, b.y_nm) < (c.x_nm, c.y_nm) {
        (b, c)
    } else if (d.x_nm, d.y_nm) < (a.x_nm, a.y_nm) {
        (a, d)
    } else {
        return None;
    };
    (land.boundary_margin_nm(at) >= trunk.width_nm as f64 / 2. && land.boundary_margin_nm(other) >= arm.width_nm as f64 / 2.).then_some(at)
}

/// Also admit a straight daisy-chain end, but never count a collinear overlap as one site.
fn junction_site(trunk: &Track, arm: &Track) -> Option<Point> {
    branch_site(trunk, arm).or_else(|| {
        [(arm.start, arm.end), (arm.end, arm.start)].into_iter().find_map(|(site, arm_end)| {
            let trunk_end = if site == trunk.start {
                trunk.end
            } else if site == trunk.end {
                trunk.start
            } else {
                return None;
            };
            (!on_centerline(trunk, arm_end) && !on_centerline(arm, trunk_end)).then_some(site)
        })
    })
}

#[cfg(test)]
mod tests;
