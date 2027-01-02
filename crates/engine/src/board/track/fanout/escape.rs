//! Ordered surface-channel and through-via signal escapes. The plane planner supplies
//! pad addressing, rules, candidate checking, overlay and resumable job machinery.
use super::*;

mod drills;
use crate::board::setup::CopperRole;
pub(in crate::board::track) use drills::Drills;

/// Escape explicitly selected surface pads to a usable routing layer and open endpoint.
pub const ESCAPE_PADS: &str = "pcb.escape_pads";

/// One accepted signal escape, kept until the candidate is built.
struct Escaped {
    pad: (String, String),
    net: Option<String>,
    net_id: Option<Uuid>,
    direction: [i64; 2],
    exit_layer: Uuid,
    endpoint: Point,
    via: Option<Via>,
    tracks: Vec<Track>,
}

impl Planner<'_> {
    /// Bounding box of all pads belonging to footprint on layer, used to ensure a direct
    /// surface escape exits the footprint's pad array rather than stopping trapped inside a BGA.
    fn footprint_pad_bounds(&self, footprint: &str, layer: Uuid) -> Option<[f64; 4]> {
        let prefix = format!("{footprint}:");
        let mut bounds: Option<[f64; 4]> = None;
        for (name, indices) in self.pads.range(prefix.clone()..) {
            if !name.starts_with(&prefix) {
                break;
            }
            for &index in indices {
                let object = &self.query.objects()[index];
                if !object.layers.contains(&layer) {
                    continue;
                }
                let b = surface_bounds(&object.contour);
                bounds = Some(match bounds {
                    None => b,
                    Some(acc) => [acc[0].min(b[0]), acc[1].min(b[1]), acc[2].max(b[2]), acc[3].max(b[3])],
                });
            }
        }
        bounds
    }

    /// The overlay sorts hits by ID. Use insertion order in its separate Added namespace
    /// so even competing blockers are reported consistently across preview and apply.
    pub(super) fn add_escape_obstacle(&mut self, index: usize, kind: &str, contour: Contour, layers: Vec<Uuid>) -> Result<(), CommandError> {
        let id = Uuid::from_u128(self.escape_obstacles.len() as u128 + 1);
        self.overlay.add(id, contour, layers, Some(index))?;
        self.escape_obstacles.insert(id, format!("{kind} for {}", self.query.objects()[index].name));
        Ok(())
    }

    /// Find one track width of onward travel. Reserve it only after the route fits
    /// the document, so a refused pick never obstructs the next one.
    #[allow(clippy::too_many_arguments)]
    async fn free_channel(
        &mut self,
        view: BoardView<'_>,
        index: usize,
        layer: Uuid,
        endpoint: Point,
        forward: [i64; 2],
        width_nm: i64,
        edge_nm: i64,
        first_block: &mut Option<Block>,
    ) -> Result<Option<Contour>, CommandError> {
        for direction in std::iter::once(forward).chain(
            directions(Direction::Auto, endpoint, endpoint).into_iter().filter(|&d| d != forward && d[0] * forward[0] + d[1] * forward[1] >= 0),
        ) {
            yield_unit().await;
            let next = channel_end(endpoint, direction, width_nm);
            let Some(channel) = segment(endpoint, next, width_nm, first_block) else { continue };
            if let Some(block) = self.check(view, None, index, layer, next, None, &channel, edge_nm, false)? {
                first_block.get_or_insert(block);
                continue;
            }
            return Ok(Some(channel));
        }
        Ok(None)
    }

    /// Plan one pad: refuse it with a reason, or stage its tracks (and optional via) for later
    /// pads to see. Yields one work unit per candidate spot, so a cancelled job stops between
    /// candidates.
    async fn escape(
        &mut self,
        view: BoardView<'_>,
        request: &Request,
        footprint: &str,
        number: &str,
        (tracks, vias): (usize, usize),
        size: &mut crate::persistence::RouteBudget,
    ) -> Result<Result<Escaped, Value>, CommandError> {
        let refuse = |reason: &str, message: String| Ok(Err(json!({"reason":reason,"message":message})));
        let name = format!("{footprint}:{number}");
        // An island can lend a net to an otherwise unused land. Require the pad's own
        // board assignment (including board-local nets), not an inherited net or UUID.
        let source = &request.sources[footprint];
        let assigned = source.assigned[number];
        let project = view.project();
        let marked = crate::board::Pad::parse(footprint, number)
            .and_then(|address| project.board.component_pin_for(address))
            .is_some_and(|(component, pin)| project.components.get(&component).is_some_and(|part| part.no_connects.contains_key(pin)));
        if marked || (!assigned && view.placement(footprint).is_some_and(|fp| fp.unconnected_pads.iter().any(|p| p == number))) {
            return refuse("unconnected", format!("{name} is intentionally unconnected; pick a signal pad instead"));
        }
        let Some(objects) = self.pads.get(&name).cloned() else {
            return refuse("no_copper", format!("{name} has no copper land"));
        };
        let index = objects[0];
        let pad = &self.query.objects()[index];
        if objects.len() > 1 || pad.layers.len() != 1 {
            return refuse("through_hole", format!("{name} already spans several copper layers"));
        }
        if !assigned {
            return refuse("unassigned", format!("{name} has no assigned signal; assign a board net before escaping it"));
        }
        if self.query.geometry().shorted_pads.contains(&index) {
            return refuse("shorted_island", format!("{name} already joins multiple nets; repair the short before escaping it"));
        }
        let pad_layer = pad.layers[0];
        let routing_layers: Vec<_> = self
            .copper
            .iter()
            .copied()
            .filter(|&id| view.setup().and_then(|setup| setup.copper(id)).and_then(|facts| facts.role) != Some(CopperRole::Plane))
            .collect();
        if routing_layers.is_empty() {
            return refuse("no_routing_layer", format!("{name} has no usable signal routing layer on this board"));
        }
        let (center, bounds, pad_contour, pad_layers) = (pad.at, pad.contour.bounds(), pad.contour.clone(), pad.layers.clone());
        let pad_net_name = pad.net.clone();
        let pad_net_id = self.pad_net(index);
        let policy =
            self.overlay.probe(&pad_contour, &pad_layers, Some(ObstacleId::Source(index)))?.probe_rules.filter(|rules| rules.has_dimensions());
        if let Err(message) = validate_counts(tracks + 1, vias) {
            return refuse("capacity", message);
        }
        let width_nm = match policy.as_ref().map(|rules| rules.track_width(request.width_nm)).transpose() {
            Ok(width) => width.or(request.width_nm).unwrap_or(self.values.preferred_track_width_nm),
            Err(error) => return refuse("net_class", error.to_string()),
        };
        let hard = policy.as_ref().map_or(self.values, |rules| rules.hard_values(self.values));
        if !(MIN_WIDTH_NM.max(hard.min_track_width_nm)..=MAX_WIDTH_NM).contains(&width_nm) {
            return refuse("dimensions", "track width outside the permitted range".into());
        }
        let gap = hard.clearance_nm.max(self.values.clearance_nm);
        let footprint_at = source.position;
        let fp_bounds = self.footprint_pad_bounds(footprint, pad_layer).unwrap_or_else(|| surface_bounds(&pad_contour));
        let candidate_dirs = directions(request.direction, center, footprint_at);
        if candidate_dirs.is_empty() {
            return refuse("no_direction", format!("{name} is at the footprint origin; choose a direction"));
        }
        let mut first_block = None;
        let mut capacity = None;
        // Phase 1: Try direct surface escape on pad_layer (if it is a usable routing layer)
        // to an open endpoint outside the footprint's pad array.
        if routing_layers.contains(&pad_layer) {
            let mut minimum_reach = f64::INFINITY;
            for &direction in &candidate_dirs {
                let unit = unit(direction);
                let Ok(pad_extent) = copper_exit(&pad_contour, center, direction) else {
                    return refuse("geometry", format!("cannot measure the copper boundary of {name}"));
                };
                let array_extent = ray_exit(fp_bounds, center, unit);
                let required = surface_reach_nm(center, array_extent, pad_extent);
                minimum_reach = minimum_reach.min(required);
                if required > request.reach_nm as f64 {
                    continue;
                }
                // A longer collinear segment cannot bypass an obstacle on the shortest one.
                let distance = array_extent + gap as f64 + width_nm as f64 / 2.;
                let endpoint = offset(center, unit, distance);
                yield_unit().await;
                let Some(stub_contour) = segment(center, endpoint, width_nm, &mut first_block) else { continue };
                let block = self.check(view, None, index, pad_layer, endpoint, None, &stub_contour, hard.edge_clearance_nm, true)?;
                if let Some(block) = block {
                    first_block.get_or_insert(block);
                    continue;
                }
                let Some(channel) =
                    self.free_channel(view, index, pad_layer, endpoint, direction, width_nm, hard.edge_clearance_nm, &mut first_block).await?
                else {
                    continue;
                };
                let stub = Track { id: crate::fresh_id()?, locked: false, layer: pad_layer, width_nm, start: center, end: endpoint };
                if let Err(message) = size.reserve_route((tracks, vias), std::slice::from_ref(&stub), None) {
                    capacity = Some(message);
                    continue;
                }
                self.add_escape_obstacle(index, "reserved continuation", channel, vec![pad_layer])?;
                self.add_escape_obstacle(index, "planned track", stub_contour, vec![pad_layer])?;
                return Ok(Ok(Escaped {
                    pad: (footprint.to_owned(), number.to_owned()),
                    net: pad_net_name,
                    net_id: pad_net_id,
                    direction,
                    exit_layer: pad_layer,
                    endpoint,
                    via: None,
                    tracks: vec![stub],
                }));
            }
            if routing_layers.len() == 1 && minimum_reach > request.reach_nm as f64 {
                return refuse(
                    "beyond_reach",
                    format!(
                        "{name} needs at least {} nm to leave the pad array (max_reach_nm: {}); no other routing layer is available for a via",
                        minimum_reach, request.reach_nm
                    ),
                );
            }
        }
        // Phase 2: Dogbone to a through via and exit on another usable signal routing layer.
        let exit_layers: Vec<Uuid> = routing_layers.iter().copied().filter(|&layer| layer != pad_layer).collect();
        if !exit_layers.is_empty() {
            // Via-only constraints cannot explain why an otherwise clear surface route failed.
            let refuse_via = |reason: &str, message: String| match &capacity {
                Some(limit) => refuse("capacity", limit.clone()),
                None => refuse(reason, message),
            };
            if let Err(message) = validate_counts(tracks + 2, vias + 1) {
                return refuse_via("capacity", message);
            }
            let (diameter_nm, drill_nm) = match &policy {
                Some(rules) => match rules.via_sizes(request.diameter_nm, request.drill_nm) {
                    Ok(pair) => pair,
                    Err(error) => return refuse_via("net_class", error.to_string()),
                },
                None => (
                    request.diameter_nm.unwrap_or(self.values.preferred_via_diameter_nm),
                    request.drill_nm.unwrap_or(self.values.preferred_via_drill_nm),
                ),
            };
            if drill_nm >= diameter_nm {
                return refuse_via("via_size", "the via drill must be smaller than its diameter".into());
            }
            if let Err(message) = hard.validate_sizes(width_nm, diameter_nm, drill_nm) {
                return refuse_via("dimensions", message);
            }
            for &direction in &candidate_dirs {
                let unit = unit(direction);
                // A bounding box overestimates a round BGA land on a diagonal.
                let pad_extent = pad_contour.rounded_core().map_or_else(
                    || extent_along(bounds, center, unit),
                    |(core, radius)| {
                        radius
                            + core
                                .iter()
                                .map(|p| (p.x_nm - center.x_nm) as f64 * unit[0] + (p.y_nm - center.y_nm) as f64 * unit[1])
                                .fold(0., f64::max)
                    },
                );
                let start = pad_extent + gap as f64 + diameter_nm as f64 / 2.;
                let mut extra = 0;
                while extra <= request.reach_nm {
                    let distance = start + extra as f64;
                    let via_at = offset(center, unit, distance);
                    extra += STEP_NM;
                    yield_unit().await;
                    if !within_reach(center, via_at, start + request.reach_nm as f64) {
                        continue;
                    }
                    let Some(stub_contour) = segment(center, via_at, width_nm, &mut first_block) else { continue };
                    let via_contour = Contour::capsule(via_at, via_at, diameter_nm as f64 / 2.);
                    if let Some(block) =
                        self.check(view, None, index, pad_layer, via_at, Some(&via_contour), &stub_contour, hard.edge_clearance_nm, true)?
                    {
                        first_block.get_or_insert(block);
                        continue;
                    }
                    let drill = Contour::capsule(via_at, via_at, drill_nm as f64 / 2.);
                    if let Some(drills) = &self.drills
                        && let Some(block) = drills.check_drill(self, index, &drill, via_at)?
                    {
                        first_block.get_or_insert(block);
                        continue;
                    }
                    // Found a clear via spot; now find a clear exit segment on a usable routing layer.
                    let exit_len = diameter_nm as f64 / 2. + gap as f64 + width_nm as f64 / 2.;
                    let mut chosen_exit = None;
                    'layers: for &exit_layer in &exit_layers {
                        for &exit_dir in &candidate_dirs {
                            yield_unit().await;
                            let endpoint = offset(via_at, super::unit(exit_dir), exit_len);
                            let Some(exit_contour) = segment(via_at, endpoint, width_nm, &mut first_block) else { continue };
                            match self.check(view, None, index, exit_layer, endpoint, None, &exit_contour, hard.edge_clearance_nm, false)? {
                                None => {
                                    let Some(channel) = self
                                        .free_channel(view, index, exit_layer, endpoint, exit_dir, width_nm, hard.edge_clearance_nm, &mut first_block)
                                        .await?
                                    else {
                                        continue;
                                    };
                                    let via = through_via(via_at, diameter_nm, drill_nm)?;
                                    let stub =
                                        Track { id: crate::fresh_id()?, locked: false, layer: pad_layer, width_nm, start: center, end: via_at };
                                    let exit =
                                        Track { id: crate::fresh_id()?, locked: false, layer: exit_layer, width_nm, start: via_at, end: endpoint };
                                    let route = vec![stub, exit];
                                    if let Err(message) = size.reserve_route((tracks, vias), &route, Some(&via)) {
                                        capacity = Some(message);
                                        continue;
                                    }
                                    chosen_exit = Some((exit_layer, endpoint, exit_contour, channel, via, route));
                                    break 'layers;
                                }
                                Some(block) => {
                                    first_block.get_or_insert(block);
                                }
                            }
                        }
                    }
                    let Some((exit_layer, endpoint, exit_contour, channel, via, route)) = chosen_exit else {
                        continue;
                    };
                    self.add_escape_obstacle(index, "reserved continuation", channel, vec![exit_layer])?;
                    if let Some(drills) = &mut self.drills {
                        drills.stage(index, drill, &name);
                    }
                    self.add_escape_obstacle(index, "planned via", via_contour, self.copper.clone())?;
                    self.add_escape_obstacle(index, "planned track", stub_contour, vec![pad_layer])?;
                    self.add_escape_obstacle(index, "planned exit track", exit_contour, vec![exit_layer])?;
                    return Ok(Ok(Escaped {
                        pad: (footprint.to_owned(), number.to_owned()),
                        net: pad_net_name,
                        net_id: pad_net_id,
                        direction,
                        exit_layer,
                        endpoint,
                        via: Some(via),
                        tracks: route,
                    }));
                }
            }
        }
        if let Some(message) = capacity {
            return refuse("capacity", message);
        }
        let mut refusal =
            json!({"reason":"no_free_spot","message":format!("no escape path within reach of {name} clears copper, rule areas and the board edge")});
        if let Some(block) = first_block {
            refusal["blocked"] = block.report();
        }
        Ok(Err(refusal))
    }
}

