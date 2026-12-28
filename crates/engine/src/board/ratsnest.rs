//! Accepted-connectivity display geometry, independent of the proposed schematic.
//!
//! Each net's airwires form an exact Euclidean minimum spanning tree over its unjoined copper
//! islands. Terminals already joined by copper tracks, arcs, vias, fills or internal jumper
//! groups share an island, so a fully routed net shows no airwires. Edge weights use exact
//! overflow-free squared Euclidean distance with deterministic canonical endpoint tie-breaking.

use super::{
    Pad,
    arc::geometry::ArcGeometry,
    geometry::Contour as PadContour,
    update::SourceCapture,
    view::{BoardTarget, BoardView},
    work::yield_unit,
};
use crate::schematic::Point;
use std::{
    collections::{BTreeMap, BTreeSet},
    future::Future,
    task::{Context, Poll, Waker},
};
use uuid::Uuid;

// Counts accepted terminals each build resolves, so a regression can show that unselected
// nets add no display work. The count applies only to the calling test thread.
#[cfg(test)]
std::thread_local! {
    pub(in crate::board) static TERMINALS_BUILT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// A logical terminal qualified by its project and physical board, including retained removals.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalAddress {
    pub board: BoardTarget,
    pub component: u64,
    pub terminal: String,
}

/// One accepted terminal resolved through its actual footprint's pin-to-pad mapping.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Endpoint {
    pub terminal: TerminalAddress,
    pub pad: Pad,
    pub footprint: String,
    pub position: Point,
}

/// An unavailable accepted terminal has no invented board coordinates.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MissingReason {
    Unplaced,
    MissingMapping,
    MissingPad,
}

/// An unavailable terminal remains attributable even when its schematic source was removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MissingEndpoint {
    pub terminal: TerminalAddress,
    pub reason: MissingReason,
}

/// One edge of a deterministic display tree. `net` is an index within `source`, not a persisted ID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Airwire {
    pub net: usize,
    pub from: Endpoint,
    pub to: Endpoint,
}

/// Transient display geometry derived from accepted historical membership and current placement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Ratsnest {
    pub board: BoardTarget,
    pub source: SourceCapture,
    pub lines: Vec<Airwire>,
    pub missing: Vec<MissingEndpoint>,
    pub net_count: usize,
    pub terminal_count: usize,
}

/// Uncommitted copper geometry from an active route draft, used only to recompute the routed
/// net's spanning-tree airwires live while routing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoutePreview {
    /// Preview track segments: `(layer_id, start, end, width_nm)`.
    pub segments: Vec<(Uuid, Point, Point, i64)>,
    /// Resolved corner arcs, with transient identities removed for cache equality.
    pub arcs: Vec<super::arc::ArcTrack>,
    /// Preview through-vias: `(position, diameter_nm)`.
    pub vias: Vec<(Point, i64)>,
    /// Active tip of the route (the current end of the preview path).
    pub tip: Point,
    /// Layer of the active tip, used when the route has no segment yet.
    pub tip_layer: Option<Uuid>,
}

impl RoutePreview {
    /// Replace sharp legs with their straight remainders and analytic arcs using the same
    /// radius reductions as the route painter. Generated IDs are not part of the geometry.
    pub fn round_corners(&mut self, radius_nm: i64, known: &[(usize, i64)]) {
        let tracks: Vec<_> = self
            .segments
            .iter()
            .map(|&(layer, start, end, width_nm)| super::track::Track { id: Uuid::nil(), locked: false, layer, start, end, width_nm })
            .collect();
        let rounded = super::round_corners::route::preview(&tracks, radius_nm, known);
        self.segments = rounded.segments.into_iter().flatten().map(|track| (track.layer, track.start, track.end, track.width_nm)).collect();
        self.arcs = rounded
            .arcs
            .into_iter()
            .map(|(vertex, mut arc)| {
                // Arc validation requires a non-nil identity, even for transient geometry.
                arc.id = Uuid::from_u128(vertex as u128 + 1);
                arc
            })
            .collect();
    }
}

/// Exact 129-bit squared Euclidean distance `(carry, low)` for arbitrary `i64` coordinates.
pub(super) type DistSq = (u8, u128);

/// Overflow-free squared Euclidean distance between two board points in nanometres squared.
#[inline]
pub(super) fn dist_sq(a: Point, b: Point) -> DistSq {
    let dx = a.x_nm.abs_diff(b.x_nm) as u128;
    let dy = a.y_nm.abs_diff(b.y_nm) as u128;
    let (lo, carry) = (dx * dx).overflowing_add(dy * dy);
    (u8::from(carry), lo)
}

/// Canonical island-resolved net state used by full, cooperative and live preview MST builds.
struct NetIslands {
    endpoints: Vec<Endpoint>,
    nodes: Vec<usize>,
    parent: Vec<usize>,
    rank: Vec<u8>,
    raw_to_node: BTreeMap<usize, usize>,
}

