//! Layer-local copper after applying a strict board profile and supported through openings.
//! This adapter does not read or produce copper islands, assign nets, or schedule fill work.

use super::{
    BoardView, CopperLayers, PadContour,
    profile_pieces::{arc_copper, fragments},
};
use crate::{
    board::{
        clearance::index::Tree,
        definition::PadShape,
        fill::{Fill, ProblemKind, ZoneFill},
        setup::{LayerPurpose, Stratum},
        user_artwork::{Artwork, CopperOwner, LayerRef},
    },
    library_graphics::Geometry,
    schematic::Point,
};
use pcbcraft_geometry::{
    planar::{Operation, Regions},
    substrate::{BoardPoint, OutlinePath, planar_outline},
};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use uuid::Uuid;

const MAX_SOURCES: usize = 32_768;
const MAX_NODES: usize = 65_536;
const MAX_PROFILE_POINTS: usize = 4_096;
const MAX_NEARBY_BORES: usize = 256;
const MAX_BORE_COMPARISONS: usize = 65_536;
/// Plating requires positive separation from another cutter and from the land rim.
const PROOF_MARGIN_NM: f64 = 2.;
const RESOURCE_LIMIT: &str = "Board profile copper exceeds the candidate material budget.";

/// Candidate input for the shared contact walk. Indices address individual contours in this
/// result, not persistent copper IDs or the pre-profile connectivity projection.
#[derive(Default)]
pub(super) struct Material {
    /// Each tuple identifies one physical copper layer and one surviving material fragment.
    pub(super) contours: Vec<(Uuid, PadContour)>,
    /// Surviving via land indices, in physical stack order, by authored via ID.
    pub(super) via_nodes: BTreeMap<Uuid, Vec<usize>>,
    /// Actual pad land fragments; excludes drills, via lands and logical terminal ties.
    pub(super) pad_nodes: Vec<usize>,
    /// Certified vertical joins between surviving layers of an intact plated through opening.
    pub(super) plated: Vec<(usize, usize)>,
    /// Conservative envelopes of omitted zone copper, clipped to each stock region.
    pub(super) omitted_zone_bounds: BTreeMap<Uuid, Vec<[f64; 4]>>,
}

