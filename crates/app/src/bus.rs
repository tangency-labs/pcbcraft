//! Bus wires and bus entries on the schematic canvas. Every edit runs the shared engine
//! commands (`schematic.draw_bus`, `schematic.place_bus_entry` and their edits), as headless
//! and live MCP clients do; the canvas only previews, picks and routes keys.
use crate::{
    PcbApp, ViewInput, Workspace,
    schematic_canvas::{Camera, Click, Tool, hatched_route, surface_underlay},
};
use egui::{Key, Modifiers, Painter, Pos2, Rect, Response, Stroke, Ui};
use pcbcraft_chrome::{Tokens, canvas_text, theme};
use pcbcraft_engine::{
    Project,
    buses::{self as engine, Direction},
    schematic::{MirrorAxis, Point},
    selection::Selection,
};
use serde_json::json;

/// A bus or bus entry on the view's sheet. Selecting one puts it in the shared item selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Item {
    Bus(u64),
    Entry(u64),
}

impl Item {
    /// The command identity, `bus-N` or `bus-entry-N`.
    pub(crate) fn object_id(self) -> String {
        match self {
            Self::Bus(id) => format!("bus-{id}"),
            Self::Entry(id) => format!("bus-entry-{id}"),
        }
    }

    /// The shared item selection holding just this item.
    pub(crate) fn selection(self) -> Selection {
        match self {
            Self::Bus(id) => Selection::one_bus(id),
            Self::Entry(id) => Selection::one_bus_entry(id),
        }
    }

    /// Whether the shared item selection holds this item, alone or with others.
    pub(crate) fn is_selected(self, selected: &Selection) -> bool {
        match self {
            Self::Bus(_) => selected.buses.contains(&self.object_id()),
            Self::Entry(_) => selected.bus_entries.contains(&self.object_id()),
        }
    }
}

/// What the canvas asks the app to do with buses and entries.
#[derive(Clone, Debug)]
pub(crate) enum Event {
    /// A click while drawing a bus, at a snapped point.
    Point(Point),
    /// A click while placing entries, at a snapped point.
    PlaceEntry(Point),
    /// Leave the active bus or entry tool without editing.
    Cancel,
    /// A plain click on an item, which selects it alone.
    Select(Item),
    /// A drag started on an item at this snapped point.
    Grab(Item, Point),
    /// A move drag ended at this snapped point, or was cancelled.
    Drop(Option<Point>),
}

/// Append `to` to a bus chain. Where it leaves both axes a horizontal-first corner is added;
/// a leg that continues the previous one in line replaces its end instead of adding a point,
/// and a leg that doubles back to the earlier point removes it. A repeated point adds nothing.
pub(crate) fn extend(points: &mut Vec<Point>, to: Point) {
    let Some(&last) = points.last() else {
        points.push(to);
        return;
    };
    if last == to {
        return;
    }
    if last.x_nm != to.x_nm && last.y_nm != to.y_nm {
        push(points, Point { x_nm: to.x_nm, y_nm: last.y_nm });
    }
    push(points, to);
}

/// Push one orthogonal point, merging it into an in-line previous leg.
fn push(points: &mut Vec<Point>, to: Point) {
    if let [.., a, b] = points.as_slice() {
        let (a, b) = (*a, *b);
        if (a.x_nm == b.x_nm && b.x_nm == to.x_nm) || (a.y_nm == b.y_nm && b.y_nm == to.y_nm) {
            points.pop();
            if a != to {
                points.push(to);
            }
            return;
        }
    }
    points.push(to);
}

/// The wire end of an entry whose bus end is `at`.
fn entry_end(at: Point, direction: Direction) -> Point {
    let (x, y) = direction.signs();
    Point { x_nm: at.x_nm + x * engine::ENTRY_SIZE_NM, y_nm: at.y_nm + y * engine::ENTRY_SIZE_NM }
}

/// Squared screen distance from a point to a segment.
fn distance_sq(p: Pos2, a: Pos2, b: Pos2) -> f32 {
    let ab = b - a;
    let t = if ab.length_sq() > 0.0 { ((p - a).dot(ab) / ab.length_sq()).clamp(0.0, 1.0) } else { 0.0 };
    (a + ab * t - p).length_sq()
}

/// The entry or bus nearest a screen point within the pick radius. The nearer of the closest
/// entry and the closest bus wins; an entry wins a tie, since it sits on top of its bus.
pub(crate) fn at(project: &Project, camera: &Camera, rect: Rect, pointer: Pos2) -> Option<Item> {
    let radius = (theme::SCHEMATIC_WIRE_HIT_RADIUS / 2.0).powi(2);
    let screen = |point| camera.screen(point, rect);
    let entry = project
        .bus_entries()
        .iter()
        .map(|entry| (distance_sq(pointer, screen(entry.at), screen(entry.wire_end())), Item::Entry(entry.id)))
        .filter(|(distance, _)| *distance <= radius)
        .min_by(|a, b| a.0.total_cmp(&b.0));
    let bus = project
        .buses()
        .iter()
        .filter_map(|bus| {
            let distance = bus.points.windows(2).map(|leg| distance_sq(pointer, screen(leg[0]), screen(leg[1]))).min_by(f32::total_cmp)?;
            (distance <= radius).then_some((distance, Item::Bus(bus.id)))
        })
        .min_by(|a, b| a.0.total_cmp(&b.0));
    nearest(entry, bus)
}

