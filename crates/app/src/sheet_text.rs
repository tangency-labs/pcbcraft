//! Free text notes submit the same engine commands as headless and live MCP clients. Their
//! lettering is the library text geometry, so the canvas, picking and PDF export agree.
use crate::{
    Dialog, PcbApp, ViewInput,
    schematic_canvas::{Camera, Click, Tool},
};
use egui::{Key, Painter, Pos2, Rect, Response, Ui};
use pcbcraft_chrome::{MenuItem, Tokens, shell, units};
use pcbcraft_engine::{
    Project, SheetTarget,
    schematic::{GRID_NM, MirrorAxis, Point, QuarterTurn, TextAlign},
    selection::Selection,
    sheet_text::{self as engine, Text},
};
use serde_json::json;
use std::sync::Arc;

/// Canvas, menu and ribbon actions share one typed routing path.
#[derive(Clone, Copy, Debug)]
pub(super) enum Action {
    Properties,
    Move,
    Rotate(QuarterTurn),
    Mirror(MirrorAxis),
    Delete,
}

/// A property form keeps its source view, sheet and revision until submission.
#[derive(Clone, Debug)]
pub(super) struct Edit {
    pub(super) source: ViewInput,
    sheet: SheetTarget,
    text: Text,
    height: String,
    x: String,
    y: String,
    units: units::Unit,
    error: Option<String>,
    focused: bool,
}

impl Edit {
    /// The inline and expanded forms address the same note in its own view.
    fn scope(&self) -> String {
        format!("properties:{}:text:{}", self.source.view().0, self.text.id)
    }

    /// Capture a complete property draft. A new note has ID zero until the engine allocates one.
    fn new(source: ViewInput, sheet: SheetTarget, text: Text, unit: units::Unit) -> Self {
        Self {
            source,
            sheet,
            height: units::edit_label(text.height_nm, unit),
            x: units::edit_label(text.at.x_nm, unit),
            y: units::edit_label(text.at.y_nm, unit),
            text,
            units: unit,
            error: None,
            focused: false,
        }
    }

    /// Parse the lengths, then tidy the text and apply the engine's own note rules so the form
    /// refuses exactly what the command would. A new note's position comes from the canvas, not
    /// the form.
    fn read(&self) -> Result<Text, String> {
        let mut text = self.text.clone();
        text.text = engine::normalize(&text.text);
        text.height_nm = units::parse_length(&self.height, self.units).map_err(|e| format!("Height: {e}"))?;
        if text.id != 0 {
            text.at = Point {
                x_nm: units::parse_length(&self.x, self.units).map_err(|e| format!("X: {e}"))?,
                y_nm: units::parse_length(&self.y, self.units).map_err(|e| format!("Y: {e}"))?,
            };
        }
        text.validate()?;
        Ok(text)
    }

    /// Display-unit changes reformat valid lengths without applying them.
    fn set_units(&mut self, unit: units::Unit) {
        if self.units == unit {
            return;
        }
        for value in [&mut self.height, &mut self.x, &mut self.y] {
            if let Ok(nm) = units::parse_length(value, self.units) {
                *value = units::edit_label(nm, unit);
            }
        }
        self.units = unit;
    }
}

/// A note's lettering in sheet coordinates, every line together, with its extent and stroke
/// width.
struct Lettering {
    paths: Vec<Vec<Point>>,
    min: Point,
    max: Point,
    stroke_nm: i64,
}

/// Every field that shapes the lettering, so an edited or moved note is laid out again.
#[derive(Clone, Copy)]
struct LayoutKey<'a>(&'a Text);

impl std::hash::Hash for LayoutKey<'_> {
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        let text = self.0;
        (text.text.as_str(), text.at.x_nm, text.at.y_nm, text.rotation, text.height_nm, text.align as u8).hash(state);
    }
}

/// Lays out the stroke font once per note instead of on every paint and hit test.
#[derive(Default)]
struct Layout;

