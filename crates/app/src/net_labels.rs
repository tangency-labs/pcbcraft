//! Named-net tools submit the same engine commands as headless and live MCP clients.
use crate::{
    Dialog, PcbApp, ViewInput,
    schematic_canvas::{Camera, Click, Tool},
};
use egui::{Key, Painter, Pos2, Rect, Response, Ui};
use pcbcraft_chrome::{MenuItem, Tokens, net_label as chrome, shell};
use pcbcraft_engine::{
    Project, SheetTarget,
    net_labels::{self as engine, Label, Style},
    schematic::{
        Point, QuarterTurn, TextAlign, WireEndpoint,
        fields::{Layout, VerticalAlign},
    },
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

/// Canvas and toolbar actions share one typed routing path.
#[derive(Clone, Copy, Debug)]
pub(super) enum Action {
    Properties,
    EditText,
    Move,
    Rotate(QuarterTurn),
    Delete,
}

/// A property form retains its source view, sheet and revision until submission.
#[derive(Clone, Debug)]
pub(super) struct Edit {
    pub(super) source: ViewInput,
    sheet: SheetTarget,
    label: Label,
    orient_to_pin: bool,
    error: Option<String>,
    focused: bool,
    x: String,
    y: String,
    anchor: Option<egui::Align2>,
    units: pcbcraft_chrome::units::Unit,
    /// The net's class names, read once per draft because that builds the net graph. The outer
    /// `None` is not read yet; the inner one is a label without a supported net.
    classes: Option<Option<Vec<String>>>,
}

impl Edit {
    /// The inline and expanded forms address the same net label in its own view.
    fn scope(&self) -> String {
        format!("properties:{}:net_label:{}", self.source.view().0, self.label.id)
    }

    /// Capture a net marker's complete property draft without changing its electrical anchor.
    fn new(source: ViewInput, sheet: SheetTarget, label: Label, units: pcbcraft_chrome::units::Unit) -> Self {
        let x = pcbcraft_chrome::units::edit_label(label.at.x_nm, units);
        let y = pcbcraft_chrome::units::edit_label(label.at.y_nm, units);
        let orient_to_pin = label.id == 0;
        Self { source, sheet, label, orient_to_pin, error: None, focused: false, x, y, anchor: None, units, classes: None }
    }

    /// Parse both axes and text together so invalid appearance cannot partially rename a net.
    fn read(&self) -> Result<Label, String> {
        let mut label = self.label.clone();
        label.at = Point {
            x_nm: pcbcraft_chrome::units::parse_length(&self.x, self.units).map_err(|e| format!("X: {e}"))?,
            y_nm: pcbcraft_chrome::units::parse_length(&self.y, self.units).map_err(|e| format!("Y: {e}"))?,
        };
        // Preserve legacy data until the user chooses a justification.
        if let Some(choice) = self.anchor.or_else(|| (label.id == 0 && !label.style.global()).then_some(chrome::DEFAULT_ANCHOR)) {
            let layout = label.text.get_or_insert_with(Layout::default);
            layout.align = match choice.x() {
                egui::Align::Min => TextAlign::Start,
                egui::Align::Center => TextAlign::Middle,
                egui::Align::Max => TextAlign::End,
            };
            layout.vertical_align = Some(match choice.y() {
                egui::Align::Min => VerticalAlign::Top,
                egui::Align::Center => VerticalAlign::Center,
                egui::Align::Max => VerticalAlign::Bottom,
            });
            layout.offset = None;
            layout.rotation = 0;
        }
        Ok(label)
    }
}

/// Map physical name appearance into chrome without importing engine types into the UI crate.
pub(crate) fn visual_text(label: &Label, step: f32, clearance_nm: i64) -> Option<chrome::Text> {
    visual_text_at(label, step, label.rotation, clearance_nm)
}

/// Use the same placement angle for justified names and their preview glyphs.
fn visual_text_at(label: &Label, step: f32, rotation: u16, clearance_nm: i64) -> Option<chrome::Text> {
    let text = label.text.as_ref()?;
    let anchor = anchor(label);
    Some(chrome::Text {
        clearance: step * clearance_nm as f32 / pcbcraft_engine::schematic::GRID_NM as f32,
        height: step * text.height_nm as f32 / pcbcraft_engine::schematic::GRID_NM as f32,
        rotation: label.name_rotation_at(rotation),
        align: anchor.x(),
        vertical_align: text.vertical_align.map(|_| anchor.y()),
        visible: text.visible,
        show_name: text.show_name,
    })
}

/// The snapped geometry shared by preview painting and the placement command.
#[derive(Clone, Copy)]
pub(super) struct Placement {
    pub at: Point,
    pub rotation: u16,
}

impl Placement {
    /// Commit the same absolute lettering angle shown by the placement preview.
    fn apply(self, label: &Label) -> Label {
        let mut placed = label.clone();
        placed.at = self.at;
        set_rotation(&mut placed, self.rotation);
        placed
    }
}

/// Map a label's style and global shape into presentation without making chrome depend on
/// the engine. A shape on anything but a global label is not drawn; validation refuses it.
pub(super) fn visual(label: &Label) -> chrome::Style {
    use pcbcraft_engine::net_labels::Shape;
    match label.style {
        Style::Local => chrome::Style::Local,
        Style::Global => chrome::Style::Global(label.shape.map(|shape| match shape {
            Shape::Input => chrome::Shape::Input,
            Shape::Output => chrome::Shape::Output,
            Shape::Bidirectional => chrome::Shape::Bidirectional,
            Shape::TriState => chrome::Shape::TriState,
            Shape::Passive => chrome::Shape::Passive,
        })),
        Style::Bus => chrome::Style::Bus,
    }
}

/// Measure name/glyph bounds without adding any shapes to the scene.
pub(super) fn bounds(project: &Project, painter: &egui::Painter, camera: &Camera, rect: Rect, label: &Label) -> Rect {
    chrome::bounds_with_text(
        painter,
        camera.screen(label.at, rect),
        &project.resolved_net_name(&label.name),
        visual(label),
        label.rotation,
        camera.unit_step(),
        visual_text(label, camera.unit_step(), project.net_label_clearance_nm()).as_ref(),
    )
}

/// Resolve exact local physical contacts for painting, independently of matching remote net
/// names. Prepare each route once and stop checking anchors after their first contact. A bus
/// label is no contact, so it neither attaches nor is attached by a label sharing its anchor.
pub(super) fn attached(project: &Project) -> BTreeSet<u64> {
    let mut remaining = BTreeMap::<(i64, i64), Vec<u64>>::new();
    for label in project.net_labels().iter().filter(|label| label.style.contact()) {
        remaining.entry((label.at.x_nm, label.at.y_nm)).or_default().push(label.id);
    }
    let mut attached = BTreeSet::new();
    if remaining.is_empty() {
        return attached;
    }
    remaining.retain(|_, ids| {
        if ids.len() > 1 {
            attached.extend(ids.iter().copied());
            false
        } else {
            true
        }
    });
    // The hierarchy iterator includes named anchors themselves; an anchor is not its own contact.
    for at in project.symbols().iter().flat_map(|s| s.pins()).chain(
        project.hierarchy_endpoints().filter(|(end, _)| !matches!(end, pcbcraft_engine::schematic::WireEndpoint::NetLabel(_))).map(|(_, at)| at),
    ) {
        if let Some(ids) = remaining.remove(&(at.x_nm, at.y_nm)) {
            attached.extend(ids);
        }
    }
    for wire in project.wires() {
        if remaining.is_empty() {
            break;
        }
        let path = project.wire_path(wire);
        remaining.retain(|&(x_nm, y_nm), ids| {
            if pcbcraft_engine::wire::path_contains_point(&path, Point { x_nm, y_nm }) {
                attached.extend(ids.iter().copied());
                false
            } else {
                true
            }
        });
    }
    attached
}

/// Whether the hovered ink belongs to a named anchor; shared shortcut routing uses this before
/// component hotkeys so editing an enabled label cannot also edit a component beneath it.
pub(super) fn hovered(project: &Project, camera: &Camera, ctx: &egui::Context, at: Pos2, filters: crate::selection_filters::Filters) -> bool {
    let Some(rect) = camera.schematic_rect() else {
        return false;
    };
    project.net_labels().iter().filter(|label| filters.allows_net_label(label.style)).any(|label| {
        chrome::bounds_with_text(
            &ctx.debug_painter(),
            camera.screen(label.at, rect),
            &project.resolved_net_name(&label.name),
            visual(label),
            label.rotation,
            camera.unit_step(),
            visual_text(label, camera.unit_step(), project.net_label_clearance_nm()).as_ref(),
        )
        .contains(at)
    })
}

/// Paint committed labels and pointer previews using the same geometry as picking. Name hover
/// outlines follow the owning view's input/filter state and do not change electrical selection.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint(
    painter: &Painter,
    rect: Rect,
    camera: &Camera,
    project: &Project,
    tool: Option<&Tool>,
    placement: Option<Placement>,
    selected: &pcbcraft_engine::selection::Selection,
    net: Option<&std::collections::BTreeSet<pcbcraft_engine::schematic::WireEndpoint>>,
    editing: Option<&crate::inline_text::Target>,
    hatch_unconfirmed_previews: bool,
    preview_selection: bool,
) {
    let attached = attached(project);
    let moving = match tool {
        Some(Tool::NetLabel { label, .. }) => Some(label),
        _ => None,
    };
    let step = camera.unit_step();
    let references = crate::page_references::Shown::of(project, step);
    let refer = |label: &Label, at: Pos2, rotation: u16| {
        if let Some(references) = references.as_ref().filter(|_| label.style.global()) {
            let end = chrome::tag_end(painter, at, &project.resolved_net_name(&label.name), rotation, step);
            // Text stays upright, so it runs back towards the tag on the far sides.
            let align = if matches!(rotation, 180 | 270) { TextAlign::End } else { TextAlign::Start };
            let end = end + (end - at).normalized() * (step / 2.);
            references.paint(painter, WireEndpoint::NetLabel(label.id), end, align, rotation % 180 == 90, Tokens::drawing().text);
        }
    };
    for label in project.net_labels().iter().filter(|label| moving.is_none_or(|m| m.id != label.id)) {
        refer(label, camera.screen(label.at, rect), label.rotation);
        let mut appearance = visual_text(label, camera.unit_step(), project.net_label_clearance_nm());
        if matches!(editing,Some(crate::inline_text::Target::NetName(id)) if *id==label.id) {
            let hidden = label.text.clone().unwrap_or_default();
            let hidden_label = Label { text: Some(pcbcraft_engine::schematic::fields::Layout { visible: false, ..hidden }), ..label.clone() };
            appearance = visual_text(&hidden_label, camera.unit_step(), project.net_label_clearance_nm());
        }
        let is_selected = selected.net_labels.contains(&label.object_id());
        chrome::paint_with_text_state(
            painter,
            camera.screen(label.at, rect),
            &project.resolved_net_name(&label.name),
            visual(label),
            label.rotation,
            camera.unit_step(),
            if is_selected {
                Tokens::drawing().accent
            } else if net.is_some_and(|net| net.contains(&pcbcraft_engine::schematic::WireEndpoint::NetLabel(label.id))) {
                Tokens::drawing().schematic_highlight
            } else {
                Tokens::drawing().text
            },
            attached.contains(&label.id),
            appearance.as_ref(),
            pcbcraft_chrome::preview_style::PreviewState::commit(hatch_unconfirmed_previews && preview_selection && is_selected),
        );
    }
    if let Some(label) = moving
        && let Some(Placement { at, rotation }) = placement
    {
        refer(label, camera.screen(at, rect), rotation);
        chrome::paint_with_text_state(
            painter,
            camera.screen(at, rect),
            &project.resolved_net_name(&label.name),
            visual(label),
            rotation,
            camera.unit_step(),
            Tokens::drawing().accent,
            attached.contains(&label.id),
            visual_text_at(label, camera.unit_step(), rotation, project.net_label_clearance_nm()).as_ref(),
            pcbcraft_chrome::preview_style::PreviewState::commit(hatch_unconfirmed_previews),
        );
    }
}