/// The nearer of two picks given as squared distances; the entry wins a tie.
fn nearest(entry: Option<(f32, Item)>, bus: Option<(f32, Item)>) -> Option<Item> {
    match (entry, bus) {
        (Some(entry), Some(bus)) => Some(if bus.0 < entry.0 { bus.1 } else { entry.1 }),
        (entry, bus) => entry.or(bus).map(|(_, item)| item),
    }
}

/// Add a clicked point to a bus chain and keep it within [`engine::MAX_POINTS`]. A click off
/// both axes adds a corner and the point; when only the corner fits, the chain keeps that
/// valid prefix, which ends on the corner. Returns whether the chain is now full.
fn extend_capped(points: &mut Vec<Point>, at: Point) -> bool {
    extend(points, at);
    points.truncate(engine::MAX_POINTS);
    points.len() >= engine::MAX_POINTS
}

/// Split the actual click candidate at the end of retained copper-free bus ink.
/// Its final fixed segment can shrink, disappear, or grow past the last click.
fn draft_parts(points: &[Point], to: Point) -> (Vec<Point>, Vec<Point>) {
    let mut path = points.to_vec();
    extend_capped(&mut path, to);
    let common = points.iter().zip(&path).take_while(|(a, b)| a == b).count();
    let mut fixed = path[..common].to_vec();
    let mut tail = path[common.saturating_sub(1)..].to_vec();
    if let (Some(&start), Some(&old), Some(&new)) = (fixed.last(), points.get(common), path.get(common)) {
        let between = |a: Point, b: Point, p: Point| {
            (a.x_nm.min(b.x_nm)..=a.x_nm.max(b.x_nm)).contains(&p.x_nm) && (a.y_nm.min(b.y_nm)..=a.y_nm.max(b.y_nm)).contains(&p.y_nm)
        };
        if between(start, old, new) {
            fixed.push(new);
            tail.remove(0);
        } else if between(start, new, old) {
            fixed.push(old);
            tail[0] = old;
        }
    }
    (fixed, tail)
}