/// Prepare physical copper for one immutable board without altering its authored representation.
/// The caller certifies that `fill`, when supplied, is the Ready result of this exact source;
/// board and zone records are checked here as a consistency guard, not as a revision check.
/// Missing or unavailable zone copper is omitted, which limits what a disconnect can prove.
/// Unsupported machinery, uncertain plating, cancellation, and geometry errors return no input.
pub(super) fn prepare(view: BoardView<'_>, fill: Option<&Fill>, check: &mut impl FnMut() -> Result<(), String>) -> Result<Material, String> {
    check()?;
    view.require_no_teardrops()?;
    let layers: Vec<_> = view
        .setup()
        .ok_or("Board profile copper requires a configured physical stackup.")?
        .stackup()
        .strata
        .iter()
        .filter_map(|stratum| match stratum {
            Stratum::Copper { layer, .. } => Some(*layer),
            _ => None,
        })
        .collect();
    if layers.is_empty() {
        return Err("Board profile copper requires a physical copper layer.".into());
    }
    let (zones, omitted_zones) = ready_zones(view, fill)?;
    let mut sources = view.tracks().len() + view.arc_tracks().len() + view.vias().len();
    charge(&mut sources, view.project().board.footprints().len(), MAX_SOURCES)?;
    for zone in &zones {
        charge(&mut sources, zone.islands.len(), MAX_SOURCES)?;
    }
    preflight_placements(view, &mut sources, check)?;
    let stock = strict_stock(view, check)?;
    check()?;

    let mut bores = Vec::new();
    let mut through = Vec::new();
    for via in view.vias() {
        check()?;
        let label = format!("via {}", via.id);
        let bore = push_bore(&mut bores, via.at, via.drill_nm, &label)?;
        bores[bore].layers = via.span_layers();
        let outer = PadContour::capsule(via.at, via.at, via.diameter_nm as f64 / 2.);
        through.push(Plated { label, bore, outer, via: Some(via.id) });
    }
    let mut surface = Vec::new();
    let mut placed_count = 0;
    let expected = view.project().board.footprints().len();
    for footprint in view.footprints_for_copper() {
        check()?;
        placed_count += 1;
        if let Some(error) = footprint.pad_copper_error {
            return Err(error);
        }
        for hole in footprint.non_plated_holes {
            check()?;
            push_bore(&mut bores, hole.center, hole.diameter_nm, &footprint.id)?;
        }
        for pad in footprint.pads {
            check()?;
            let Some(CopperLayers::Resolved { layers: pad_layers, .. }) = &pad.copper_layers else {
                // Legacy markers have neither a physical land nor a drill.
                if pad.copper.is_none() {
                    continue;
                }
                return Err(format!("Could not resolve the physical layers of {} pad {}.", footprint.id, pad.number));
            };
            let label = format!("{} pad {}", footprint.id, pad.number);
            if pad.through_hole {
                if pad_layers != &layers || !pad.copper_overrides().is_empty() {
                    return Err(format!("Board profile copper does not yet support layer-specific plated lands on {label}."));
                }
                let land = pad.default_copper_land().ok_or_else(|| format!("Could not resolve the plated land on {label}."))?;
                if !matches!(land.shape, PadShape::Circle | PadShape::Rectangle | PadShape::Oval | PadShape::RoundedRectangle)
                    || land.analytic_material().is_some()
                {
                    return Err(format!("Board profile copper requires a simple plated land on {label}."));
                }
                let diameter = pad.drill_nm.ok_or_else(|| format!("Board profile copper requires a round plated drill on {label}."))?;
                let bore = push_bore(&mut bores, pad.center, diameter, &label)?;
                through.push(Plated { label, bore, outer: land.contour(), via: None });
            } else {
                let [layer] = pad_layers.as_slice() else {
                    return Err(format!("Board profile copper requires a unique physical layer for {label}."));
                };
                // Authored omission means no copper on this layer, not an empty plated land.
                if let Some(land) = pad.copper_land_on(*layer) {
                    surface.push((*layer, label, land.contour()));
                }
            }
        }
    }
    if placed_count != expected {
        return Err("Could not resolve all placed footprints for board profile copper.".into());
    }

    let mut candidate = Candidate::new(stock, bores);
    for plated in through {
        check()?;
        let reached = candidate.bores[plated.bore].layers.clone();
        candidate.add_plated(reached.as_deref().unwrap_or(&layers), plated, check)?;
    }
    for (layer, label, contour) in surface {
        check()?;
        let start = candidate.material.contours.len();
        candidate.add_surface(layer, &label, &contour, check)?;
        candidate.material.pad_nodes.extend(start..candidate.material.contours.len());
    }
    for track in view.tracks() {
        check()?;
        ensure_layer(&layers, track.layer)?;
        let contour = PadContour::capsule(track.start, track.end, track.width_nm as f64 / 2.);
        candidate.add_surface(track.layer, &format!("track {}", track.id), &contour, check)?;
    }
    for arc in view.arc_tracks() {
        check()?;
        ensure_layer(&layers, arc.layer)?;
        let contour = PadContour::circular(arc).map_err(|error| error.to_string())?;
        candidate.add_surface(arc.layer, &format!("arc {}", arc.id), &contour, check)?;
    }
    for zone in zones {
        ensure_layer(&layers, zone.layer)?;
        let label = format!("zone {}", zone.id);
        for island in &zone.islands {
            check()?;
            let contour = PadContour::from_regions(Arc::new(island.region.clone()), Point { x_nm: 0, y_nm: 0 });
            candidate.add_surface(zone.layer, &label, &contour, check)?;
        }
    }
    check()?;
    if !omitted_zones.is_empty() && !candidate.material.pad_nodes.is_empty() {
        candidate.material.omitted_zone_bounds = omitted_zone_bounds(view, &omitted_zones, &candidate.stock, &layers, &mut sources, check)?;
    }
    Ok(candidate.material)
}

