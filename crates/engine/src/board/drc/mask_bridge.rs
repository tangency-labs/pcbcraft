//! Check whether one solder-mask opening, or merged openings on the same face, exposes copper of
//! two or more different nets.

use super::{BoardView, Contour, Findings, Kind, Point, ShortNet, Violation, mask::TOUCH_NM, midpoint, silkscreen};
use crate::board::{
    arc::geometry::CONTACT_TOLERANCE_NM,
    clearance::{BoardGeometry, ObjectKind, index::Tree, near_bounds},
    fabrication::aperture_copper_faces,
    fill::Fill,
    update::TerminalKey,
};
use geo_index::rtree::RTreeIndex;
use pcbcraft_geometry::planar::{Operation, Regions};
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    sync::Arc,
};
use uuid::Uuid;

/// One plotted solder-mask opening contour on a single board face.
struct Opening {
    shape: silkscreen::Shape,
    /// Center of the opening's bounding box, used for canonical marker placement.
    center: Point,
    tie_group: Option<usize>,
    /// Artwork left outside overlapping tie apertures. None means no clipping was needed.
    outside: Option<Regions>,
}

impl Opening {
    fn new(shape: silkscreen::Shape, geometry: &BoardGeometry) -> Self {
        let [x0, y0, x1, y1] = shape.contour.bounds();
        let center = Point { x_nm: ((x0 + x1) * 0.5).round() as i64, y_nm: ((y0 + y1) * 0.5).round() as i64 };
        let tie_group = geometry.net_tie_group(&shape.item).map(|(group, _)| group);
        Self { shape, center, tie_group, outside: None }
    }

    fn material(&self) -> pcbcraft_geometry::Result<Regions> {
        let contour = self.contour();
        if let Some(region) = contour.resolved_regions() {
            Ok(region.clone())
        } else if let Some(arc) = contour.arc_geometry() {
            arc.stroke_regions(0.0)
        } else {
            contour.planar_region(|p| [p.x_nm, p.y_nm], 0)
        }
    }

    fn excluding(&self, pad: &Self) -> pcbcraft_geometry::Result<Regions> {
        let aperture = pad.material()?;
        match &self.outside {
            Some(rest) if rest.is_empty() => Ok(rest.clone()),
            Some(rest) => rest.boolean(&aperture, Operation::Difference),
            None => self.material()?.boolean(&aperture, Operation::Difference),
        }
    }

    /// Called only for known contacts. Never exempt a contact we cannot measure.
    fn exposes_outside(&self, gap: impl FnOnce(&Regions) -> pcbcraft_geometry::Result<Option<f64>>) -> bool {
        if self.tie_group.is_some() {
            return false;
        }
        let Some(rest) = &self.outside else { return true };
        !rest.is_empty() && !matches!(gap(rest), Ok(Some(distance)) if distance > CONTACT_TOLERANCE_NM)
    }

    fn item(&self) -> &Arc<str> {
        &self.shape.item
    }

    fn contour(&self) -> &Contour {
        &self.shape.contour
    }
}

/// One outer-layer single-net copper item from [`BoardGeometry`].
struct CopperEntry {
    geom_index: usize,
    net: usize,
    /// Valid placed net-tie group owning this pad, when applicable.
    tie_group: Option<usize>,
}

/// One outer-layer filled zone island belonging to a resolved net.
struct ZoneEntry {
    zone_index: usize,
    island_index: usize,
    net: usize,
    item: Arc<str>,
}

/// Disjoint-set union over openings on one face.
struct Dsu {
    parent: Vec<usize>,
    rank: Vec<u8>,
}

impl Dsu {
    fn new(len: usize) -> Self {
        Self { parent: (0..len).collect(), rank: vec![0; len] }
    }

    fn find(&mut self, mut node: usize) -> usize {
        while self.parent[node] != node {
            self.parent[node] = self.parent[self.parent[node]];
            node = self.parent[node];
        }
        node
    }

