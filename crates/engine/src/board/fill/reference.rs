//! Import-only comparison against source geometry. It never publishes a fill result.

use super::*;

/// Check exact overlap contacts per island and compare the aggregate physical partition.
pub(crate) struct Comparison {
    pub changed_zones: BTreeSet<Uuid>,
    pub copper_matches: bool,
}

/// Compare a complete, bounded cache to a native calculation without altering authored
/// connectivity or saving either derived result. Contact means positive-area overlap.
pub(crate) fn compare(view: BoardView<'_>, reference: BTreeMap<Uuid, Regions>) -> Result<Comparison, String> {
    view.require_linear_copper()?;
    let lands = super::super::track::lands(view);
    if lands.len() + view.tracks().len() + view.vias().len() > 1024 {
        return Err("routed copper exceeds the import verification budget".into());
    }
    let (copper, members) = super::super::track::islands(&lands, view.tracks(), view.vias());
    let geometry = BoardGeometry::from_islands(view, lands, copper.clone(), members.clone());
    let mut source = Fill { board: view.target, zones: Vec::new(), problems: Vec::new(), copper, members };
    let native = compute(view)?;
    let mut contours = BTreeMap::new();
    let mut changed_zones = BTreeSet::new();
    for zone in view.zones() {
        let material = reference.get(&zone.id).ok_or("source fill is missing a zone")?;
        let mut islands = Vec::new();
        for piece in material.islands() {
            let bounds = piece.bounds_nm().ok_or("cached fill contains an empty island")?;
            let mut contacts = Vec::new();
            for (index, item) in geometry
                .items
                .iter()
                .enumerate()
                .filter(|(_, item)| item.layers.contains(&zone.layer) && near(bounds, item.contour.bounds(), cuts::BOUND_RESERVE_NM))
            {
                let shape = match contours.entry(index) {
                    std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
                    std::collections::btree_map::Entry::Vacant(entry) => entry.insert(region(&item.contour, 0)?),
                };
                if piece.may_intersect_box(item.contour.bounds()).map_err(|e| e.to_string())?
                    && !clip(&piece, shape, Operation::Intersection)?.is_empty()
                {
                    contacts.push(index);
                }
            }
            islands.push(Island { region: piece, mesh: DisplayMesh::default(), contacts });
        }
        let expected = native.zones.iter().find(|filled| filled.id == zone.id).ok_or("native fill could not produce an active zone")?;
        let signature = |islands: &[Island]| {
            let mut contacts = islands.iter().map(|island| island.contacts.clone()).collect::<Vec<_>>();
            contacts.sort_unstable();
            contacts
        };
        if signature(&islands) != signature(&expected.islands) {
            changed_zones.insert(zone.id);
        }
        source.zones.push(ZoneFill { id: zone.id, net: zone.net, layer: zone.layer, islands, dropped: 0, removed: Vec::new(), clearance_nm: 0 });
    }
    join_contacts(&geometry, &mut source, None)?;
    Ok(Comparison { changed_zones, copper_matches: source.copper == native.copper })
}