/// A pour can only add copper within its authored extent and the resolved stock. Ignore
/// holes and complex edges in this broad phase so every plausible connection is retained.
fn omitted_zone_bounds(
    view: BoardView<'_>,
    omitted: &BTreeSet<Uuid>,
    stock: &Regions,
    layers: &[Uuid],
    sources: &mut usize,
    check: &mut impl FnMut() -> Result<(), String>,
) -> Result<BTreeMap<Uuid, Vec<[f64; 4]>>, String> {
    let stock_bounds: Vec<_> =
        stock.islands().map(|island| island.bounds_nm().ok_or("Cannot resolve bounds of a Board Outline stock region.")).collect::<Result<_, _>>()?;
    let stock_index = Tree::new(stock_bounds.clone());
    let mut by_layer: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for zone in view.zones().iter().filter(|zone| omitted.contains(&zone.id)) {
        check()?;
        let first = zone.points.first().ok_or("Cannot resolve the bounds of an omitted zone.")?;
        let (x, y) = (first.x_nm as f64, first.y_nm as f64);
        let bounds = zone.points.iter().skip(1).fold([x, y, x, y], |[x0, y0, x1, y1], point| {
            let (x, y) = (point.x_nm as f64, point.y_nm as f64);
            [x0.min(x), y0.min(y), x1.max(x), y1.max(y)]
        });
        let intersections = stock_index.candidates(bounds, 0.0);
        charge(sources, intersections.len().max(1).saturating_mul(zone.layers.len()), MAX_SOURCES)?;
        for &layer in &zone.layers {
            ensure_layer(layers, layer)?;
            by_layer.entry(layer).or_default().extend(intersections.iter().map(|&i| {
                let [x0, y0, x1, y1] = stock_bounds[i];
                [bounds[0].max(x0), bounds[1].max(y0), bounds[2].min(x1), bounds[3].min(y1)]
            }));
        }
    }
    Ok(by_layer)
}

/// Match every complete supplied zone to its authored layer and net, or omit zone copper
/// when no current fill exists or a zone could not pour. Zone copper is additive, so a
/// connection proven without it stays proven, while a disconnect it might heal is only
/// unknown. A supplied fill that does not cover the authored zones is a consistency error,
/// not an omission; a zone the pour could not make ready is omitted like an unfilled one.
fn ready_zones<'a>(view: BoardView<'_>, fill: Option<&'a Fill>) -> Result<(Vec<&'a ZoneFill>, BTreeSet<Uuid>), String> {
    let Some(fill) = fill else {
        return Ok((Vec::new(), view.zones().iter().map(|zone| zone.id).collect()));
    };
    if fill.board != view.target {
        return Err("Supplied Ready fill belongs to a different board.".into());
    }
    let unavailable: BTreeSet<_> = fill
        .problems
        .iter()
        .filter(|problem| matches!(problem.kind, ProblemKind::NetUnavailable | ProblemKind::Unavailable))
        .map(|problem| problem.zone)
        .collect();
    let mut authored: BTreeMap<_, _> =
        view.zones().iter().flat_map(|zone| zone.layers.iter().map(move |&layer| ((zone.id, layer), zone.net))).collect();
    let mut ready = Vec::new();
    for zone in &fill.zones {
        if authored.remove(&(zone.id, zone.layer)) != Some(zone.net) {
            return Err(format!("Supplied Ready fill does not match authored zone {} on layer {}.", zone.id, zone.layer));
        }
        if !unavailable.contains(&zone.id) {
            ready.push(zone);
        }
    }
    if authored.keys().any(|(id, _)| !unavailable.contains(id)) {
        return Err("Supplied Ready fill does not cover every authored zone layer.".into());
    }
    Ok((ready, unavailable))
}