impl<'a> egui::cache::ComputerMut<LayoutKey<'a>, Arc<Lettering>> for Layout {
    fn compute(&mut self, key: LayoutKey<'a>) -> Arc<Lettering> {
        let graphics = key.0.graphics();
        let paths: Vec<_> = graphics.iter().flat_map(|graphic| graphic.paths()).collect();
        let [min, max] = corners(key.0, &paths);
        let stroke_nm = graphics.first().map_or(1, |graphic| graphic.stroke_nm);
        Arc::new(Lettering { paths, min, max, stroke_nm })
    }
}

/// Model corners of drawn lettering paths, or the anchor when a note draws nothing.
fn corners(text: &Text, paths: &[Vec<Point>]) -> [Point; 2] {
    let points = || paths.iter().flatten();
    match (points().map(|p| p.x_nm).min(), points().map(|p| p.y_nm).min()) {
        (Some(x_nm), Some(y_nm)) => [
            Point { x_nm, y_nm },
            Point { x_nm: points().map(|p| p.x_nm).max().unwrap_or(x_nm), y_nm: points().map(|p| p.y_nm).max().unwrap_or(y_nm) },
        ],
        _ => [text.at, text.at],
    }
}

/// Model corners of a note's lettering, every line included, without the frame cache, for
/// Fit, which has no context.
pub(crate) fn extent(text: &Text) -> [Point; 2] {
    let paths: Vec<_> = text.graphics().iter().flat_map(|graphic| graphic.paths()).collect();
    corners(text, &paths)
}

/// The cached lettering of one note; entries unused for a frame are dropped by egui.
fn lettering(ctx: &egui::Context, text: &Text) -> Arc<Lettering> {
    ctx.memory_mut(|memory| memory.caches.cache::<egui::cache::FrameCache<Arc<Lettering>, Layout>>().get(LayoutKey(text)).clone())
}

/// The screen box of a note's lettering, with a small margin so thin strokes stay pickable.
pub(super) fn bounds(ctx: &egui::Context, camera: &Camera, rect: Rect, text: &Text) -> Rect {
    let lettering = lettering(ctx, text);
    Rect::from_two_pos(camera.screen(lettering.min, rect), camera.screen(lettering.max, rect)).expand(3.)
}

/// The topmost enabled note whose lettering box contains a screen point.
fn at<'a>(
    ctx: &egui::Context,
    project: &'a Project,
    camera: &Camera,
    rect: Rect,
    point: Pos2,
    filters: crate::selection_filters::Filters,
) -> Option<&'a Text> {
    project.texts().iter().rev().filter(|_| filters.text).find(|text| bounds(ctx, camera, rect, &text.resolved(project)).contains(point))
}

/// Whether the pointer is over an enabled note; shortcut routing leaves its keys to the canvas.
pub(super) fn hovered(project: &Project, camera: &Camera, ctx: &egui::Context, point: Pos2, filters: crate::selection_filters::Filters) -> bool {
    camera.schematic_rect().is_some_and(|rect| at(ctx, project, camera, rect, point, filters).is_some())
}

/// Paint lettering paths with round stroke ends. A one-point path (the dot of `i` or `j`) is
/// kept and drawn as a disc; paths are never mitred or squared off.
fn stroke_paths(painter: &egui::Painter, paths: &[Vec<Point>], to_screen: impl Fn(Point) -> Pos2, width: f32, ink: egui::Color32) {
    for path in paths {
        let points: Vec<Pos2> = path.iter().map(|p| to_screen(*p)).collect();
        if !points.is_empty() {
            pcbcraft_chrome::board::physical_stroke(painter, &points, false, width, ink);
        }
    }
}