impl BoardView<'_> {
    /// Whether this board has accepted historical inputs, independently of its net count.
    pub fn has_accepted_connectivity(self) -> bool {
        self.project().board.baseline.as_ref().is_some_and(|baseline| baseline.project == self.target.project && baseline.board == self.target.board)
    }

    /// Accepted and preview trees both skip copper connectivity on a pads-only board.
    fn ratsnest_uses_copper(self) -> bool {
        !self.tracks().is_empty() || !self.vias().is_empty() || !self.arc_tracks().is_empty() || !self.zones().is_empty()
    }

    /// Match the completed connectivity used by `ratsnest` without starting a fill. Even a
    /// zero-zone fill records direct pad contacts when the board has routed copper.
    fn ratsnest_ready_fill(self) -> Option<std::sync::Arc<super::fill::Fill>> {
        if !self.ratsnest_uses_copper() {
            return None;
        }
        self.filled_zones()?.ok()
    }

    /// Resolve accepted connectivity only. Missing baselines and unsupported teardrop copper
    /// return errors instead of an apparently complete empty overlay;
    /// pending schematic edits never alter these connections before reviewed acceptance.
    /// Every resolvable net forms an exact Euclidean minimum spanning tree over its unjoined
    /// copper islands: K-1 edges for K unjoined islands, none once copper joins every terminal.
    /// Unplaced or unmapped terminals are reported separately, without phantom endpoints.
    pub fn ratsnest(self) -> Result<Ratsnest, String> {
        self.ratsnest_with_workers(super::parallel::default_worker_count())
    }

    /// Resolve copper contacts and independent nets with at most `workers` native threads.
    /// WebAssembly runs serially; output is always in accepted net order.
    pub fn ratsnest_with_workers(self, workers: usize) -> Result<Ratsnest, String> {
        self.require_no_teardrops()?;
        if !self.has_accepted_connectivity() {
            return Err("board has no accepted connectivity".into());
        }
        let copper = if self.ratsnest_uses_copper() { self.copper_with_workers(workers)? } else { super::track::Copper::default() };
        self.ratsnest_with_copper_and_workers(&copper, workers)
    }

    /// Reuse completed copper connectivity when checking the same immutable snapshot.
    pub(super) fn ratsnest_with_copper(self, copper: &super::track::Copper) -> Result<Ratsnest, String> {
        self.poll_ratsnest(copper, None)
    }

    /// Falls back to serial when there is too little work; otherwise keeps board and baseline provenance and returns results and errors in net order.
    pub(super) fn ratsnest_with_copper_and_workers(self, copper: &super::track::Copper, workers: usize) -> Result<Ratsnest, String> {
        let count = self.project().board.baseline.as_ref().map_or(0, |base| base.nets.len());
        let active = super::parallel::effective_workers(workers, count, 32);
        if active <= 1 {
            return self.ratsnest_with_copper(copper);
        }
        let nets: Vec<_> = (0..count).collect();
        // A jumper-bearing chunk can scan the full baseline to rule out cross-net groups.
        // Keep that cost to at most one scan per chunk and at most `active` chunks in total.
        let chunk = count.div_ceil(active);
        let partials = super::parallel::map_chunks(active, count, chunk, |start, end| self.poll_ratsnest(copper, Some(&nets[start..end])));
        let mut chunks = partials.into_iter();
        // Seed the aggregate from a validated chunk so board and baseline provenance stay intact.
        let Some(first) = chunks.next() else { return self.ratsnest_with_copper(copper) };
        let mut result = first?;
        for chunk in chunks {
            let chunk = chunk?;
            result.lines.extend(chunk.lines);
            result.missing.extend(chunk.missing);
            result.terminal_count += chunk.terminal_count;
        }
        Ok(result)
    }

    /// The non-cooperative build never yields; a pending poll is reported as an error, not a panic.
    fn poll_ratsnest(self, copper: &super::track::Copper, nets: Option<&[usize]>) -> Result<Ratsnest, String> {
        let mut work = std::pin::pin!(self.build_ratsnest::<false>(copper, nets));
        match work.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(result) => result,
            Poll::Pending => Err("ratsnest computation unexpectedly suspended".into()),
        }
    }

    /// Recompute exact Euclidean MST airwires for one accepted net with an uncommitted active
    /// route preview. Islands of `net` contacted by the preview's segments, arcs or vias merge live,
    /// and the active route tip acts as a live anchor on the merged island so airwires rubber-band
    /// and disappear before the route is committed. Legacy markers and unconfigured pads remain
    /// logical endpoints, but their centers are not copper contacts. On a pads-only board, start
    /// from the accepted ratsnest's empty copper seed even if the supplied presentation includes
    /// a completed fill. Other nets and authored state are untouched.
    pub fn ratsnest_live_for_net(self, copper: &super::track::Copper, net: usize, preview: &RoutePreview) -> Result<Vec<Airwire>, String> {
        self.require_no_teardrops()?;
        let board = &self.project().board;
        let baseline = board
            .baseline
            .as_ref()
            .filter(|baseline| baseline.project == self.target.project && baseline.board == self.target.board)
            .ok_or_else(|| "board has no accepted connectivity".to_owned())?;
        let Some(state) = baseline.nets.get(net) else {
            return Ok(Vec::new());
        };
        let uses_copper = self.ratsnest_uses_copper();
        let copper = if uses_copper { copper } else { &super::track::Copper::default() };
        let internal_groups = super::pad_groups::accepted_jumpers(self);
        let mut jumper_islands = BTreeMap::<usize, Vec<((u64, usize), usize)>>::new();
        for (&footprint, sets) in &internal_groups {
            let id = format!("footprint-{footprint}");
            for (group, set) in sets.iter().enumerate() {
                if set.net != net {
                    continue;
                }
                for pad in &set.pads {
                    if let Some(&island) = copper.pads.get(&(id.clone(), (*pad).to_owned())) {
                        jumper_islands.entry(set.net).or_default().push(((footprint, group), island));
                    }
                }
            }
        }
        let mut islands = build_net_islands_sync(self, state, net, copper, &internal_groups, jumper_islands.get(&net).map(Vec::as_slice));
        if islands.endpoints.len() <= 1 {
            return Ok(Vec::new());
        }

        // Build exact copper contact primitives for every preview segment and via.
        let mut preview_shapes: Vec<(Option<Uuid>, Point, Point, bool, PadContour)> =
            Vec::with_capacity(preview.segments.len() + preview.arcs.len() + preview.vias.len() + 1);
        for &(layer, start, end, width_nm) in &preview.segments {
            preview_shapes.push((Some(layer), start, end, width_nm > 0, PadContour::capsule(start, end, width_nm.max(0) as f64 / 2.0)));
        }
        for arc in &preview.arcs {
            let geometry = ArcGeometry::from_track(arc)?;
            preview_shapes.push((Some(arc.layer), arc.start, arc.end, true, PadContour::from_arc(geometry)));
        }
        for &(pos, diameter_nm) in &preview.vias {
            preview_shapes.push((None, pos, pos, diameter_nm > 0, PadContour::capsule(pos, pos, diameter_nm.max(0) as f64 / 2.0)));
        }
        if preview_shapes.is_empty() {
            preview_shapes.push((preview.tip_layer, preview.tip, preview.tip, false, PadContour::capsule(preview.tip, preview.tip, 0.0)));
        }
        let touches_any = |layers: &[Uuid], contour: &PadContour| -> bool {
            preview_shapes
                .iter()
                .any(|(layer, _, _, _, shape)| layer.is_none_or(|l| layers.contains(&l)) && super::track::linear_copper_touches(shape, contour))
        };
        let touches_all_layers =
            |contour: &PadContour| -> bool { preview_shapes.iter().any(|(_, _, _, _, shape)| super::track::linear_copper_touches(shape, contour)) };

        let mut pad_nodes = BTreeMap::<(String, String), Vec<usize>>::new();
        for (idx, endpoint) in islands.endpoints.iter().enumerate() {
            pad_nodes.entry((endpoint.footprint.clone(), endpoint.pad.number.as_str().to_owned())).or_default().push(islands.nodes[idx]);
        }

        // Without raw islands, keep unmapped jumper lands reachable through their accepted
        // terminal. They are contacts, not new endpoints; the land pass still checks layers.
        if !uses_copper {
            for (&footprint, sets) in &internal_groups {
                let id = format!("footprint-{footprint}");
                for set in sets.iter().filter(|set| set.net == net) {
                    let key = |pad: &str| (id.clone(), pad.to_owned());
                    if let Some(node) = set.pads.iter().find_map(|pad| pad_nodes.get(&key(pad))?.first().copied()) {
                        for pad in &set.pads {
                            pad_nodes.entry(key(pad)).or_insert_with(|| vec![node]);
                        }
                    }
                }
            }
        }

        let mut touched_nodes = Vec::new();
        for land in super::track::lands(self) {
            let terminal_nodes = pad_nodes.get(&land.key);
            // Non-terminal lands (for example an unmapped pad touching a routed track) can
            // belong to the routed net's copper island without being MST endpoints themselves.
            let copper_node = copper.pads.get(&land.key).and_then(|raw| islands.raw_to_node.get(raw)).copied();
            if terminal_nodes.is_none() && copper_node.is_none() {
                continue;
            }
            if touches_any(&land.layers, &land.contour()) {
                if let Some(node_list) = terminal_nodes {
                    touched_nodes.extend(node_list.iter().copied());
                }
                if let Some(node) = copper_node {
                    touched_nodes.push(node);
                }
            }
        }
        if !islands.raw_to_node.is_empty() {
            for track in self.tracks() {
                if let Some(&node) = copper.island_for(&track.id).and_then(|raw| islands.raw_to_node.get(&raw)) {
                    let contour = PadContour::capsule(track.start, track.end, track.width_nm.max(0) as f64 / 2.0);
                    if touches_any(&[track.layer], &contour) {
                        touched_nodes.push(node);
                    }
                }
            }
            for via in self.vias() {
                if let Some(&node) = copper.island_for(&via.id).and_then(|raw| islands.raw_to_node.get(&raw)) {
                    let contour = PadContour::capsule(via.at, via.at, via.diameter_nm.max(0) as f64 / 2.0);
                    let touched = via.span_layers().map_or_else(|| touches_all_layers(&contour), |layers| touches_any(&layers, &contour));
                    if touched {
                        touched_nodes.push(node);
                    }
                }
            }
            for arc in self.arc_tracks() {
                if let Some(&node) = copper.island_for(&arc.id).and_then(|raw| islands.raw_to_node.get(&raw))
                    && let Ok(geom) = ArcGeometry::from_track(arc)
                    && touches_any(&[arc.layer], &PadContour::from_arc(geom))
                {
                    touched_nodes.push(node);
                }
            }
            if let Some(fill) = self.ratsnest_ready_fill() {
                let touches_zone_island = |layer: Uuid, region: &pcbcraft_geometry::planar::Regions| -> bool {
                    preview_shapes.iter().any(|(shape_layer, start, end, has_area, shape)| {
                        if shape_layer.is_some_and(|l| l != layer) {
                            return false;
                        }
                        if region.contains([start.x_nm, start.y_nm]).ok().flatten() == Some(true)
                            || (*end != *start && region.contains([end.x_nm, end.y_nm]).ok().flatten() == Some(true))
                        {
                            return true;
                        }
                        *has_area
                            && region.may_intersect_box(shape.bounds()).unwrap_or(false)
                            && super::fill::intersects_copper(region, shape, 0).unwrap_or(false)
                    })
                };
                for (zone_idx, zone) in fill.zones.iter().enumerate() {
                    for (island_idx, island) in zone.islands.iter().enumerate() {
                        let raw = zone_island_raw(&fill, zone_idx, island_idx, &island.contacts);
                        let Some(&node) = raw.and_then(|raw| islands.raw_to_node.get(&raw)) else {
                            continue;
                        };
                        if touches_zone_island(zone.layer, &island.region) {
                            touched_nodes.push(node);
                        }
                    }
                }
            }
        }

        if let Some(&first) = touched_nodes.first() {
            for &other in &touched_nodes[1..] {
                join_islands(&mut islands.parent, &mut islands.rank, first, other);
            }
            let routed_root = find_root(&mut islands.parent, first);
            let tip_present = islands
                .endpoints
                .iter()
                .enumerate()
                .any(|(i, ep)| find_root(&mut islands.parent, islands.nodes[i]) == routed_root && ep.position == preview.tip);
            if !tip_present
                && let Some(rep) = islands
                    .endpoints
                    .iter()
                    .enumerate()
                    .find(|(i, _)| find_root(&mut islands.parent, islands.nodes[*i]) == routed_root)
                    .map(|(_, ep)| ep.clone())
            {
                let mut tip_endpoint = rep;
                tip_endpoint.position = preview.tip;
                islands.endpoints.push(tip_endpoint);
                islands.nodes.push(routed_root);
            }
        }

        let chosen = mst_edges_sync(&islands.endpoints, &islands.nodes, &mut islands.parent);
        Ok(chosen.into_iter().map(|(lo, hi)| Airwire { net, from: islands.endpoints[lo].clone(), to: islands.endpoints[hi].clone() }).collect())
    }

    /// Collect every accepted net index whose connectivity can change when `footprint` moves to
    /// `(position, rotation, bottom)`: all nets previously touching the footprint or its carried
    /// tracks (so lost contacts are detected), plus any nets whose stationary tracks, vias, arcs,
    /// pads or ready zone fills intersect the moved footprint's lands or carried tracks at the
    /// proposed pose (so newly gained contacts, such as an unmapped pad bridging two tracks, are
    /// tested by [`Self::ratsnest_live_for_moved_footprint`]).
    pub fn ratsnest_moved_footprint_nets(
        self,
        copper: &super::track::Copper,
        footprint: &str,
        position: Point,
        rotation: u16,
        bottom: bool,
    ) -> Result<Vec<usize>, String> {
        self.require_no_teardrops()?;
        let board = &self.project().board;
        let baseline = board
            .baseline
            .as_ref()
            .filter(|baseline| baseline.project == self.target.project && baseline.board == self.target.board)
            .ok_or_else(|| "board has no accepted connectivity".to_owned())?;
        let moved_number = crate::schematic::wiring::parse_id(footprint, "footprint-");
        let mut next = self.project().clone();
        if let Some(number) = moved_number {
            let next_board = std::sync::Arc::make_mut(&mut next.board);
            if let Ok(index) = next_board.footprints.binary_search_by_key(&number, |f| f.id) {
                let fp = &mut next_board.footprints[index];
                (fp.x_nm, fp.y_nm, fp.rotation, fp.bottom) = (position.x_nm, position.y_nm, rotation, bottom);
            }
        }
        let after = next.board_view(self.target).ok_or_else(|| "board is unavailable".to_owned())?;
        let carried = if self.tracks().is_empty() {
            Vec::new()
        } else {
            super::track::carry(self, after, &BTreeSet::from([footprint.to_owned()])).map_err(str::to_owned)?
        };
        carried.iter().try_for_each(super::track::Track::validate)?;
        let moved_lands =
            moved_number.map(|number| super::track::lands_from_footprints(after.footprints_where(|f| f.id == number))).unwrap_or_default();
        moved_lands.iter().try_for_each(super::track::Land::validate_material)?;
        let mut moved_boxes: Vec<[f64; 4]> = moved_lands.iter().map(|land| land.contour().bounds()).collect();
        moved_boxes.extend(carried.iter().map(track_bounds));
        let near_moved = |b: [f64; 4]| moved_boxes.iter().any(|&m| boxes_overlap(b, m));

        let mut touched_raw = BTreeSet::new();
        // Keep pre-move copper islands on the moved footprint's pads so lost contacts stay covered.
        for ((fp_id, _), &raw) in &copper.pads {
            if fp_id == footprint {
                touched_raw.insert(raw);
            }
        }
        for track in &carried {
            if let Some(raw) = copper.island_for(&track.id) {
                touched_raw.insert(raw);
            }
        }
        let mut nearby_pads = BTreeSet::new();
        if !moved_boxes.is_empty() {
            for track in self.tracks() {
                if near_moved(track_bounds(track))
                    && let Some(raw) = copper.island_for(&track.id)
                {
                    touched_raw.insert(raw);
                }
            }
            for via in self.vias() {
                if near_moved(via_bounds(via))
                    && let Some(raw) = copper.island_for(&via.id)
                {
                    touched_raw.insert(raw);
                }
            }
            for arc in self.arc_tracks() {
                if ArcGeometry::from_track(arc).ok().map(|geom| PadContour::from_arc(geom).bounds()).is_some_and(near_moved)
                    && let Some(raw) = copper.island_for(&arc.id)
                {
                    touched_raw.insert(raw);
                }
            }
            let ready = self.ratsnest_ready_fill();
            // The ready-fill rebuild joins direct pad contacts even far from the pour. Without
            // it, only carried tracks can make new contact with stationary pads. The rebuild
            // checks actual layers and contours; these boxes only select candidate nets.
            if ready.is_some() || !carried.is_empty() {
                for land in super::track::lands(self) {
                    if land.key.0 != footprint && near_moved(land.contour().bounds()) {
                        if let Some(&raw) = copper.pads.get(&land.key) {
                            touched_raw.insert(raw);
                        }
                        nearby_pads.insert(land.key);
                    }
                }
            }
            if let Some(fill) = ready {
                for (zone_idx, zone) in fill.zones.iter().enumerate() {
                    for (island_idx, island) in zone.islands.iter().enumerate() {
                        if moved_boxes.iter().any(|&b| island.region.may_intersect_box(b).unwrap_or(false))
                            && let Some(raw) = zone_island_raw(&fill, zone_idx, island_idx, &island.contacts)
                        {
                            touched_raw.insert(raw);
                        }
                    }
                }
            }
        }

        let mut affected = BTreeSet::new();
        for (net_idx, state) in baseline.nets.iter().enumerate() {
            'terminals: for key in &state.terminals {
                let Some(&idx) = board.by_component.get(&key.component) else { continue };
                let Some(fp) = board.footprints.get(idx) else { continue };
                if Some(fp.id) == moved_number {
                    affected.insert(net_idx);
                    break 'terminals;
                }
                if !touched_raw.is_empty() || !nearby_pads.is_empty() {
                    let fp_id = format!("footprint-{}", fp.id);
                    for number in fp.pads_for(&key.terminal) {
                        let pad_key = (fp_id.clone(), number.as_str().to_owned());
                        if nearby_pads.contains(&pad_key) || copper.pads.get(&pad_key).is_some_and(|raw| touched_raw.contains(raw)) {
                            affected.insert(net_idx);
                            break 'terminals;
                        }
                    }
                }
            }
        }
        if !touched_raw.is_empty() || !nearby_pads.is_empty() || moved_number.is_some() {
            for (&fp, sets) in &super::pad_groups::accepted_jumpers(self) {
                let fp_id = format!("footprint-{fp}");
                for set in sets {
                    if affected.contains(&set.net) {
                        continue;
                    }
                    if Some(fp) == moved_number
                        || set.pads.iter().any(|pad| {
                            let pad_key = (fp_id.clone(), (*pad).to_owned());
                            nearby_pads.contains(&pad_key) || copper.pads.get(&pad_key).is_some_and(|raw| touched_raw.contains(raw))
                        })
                    {
                        affected.insert(set.net);
                    }
                }
            }
        }
        Ok(affected.into_iter().collect())
    }

    /// Recompute exact Euclidean MST airwires for the given accepted nets while a footprint is
    /// previewed at a new pose `(position, rotation, bottom)`, resolving copper islands with the
    /// same attached-track carry rules as commit so flips off-layer, vias in pad, crossing tracks
    /// and new copper contacts update live before commit. Zone fills are not repoured during a
    /// drag preview.
    pub fn ratsnest_live_for_moved_footprint(
        self,
        copper: &super::track::Copper,
        nets: &[usize],
        footprint: &str,
        position: Point,
        rotation: u16,
        bottom: bool,
    ) -> Result<Vec<Airwire>, String> {
        self.require_no_teardrops()?;
        let board = &self.project().board;
        let baseline = board
            .baseline
            .as_ref()
            .filter(|baseline| baseline.project == self.target.project && baseline.board == self.target.board)
            .ok_or_else(|| "board has no accepted connectivity".to_owned())?;
        if nets.is_empty() {
            return Ok(Vec::new());
        }
        let moved_number = crate::schematic::wiring::parse_id(footprint, "footprint-");
        let mut next = self.project().clone();
        if let Some(number) = moved_number {
            let next_board = std::sync::Arc::make_mut(&mut next.board);
            if let Ok(index) = next_board.footprints.binary_search_by_key(&number, |f| f.id) {
                let fp = &mut next_board.footprints[index];
                (fp.x_nm, fp.y_nm, fp.rotation, fp.bottom) = (position.x_nm, position.y_nm, rotation, bottom);
            }
        }
        let after = next.board_view(self.target).ok_or_else(|| "board is unavailable".to_owned())?;
        let carried = if self.tracks().is_empty() {
            Vec::new()
        } else {
            super::track::carry(self, after, &BTreeSet::from([footprint.to_owned()])).map_err(str::to_owned)?
        };
        carried.iter().try_for_each(super::track::Track::validate)?;
        let moved_copper = if let Some(fill) = self.ratsnest_ready_fill() {
            let tracks = &mut std::sync::Arc::make_mut(&mut next.board).tracks;
            for track in carried {
                let index = tracks.binary_search_by_key(&track.id, |t| t.id).map_err(|_| "missing carried track")?;
                tracks[index] = track;
            }
            super::fill::preview_copper(next.board_view(self.target).ok_or("board is unavailable")?, &fill)?
        } else if self.tracks().is_empty() && self.vias().is_empty() && self.arc_tracks().is_empty() {
            super::track::Copper::default()
        } else {
            let carried_by_id: BTreeMap<Uuid, super::track::Track> = carried.into_iter().map(|t| (t.id, t)).collect();
            let mut net_fp_ids = BTreeSet::new();
            if let Some(number) = moved_number {
                net_fp_ids.insert(number);
            }
            for &net in nets {
                if let Some(state) = baseline.nets.get(net) {
                    for key in &state.terminals {
                        if let Some(&idx) = board.by_component.get(&key.component)
                            && let Some(fp) = board.footprints.get(idx)
                        {
                            net_fp_ids.insert(fp.id);
                        }
                    }
                }
            }
            let mut net_lands = super::track::lands_from_footprints(after.footprints_where(|f| net_fp_ids.contains(&f.id)));
            net_lands.iter().try_for_each(super::track::Land::validate_material)?;
            let mut moved_boxes: Vec<[f64; 4]> =
                net_lands.iter().filter(|land| land.key.0 == footprint).map(|land| land.contour().bounds()).collect();
            for t in carried_by_id.values() {
                moved_boxes.push(track_bounds(t));
            }
            let near_moved = |b: [f64; 4]| moved_boxes.iter().any(|&m| boxes_overlap(b, m));
            let mut relevant_raw = BTreeSet::new();
            for land in &net_lands {
                if let Some(&raw) = copper.pads.get(&land.key) {
                    relevant_raw.insert(raw);
                }
            }
            for t in self.tracks() {
                if (carried_by_id.contains_key(&t.id) || near_moved(track_bounds(t)))
                    && let Some(raw) = copper.island_for(&t.id)
                {
                    relevant_raw.insert(raw);
                }
            }
            for v in self.vias() {
                if near_moved(via_bounds(v))
                    && let Some(raw) = copper.island_for(&v.id)
                {
                    relevant_raw.insert(raw);
                }
            }
            let arc_bounds: Vec<Option<[f64; 4]>> =
                self.arc_tracks().iter().map(|a| ArcGeometry::from_track(a).ok().map(|g| PadContour::from_arc(g).bounds())).collect();
            for (a, bounds) in self.arc_tracks().iter().zip(&arc_bounds) {
                if bounds.is_some_and(near_moved)
                    && let Some(raw) = copper.island_for(&a.id)
                {
                    relevant_raw.insert(raw);
                }
            }
            // A stretched track can reach a stationary land whose old island contained
            // none of the selected copper. Seed that island without adding terminals.
            if !carried_by_id.is_empty() {
                for land in super::track::lands(self) {
                    if land.key.0 != footprint
                        && near_moved(land.contour().bounds())
                        && let Some(&raw) = copper.pads.get(&land.key)
                    {
                        relevant_raw.insert(raw);
                    }
                }
            }
            // An unmapped stationary land may bridge two routed items. Use the old island
            // only to select inputs: the new geometry decides whether the bridge survives.
            let bridges: BTreeSet<_> = copper
                .pads
                .iter()
                .filter(|(_, raw)| relevant_raw.contains(*raw))
                .filter_map(|((id, _), _)| crate::schematic::wiring::parse_id(id, "footprint-"))
                .filter(|id| !net_fp_ids.contains(id))
                .collect();
            if !bridges.is_empty() {
                let extra = super::track::lands_from_footprints(after.footprints_where(|f| bridges.contains(&f.id)));
                extra.iter().try_for_each(super::track::Land::validate_material)?;
                net_lands.extend(extra.into_iter().filter(|land| copper.pads.get(&land.key).is_some_and(|raw| relevant_raw.contains(raw))));
            }
            let net_tracks: Vec<super::track::Track> = self
                .tracks()
                .iter()
                .filter_map(|t| {
                    if let Some(moved_t) = carried_by_id.get(&t.id) {
                        Some(moved_t.clone())
                    } else if copper.island_for(&t.id).is_some_and(|raw| relevant_raw.contains(&raw)) || near_moved(track_bounds(t)) {
                        Some(t.clone())
                    } else {
                        None
                    }
                })
                .collect();
            let net_vias: Vec<super::track::Via> = self
                .vias()
                .iter()
                .filter(|v| copper.island_for(&v.id).is_some_and(|raw| relevant_raw.contains(&raw)) || near_moved(via_bounds(v)))
                .cloned()
                .collect();
            let net_arcs: Vec<super::arc::ArcTrack> = self
                .arc_tracks()
                .iter()
                .zip(&arc_bounds)
                .filter(|(a, bounds)| copper.island_for(&a.id).is_some_and(|raw| relevant_raw.contains(&raw)) || bounds.is_some_and(near_moved))
                .map(|(a, _)| a.clone())
                .collect();
            let items = super::track::CopperItems { lands: &net_lands, tracks: &net_tracks, vias: &net_vias, arcs: &net_arcs };
            super::track::islands_with_arcs(items)?.0
        };
        let after = next.board_view(self.target).ok_or("board is unavailable")?;
        let internal_groups = super::pad_groups::accepted_jumpers(after);
        let mut jumper_islands = BTreeMap::<usize, Vec<((u64, usize), usize)>>::new();
        for (&fp, sets) in &internal_groups {
            let id = format!("footprint-{fp}");
            for (group, set) in sets.iter().enumerate() {
                if !nets.contains(&set.net) {
                    continue;
                }
                for pad in &set.pads {
                    if let Some(&island) = moved_copper.pads.get(&(id.clone(), (*pad).to_owned())) {
                        jumper_islands.entry(set.net).or_default().push(((fp, group), island));
                    }
                }
            }
        }
        let after_baseline = after.project().board.baseline.as_ref().ok_or_else(|| "board has no accepted connectivity".to_owned())?;
        let mut lines = Vec::new();
        for &net in nets {
            let Some(state) = after_baseline.nets.get(net) else { continue };
            let mut islands = build_net_islands_sync(after, state, net, &moved_copper, &internal_groups, jumper_islands.get(&net).map(Vec::as_slice));
            let chosen = mst_edges_sync(&islands.endpoints, &islands.nodes, &mut islands.parent);
            for (lo, hi) in chosen {
                lines.push(Airwire { net, from: islands.endpoints[lo].clone(), to: islands.endpoints[hi].clone() });
            }
        }
        Ok(lines)
    }

    /// Share display ordering and membership, yielding during published unroute preparation.
    /// `nets` selects accepted net indices in increasing order; each selected net keeps the
    /// complete membership and display order it has in the full build. Others cost nothing.
    pub(super) async fn build_ratsnest<const COOPERATIVE: bool>(
        self,
        copper: &super::track::Copper,
        nets: Option<&[usize]>,
    ) -> Result<Ratsnest, String> {
        self.require_no_teardrops()?;
        let board = &self.project().board;
        let baseline = board
            .baseline
            .as_ref()
            .filter(|baseline| baseline.project == self.target.project && baseline.board == self.target.board)
            .ok_or_else(|| "board has no accepted connectivity".to_owned())?;
        let mut result = Ratsnest {
            board: self.target,
            source: baseline.source.clone(),
            lines: Vec::new(),
            missing: Vec::new(),
            net_count: baseline.nets.len(),
            terminal_count: 0,
        };
        let internal_groups = match nets {
            Some(nets) => super::pad_groups::accepted_jumpers_for_nets::<COOPERATIVE>(self, nets).await,
            None => super::pad_groups::accepted_jumpers(self),
        };
        let mut jumper_islands = BTreeMap::<_, Vec<_>>::new();
        for (&footprint, sets) in &internal_groups {
            let id = format!("footprint-{footprint}");
            for (group, set) in sets.iter().enumerate() {
                for pad in &set.pads {
                    if COOPERATIVE {
                        yield_unit().await;
                    }
                    if let Some(&island) = copper.pads.get(&(id.clone(), (*pad).to_owned())) {
                        jumper_islands.entry(set.net).or_default().push(((footprint, group), island));
                    }
                }
            }
        }
        let selected = nets.map_or(baseline.nets.len(), <[usize]>::len);
        for position in 0..selected {
            if COOPERATIVE {
                yield_unit().await;
            }
            let net = nets.map_or(position, |nets| nets[position]);
            let Some(state) = baseline.nets.get(net) else { continue };
            let mut endpoints = Vec::with_capacity(state.terminals.len());
            let mut ordered = BTreeMap::new();
            result.terminal_count += state.terminals.len();
            for key in &state.terminals {
                if COOPERATIVE {
                    yield_unit().await;
                }
                #[cfg(test)]
                TERMINALS_BUILT.with(|built| built.set(built.get() + 1));
                let terminal = TerminalAddress { board: self.target, component: key.component, terminal: key.terminal.clone() };
                let resolution = (|| {
                    let footprint =
                        board.by_component.get(&key.component).and_then(|index| board.footprints.get(*index)).ok_or(MissingReason::Unplaced)?;
                    let numbers = footprint.pads_for(&key.terminal);
                    if numbers.is_empty() {
                        return Err(MissingReason::MissingMapping);
                    }
                    numbers
                        .into_iter()
                        .map(|number| {
                            let position = footprint.pad_position(number, board).ok_or(MissingReason::MissingPad)?;
                            let pad = Pad { board: Some(self.target.board), footprint: footprint.id, number };
                            Ok(Endpoint { terminal: terminal.clone(), pad, footprint: format!("footprint-{}", footprint.id), position })
                        })
                        .collect::<Result<Vec<_>, _>>()
                })();
                match resolution {
                    Ok(resolved) if COOPERATIVE => {
                        for endpoint in resolved {
                            yield_unit().await;
                            let Point { x_nm, y_nm } = endpoint.position;
                            // The ordinal preserves the synchronous stable sort's tie order.
                            ordered.insert((x_nm, y_nm, endpoint.terminal.component, endpoint.terminal.terminal.clone(), ordered.len()), endpoint);
                        }
                    }
                    Ok(resolved) => endpoints.extend(resolved),
                    Err(reason) => result.missing.push(MissingEndpoint { terminal, reason }),
                }
            }
            if COOPERATIVE {
                for endpoint in ordered.into_values() {
                    yield_unit().await;
                    endpoints.push(endpoint);
                }
            } else {
                endpoints.sort_by(|a, b| {
                    (a.position.x_nm, a.position.y_nm, a.terminal.component, &a.terminal.terminal).cmp(&(
                        b.position.x_nm,
                        b.position.y_nm,
                        b.terminal.component,
                        &b.terminal.terminal,
                    ))
                });
            }
            // Untracked terminals get their own island past every copper island index.
            let mut compact = BTreeMap::new();
            let mut parent = Vec::new();
            let mut rank = Vec::new();
            let mut nodes = Vec::with_capacity(endpoints.len());
            let mut internal_nodes = BTreeMap::new();
            for &(group, island) in jumper_islands.get(&net).into_iter().flatten() {
                if COOPERATIVE {
                    yield_unit().await;
                }
                let node = *compact.entry(island).or_insert_with(|| {
                    let next = parent.len();
                    parent.push(next);
                    rank.push(0_u8);
                    next
                });
                let first = *internal_nodes.entry(group).or_insert(node);
                join_islands(&mut parent, &mut rank, first, node);
            }
            for (index, endpoint) in endpoints.iter().enumerate() {
                if COOPERATIVE {
                    yield_unit().await;
                }
                let raw =
                    copper.pads.get(&(endpoint.footprint.clone(), endpoint.pad.number.as_str().to_owned())).copied().unwrap_or(usize::MAX - index);
                let node = *compact.entry(raw).or_insert_with(|| {
                    let next = parent.len();
                    parent.push(next);
                    rank.push(0_u8);
                    next
                });
                nodes.push(node);
                if let Some(sets) = internal_groups.get(&endpoint.pad.footprint) {
                    for (group, _) in sets.iter().enumerate().filter(|(_, set)| set.net == net && set.pads.contains(endpoint.pad.number.as_str())) {
                        let first = *internal_nodes.entry((endpoint.pad.footprint, group)).or_insert(node);
                        join_islands(&mut parent, &mut rank, first, node);
                    }
                }
            }
            let chosen = mst_edges::<COOPERATIVE>(&endpoints, &nodes, &mut parent).await;
            for (lo, hi) in chosen {
                if COOPERATIVE {
                    yield_unit().await;
                }
                result.lines.push(Airwire { net, from: endpoints[lo].clone(), to: endpoints[hi].clone() });
            }
        }
        Ok(result)
    }
}