/// Reject unsupported authored cuts before projection can omit an out-of-range slot. Bound
/// pad and cutter expansion before asking the view to resolve placements and their artwork.
fn preflight_placements(view: BoardView<'_>, sources: &mut usize, check: &mut impl FnMut() -> Result<(), String>) -> Result<(), String> {
    let board = &view.project().board;
    let outline_layers: BTreeSet<_> =
        view.layers().into_iter().filter(|layer| layer.purpose == LayerPurpose::Outline).map(|layer| layer.id).collect();
    let mut profile_points = 0;
    if let Some(drawings) = &board.drawings {
        for drawing in &drawings.items {
            check()?;
            if outline_layers.contains(&drawing.layer) {
                charge(&mut profile_points, drawing.points.len(), MAX_PROFILE_POINTS)?;
            }
        }
    } else if let Some(drawing) = view.legacy_outline_drawing() {
        charge(&mut profile_points, drawing.points.len(), MAX_PROFILE_POINTS)?;
    }
    for placement in board.footprints() {
        check()?;
        let Some(definition) = board.definition_for(placement) else {
            if placement.library.is_none() {
                continue;
            }
            return Err(format!("Could not resolve the pinned definition of footprint-{}.", placement.id));
        };
        charge(sources, definition.pads.len() + definition.non_plated_holes.len(), MAX_SOURCES)?;
        for artwork in &definition.layer_artwork {
            if let Artwork::Shape { layer: LayerRef::Copper { owner: CopperOwner::Pad { .. }, .. }, shape } = artwork {
                check()?;
                let vertices = match &shape.geometry {
                    Geometry::Rectangle { .. } => 4,
                    Geometry::Polyline { points, closed: true } => points.len(),
                    _ => return Err(format!("Cannot resolve pad-owned copper artwork on footprint-{}.", placement.id)),
                };
                charge(sources, vertices.saturating_add(1), MAX_SOURCES)?;
            }
        }
        if !outline_layers.is_empty() {
            for path in definition.outline_cutouts.iter().chain(&definition.outline_segments) {
                check()?;
                charge(&mut profile_points, path.len(), MAX_PROFILE_POINTS)?;
            }
        }
        if !definition.mechanical_slots.is_empty()
            || definition.non_plated_holes.iter().any(|hole| !hole.machining.is_empty())
            || placement.projected_pads(Some(definition)).any(|(_, _, pad)| pad.is_some_and(|p| p.plated_slot.is_some() || !p.machining.is_empty()))
        {
            return Err(format!("Board profile copper does not yet support slots or secondary drill machining on footprint-{}.", placement.id));
        }
        if !definition.net_ties.is_empty() {
            return Err(format!("Board profile copper does not yet support net-tie artwork on footprint-{}.", placement.id));
        }
    }
    Ok(())
}

/// Project the authored and footprint-owned paths through the shared resolver and bound
/// its output before resolving material. Open and ambiguous profiles fail closed.
fn strict_stock(view: BoardView<'_>, check: &mut impl FnMut() -> Result<(), String>) -> Result<Regions, String> {
    let outline = view.profile_drawings()?;
    let mut points = 0;
    for drawing in &outline {
        check()?;
        charge(&mut points, drawing.points.len(), MAX_PROFILE_POINTS)?;
    }
    let paths: Vec<_> = outline
        .into_iter()
        .map(|drawing| OutlinePath { points: drawing.points.into_iter().map(|p| BoardPoint([p.x_nm, p.y_nm])).collect(), closed: drawing.closed })
        .collect();
    check()?;
    let stock = planar_outline(&paths).map_err(|error| format!("Cannot resolve strict Board Outline: {error}"))?;
    if stock.is_empty() {
        return Err("Board profile copper requires a nonempty closed Board Outline.".into());
    }
    Ok(stock)
}

/// Stable physical layers must exist in the captured stack, not just a layer's display catalog.
fn ensure_layer(layers: &[Uuid], layer: Uuid) -> Result<(), String> {
    if !layers.contains(&layer) {
        return Err(format!("Board profile copper references non-stack copper layer {layer}."));
    }
    Ok(())
}

struct Bore {
    center: Point,
    diameter_nm: i64,
    cut: Regions,
    /// The copper layers the hole of a blind or buried via goes through; `None` for all of them.
    layers: Option<Vec<Uuid>>,
}

impl Bore {
    /// Simple disk used for analytic distance proofs, not copper occupancy.
    fn disk(&self) -> PadContour {
        PadContour::capsule(self.center, self.center, self.diameter_nm as f64 / 2.)
    }

    /// Whether the hole goes through one of `layers`.
    fn cuts(&self, layers: &[Uuid]) -> bool {
        self.layers.as_ref().is_none_or(|own| own.iter().any(|layer| layers.contains(layer)))
    }
}

/// Retain exact half-nanometer drill radii and reject unresolvable cutter geometry.
fn push_bore(bores: &mut Vec<Bore>, center: Point, diameter_nm: i64, label: &str) -> Result<usize, String> {
    let cut =
        Regions::circle([center.x_nm, center.y_nm], diameter_nm).map_err(|error| format!("Cannot resolve the round bore for {label}: {error}"))?;
    let index = bores.len();
    bores.push(Bore { center, diameter_nm, cut, layers: None });
    Ok(index)
}

struct Plated {
    label: String,
    bore: usize,
    outer: PadContour,
    via: Option<Uuid>,
}