/// Paint committed notes and the placement preview with the stroke font used everywhere else.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint(
    painter: &Painter,
    rect: Rect,
    camera: &Camera,
    project: &Project,
    tool: Option<&Tool>,
    pointer: Option<Point>,
    selected: &Selection,
    hatch_unconfirmed_previews: bool,
    preview_selection: bool,
) {
    let tokens = Tokens::drawing();
    let scale = camera.unit_step() / GRID_NM as f32;
    let draw = |text: &Text, ink, hatched: bool| {
        let projected = text.resolved(project);
        let lettering = lettering(painter.ctx(), &projected);
        let width = (lettering.stroke_nm as f32 * scale).max(pcbcraft_chrome::authoring::MIN_DRAWING_STROKE);
        if hatched {
            let mut text_bounds = Rect::NOTHING;
            for path in &lettering.paths {
                for &pt in path {
                    text_bounds = text_bounds.union(Rect::from_pos(camera.screen(pt, rect)));
                }
            }
            if text_bounds.is_finite() {
                pcbcraft_chrome::preview_style::hatched_rect(painter, text_bounds.expand(3.0), ink, false);
            }
        }
        stroke_paths(painter, &lettering.paths, |p| camera.screen(p, rect), width, ink);
    };
    for text in project.texts() {
        let is_selected = selected.texts.contains(&text.object_id());
        draw(text, if is_selected { tokens.accent } else { tokens.text }, hatch_unconfirmed_previews && preview_selection && is_selected);
    }
    if let (Some(Tool::Text { text, .. }), Some(at)) = (tool, pointer) {
        draw(&Text { at, ..text.clone() }, tokens.accent, hatch_unconfirmed_previews);
    }
}