    fn union(&mut self, a: usize, b: usize) {
        let (ra, rb) = (self.find(a), self.find(b));
        if ra == rb {
            return;
        }
        match self.rank[ra].cmp(&self.rank[rb]) {
            std::cmp::Ordering::Less => self.parent[ra] = rb,
            std::cmp::Ordering::Greater => self.parent[rb] = ra,
            std::cmp::Ordering::Equal => {
                self.parent[rb] = ra;
                self.rank[ra] = self.rank[ra].saturating_add(1);
            }
        }
    }
}

/// Depth-first query, retaining only the remaining siblings at each level. As in
/// clearance::index, packed ranges use coordinate offsets, not box numbers.
struct CandidateCursor {
    stack: Vec<Range<usize>>,
    #[cfg(test)]
    visits: usize,
}

impl CandidateCursor {
    fn new(tree: &Tree) -> Self {
        let range = match tree {
            Tree::Linear(items) => 0..items.len(),
            Tree::Packed(tree) => tree.boxes().len() - 4..tree.boxes().len(),
        };
        Self {
            stack: std::iter::once(range).collect(),
            #[cfg(test)]
            visits: 0,
        }
    }

    /// Charge one unit even for a rejected box, an internal node or an empty tree.
    fn visit(&mut self, tree: &Tree, bounds: [f64; 4], clearance: f64, remaining: &mut usize) -> Option<usize> {
        *remaining -= 1;
        #[cfg(test)]
        {
            self.visits += 1;
        }
        let range = self.stack.last_mut()?;
        let pos = range.start;
        range.start += match tree {
            Tree::Linear(_) => 1,
            Tree::Packed(_) => 4,
        };
        if Range::is_empty(range) {
            self.stack.pop();
        }
        match tree {
            Tree::Linear(items) => near_bounds(bounds, *items.get(pos)?, clearance).then_some(pos),
            Tree::Packed(tree) => {
                let boxes = tree.boxes();
                let item = [boxes[pos], boxes[pos + 1], boxes[pos + 2], boxes[pos + 3]];
                if !near_bounds(bounds, item, clearance) {
                    return None;
                }
                let index = tree.indices().get(pos / 4);
                if pos < tree.num_items() as usize * 4 {
                    return Some(index);
                }
                let levels = tree.level_bounds();
                let end = levels[levels.partition_point(|&end| end <= index)];
                self.stack.push(index..end.min(index + usize::from(tree.node_size()) * 4));
                None
            }
        }
    }
}

/// Net exposure recorded for one merged opening component.
#[derive(Default)]
struct NetExposure {
    /// Canonical representative opening `(item, x, y)` exposing this net, for deterministic markers.
    anchor: Option<(Arc<str>, i64, i64)>,
    /// Exposed pad item names belonging to this net, resolved to terminals only when reporting.
    pads: BTreeSet<String>,
}

impl NetExposure {
    fn record(&mut self, opening: &Opening, pad_name: Option<&str>) {
        let key = (Arc::clone(opening.item()), opening.center.x_nm, opening.center.y_nm);
        if self.anchor.as_ref().is_none_or(|current| key < *current) {
            self.anchor = Some(key);
        }
        if let Some(name) = pad_name {
            self.pads.insert(name.to_owned());
        }
    }
}

/// Accumulated exposure across one merged solder-mask opening component.
#[derive(Default)]
struct Component {
    nets: BTreeMap<usize, NetExposure>,
    items: BTreeSet<Arc<str>>,
    /// All pad contacts and apertures used for local clipping must belong to one placement.
    tie_group: Option<usize>,
    nonlocal: bool,
}

impl Component {
    fn require_group(&mut self, group: usize) {
        self.nonlocal |= *self.tie_group.get_or_insert(group) != group;
    }

    fn is_authorized_net_tie(&self) -> bool {
        !self.nonlocal && self.tie_group.is_some() && self.nets.values().all(|exposure| !exposure.pads.is_empty())
    }
}