/// Paint buses heavy, entries as plain diagonal strokes, open bus and entry ends as small
/// squares, a moved item at its pointer offset and the active tool's preview. Ink matching the
/// canvas, the paper or the surround of `paper` gets the same contrasting underlay as a wire, so
/// no part disappears where it crosses the page edge. With `hatch` (the hatched-preview
/// preference), what the next click or release places is hatched: the leg from the last fixed bus
/// point to the pointer, the entry under the pointer and a moved item, while the bus points
/// already clicked stay solid in the placed bus colour. Buses and entries in the shared item
/// selection take the accent colour, and are hatched too while `moving_selection` previews a
/// group move or paste of that selection.
#[allow(clippy::too_many_arguments)]
pub(crate) fn paint(
    painter: &Painter,
    rect: Rect,
    camera: &Camera,
    project: &Project,
    tool: Option<&Tool>,
    pointer: Option<Point>,
    selected: &Selection,
    paper: pcbcraft_chrome::paper::Appearance,
    hatch: bool,
    moving_selection: bool,
) {
    let drawing = matches!(tool, Some(Tool::Bus { .. } | Tool::BusEntry { .. }));
    if project.buses().is_empty() && project.bus_entries().is_empty() && !drawing {
        return;
    }
    let tokens = Tokens::drawing();
    let screen = |point: Point| camera.screen(point, rect);
    let heavy = theme::SCHEMATIC_SYMBOL_STROKE * 3.0;
    let shift = |item: Item, point: Point| match (tool, pointer) {
        (Some(Tool::BusMove { item: moving, origin, .. }), Some(to)) if *moving == item => {
            Point { x_nm: point.x_nm + to.x_nm - origin.x_nm, y_nm: point.y_nm + to.y_nm - origin.y_nm }
        }
        _ => point,
    };
    let color = |item: Item| if item.is_selected(selected) { tokens.accent } else { tokens.schematic_wire };
    let moved = |item: Item| {
        hatch
            && ((pointer.is_some() && matches!(tool, Some(Tool::BusMove { item: moving, .. }) if *moving == item))
                || (moving_selection && item.is_selected(selected)))
    };
    let line = |points: Vec<Pos2>, ink: Stroke| {
        if let Some(underlay) = surface_underlay(ink, paper) {
            painter.add(egui::Shape::line(points.clone(), underlay));
        }
        painter.add(egui::Shape::line(points, ink));
    };
    for bus in project.buses() {
        let item = Item::Bus(bus.id);
        let points: Vec<_> = bus.points.iter().map(|&p| screen(shift(item, p))).collect();
        if moved(item) {
            hatched_route(painter, &points, Stroke::new(heavy, color(item)), paper);
        } else {
            line(points, Stroke::new(heavy, color(item)));
        }
    }
    let step = camera.unit_step();
    if step >= theme::SCHEMATIC_MIN_GRID_SPACING {
        for mark in project.bus_width_marks() {
            let item = Item::Bus(mark.bus_id);
            if moved(item) {
                continue;
            }
            let ink = color(item);
            let ends = mark.slash.map(|p| screen(shift(item, p)));
            line(ends.to_vec(), Stroke::new(theme::SCHEMATIC_SYMBOL_STROKE * 2.0, ink));
            // At overview scale the number would run into the fixed-width bus stroke.
            if step >= 8.0 {
                let galley = canvas_text::layout_no_wrap(painter, mark.width.to_string(), egui::FontId::proportional(step * 0.85), ink);
                let center = screen(shift(item, mark.count_at));
                painter.galley(center - galley.size() * 0.5, galley, ink);
            }
        }
    }
    for entry in project.bus_entries() {
        let item = Item::Entry(entry.id);
        let (a, b) = (shift(item, entry.at), shift(item, entry.wire_end()));
        let ends = [screen(a), screen(b)];
        if moved(item) {
            hatched_route(painter, &ends, Stroke::new(theme::SCHEMATIC_SYMBOL_STROKE, color(item)), paper);
        } else {
            line(ends.to_vec(), Stroke::new(theme::SCHEMATIC_SYMBOL_STROKE, color(item)));
        }
    }
    if tool.is_none() {
        let half = theme::SCHEMATIC_DANGLING_HALF_SIZE;
        for point in project.bus_dangling_points() {
            let mark = Rect::from_center_size(screen(point), egui::vec2(2.0 * half, 2.0 * half));
            let ink = Stroke::new(1.0, tokens.schematic_wire);
            for stroke in surface_underlay(ink, paper).into_iter().chain([ink]) {
                painter.rect_stroke(mark, 0, stroke, egui::StrokeKind::Middle);
            }
        }
    }
    match (tool, pointer) {
        (Some(Tool::Bus { points, .. }), Some(to)) if !points.is_empty() && hatch => {
            let (fixed, tail) = draft_parts(points, to);
            if fixed.len() >= 2 {
                line(fixed.into_iter().map(screen).collect(), Stroke::new(heavy, tokens.accent));
            }
            let tail: Vec<_> = tail.into_iter().map(screen).collect();
            hatched_route(painter, &tail, Stroke::new(heavy, tokens.accent), paper);
        }
        (Some(Tool::Bus { points, .. }), Some(to)) if !points.is_empty() => {
            let mut chain = points.clone();
            extend(&mut chain, to);
            painter.add(egui::Shape::line(chain.into_iter().map(screen).collect(), Stroke::new(heavy, tokens.accent)));
        }
        (Some(Tool::BusEntry { direction, .. }), Some(at)) if hatch => {
            hatched_route(
                painter,
                &[screen(at), screen(entry_end(at, *direction))],
                Stroke::new(theme::SCHEMATIC_SYMBOL_STROKE, tokens.accent),
                paper,
            );
        }
        (Some(Tool::BusEntry { direction, .. }), Some(at)) => {
            painter.line_segment([screen(at), screen(entry_end(at, *direction))], Stroke::new(theme::SCHEMATIC_SYMBOL_STROKE, tokens.accent));
        }
        _ => {}
    }
}

/// Use the same targets for the cursor ring and automatic completion of a bus.
fn bus_target(project: &Project, at: Point) -> bool {
    project.buses().iter().any(|bus| bus.contains(at))
        || project.is_bus_port(at)
        || project.net_labels().iter().any(|label| label.style == pcbcraft_engine::net_labels::Style::Bus && label.at == at)
}

