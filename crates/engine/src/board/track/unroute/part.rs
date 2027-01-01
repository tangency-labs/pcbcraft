//! Remove part-side arms while reserving routed paths between retained contacts.
use super::*;
use std::collections::BTreeMap;

#[cfg(test)]
std::thread_local! {
    static RESERVE_CHECKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static RESERVE_CALLS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    static REPORT_BUDGET: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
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
/// The exception is the snapshot's electrical connectivity. A board with an assigned via or
/// without an accepted baseline reads it, and if the cache is cold the whole-project build
/// runs inside one step. It is built at most once per snapshot; later reads reuse the cache.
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
    // Budget the longer `false` spelling for both modes so a preview cannot fit by one
    // byte when apply would fail. Leave 1 MiB for the revision and live reply envelope.
    let mut report = json!({
        "dry_run": false,
        "footprint": footprint,
        "removed_by_net": removed_by_net,
        "kept_by_net": kept_by_net,
        "lock_blocked": lock_blocked,
    });
    let budget = MERGE_REPORT_MAX_BYTES;
    #[cfg(test)]
    let budget = REPORT_BUDGET.get().unwrap_or(budget);
    if !merge::report_fits(&report, budget) {
        return Err(CommandError::CapExceeded(format!("the part unroute report would exceed {budget} bytes")));
    }
    report["dry_run"] = Value::Bool(dry_run);
    Ok((candidate.filter(|_| !dry_run), report))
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
        let (mut cut, landings) = exclusive_arms(&contacts, &lands, tracks, vias, &island, &protected, selected).await;
        prune_surviving_vias(&contacts, &island, &protected, &landings, via_start, selected, &mut cut).await;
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
                    let (mut unlocked_cut, unlocked_landings) = exclusive_arms(&contacts, &lands, tracks, vias, &island, &protected, selected).await;
                    // Any locked track or via that is unprotected in the unlocked plan (including a
                    // surviving pad via or a foreign stub separated by `retained_contacts`) can still
                    // change the real plan's junction test and prevent detachment; `blocks` probes
                    // discard the harmless ones.
                    let mut arm_locks = BTreeSet::new();
                    for &node in &island {
                        yield_unit().await;
                        if is_locked(node) && protected.get(node) == Some(&false) {
                            arm_locks.insert(node);
                        }
                    }
                    prune_surviving_vias(&contacts, &island, &protected, &unlocked_landings, via_start, selected, &mut unlocked_cut).await;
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
                            let (mut trial, trial_landings) = exclusive_arms(&contacts, &lands, tracks, vias, &island, &protected, selected).await;
                            prune_surviving_vias(&contacts, &island, &protected, &trial_landings, via_start, selected, &mut trial).await;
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
                        // If no unprotected lock in `comp` accounted for the blockage (for instance
                        // when a lock elsewhere in the island shifted the reserved-path root), fall
                        // back across all locked items in the island so `lock_blocked` never omits
                        // the blocking lock.
                        if blockers.is_empty() {
                            let mut fallback = BTreeSet::new();
                            for &node in &island {
                                yield_unit().await;
                                if is_locked(node) {
                                    fallback.insert(node);
                                }
                            }
                            if !fallback.is_empty() && blocks(&fallback).await {
                                let mut free = BTreeSet::new();
                                for item in fallback {
                                    yield_unit().await;
                                    free.insert(item);
                                    if blocks(&free).await {
                                        free.remove(&item);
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

/// Add one track or via to its net's report group, naming the net when the group is created.
/// Any other node adds no ID.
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

/// Move an ordered set into a vector, yielding before each item.
async fn collect_set<T>(set: BTreeSet<T>) -> Vec<T> {
    let mut items = Vec::with_capacity(set.len());
    for item in set {
        yield_unit().await;
        items.push(item);
    }
    items
}

/// Return the groups in net order with sorted IDs, yielding before each group.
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

/// Automatic vias on an arm can still be attached to copper that stays, including
/// surviving selected-pad landings or another retained via. Only delete vias that
/// lose those contacts.
async fn prune_surviving_vias(
    contacts: &Contacts,
    island: &[usize],
    protected: &[bool],
    landings: &BTreeSet<usize>,
    via_start: usize,
    selected: impl Fn(usize) -> bool,
    cut: &mut BTreeSet<usize>,
) {
    let mut survivors = Vec::new();
    for &node in island {
        yield_unit().await;
        if !cut.contains(&node) && (protected.get(node) == Some(&true) || landings.contains(&node) || !selected(node)) {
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

/// Retained copper that an unprotected item touches. Two items sharing one contact meet only
/// at that retained pad, via or track site, so they belong to separate branches.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RetainedContact {
    PadGroup(usize),
    Via(usize),
    TrackSite(usize, Point),
}

/// Remove only selected-pad branches with at most one attachment to the reserved network.
/// Preserve a component that may bypass retained copper, including any spur. Count
/// physical junctions, not graph vertices: multiple copper items can meet at one site.
/// `protected` must hold the paths `reserve_paths` marked for this island, whose pads must not
/// overlap. Returns `(cut, landings)`: unprotected tracks and vias to remove together with the
/// selected-pad projections touching surviving copper; the caller still has to restore
/// automatic vias that touch surviving copper or landings with `prune_surviving_vias`.
async fn exclusive_arms(
    contacts: &Contacts,
    lands: &[Land],
    tracks: &[Track],
    vias: &[Via],
    island: &[usize],
    protected: &[bool],
    selected: impl Fn(usize) -> bool,
) -> (BTreeSet<usize>, BTreeSet<usize>) {
    let pads = lands.len();
    let via_start = pads + tracks.len();
    let track = |node: usize| node.checked_sub(pads).and_then(|index| tracks.get(index));
    let mut junction_vias = vec![false; protected.len()];
    let mut retained_seeds = Vec::new();
    for &node in island {
        yield_unit().await;
        if protected.get(node) == Some(&true) {
            retained_seeds.push(node);
        }
    }
    contacts
        .walk_from(retained_seeds, |_, neighbor| {
            if neighbor >= via_start && protected.get(neighbor) == Some(&false) && junction_vias.get(neighbor) == Some(&false) {
                junction_vias[neighbor] = true;
                true
            } else {
                false
            }
        })
        .await;
    // A selected pad touching the reserved network survives as a junction. Split
    // branches there, not through the pad: its incoming locks need not meet the
    // outgoing arm at one point. Keep all projections of that physical pad on
    // the same side of the cut, without promoting unrelated pads to anchors.
    let mut landings = BTreeSet::new();
    for &node in island {
        yield_unit().await;
        if !selected(node) || landings.contains(&node) {
            continue;
        }
        let mut attached = protected.get(node) == Some(&true);
        if !attached {
            for neighbor in contacts.contacts(node, false).await {
                yield_unit().await;
                if protected.get(neighbor) == Some(&true) || junction_vias.get(neighbor) == Some(&true) {
                    attached = true;
                    break;
                }
            }
        }
        if attached {
            for projection in contacts.pad_nodes(node) {
                yield_unit().await;
                landings.insert(projection);
            }
        }
    }
    let mut retained_contacts = BTreeMap::<usize, Vec<RetainedContact>>::new();
    for &node in island {
        yield_unit().await;
        let is_protected = protected.get(node) == Some(&true);
        let is_junction_via = junction_vias.get(node) == Some(&true);
        if !is_protected && !is_junction_via {
            continue;
        }
        let pad_key = (node < pads).then(|| contacts.pad_nodes(node).min().unwrap_or(node));
        for neighbor in contacts.contacts(node, false).await {
            yield_unit().await;
            if neighbor < pads || protected.get(neighbor) != Some(&false) || junction_vias.get(neighbor) == Some(&true) {
                continue;
            }
            let contact = if let Some(group) = pad_key {
                Some(RetainedContact::PadGroup(group))
            } else if node >= via_start {
                Some(RetainedContact::Via(node))
            } else {
                protected_site(lands, tracks, vias, node, neighbor).map(|site| RetainedContact::TrackSite(node, site))
            };
            if let Some(contact) = contact {
                retained_contacts.entry(neighbor).or_default().push(contact);
            }
        }
    }
    let shares_retained_contact = |a: usize, b: usize| {
        let (Some(sa), Some(sb)) = (retained_contacts.get(&a), retained_contacts.get(&b)) else {
            return false;
        };
        sa.iter().any(|contact| sb.contains(contact))
    };
    let reserved = |node: usize| protected.get(node) == Some(&true) || landings.contains(&node) || junction_vias.get(node) == Some(&true);
    let mut candidates = BTreeSet::new();
    for &node in island {
        yield_unit().await;
        if !reserved(node) {
            candidates.insert(node);
        }
    }
    let mut cut = BTreeSet::new();
    while let Some(root) = candidates.pop_first() {
        yield_unit().await;
        let mut boundary = BTreeMap::<_, Vec<_>>::new();
        let branch = contacts
            .walk_from(vec![root], |node, neighbor| {
                if reserved(neighbor) {
                    boundary.entry(neighbor).or_default().push(node);
                    return false;
                }
                if shares_retained_contact(node, neighbor) {
                    return false;
                }
                candidates.remove(&neighbor)
            })
            .await;
        let mut redundant_vias = Vec::new();
        for &node in boundary.keys() {
            yield_unit().await;
            if junction_vias.get(node) != Some(&true) {
                continue;
            }
            let mut pad_only = false;
            let mut all_covered = true;
            for neighbor in contacts.contacts(node, false).await {
                yield_unit().await;
                if protected.get(neighbor) == Some(&true) {
                    if neighbor < pads && boundary.contains_key(&neighbor) {
                        pad_only = true;
                    } else {
                        all_covered = false;
                        break;
                    }
                }
            }
            if pad_only && all_covered {
                redundant_vias.push(node);
            }
        }
        for node in redundant_vias {
            boundary.remove(&node);
        }
        let edges: usize = boundary.values().map(Vec::len).sum();
        let needs_junction = edges > 1 && (boundary.len() > 1 || boundary.first_key_value().is_some_and(|(&node, _)| track(node).is_some()));
        if needs_junction
            && !one_junction(contacts, lands, tracks, vias, &boundary, &landings).await
            && !one_pad_junction(contacts, lands, tracks, vias, &boundary, &landings).await
        {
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
    // When an arm's last bend lies inside a retained pad, `shares_retained_contact` stops the
    // walk before the short pad-interior jog. Absorb such a jog into `cut` when it lies wholly
    // inside that pad, shares a non-center vertex with a cut track, and touches no other pad,
    // via, or kept unprotected copper.
    if !cut.is_empty() {
        let mut extra = Vec::new();
        for &node in island {
            yield_unit().await;
            if node < pads || node >= via_start || protected.get(node) != Some(&false) || cut.contains(&node) {
                continue;
            }
            let Some(jog) = track(node) else { continue };
            let mut pad_anchor = None;
            let mut pad_land = None;
            let mut touches_other_copper = false;
            let mut shared_vertices = Vec::new();
            let mut protected_tracks = Vec::new();
            for neighbor in contacts.contacts(node, false).await {
                yield_unit().await;
                if neighbor < pads {
                    if protected.get(neighbor) != Some(&true) {
                        touches_other_copper = true;
                        break;
                    }
                    let group = contacts.pad_nodes(neighbor).min().unwrap_or(neighbor);
                    if pad_anchor.is_some_and(|existing| existing != group) {
                        touches_other_copper = true;
                        break;
                    }
                    pad_anchor = Some(group);
                    if contacts.contours[neighbor].covers_point(jog.start) && contacts.contours[neighbor].covers_point(jog.end) {
                        pad_land = Some(neighbor);
                    }
                } else if cut.contains(&neighbor) {
                    if let Some(arm) = track(neighbor) {
                        for vertex in [jog.start, jog.end] {
                            if (vertex == arm.start || vertex == arm.end) && !shared_vertices.contains(&vertex) {
                                shared_vertices.push(vertex);
                            }
                        }
                    }
                } else if protected.get(neighbor) == Some(&true) && neighbor < via_start {
                    protected_tracks.push(neighbor);
                } else {
                    touches_other_copper = true;
                    break;
                }
            }
            let Some(land) = pad_land else { continue };
            if touches_other_copper || shared_vertices.is_empty() {
                continue;
            }
            let mut kept_endpoints = Vec::new();
            for kept_track in protected_tracks {
                yield_unit().await;
                if !routed_contact(&contacts.layers, &contacts.bounds, &contacts.contours, kept_track, land) {
                    touches_other_copper = true;
                    break;
                }
                if let Some(t) = track(kept_track) {
                    kept_endpoints.push(t.start);
                    kept_endpoints.push(t.end);
                }
            }
            if !touches_other_copper && shared_vertices.into_iter().any(|vertex| vertex != lands[land].center && !kept_endpoints.contains(&vertex)) {
                extra.push(node);
            }
        }
        for node in extra {
            yield_unit().await;
            cut.insert(node);
        }
    }
    (cut, landings)
}

/// Accept a boundary anchored at one retained physical pad when every other boundary track
/// or via also touches that pad and every arm contact with it lies within the pad's copper.
/// Distinct pads, selected pad landings, tracks not touching the pad, and contacts outside
/// the pad (such as parallel overlaps or two-site detours) remain refused.
async fn one_pad_junction(
    contacts: &Contacts,
    lands: &[Land],
    tracks: &[Track],
    vias: &[Via],
    boundary: &BTreeMap<usize, Vec<usize>>,
    landings: &BTreeSet<usize>,
) -> bool {
    let pads = lands.len();
    let mut pad_anchor = None;
    for (&node, hits) in boundary {
        yield_unit().await;
        if node < pads {
            if landings.contains(&node) || hits.iter().any(|&hit| hit < pads) {
                return false;
            }
            let group = contacts.pad_nodes(node).min().unwrap_or(node);
            if pad_anchor.is_some_and(|existing| existing != group) {
                return false;
            }
            pad_anchor = Some(group);
        }
    }
    let Some(pad_anchor) = pad_anchor else {
        return false;
    };
    let mut pad_lands = Vec::new();
    for land in contacts.pad_nodes(pad_anchor) {
        yield_unit().await;
        pad_lands.push(land);
    }
    for (&node, hits) in boundary {
        yield_unit().await;
        if node < pads {
            continue;
        }
        let mut touching_lands = Vec::new();
        for &land in &pad_lands {
            yield_unit().await;
            if routed_contact(&contacts.layers, &contacts.bounds, &contacts.contours, node, land) {
                touching_lands.push(land);
            }
        }
        if touching_lands.is_empty() {
            return false;
        }
        for &hit in hits {
            yield_unit().await;
            if hit < pads {
                return false;
            }
            let mut covered = false;
            for &land in &touching_lands {
                yield_unit().await;
                if shares_layer(contacts.layers[hit].as_ref(), contacts.layers[land].as_ref())
                    && hit_within_pad(&contacts.contours[land], lands, tracks, vias, node, hit)
                {
                    covered = true;
                    break;
                }
            }
            if !covered {
                return false;
            }
        }
    }
    true
}

/// Return a track's or via's centerline and copper radius in nanometers, with a via as a
/// zero-length segment. Pads and out-of-range nodes return `None`.
fn copper_capsule(lands: &[Land], tracks: &[Track], vias: &[Via], node: usize) -> Option<([Point; 2], f64)> {
    let pads = lands.len();
    if let Some(track) = node.checked_sub(pads).and_then(|index| tracks.get(index)) {
        Some(([track.start, track.end], track.width_nm as f64 / 2.0))
    } else {
        node.checked_sub(pads + tracks.len()).and_then(|index| vias.get(index)).map(|via| ([via.at, via.at], via.diameter_nm as f64 / 2.0))
    }
}

/// Return the point on segment `ab` nearest to `p`, or `a` for a zero-length segment.
fn closest_point_on_segment(p: (f64, f64), [a, b]: [Point; 2]) -> (f64, f64) {
    let (ax, ay) = (a.x_nm as f64, a.y_nm as f64);
    let (dx, dy) = ((b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 { (((p.0 - ax) * dx + (p.1 - ay) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
    (ax + t * dx, ay + t * dy)
}

/// Pick a point in the copper shared by a disc of radius `r_p` at `p` and a capsule of radius
/// `r_q` around `seg_q`: the middle of their overlap on the line from `p` to the nearest
/// centerline point, or `p` itself when it lies on that centerline. Assumes the two touch, and
/// rounds to whole nanometers.
fn contact_witness_point(p: (f64, f64), r_p: f64, seg_q: [Point; 2], r_q: f64) -> Point {
    let q = closest_point_on_segment(p, seg_q);
    let (dx, dy) = (q.0 - p.0, q.1 - p.1);
    let dist = dx.hypot(dy);
    let (x, y) = if dist <= 1e-9 {
        p
    } else {
        let low = (dist - r_q).max(0.0);
        let high = r_p.min(dist);
        let frac = 0.5 * (low + high) / dist;
        (p.0 + dx * frac, p.1 + dy * frac)
    };
    Point { x_nm: x.round() as i64, y_nm: y.round() as i64 }
}

/// Check that capsule A's contact with capsule B stays inside the pad. Samples a witness point
/// where A's centerline enters and leaves B's reach, and halfway between; a zero-length A has
/// one sample. Assumes the capsules touch on a shared layer. True certifies only the sampled
/// points, not every point of the overlap on a concave pad.
fn interval_within_pad(pad_contour: &PadContour, seg_a: [Point; 2], r_a: f64, seg_b: [Point; 2], r_b: f64) -> bool {
    let (t0, t1) = if seg_a[0] == seg_a[1] {
        (0.0, 0.0)
    } else {
        crate::board::geometry::proximity_interval(seg_a, seg_b, r_a + r_b).unwrap_or_else(|| {
            let t = crate::board::geometry::closest_station(seg_a, seg_b);
            (t, t)
        })
    };
    let sample = |t: f64| {
        let p =
            (seg_a[0].x_nm as f64 + t * (seg_a[1].x_nm - seg_a[0].x_nm) as f64, seg_a[0].y_nm as f64 + t * (seg_a[1].y_nm - seg_a[0].y_nm) as f64);
        contact_witness_point(p, r_a, seg_b, r_b)
    };
    pad_contour.covers_point(sample(t0)) && pad_contour.covers_point(sample(t1)) && (t0 == t1 || pad_contour.covers_point(sample(0.5 * (t0 + t1))))
}

/// Check a retained track or via against an arm track or via, sampling the contact along each
/// centerline in turn with `interval_within_pad`. Both items must already touch, and the caller
/// checks that they share a layer with the pad. Returns false when either node is a pad.
fn hit_within_pad(pad_contour: &PadContour, lands: &[Land], tracks: &[Track], vias: &[Via], protected_node: usize, hit_node: usize) -> bool {
    let Some((seg_p, r_p)) = copper_capsule(lands, tracks, vias, protected_node) else {
        return false;
    };
    let Some((seg_h, r_h)) = copper_capsule(lands, tracks, vias, hit_node) else {
        return false;
    };
    interval_within_pad(pad_contour, seg_h, r_h, seg_p, r_p) && interval_within_pad(pad_contour, seg_p, r_p, seg_h, r_h)
}

/// Certify every boundary edge at one junction on the retained copper. Adjacency alone is
/// insufficient: adjacent retained items can still be contacted at different sites,
/// and coincident items on disjoint layers are separate electrical contacts unless
/// retained copper at that site (such as a plated pad or spanning via) joins them.
async fn one_junction(
    contacts: &Contacts,
    lands: &[Land],
    tracks: &[Track],
    vias: &[Via],
    boundary: &BTreeMap<usize, Vec<usize>>,
    landings: &BTreeSet<usize>,
) -> bool {
    let track = |node: usize| node.checked_sub(lands.len()).and_then(|index| tracks.get(index));
    let via = |node: usize| node.checked_sub(lands.len() + tracks.len()).and_then(|index| vias.get(index));
    let mut site = None;
    // Pad IDs precede copper IDs in the ordered boundary. Only a land actually
    // contacted by this arm can certify its cap contact on the arm's layer.
    let mut arm_lands = BTreeMap::new();
    let mut selected_lands = Vec::new();
    let mut boundary_layers = BTreeSet::<Option<Vec<Uuid>>>::new();
    for (&node, hits) in boundary {
        yield_unit().await;
        let trunk = track(node);
        let pad = lands.get(node);
        let junction = via(node);
        if let Some(pad) = pad {
            if landings.contains(&node) {
                // A short segment can have both ends inside the pad. Let the
                // copper junction determine the site, not segment orientation.
                selected_lands.push(node);
                for &hit in hits {
                    yield_unit().await;
                    arm_lands.insert(hit, &contacts.contours[node]);
                }
                continue;
            }
            let at = pad.center;
            if site.is_some_and(|site| site != at) {
                return false;
            }
            for &hit in hits {
                yield_unit().await;
                if track(hit).is_none_or(|arm| arm.start != at && arm.end != at) && via(hit).is_none_or(|arm| arm.at != at) {
                    return false;
                }
            }
            site = Some(at);
            boundary_layers.insert(Some(pad_junction_layers(contacts, lands, node, at).await));
            continue;
        }
        let here = if let Some(track) = trunk {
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
        let center = junction.map(|via| via.at);
        for &hit in hits {
            yield_unit().await;
            let at = if let Some(arm) = track(hit) {
                let landing = arm_lands.get(&hit).copied();
                if let Some(trunk) = trunk {
                    junction_site(trunk, arm).or_else(|| landing_crossing(trunk, arm, landing?)).or_else(|| cap_junction(trunk, arm, landing?))
                } else {
                    center.filter(|&p| on_centerline(arm, p)).or_else(|| {
                        let land = landing?;
                        let via = center?;
                        let end = facing_end(arm, via)?;
                        (land.covers_point(via) && land.boundary_margin_nm(end) >= arm.width_nm as f64 / 2.).then_some(end)
                    })
                }
            } else if let Some(arm) = via(hit) {
                (center == Some(arm.at) || trunk.is_some_and(|t| on_centerline(t, arm.at))).then_some(arm.at)
            } else {
                None
            };
            let Some(at) = at else { return false };
            if site.is_some_and(|site| site != at) {
                return false;
            }
            site = Some(at);
        }
    }
    // With no copper boundary, only projections of one surviving physical
    // pad can form a single attachment. A second pad is a possible bypass.
    let mut landing_key = None;
    for node in selected_lands {
        yield_unit().await;
        let pad = &lands[node];
        if landing_key.is_some_and(|key| key != &pad.key) {
            return false;
        }
        landing_key = Some(&pad.key);
        let at = *site.get_or_insert(pad.center);
        if !contacts.contours[node].covers_point(at) {
            return false;
        }
        boundary_layers.insert(Some(pad_junction_layers(contacts, lands, node, at).await));
    }
    if boundary_layers.is_empty() {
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

/// Return the sorted copper layers that the physical pad behind `node` joins at `site`.
async fn pad_junction_layers(contacts: &Contacts, lands: &[Land], node: usize, site: Point) -> Vec<Uuid> {
    // Split projections can join off-center contacts through a surviving plated
    // hole. Don't borrow a layer just because an offset sibling has the same key.
    let pad = &lands[node];
    let mut pad_layers = Vec::new();
    for other in contacts.pad_nodes(node) {
        yield_unit().await;
        let land = &lands[other];
        let shared_hole =
            (pad.round_drill.is_some() && pad.round_drill == land.round_drill) || (pad.plated_slot.is_some() && pad.plated_slot == land.plated_slot);
        if node == other
            || (pad.center == site && (land.center == site || land.round_drill.is_some_and(|(drill, _)| drill == site)))
            || (shared_hole && contacts.contours[other].covers_point(site))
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

/// Return the one centerline or center point where an arm track or via meets a protected item.
/// Assumes the two are already in contact. A track arm must end on the center of a protected
/// pad or via, or meet a protected track at `junction_site`; a via arm must sit on that center
/// or on the track's centerline. `None` means the contact is off-center or ambiguous, or the
/// arm node is a pad. The caller checks layers.
fn protected_site(lands: &[Land], tracks: &[Track], vias: &[Via], protected_node: usize, arm_node: usize) -> Option<Point> {
    let pads = lands.len();
    let track = |node: usize| node.checked_sub(pads).and_then(|index| tracks.get(index));
    let via = |node: usize| node.checked_sub(pads + tracks.len()).and_then(|index| vias.get(index));
    let trunk = track(protected_node);
    let center = lands.get(protected_node).map(|land| land.center).or_else(|| via(protected_node).map(|via| via.at));
    if let Some(arm) = track(arm_node) {
        trunk.and_then(|trunk| junction_site(trunk, arm)).or_else(|| center.filter(|p| *p == arm.start || *p == arm.end))
    } else if let Some(arm) = via(arm_node) {
        (center == Some(arm.at) || trunk.is_some_and(|t| on_centerline(t, arm.at))).then_some(arm.at)
    } else {
        None
    }
}

/// Whether two boundary items share a copper layer. `None` is a through via, which has copper
/// on every layer.
fn shares_junction_layer(a: Option<&[Uuid]>, b: Option<&[Uuid]>) -> bool {
    match (a, b) {
        (None, None) => true,
        (None, Some(layers)) | (Some(layers), None) => !layers.is_empty(),
        (Some(a), Some(b)) => a.iter().any(|layer| b.contains(layer)),
    }
}

/// Exact cross product of `ab` and `cd`; zero means the segments are parallel or one is empty.
fn cross(a: Point, b: Point, c: Point, d: Point) -> i128 {
    i128::from(b.x_nm - a.x_nm) * i128::from(d.y_nm - c.y_nm) - i128::from(b.y_nm - a.y_nm) * i128::from(d.x_nm - c.x_nm)
}

/// Whether `p` lies exactly on the track's centerline, ends included.
fn on_centerline(track: &Track, p: Point) -> bool {
    cross(track.start, track.end, track.start, p) == 0
        && (track.start.x_nm.min(track.end.x_nm)..=track.start.x_nm.max(track.end.x_nm)).contains(&p.x_nm)
        && (track.start.y_nm.min(track.end.y_nm)..=track.start.y_nm.max(track.end.y_nm)).contains(&p.y_nm)
}

/// Certify a single transverse endpoint junction between the two centerlines.
/// Parallel overlaps, contour-only contacts, and crossings without an endpoint are ambiguous.
fn branch_site(trunk: &Track, arm: &Track) -> Option<Point> {
    if cross(trunk.start, trunk.end, arm.start, arm.end) == 0 {
        return None;
    }
    if let Some(p) = [arm.start, arm.end].into_iter().find(|&p| on_centerline(trunk, p)) {
        return Some(p);
    }
    [trunk.start, trunk.end].into_iter().find(|&p| on_centerline(arm, p))
}

/// Certify a single transverse crossing at an exact point inside a contacted surviving land.
fn landing_crossing(trunk: &Track, arm: &Track, land: &PadContour) -> Option<Point> {
    let denom = cross(trunk.start, trunk.end, arm.start, arm.end);
    if denom == 0 {
        return None;
    }
    let (sign, denom) = if denom > 0 { (1i128, denom) } else { (-1i128, denom.checked_neg()?) };
    let num_t = sign.checked_mul(cross(trunk.start, arm.start, arm.start, arm.end))?;
    let num_u = sign.checked_mul(cross(trunk.start, arm.start, trunk.start, trunk.end))?;
    if !(0..=denom).contains(&num_t) || !(0..=denom).contains(&num_u) {
        return None;
    }
    let prod_x = num_t.checked_mul(i128::from(trunk.end.x_nm - trunk.start.x_nm))?;
    let prod_y = num_t.checked_mul(i128::from(trunk.end.y_nm - trunk.start.y_nm))?;
    if prod_x % denom != 0 || prod_y % denom != 0 {
        return None;
    }
    let x_nm = trunk.start.x_nm.checked_add(i64::try_from(prod_x / denom).ok()?)?;
    let y_nm = trunk.start.y_nm.checked_add(i64::try_from(prod_y / denom).ok()?)?;
    let at = Point { x_nm, y_nm };
    land.covers_point(at).then_some(at)
}

/// Exact dot product of `ab` and `cd`; zero means the segments are perpendicular or one is empty.
fn dot(a: Point, b: Point, c: Point, d: Point) -> i128 {
    i128::from(b.x_nm - a.x_nm) * i128::from(d.x_nm - c.x_nm) + i128::from(b.y_nm - a.y_nm) * i128::from(d.y_nm - c.y_nm)
}

/// An endpoint is closest when the projection lies outside the open segment.
fn facing_end(track: &Track, point: Point) -> Option<Point> {
    [(track.start, track.end), (track.end, track.start)].into_iter().find_map(|(end, other)| (dot(end, point, end, other) <= 0).then_some(end))
}

/// The contact graph already proved that the capsules touch. Require mutually
/// facing, distinct closest ends, with both end disks inside the same land.
/// Compare the arm endpoint with the rest of the branch's boundary contacts.
fn cap_junction(trunk: &Track, arm: &Track, land: &PadContour) -> Option<Point> {
    for (at, far) in [(trunk.start, trunk.end), (trunk.end, trunk.start)] {
        if let Some(end) = facing_end(arm, at)
            && end != at
            && facing_end(trunk, end) == Some(at)
            // The two tracks must diverge, not run alongside one another.
            && dot(at, far, end, if end == arm.start { arm.end } else { arm.start }) <= 0
            && land.boundary_margin_nm(at) >= trunk.width_nm as f64 / 2.
            && land.boundary_margin_nm(end) >= arm.width_nm as f64 / 2.
        {
            return Some(end);
        }
    }
    None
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