/// Width was validated before search. An offset outside the coordinate domain
/// blocks only this candidate, not other directions or other requested pads.
fn segment(start: Point, end: Point, width_nm: i64, first_block: &mut Option<Block>) -> Option<Contour> {
    if !crate::wire::valid_point(&start) || !crate::wire::valid_point(&end) || start == end {
        first_block.get_or_insert(Block { rule: "coordinate_limit", other: "board coordinates".into(), required_nm: None, actual_nm: None, at: end });
        return None;
    }
    Some(Contour::capsule(start, end, width_nm as f64 / 2.))
}

/// The probe is not authored copper. Round outward to whole nanometres, not the routing grid.
fn channel_end(endpoint: Point, direction: [i64; 2], width_nm: i64) -> Point {
    let step = unit(direction).map(|component| (component.abs() * width_nm as f64).ceil().copysign(component) as i64);
    Point { x_nm: endpoint.x_nm + step[0], y_nm: endpoint.y_nm + step[1] }
}

/// Measure the array box before spatial-index rounding can add a nanometer
/// to a placed profile's edge. Primitive contours already use fractional bounds.
fn surface_bounds(contour: &Contour) -> [f64; 4] {
    contour.resolved_regions().and_then(|material| material.unrounded_bounds_nm()).unwrap_or_else(|| contour.bounds())
}

