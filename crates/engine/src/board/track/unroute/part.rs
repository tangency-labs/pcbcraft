//! Remove part-side arms while reserving routed paths between retained contacts.
use super::*;
use std::collections::BTreeMap;

/// Unroute copper leading from the pads of one placed footprint on an explicit board.
pub const UNROUTE_PART: &str = "pcb.unroute_part";

#[derive(Default, serde::Serialize)]
struct NetRemoval {
    net: usize,
    name: Option<String>,
    tracks: Vec<Uuid>,
    vias: Vec<Uuid>,
}

#[derive(Default)]
struct PartRemoval {
    removed_by_net: Vec<NetRemoval>,
    kept: BTreeSet<Uuid>,
}

impl Session {
    /// Plan all affected pads against one revision, reporting in-scope locks separately.
    /// Preview validates the same candidate; only a nonempty deletion publishes a change.
    pub(crate) fn unroute_part(&mut self, params: &Value) -> Result<Value, CommandError> {
        let mut job = self.prepare_copper_edit(UNROUTE_PART, params)?;
        while !job.step(1024) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Part unroute preparation returned no result.".into()))?;
        self.commit_copper_edit_with_report(prepared)?
            .1
            .ok_or_else(|| CommandError::Unavailable("Part unroute preparation returned no report.".into()))
    }
}

/// Validate the same prospective deletion for preview and apply. Only apply returns a candidate.
/// Planning yields per footprint, pad, membership, contact, and traversal step, as pad-to-pad unroute does.
pub(super) async fn prepare(project: &Project, target: BoardTarget, params: &Value) -> Prepared {
    let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let footprint = params["footprint"].as_str().unwrap_or_default();
    if !view.placement(footprint).is_some_and(|placement| placement.reference_on(project).is_some()) {
        return Err(CommandError::NotFound("Unknown placed footprint on the addressed board.".into()));
    }
    let PartRemoval { removed_by_net, kept } = plan(view, footprint).await?;
    let dry_run = params["dry_run"].as_bool() == Some(true);
    let candidate = if removed_by_net.is_empty() {
        None
    } else {
        let tracks: Vec<_> = removed_by_net.iter().flat_map(|net| net.tracks.iter().copied()).collect();
        let vias: Vec<_> = removed_by_net.iter().flat_map(|net| net.vias.iter().copied()).collect();
        delete_candidate(project, &tracks, &vias).await?
    };
    let mut report = json!({"dry_run":dry_run,"footprint":footprint,"removed_by_net":removed_by_net});
    report["kept"] = kept_report(kept).await;
    if let Some(candidate) = &candidate
        && super::super::has_placed_net_ties(candidate)
    {
        let view = candidate.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let geometry = crate::board::clearance::BoardGeometry::try_with_arcs(view).map_err(CommandError::InvalidParams)?;
        super::super::validate_tie_contacts(project, target, &geometry, &BTreeSet::new(), &BTreeSet::new())?;
    }
    Ok((candidate.filter(|_| !dry_run), report))
}

