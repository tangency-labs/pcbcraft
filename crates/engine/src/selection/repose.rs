//! Group rotate and mirror: one pipeline that turns or reflects a selection about its
//! grid-snapped center, shared by Rotate Selected Items and Mirror Selected Items.

use super::{Selection, group_changed, reflected};
use crate::{
    CommandError, Project, Session,
    schematic::{GRID_NM, MirrorAxis, PinOrientation, Point, QuarterTurn, WireEndpoint},
};
use serde_json::Value;
use std::{collections::BTreeSet, sync::Arc};

/// How a group rotate or mirror maps the selection.
#[derive(Clone, Copy, Debug)]
pub(super) enum Repose {
    /// Reflect across one screen axis through `doubled`, twice the pivot coordinate.
    Mirror { axis: MirrorAxis, doubled: i64 },
    /// Make one quarter turn on screen (positive y points down) in direction `turn` about the
    /// point whose doubled coordinates are `doubled`. Both are whole grid steps of the same
    /// parity, so grid points turn onto grid points even when the pivot is a half step.
    Turn { doubled: (i64, i64), turn: QuarterTurn },
}

impl Repose {
    /// The image of `point`, with checked arithmetic and the individual-edit bounds.
    fn point(self, point: Point) -> Result<Point, CommandError> {
        match self {
            Self::Mirror { axis, doubled } => reflected(point, axis, doubled),
            Self::Turn { doubled, turn } => turned(point, doubled, turn),
        }
    }

    /// A placed symbol's pose after the transform: a mirror composes with the pose as Mirror
    /// Symbol does; a turn adds one quarter turn, as Rotate Symbol does,
    /// keeping the mirror flag.
    fn pose(self, turns: u8, mirrored: bool) -> (u8, bool) {
        match self {
            Self::Mirror { axis, .. } => crate::schematic::mirror_pose(turns, mirrored, axis),
            Self::Turn { turn, .. } => (turn.turns(turns), mirrored),
        }
    }

    /// A net label's counterclockwise text angle in degrees after the transform: a horizontal
    /// mirror gives 180 − angle, a vertical one 360 − angle, and a turn adds or subtracts 90.
    fn label_degrees(self, degrees: u16) -> u16 {
        match self {
            Self::Mirror { axis: MirrorAxis::Horizontal, .. } => (540 - degrees % 360) % 360,
            Self::Mirror { axis: MirrorAxis::Vertical, .. } => (360 - degrees % 360) % 360,
            Self::Turn { turn, .. } => turn.degrees(degrees),
        }
    }

    /// A note at its new anchor `at`: a mirror swaps its alignment along the mirrored axis as
    /// Mirror on a note does; a turn adds a quarter turn, as Rotate does.
    fn text(self, text: &crate::sheet_text::Text, at: Point) -> crate::sheet_text::Text {
        match self {
            Self::Mirror { axis, .. } => text.mirrored(at, axis),
            Self::Turn { turn, .. } => crate::sheet_text::Text { at, rotation: turn.degrees(text.rotation), ..text.clone() },
        }
    }

    /// A bus entry's direction after the transform, so its wire end stays the image of the old one.
    fn bus(self, direction: crate::buses::Direction) -> crate::buses::Direction {
        match self {
            Self::Mirror { axis, .. } => direction.mirrored(axis),
            Self::Turn { turn, .. } => turn.bus(direction),
        }
    }

    /// Which way a hierarchical label's glyph extends from its anchor after the transform: the
    /// same facing R, X and Y give a single label (`hierarchy::mirrored_orientation` for a
    /// mirror, [`QuarterTurn::facing`] for a turn).
    fn facing(self, facing: PinOrientation) -> PinOrientation {
        match self {
            Self::Mirror { axis, .. } => crate::hierarchy::mirrored_orientation(facing, axis),
            Self::Turn { turn, .. } => turn.facing(facing),
        }
    }

    /// The word that starts this transform's refusals.
    fn verb(self) -> &'static str {
        match self {
            Self::Mirror { .. } => "Mirroring",
            Self::Turn { .. } => "Rotating",
        }
    }
}