struct Candidate {
    stock: Regions,
    bores: Vec<Bore>,
    bore_index: Tree,
    bore_comparisons: usize,
    material: Material,
}

impl Candidate {
    /// Immutable broad phase for the cutters, not a copper contact graph.
    fn new(stock: Regions, bores: Vec<Bore>) -> Self {
        let bore_index = Tree::new(bores.iter().map(|bore| bore.disk().bounds()).collect());
        Self { stock, bores, bore_index, bore_comparisons: 0, material: Material::default() }
    }

    /// The cutters near `bounds` that go through one of `layers`. Limits even false-positive
    /// lookups before any Boolean work. The reserve lets the exact predicate decide near/equal
    /// contacts, not the index's rounded extents.
    fn nearby_bores(&mut self, bounds: [f64; 4], layers: &[Uuid]) -> Result<Vec<usize>, String> {
        let mut possible = self.bore_index.candidates(bounds, PROOF_MARGIN_NM);
        if possible.len() > MAX_NEARBY_BORES {
            return Err(RESOURCE_LIMIT.into());
        }
        charge(&mut self.bore_comparisons, possible.len(), MAX_BORE_COMPARISONS)?;
        possible.retain(|&bore| self.bores[bore].cuts(layers));
        Ok(possible)
    }

    /// A full concentric bore enclosed by an intact, uniform convex land guarantees exactly
    /// one annulus on each of `layers`, the copper layers the bore goes through. No shared object UUID can bridge a clipped or uncertain bore.
    fn add_plated(&mut self, layers: &[Uuid], plated: Plated, check: &mut impl FnMut() -> Result<(), String>) -> Result<(), String> {
        let Plated { label, bore, outer, via } = plated;
        let bounds = outer.bounds();
        if !self.stock.covers_box(bounds).map_err(|error| format!("{label}: {error}"))? {
            if !self.stock.may_intersect_box(bounds).map_err(|error| format!("{label}: {error}"))? {
                if let Some(via) = via {
                    self.material.via_nodes.insert(via, Vec::new());
                }
                return Ok(());
            }
            // An inconclusive box only means a diagonal or curved outline edge crosses it.
            // Decide exactly whether the land is intact, absent or partially off board.
            let land = planar_copper(&outer).map_err(|error| format!("Cannot derive the plated land for {label}: {error}"))?;
            let off_board = land
                .boolean(&self.stock, Operation::Difference)
                .map_err(|error| format!("Cannot compare the plated land with the Board Outline for {label}: {error}"))?;
            if !off_board.is_empty() {
                let on_board = land
                    .boolean(&self.stock, Operation::Intersection)
                    .map_err(|error| format!("Cannot compare the plated land with the Board Outline for {label}: {error}"))?;
                if on_board.is_empty() {
                    if let Some(via) = via {
                        self.material.via_nodes.insert(via, Vec::new());
                    }
                    return Ok(());
                }
                return Err(format!("Cannot prove an intact plated land and bore inside the Board Outline for {label}."));
            }
        }
        for other in self.nearby_bores(bounds, layers)? {
            check()?;
            if other != bore && outer.gap(&self.bores[other].disk()) <= PROOF_MARGIN_NM {
                return Err(format!("Another through opening may disturb the plated land on {label}."));
            }
        }
        let bore = &self.bores[bore];
        if outer.boundary_margin_nm(bore.center) - bore.diameter_nm as f64 / 2. <= PROOF_MARGIN_NM {
            return Err(format!("Cannot prove continuous copper around the bore on {label}."));
        }
        check()?;
        let annulus = planar_copper(&outer)
            .and_then(|copper| copper.boolean(&bore.cut, Operation::Difference))
            .map_err(|error| format!("Cannot derive an intact plated annulus for {label}: {error}"))?;
        if annulus.region_count() != 1 || annulus.boundaries().map_err(|error| error.to_string())?[0].holes.len() != 1 {
            return Err(format!("Cannot prove a single annulus for {label}."));
        }
        let contour = PadContour::from_regions(Arc::new(annulus), bore.center);
        let first = self.material.contours.len();
        for &layer in layers {
            check()?;
            let node = self.add_node(layer, contour.clone())?;
            if node != first {
                self.material.plated.push((first, node));
            }
        }
        let nodes = first..self.material.contours.len();
        if let Some(via) = via {
            self.material.via_nodes.insert(via, nodes.collect());
        } else {
            self.material.pad_nodes.extend(nodes);
        }
        Ok(())
    }