/// Resolve by intrinsic membership, never by the display name, and only walk islands
/// reached from the part's assigned pads. An overlapping land or conflicting intent
/// makes an island ambiguous; leave that island alone without blocking other nets.
async fn plan(view: BoardView<'_>, footprint: &str) -> Result<PartRemoval, CommandError> {
    let lands = project_lands(view, Some("Unroute part does not yet support layer-specific plated pads.")).await?;
    let (tracks, vias) = (view.tracks(), view.vias());
    if tracks.is_empty() && vias.is_empty() {
        return Ok(PartRemoval::default());
    }
    let project = view.project();
    let accepted = if let Some(baseline) = &project.board.baseline {
        let mut index = BTreeMap::new();
        for (net_index, net) in baseline.nets.iter().enumerate() {
            plan_unit().await;
            for terminal in &net.terminals {
                plan_unit().await;
                index.insert((terminal.component, terminal.terminal.as_str()), net_index);
            }
        }
        Some(index)
    } else {
        None
    };
    let mut has_assigned_via = false;
    for via in vias {
        plan_unit().await;
        if via.net_assignment.is_some() {
            has_assigned_via = true;
            break;
        }
    }
    let intent = if has_assigned_via { project.board_intent_memberships_cooperative(accepted.as_ref()).await } else { Default::default() };
    let graph = accepted.is_none().then(|| project.borrowed_electrical_connectivity());
    let mut membership = Vec::with_capacity(lands.len() + tracks.len() + vias.len());
    for land in &lands {
        plan_unit().await;
        let net = super::super::super::Pad::parse(&land.key.0, &land.key.1).and_then(|pad| project.board.component_pin_for(pad)).and_then(
            |(component, terminal)| {
                if let Some(accepted) = &accepted {
                    accepted.get(&(component, terminal)).copied()
                } else {
                    graph?.net_index_for(project.component_terminal(component, terminal)?)
                }
            },
        );
        membership.push(net);
    }
    membership.resize(lands.len() + tracks.len(), None);
    for via in vias {
        plan_unit().await;
        let net = via
            .net_assignment
            .filter(|&address| project.via_net_state(address) == "active")
            .and_then(|address| intent.ids.get(&address.net).copied());
        membership.push(net);
    }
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
        return Ok(PartRemoval::default());
    }
    let contacts = Contacts::new(&lands, tracks, vias).await;
    let track = |node: usize| node.checked_sub(pads).and_then(|index| tracks.get(index));
    let via = |node: usize| node.checked_sub(via_start).and_then(|index| vias.get(index));
    let retained = |node| (node < pads && !selected(node)) || via(node).is_some_and(|via| via.net_assignment.is_some());
    let lock = |node| locked_id(pads, tracks, vias, node);
    let anchor = |node| retained(node) || lock(node).is_some();

    let mut seen = vec![false; nodes];
    let mut parent = vec![None; nodes];
    let no_removals = vec![false; nodes];
    let mut protected = vec![false; nodes];
    let mut report = BTreeMap::new();
    let mut kept = BTreeSet::new();
    for root in (0..pads).filter(|&node| selected(node)) {
        yield_unit().await;
        if seen.get_mut(root).map(|seen| std::mem::replace(seen, true)) != Some(false) {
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
            continue;
        }
        island.sort_unstable();
        // Use the ordinary cut with locks ignored to distinguish skipped deletions from
        // locks on shared copper. The actual edit still reserves paths to every lock.
        let mut has_lock = false;
        for &node in &island {
            yield_unit().await;
            if lock(node).is_some() {
                has_lock = true;
                break;
            }
        }
        if has_lock {
            if reserve_paths(&contacts, &island, retained, &no_removals, &mut parent, &mut protected).await {
                for node in exclusive_arms(&contacts, &lands, tracks, vias, &island, &protected, selected).await {
                    yield_unit().await;
                    kept.extend(lock(node));
                }
            }
            for &node in &island {
                yield_unit().await;
                protected[node] = false;
                parent[node] = None;
            }
        }
        if !reserve_paths(&contacts, &island, anchor, &no_removals, &mut parent, &mut protected).await {
            continue;
        }
        for removed in exclusive_arms(&contacts, &lands, tracks, vias, &island, &protected, selected).await {
            yield_unit().await;
            let group = report.entry(net).or_insert_with(|| NetRemoval {
                net,
                name: intent.names.get(&net).cloned().or_else(|| {
                    if let Some(baseline) = &project.board.baseline {
                        baseline.net_name(net)
                    } else {
                        Some(project.borrowed_electrical_connectivity().net_name(net))
                    }
                }),
                ..NetRemoval::default()
            });
            if let Some(track) = track(removed) {
                group.tracks.push(track.id);
            } else if let Some(via) = via(removed) {
                group.vias.push(via.id);
            }
        }
    }
    let removed_by_net = report
        .into_values()
        .map(|mut group| {
            group.tracks.sort_unstable();
            group.vias.sort_unstable();
            group
        })
        .collect();
    Ok(PartRemoval { removed_by_net, kept })
}

/// Strict pad overlap on a shared layer makes membership ambiguous, so the island is left alone.
async fn overlaps_pad(contacts: &Contacts, island: &[usize], pads: usize) -> bool {
    for &node in island.iter().filter(|&&node| node < pads) {
        yield_unit().await;
        if !contacts.contacts(node, true).await.is_empty() {
            return true;
        }
    }
    false
}