enum Stage {
    MergeOpenings { index: usize, cursor: Option<CandidateCursor> },
    Group { index: usize },
    Next,
    ExposeCopper { cursor: Option<CandidateCursor> },
    ExposeZones { cursor: Option<CandidateCursor> },
    Emit,
    Done,
}

struct FaceCheck {
    side: usize,
    openings: Vec<Opening>,
    opening_tree: Tree,
    copper: Vec<CopperEntry>,
    copper_tree: Tree,
    zones: Vec<ZoneEntry>,
    zone_tree: Tree,
    dsu: Dsu,
    // Membership is linear in openings. Only the active root accumulates exposure detail.
    groups: BTreeMap<usize, Vec<usize>>,
    root: usize,
    offset: usize,
    component: Component,
    reported_unmeasurable: BTreeSet<usize>,
    stage: Stage,
}

impl FaceCheck {
    fn empty(side: usize, openings: Vec<Opening>) -> Self {
        Self {
            side,
            openings,
            opening_tree: Tree::new(Vec::new()),
            copper: Vec::new(),
            copper_tree: Tree::new(Vec::new()),
            zones: Vec::new(),
            zone_tree: Tree::new(Vec::new()),
            dsu: Dsu::new(0),
            groups: BTreeMap::new(),
            root: 0,
            offset: 0,
            component: Component::default(),
            reported_unmeasurable: BTreeSet::new(),
            stage: Stage::Done,
        }
    }

    fn new(
        side: usize,
        copper_layer: Option<Uuid>,
        openings: Vec<Opening>,
        geometry: &BoardGeometry,
        fill: Option<&Fill>,
        intent: Option<&crate::board::via_nets::Memberships>,
    ) -> Self {
        let Some(layer) = copper_layer else { return Self::empty(side, openings) };
        if openings.is_empty() {
            return Self::empty(side, openings);
        }
        let mut distinct_nets = BTreeSet::new();
        let mut copper = Vec::new();
        let mut copper_bounds = Vec::new();
        for (geom_index, item) in geometry.items.iter().enumerate() {
            if item.mechanical || !matches!(item.kind, ObjectKind::Pad | ObjectKind::Track | ObjectKind::Via) || !item.layers.contains(&layer) {
                continue;
            }
            // Only single-net copper identifies which net an opening exposes; already-shorted
            // multi-net tracks do not falsely implicate unrelated pad openings.
            let [net] = item.intended_nets.as_slice() else { continue };
            distinct_nets.insert(*net);
            let tie_group = if item.kind == ObjectKind::Pad {
                geometry.net_tie_group(&item.name).and_then(|(group, tie_net)| (tie_net == *net).then_some(group))
            } else {
                None
            };
            copper.push(CopperEntry { geom_index, net: *net, tie_group });
            copper_bounds.push(item.contour.bounds());
        }
        let mut zones = Vec::new();
        let mut zone_bounds = Vec::new();
        if let (Some(fill), Some(intent)) = (fill, intent) {
            for (zone_index, zone) in fill.zones.iter().enumerate() {
                if zone.layer != layer {
                    continue;
                }
                let Some(&net) = intent.ids.get(&zone.net) else { continue };
                let item = Arc::<str>::from(zone.id.to_string());
                for (island_index, island) in zone.islands.iter().enumerate() {
                    let Some(bounds) = island.region.bounds_nm() else { continue };
                    distinct_nets.insert(net);
                    zones.push(ZoneEntry { zone_index, island_index, net, item: Arc::clone(&item) });
                    zone_bounds.push(bounds);
                }
            }
        }
        if distinct_nets.len() < 2 {
            return Self::empty(side, openings);
        }
        let opening_bounds = openings.iter().map(|opening| opening.contour().bounds()).collect();
        let dsu = Dsu::new(openings.len());
        Self {
            side,
            openings,
            opening_tree: Tree::new(opening_bounds),
            copper,
            copper_tree: Tree::new(copper_bounds),
            zones,
            zone_tree: Tree::new(zone_bounds),
            dsu,
            groups: BTreeMap::new(),
            root: 0,
            offset: 0,
            component: Component::default(),
            reported_unmeasurable: BTreeSet::new(),
            stage: Stage::MergeOpenings { index: 0, cursor: None },
        }
    }