/// Resolve placement and actions on note lettering. A placement preview owns pointer input
/// until it is committed or cancelled and edits nothing before then. Filters restrict existing
/// notes; explicit placement stays available.
#[allow(clippy::too_many_arguments)]
pub(super) fn input(
    ui: &mut Ui,
    response: &Response,
    view: crate::editor_view::ViewId,
    rect: Rect,
    camera: &Camera,
    project: &Project,
    tool: Option<&Tool>,
    enabled: bool,
    selection: &Selection,
    pointer: Option<Point>,
    filters: crate::selection_filters::Filters,
    keymap: &crate::keymap::Keymap,
    place: bool,
) -> Option<Option<Click>> {
    let routed = enabled.then(|| crate::editor_workspace::routed_secondary(ui, rect)).flatten();
    if let Some(Tool::Text { text, .. }) = tool {
        if !enabled
            || routed.is_some()
            || response.secondary_clicked()
            || ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::WindowFocused(false))))
        {
            return Some(Some(Click::TextCancel));
        }
        if let Some(turn) = keymap.consume_schematic_turn(ui.ctx()) {
            return Some(Some(Click::TextRotate(turn)));
        }
        if (response.clicked() || place)
            && let Some(at) = pointer
        {
            return Some(Some(Click::TextCommit(Text { at, ..text.clone() })));
        }
        return Some(None);
    }
    if tool.is_some() {
        return None;
    }
    // A drag on a lone note moves it; a note inside a larger selection takes the group path.
    if enabled
        && response.drag_started_by(egui::PointerButton::Primary)
        && !ui.input(|i| i.modifiers.shift || i.modifiers.ctrl || i.modifiers.command)
        && let Some(origin) = ui.input(|i| i.pointer.press_origin())
        && let Some(text) = at(ui.ctx(), project, camera, rect, origin, filters)
    {
        if selection.len() > 1 && selection.texts.contains(&text.object_id()) {
            return None;
        }
        return Some(Some(Click::MoveItems {
            items: Selection::one_text(text.id),
            origin: camera.snap(origin, rect),
            pickup: false,
            disconnect: false,
        }));
    }
    if !enabled && !response.context_menu_opened() {
        return None;
    }
    let menu_id = response.id.with("sheet_text_context");
    let secondary_click = routed.is_some() || response.secondary_clicked();
    if selection.len() > 1 {
        if secondary_click || !response.context_menu_opened() {
            ui.data_mut(|data| data.remove::<u64>(menu_id));
        }
        return None;
    }
    let hit_at = |p| at(ui.ctx(), project, camera, rect, p, filters).cloned();
    let hit = response.hover_pos().or_else(|| response.interact_pointer_pos()).and_then(hit_at);
    if secondary_click {
        let context_hit = if let Some(p) = routed { hit_at(p) } else { hit.clone() };
        ui.data_mut(|data| match &context_hit {
            Some(text) => {
                data.insert_temp(menu_id, text.id);
            }
            None => data.remove::<u64>(menu_id),
        });
    } else if !response.context_menu_opened() {
        ui.data_mut(|data| data.remove::<u64>(menu_id));
    }
    if let Some(id) = ui.data(|data| data.get_temp::<u64>(menu_id))
        && let Some(text) = project.texts().iter().find(|text| text.id == id && filters.text)
        && let Some(menu) =
            pcbcraft_chrome::menu::named_context_with_click(response, format!("canvas_menu:{}:schematic:text:{id}", view.0), routed, |ui| {
                use pcbcraft_chrome::workspace::ToolIcon;
                for (name, icon, key, action) in [
                    ("Properties…", ToolIcon::Settings, keymap.display_or_empty(crate::keymap::SCHEMATIC_EDIT), Action::Properties),
                    ("Move", ToolIcon::Move, keymap.display_or_empty(crate::keymap::SCHEMATIC_MOVE), Action::Move),
                    (
                        "Rotate",
                        ToolIcon::Rotate,
                        keymap.display_or_empty(crate::keymap::SCHEMATIC_ROTATE),
                        Action::Rotate(QuarterTurn::Counterclockwise),
                    ),
                    (
                        "Rotate Clockwise",
                        ToolIcon::Rotate,
                        keymap.display_or_empty(crate::keymap::SCHEMATIC_ROTATE_CW),
                        Action::Rotate(QuarterTurn::Clockwise),
                    ),
                    (
                        "Mirror X",
                        ToolIcon::Mirror,
                        keymap.display_or_empty(crate::keymap::SCHEMATIC_MIRROR_X),
                        Action::Mirror(MirrorAxis::Horizontal),
                    ),
                    (
                        "Mirror Y",
                        ToolIcon::MirrorVertical,
                        keymap.display_or_empty(crate::keymap::SCHEMATIC_MIRROR_Y),
                        Action::Mirror(MirrorAxis::Vertical),
                    ),
                    ("Delete Text", ToolIcon::Delete, "Del".to_owned(), Action::Delete),
                ] {
                    let row = MenuItem::new(name).tool_icon(icon).shortcut(&key);
                    if if matches!(action, Action::Delete) { row.danger() } else { row }.show(ui) {
                        return Some(Click::TextAction(text.clone(), action));
                    }
                }
                None
            })
    {
        return Some(menu.inner);
    }
    if !enabled || ui.ctx().egui_wants_keyboard_input() {
        return None;
    }
    let hovered = hit.is_some();
    let text = hit.or_else(|| selection.single_text().and_then(|id| project.texts().iter().find(|t| t.id == id && filters.text).cloned()))?;
    for (action_id, action) in [
        (crate::keymap::SCHEMATIC_EDIT, Action::Properties),
        (crate::keymap::SCHEMATIC_MOVE, Action::Move),
        (crate::keymap::SCHEMATIC_ROTATE_CW, Action::Rotate(QuarterTurn::Clockwise)),
        (crate::keymap::SCHEMATIC_ROTATE, Action::Rotate(QuarterTurn::Counterclockwise)),
        (crate::keymap::SCHEMATIC_MIRROR_X, Action::Mirror(MirrorAxis::Horizontal)),
        (crate::keymap::SCHEMATIC_MIRROR_Y, Action::Mirror(MirrorAxis::Vertical)),
    ] {
        if keymap.consume(ui.ctx(), action_id) {
            return Some(Some(Click::TextAction(text, action)));
        }
    }
    if keymap.consume_schematic_delete(ui.ctx()) {
        return Some(Some(Click::TextAction(text, Action::Delete)));
    }
    if hovered && response.double_clicked() {
        return Some(Some(Click::TextAction(text, Action::Properties)));
    }
    if hovered && response.clicked() {
        let modifiers = ui.input(|i| i.modifiers);
        return Some(Some(Click::SelectItems(selection.combine(
            &Selection::one_text(text.id),
            modifiers.shift,
            modifiers.ctrl || modifiers.command,
        ))));
    }
    None
}