/// Smallest whole-nanometer limit that includes this exit. Placed profiles
/// subtract board coordinates in mm, so include their scale as well as the
/// local probe distance when allowing for floating-point roundoff.
fn surface_reach_nm(center: Point, array_extent: f64, pad_extent: f64) -> f64 {
    let position = (center.x_nm as f64).abs().max((center.y_nm as f64).abs());
    let roundoff = 8. * f64::EPSILON * (position + array_extent.max(pad_extent));
    (array_extent - pad_extent - roundoff).max(0.).ceil()
}

/// A flush edge needs zero reach, but even a quarter nanometer beyond it needs one.
#[test]
fn escape_pads_includes_exact_rectangular_surface_contacts() {
    let origin = Point { x_nm: 0, y_nm: 0 };
    let right = [1, 0];
    // The second height makes the reconstructed contact just shy of 250000 nm.
    for half_height in [350_000, 350_007] {
        let corners = [(-1, -1), (1, -1), (1, 1), (-1, 1)].map(|(x, y)| Point { x_nm: x * 250_000, y_nm: y * half_height });
        let land = Contour::quadrilateral(corners);
        let contact = copper_exit(&land, origin, right).unwrap();
        let edge = ray_exit(land.bounds(), origin, unit(right));
        assert_eq!(surface_reach_nm(origin, edge, contact), 0.);
        assert_eq!(surface_reach_nm(origin, edge + 0.25, contact), 1.);
        assert_eq!(surface_reach_nm(origin, edge + 1., contact), 1.);
    }
}