/// Turn `point` a quarter turn on screen about the pivot whose doubled coordinates are
/// `doubled`: counterclockwise x′ = y + (Px − Py) / 2 and y′ = (Px + Py) / 2 − x, clockwise
/// x′ = (Px + Py) / 2 − y and y′ = x − (Px − Py) / 2. Both halves are exact when the doubled
/// coordinates are grid steps of the same parity. Checked arithmetic and the individual-edit bounds refuse an overflowing result.
fn turned(point: Point, doubled: (i64, i64), turn: QuarterTurn) -> Result<Point, CommandError> {
    let (px, py) = doubled;
    let next = px.checked_sub(py).zip(px.checked_add(py)).and_then(|(difference, sum)| {
        Some(match turn {
            QuarterTurn::Counterclockwise => Point { x_nm: point.y_nm.checked_add(difference / 2)?, y_nm: (sum / 2).checked_sub(point.x_nm)? },
            QuarterTurn::Clockwise => Point { x_nm: (sum / 2).checked_sub(point.y_nm)?, y_nm: point.x_nm.checked_sub(difference / 2)? },
        })
    });
    next.filter(crate::wire::valid_point).ok_or_else(|| CommandError::InvalidParams("rotation exceeds schematic coordinate bounds".to_owned()))
}

/// Round a doubled coordinate to a whole grid step, ties to an even step, so a reflected
/// group's doubled center, which lies as far past the pivot as the original lay before it,
/// rounds to the same step.
pub(super) fn round_doubled(sum: i64) -> Result<i64, CommandError> {
    let (steps, rest) = (sum.div_euclid(GRID_NM), sum.rem_euclid(GRID_NM));
    let steps = if 2 * rest > GRID_NM || (2 * rest == GRID_NM && steps % 2 != 0) { steps + 1 } else { steps };
    steps.checked_mul(GRID_NM).ok_or_else(|| CommandError::InvalidParams("pivot exceeds schematic coordinate bounds".to_owned()))
}

impl Selection {
    /// The points whose bounding box centers a group rotate or mirror: symbol origins,
    /// named-net anchors, selected wire vertices, note anchors, drawing points, bus points,
    /// both ends of selected bus entries, hierarchical label anchors and loose selected sheet
    /// pins (those whose sheet symbol is not selected).
    pub(super) fn pivot_points(&self, project: &Project) -> Vec<Point> {
        let symbols = project.symbols().iter().filter(|symbol| self.symbols.contains(&symbol.id())).map(|symbol| symbol.position);
        let labels = project.net_labels().iter().filter(|label| self.net_labels.contains(&label.object_id())).map(|label| label.at);
        let routes = project.wires().iter().filter(|wire| self.wires.contains(&wire.id())).flat_map(|wire| project.wire_path(wire));
        let texts = project.texts().iter().filter(|text| self.texts.contains(&text.object_id())).map(|text| text.at);
        let graphics =
            project.graphics().iter().filter(|graphic| self.graphics.contains(&graphic.object_id())).flat_map(|graphic| graphic.shape.points());
        let buses = project.buses().iter().filter(|bus| self.buses.contains(&bus.object_id())).flat_map(|bus| bus.points.iter().copied());
        let entries =
            project.bus_entries().iter().filter(|entry| self.bus_entries.contains(&entry.object_id())).flat_map(|entry| [entry.at, entry.wire_end()]);
        let ids = self.hierarchical_label_ids();
        let hierarchical = project.hierarchical_labels().iter().filter(|label| ids.contains(&label.id)).map(|label| label.at);
        let mut points: Vec<Point> =
            symbols.chain(labels).chain(routes).chain(texts).chain(graphics).chain(buses).chain(entries).chain(hierarchical).collect();
        let loose = self.loose_sheet_pins(project);
        if !loose.is_empty() {
            for block in project.sheet_symbols() {
                points.extend(project.sheet_pins(block).filter(|pin| loose.contains(&pin.label.id)).map(|pin| pin.at));
            }
        }
        points
    }

    /// `low + high` of `coordinate` over `points`: twice the group's exact center on that axis.
    ///
    /// # Errors
    /// `InvalidParams` when `points` is empty or the sum overflows.
    pub(super) fn doubled_span(points: &[Point], coordinate: impl Fn(Point) -> i64) -> Result<i64, CommandError> {
        let (low, high) = points
            .iter()
            .map(|&point| coordinate(point))
            .fold(None, |span: Option<(i64, i64)>, value| Some(span.map_or((value, value), |(low, high)| (low.min(value), high.max(value)))))
            .ok_or_else(|| {
                CommandError::InvalidParams(
                    "a group rotate or mirror needs a selected symbol, wire, named-net anchor, text, drawing, bus, hierarchical label or sheet pin"
                        .to_owned(),
                )
            })?;
        low.checked_add(high).ok_or_else(|| CommandError::InvalidParams("pivot exceeds schematic coordinate bounds".to_owned()))
    }