impl PcbApp {
    /// Open the placement form for a new note in the active schematic.
    pub(super) fn begin_text(&mut self) {
        self.select(Selection::default());
        let Some(source) = self.views.active.input(&self.session) else {
            return;
        };
        let text = Text {
            id: 0,
            text: String::new(),
            at: Point { x_nm: 0, y_nm: 0 },
            rotation: 0,
            height_nm: engine::DEFAULT_HEIGHT_NM,
            align: TextAlign::Start,
        };
        self.text_action(source, text, Action::Properties);
    }

    /// Apply a view-authorized action. Move picks the note up with its anchor on the pointer,
    /// like a net label; rotate and delete are single revision-checked commands.
    pub(super) fn text_action(&mut self, source: ViewInput, mut text: Text, action: Action) {
        match action {
            Action::Properties => {
                let Some(project) = self.views.active.snapshot(&self.session) else {
                    return;
                };
                self.views.active.schematic.tool = None;
                self.dialog = Dialog::Text(Box::new(Edit::new(source, project.sheet_target(), text, self.preferences.units)));
            }
            Action::Move => {
                self.select(Selection::one_text(text.id));
                self.views.active.schematic.tool = Some(Tool::MoveItems {
                    items: Selection::one_text(text.id),
                    origin: text.at,
                    revision: source.revision,
                    pickup: true,
                    disconnect: true,
                });
            }
            Action::Rotate(turn) => {
                text.rotation = turn.degrees(text.rotation);
                self.commit_text(source, text);
            }
            Action::Mirror(axis) => self.run(
                pcbcraft_engine::MIRROR_ITEMS,
                &json!({"items":Selection::one_text(text.id),"axis":axis.as_str(),"expected_revision":source.revision}),
            ),
            Action::Delete => self.run(engine::DELETE, &json!({"id":text.object_id(),"expected_revision":source.revision})),
        }
    }

    /// Commit a placement preview or a canvas edit through the shared engine, which allocates
    /// new identities and refuses invalid notes without partial state.
    pub(super) fn commit_text(&mut self, source: ViewInput, text: Text) {
        let mut params = json!({"text":text.text,"x_nm":text.at.x_nm,"y_nm":text.at.y_nm,"rotation":text.rotation,
            "height_nm":text.height_nm,"align":text.align,"expected_revision":source.revision});
        if text.id != 0 {
            params["id"] = json!(text.object_id());
        }
        self.views.active.schematic.tool = None;
        self.run(if text.id == 0 { engine::ADD } else { engine::SET }, &params);
    }

    /// Place starts the canvas preview for a new note; Apply commits an existing note once.
    /// Cancel and stale forms publish nothing; refusals stay beside the fields.
    pub(super) fn text_dialog(&mut self, ctx: &egui::Context, mut edit: Edit) {
        edit.set_units(self.preferences.units);
        let new = edit.text.id == 0;
        let mut submit = false;
        let action = pcbcraft_chrome::catalog::property_form(
            ctx,
            "sheet_text_properties",
            if new { "Place text" } else { "Text properties" },
            560.,
            if new { "Place" } else { "Apply" },
            |ui| {
                submit |= text_fields(ui, &mut edit, true);
                if let Some(error) = &edit.error {
                    ui.label(shell::error(error));
                }
            },
        );
        if action.close {
            if let Some(view) = self.views.view_mut(edit.source.view()) {
                view.schematic.properties.text_draft = None;
            }
            return;
        }
        if submit || action.primary {
            if !self.views.view(edit.source.view()).is_some_and(|v| v.control_input(&self.session) == Some(edit.source)) {
                self.message = Some("View or project changed; reopen the text action to continue.".into());
                return;
            }
            match edit.read() {
                Ok(text) if new => {
                    self.views.active.schematic.tool = Some(Tool::Text { text, revision: edit.source.revision });
                    return;
                }
                Ok(text) => match self.apply_text_edit(&edit, text) {
                    Ok(()) => {
                        self.repaint_editors(ctx);
                        return;
                    }
                    Err(error) => edit.error = Some(error),
                },
                Err(error) => edit.error = Some(error),
            }
        }
        self.dialog = Dialog::Text(Box::new(edit));
    }