/// Cover both a short reconstructed contact and an outward-rounded index envelope.
#[test]
fn escape_pads_measures_translated_chamfers_before_envelope_rounding() {
    use pcbcraft_geometry::planar::Regions;
    for (x_nm, size) in [(50_000_000, 300_000), (100_000_021, 600_000), (10_000_021, 600_000)] {
        let center = Point { x_nm, y_nm: 50_000_000 };
        let local = Regions::chamfered_rectangle([size; 2], 0, 200_000, [true; 4]).unwrap();
        let placed = local.transform_profile([x_nm, center.y_nm], 0, false).unwrap();
        let land = Contour::from_regions(placed.into(), center);
        let edge = ray_exit(surface_bounds(&land), center, unit([1, 0]));
        let contact = copper_exit(&land, center, [1, 0]).unwrap();
        assert_eq!(surface_reach_nm(center, edge, contact), 0.);
        assert_eq!(surface_reach_nm(center, edge + 0.25, contact), 1.);
        assert_eq!(surface_reach_nm(center, edge + 100_000., contact), 100_000.);
    }
}

/// After leaving the anchor, the diagonal just touches the far vertex unless it moves 1 nm right.
#[test]
fn escape_pads_keeps_a_translated_polygon_vertex_as_the_last_contact() {
    use pcbcraft_geometry::planar::Regions;
    let center = Point { x_nm: 50_000_000, y_nm: 20_000_000 };
    for (x, last, reach) in [(200_000, 200_000., 0.), (200_001, 50_000., 212_133.)] {
        let anchor = Regions::polygon(&[[-20_000, -20_000], [20_000, -20_000], [20_000, 20_000], [-20_000, 20_000]]).unwrap();
        let points = [[-100_000, -100_000], [400_000, -100_000], [400_000, 200_000], [x, 200_000], [x, 50_000], [-100_000, 50_000]];
        let local = Regions::union_all(&[anchor, Regions::polygon(&points).unwrap()]).unwrap();
        let placed = local.transform_profile([center.x_nm, center.y_nm], 0, false).unwrap();
        let land = Contour::from_regions(placed.into(), center);
        let edge = ray_exit(surface_bounds(&land), center, unit([1, 1]));
        let contact = copper_exit(&land, center, [1, 1]).unwrap();
        assert!((contact - last * std::f64::consts::SQRT_2).abs() < 1e-6);
        assert_eq!(surface_reach_nm(center, edge, contact), reach);
    }
}