    /// The grid point nearest the center of the group's [`Self::pivot_points`], for picking up
    /// a group from outside the canvas so that point follows the pointer and the group stays on
    /// the grid. Selected sheet symbols count with their whole outline here, although they never
    /// take part in a rotate or mirror. `None` for a selection with no placed points in `project` or a center outside
    /// the coordinate range.
    pub fn grid_center(&self, project: &Project) -> Option<Point> {
        let mut points = self.pivot_points(project);
        for block in project.sheet_symbols().iter().filter(|block| self.sheets.contains(&format!("sheet-symbol-{}", block.id))) {
            let size = project.sheet_symbol_size(block);
            let far = Point { x_nm: block.at.x_nm.saturating_add(size.x_nm), y_nm: block.at.y_nm.saturating_add(size.y_nm) };
            points.extend([block.at, far]);
        }
        let center = |coordinate: fn(Point) -> i64| {
            let half = Self::doubled_span(&points, coordinate).ok()?.div_euclid(2);
            half.checked_add(GRID_NM / 2)?.div_euclid(GRID_NM).checked_mul(GRID_NM)
        };
        Some(Point { x_nm: center(|point| point.x_nm)?, y_nm: center(|point| point.y_nm)? })
    }

    /// Twice the rotation pivot: the grid point, or the point half a step off the grid on both
    /// axes, nearest the group's center ([`Self::pivot_points`]). Either kind turns grid points
    /// onto grid points. Each axis first rounds as a mirror's pivot does
    /// ([`round_doubled`]), so one symbol keeps its origin as Rotate Symbol does; when that
    /// leaves one axis on a whole step and the other on a half step, the candidate a step away
    /// on either axis nearest the exact center wins, the first in left, right, up, down order
    /// on a tie. When all four tie, because the rounded point is the exact center, a
    /// counterclockwise turn steps left when the center's x is on a half step and right when it
    /// is on a whole one, and a clockwise turn steps up and down. A turn flips which it is, so
    /// the next turn the same way undoes the shift, four turns restore the group, and a turn the
    /// other way uses the same pivot and restores it at once. A group whose center is already
    /// such a point keeps it as its pivot, with the same results.
    ///
    /// # Errors
    /// `InvalidParams` for a selection with no placed points or an overflowing pivot.
    fn doubled_turn_pivot(&self, project: &Project, turn: QuarterTurn) -> Result<(i64, i64), CommandError> {
        let points = self.pivot_points(project);
        let (sx, sy) = (Self::doubled_span(&points, |point| point.x_nm)?, Self::doubled_span(&points, |point| point.y_nm)?);
        let (px, py) = (round_doubled(sx)?, round_doubled(sy)?);
        if (px.div_euclid(GRID_NM) - py.div_euclid(GRID_NM)).rem_euclid(2) == 0 {
            return Ok((px, py));
        }
        let error_bounds = || CommandError::InvalidParams("rotation exceeds schematic coordinate bounds".to_owned());
        if (px, py) == (sx, sy) {
            let step = if px.div_euclid(GRID_NM).rem_euclid(2) == 0 { GRID_NM } else { -GRID_NM };
            return match turn {
                QuarterTurn::Counterclockwise => px.checked_add(step).map(|x| (x, py)),
                QuarterTurn::Clockwise => py.checked_add(step).map(|y| (px, y)),
            }
            .ok_or_else(error_bounds);
        }
        let error = |(x, y): (i64, i64)| (i128::from(x) - i128::from(sx)).abs() + (i128::from(y) - i128::from(sy)).abs();
        [
            px.checked_sub(GRID_NM).map(|x| (x, py)),
            px.checked_add(GRID_NM).map(|x| (x, py)),
            py.checked_sub(GRID_NM).map(|y| (px, y)),
            py.checked_add(GRID_NM).map(|y| (px, y)),
        ]
        .into_iter()
        .flatten()
        .min_by_key(|&candidate| error(candidate))
        .ok_or_else(error_bounds)
    }

    /// Turn the group a quarter turn on screen in direction `turn` about its grid-snapped center
    /// ([`Self::doubled_turn_pivot`]), as R and Shift+R turn one symbol. Every item follows the shared
    /// pipeline described in [`Self::reposed`]: symbols add a quarter turn to their pose,
    /// named-net anchors and notes turn their text, hierarchical labels turn their anchor and
    /// facing, loose sheet pins land on the outline grid point nearest their turned position,
    /// and buses and entries turn rigidly. Sheet symbols have no turned form, so a selection
    /// holding one is refused.
    pub fn rotated(&self, project: &Project, turn: QuarterTurn, revision: u64, landing: crate::wire::Landing) -> Result<Project, CommandError> {
        self.validate(project)?;
        if !self.sheets.is_empty() {
            return Err(CommandError::InvalidParams("Sheet symbols cannot be rotated. Deselect them and rotate the rest.".into()));
        }
        self.validate_marker_owners(project)?;
        let doubled = self.doubled_turn_pivot(project, turn)?;
        self.reposed(project, Repose::Turn { doubled, turn }, revision, landing)
    }