/// Route canvas pointer input for the bus tools and for picking buses and entries. The bus and
/// entry tools own pointer input until cancelled. Without a tool, a click or drag on a bus or
/// entry selects or moves it unless `occupied` reports another object under the pointer, which
/// keeps wires, pins and labels first. A drag on an item of a larger `selected` group moves the
/// whole group, and Shift or Ctrl clicks add or toggle the item in it while keeping an inspected
/// pin, as for other objects; modified drags still start a box. Returns `None` to let other handlers run.
#[allow(clippy::too_many_arguments)]
pub(crate) fn input(
    ui: &Ui,
    response: &Response,
    rect: Rect,
    camera: &Camera,
    project: &Project,
    tool: Option<&Tool>,
    enabled: bool,
    pickable: bool,
    pointer: Option<Point>,
    selected: &Selection,
    occupied: impl Fn(Pos2) -> bool,
) -> Option<Option<Click>> {
    let lost_focus = ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::WindowFocused(false))));
    match tool {
        Some(Tool::Bus { .. } | Tool::BusEntry { .. }) => {
            if !enabled || lost_focus || response.secondary_clicked() {
                return Some(Some(Click::Bus(Event::Cancel)));
            }
            if response.hovered()
                && let (Some(raw), Some(at)) = (response.hover_pos(), pointer)
            {
                let connected = if matches!(tool, Some(Tool::BusEntry { .. })) {
                    project.buses().iter().any(|bus| bus.contains(at))
                } else {
                    bus_target(project, at)
                };
                ui.ctx().set_cursor_icon(egui::CursorIcon::None);
                pcbcraft_chrome::cursor::wire(&ui.painter_at(rect), raw, camera.screen(at, rect), connected);
            }
            if response.clicked_by(egui::PointerButton::Primary)
                && let Some(at) = pointer
            {
                let event = if matches!(tool, Some(Tool::Bus { .. })) { Event::Point(at) } else { Event::PlaceEntry(at) };
                return Some(Some(Click::Bus(event)));
            }
            Some(None)
        }
        Some(Tool::BusMove { .. }) => {
            if lost_focus || response.secondary_clicked() {
                return Some(Some(Click::Bus(Event::Drop(None))));
            }
            if ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary)) {
                return Some(Some(Click::Bus(Event::Drop(pointer.filter(|_| enabled && response.contains_pointer())))));
            }
            Some(None)
        }
        Some(_) => None,
        None => {
            if !enabled || !pickable || (project.buses().is_empty() && project.bus_entries().is_empty()) {
                return None;
            }
            let (add, toggle) = ui.input(|i| (i.modifiers.shift, i.modifiers.ctrl || i.modifiers.command));
            if add || toggle {
                if response.clicked_by(egui::PointerButton::Primary)
                    && let Some(point) = response.interact_pointer_pos()
                    && !occupied(point)
                    && let Some(item) = at(project, camera, rect, point)
                {
                    // Like other modified object clicks, keep an inspected pin while extending the selection.
                    return Some(Some(Click::SelectWithInspection(selected.combine(&item.selection(), add, toggle))));
                }
                return None;
            }
            if response.drag_started_by(egui::PointerButton::Primary)
                && let Some(origin) = ui.input(|i| i.pointer.press_origin())
                && !occupied(origin)
                && let Some(item) = at(project, camera, rect, origin)
            {
                let origin = camera.snap(origin, rect);
                if item.is_selected(selected) && selected.len() > 1 {
                    return Some(Some(Click::MoveItems { items: selected.clone(), origin, pickup: false, disconnect: false }));
                }
                return Some(Some(Click::Bus(Event::Grab(item, origin))));
            }
            if response.clicked_by(egui::PointerButton::Primary)
                && let Some(point) = response.interact_pointer_pos()
                && !occupied(point)
                && let Some(item) = at(project, camera, rect, point)
            {
                return Some(Some(Click::Bus(Event::Select(item))));
            }
            None
        }
    }
}

impl PcbApp {
    /// Arm the bus tool on the active sheet with an empty chain, releasing the selection.
    pub(super) fn begin_bus(&mut self) {
        if self.views.active.workspace != Workspace::Schematic || self.views.active.input(&self.session).is_none() {
            return;
        }
        self.views.sync(&self.session);
        self.select(Selection::default());
        self.message = None;
        self.views.active.schematic.tool = Some(Tool::Bus { revision: self.session.revision(), points: Vec::new() });
    }

    /// Arm repeated bus entry placement, keeping the last direction used in this view.
    pub(super) fn begin_bus_entry(&mut self) {
        if self.views.active.workspace != Workspace::Schematic || self.views.active.input(&self.session).is_none() {
            return;
        }
        self.views.sync(&self.session);
        self.select(Selection::default());
        self.message = None;
        let direction = self.views.active.schematic.bus_entry_direction;
        self.views.active.schematic.tool = Some(Tool::BusEntry { revision: self.session.revision(), direction });
    }

    /// Apply one canvas event. Drawing adds corners until a click repeats the last point or
    /// lands on another bus or a bus label, or the chain reaches the point limit (keeping a valid
    /// prefix), then draws the bus in one command and stays armed.
    /// Entry placement repeats; selection and moves address one item by its stable identity.
    pub(super) fn bus_event(&mut self, source: ViewInput, event: Event) {
        match (self.views.active.schematic.tool.clone(), event) {
            (Some(Tool::Bus { revision, mut points }), Event::Point(at)) => {
                let repeated = points.last() == Some(&at);
                let full = extend_capped(&mut points, at);
                let lands = points.len() >= 2 && self.views.active.snapshot(&self.session).is_some_and(|project| bus_target(&project, at));
                if repeated || lands || full {
                    self.finish_bus(points, revision);
                } else {
                    self.views.active.schematic.tool = Some(Tool::Bus { revision, points });
                }
            }
            (Some(Tool::BusEntry { revision, direction }), Event::PlaceEntry(at)) => {
                self.run(engine::PLACE_ENTRY, &json!({"x_nm":at.x_nm,"y_nm":at.y_nm,"direction":direction,"expected_revision":revision}));
                self.views.active.schematic.tool = Some(Tool::BusEntry { revision: self.session.revision(), direction });
            }
            (Some(Tool::Bus { .. } | Tool::BusEntry { .. }), Event::Cancel) => self.views.active.schematic.tool = None,
            (None, Event::Select(item)) => self.select(item.selection()),
            (None, Event::Grab(item, origin)) => {
                self.select(item.selection());
                self.views.active.schematic.tool = Some(Tool::BusMove { item, origin, revision: source.revision });
            }
            (Some(Tool::BusMove { item, origin, revision }), Event::Drop(to)) => {
                self.views.active.schematic.tool = None;
                if let Some(to) = to.filter(|to| *to != origin) {
                    self.move_bus_item(item, Point { x_nm: to.x_nm - origin.x_nm, y_nm: to.y_nm - origin.y_nm }, revision);
                }
            }
            _ => {}
        }
    }