/// Compare the actual snapped via center with the inclusive radial limit.
fn within_reach(center: Point, via: Point, limit: f64) -> bool {
    ((via.x_nm - center.x_nm) as f64).hypot((via.y_nm - center.y_nm) as f64) <= limit
}

#[test]
fn escape_pads_measures_the_crossed_edge_and_actual_travel() {
    let center = Point { x_nm: 600, y_nm: 0 };
    let right = unit([1, 0]);
    assert!(!within_reach(center, offset(center, right, 500_000.), 500_000.));
    let origin = Point { x_nm: 0, y_nm: 0 };
    assert!(within_reach(origin, offset(origin, right, 500_000.), 500_000.));
    assert_eq!(channel_end(origin, [1, 0], 100_200).x_nm, 100_200);
    assert!(!within_reach(origin, channel_end(origin, [-1, 1], 100_200), 100_199.));
    let diagonal = unit([1, 1]);
    let array = ray_exit([-4e6, -1e6, 4e6, 1e6], origin, diagonal);
    let pad = ray_exit([-1e5, -1e5, 1e5, 1e5], origin, diagonal);
    assert_eq!((array - pad).round(), 1_272_792.);
    let circle = Contour::capsule(origin, origin, 250_000.);
    let square = Contour::quadrilateral([(-1, -1), (1, -1), (1, 1), (-1, 1)].map(|(x, y)| Point { x_nm: x * 250_000, y_nm: y * 250_000 }));
    let array = ray_exit([-1e6, -1e6, 1e6, 1e6], origin, diagonal);
    assert_eq!((array - copper_exit(&circle, origin, [1, 1]).unwrap()).round(), 1_164_214.);
    assert_eq!((array - copper_exit(&square, origin, [1, 1]).unwrap()).round(), 1_060_660.);
}