    /// Apply the board profile before same-layer joins. Round openings remove material from
    /// every intersected layer, including track or fill extending into a plated drill bore.
    /// Arc bore subtraction uses both the circular sweep and the authored end cap.
    fn add_surface(&mut self, layer: Uuid, label: &str, contour: &PadContour, check: &mut impl FnMut() -> Result<(), String>) -> Result<(), String> {
        for fragment in fragments(&self.stock, contour).map_err(|error| format!("Cannot clip {label} to the Board Outline: {error}"))? {
            check()?;
            let nearby = self.nearby_bores(fragment.bounds(), &[layer])?;
            if nearby.is_empty() {
                self.add_node(layer, fragment)?;
                continue;
            }
            // A native arc only enters the subtraction path when a bore actually reaches it:
            // an arc ending at its own via keeps the copper crossing the plated land after the
            // drill bore is subtracted, the same rule straight copper follows. The subtraction
            // uses the arc's exact circular sweep. An arc that is merely near a bore keeps its
            // authored geometry and no island splitting.
            let mut remaining = if let Some(geometry) = fragment.arc_geometry() {
                let mut touching = false;
                for &bore in &nearby {
                    check()?;
                    if fragment.gap(&self.bores[bore].disk()) <= PROOF_MARGIN_NM {
                        touching = true;
                        break;
                    }
                }
                if !touching {
                    self.add_node(layer, fragment)?;
                    continue;
                }
                arc_copper(geometry).map_err(|error| format!("Cannot resolve {label} material: {error}"))?
            } else {
                planar_copper(&fragment).map_err(|error| format!("Cannot resolve {label} material: {error}"))?
            };
            for bore in nearby {
                check()?;
                let bore = &self.bores[bore];
                if remaining.may_intersect_box(bore.disk().bounds()).map_err(|error| format!("{label}: {error}"))? {
                    remaining = remaining
                        .boolean(&bore.cut, Operation::Difference)
                        .map_err(|error| format!("Cannot subtract a through opening from {label}: {error}"))?;
                }
            }
            for face in remaining.islands() {
                check()?;
                self.add_node(layer, PadContour::from_regions(Arc::new(face), fragment.core[0]))?;
            }
        }
        Ok(())
    }

    /// Each emitted item is an individual face, with an explicit layer and bounded index.
    fn add_node(&mut self, layer: Uuid, contour: PadContour) -> Result<usize, String> {
        let node = self.material.contours.len();
        if node == MAX_NODES {
            return Err(RESOURCE_LIMIT.into());
        }
        self.material.contours.push((layer, contour));
        Ok(node)
    }
}

/// Keep existing resolved analytic faces; use the shared exact non-arc contour adapter otherwise.
fn planar_copper(contour: &PadContour) -> pcbcraft_geometry::Result<Regions> {
    if let Some(regions) = contour.resolved_regions() { Ok(regions.clone()) } else { contour.planar_region(|p| [p.x_nm, p.y_nm], 0) }
}