    /// Draw a finished chain of two or more points, then rearm with an empty chain at the new
    /// revision. A shorter chain is dropped without an edit.
    fn finish_bus(&mut self, points: Vec<Point>, revision: u64) {
        if points.len() >= 2 {
            self.run(engine::DRAW, &json!({"points":points,"expected_revision":revision}));
        }
        self.views.active.schematic.tool = Some(Tool::Bus { revision: self.session.revision(), points: Vec::new() });
    }

    /// Move a bus or entry by a whole offset in one revision-checked command.
    fn move_bus_item(&mut self, item: Item, delta: Point, revision: u64) {
        let Some(project) = self.views.active.snapshot(&self.session) else { return };
        let shift = |p: Point| Point { x_nm: p.x_nm + delta.x_nm, y_nm: p.y_nm + delta.y_nm };
        match item {
            Item::Bus(id) => {
                if let Some(bus) = project.buses().iter().find(|bus| bus.id == id) {
                    let points: Vec<Point> = bus.points.iter().copied().map(shift).collect();
                    self.run(engine::SET, &json!({"id":item.object_id(),"points":points,"expected_revision":revision}));
                }
            }
            Item::Entry(id) => {
                if let Some(entry) = project.bus_entries().iter().find(|entry| entry.id == id) {
                    let at = shift(entry.at);
                    self.run(engine::SET_ENTRY, &json!({"id":item.object_id(),"x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":revision}));
                }
            }
        }
    }

    /// Turn or reflect the selected entry in one command.
    pub(super) fn turn_bus_entry(&mut self, id: u64, turn: impl Fn(Direction) -> Direction) {
        let Some(source) = self.views.active.input(&self.session) else { return };
        let Some(entry) = self.views.active.snapshot(&self.session).and_then(|p| p.bus_entries().iter().find(|e| e.id == id).cloned()) else {
            return;
        };
        let params = json!({"id":entry.object_id(),"x_nm":entry.at.x_nm,"y_nm":entry.at.y_nm,"direction":turn(entry.direction),
            "expected_revision":source.revision});
        self.run(engine::SET_ENTRY, &params);
    }

    /// Pick up the selected bus or entry by its first point for the pointer to place, leaving
    /// attached wires where they are as M does. Does nothing when the item is gone.
    pub(super) fn pick_up_bus_item(&mut self, item: Item) {
        let Some(source) = self.views.active.input(&self.session) else { return };
        let origin = self.views.active.snapshot(&self.session).and_then(|project| match item {
            Item::Bus(id) => project.buses().iter().find(|bus| bus.id == id).and_then(|bus| bus.points.first().copied()),
            Item::Entry(id) => project.bus_entries().iter().find(|entry| entry.id == id).map(|entry| entry.at),
        });
        if let Some(origin) = origin {
            let items = self.views.active.schematic.selection.clone();
            self.view_click(source, crate::schematic_canvas::Click::MoveItems { items, origin, pickup: true, disconnect: true });
        }
    }

    /// Delete the selected bus or entry in one command and clear the selection.
    pub(super) fn delete_bus_item(&mut self, item: Item) {
        let Some(source) = self.views.active.input(&self.session) else { return };
        let command = if matches!(item, Item::Bus(_)) { engine::DELETE } else { engine::DELETE_ENTRY };
        self.run(command, &json!({"id":item.object_id(),"expected_revision":source.revision}));
        if self.message.is_none() {
            self.select(Selection::default());
        }
    }