    fn total_work(&self) -> usize {
        if matches!(self.stage, Stage::Done) {
            return 0;
        }
        let passes = if self.zones.is_empty() { 3 } else { 4 };
        self.openings.len().saturating_mul(passes)
    }

    fn record_unmeasurable(reported: &mut BTreeSet<usize>, openings: &[Opening], opening_index: usize, found: &mut Findings) {
        if reported.insert(opening_index) {
            let opening = &openings[opening_index];
            found.push(unavailable("could not measure a solder-mask opening", opening.center, vec![opening.item().to_string()]));
        }
    }
}

/// Resumable solder-mask bridge check shared by synchronous DRC and [`super::CheckJob`].
pub(super) struct Check {
    faces: [FaceCheck; 2],
    /// Replay just the cursor root to recover its sorted items before ordinary emission.
    resume: Option<(usize, usize)>,
    active: usize,
    total: usize,
    done: usize,
    intent: Option<crate::board::via_nets::Memberships>,
    incomplete: Vec<(String, Point, Vec<String>)>,
}

impl Check {
    /// Take the openings the silkscreen check captured (open vias included), index each active
    /// face's openings, outer-layer copper and filled zone islands, and preserve the openings in
    /// original order for [`Self::into_openings`]. Boards without an initialized setup have no
    /// outer copper layers to expose.
    pub(super) fn new(
        view: BoardView<'_>,
        openings: silkscreen::Openings,
        geometry: &BoardGeometry,
        fill: Option<&Fill>,
        found: &mut Findings,
    ) -> Self {
        let copper = view.setup().map_or([None; 2], aperture_copper_faces);
        let silkscreen::Openings { faces, incomplete } = openings;
        let [front_openings, back_openings] = faces.map(|shapes| shapes.into_iter().map(|shape| Opening::new(shape, geometry)).collect::<Vec<_>>());
        if copper == [None; 2] {
            return Self {
                faces: [FaceCheck::empty(0, front_openings), FaceCheck::empty(1, back_openings)],
                resume: None,
                active: 2,
                total: 0,
                done: 0,
                intent: None,
                incomplete,
            };
        }
        for (reason, at, items) in &incomplete {
            found.push(unavailable(reason, *at, items.clone()));
        }
        let has_outer_zones = fill.is_some_and(|fill| fill.zones.iter().any(|zone| copper.contains(&Some(zone.layer))));
        let intent = has_outer_zones.then(|| view.project().accepted_net_memberships());
        let faces = [
            FaceCheck::new(0, copper[0], front_openings, geometry, fill, intent.as_ref()),
            FaceCheck::new(1, copper[1], back_openings, geometry, fill, intent.as_ref()),
        ];
        let total = faces.iter().map(FaceCheck::total_work).sum();
        let resume = found.page.after.as_ref().and_then(|cursor| {
            let (kind, _, _, _, ordinal) = &cursor.0;
            let side = usize::from(*ordinal >= faces[0].openings.len());
            let root = if side == 0 { *ordinal } else { *ordinal - faces[0].openings.len() };
            (*kind == Kind::SolderMaskBridge && root < faces[side].openings.len()).then_some((side, root))
        });
        Self { faces, resume, active: 0, total, done: 0, intent, incomplete }
    }

    /// Release the captured openings and unresolved-opening reasons intact once the bridge pass
    /// completes, so the solder-mask sliver pass inspects the exact same openings.
    pub(super) fn into_openings(self) -> silkscreen::Openings {
        let [front, back] = self.faces;
        let faces =
            [front.openings.into_iter().map(|opening| opening.shape).collect(), back.openings.into_iter().map(|opening| opening.shape).collect()];
        silkscreen::Openings { faces, incomplete: self.incomplete }
    }

