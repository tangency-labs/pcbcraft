//! Ordered surface-channel and through-via signal escapes. The plane planner supplies
//! pad addressing, rules, candidate checking, overlay and resumable job machinery.
use super::*;
use crate::board::setup::CopperRole;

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
                let b = object.contour.bounds();
                bounds = Some(match bounds {
                    None => b,
                    Some(acc) => [acc[0].min(b[0]), acc[1].min(b[1]), acc[2].max(b[2]), acc[3].max(b[3])],
                });
            }
        }
        bounds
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
    ) -> Result<Result<Escaped, Value>, CommandError> {
        let refuse = |reason: &str, message: String| Ok(Err(json!({"reason":reason,"message":message})));
        let name = format!("{footprint}:{number}");
        let Some(objects) = self.pads.get(&name).cloned() else {
            return refuse("no_copper", format!("{name} has no copper land"));
        };
        let index = objects[0];
        let pad = &self.query.objects()[index];
        if objects.len() > 1 || pad.layers.len() != 1 {
            return refuse("through_hole", format!("{name} already spans several copper layers"));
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
        let sizes = match &policy {
            Some(policy) => {
                policy.track_width(request.width_nm).and_then(|width| Ok((width, policy.via_sizes(request.diameter_nm, request.drill_nm)?)))
            }
            None => Ok((
                request.width_nm.unwrap_or(self.values.preferred_track_width_nm),
                (
                    request.diameter_nm.unwrap_or(self.values.preferred_via_diameter_nm),
                    request.drill_nm.unwrap_or(self.values.preferred_via_drill_nm),
                ),
            )),
        };
        let (width_nm, (diameter_nm, drill_nm)) = match sizes {
            Ok(sizes) => sizes,
            Err(error) => return refuse("net_class", error.to_string()),
        };
        if drill_nm >= diameter_nm {
            return refuse("via_size", "the via drill must be smaller than its diameter".into());
        }
        let hard = policy.as_ref().map_or(self.values, |rules| rules.hard_values(self.values));
        if let Err(message) = hard.validate_sizes(width_nm, diameter_nm, drill_nm) {
            return refuse("dimensions", message);
        }
        let gap = hard.clearance_nm.max(self.values.clearance_nm);
        let footprint_at = view.footprint(footprint).map_or(center, |placed| placed.position);
        let fp_bounds = self.footprint_pad_bounds(footprint, pad_layer).unwrap_or(bounds);
        let candidate_dirs = directions(request.direction, center, footprint_at);
        if candidate_dirs.is_empty() {
            return refuse("no_direction", format!("{name} is at the footprint origin; choose a direction"));
        }
        let mut first_block = None;
        // Phase 1: Try direct surface escape on pad_layer (if it is a usable routing layer)
        // to an open endpoint outside the footprint's pad array.
        if routing_layers.contains(&pad_layer) {
            for &direction in &candidate_dirs {
                let unit = unit(direction);
                let pad_extent = extent_along(bounds, center, unit);
                let array_extent = extent_along(fp_bounds, center, unit);
                if array_extent - pad_extent > request.reach_nm as f64 {
                    continue;
                }
                // A longer collinear segment cannot bypass an obstacle on the shortest one.
                let distance = array_extent + gap as f64 + width_nm as f64 / 2.;
                let endpoint = offset(center, unit, distance);
                yield_unit().await;
                let stub_contour = Contour::segment(center, endpoint, width_nm)?;
                let block = self.check(view, None, index, pad_layer, endpoint, None, &stub_contour, hard.edge_clearance_nm, true)?;
                if let Some(block) = block {
                    first_block.get_or_insert(block);
                    continue;
                }
                let stub = Track { id: crate::fresh_id()?, locked: false, layer: pad_layer, width_nm, start: center, end: endpoint };
                self.overlay.add(stub.id, stub_contour, vec![pad_layer], Some(index))?;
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
        }
        // Phase 2: Dogbone to a through via and exit on another usable signal routing layer.
        let exit_layers: Vec<Uuid> = routing_layers.iter().copied().filter(|&layer| layer != pad_layer).collect();
        if !exit_layers.is_empty() {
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
                    let via_contour = Contour::capsule(via_at, via_at, diameter_nm as f64 / 2.);
                    let stub_contour = Contour::segment(center, via_at, width_nm)?;
                    if let Some(block) =
                        self.check(view, None, index, pad_layer, via_at, Some(&via_contour), &stub_contour, hard.edge_clearance_nm, true)?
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
                            let exit_contour = Contour::segment(via_at, endpoint, width_nm)?;
                            match self.check(view, None, index, exit_layer, endpoint, None, &exit_contour, hard.edge_clearance_nm, false)? {
                                None => {
                                    chosen_exit = Some((exit_layer, endpoint, exit_contour));
                                    break 'layers;
                                }
                                Some(block) => {
                                    first_block.get_or_insert(block);
                                }
                            }
                        }
                    }
                    let Some((exit_layer, endpoint, exit_contour)) = chosen_exit else {
                        continue;
                    };
                    let via = Via {
                        id: crate::fresh_id()?,
                        net_assignment: None,
                        locked: false,
                        protection: None,
                        at: via_at,
                        diameter_nm,
                        drill_nm,
                        test_points: Default::default(),
                        stitch_group: None,
                    };
                    let stub = Track { id: crate::fresh_id()?, locked: false, layer: pad_layer, width_nm, start: center, end: via_at };
                    let exit_track = Track { id: crate::fresh_id()?, locked: false, layer: exit_layer, width_nm, start: via_at, end: endpoint };
                    self.overlay.add(via.id, via_contour, self.copper.clone(), Some(index))?;
                    self.overlay.add(stub.id, stub_contour, vec![pad_layer], Some(index))?;
                    self.overlay.add(exit_track.id, exit_contour, vec![exit_layer], Some(index))?;
                    return Ok(Ok(Escaped {
                        pad: (footprint.to_owned(), number.to_owned()),
                        net: pad_net_name,
                        net_id: pad_net_id,
                        direction,
                        exit_layer,
                        endpoint,
                        via: Some(via),
                        tracks: vec![stub, exit_track],
                    }));
                }
            }
        }
        let mut refusal =
            json!({"reason":"no_free_spot","message":format!("no escape path within reach of {name} clears copper, rule areas and the board edge")});
        if let Some(block) = first_block {
            refusal["blocked"] = block.report();
        }
        Ok(Err(refusal))
    }
}
/// Project a candidate onto the same grid as plane fan-out.
fn offset(origin: Point, unit: [f64; 2], distance: f64) -> Point {
    Point { x_nm: grid(origin.x_nm as f64 + unit[0] * distance), y_nm: grid(origin.y_nm as f64 + unit[1] * distance) }
}