    /// Keys for the bus tools and a selected bus item. While drawing, Enter finishes the chain,
    /// Backspace removes its last point and Escape drops the chain, then leaves the tool. While
    /// placing entries, the schematic Rotate key (R by default) turns and the Mirror X/Y keys
    /// (X/Y) reflect the next entry, as bound in the keymap. With an item selected, Delete
    /// removes it, the same keys turn or reflect an entry and Escape clears the selection.
    /// Returns whether a key was used, so later shortcuts skip it.
    pub(super) fn bus_keys(&mut self, ctx: &egui::Context) -> bool {
        if ctx.egui_wants_keyboard_input() {
            return false;
        }
        let key = |key: Key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, key));
        match self.views.active.schematic.tool.clone() {
            Some(Tool::Bus { revision, mut points }) => {
                if key(Key::Escape) {
                    self.views.active.schematic.tool = (!points.is_empty()).then(|| Tool::Bus { revision, points: Vec::new() });
                } else if key(Key::Enter) {
                    self.finish_bus(points, revision);
                } else if key(Key::Backspace) {
                    points.pop();
                    self.views.active.schematic.tool = Some(Tool::Bus { revision, points });
                } else {
                    return false;
                }
                true
            }
            Some(Tool::BusEntry { revision, direction }) => {
                let turned = if self.keymap.consume(ctx, crate::keymap::SCHEMATIC_ROTATE) {
                    direction.rotated()
                } else if self.keymap.consume(ctx, crate::keymap::SCHEMATIC_MIRROR_X) {
                    direction.mirrored(MirrorAxis::Horizontal)
                } else if self.keymap.consume(ctx, crate::keymap::SCHEMATIC_MIRROR_Y) {
                    direction.mirrored(MirrorAxis::Vertical)
                } else if key(Key::Escape) {
                    self.views.active.schematic.tool = None;
                    return true;
                } else {
                    return false;
                };
                self.views.active.schematic.bus_entry_direction = turned;
                self.views.active.schematic.tool = Some(Tool::BusEntry { revision, direction: turned });
                true
            }
            Some(Tool::BusMove { .. }) => {
                if key(Key::Escape) {
                    self.views.active.schematic.tool = None;
                    return true;
                }
                false
            }
            Some(_) => false,
            None => {
                let Some(item) = self.views.active.schematic.selected_bus() else { return false };
                if self.keymap.consume_schematic_delete(ctx) {
                    self.delete_bus_item(item);
                } else if key(Key::Escape) {
                    self.select(Selection::default());
                } else if let Item::Entry(id) = item {
                    if self.keymap.consume(ctx, crate::keymap::SCHEMATIC_ROTATE) {
                        self.turn_bus_entry(id, Direction::rotated);
                    } else if self.keymap.consume(ctx, crate::keymap::SCHEMATIC_MIRROR_X) {
                        self.turn_bus_entry(id, |d| d.mirrored(MirrorAxis::Horizontal));
                    } else if self.keymap.consume(ctx, crate::keymap::SCHEMATIC_MIRROR_Y) {
                        self.turn_bus_entry(id, |d| d.mirrored(MirrorAxis::Vertical));
                    } else {
                        return false;
                    }
                } else {
                    return false;
                }
                true
            }
        }
    }

    /// Status bar text for the bus tools and a selected bus item, if one applies.
    pub(super) fn bus_status(&self) -> Option<&'static str> {
        match &self.views.active.schematic.tool {
            Some(Tool::Bus { points, .. }) if points.is_empty() => Some("Bus · Click a start point · Esc cancel"),
            Some(Tool::Bus { .. }) => Some("Bus · Click corners · Click the last point again or Enter to finish · Esc cancel"),
            Some(Tool::BusEntry { .. }) => Some("Bus entry · Click a bus point · R rotate · X/Y mirror · Esc cancel"),
            Some(Tool::BusMove { .. }) => Some("Move bus item · Esc to cancel"),
            Some(_) => None,
            None => match self.views.active.schematic.selected_bus()? {
                Item::Bus(_) => Some("Bus selected · Drag to move · Del delete"),
                Item::Entry(_) => Some("Bus entry selected · Drag to move · R rotate · X/Y mirror · Del delete"),
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A chain gains a horizontal-first corner off both axes, merges in-line legs, drops a
    /// doubled-back point and ignores a repeated point.
    #[test]
    fn chains_stay_orthogonal_and_minimal() {
        let p = |x_nm, y_nm| Point { x_nm, y_nm };
        let mut points = Vec::new();
        extend(&mut points, p(0, 0));
        extend(&mut points, p(10, 5));
        assert_eq!(points, [p(0, 0), p(10, 0), p(10, 5)]);
        extend(&mut points, p(10, 9));
        assert_eq!(points, [p(0, 0), p(10, 0), p(10, 9)], "an in-line leg extends the last one");
        extend(&mut points, p(10, 9));
        assert_eq!(points.len(), 3, "a repeated point adds nothing");
        extend(&mut points, p(10, 0));
        assert_eq!(points, [p(0, 0), p(10, 0)], "doubling back removes the leg");
    }

    /// A chain one short of the command limit keeps only the corner of an off-axis click, so the
    /// finished bus stays within the limit.
    #[test]
    fn chains_stay_within_the_point_limit() {
        let p = |x_nm, y_nm| Point { x_nm, y_nm };
        let mut points = Vec::new();
        // A staircase of alternating legs whose last leg is vertical, so an off-axis click
        // would add both a corner and the point.
        let n = engine::MAX_POINTS - 1;
        for k in 0..n as i64 {
            let (a, b) = ((k + 1) / 2, k / 2);
            assert!(!extend_capped(&mut points, if n.is_multiple_of(2) { p(b, a) } else { p(a, b) }));
        }
        assert_eq!(points.len(), engine::MAX_POINTS - 1);
        let last = *points.last().unwrap();
        let mut corner = points.clone();
        assert!(extend_capped(&mut corner, p(last.x_nm + 100, last.y_nm + 100)));
        assert_eq!(corner.len(), engine::MAX_POINTS);
        assert_eq!(corner.last(), Some(&p(last.x_nm + 100, last.y_nm)), "the corner ends the prefix");
        assert!(engine::Bus { id: 1, points: corner }.validate().is_ok());
    }

    /// An unselected bus and entry that start outside the page, in the surround's colour, get a
    /// contrasting underlay although the bus ends on the page; ink apart from every surface is
    /// painted alone.
    #[test]
    fn ink_matching_the_surround_gets_an_underlay() {
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &json!({"name":"Buses"})).unwrap();
        session
            .apply("schematic.draw_bus", &json!({"points":[{"x_nm":0,"y_nm":0},{"x_nm":25_400_000,"y_nm":0}],"expected_revision":session.revision()}))
            .unwrap();
        session
            .apply("schematic.place_bus_entry", &json!({"x_nm":12_700_000,"y_nm":0,"direction":"down_right","expected_revision":session.revision()}))
            .unwrap();
        let sheet = session.project().unwrap().sheet_target().id();
        let corner = Point { x_nm: 19_050_000, y_nm: -12_700_000 };
        session
            .apply(
                "sheet.set_page",
                &json!({"sheet":sheet,"paper":"a4","orientation":"landscape","at":corner,"expected_revision":session.revision()}),
            )
            .unwrap();
        let project = session.project().unwrap();
        let widths = |matching: bool| {
            let mut h = egui_kittest::Harness::new_ui(|ui| {
                let tokens = Tokens::drawing();
                let other = egui::Color32::from_rgb(1, 2, 3);
                let surround = if matching { tokens.schematic_wire } else { other };
                let paper = pcbcraft_chrome::paper::Appearance { canvas: other, surround, paper: None };
                let surface = |x_nm| crate::schematic_canvas::surface_at(project, Point { x_nm, y_nm: 0 }, paper);
                assert_eq!([surface(0), surface(25_400_000)], [surround, other], "the bus crosses the page edge");
                paint(
                    &ui.painter_at(ui.max_rect()),
                    ui.max_rect(),
                    &Camera::default(),
                    project,
                    None,
                    None,
                    &Selection::default(),
                    paper,
                    false,
                    false,
                );
            });
            h.run();
            let lines = h.output().shapes.iter().filter_map(|shape| match &shape.shape {
                egui::Shape::Path(path) => Some(path.stroke.width),
                egui::Shape::LineSegment { stroke, .. } => Some(stroke.width),
                _ => None,
            });
            lines.collect::<Vec<_>>()
        };
        let (bus, entry) = (theme::SCHEMATIC_SYMBOL_STROKE * 3.0, theme::SCHEMATIC_SYMBOL_STROKE);
        assert_eq!(widths(false), [bus, entry]);
        let cued = widths(true);
        assert!(cued.len() == 4 && cued[0] > bus && cued[1] == bus && cued[2] > entry && cued[3] == entry, "{cued:?}");
    }

    #[test]
    fn bus_preview_respects_retraces_and_the_last_slot() {
        let p = |x_nm, y_nm| Point { x_nm, y_nm };
        let fixed = [p(0, 0), p(10, 0)];
        for end in [p(0, 0), p(5, 0), p(10, 0)] {
            let (solid, tail) = draft_parts(&fixed, end);
            assert_eq!(solid.last(), Some(&end));
            assert!(tail.len() < 2);
        }
        assert_eq!(draft_parts(&fixed, p(20, 0)).1, [p(10, 0), p(20, 0)]);
        let chain: Vec<_> = (0..engine::MAX_POINTS as i64 - 1).map(|i| p((i + 1) / 2, i / 2)).collect();
        let last = *chain.last().unwrap();
        let (solid, tail) = draft_parts(&chain, p(last.x_nm + 2, last.y_nm + 2));
        assert_eq!(solid, chain);
        assert_eq!(tail, [last, p(last.x_nm + 2, last.y_nm)]);
    }

    /// The nearer pick wins, so a bus under the pointer beats an entry farther away, and an
    /// entry wins an exact tie.
    #[test]
    fn the_nearer_of_entry_and_bus_wins() {
        let (entry, bus) = (Item::Entry(1), Item::Bus(2));
        assert_eq!(nearest(Some((4.0, entry)), Some((0.0, bus))), Some(bus));
        assert_eq!(nearest(Some((1.0, entry)), Some((1.0, bus))), Some(entry));
        assert_eq!(nearest(Some((0.0, entry)), Some((4.0, bus))), Some(entry));
        assert_eq!(nearest(None, Some((4.0, bus))), Some(bus));
        assert_eq!(nearest(None, None), None);
    }

    /// A direct sheet bus has heavy inward stubs and a single count that follows
    /// selection. At overview zoom only the strokes should remain.
    #[test]
    fn sheet_bus_ink_and_width_at_two_scales() {
        use pcbcraft_engine::{hierarchy, schematic::GRID_NM as G};
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let main = session.project().unwrap().sheet_target();
        let apply = |s: &mut pcbcraft_engine::Session, command, mut args: serde_json::Value| {
            args["expected_revision"] = json!(s.revision());
            s.apply(command, &args).unwrap();
        };
        for (x, name) in [(-15, "Source"), (10, "Sink")] {
            apply(&mut session, hierarchy::CREATE_CHILD, json!({"sheet":main.id(),"name":name,"x_nm":x*G,"y_nm":0}));
            let child = session.project().unwrap().sheets().last().unwrap().target;
            apply(
                &mut session,
                hierarchy::ADD_LABEL,
                json!({"sheet":child.id(),"name":"DATA[0..7]","direction":"input","bus":true,"x_nm":0,"y_nm":4*G}),
            );
        }
        let view = session.project().unwrap().for_sheet(main).unwrap();
        let points: Vec<_> = view.sheet_symbols().iter().map(|block| view.sheet_pins(block).next().unwrap().at).collect();
        apply(&mut session, engine::DRAW, json!({"sheet":main.id(),"points":points}));
        let view = session.project().unwrap().for_sheet(main).unwrap();
        let selected = Item::Bus(view.buses()[0].id).selection();
        let ctx = egui::Context::default();
        pcbcraft_chrome::install(&ctx);
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(800., 600.));
        for (zoom, count) in [(1., 1), (0.6, 0)] {
            let mut camera = Camera::default();
            camera.set_zoom(zoom);
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                let painter = ui.painter_at(rect);
                paint(&painter, rect, &camera, &view, None, None, &selected, Default::default(), false, false);
                crate::hierarchy::paint(&painter, rect, &camera, &view, None, None, None, false, false, &Default::default());
            });
            output.textures_delta.clear();
            let tokens = Tokens::drawing();
            let mut stubs = 0;
            let mut counts = 0;
            for shape in output.shapes {
                match shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == "8" => {
                        assert_eq!(text.fallback_color, tokens.accent);
                        counts += 1;
                    }
                    egui::Shape::LineSegment { stroke, .. }
                        if stroke.color == tokens.schematic_wire && stroke.width == 3. * theme::SCHEMATIC_SYMBOL_STROKE =>
                    {
                        stubs += 1
                    }
                    _ => {}
                }
            }
            assert_eq!((stubs, counts), (2, count));
        }
    }

    /// With hatched previews on, the bus points already clicked stay solid in the placed bus
    /// colour and only the leg the next click adds is hatched; off, the draft keeps its single
    /// accent line with no hatching.
    #[test]
    fn bus_draft_hatches_only_the_unconfirmed_leg_when_enabled() {
        let mut session = pcbcraft_engine::Session::default();
        session.apply("project.new", &json!({})).unwrap();
        let project = session.snapshot().unwrap();
        let ctx = egui::Context::default();
        pcbcraft_chrome::install(&ctx);
        let camera = Camera::default();
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
        let step = 8 * pcbcraft_engine::schematic::GRID_NM;
        let p = |x, y| Point { x_nm: x * step, y_nm: y * step };
        let tool = Tool::Bus { revision: session.revision(), points: vec![p(-2, 0), p(-1, 0)] };
        let render = |hatch: bool| {
            let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
                paint(
                    &ui.painter_at(rect),
                    rect,
                    &camera,
                    &project,
                    Some(&tool),
                    Some(p(1, 0)),
                    &Selection::default(),
                    Default::default(),
                    hatch,
                    false,
                );
            });
            output.textures_delta.clear();
            output.shapes.into_iter().map(|clipped| clipped.shape).collect::<Vec<_>>()
        };
        let tokens = Tokens::drawing();
        assert_ne!(tokens.accent, tokens.schematic_wire);
        let hatches = |shapes: &[egui::Shape]| -> Vec<Pos2> {
            shapes
                .iter()
                .filter_map(|shape| match shape {
                    egui::Shape::LineSegment { points, stroke }
                        if stroke.color == tokens.accent && (stroke.width - pcbcraft_chrome::preview_style::HATCH_STROKE_WIDTH).abs() < 0.01 =>
                    {
                        Some(points[0].lerp(points[1], 0.5))
                    }
                    _ => None,
                })
                .collect()
        };
        let has_path = |shapes: &[egui::Shape], color| {
            shapes.iter().any(|shape| matches!(shape, egui::Shape::Path(path) if path.stroke.color == egui::epaint::ColorMode::Solid(color)))
        };
        let fixed_end = camera.screen(p(-1, 0), rect);
        assert!(camera.screen(p(1, 0), rect).x - fixed_end.x > 20.0, "the unconfirmed leg must be long enough to hatch");

        let off = render(false);
        assert!(hatches(&off).is_empty(), "off: the bus draft is not hatched");
        assert!(has_path(&off, tokens.accent), "off: the bus draft keeps its accent line");
        assert!(!has_path(&off, tokens.schematic_wire), "off: no solid placed-colour leg is added");

        let on = render(true);
        let strokes = hatches(&on);
        assert!(!strokes.is_empty(), "on: the leg the next click adds is hatched");
        assert!(strokes.iter().all(|mid| mid.x >= fixed_end.x - 4.0), "on: the clicked bus points are never hatched");
        assert!(has_path(&on, tokens.accent), "on: the clicked bus points keep the exact OFF solid accent line");
        assert!(!has_path(&on, tokens.schematic_wire), "on: fixed bus points do not recolor away from OFF");
    }
}