    #[cfg(test)]
    pub(super) fn opening_query_visits(&self) -> usize {
        match &self.faces[0].stage {
            Stage::MergeOpenings { cursor: Some(cursor), .. } => cursor.visits,
            _ => 0,
        }
    }

    /// Progress denominator for [`super::CheckJob::progress`].
    pub(super) fn len(&self) -> usize {
        self.total
    }

    /// Progress numerator for [`super::CheckJob::progress`].
    pub(super) fn done(&self) -> usize {
        self.done.min(self.total)
    }

    /// Spend up to `budget` work units, returning `true` when both faces are complete.
    /// A zero budget does no work.
    pub(super) fn step(&mut self, view: BoardView<'_>, geometry: &BoardGeometry, fill: Option<&Fill>, budget: usize, found: &mut Findings) -> bool {
        if budget == 0 {
            return false;
        }
        let mut remaining = budget;
        while self.active < self.faces.len() && remaining > 0 {
            let front_len = self.faces[0].openings.len();
            let face = &mut self.faces[self.resume.map_or(self.active, |(side, _)| side)];
            match &mut face.stage {
                Stage::MergeOpenings { index, cursor } => {
                    if *index >= face.openings.len() {
                        face.stage = Stage::Group { index: 0 };
                        continue;
                    }
                    let current = *index;
                    let active_cursor = cursor.get_or_insert_with(|| CandidateCursor::new(&face.opening_tree));
                    let contour = face.openings[current].contour();
                    let mut unmeasurable = false;
                    if let Some(other) = active_cursor.visit(&face.opening_tree, contour.bounds(), TOUCH_NM, &mut remaining) {
                        // Clip in both index orders, even if an earlier opening already joined
                        // the pair. Keep the original contour for connectivity and reporting.
                        let clip = face.openings[current].tie_group.is_none() && face.openings[other].tie_group.is_some();
                        if clip || (other > current && face.dsu.find(current) != face.dsu.find(other)) {
                            let gap = contour.gap(face.openings[other].contour());
                            if gap == f64::MIN_POSITIVE {
                                unmeasurable = true;
                            } else if gap < TOUCH_NM {
                                face.dsu.union(current, other);
                                if clip && gap <= 0.0 {
                                    match face.openings[current].excluding(&face.openings[other]) {
                                        Ok(rest) => face.openings[current].outside = Some(rest),
                                        Err(_) => unmeasurable = true,
                                    }
                                }
                            }
                        }
                    }
                    let finished = active_cursor.stack.is_empty();
                    if unmeasurable {
                        FaceCheck::record_unmeasurable(&mut face.reported_unmeasurable, &face.openings, current, found);
                    }
                    if finished {
                        *cursor = None;
                        *index += 1;
                        self.done = self.done.saturating_add(1);
                    }
                }
                Stage::Group { index } => {
                    let root = face.dsu.find(*index);
                    face.groups.entry(root).or_default().push(*index);
                    remaining -= 1;
                    self.done += 1;
                    *index += 1;
                    if *index == face.openings.len() {
                        face.stage = Stage::Next;
                    }
                }
                Stage::Next => {
                    if let Some((_, root)) = self.resume {
                        if !face.groups.contains_key(&root) {
                            self.resume = None;
                            continue;
                        }
                        face.root = root;
                    } else if let Some((&root, _)) = face.groups.first_key_value() {
                        face.root = root;
                    } else {
                        face.stage = Stage::Done;
                        continue;
                    }
                    face.offset = 0;
                    face.stage = Stage::ExposeCopper { cursor: None };
                }
                Stage::ExposeCopper { cursor } => {
                    let members = &face.groups[&face.root];
                    let current = members[face.offset];
                    let active_cursor = cursor.get_or_insert_with(|| CandidateCursor::new(&face.copper_tree));
                    let contour = face.openings[current].contour();
                    let mut unmeasurable = false;
                    if let Some(pos) = active_cursor.visit(&face.copper_tree, contour.bounds(), CONTACT_TOLERANCE_NM, &mut remaining) {
                        let entry = &face.copper[pos];
                        let item = &geometry.items[entry.geom_index];
                        match contours_touch(face.openings[current].contour(), &item.contour) {
                            Ok(true) => {
                                let component = &mut face.component;
                                // A routed lead may enter the pad aperture, but neither that lead's
                                // remote end nor an unrelated pad inherits the tie's permission.
                                if let Some(group) = entry.tie_group {
                                    component.require_group(group);
                                } else if item.kind == ObjectKind::Pad
                                    || face.openings[current].exposes_outside(|rest| item.contour.gap_to_region(rest).map(Some))
                                {
                                    component.nonlocal = true;
                                }
                                component.items.insert(Arc::from(item.name.as_str()));
                                let pad_name = (item.kind == ObjectKind::Pad).then_some(item.name.as_str());
                                component.nets.entry(entry.net).or_default().record(&face.openings[current], pad_name);
                            }
                            Ok(false) => {}
                            Err(()) => unmeasurable = true,
                        }
                    }
                    let finished = active_cursor.stack.is_empty();
                    if unmeasurable && self.resume.is_none() {
                        FaceCheck::record_unmeasurable(&mut face.reported_unmeasurable, &face.openings, current, found);
                    }
                    if finished {
                        if let Some(group) = face.openings[current].tie_group {
                            face.component.require_group(group);
                        }
                        face.component.items.insert(Arc::clone(face.openings[current].item()));
                        *cursor = None;
                        face.offset += 1;
                        self.done += usize::from(self.resume.is_none());
                        if face.offset == members.len() {
                            face.offset = 0;
                            face.stage = if face.zones.is_empty() { Stage::Emit } else { Stage::ExposeZones { cursor: None } };
                        }
                    }
                }
                Stage::ExposeZones { cursor } => {
                    let Some(fill) = fill else {
                        face.stage = Stage::Emit;
                        continue;
                    };
                    let members = &face.groups[&face.root];
                    let current = members[face.offset];
                    let active_cursor = cursor.get_or_insert_with(|| CandidateCursor::new(&face.zone_tree));
                    let contour = face.openings[current].contour();
                    let mut unmeasurable = false;
                    if let Some(pos) = active_cursor.visit(&face.zone_tree, contour.bounds(), CONTACT_TOLERANCE_NM, &mut remaining) {
                        let entry = &face.zones[pos];
                        let island = &fill.zones[entry.zone_index].islands[entry.island_index];
                        match face.openings[current].contour().gap_to_region(&island.region) {
                            Ok(gap) if gap <= CONTACT_TOLERANCE_NM => {
                                let component = &mut face.component;
                                component.nonlocal |= face.openings[current].exposes_outside(|rest| rest.material_gap_nm(&island.region));
                                component.items.insert(Arc::clone(&entry.item));
                                component.nets.entry(entry.net).or_default().record(&face.openings[current], None);
                            }
                            Ok(_) => {}
                            Err(_) => unmeasurable = true,
                        }
                    }
                    let finished = active_cursor.stack.is_empty();
                    if unmeasurable && self.resume.is_none() {
                        FaceCheck::record_unmeasurable(&mut face.reported_unmeasurable, &face.openings, current, found);
                    }
                    if finished {
                        *cursor = None;
                        face.offset += 1;
                        self.done += usize::from(self.resume.is_none());
                        if face.offset == members.len() {
                            face.stage = Stage::Emit;
                        }
                    }
                }
                Stage::Emit => {
                    remaining -= 1;
                    let component = std::mem::take(&mut face.component);
                    face.stage = Stage::Next;
                    let replay = self.resume.take().is_some();
                    if !replay {
                        face.groups.remove(&face.root);
                    }
                    if component.nets.len() >= 2 && !component.is_authorized_net_tie() {
                        let intent = self.intent.get_or_insert_with(|| view.project().board_intent_memberships());
                        let violation = bridge_violation(view, intent, face.side, component);
                        if replay {
                            // An unrelated opening can move the ordinal to a different bridge
                            // without changing the report fingerprint, even on the same face.
                            if let Some(after) = &mut found.page.after
                                && after.0.3 == super::Cursor::compact_tag(&violation)
                            {
                                after.0.3 = violation.items;
                                found.stale_compact = false;
                            }
                        } else {
                            found.push_ordered(violation, face.side * front_len + face.root);
                        }
                    }
                }
                Stage::Done => {
                    if self.resume.take().is_none() {
                        self.active += 1;
                    }
                }
            }
        }
        self.active == self.faces.len()
    }
}