/// Build sorted endpoints and Union-Find islands for one accepted net synchronously.
fn build_net_islands_sync(
    view: BoardView<'_>,
    state: &super::update::NetState,
    net: usize,
    copper: &super::track::Copper,
    internal_groups: &BTreeMap<u64, Vec<super::pad_groups::JumperSet<'_>>>,
    jumper_islands: Option<&[((u64, usize), usize)]>,
) -> NetIslands {
    let board = &view.project().board;
    let mut endpoints = Vec::with_capacity(state.terminals.len());
    for key in &state.terminals {
        let terminal = TerminalAddress { board: view.target, component: key.component, terminal: key.terminal.clone() };
        let Some(footprint) = board.by_component.get(&key.component).and_then(|index| board.footprints.get(*index)) else {
            continue;
        };
        let numbers = footprint.pads_for(&key.terminal);
        if numbers.is_empty() {
            continue;
        }
        let fp_id = format!("footprint-{}", footprint.id);
        let mut resolved = Vec::with_capacity(numbers.len());
        let mut complete = true;
        for number in numbers {
            let Some(position) = footprint.pad_position(number, board) else {
                complete = false;
                break;
            };
            let pad = Pad { board: Some(view.target.board), footprint: footprint.id, number };
            resolved.push(Endpoint { terminal: terminal.clone(), pad, footprint: fp_id.clone(), position });
        }
        if complete {
            endpoints.extend(resolved);
        }
    }
    endpoints.sort_by(|a, b| {
        (a.position.x_nm, a.position.y_nm, a.terminal.component, &a.terminal.terminal).cmp(&(
            b.position.x_nm,
            b.position.y_nm,
            b.terminal.component,
            &b.terminal.terminal,
        ))
    });
    let mut compact = BTreeMap::new();
    let mut parent = Vec::new();
    let mut rank = Vec::new();
    let mut nodes = Vec::with_capacity(endpoints.len());
    let mut internal_nodes = BTreeMap::new();
    for &(group, island) in jumper_islands.into_iter().flatten() {
        let node = *compact.entry(island).or_insert_with(|| {
            let next = parent.len();
            parent.push(next);
            rank.push(0_u8);
            next
        });
        let first = *internal_nodes.entry(group).or_insert(node);
        join_islands(&mut parent, &mut rank, first, node);
    }
    for (index, endpoint) in endpoints.iter().enumerate() {
        let raw = copper.pads.get(&(endpoint.footprint.clone(), endpoint.pad.number.as_str().to_owned())).copied().unwrap_or(usize::MAX - index);
        let node = *compact.entry(raw).or_insert_with(|| {
            let next = parent.len();
            parent.push(next);
            rank.push(0_u8);
            next
        });
        nodes.push(node);
        if let Some(sets) = internal_groups.get(&endpoint.pad.footprint) {
            for (group, _) in sets.iter().enumerate().filter(|(_, set)| set.net == net && set.pads.contains(endpoint.pad.number.as_str())) {
                let first = *internal_nodes.entry((endpoint.pad.footprint, group)).or_insert(node);
                join_islands(&mut parent, &mut rank, first, node);
            }
        }
    }
    NetIslands { endpoints, nodes, parent, rank, raw_to_node: compact }
}