    /// The selected note's properties use the same captured draft as the expanded form.
    pub(super) fn text_inspector(&mut self, ui: &mut Ui, canvas: Rect, area: Rect) -> Option<Rect> {
        let source = self.views.active.input(&self.session)?;
        let project = self.views.active.snapshot(&self.session)?;
        let id = self.views.active.schematic.selection.single_text()?;
        let text = project.texts().iter().find(|t| t.id == id)?.clone();
        let current = Edit::new(source, project.sheet_target(), text, self.preferences.units);
        let mut edit = self
            .views
            .active
            .schematic
            .properties
            .text_draft
            .take()
            .filter(|d| d.source == source && d.text.id == id)
            .unwrap_or_else(|| current.clone());
        edit.set_units(self.preferences.units);
        let (mut apply, mut more) = (false, false);
        let enabled = matches!(self.dialog, Dialog::None);
        let collapsed = self.views.active.schematic.properties.collapsed;
        let width = pcbcraft_chrome::workspace::panels::card_width(canvas, true);
        let (rect, collapse, close) = self.views.active.panels[crate::workspace_panels::PROPERTIES].show_dismissible(
            ui,
            egui::Id::unique(("selection_properties", self.views.host)),
            "Properties",
            canvas,
            area,
            collapsed,
            width,
            |ui| {
                pcbcraft_chrome::properties::inspector_body(ui);
                pcbcraft_chrome::properties::identity(ui, &heading(&edit.text.text), "Text");
                if !enabled {
                    return;
                }
                apply |= text_fields(ui, &mut edit, false);
                let scope = edit.scope();
                if let Some(error) = &edit.error {
                    ui.label(shell::error(error));
                }
                if edit.read().as_ref() != Ok(&current.text) {
                    let response = pcbcraft_chrome::controls::button(ui, "Apply changes");
                    pcbcraft_chrome::automation::publish(ui, &response, format!("{scope}:apply"));
                    apply |= response.clicked();
                    let response = pcbcraft_chrome::controls::button(ui, "Reset changes");
                    pcbcraft_chrome::automation::publish(ui, &response, format!("{scope}:reset"));
                    if response.clicked() {
                        edit = current.clone();
                    }
                }
                let response = pcbcraft_chrome::controls::button(ui, "More properties ↗");
                pcbcraft_chrome::automation::publish(ui, &response, format!("{scope}:more"));
                more = response.clicked();
            },
        );
        if close {
            self.properties_open = false;
        }
        if collapse {
            self.views.active.schematic.properties.collapsed = !collapsed;
        }
        self.views.active.schematic.properties.rect = rect;
        if apply {
            match edit.read().and_then(|text| self.apply_text_edit(&edit, text)) {
                Ok(()) => {
                    self.views.active.schematic.properties.text_draft = None;
                    return Some(rect);
                }
                Err(error) => edit.error = Some(error),
            }
        }
        if more {
            edit.focused = false;
            self.dialog = Dialog::Text(Box::new(edit.clone()));
        }
        self.views.active.schematic.properties.changed_inspector =
            (edit.read().as_ref() != Ok(&current.text)).then(|| (edit.source, self.views.active.schematic.selection.clone()));
        self.views.active.schematic.properties.text_draft = Some(edit);
        Some(rect)
    }