/// Charge cumulative candidate work before adding another allocation or batch of operations.
fn charge(used: &mut usize, amount: usize, limit: usize) -> Result<(), String> {
    *used = used.saturating_add(amount);
    if *used > limit { Err(RESOURCE_LIMIT.into()) } else { Ok(()) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{board::fill, board::zones::ADD_ZONE, schematic::Point};
    use serde_json::json;

    /// A bore at the start needs the planar arc path. The remaining material must
    /// reach the stock sliver that only the off-circle authored end cap intersects.
    #[test]
    fn arc_bore_subtraction_keeps_the_authored_end_cap() {
        use crate::board::arc::{ArcTrack, Direction};

        let at = |x_nm, y_nm| Point { x_nm, y_nm };
        let layer = Uuid::from_u128(2);
        let arc = PadContour::circular(&ArcTrack {
            id: Uuid::from_u128(1),
            layer,
            center: at(0, 0),
            start: at(3_000_000, 0),
            end: at(0, 3_000_001),
            width_nm: 200_001,
            direction: Direction::Clockwise,
        })
        .unwrap();
        let stock = Regions::polygon(&[[-1_000_000, -1_000_000], [4_000_000, -1_000_000], [4_000_000, 4_000_000], [-1_000_000, 4_000_000]]).unwrap();
        let probe = Regions::polygon(&[[-250_000, 3_100_001], [250_000, 3_100_001], [250_000, 3_200_000], [-250_000, 3_200_000]]).unwrap();
        let sweep = arc.arc_geometry().unwrap().stroke_regions(0.0).unwrap();
        assert!(sweep.boolean(&probe, Operation::Intersection).unwrap().is_empty());
        let mut bores = Vec::new();
        push_bore(&mut bores, at(3_000_000, 0), 300_000, "via").unwrap();
        let mut candidate = Candidate::new(stock, bores);
        candidate.add_surface(layer, "arc", &arc, &mut || Ok(())).unwrap();
        assert!(
            candidate
                .material
                .contours
                .iter()
                .any(|(_, face)| { !face.resolved_regions().unwrap().boolean(&probe, Operation::Intersection).unwrap().is_empty() })
        );
    }

    /// Match Ready copper per authored layer. An unavailable zone may omit its layers,
    /// while an otherwise missing layer or a mismatched net still refuses.
    #[test]
    fn a_not_ready_zone_is_omitted_like_an_unfilled_one() {
        let mut session = crate::board::track::tests::routed_fixture();
        let view = crate::board::track::tests::view(&session);
        let line = view.ratsnest().unwrap().lines[0].clone();
        let pad = format!("{}:{}", line.from.footprint, line.from.pad.number.as_str());
        let target = view.net_class_target_for_copper(&pad).unwrap().unwrap();
        let outline = view.setup().unwrap().layers().iter().find(|layer| layer.name == "Board Outline").unwrap().id;
        let corners = [(-5_000_000, -5_000_000), (8_000_000, -5_000_000), (8_000_000, 5_000_000), (-5_000_000, 5_000_000)];
        let points = corners.map(|(x_nm, y_nm)| Point { x_nm, y_nm });
        session.apply(crate::ADD_DRAWING, &json!({"layer":outline,"points":points,"closed":true,"expected_revision":session.revision()})).unwrap();
        let layers = crate::board::track::tests::copper_layers(&session);
        let ring = |x: i64| {
            vec![
                Point { x_nm: x, y_nm: 0 },
                Point { x_nm: x + 1_000_000, y_nm: 0 },
                Point { x_nm: x + 1_000_000, y_nm: 1_000_000 },
                Point { x_nm: x, y_nm: 1_000_000 },
            ]
        };
        for (index, selected_layers) in [layers.as_slice(), &layers[..1]].into_iter().enumerate() {
            session
                .apply(
                    ADD_ZONE,
                    &json!({"layers":selected_layers,"target":target,"points":ring(index as i64 * 2_000_000),"expected_revision":session.revision(),"options":{
                        "connection":"solid","priority":0,"thermal_gap_nm":300_000,"spoke_width_nm":300_000,
                        "min_island_area_nm2":0,"remove_unconnected_islands":false
                    }}),
                )
                .unwrap();
        }
        let view = crate::board::track::tests::view(&session);
        let both = view.zones().iter().find(|zone| zone.layers.len() == layers.len()).unwrap().id;
        let complete = view.fill_for_check().unwrap();
        let (ready, omitted) = ready_zones(view, Some(&complete)).unwrap();
        assert_eq!(ready.len(), layers.len() + 1);
        assert!(omitted.is_empty());
        let mut partial = (*complete).clone();
        partial.zones.retain(|zone| zone.id != both);
        assert!(ready_zones(view, Some(&partial)).unwrap_err().contains("does not cover every authored zone layer"));
        partial.problems.push(fill::Problem {
            kind: fill::ProblemKind::NetUnavailable,
            zone: both,
            message: "Zone net is retired.".into(),
            at: Point { x_nm: 0, y_nm: 0 },
            items: Vec::new(),
            measure: None,
        });
        let (ready, omitted) = ready_zones(view, Some(&partial)).unwrap();
        assert_eq!(ready.len(), 1, "the not-ready zone is omitted, not refused");
        assert_eq!(omitted, BTreeSet::from([both]));
        let mut foreign = (*complete).clone();
        foreign.zones[0].net = Uuid::from_u128(1);
        assert!(ready_zones(view, Some(&foreign)).unwrap_err().contains("does not match authored zone"));
    }
}