/// Keep the union of stable shortest paths from the first retained contact to all
/// others, as the pad-to-pad operation does. Returns false if a retained contact has
/// no path to the root, so the caller leaves that island untouched. Scratch arrays
/// use board-wide node IDs; the caller clears this island before a second pass.
async fn reserve_paths(
    contacts: &Contacts,
    island: &[usize],
    anchor: impl Fn(usize) -> bool,
    no_removals: &[bool],
    parent: &mut [Option<usize>],
    protected: &mut [bool],
) -> bool {
    let mut root = None;
    let mut walked = false;
    for mut node in island.iter().copied() {
        yield_unit().await;
        if !anchor(node) {
            continue;
        }
        let Some(root_node) = root else {
            let Some(mark) = protected.get_mut(node) else { return false };
            *mark = true;
            root = Some(node);
            continue;
        };
        if !walked {
            contacts.walk(root_node, no_removals, parent).await;
            walked = true;
        }
        loop {
            match protected.get(node) {
                Some(true) => break,
                Some(false) => {}
                None => return false,
            }
            yield_unit().await;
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
            #[cfg(test)]
            ARM_CANDIDATES.with(|items| items.set(items.get() + 1));
        }
    }
    let mut cut = BTreeSet::new();
    while let Some(root) = candidates.pop_first() {
        yield_unit().await;
        let mut boundary = BTreeMap::<_, Vec<_>>::new();
        let mut touches_selected = selected(root);
        let branch = contacts
            .walk_from(vec![root], |node, neighbor| {
                if protected.get(neighbor) == Some(&true) {
                    boundary.entry(neighbor).or_default().push(node);
                    touches_selected |= selected(neighbor);
                }
                let discovered = candidates.remove(&neighbor);
                if discovered {
                    touches_selected |= selected(neighbor);
                }
                discovered
            })
            .await;
        let needs_junction = boundary.len() > 1 || boundary.first_key_value().is_some_and(|(&node, _)| track(node).is_some());
        if needs_junction && !one_junction(lands, tracks, vias, &boundary).await {
            continue;
        }
        if touches_selected {
            for node in branch {
                yield_unit().await;
                if node >= pads {
                    cut.insert(node);
                    #[cfg(test)]
                    ARM_INSERTIONS.with(|items| items.set(items.get() + 1));
                }
            }
        }
    }
    // A via that still touches surviving copper, even through another via, is not in the cut.
    let mut survivors = Vec::new();
    for &node in island {
        yield_unit().await;
        if !cut.contains(&node) && (protected.get(node) == Some(&true) || !selected(node)) {
            survivors.push(node);
        }
    }
    let via_start = pads + tracks.len();
    contacts.walk_from(survivors, |_, via| via >= via_start && cut.remove(&via)).await;
    cut
}

/// Certify every boundary edge at one centerline/center site. Adjacency alone is
/// insufficient: adjacent retained items can still be contacted at different sites.
async fn one_junction(lands: &[Land], tracks: &[Track], vias: &[Via], boundary: &BTreeMap<usize, Vec<usize>>) -> bool {
    let track = |node: usize| node.checked_sub(lands.len()).and_then(|index| tracks.get(index));
    let via = |node: usize| node.checked_sub(lands.len() + tracks.len()).and_then(|index| vias.get(index));
    let mut site = None;
    let mut layers: Option<Vec<Uuid>> = None;
    let mut retained_layers = BTreeSet::new();
    let mut retained_plated_layers = BTreeSet::new();
    let mut retained_via = false;
    for (&node, hits) in boundary {
        let trunk = track(node);
        let pad = lands.get(node);
        let junction = via(node);
        let center = pad.map(|land| land.center).or_else(|| junction.map(|via| via.at));
        retained_via |= junction.is_some();
        if let Some(here) = pad.map(|land| land.layers.as_slice()).or_else(|| trunk.map(|track| std::slice::from_ref(&track.layer))) {
            retained_layers.insert(here);
            // A projected pad with multiple resolved layers transports copper between them.
            if pad.is_some() && here.len() > 1 {
                retained_plated_layers.insert(here);
            }
            if let Some(common) = &mut layers {
                common.retain(|layer| here.contains(layer));
            } else {
                layers = Some(here.to_vec());
            }
        }
        for &hit in hits {
            yield_unit().await;
            let at = if let Some(arm) = track(hit) {
                trunk.and_then(|trunk| junction_site(trunk, arm)).or_else(|| center.filter(|p| *p == arm.start || *p == arm.end))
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
    if site.is_none() {
        return false;
    }
    if retained_via || layers.is_some_and(|common| !common.is_empty()) {
        return true;
    }
    // Coincident items on separate layers need retained copper at the exact site.
    // A retained plated pad bridges only items on its resolved layers.
    'bridges: for bridge in retained_plated_layers {
        for item in &retained_layers {
            yield_unit().await;
            if !item.iter().any(|layer| bridge.contains(layer)) {
                continue 'bridges;
            }
        }
        return true;
    }
    false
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