/// Synchronous wrapper around [`mst_edges`] for live preview paths.
fn mst_edges_sync(endpoints: &[Endpoint], nodes: &[usize], parent: &mut [usize]) -> Vec<(usize, usize)> {
    let mut work = std::pin::pin!(mst_edges::<false>(endpoints, nodes, parent));
    match work.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
        Poll::Ready(edges) => edges,
        Poll::Pending => Vec::new(),
    }
}

/// Exact Euclidean minimum spanning tree over unjoined copper islands using Prim's algorithm.
///
/// Candidate edges are totally ordered by `(dist_sq(from, to), min(u, v), max(u, v))`, so the
/// spanning tree is unique and identical between synchronous and cooperative execution. Every
/// returned edge has `lo < hi` and the output is sorted in ascending `(lo, hi)` order.
async fn mst_edges<const COOPERATIVE: bool>(endpoints: &[Endpoint], nodes: &[usize], parent: &mut [usize]) -> Vec<(usize, usize)> {
    let n = endpoints.len();
    if n <= 1 {
        return Vec::new();
    }
    let mut root_to_island = BTreeMap::new();
    let mut island_of = Vec::with_capacity(n);
    let mut island_members: Vec<Vec<usize>> = Vec::new();
    for (idx, &node) in nodes.iter().enumerate() {
        if COOPERATIVE {
            yield_unit().await;
        }
        let root = find_root(parent, node);
        let island = *root_to_island.entry(root).or_insert_with(|| {
            let id = island_members.len();
            island_members.push(Vec::new());
            id
        });
        island_of.push(island);
        island_members[island].push(idx);
    }
    let k = island_members.len();
    if k <= 1 {
        return Vec::new();
    }

    let mut best: Vec<Option<(DistSq, usize, usize)>> = vec![None; n];
    let mut visited_island = vec![false; k];
    visited_island[0] = true;
    let mut remaining = Vec::with_capacity(n);
    for (idx, &isl) in island_of.iter().enumerate() {
        if COOPERATIVE {
            yield_unit().await;
        }
        if isl != 0 {
            remaining.push(idx);
        }
    }
    for &u in &island_members[0] {
        let pu = endpoints[u].position;
        for &v in &remaining {
            if COOPERATIVE {
                yield_unit().await;
            }
            let (lo, hi) = if u < v { (u, v) } else { (v, u) };
            let cand = (dist_sq(pu, endpoints[v].position), lo, hi);
            if best[v].is_none_or(|cur| cand < cur) {
                best[v] = Some(cand);
            }
        }
    }

    let mut chosen_sync = if COOPERATIVE { Vec::new() } else { Vec::with_capacity(k - 1) };
    let mut chosen_coop = BTreeSet::new();
    for _ in 1..k {
        let mut pick: Option<(DistSq, usize, usize, usize)> = None;
        for &v in &remaining {
            if COOPERATIVE {
                yield_unit().await;
            }
            if let Some((d, lo, hi)) = best[v]
                && pick.is_none_or(|(pd, plo, phi, _)| (d, lo, hi) < (pd, plo, phi))
            {
                pick = Some((d, lo, hi, v));
            }
        }
        let Some((_, lo, hi, v)) = pick else { break };
        if COOPERATIVE {
            chosen_coop.insert((lo, hi));
        } else {
            chosen_sync.push((lo, hi));
        }
        let new_island = island_of[v];
        visited_island[new_island] = true;

        let mut write = 0;
        for read in 0..remaining.len() {
            if COOPERATIVE {
                yield_unit().await;
            }
            let idx = remaining[read];
            if !visited_island[island_of[idx]] {
                remaining[write] = idx;
                write += 1;
            }
        }
        remaining.truncate(write);

        for &u in &island_members[new_island] {
            let pu = endpoints[u].position;
            for &w in &remaining {
                if COOPERATIVE {
                    yield_unit().await;
                }
                let (elo, ehi) = if u < w { (u, w) } else { (w, u) };
                let cand = (dist_sq(pu, endpoints[w].position), elo, ehi);
                if best[w].is_none_or(|cur| cand < cur) {
                    best[w] = Some(cand);
                }
            }
        }
    }

    if COOPERATIVE {
        let mut out = Vec::with_capacity(chosen_coop.len());
        for edge in chosen_coop {
            yield_unit().await;
            out.push(edge);
        }
        out
    } else {
        chosen_sync.sort_unstable();
        chosen_sync
    }
}