    /// Submit complete note properties to the source sheet and revision in one command.
    fn apply_text_edit(&mut self, edit: &Edit, text: Text) -> Result<(), String> {
        if !self.views.active.accepts(edit.source, &self.session) {
            return Err("View or project changed; reopen properties to continue.".into());
        }
        let params = json!({"sheet":edit.sheet.id(),"id":text.object_id(),"text":text.text,"x_nm":text.at.x_nm,"y_nm":text.at.y_nm,
            "rotation":text.rotation,"height_nm":text.height_nm,"align":text.align,"expected_revision":edit.source.revision});
        self.session.apply(engine::SET, &params).map_err(|e| e.to_string())?;
        self.views.sync(&self.session);
        self.message = None;
        Ok(())
    }
}

/// A note's first line with text for the Properties heading, followed by an ellipsis when more
/// lines follow, so a multi-line note keeps a one-line heading.
fn heading(text: &str) -> String {
    let mut lines = text.lines().filter(|line| !line.trim().is_empty());
    let first = lines.next().unwrap_or_default();
    if lines.next().is_some() { format!("{first} …") } else { first.to_owned() }
}

/// Text, height, orientation, alignment and, for an existing note, position. The text is a
/// multi-line field, where Enter starts a new line. Returns whether Enter was pressed in one
/// of the single-line fields.
fn text_fields(ui: &mut Ui, edit: &mut Edit, focus: bool) -> bool {
    use pcbcraft_chrome::properties as form;
    let scope = edit.scope();
    let body = form::named_text_area(ui, "Text", &mut edit.text.text, format!("{scope}:text"), 3, engine::MAX_CHARS);
    if focus && !edit.focused {
        body.request_focus();
        edit.focused = true;
    }
    let mut enter = form::named_text(ui, "Height", &mut edit.height, format!("{scope}:height")).lost_focus();
    form::named_rotation(ui, &mut edit.text.rotation, &format!("{scope}:rotation"));
    let mut align = match edit.text.align {
        TextAlign::Start => "start",
        TextAlign::Middle => "middle",
        TextAlign::End => "end",
    }
    .to_owned();
    form::named_choice(
        ui,
        "Alignment",
        ui.scope_id().with("text_align"),
        &mut align,
        &[("start", "Start".into()), ("middle", "Middle".into()), ("end", "End".into())],
        &format!("{scope}:alignment"),
    );
    edit.text.align = match align.as_str() {
        "middle" => TextAlign::Middle,
        "end" => TextAlign::End,
        _ => TextAlign::Start,
    };
    if edit.text.id != 0 {
        enter |= form::named_text(ui, "X", &mut edit.x, format!("{scope}:x")).lost_focus();
        enter |= form::named_text(ui, "Y", &mut edit.y, format!("{scope}:y")).lost_focus();
    }
    enter && ui.input(|i| i.key_pressed(Key::Enter))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Note lettering ends in round discs and keeps one-point paths such as the dot of `i` (#759).
    #[test]
    fn note_lettering_has_round_ends_and_keeps_dots() {
        let point = |x_nm, y_nm| Point { x_nm, y_nm };
        let paths = vec![vec![point(0, 0), point(10, 0)], vec![point(5, 20)]];
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            stroke_paths(ui.painter(), &paths, |p| Pos2::new(p.x_nm as f32, p.y_nm as f32), 4., egui::Color32::WHITE);
        });
        output.textures_delta.clear();
        let shapes: Vec<_> = output.shapes.iter().map(|clipped| &clipped.shape).collect();
        let discs: Vec<_> = shapes.iter().filter_map(|s| if let egui::Shape::Circle(c) = s { Some(c) } else { None }).collect();
        assert_eq!(discs.len(), 3, "a disc at each path point, including the lone dot");
        assert!(discs.iter().all(|c| (c.radius - 2.).abs() < 1e-3));
        assert!(discs.iter().any(|c| c.center == Pos2::new(5., 20.)), "the dot is drawn");
        assert!(!shapes.iter().any(|s| matches!(s, egui::Shape::Path(_))), "no mitred polyline");
    }
}