/// A 100 µm reach covers the diagonal chamfer, but the box corner isn't copper.
#[test]
fn escape_pads_measures_resolved_material_on_cardinal_and_diagonal_rays() {
    use pcbcraft_geometry::planar::Regions;
    let origin = Point { x_nm: 0, y_nm: 0 };
    let material = Regions::chamfered_rectangle([500_000; 2], 0, 200_000, [true; 4]).unwrap();
    let land = Contour::from_regions(material.into(), origin);
    for (direction, expected) in [([1, 0], 0.), ([1, 1], 70_711.)] {
        let required = ray_exit(land.bounds(), origin, unit(direction)) - copper_exit(&land, origin, direction).unwrap();
        assert_eq!(required.round(), expected);
        assert!(required < 100_000.);
    }
    let trapezoid = Regions::trapezoid([500_000; 2], [0, 100_000]).unwrap();
    let tapered = Contour::from_regions(trapezoid.into(), origin);
    assert_eq!(copper_exit(&tapered, origin, [1, 0]).unwrap().round(), 250_000.);
    let islands = Regions::union_all(&[Regions::circle([0, 0], 100_000).unwrap(), Regions::circle([200_000, 0], 100_000).unwrap()]).unwrap();
    let compound = Contour::from_regions(islands.into(), origin);
    assert_eq!(copper_exit(&compound, origin, [1, 0]).unwrap().round(), 250_000.);
    assert_eq!(copper_exit(&compound, Point { x_nm: 0, y_nm: 100_000 }, [1, 0]).unwrap(), 0.);
}