/// Join may resolve either a proven internal connection or a displayed airwire.
fn join_islands(parent: &mut [usize], rank: &mut [u8], left: usize, right: usize) -> bool {
    let a = find_root(parent, left);
    let b = find_root(parent, right);
    if a == b {
        return false;
    }
    let (ra, rb) = (rank.get(a).copied().unwrap_or(0), rank.get(b).copied().unwrap_or(0));
    if ra < rb {
        if let Some(slot) = parent.get_mut(a) {
            *slot = b;
        }
    } else {
        if let Some(slot) = parent.get_mut(b) {
            *slot = a;
        }
        if ra == rb
            && let Some(slot) = rank.get_mut(a)
        {
            *slot = ra.saturating_add(1);
        }
    }
    true
}

/// Resolve a disjoint-set root with path halving and checked indexing.
fn find_root(parent: &mut [usize], mut node: usize) -> usize {
    while let Some(&next) = parent.get(node) {
        if next == node {
            break;
        }
        if let Some(&grand) = parent.get(next) {
            if let Some(slot) = parent.get_mut(node) {
                *slot = grand;
            }
            node = grand;
        } else {
            node = next;
        }
    }
    node
}

/// Axis-aligned bounding box of a straight copper track segment including its half-width.
fn track_bounds(t: &super::track::Track) -> [f64; 4] {
    let half = t.width_nm.max(0) as f64 / 2.0;
    [
        t.start.x_nm.min(t.end.x_nm) as f64 - half,
        t.start.y_nm.min(t.end.y_nm) as f64 - half,
        t.start.x_nm.max(t.end.x_nm) as f64 + half,
        t.start.y_nm.max(t.end.y_nm) as f64 + half,
    ]
}