/// Furthest projection of bounds from center along unit.
fn extent_along(bounds: [f64; 4], center: Point, unit: [f64; 2]) -> f64 {
    [[bounds[0], bounds[1]], [bounds[2], bounds[1]], [bounds[2], bounds[3]], [bounds[0], bounds[3]]]
        .iter()
        .map(|corner| (corner[0] - center.x_nm as f64) * unit[0] + (corner[1] - center.y_nm as f64) * unit[1])
        .fold(0., f64::max)
}
/// Plan every addressed pad against the prepared query, in request order, and build the candidate
/// board. Earlier accepted escapes are obstacles for later pads. A preview, an all-or-nothing
/// request with a refused pad, or a request with no accepted pad returns no candidate.
pub(super) async fn prepare(
    project: &Project,
    target: BoardTarget,
    query: &ClearanceQuery,
    params: &Value,
    canceled: &AtomicBool,
) -> Result<Prepared, CommandError> {
    let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
    let mut planner = Planner::new(query, view, canceled)?;
    if planner.outline.polygons.is_empty() {
        return Err(CommandError::Unavailable("Signal escape needs a closed Board Outline.".into()));
    }
    let request = request(view, params, |_, _| false)?;
    let mut escaped = Vec::new();
    let mut refused = Vec::new();
    for (footprint, number) in &request.pads {
        match planner.escape(view, &request, footprint, number).await? {
            Ok(done) => escaped.push(done),
            Err(mut refusal) => {
                let (net, net_id) = planner.net_identity(footprint, number);
                refusal["pad"] = json!({"footprint":footprint,"pad":number});
                refusal["net"] = json!(net);
                refusal["net_id"] = json!(net_id);
                refused.push(refusal);
            }
        }
    }
    let apply = !request.dry_run && !escaped.is_empty() && !(request.all_or_nothing && !refused.is_empty());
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
    if !apply {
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
    let mut next = project.clone();
    let board = std::sync::Arc::make_mut(&mut next.board);
    board.tracks = tracks;
    board.vias = vias;
    Ok(Prepared { candidate: Some(next), added, report })
}