/// Project a candidate onto the same grid as plane fan-out.
fn offset(origin: Point, unit: [f64; 2], distance: f64) -> Point {
    Point { x_nm: grid(origin.x_nm as f64 + unit[0] * distance), y_nm: grid(origin.y_nm as f64 + unit[1] * distance) }
}

/// Extend an unsnapped cardinal or diagonal ray past the land and use its last copper
/// contact. A ray missing an offset land gets no credit toward the reach limit.
fn copper_exit(contour: &Contour, center: Point, [dx, dy]: [i64; 2]) -> Result<f64, pcbcraft_geometry::GeometryError> {
    if let Some(material) = contour.resolved_regions() {
        let origin = [center.x_nm as f64, center.y_nm as f64];
        return Ok(material.last_ray_contact_nm(origin, [dx, dy])?.unwrap_or(0.));
    }
    let [left, top, right, bottom] = contour.bounds();
    let x = center.x_nm as f64;
    let y = center.y_nm as f64;
    let span = (right.max(x) - left.min(x)).max(bottom.max(y) - top.min(y)).ceil() as i64 + 1;
    let end = Point { x_nm: center.x_nm + dx * span, y_nm: center.y_nm + dy * span };
    Ok(contour.track_proximity([center, end], 0.).map_or(0., |(_, t)| t * span as f64 * (dx as f64).hypot(dy as f64)))
}

/// Distance to the first side crossed by a ray starting inside the bounds.
fn ray_exit(bounds: [f64; 4], center: Point, unit: [f64; 2]) -> f64 {
    let origin = [center.x_nm as f64, center.y_nm as f64];
    (0..2)
        .filter(|&axis| unit[axis] != 0.)
        .map(|axis| {
            let side = if unit[axis] > 0. { axis + 2 } else { axis };
            (bounds[side] - origin[axis]) / unit[axis]
        })
        .fold(f64::INFINITY, f64::min)
}

/// Furthest projection of bounds from center along unit.
fn extent_along(bounds: [f64; 4], center: Point, unit: [f64; 2]) -> f64 {
    [[bounds[0], bounds[1]], [bounds[2], bounds[1]], [bounds[2], bounds[3]], [bounds[0], bounds[3]]]
        .iter()
        .map(|corner| (corner[0] - center.x_nm as f64) * unit[0] + (corner[1] - center.y_nm as f64) * unit[1])
        .fold(0., f64::max)
}