/// Axis-aligned bounding box of a through-via annular ring.
fn via_bounds(v: &super::track::Via) -> [f64; 4] {
    let r = v.diameter_nm.max(0) as f64 / 2.0;
    [v.at.x_nm as f64 - r, v.at.y_nm as f64 - r, v.at.x_nm as f64 + r, v.at.y_nm as f64 + r]
}

/// Whether two `[min_x, min_y, max_x, max_y]` bounding boxes overlap or touch.
fn boxes_overlap(a: [f64; 4], b: [f64; 4]) -> bool {
    a[0] <= b[2] && b[0] <= a[2] && a[1] <= b[3] && b[1] <= a[3]
}

/// Resolve the raw copper island index of one retained zone fill island, returning `None` for
/// floating islands with no copper contact.
fn zone_island_raw(fill: &super::fill::Fill, zone_idx: usize, island_idx: usize, contacts: &[usize]) -> Option<usize> {
    match fill.island_component(zone_idx, island_idx) {
        Some(super::fill::IslandComponent::Copper(raw)) => Some(raw),
        Some(super::fill::IslandComponent::Floating(_)) => None,
        None => contacts.iter().find_map(|obj| fill.members.iter().position(|nodes| nodes.binary_search(obj).is_ok())),
    }
}

#[cfg(test)]
pub(crate) mod tests;
