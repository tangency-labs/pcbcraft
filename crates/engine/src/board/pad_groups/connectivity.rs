//! Exact copper connectivity inside a placed footprint.

use super::Group;
use crate::board::{
    geometry::Contour,
    user_artwork::CopperOwner,
    view::{FootprintView, UserGraphicView},
};
use uuid::Uuid;

/// Each node owns one physical pad or solid copper outline. A plated pad can
/// have several layer contours, all of which belong to the same conductor.
pub(super) type Conductor = Vec<(Uuid, Contour)>;

pub(super) fn check_tie(footprint: &FootprintView<'_>, group: &Group, copper_layers: &[Uuid]) -> Result<Vec<Conductor>, String> {
    let (members, unrelated): (Vec<_>, Vec<_>) = footprint
        .pads
        .iter()
        .map(|pad| {
            let conductor = copper_layers.iter().filter_map(|&layer| Some((layer, pad.copper_land_on(layer)?.contour()))).collect::<Conductor>();
            (group.pads.contains(&pad.number), conductor)
        })
        .partition(|(member, _)| *member);
    let related_artwork = |path: &UserGraphicView| matches!(&path.copper_owner, Some(CopperOwner::NetTie { id }) if *id == group.id);
    let artwork = footprint.user_graphics.iter().filter(|path| matches!(path.copper_owner, Some(CopperOwner::NetTie { .. })));
    let (related_shapes, unrelated_shapes): (Vec<_>, Vec<_>) = artwork.partition(|path| related_artwork(path));
    let unrelated: Vec<_> = unrelated.into_iter().map(|(_, node)| node).chain(unrelated_shapes.into_iter().map(artwork_conductor)).collect();
    let conductors: Vec<_> = members.into_iter().map(|(_, node)| node).chain(related_shapes.into_iter().map(artwork_conductor)).collect();
    let group_name = || format!("Net tie {:?} on {}", group.id, footprint.reference);
    if conductors.iter().any(|conductor| unrelated.iter().any(|other| touches(conductor, other))) {
        return Err(format!("{} touches copper outside its declared pad group.", group_name()));
    }
    if !connected(&conductors) {
        return Err(format!("{} has disconnected pads or copper artwork.", group_name()));
    }
    Ok(conductors)
}

fn artwork_conductor(graphic: &UserGraphicView) -> Conductor {
    vec![(graphic.layer, Contour::polygon(graphic.points.clone().into(), 0))]
}

fn touches(a: &Conductor, b: &Conductor) -> bool {
    a.iter().any(|(layer, contour)| b.iter().any(|(other_layer, other)| layer == other_layer && touching(contour, other)))
}

pub(super) fn touching(a: &Contour, b: &Contour) -> bool {
    let (bounds, other) = (a.bounds(), b.bounds());
    bounds[0] <= other[2] && bounds[1] <= other[3] && bounds[2] >= other[0] && bounds[3] >= other[1] && a.touches(b)
}

pub(super) fn touches_footprint(conductors: &[Conductor], footprint: &FootprintView<'_>) -> bool {
    conductors.iter().flatten().any(|(layer, contour)| {
        footprint.pads.iter().filter_map(|pad| pad.copper_land_on(*layer)).any(|land| touching(contour, &land.contour()))
            || footprint
                .user_graphics
                .iter()
                .filter(|path| path.layer == *layer && path.copper_owner.is_some())
                .any(|path| touching(contour, &Contour::polygon(path.points.clone().into(), 0)))
    })
}

fn connected(conductors: &[Conductor]) -> bool {
    if conductors.is_empty() || conductors.iter().any(Vec::is_empty) {
        return false;
    }
    let mut reached = vec![false; conductors.len()];
    let mut open = vec![0];
    reached[0] = true;
    let mut count = 1;
    while let Some(index) = open.pop() {
        for (other, candidate) in conductors.iter().enumerate() {
            if !reached[other] && touches(&conductors[index], candidate) {
                reached[other] = true;
                open.push(other);
                count += 1;
            }
        }
    }
    count == conductors.len()
}