/// Plan every addressed pad against the prepared query, in request order, and build the candidate
/// board. Earlier accepted escapes are obstacles for later pads. A preview validates
/// the same candidate as apply; the shared job discards it before publication.
pub(super) async fn prepare(
    project: &Arc<Project>,
    target: BoardTarget,
    query: &ClearanceQuery,
    params: &Value,
    canceled: &AtomicBool,
) -> Result<Prepared, CommandError> {
    let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let mut planner = Planner::new(query, view, canceled)?;
    planner.drills = Drills::new(view, query);
    if planner.outline.polygons.is_empty() {
        return Err(CommandError::Unavailable("Signal escape needs a closed Board Outline.".into()));
    }
    let request = request(view, params, |_, _| false).await?;
    let mut escaped = Vec::new();
    let mut refused = Vec::new();
    let mut counts = (project.board.tracks.len(), project.board.vias.len());
    let mut size = {
        let mut probe = Box::new(crate::persistence::RouteProbe::new(project.clone()));
        loop {
            if let Some(budget) = probe.step(1).map_err(CommandError::InvalidParams)? {
                break budget;
            }
            yield_unit().await;
        }
    };
    for (footprint, number) in &request.pads {
        yield_unit().await;
        match planner.escape(view, &request, footprint, number, counts, &mut size).await? {
            Ok(done) => {
                counts.0 += done.tracks.len();
                counts.1 += usize::from(done.via.is_some());
                escaped.push(done);
            }
            Err(mut refusal) => {
                let (net, net_id) = planner.net_identity(footprint, number);
                refusal["pad"] = json!({"footprint":footprint,"pad":number});
                refusal["net"] = json!(net);
                refusal["net_id"] = json!(net_id);
                refused.push(refusal);
            }
        }
    }
    let build = !escaped.is_empty() && (!request.all_or_nothing || refused.is_empty());
    let apply = !request.dry_run && build;
    let rows: Vec<_> = escaped
        .iter()
        .map(|done| {
            let tracks_json: Vec<_> =
                done.tracks.iter().map(|t| json!({"layer":t.layer,"start":t.start,"end":t.end,"width_nm":t.width_nm})).collect();
            let mut row = json!({
                "pad":{"footprint":done.pad.0,"pad":done.pad.1},
                "net":done.net,
                "net_id":done.net_id,
                "direction":direction_name(done.direction),
                "exit_layer":done.exit_layer,
                "endpoint":done.endpoint,
                "via":done.via.as_ref().map(|v| json!({"at":v.at,"diameter_nm":v.diameter_nm,"drill_nm":v.drill_nm})),
                "tracks":tracks_json,
            });
            if apply {
                if let Some(via) = &done.via {
                    row["via_id"] = json!(via.id);
                }
                row["track_ids"] = json!(done.tracks.iter().map(|t| t.id).collect::<Vec<_>>());
            }
            row
        })
        .collect();
    let report = json!({
        "board":target.board,
        "dry_run":request.dry_run,
        "all_or_nothing":request.all_or_nothing,
        "applied":apply,
        "escaped":rows,
        "refused":refused,
    });
    let mut envelope = serde_json::Map::with_capacity(2);
    envelope.insert("revision".into(), json!(query.authority().revision()));
    envelope.insert("escape".into(), report);
    let report = Value::Object(envelope);
    if !build {
        return Ok(Prepared { candidate: None, added: BTreeSet::new(), report });
    }
    let (mut tracks, mut vias) = (project.board.tracks.clone(), project.board.vias.clone());
    let mut added = BTreeSet::new();
    for done in escaped {
        if let Some(via) = done.via {
            added.insert(via.id);
            vias.push(via);
        }
        for track in done.tracks {
            added.insert(track.id);
            tracks.push(track);
        }
    }
    validate(project, &mut tracks, &mut vias).map_err(CommandError::InvalidParams)?;
    let mut next = project.as_ref().clone();
    let board = std::sync::Arc::make_mut(&mut next.board);
    board.tracks = tracks;
    board.vias = vias;
    Ok(Prepared { candidate: Some(next), added, report })
}