/// Test closed contact between two contours, distinguishing an unmeasurable geometry error.
fn contours_touch(a: &Contour, b: &Contour) -> Result<bool, ()> {
    let raw = a.gap(b);
    if raw == f64::MIN_POSITIVE {
        return Err(());
    }
    Ok(a.clearance_gap(b, raw, 0.0) <= 0.0)
}

/// Format one canonical solder-mask bridge finding from a merged opening component.
fn bridge_violation(view: BoardView<'_>, intent: &crate::board::via_nets::Memberships, side: usize, component: Component) -> Violation {
    let project = view.project();
    let baseline = project.board.baseline.as_ref();
    let mut graph = None;
    let mut anchors = Vec::with_capacity(2);
    let mut nets = Vec::with_capacity(component.nets.len());
    for (net, exposure) in component.nets {
        if anchors.len() < 2
            && let Some((_, x_nm, y_nm)) = exposure.anchor
        {
            anchors.push(Point { x_nm, y_nm });
        }
        let mut terminals: Vec<_> = exposure
            .pads
            .iter()
            .filter_map(|name| {
                let (footprint, pad_number) = name.split_once(':')?;
                let pad = crate::board::Pad::parse(footprint, pad_number)?;
                let (component_id, terminal) = project.board.component_pin_for(pad)?;
                Some(TerminalKey { component: component_id, terminal: terminal.to_owned() })
            })
            .collect();
        terminals.sort();
        terminals.dedup();
        let name = intent.names.get(&net).cloned().or_else(|| baseline.and_then(|b| b.net_name(net))).or_else(|| {
            baseline.is_none().then(|| {
                let connectivity = graph.get_or_insert_with(|| project.borrowed_electrical_connectivity());
                connectivity.nets.get(net).map(|_| connectivity.net_name(net))
            })?
        });
        nets.push(ShortNet { net, name: name.unwrap_or_default(), terminals, pads: Vec::new(), network: None });
    }
    let at = match anchors.as_slice() {
        [first, second, ..] => midpoint(*first, *second),
        [first] => *first,
        [] => Point { x_nm: 0, y_nm: 0 },
    };
    let face = if side == 0 { crate::board::setup::Side::Front } else { crate::board::setup::Side::Back };
    let labels: Vec<_> = nets
        .iter()
        .map(|net| if net.name.is_empty() { format!("net {}", net.net + 1) } else { format!("{} (net {})", net.name, net.net + 1) })
        .collect();
    let items = component.items.into_iter().map(|item| item.to_string()).collect();
    Violation {
        origin: super::Origin::MaskFace(face),
        kind: Kind::SolderMaskBridge,
        message: format!("{face:?} solder-mask opening exposes copper of different nets {}", labels.join(", ")),
        at,
        items,
        clearance: None,
        nets,
        measure: None,
    }
}

fn unavailable(reason: &str, at: Point, items: Vec<String>) -> Violation {
    Violation {
        origin: super::Origin::Standard,
        kind: Kind::UnsupportedGeometry,
        message: format!("Solder-mask bridge could not be checked: {reason}"),
        at,
        items,
        clearance: None,
        nets: Vec::new(),
        measure: None,
    }
}