    /// Apply a group rotate or mirror `repose` to a validated selection without sheet symbols.
    /// Symbols take the new pose through the Rotate/Mirror Symbol pose path, named-net anchors
    /// turn or flip their text, selected routes whose ends all move with the group (or sit on a
    /// fixed point of the transform) transform their authored bends, and every other wire keeps
    /// its bends and follows its pins, as attached wires do under Rotate or Mirror Symbol.
    /// Keeping those bends makes a mirror its own inverse even when an end stays fixed. An
    /// unselected wire that passed a fixed label or power pin instead keeps its old route to it,
    /// as in a move, so the label stays on its net. Selected buses and bus entries transform
    /// rigidly, entries turning or flipping their direction. Hierarchical labels transform their
    /// anchor, which their wires follow, store their new facing when it changes, and join a wire
    /// end or wire they land on, as moved symbol pins do. Loose
    /// selected sheet pins land on their outline as [`Self::place_sheet_pins`] places them, and
    /// are then refused on other established nets as a move refuses them.
    /// Refuse to move a net label or hierarchical label off a directly contacted pin, a
    /// hierarchical label off an unselected wire it sits partway along, or a selected route off a power pin
    /// outside the selection, refuse to leave an unselected net or hierarchical label on another
    /// pin of a transformed symbol, and refuse when a wire following its pins would run over a
    /// label, power pin or pin of another net, or along another net's wire.
    pub(super) fn reposed(&self, project: &Project, repose: Repose, revision: u64, landing: crate::wire::Landing) -> Result<Project, CommandError> {
        let map = |point: Point| repose.point(point);
        let fixed_pins: BTreeSet<_> = if self.net_labels.is_empty() && self.hierarchical_labels.is_empty() {
            BTreeSet::new()
        } else {
            project
                .symbols()
                .iter()
                .filter(|symbol| !self.symbols.contains(&symbol.id()))
                .flat_map(|symbol| symbol.pins())
                .map(|pin| (pin.x_nm, pin.y_nm))
                .collect()
        };
        // A bus label touches no pin, so moving it away from one disconnects nothing.
        let labels = project.net_labels().iter().filter(|label| label.style.contact() && self.net_labels.contains(&label.object_id()));
        let labels = labels.map(|label| (label.name.as_str(), label.at));
        // A hierarchical label wired to the pin it sits on keeps that wire, which stretches.
        let wired = |end: WireEndpoint, at: Point| {
            project
                .wires()
                .iter()
                .map(|wire| wire.endpoints())
                .any(|ends| ends.contains(&end) && ends.iter().all(|other| project.endpoint_position(*other) == Some(at)))
        };
        let ports = self.selected_ports(project).filter(|&(end, _, at)| !wired(end, at)).map(|(_, name, at)| (name, at));
        for (name, at) in labels.chain(ports) {
            if fixed_pins.contains(&(at.x_nm, at.y_nm)) && map(at)? != at {
                return Err(CommandError::InvalidParams(format!(
                    "{} would disconnect label {name} from an unselected pin. Select the symbol too.",
                    repose.verb()
                )));
            }
        }
        let mut poses = Vec::new();
        for (index, symbol) in project.symbols().iter().enumerate() {
            if self.symbols.contains(&symbol.id()) {
                let (rotation, mirrored) = repose.pose(symbol.rotation, symbol.mirrored);
                poses.push((index, map(symbol.position)?, rotation, mirrored));
            }
        }
        // Symbols take the Rotate/Mirror Symbol pose path, so offset naming terminals keep their contacts.
        let junctions = self.route_junctions(project);
        let hierarchical = self.hierarchical_label_ids();
        // A bent route whose endpoints transform with the group keeps its implicit contacts.
        // Capturing those contacts would split the route before its bends can be transformed.
        let transformed_routes = project
            .wires()
            .iter()
            .filter(|wire| self.wires.contains(&wire.id()) && wire.bends().is_some())
            .filter(|wire| {
                wire.endpoints().into_iter().all(|end| {
                    let moves = match end {
                        WireEndpoint::Terminal(pin) => self.symbols.contains(&crate::schematic::symbol_id(pin.symbol)),
                        WireEndpoint::NetLabel(id) => self.net_labels.contains(&format!("net-label-{id}")),
                        WireEndpoint::Label(id) => hierarchical.contains(&id),
                        WireEndpoint::Junction(id) => junctions.contains(&id),
                        _ => false,
                    };
                    moves || project.endpoint_position(end).is_some_and(|at| map(at).ok() == Some(at))
                })
            })
            .map(|wire| wire.ordinal())
            .collect();
        let base = project.retained_symbol_poses(&poses, revision, &transformed_routes)?;
        let mut next = base.clone();
        for label in Arc::make_mut(&mut next.sheet_mut().net_labels) {
            if self.net_labels.contains(&label.object_id()) {
                label.at = map(label.at)?;
                label.rotation = repose.label_degrees(label.rotation);
            }
        }
        for text in Arc::make_mut(&mut next.sheet_mut().texts) {
            if self.texts.contains(&text.object_id()) {
                *text = repose.text(text, map(text.at)?);
                text.validate().map_err(CommandError::InvalidParams)?;
            }
        }
        for graphic in Arc::make_mut(&mut next.sheet_mut().graphics) {
            if self.graphics.contains(&graphic.object_id()) {
                graphic.shape = graphic.shape.mapped(map)?;
                graphic.validate().map_err(CommandError::InvalidParams)?;
            }
        }
        if !hierarchical.is_empty() {
            for label in Arc::make_mut(&mut next.sheet_mut().labels) {
                if hierarchical.contains(&label.id) {
                    label.at = map(label.at)?;
                    // Store a facing only when it changes, so a label that keeps the facing its
                    // direction gives stays without an explicit one.
                    let facing = repose.facing(label.orientation());
                    if facing != label.orientation() {
                        label.orientation = Some(facing);
                    }
                }
            }
            next.validate_hierarchy().map_err(CommandError::InvalidParams)?;
        }
        self.place_sheet_pins(project, &mut next, map, repose.verb())?;
        self.map_buses(&mut next, map, |direction| repose.bus(direction))?;
        let junctions = self.route_junctions(&base);
        for (id, point) in Arc::make_mut(&mut next.sheet_mut().junctions) {
            if junctions.contains(id) {
                *point = map(*point)?;
            }
        }
        self.check_entry_attachments(project, &next)?;
        next.sheet_mut().connectivity = Arc::default();
        next.named_graph = Arc::default();
        for (index, wire) in base.wires().iter().enumerate() {
            // Routes without authored bends are derived from their ends, which already transform.
            let (true, Some(bends)) = (self.wires.contains(&wire.id()), wire.bends()) else { continue };
            let mut ends = wire.endpoints().into_iter().map(|end| (project.endpoint_position(end), next.endpoint_position(end)));
            if !ends.all(|(old, new)| old.zip(new).is_some_and(|(old, new)| map(old).is_ok_and(|old| old == new))) {
                continue;
            }
            let bends = bends.iter().map(|&point| map(point)).collect::<Result<Vec<_>, _>>()?;
            Arc::make_mut(&mut next.sheet_mut().wires)[index].bends = Some(bends);
        }
        // Unselected wires that follow the transformed pins keep the fixed labels they passed.
        let next = next.kept_anchor_routes_except(project, &self.wires)?;
        self.check_selected_label_contacts(project, &next, self.selected_ports(project), repose.verb())?;
        let next = next.healed(&base, revision, crate::wire::Healing { auto_heal: false, landing })?;
        // `base` already has the transformed symbols, so their pins land against the original sheet.
        let transformed = poses.iter().filter_map(|&(index, ..)| project.symbols().get(index)).map(|symbol| symbol.ordinal).collect();
        let next = next.linked_where_moved(project, &transformed, revision, landing)?;
        self.check_stationary_power_contacts(project, &next, repose.verb())?;
        let moved_labels = self.net_labels.union(&self.hierarchical_labels).cloned().collect();
        next.check_label_contacts(project, &poses.iter().map(|&(index, ..)| index).collect::<Vec<_>>(), &moved_labels, landing)?;
        next.check_followed_wires(project, &self.wires, landing)?;
        next.check_followed_crossings(project, &self.wires)?;
        if !self.sheet_pins.is_empty() {
            next.review_sheet_pins(project, landing)?;
        }
        Ok(next)
    }
}

impl Session {
    /// Validate and publish one group rotation, clockwise when `clockwise` is set. A group that maps onto itself publishes nothing.
    pub(crate) fn rotate_items(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let items = Selection::parse_partial(&params["items"]).ok_or_else(|| CommandError::InvalidParams("invalid selection".to_owned()))?;
        let project = self.open_project()?;
        let next = items.rotated(project, QuarterTurn::from_params(params), self.revision(), crate::wire::Landing::from_params(params))?;
        if group_changed(project, &next) {
            self.change(next)?;
        }
        Ok(())
    }
}