/// Resolve property/move/rotate/delete actions on actual label ink. Active placement consumes
/// pointer input until completion or cancellation; no project state changes during a preview.
/// Filters restrict existing ink while explicit placement remains available.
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
    selection: &pcbcraft_engine::selection::Selection,
    placement: Option<Placement>,
    filters: crate::selection_filters::Filters,
    keymap: &crate::keymap::Keymap,
    place: bool,
) -> Option<Option<Click>> {
    if let Some(Tool::NetLabel { label, drag, .. }) = tool {
        if !enabled || ui.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::WindowFocused(false)))) {
            return Some(Some(Click::NetLabelCancel));
        }
        if response.secondary_clicked() {
            return Some(Some(Click::NetLabelCancel));
        }
        if let Some(turn) = keymap.consume_schematic_turn(ui.ctx()) {
            return Some(Some(Click::NetLabelRotate(placement.map_or(label.rotation, |pose| pose.rotation), turn)));
        }
        if drag.is_some() && ui.input(|i| i.pointer.button_released(egui::PointerButton::Primary)) {
            return Some(Some(if response.contains_pointer() {
                placement.map(|pose| Click::NetLabelCommit(pose.apply(label))).unwrap_or(Click::NetLabelCancel)
            } else {
                Click::NetLabelCancel
            }));
        }
        if drag.is_none()
            && (response.clicked() || place)
            && let Some(pose) = placement
        {
            return Some(Some(Click::NetLabelCommit(pose.apply(label))));
        }
        return Some(None);
    }
    if tool.is_some() {
        return None;
    }
    if enabled
        && response.drag_started_by(egui::PointerButton::Primary)
        && !ui.input(|i| i.modifiers.shift || i.modifiers.ctrl || i.modifiers.command)
        && let Some(origin) = ui.input(|i| i.pointer.press_origin())
        && let Some(label) = project
            .net_labels()
            .iter()
            .rev()
            .find(|label| filters.allows_net_label(label.style) && bounds(project, ui.painter(), camera, rect, label).contains(origin))
    {
        if selection.len() <= 1 || !selection.net_labels.contains(&label.object_id()) {
            return Some(Some(Click::NetLabelDrag(label.clone(), camera.screen(label.at, rect) - origin)));
        }
        return None;
    }
    if !enabled && !response.context_menu_opened() {
        return None;
    }
    let menu_id = response.id.with("named_anchor_context");
    let routed = enabled.then(|| crate::editor_workspace::routed_secondary(ui, rect)).flatten();
    let secondary_click = routed.is_some() || response.secondary_clicked();
    if selection.len() > 1 {
        if secondary_click || !response.context_menu_opened() {
            ui.data_mut(|data| data.remove::<u64>(menu_id));
        }
        return None;
    }
    let hit_at = |p| {
        project
            .net_labels()
            .iter()
            .rev()
            .find(|label| filters.allows_net_label(label.style) && bounds(project, ui.painter(), camera, rect, label).contains(p))
            .cloned()
    };
    let hit = response.hover_pos().or_else(|| response.interact_pointer_pos()).and_then(hit_at);
    if secondary_click {
        let context_hit = if let Some(p) = routed { hit_at(p) } else { hit.clone() };
        ui.data_mut(|data| match &context_hit {
            Some(label) => {
                data.insert_temp(menu_id, label.id);
            }
            None => data.remove::<u64>(menu_id),
        });
    } else if !response.context_menu_opened() {
        ui.data_mut(|data| data.remove::<u64>(menu_id));
    }
    // An open menu whose label disappeared (for example by undo) closes rather than
    // letting the generic canvas menu draw in the same popup.
    if let Some(id) = ui.data(|data| data.get_temp::<u64>(menu_id))
        && !project.net_labels().iter().any(|label| label.id == id && filters.allows_net_label(label.style))
    {
        ui.data_mut(|data| data.remove::<u64>(menu_id));
        if response.context_menu_opened() {
            egui::Popup::close_id(ui.ctx(), egui::Popup::default_response_id(response));
            return Some(None);
        }
    }
    if let Some(id) = ui.data(|data| data.get_temp::<u64>(menu_id))
        && let Some(label) = project.net_labels().iter().find(|label| label.id == id && filters.allows_net_label(label.style))
        && let Some(menu) =
            pcbcraft_chrome::menu::named_context_with_click(response, format!("canvas_menu:{}:schematic:net_label:{id}", view.0), routed, |ui| {
                use pcbcraft_chrome::workspace::ToolIcon;
                if MenuItem::new("Edit text…").tool_icon(ToolIcon::Text).show(ui) {
                    return Some(Click::NetLabelAction(label.clone(), Action::EditText));
                }
                if MenuItem::new("Move to New Sheet…").tool_icon(ToolIcon::Sheet).show(ui) {
                    return Some(Click::SplitNetLabel(label.id));
                }
                for (name, icon, action) in [
                    ("Properties…", ToolIcon::Settings, Action::Properties),
                    ("Move", ToolIcon::Move, Action::Move),
                    ("Rotate", ToolIcon::Rotate, Action::Rotate(QuarterTurn::Counterclockwise)),
                    ("Rotate Clockwise", ToolIcon::Rotate, Action::Rotate(QuarterTurn::Clockwise)),
                    ("Delete Net Label", ToolIcon::Delete, Action::Delete),
                ] {
                    let row = MenuItem::new(name).tool_icon(icon);
                    if if matches!(action, Action::Delete) { row.danger() } else { row }.show(ui) {
                        return Some(Click::NetLabelAction(label.clone(), action));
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
    let label = hit.or_else(|| {
        selection.single_net_label().and_then(|id| project.net_labels().iter().find(|l| l.id == id && filters.allows_net_label(l.style)).cloned())
    })?;
    for (action_id, action) in [
        (crate::keymap::SCHEMATIC_EDIT, Action::Properties),
        (crate::keymap::SCHEMATIC_MOVE, Action::Move),
        (crate::keymap::SCHEMATIC_ROTATE_CW, Action::Rotate(QuarterTurn::Clockwise)),
        (crate::keymap::SCHEMATIC_ROTATE, Action::Rotate(QuarterTurn::Counterclockwise)),
    ] {
        if keymap.consume(ui.ctx(), action_id) {
            return Some(Some(Click::NetLabelAction(label, action)));
        }
    }
    if keymap.consume_schematic_delete(ui.ctx()) {
        return Some(Some(Click::NetLabelAction(label, Action::Delete)));
    }
    if hovered && response.double_clicked() {
        return Some(Some(Click::NetLabelAction(label, Action::Properties)));
    }
    // Keep the anchor available to click-to-wire; clicking ink selects only this marker.
    if hovered && response.clicked() && response.hover_pos().is_some_and(|p| camera.screen(label.at, rect).distance(p) > 6.) {
        let modifiers = ui.input(|i| i.modifiers);
        return Some(Some(Click::SelectItems(selection.combine(
            &pcbcraft_engine::selection::Selection::one_net_label(label.id),
            modifiers.shift,
            modifiers.ctrl || modifiers.command,
        ))));
    }
    None
}

impl PcbApp {
    /// Start a GND placement directly in the active schematic, without a chooser or property
    /// form. Only the canvas commit edits history; the preview keeps the current repeat mode.
    pub(super) fn begin_ground(&mut self, ctx: &egui::Context) {
        if self.views.active.input(&self.session).is_none() {
            return;
        }
        let Some(definition) = self.session.libraries().latest_symbol("power", "gnd") else {
            self.message = Some("The Ground library definition is unavailable; check Library Sources.".into());
            return;
        };
        self.parts.close(ctx);
        self.parts.release_focus(ctx);
        self.select(Default::default());
        self.begin_template(crate::parts_browser::Placement::new(definition));
    }

    /// Open a captured form. A new marker has ID zero until the engine allocates its identity,
    /// and it starts with an empty name for the person to type; Place stays disabled until then.
    pub(super) fn begin_net_label(&mut self, style: Style) {
        self.select(Default::default());
        let Some(source) = self.views.active.input(&self.session) else {
            return;
        };
        let label = Label { id: 0, name: String::new(), style, shape: None, at: Point { x_nm: 0, y_nm: 0 }, rotation: 0, text: None };
        self.net_label_action(source, label, Action::Properties);
    }
    /// Apply only view-authorized actions; property edits and previews retain the source revision.
    pub(super) fn net_label_action(&mut self, source: ViewInput, mut label: Label, action: Action) {
        match action {
            Action::EditText => self.begin_inline_text(source, crate::inline_text::Target::NetName(label.id)),
            Action::Properties => {
                let Some(project) = self.views.active.snapshot(&self.session) else {
                    return;
                };
                self.views.active.schematic.tool = None;
                let edit = Edit::new(source, project.sheet_target(), label, self.preferences.units);
                self.dialog = Dialog::NetLabel(Box::new(edit));
            }
            Action::Move => {
                self.views.active.schematic.tool = Some(Tool::NetLabel { label, revision: source.revision, drag: None, orient_to_pin: false });
            }
            Action::Rotate(turn) => {
                let rotation = turn.degrees(label.rotation);
                set_rotation(&mut label, rotation);
                self.commit_net_label(source, label);
            }
            Action::Delete => self.run(engine::DELETE, &json!({"id":label.object_id(),"expected_revision":source.revision})),
        }
    }
    /// Commit one completed preview through the shared engine, which allocates new identities.
    /// Existing marker moves retain touching wires independent of placement order. Text-only
    /// edits leave the electrical anchor fixed, and failures publish no partial state.
    pub(super) fn commit_net_label(&mut self, source: ViewInput, label: Label) {
        let repeat = label.id == 0 && self.parts.repeats();
        let orient_to_pin = matches!(&self.views.active.schematic.tool, Some(Tool::NetLabel { orient_to_pin: true, .. }));
        let mut next = label.clone();
        if orient_to_pin {
            set_rotation(&mut next, 0);
        }
        let mut params = json!({"name":label.name,"style":label.style,"x_nm":label.at.x_nm,"y_nm":label.at.y_nm,"rotation":label.rotation,"expected_revision":source.revision});
        if let Some(text) = &label.text {
            params["text"] = json!(text);
        }
        if label.id != 0 {
            params["id"] = json!(label.object_id());
            params["keep_connected"] = json!(true);
        }
        self.run(if label.id == 0 { engine::ADD } else { engine::SET }, &params);
        self.views.active.schematic.tool = None;
        if repeat && self.message.is_none() && self.session.revision() > source.revision {
            self.views.active.schematic.tool = Some(Tool::NetLabel { label: next, revision: self.session.revision(), drag: None, orient_to_pin });
        }
    }
    /// Place starts a new marker preview; Apply commits an existing marker edit once.
    /// Cancel/stale forms never publish data, and engine errors stay visible beside the fields.
    /// With an empty name the primary action is disabled and Enter submits nothing.
    pub(super) fn net_label_dialog(&mut self, ctx: &egui::Context, mut edit: Edit) {
        edit.set_units(self.preferences.units);
        let title = if edit.label.id == 0 { "Place net label" } else { "Net label properties" };
        let mut submit = false;
        let named = !edit.label.name.trim().is_empty();
        let action = pcbcraft_chrome::catalog::property_form_enabled(
            ctx,
            "net_label_properties",
            title,
            760.,
            if edit.label.id == 0 { "Place" } else { "Apply" },
            named,
            |ui| {
                submit |= label_fields(ui, &mut edit, true);
                if let Some(error) = &edit.error {
                    ui.label(shell::error(error));
                }
            },
        );
        if action.close {
            if let Some(view) = self.views.view_mut(edit.source.view()) {
                view.schematic.properties.net_draft = None;
            }
            return;
        }
        submit |= action.primary;
        // Typing into an empty field enables the action from the next frame; this frame's
        // Enter still needs a name.
        submit &= !edit.label.name.trim().is_empty();
        if submit {
            if !self.views.view(edit.source.view()).is_some_and(|v| v.control_input(&self.session) == Some(edit.source)) {
                self.message = Some("View or project changed; reopen the label action to continue.".into());
                return;
            }
            match edit.read() {
                Ok(label)
                    if label.name.is_empty()
                        || label.name.trim() != label.name
                        || label.name.chars().count() > 200
                        || label.name.chars().any(char::is_control) =>
                {
                    edit.error = Some("Enter a net name of 1–200 characters without surrounding whitespace or control characters.".into());
                }
                // Refuse a malformed bus name here, beside the fields, before a placement starts.
                Ok(label) if label.style == Style::Bus && engine::bus::members(&label.name).is_err() => {
                    edit.error = engine::bus::members(&label.name).err().map(|reason| format!("Enter a bus name such as D[0..7]: {reason}."));
                }
                Ok(label) if label.id == 0 => {
                    self.views.active.schematic.tool =
                        Some(Tool::NetLabel { label, revision: edit.source.revision, drag: None, orient_to_pin: edit.orient_to_pin });
                    return;
                }
                Ok(label) => match self.apply_label_edit(&edit, label) {
                    Ok(()) => {
                        self.repaint_editors(ctx);
                        return;
                    }
                    Err(error) => edit.error = Some(error),
                },
                Err(error) => edit.error = Some(error),
            }
        }
        self.dialog = Dialog::NetLabel(Box::new(edit));
    }

    /// Text labels use the same captured property draft in the inspector and expanded form.
    pub(super) fn net_label_inspector(&mut self, ui: &mut Ui, canvas: Rect, area: Rect) -> Option<Rect> {
        let source = self.views.active.input(&self.session)?;
        let project = self.views.active.snapshot(&self.session)?;
        let id = self.views.active.schematic.selection.single_net_label()?;
        let label = project.net_labels().iter().find(|l| l.id == id)?.clone();
        let current = Edit::new(source, project.sheet_target(), label, self.preferences.units);
        let mut edit = self
            .views
            .active
            .schematic
            .properties
            .net_draft
            .take()
            .filter(|d| d.source == source && d.label.id == id)
            .unwrap_or_else(|| current.clone());
        edit.set_units(self.preferences.units);
        let mut apply = false;
        let mut more = false;
        let mut net_rules = false;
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
                pcbcraft_chrome::properties::identity(ui, &edit.label.name, "Net label");
                if !enabled {
                    return;
                }
                apply |= label_fields(ui, &mut edit, false);
                let scope = edit.scope();
                if let Some(error) = &edit.error {
                    ui.label(shell::error(error));
                }
                if edit.read().as_ref() != Ok(&current.label) {
                    let response = pcbcraft_chrome::controls::button(ui, "Apply changes");
                    pcbcraft_chrome::automation::publish(ui, &response, format!("{scope}:apply"));
                    apply |= response.clicked();
                    let response = pcbcraft_chrome::controls::button(ui, "Reset changes");
                    pcbcraft_chrome::automation::publish(ui, &response, format!("{scope}:reset"));
                    if response.clicked() {
                        edit = Edit { classes: edit.classes.take(), ..current.clone() };
                    }
                }
                let response = pcbcraft_chrome::controls::button(ui, "More properties ↗");
                pcbcraft_chrome::automation::publish(ui, &response, format!("{scope}:more"));
                more = response.clicked();
                if current.label.style.contact() {
                    let response =
                        ui.add_enabled_ui(edit.read().as_ref() == Ok(&current.label), |ui| pcbcraft_chrome::controls::button(ui, "Net rules…")).inner;
                    pcbcraft_chrome::automation::publish(ui, &response, format!("{scope}:net_rules"));
                    net_rules = response.clicked();
                    let classes = edit.classes.get_or_insert_with(|| {
                        let endpoint = WireEndpoint::NetLabel(id);
                        crate::net_appearance::endpoint_class_names(self.session.project()?, edit.sheet, endpoint)
                    });
                    if let Some(names) = classes {
                        crate::net_appearance::class_row(ui, names);
                    }
                }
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
            match edit.read().and_then(|label| self.apply_label_edit(&edit, label)) {
                Ok(()) => {
                    self.views.active.schematic.properties.net_draft = None;
                    return Some(rect);
                }
                Err(error) => edit.error = Some(error),
            }
        }
        if more {
            edit.focused = false;
            self.dialog = Dialog::NetLabel(Box::new(edit.clone()));
        }
        if net_rules {
            self.begin_net_rules();
        }
        self.views.active.schematic.properties.changed_inspector =
            (edit.read().as_ref() != Ok(&current.label)).then(|| (edit.source, self.views.active.schematic.selection.clone()));
        self.views.active.schematic.properties.net_draft = Some(edit);
        self.views.active.schematic.properties.rect = rect;
        Some(rect)
    }

    /// Submit complete marker properties and retained contacts atomically to the source
    /// sheet/revision, using the current automatic route-cleanup preference for moves.
    fn apply_label_edit(&mut self, edit: &Edit, label: Label) -> Result<(), String> {
        if !self.views.active.accepts(edit.source, &self.session) {
            return Err("View or project changed; reopen properties to continue.".into());
        }
        let mut params = json!({"sheet":edit.sheet.id(),"id":label.object_id(),"name":label.name,"style":label.style,"x_nm":label.at.x_nm,"y_nm":label.at.y_nm,"rotation":label.rotation,"expected_revision":edit.source.revision,"keep_connected":true,"auto_heal":self.preferences.auto_heal_wires});
        if let Some(text) = label.text {
            params["text"] = json!(text);
        }
        self.session.apply(engine::SET, &params).map_err(|e| e.to_string())?;
        self.views.sync(&self.session);
        self.message = None;
        Ok(())
    }
}

impl Edit {
    /// Display-unit changes reformat valid coordinates and text settings without applying them.
    fn set_units(&mut self, unit: pcbcraft_chrome::units::Unit) {
        if self.units == unit {
            return;
        }
        for value in [&mut self.x, &mut self.y] {
            if let Ok(nm) = pcbcraft_chrome::units::parse_length(value, self.units) {
                *value = pcbcraft_chrome::units::edit_label(nm, unit);
            }
        }
        self.units = unit;
    }
}

/// An explicit turn opts an automatic local or bus name into grid placement.
pub(super) fn set_rotation(label: &mut Label, rotation: u16) {
    if label.rotation == rotation {
        return;
    }
    if label.id != 0 && label.text.is_none() && !label.style.global() {
        label.text = Some(Layout { vertical_align: Some(VerticalAlign::Bottom), align: TextAlign::Start, ..Layout::default() });
    }
    label.rotation = rotation;
}

/// Show legacy automatic placement until a grid point is chosen.
fn anchor(label: &Label) -> egui::Align2 {
    use egui::{Align, Align2};
    let Some(layout) = &label.text else {
        return if label.style.global() { Align2::CENTER_CENTER } else { chrome::DEFAULT_ANCHOR };
    };
    let x = match layout.align {
        TextAlign::Start => Align::Min,
        TextAlign::Middle => Align::Center,
        TextAlign::End => Align::Max,
    };
    let y = match layout.vertical_align.unwrap_or(if label.style.global() { VerticalAlign::Center } else { VerticalAlign::Bottom }) {
        VerticalAlign::Top => Align::Min,
        VerticalAlign::Center => Align::Center,
        VerticalAlign::Bottom => Align::Max,
    };
    Align2([x, y])
}

/// Text-label properties edit name, scope and placement through the shared label command.
/// With `focus`, the name field takes focus once with its text selected, so typing replaces
/// it; an empty name shows a style-appropriate example as a greyed hint.
fn label_fields(ui: &mut Ui, edit: &mut Edit, focus: bool) -> bool {
    use pcbcraft_chrome::properties as form;
    let scope = edit.scope();
    let hint = if edit.label.style == Style::Bus { "e.g. D[0..7]" } else { "e.g. RESET" };
    let name = form::named_text_with_hint(ui, "Net name", &mut edit.label.name, hint, format!("{scope}:name"));
    if focus && !edit.focused {
        pcbcraft_chrome::controls::focus_and_select_all(ui, &name, &edit.label.name);
        edit.focused = true;
    }
    let enter = name.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
    // A blocked Enter on an empty name keeps typing in the field.
    if enter && edit.label.name.trim().is_empty() {
        name.request_focus();
    }
    let mut key = match edit.label.style {
        Style::Local => "local",
        Style::Global => "global",
        Style::Bus => "bus",
    }
    .to_owned();
    form::named_choice(
        ui,
        "Scope",
        ui.scope_id().with("label_style"),
        &mut key,
        &[("local", "Local".into()), ("global", "Global".into()), ("bus", "Bus".into())],
        &format!("{scope}:scope"),
    );
    edit.label.style = match key.as_str() {
        "global" => Style::Global,
        "bus" => Style::Bus,
        _ => Style::Local,
    };
    if edit.label.id == 0 {
        let mut rotation = if edit.orient_to_pin { "auto".into() } else { edit.label.rotation.to_string() };
        form::named_choice(
            ui,
            "Rotation",
            ui.scope_id().with("label_rotation"),
            &mut rotation,
            &[("auto", "Auto (follow pin)".into()), ("0", "0°".into()), ("90", "90°".into()), ("180", "180°".into()), ("270", "270°".into())],
            &format!("{scope}:rotation"),
        );
        edit.orient_to_pin = rotation == "auto";
        set_rotation(&mut edit.label, rotation.parse().unwrap_or(0));
    } else {
        let mut rotation = edit.label.rotation;
        form::named_rotation(ui, &mut rotation, &format!("{scope}:rotation"));
        set_rotation(&mut edit.label, rotation);
    }
    let current = edit.anchor.unwrap_or_else(|| anchor(&edit.label));
    if let Some(choice) = form::text_anchor(ui, current, &format!("{scope}:anchor")) {
        edit.anchor = Some(choice);
    }
    let position_enter = if edit.label.id != 0 {
        let x = form::named_text(ui, "X", &mut edit.x, format!("{scope}:x"));
        let y = form::named_text(ui, "Y", &mut edit.y, format!("{scope}:y"));
        (x.lost_focus() || y.lost_focus()) && ui.input(|i| i.key_pressed(Key::Enter))
    } else {
        false
    };
    enter || position_enter
}
