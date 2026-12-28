//! Import-only comparison against source geometry. It never publishes a fill result.

use super::*;

/// Check exact overlap contacts per island and compare the aggregate physical partition.
pub(crate) struct Comparison {
    pub changed_zones: BTreeSet<Uuid>,
    pub copper_matches: bool,
}

/// Compare a complete, bounded cache to a native calculation without altering authored
/// connectivity or saving either derived result. Contact means positive-area overlap.
/// Imported zones each have one layer; a zone on several layers is refused, because the
/// reference holds one material per zone.
pub(crate) fn compare(view: BoardView<'_>, reference: BTreeMap<Uuid, Regions>) -> Result<Comparison, String> {
    view.require_pad_group_drc_support()?;
    view.require_no_teardrops()?;
    let conductors = super::super::track::lands(view).len() + view.tracks().len() + view.vias().len() + view.arc_tracks().len();
    if conductors > 1024 {
        return Err("routed copper exceeds the import verification budget".into());
    }
    let (geometry, copper, members) = BoardGeometry::try_with_physical_islands(view)?;
    let extra_copper = (conductors..geometry.items.len()).filter(|&index| !geometry.items[index].mechanical).count();
    if conductors + extra_copper > 1024 {
        return Err("routed and footprint copper exceeds the import verification budget".into());
    }
    let mut source = Fill {
        board: view.target,
        zones: Vec::new(),
        problems: Vec::new(),
        copper,
        members,
        island_components: Vec::new(),
        connectivity: Vec::new(),
    };
    let native = compute(view)?;
    let mut contours = BTreeMap::new();
    let mut changed_zones = BTreeSet::new();
    let mut touches_bridge = false;
    for zone in view.zones() {
        let &[layer] = zone.layers.as_slice() else { return Err("import verification supports only single-layer zones".into()) };
        let material = reference.get(&zone.id).ok_or("source fill is missing a zone")?;
        let mut islands = Vec::new();
        for piece in material.islands() {
            let bounds = piece.bounds_nm().ok_or("cached fill contains an empty island")?;
            let mut contacts = Vec::new();
            for (index, item) in
                geometry.items.iter().enumerate().filter(|(_, item)| {
                    !item.mechanical && item.layers.contains(&layer) && near(bounds, item.contour.bounds(), cuts::BOUND_RESERVE_NM)
                })
            {
                if !piece.may_intersect_box(item.contour.bounds()).map_err(|e| e.to_string())? {
                    continue;
                }
                if let Some(arc) = item.contour.arc_geometry() {
                    if arcs::intersects(&piece, arc, 0)? {
                        contacts.push(index);
                    }
                    continue;
                }
                let shape = match contours.entry(index) {
                    std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::btree_map::Entry::Vacant(entry) => entry.insert(region(&item.contour, 0)?),
                };
                if !clip(&piece, shape, Operation::Intersection)?.is_empty() {
                    if geometry.is_tie_bridge(index) {
                        touches_bridge = true;
                        changed_zones.insert(zone.id);
                    } else {
                        contacts.push(index);
                    }
                }
            }
            islands.push(Island { region: piece, mesh: DisplayMesh::default(), contacts });
        }
        let expected =
            native.zones.iter().find(|filled| filled.id == zone.id && filled.layer == layer).ok_or("native fill could not produce an active zone")?;
        let signature = |islands: &[Island]| {
            let mut contacts = islands.iter().map(|island| island.contacts.clone()).collect::<Vec<_>>();
            contacts.sort_unstable();
            contacts
        };
        if signature(&islands) != signature(&expected.islands) {
            changed_zones.insert(zone.id);
        }
        source.zones.push(ZoneFill {
            id: zone.id,
            net: zone.net,
            layer,
            islands,
            dropped: 0,
            removed: Vec::new(),
            clearance_nm: 0,
            edge_clearance_nm: 0,
        });
    }
    join_contacts(&geometry.members, |node| geometry.items[node].island, &mut source, None)?;
    Ok(Comparison { changed_zones, copper_matches: !touches_bridge && source.copper == native.copper })
}
