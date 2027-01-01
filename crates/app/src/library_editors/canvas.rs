//! Original canvas tools project native primitives through existing Craft painters.
use super::*;
use crate::path_edit::{Canvas as PathCanvas, Drag as PathDrag, VertexAction};
use egui::{Rect, vec2};
use pcbcraft_chrome::menu::CheckKind;
use pcbcraft_chrome::{Tokens, board, grid, workspace};
use pcbcraft_engine::{
    authoring::Primitive,
    board::definition::{self as foot, CopperBinding, GraphicPurpose, PadShape},
    library_graphics::{Fill, Graphic, LetteringFills},
    schematic::{ElectricalType, Point, TextAlign},
};

/// Resolve local copper while keeping the separately drawn drill centered on the pad anchor.
fn mounting_land(pad: &foot::RectPad) -> Option<pcbcraft_engine::board::view::PadLand> {
    pad.mounting_land()?.place(pad.center, &|point| point)
}

mod paths;
#[cfg(test)]
mod resize_pin_tests;
mod selection_halo;
mod shape_handles;
use paths::DefinitionPath;

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Place {
    Pin,
    Pad,
    NonPlatedHole,
    Line,
    Rectangle,
    Circle,
    Text,
    Arc,
    Polyline,
    PolygonPad,
    Courtyard,
}
#[derive(Clone, Debug, Default)]
pub(super) enum Tool {
    #[default]
    Select,
    Draw {
        kind: Place,
        start: Option<Point>,
        revision: u64,
    },
    MoveGroup {
        objects: Vec<u64>,
        originals: Vec<Primitive>,
        anchor: Point,
        revision: u64,
    },
    Paste {
        primitives: Vec<Primitive>,
        anchor: Point,
        revision: u64,
    },
    Box {
        start: egui::Pos2,
        initial: std::collections::BTreeSet<u64>,
    },
    Polyline {
        kind: Place,
        points: Vec<Point>,
        revision: u64,
    },
    Courtyard {
        points: Vec<Point>,
        revision: u64,
    },
    DragCourtyardVertex {
        object: u64,
        vertex: usize,
        original: Primitive,
        revision: u64,
    },
    EditPath {
        object: u64,
        drag: PathDrag,
        revision: u64,
    },
    /// Dragging one handle of a selected rectangle or circle; release commits one edit.
    ResizeShape {
        object: u64,
        handle: shape_handles::Handle,
        original: Primitive,
        revision: u64,
    },
    VertexMenu {
        object: u64,
        revision: u64,
        action: VertexAction,
    },
    Move {
        object: u64,
        original: Primitive,
        revision: u64,
    },
}
impl Tool {
    /// Focus changes discard these previews. Arming a tool without a first point is safe.
    pub(super) fn has_pending_input(&self) -> bool {
        match self {
            Self::Select | Self::Draw { start: None, .. } => false,
            Self::Polyline { points, .. } | Self::Courtyard { points, .. } => !points.is_empty(),
            Self::Draw { start: Some(_), .. }
            | Self::MoveGroup { .. }
            | Self::Paste { .. }
            | Self::Box { .. }
            | Self::DragCourtyardVertex { .. }
            | Self::EditPath { .. }
            | Self::ResizeShape { .. }
            | Self::VertexMenu { .. }
            | Self::Move { .. } => true,
        }
    }
}
/// Grid colour for a definition kind: the canvas scheme's grid on a footprint's board canvas and
/// the schematic grid colour on a symbol's canvas, matching the workspaces that use them.
pub(crate) fn grid_ink(kind: Kind) -> egui::Color32 {
    if kind == Kind::Footprint { pcbcraft_chrome::canvas_scheme::active().grid } else { Tokens::drawing().canvas_grid }
}

/// Vertex and resize handle colour for a definition kind: the canvas scheme's selection colour
/// on a footprint, the drawing accent on a symbol, which the PCB scheme never recolours.
pub(super) fn handle_color(kind: Kind) -> egui::Color32 {
    if kind == Kind::Footprint { pcbcraft_chrome::canvas_scheme::active().selection } else { Tokens::drawing().accent }
}

/// Use the existing drawing-tool glyphs in Browser rows, without deriving identity from labels.
pub(super) fn browser_icon(primitive: &Primitive) -> pcbcraft_chrome::workspace::ToolIcon {
    use pcbcraft_chrome::workspace::ToolIcon;
    match primitive {
        Primitive::Pin { .. } => ToolIcon::Pin,
        Primitive::Pad { .. } => ToolIcon::Pad,
        Primitive::Rectangle { .. } | Primitive::Outline { .. } => ToolIcon::Rectangle,
        Primitive::Circle { .. } | Primitive::NonPlatedHole { .. } => ToolIcon::Circle,
        Primitive::Text { .. } | Primitive::Silkscreen { .. } => ToolIcon::Text,
        Primitive::Line { .. } | Primitive::Polyline { .. } => ToolIcon::Line,
        Primitive::Graphic { graphic } => graphic_icon(graphic),
        Primitive::Artwork { artwork } => graphic_icon(&artwork.graphic),
    }
}

/// Geometry uses the same glyph across schematic and layer-qualified definition artwork.
fn graphic_icon(graphic: &pcbcraft_engine::library_graphics::Graphic) -> pcbcraft_chrome::workspace::ToolIcon {
    use pcbcraft_chrome::workspace::ToolIcon;
    use pcbcraft_engine::library_graphics::Geometry;
    match graphic.geometry {
        Geometry::Line { .. } | Geometry::Polyline { .. } => ToolIcon::Line,
        Geometry::Rectangle { .. } => ToolIcon::Rectangle,
        Geometry::Circle { .. } | Geometry::Arc { .. } => ToolIcon::Circle,
        Geometry::Text { .. } => ToolIcon::Text,
    }
}

/// Human-readable browser labels keep electrical numbers visible beside stable primitive IDs.
pub(super) fn name(primitive: &Primitive) -> String {
    if pcbcraft_engine::authoring::courtyard::courtyard_polygon(primitive).is_some() {
        return "Courtyard outline".into();
    }
    match primitive {
        Primitive::Graphic { graphic } => graphic_name(graphic).into(),
        Primitive::Artwork { artwork } => format!("{:?} {}", artwork.purpose, graphic_name(&artwork.graphic).to_lowercase()),
        Primitive::Pin { number, .. } => format!("Pin {number}"),
        Primitive::Pad { pad } => format!("Pad {}", pad.number),
        Primitive::NonPlatedHole { .. } => "Non-plated hole".into(),
        Primitive::Line { .. } => "Line".into(),
        Primitive::Rectangle { .. } => "Rectangle".into(),
        Primitive::Circle { .. } => "Circle".into(),
        Primitive::Text { .. } => "Text".into(),
        Primitive::Polyline { .. } => "Polyline".into(),
        Primitive::Outline { graphic } => format!("{:?} rectangle", graphic.purpose),
        Primitive::Silkscreen { .. } => "Silkscreen".into(),
    }
}
/// Keep geometry names shared between symbol drawing and physical layer-qualified artwork.
fn graphic_name(graphic: &pcbcraft_engine::library_graphics::Graphic) -> &'static str {
    use pcbcraft_engine::library_graphics::Geometry;
    match graphic.geometry {
        Geometry::Line { .. } => "Line",
        Geometry::Rectangle { .. } => "Rectangle",
        Geometry::Circle { .. } => "Circle",
        Geometry::Arc { .. } => "Arc",
        Geometry::Text { .. } => "Text",
        Geometry::Polyline { .. } => "Polyline",
    }
}
/// Extents include rotated copper corners and technical drawing ink rather than just anchors.
fn points(primitive: &Primitive) -> Vec<Point> {
    let rectangle = |center: Point, w: i64, h: i64, rotation: u16| {
        let a = f64::from(rotation).to_radians();
        [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)]
            .into_iter()
            .map(|(x, y)| {
                let (x, y) = (x * w as f64, y * h as f64);
                Point {
                    x_nm: center.x_nm + (x * a.cos() - y * a.sin()).round() as i64,
                    y_nm: center.y_nm + (x * a.sin() + y * a.cos()).round() as i64,
                }
            })
            .collect()
    };
    match primitive {
        Primitive::Graphic { graphic } | Primitive::Artwork { artwork: foot::Artwork { graphic, .. } } => {
            graphic.paths().into_iter().flatten().collect()
        }
        Primitive::Pin { at, number, name, appearance: Some(a), .. } => {
            std::iter::once(*at).chain(a.graphics(*at, number, name.as_deref()).iter().flat_map(|g| g.paths().into_iter().flatten())).collect()
        }
        Primitive::Pin { at, .. } | Primitive::Text { at, .. } => vec![*at],
        Primitive::Line { from, to } => vec![*from, *to],
        Primitive::Rectangle { min, max } => vec![*min, *max],
        Primitive::Circle { center, radius_nm } => vec![
            Point { x_nm: center.x_nm - radius_nm, y_nm: center.y_nm - radius_nm },
            Point { x_nm: center.x_nm + radius_nm, y_nm: center.y_nm + radius_nm },
        ],
        Primitive::Polyline { points } => points.clone(),
        Primitive::Pad { pad } => {
            let mut points = mounting_land(pad).map_or_else(|| vec![pad.center], |land| land.bounds_points().to_vec());
            if let Some(diameter) = pad.drill_nm {
                let radius = (diameter + 1) / 2;
                points.extend([-radius, radius].map(|delta| Point { x_nm: pad.center.x_nm + delta, y_nm: pad.center.y_nm + delta }));
            }
            points
        }
        Primitive::NonPlatedHole { hole } => rectangle(hole.center, hole.diameter_nm, hole.diameter_nm, 0),
        Primitive::Outline { graphic } => rectangle(graphic.center, graphic.width_nm, graphic.height_nm, graphic.rotation),
        Primitive::Silkscreen { path } => path.points.clone(),
    }
}
impl Document {
    /// Adapt an outline context action to the selected definition object and its own history.
    fn show_vertex_menu(&mut self, response: &egui::Response, item: &Item, area: Rect, over: bool, active: bool) {
        let popup = egui::Popup::default_response_id(response);
        if matches!(self.tool, Tool::VertexMenu { .. })
            && (!active || !egui::Popup::is_id_open(&response.ctx, popup) && !response.secondary_clicked())
        {
            self.tool = Tool::Select;
        }
        if over
            && response.secondary_clicked()
            && !self.pending()
            && matches!(self.tool, Tool::Select)
            && let Some(object) = self.selected
            && let Some(path) = item.objects.get(&object).and_then(DefinitionPath::of)
            && let Some(pointer) = response.interact_pointer_pos()
            && let Some(action) = VertexAction::at(PathCanvas { camera: &self.camera, rect: area }, pointer, path.outline(), 64, |points| {
                points.windows(2).all(|pair| pair[0] != pair[1]) && (!path.outline().closed || points.first() != points.last())
            })
        {
            self.tool = Tool::VertexMenu { object, revision: self.session.revision(), action };
        }
        if let Tool::VertexMenu { object, revision, action } = &self.tool {
            if *revision != self.session.revision() || self.selected != Some(*object) || self.pending() {
                egui::Popup::close_id(&response.ctx, popup);
                self.tool = Tool::Select;
                return;
            }
            let object = *object;
            let revision = *revision;
            let view = self.bound_view.map_or(0, |view| view.0);
            let scope = format!("canvas_menu:{view}:definition:{object}");
            if let Some(points) = pcbcraft_chrome::menu::named_context(response, scope, |ui| action.show(ui)).and_then(|popup| popup.inner)
                && let Some(path) = item.objects.get(&object).and_then(DefinitionPath::of)
            {
                let result = self.execute(revision, Action::Replace { object, primitive: path.replace(points) });
                self.error = result.err();
                self.tool = Tool::Select;
            }
        }
    }

    /// Start a tool without discarding fields, inheriting the selected pin/pad's physical defaults.
    fn start_tool(&mut self, kind: Place) {
        if self.pending() {
            self.error = Some("Apply or reset the property fields before changing tools.".into());
            return;
        }
        let item = self.session.snapshot();
        if let Some(primitive) = self.selected.and_then(|id| item.objects.get(&id)).filter(|p| {
            matches!(
                (kind, *p),
                (Place::Pin, Primitive::Pin { .. })
                    | (Place::Pad, Primitive::Pad { .. })
                    | (
                        Place::Text,
                        Primitive::Graphic {
                            graphic: pcbcraft_engine::library_graphics::Graphic {
                                geometry: pcbcraft_engine::library_graphics::Geometry::Text { .. },
                                ..
                            }
                        }
                    )
                    | (
                        Place::Text,
                        Primitive::Artwork {
                            artwork: foot::Artwork {
                                graphic: pcbcraft_engine::library_graphics::Graphic {
                                    geometry: pcbcraft_engine::library_graphics::Geometry::Text { .. },
                                    ..
                                },
                                ..
                            }
                        }
                    )
            )
        }) {
            self.prototype = Some(primitive.clone());
        }
        self.tool = Tool::Draw { kind, start: None, revision: self.session.revision() };
        self.error = None;
    }
    /// Finish one path with its original revision. A polygon pad closes as copper and
    /// receives the next free number through the same insertion path as a rectangular pad.
    fn finish_polyline(&mut self, kind: Place, points: Vec<Point>, closed: bool, revision: u64) -> Result<(), String> {
        let primitive = if kind == Place::PolygonPad {
            let snapshot = self.session.snapshot();
            let number = pcbcraft_engine::authoring::next_number(&snapshot, "0")?;
            Primitive::Pad { pad: foot::RectPad::polygon(number, &points)? }
        } else {
            graphic_object(points, closed, self.session.snapshot().kind, self.drawing_purpose, self.drawing_stroke_nm, self.drawing_fill)
        };
        self.execute(revision, Action::Insert { primitive })
    }

    /// Keep drawing, modification, clipboard/arrays and physical drawing defaults on the shared ribbon.
    pub(super) fn tools(&mut self, ui: &mut Ui) {
        use workspace::{RibbonTool, ToolIcon as Icon};
        let item = self.session.snapshot();
        let enabled = !self.pending();
        let selected = enabled && !self.selection.is_empty();
        let mut tools = vec![
            (None, "Select", Icon::Select),
            (
                Some(if item.kind == Kind::Symbol { Place::Pin } else { Place::Pad }),
                if item.kind == Kind::Symbol { "Pin" } else { "Pad" },
                if item.kind == Kind::Symbol { Icon::Pin } else { Icon::Pad },
            ),
            (Some(Place::Line), "Line", Icon::Line),
            (Some(Place::Rectangle), "Rectangle", Icon::Rectangle),
            (Some(Place::Circle), "Circle", Icon::Circle),
            (Some(Place::Arc), "Arc", Icon::Circle),
            (Some(Place::Polyline), "Polyline", Icon::Line),
            (Some(Place::Text), "Text", Icon::Text),
        ];
        if item.kind == Kind::Footprint {
            tools.push((Some(Place::PolygonPad), "Polygon pad", Icon::Pad));
            tools.push((Some(Place::NonPlatedHole), "Non-plated hole", Icon::Circle));
        }
        let buttons = tools
            .iter()
            .map(|(kind, label, icon)| RibbonTool {
                icon: *icon,
                label,
                description: label,
                shortcut: "",
                enabled,
                active: match (&self.tool, kind) {
                    (Tool::Select, None) => true,
                    (Tool::Draw { kind: a, .. }, Some(b)) => a == b,
                    (Tool::Polyline { kind: a, .. }, Some(b)) => a == b,
                    _ => false,
                },
                menu_check: Some(CheckKind::Choice),
            })
            .collect::<Vec<_>>();
        if let Some(index) = workspace::ribbon_group(ui, "Draw", &buttons) {
            if let Some(kind) = tools[index].0 {
                self.start_tool(kind);
            } else {
                self.tool = Tool::Select;
            }
        }
        workspace::ribbon_separator(ui);
        let button = |icon, label, available| RibbonTool {
            icon,
            label,
            description: label,
            shortcut: "",
            enabled: available,
            active: false,
            menu_check: None,
        };
        let tools = [
            button(Icon::Move, "Move", selected),
            button(Icon::Rotate, "Rotate", selected),
            button(Icon::Mirror, "Mirror X", selected),
            button(Icon::Delete, "Delete", selected),
        ];
        let extra = [button(Icon::MirrorVertical, "Mirror Y", selected), button(Icon::Fit, "Set origin", enabled && self.selected.is_some())];
        if let Some(index) = workspace::ribbon_group_with_menu(ui, "Modify", &tools, &extra) {
            match index {
                0 => self.begin_move(),
                1 => self.rotate(),
                2 => self.transform_selection(0, true, false),
                3 => self.delete(),
                4 => self.transform_selection(0, false, true),
                _ => self.set_origin(),
            }
        }
        workspace::ribbon_separator(ui);
        let tools = [button(Icon::Sheet, "Duplicate", selected), button(Icon::Nets, "Array", selected)];
        let extra = [button(Icon::Sheet, "Copy", selected), button(Icon::Sheet, "Cut", selected), button(Icon::Sheet, "Paste", enabled)];
        if let Some(index) = workspace::ribbon_group_with_menu(ui, "Copy", &tools, &extra) {
            match index {
                0 => self.duplicate(),
                1 => self.array_requested = true,
                2 => self.copy(ui.ctx()),
                3 => self.cut(ui.ctx()),
                _ => self.paste(ui.ctx()),
            }
        }
        workspace::ribbon_separator(ui);
        workspace::ribbon_control(
            ui,
            if item.kind == Kind::Footprint { "Layer / stroke" } else { "Fill / stroke" },
            Tokens::get().space_24 * 7.,
            |ui| {
                if item.kind == Kind::Footprint {
                    let title = match self.drawing_purpose {
                        GraphicPurpose::Fabrication => "Fabrication",
                        GraphicPurpose::Silkscreen => "Silkscreen",
                        GraphicPurpose::Courtyard => "Courtyard",
                    };
                    pcbcraft_chrome::controls::Choice::from_id_salt("drawing_layer")
                        .selected_text(title)
                        .show_ui(ui, |ui| {
                            for (value, label) in [
                                (GraphicPurpose::Fabrication, "Fabrication"),
                                (GraphicPurpose::Silkscreen, "Silkscreen"),
                                (GraphicPurpose::Courtyard, "Courtyard"),
                            ] {
                                ui.selectable_value(&mut self.drawing_purpose, value, label);
                            }
                        })
                        .response
                        .accessible_name("Drawing layer");
                } else {
                    use pcbcraft_engine::library_graphics::Fill;
                    pcbcraft_chrome::controls::Choice::from_id_salt("drawing_fill")
                        .selected_text(match self.drawing_fill {
                            Fill::None => "Unfilled",
                            Fill::Solid => "Solid fill",
                            Fill::Background => "Background fill",
                        })
                        .show_ui(ui, |ui| {
                            // Name the intended use of each fill, Background above all for symbol bodies (#732).
                            for (value, label, tip) in [
                                (Fill::None, "Unfilled", "Outline only"),
                                (Fill::Solid, "Solid fill", "Filled with the drawing ink, for small marks such as arrows and dots"),
                                (Fill::Background, "Background fill", "Filled with the symbol body colour; use this for symbol bodies"),
                            ] {
                                ui.selectable_value(&mut self.drawing_fill, value, label).on_hover_text(tip);
                            }
                        })
                        .response
                        .accessible_name("Drawing fill");
                }
                let mut width = self.drawing_stroke_nm as f64 / 1_000_000.;
                if ui
                    .add(egui::DragValue::new(&mut width).range(0.01..=2.).speed(0.01).suffix(" mm stroke"))
                    .accessible_name("Drawing stroke width")
                    .changed()
                {
                    self.drawing_stroke_nm = (width * 1_000_000.).round() as i64;
                }
            },
        );
        if item.kind == Kind::Footprint {
            workspace::ribbon_separator(ui);
            let courtyard_tools = [
                RibbonTool {
                    icon: Icon::Rectangle,
                    label: "Courtyard",
                    description: "Courtyard",
                    shortcut: "",
                    enabled,
                    active: matches!(self.tool, Tool::Draw { kind: Place::Courtyard, .. } | Tool::Courtyard { .. }),
                    menu_check: Some(CheckKind::Choice),
                },
                RibbonTool {
                    icon: Icon::Rules,
                    label: "Generate…",
                    description: "Generate courtyard outline from pads and body",
                    shortcut: "",
                    enabled,
                    active: false,
                    menu_check: None,
                },
            ];
            if let Some(index) = workspace::ribbon_group(ui, "Courtyard", &courtyard_tools) {
                match index {
                    0 => {
                        self.start_tool(Place::Courtyard);
                        if matches!(self.tool, Tool::Draw { kind: Place::Courtyard, .. }) {
                            self.set_show_courtyard(true);
                        }
                    }
                    _ => self.courtyard_requested = true,
                }
            }
        }
    }
    /// Navigation, panel visibility and the per-kind display toggle (Courtyard layer for footprints,
    /// Pin types for symbols) stay local to this definition, as do its grid and camera.
    pub(super) fn view_tools(&mut self, ui: &mut Ui) {
        use workspace::{RibbonTool, ToolIcon as Icon};
        let mut entries = vec![
            (Icon::Fit, "Fit", "Fit", false),
            (Icon::Browser, "Browser", "Browser", !self.collapsed[0]),
            (Icon::Settings, "Properties", "Properties", !self.collapsed[1]),
        ];
        if self.session.snapshot().kind == Kind::Footprint {
            entries.push((Icon::Rectangle, "Courtyard layer", "Courtyard layer", self.show_courtyard));
        } else {
            entries.push((Icon::Pin, "Pin types", "Pin types", self.show_pin_types));
        }
        let tools: Vec<_> = entries
            .into_iter()
            .map(|(icon, label, description, active)| RibbonTool {
                icon,
                label,
                description,
                shortcut: "",
                enabled: true,
                active,
                menu_check: (label != "Fit").then_some(CheckKind::Toggle),
            })
            .collect();
        if let Some(index) = workspace::ribbon_group(ui, "View", &tools) {
            match index {
                0 => self.camera.request_fit(),
                1 => self.collapsed[0] ^= true,
                2 => self.collapsed[1] ^= true,
                _ if self.session.snapshot().kind == Kind::Footprint => self.set_show_courtyard(!self.show_courtyard),
                _ => self.show_pin_types ^= true,
            }
        }
        workspace::ribbon_separator(ui);
        workspace::ribbon_control(ui, "Grid", Tokens::get().space_24 * 5.0, |ui| {
            pcbcraft_chrome::controls::Choice::from_id_salt("library_grid")
                .selected_text(format!("Grid {} mm", self.camera.snap_nm() as f64 / 1_000_000.0))
                .show_ui(ui, |ui| {
                    let spacings: &[i64] = if self.session.snapshot().kind == Kind::Symbol {
                        &[1_270_000]
                    } else {
                        &[25_000, 50_000, 100_000, 250_000, 500_000, 1_000_000]
                    };
                    for &spacing in spacings {
                        if ui.selectable_label(self.camera.snap_nm() == spacing, format!("{} mm", spacing as f64 / 1_000_000.0)).clicked() {
                            self.camera.set_snap_nm(spacing);
                        }
                    }
                })
                .response
                .accessible_name("Library grid");
        });
    }
    /// Move retains the captured selection and revision until a completed placement.
    fn begin_move(&mut self) {
        if self.pending() {
            self.error = Some("Apply or reset the property fields before moving.".into());
            return;
        }
        let item = self.session.snapshot();
        if self.selection.len() == 1
            && let Some(object) = self.selected
            && let Some(original) = item.objects.get(&object)
        {
            self.tool = Tool::Move { object, original: original.clone(), revision: self.session.revision() };
        } else {
            let objects: Vec<_> = self.selection.iter().copied().collect();
            let originals: Vec<_> = objects.iter().filter_map(|id| item.objects.get(id).cloned()).collect();
            if let Some(anchor) = originals.first().map(Primitive::anchor) {
                self.tool = Tool::MoveGroup { objects, originals, anchor, revision: self.session.revision() };
            }
        }
    }
    /// Delete the complete stable selection, allowing an unfinished draft to have no pins/pads.
    fn delete(&mut self) {
        if !self.selection.is_empty()
            && let Err(error) = self.execute(self.session.revision(), Action::Delete { objects: self.selection.iter().copied().collect() })
        {
            self.error = Some(error);
        }
    }
    /// Remove the selected courtyard vertex or delete the selection when no vertex is selected.
    fn backspace_in_select(&mut self) {
        // A selected vertex remains the target even when deletion is unavailable.
        // Read the outline after this frame's edits: a midpoint click earlier in the
        // same frame has already inserted the vertex that is now selected.
        let current = self.session.snapshot();
        if let Some((object, pts, _)) = self.selected_courtyard(&current)
            && let Some(vertex) = self.selected_vertex
            && let Some(primitive) = current.objects.get(&object)
        {
            if !self.show_courtyard {
                self.error = Some("Show the Courtyard layer before removing a vertex.".into());
            } else if self.pending() {
                self.error = Some("Apply or reset the property fields before removing a vertex.".into());
            } else {
                match pcbcraft_engine::authoring::courtyard::with_removed_vertex(primitive, vertex)
                    .and_then(|candidate| self.execute(self.session.revision(), Action::Replace { object, primitive: candidate }))
                {
                    Ok(()) => {
                        let next_len = pts.len().saturating_sub(1);
                        self.selected_vertex = (next_len > 0).then(|| vertex.min(next_len - 1));
                    }
                    Err(error) => self.error = Some(error),
                }
            }
        } else {
            self.delete();
        }
    }
    /// Cut stores the selection on the internal clipboard and removes it as one undoable edit.
    /// Pending fields refuse before changing the clipboard; an empty selection is a no-op.
    /// Deletion failures leave the copied selection available and are reported through `self.error`.
    fn cut(&mut self, ctx: &egui::Context) {
        if self.pending() {
            self.error = Some("Apply or reset the property fields before cutting.".into());
            return;
        }
        if self.selection.is_empty() {
            return;
        }
        self.copy(ctx);
        self.delete();
    }
    /// R rotates the placement prototype or applies a validated rotation to the selected objects.
    fn rotate(&mut self) {
        self.rotate_by(-1);
    }
    /// Placement rotation stays in the cancellable preview until the move/paste is committed.
    fn rotate_by(&mut self, turns: i16) {
        let preview = match &mut self.tool {
            Tool::Move { original, .. } => Some((vec![original.clone()], original.anchor())),
            Tool::MoveGroup { originals, anchor, .. } => Some((originals.clone(), *anchor)),
            Tool::Paste { primitives, anchor, .. } => Some((primitives.clone(), *anchor)),
            _ => None,
        };
        if let Some((originals, anchor)) = preview {
            let t = pcbcraft_engine::library_graphics::Transform {
                pivot: anchor,
                offset: Point { x_nm: 0, y_nm: 0 },
                quarter_turns: turns,
                mirror_x: false,
                mirror_y: false,
            };
            match originals.iter().map(|p| p.transformed(t)).collect::<Result<Vec<_>, _>>() {
                Ok(mut transformed) => match &mut self.tool {
                    Tool::Move { original, .. } => {
                        if let Some(p) = transformed.pop() {
                            *original = p;
                        }
                    }
                    Tool::MoveGroup { originals, .. } => *originals = transformed,
                    Tool::Paste { primitives, .. } => *primitives = transformed,
                    _ => {}
                },
                Err(error) => self.error = Some(error),
            }
            return;
        }
        if let Tool::Draw { kind, .. } = self.tool {
            let item = self.session.snapshot();
            if let Ok(primitive) = self.placement_primitive(&item, kind, Point { x_nm: 0, y_nm: 0 }, Point { x_nm: 0, y_nm: 0 }) {
                let t = pcbcraft_engine::library_graphics::Transform {
                    pivot: primitive.anchor(),
                    offset: Point { x_nm: 0, y_nm: 0 },
                    quarter_turns: turns,
                    mirror_x: false,
                    mirror_y: false,
                };
                if let Ok(primitive) = primitive.transformed(t) {
                    self.prototype = Some(primitive);
                }
            }
        } else {
            self.transform_selection(turns, false, false);
        }
    }
    /// Repeated pins and pads inherit dimensions/type/orientation from the selected prototype.
    fn placement_primitive(&self, item: &Item, kind: Place, start: Point, end: Point) -> Result<Primitive, String> {
        let prototype = self.prototype.as_ref().filter(|p| {
            matches!(
                (kind, *p),
                (Place::Pin, Primitive::Pin { .. })
                    | (Place::Pad, Primitive::Pad { .. })
                    | (
                        Place::Text,
                        Primitive::Graphic {
                            graphic: pcbcraft_engine::library_graphics::Graphic {
                                geometry: pcbcraft_engine::library_graphics::Geometry::Text { .. },
                                ..
                            }
                        }
                    )
                    | (
                        Place::Text,
                        Primitive::Artwork {
                            artwork: foot::Artwork {
                                graphic: pcbcraft_engine::library_graphics::Graphic {
                                    geometry: pcbcraft_engine::library_graphics::Geometry::Text { .. },
                                    ..
                                },
                                ..
                            }
                        }
                    )
            )
        });
        let unused_number = |seed: &str| {
            if pcbcraft_engine::authoring::number_in_use(item, seed) {
                pcbcraft_engine::authoring::next_number(item, seed)
            } else {
                Ok(seed.to_owned())
            }
        };
        if let Some(prototype) = prototype {
            let mut p = prototype.translated(Point { x_nm: end.x_nm - prototype.anchor().x_nm, y_nm: end.y_nm - prototype.anchor().y_nm })?;
            match &mut p {
                Primitive::Pin { number, appearance, .. } => {
                    *number = unused_number(number)?;
                    if appearance.is_none() {
                        *appearance = Some(Default::default());
                    }
                }
                Primitive::Pad { pad } => pad.number = unused_number(&pad.number)?,
                _ => {}
            }
            return Ok(p);
        }
        use pcbcraft_engine::library_graphics::{Fill, Geometry, Graphic};
        let geometry = match kind {
            Place::Line => Some(Geometry::Line { from: start, to: end }),
            Place::Rectangle => Some(Geometry::Rectangle {
                min: Point { x_nm: start.x_nm.min(end.x_nm), y_nm: start.y_nm.min(end.y_nm) },
                max: Point { x_nm: start.x_nm.max(end.x_nm), y_nm: start.y_nm.max(end.y_nm) },
            }),
            Place::Circle | Place::Arc => {
                let radius_nm = ((end.x_nm - start.x_nm) as f64).hypot((end.y_nm - start.y_nm) as f64).round() as i64;
                Some(if kind == Place::Circle {
                    Geometry::Circle { center: start, radius_nm }
                } else {
                    Geometry::Arc { center: start, radius_nm, start_degrees: 0, sweep_degrees: 180 }
                })
            }
            Place::Text => Some(Geometry::Text { at: end, text: "Text".into(), height_nm: 1_000_000, rotation: 0, align: TextAlign::Start }),
            Place::Polyline => Some(Geometry::Polyline { points: vec![start, end], closed: false }),
            _ => None,
        };
        if let Some(geometry) = geometry {
            let mut graphic = Graphic { geometry, stroke_nm: self.drawing_stroke_nm, fill: Fill::None };
            if graphic.closed() && item.kind == Kind::Symbol {
                graphic.fill = self.drawing_fill;
            }
            return Ok(if item.kind == Kind::Symbol {
                Primitive::Graphic { graphic }
            } else {
                Primitive::Artwork { artwork: foot::Artwork { purpose: self.drawing_purpose, graphic, height_min_nm: None, height_max_nm: None } }
            });
        }
        primitive(item, kind, start, end)
    }
    /// Preview the library's generated reference using default physical silkscreen settings:
    /// the whole text, unclipped, so it is easy to position, and whether the default pad
    /// clearance would trim it (#613). Authoring revisions invalidate the result, while zoom and
    /// pan only reproject it. `None` when the item generates no reference.
    pub(super) fn reference_preview(&mut self, item: &Item) -> Option<(std::sync::Arc<[Vec<Point>]>, bool)> {
        item.reference_font.as_ref()?;
        let revision = self.session.revision();
        if let Some((cached, paths, trimmed)) = &self.reference_preview
            && *cached == revision
        {
            return Some((paths.clone(), *trimmed));
        }
        let definition = item.footprint().ok()?;
        let (paths, trimmed) = definition.reference_preview("REF", Default::default(), pcbcraft_engine::board::DEFAULT_REFERENCE_OFFSET);
        let paths: std::sync::Arc<[_]> = paths.into();
        self.reference_preview = Some((revision, paths.clone(), trimmed));
        Some((paths, trimmed))
    }

    /// Preview every footprint's assembly label with a sample designator, at its default or custom
    /// position, rotation and size, with the stroke width it uses.
    fn assembly_label_preview(&mut self, item: &Item) -> Option<(std::sync::Arc<[Vec<Point>]>, i64)> {
        if item.kind != Kind::Footprint {
            return None;
        }
        let revision = self.session.revision();
        if let Some((cached, paths, stroke)) = &self.assembly_label_preview
            && *cached == revision
        {
            return Some((paths.clone(), *stroke));
        }
        let definition = item.draft_footprint().ok()?;
        let stroke = definition.assembly_label().size.stroke_width_nm;
        let paths: std::sync::Arc<[_]> = definition.assembly_label_paths("REF").into();
        self.assembly_label_preview = Some((revision, paths.clone(), stroke));
        Some((paths, stroke))
    }

    /// Navigate and edit the focused pane through revision-checked transactions. Directional
    /// boxes, modifier selection, clipboard placement and repeated drawing share stable IDs.
    /// The grid is painted with `grid`'s opacity and style in the colour of [`grid_ink`].
    #[allow(clippy::too_many_arguments)]
    pub(super) fn canvas(
        &mut self,
        ui: &mut Ui,
        area: Rect,
        covered: [Rect; 2],
        navigation: Navigation,
        grid: (u8, grid::Style),
        active: bool,
        nav_toggle: &mut crate::nav_mode::NavToggleState,
        keymap: &crate::keymap::Keymap,
        hatch_unconfirmed_previews: bool,
    ) {
        let highlight = self.pin_highlight.clone();
        let mut item = highlight.as_ref().and_then(|highlight| highlight.other_unit.clone()).unwrap_or_else(|| self.session.snapshot());
        let reference = self.reference_preview(&item).map(|(paths, _)| paths);
        let revision = self.session.revision();
        if self.user_artwork_paths.as_ref().is_none_or(|(cached, _)| *cached != revision) {
            let paths =
                pcbcraft_engine::board::user_artwork::paths(&item.layer_artwork, &item.fields, None, |_| true).map(|(_, path)| path).collect();
            self.user_artwork_paths = Some((revision, paths));
        }
        let assembly_label = self.assembly_label_preview(&item);
        let t = Tokens::drawing();
        // The bar counts as a card: pointer input and Fit stay clear of it. A drawing has no Zoom
        // to selection, so the bar steps the zoom and fits.
        let cards = [&covered[..], &self.host_cards].concat();
        self.covered_cards = cards.iter().copied().filter(Rect::is_positive).collect();
        let bar = pcbcraft_chrome::canvas_navigation::layout(workspace::catalog::uncovered(area, &cards), false);
        let dialog = highlight.as_ref().filter(|highlight| highlight.viewport == ui.ctx().viewport_id()).map(|highlight| highlight.dialog);
        let covered: Vec<Rect> = covered.into_iter().chain([bar.rect]).chain(dialog).collect();
        self.navigation_bar = Some(bar);
        let response = ui.interact(area, ui.scope_id().with("library_canvas"), egui::Sense::click_and_drag());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::GenericContainer, ui.is_enabled(), "Library canvas"));
        if !ui.input(|i| i.focused) {
            self.tool = Tool::Select;
        }
        let selecting_at_start = matches!(self.tool, Tool::Select);
        let pointer = ui.input(|i| i.pointer.hover_pos());
        let over = active
            && ui.is_enabled()
            && !egui::Popup::is_any_open(ui.ctx())
            && pointer.is_some_and(|p| {
                area.contains(p)
                    && !covered.iter().any(|r| r.contains(p))
                    && ui.ctx().layer_id_at(p).is_none_or(|layer| layer.order == egui::Order::Background)
            });
        self.camera.set_uncovered(area, workspace::catalog::uncovered(area, &covered));
        let labelled = item.kind == Kind::Symbol && self.show_pin_types;
        let labels = item.objects.values().filter(|_| labelled).flat_map(|primitive| pin_type_label_extent(ui, primitive)).flatten();
        let extents = item
            .objects
            .values()
            .flat_map(points)
            .chain(reference.iter().chain(assembly_label.iter().map(|(paths, _)| paths)).flat_map(|paths| paths.iter().flatten().copied()))
            .chain(labels)
            .chain(self.user_artwork_paths.iter().flat_map(|(_, paths)| paths).flat_map(|path| path.points.iter().copied()));
        let extents = extents.chain(item.outline_cutouts.iter().chain(&item.outline_segments).flatten().copied());
        let extents = extents.chain(item.rule_areas.iter().flat_map(|rule| rule.rings()).flatten().copied());
        let extents = extents.chain(item.mechanical_slots.iter().filter_map(|slot| slot.resolve(slot.center, 0, false)).flat_map(|slot| {
            let r = (slot.width_nm() + 1) / 2;
            slot.cap_centres()
                .into_iter()
                .flat_map(move |p| [Point { x_nm: p.x_nm - r, y_nm: p.y_nm - r }, Point { x_nm: p.x_nm + r, y_nm: p.y_nm + r }])
        }));
        let extents = extents.chain(self.reference_images.extents(&item));
        self.camera.navigate_definition(&response, area, extents, over, navigation, nav_toggle, active && ui.is_enabled());
        if let Some(pin) = highlight.as_ref().and_then(|highlight| item.objects.get(&highlight.object)) {
            let whole = bounds(pin, &self.camera, Rect::ZERO);
            self.camera.reveal_bounds(whole);
            // A pin longer than the canvas shows at least the end that connects.
            if let Primitive::Pin { at, .. } = pin
                && !self.camera.shows(bounds(pin, &self.camera, Rect::ZERO))
            {
                let end = self.camera.screen(*at, Rect::ZERO);
                self.camera.reveal_bounds(Rect::from_min_max(end, end));
            }
        }
        let painter = ui.ctx().layer_painter(egui::LayerId::background()).with_clip_rect(area);
        painter.rect_filled(area, 0, if item.kind == Kind::Symbol { t.canvas } else { pcbcraft_chrome::canvas_scheme::active().background });
        self.reference_images.paint(&item, &painter, &self.camera, area);
        let origin = self.camera.screen(Point { x_nm: 0, y_nm: 0 }, area);
        if let Some(color) = grid::color(grid_ink(item.kind), grid.0) {
            grid::paint_style(&painter, area, origin, self.camera.snap_step(), color, grid.1);
        }
        // Vertex and resize drags end on a newer revision, focus loss, Escape or a right click.
        let path_cancelled = matches!(self.tool, Tool::EditPath { revision, .. } | Tool::ResizeShape { revision, .. } if revision != self.session.revision()
            || !active || !ui.is_enabled()
            || ui.input(|input| input.key_pressed(egui::Key::Escape) || input.pointer.secondary_pressed()));
        let cancelled_path = path_cancelled.then(|| std::mem::take(&mut self.tool));
        self.show_vertex_menu(&response, &item, area, over && !path_cancelled, active && ui.is_enabled());
        let show_courtyard = self.show_courtyard;
        let visible = |p: &Primitive| show_courtyard || !pcbcraft_engine::authoring::courtyard::is_courtyard_primitive(p);
        if over && !path_cancelled && response.drag_started() && selecting_at_start && matches!(self.tool, Tool::Select) && !self.pending() {
            let start = ui.input(|i| i.pointer.press_origin()).unwrap_or_else(|| pointer.unwrap_or(area.center()));
            let found = pick_visible(&item, &self.camera, area, start, show_courtyard);
            let canvas = PathCanvas { camera: &self.camera, rect: area };
            let path_drag = self
                .selected
                .filter(|id| found.is_none_or(|found| found == *id))
                .filter(|_| response.drag_started_by(egui::PointerButton::Primary) && !ui.input(|i| i.modifiers.shift || i.modifiers.command))
                .and_then(|id| {
                    let path = DefinitionPath::of(item.objects.get(&id)?)?.outline();
                    let handle = canvas.handle(start, path);
                    (handle.is_some() || canvas.hit_body(start, path)).then(|| (id, PathDrag::new(canvas, path, start, handle)))
                });
            // A handle of the single selected rectangle or circle wins over moving the object.
            let resize = self
                .selected
                .filter(|_| self.selection.len() == 1)
                .filter(|_| response.drag_started_by(egui::PointerButton::Primary) && !ui.input(|i| i.modifiers.shift || i.modifiers.command))
                .and_then(|id| {
                    let original = item.objects.get(&id)?;
                    let handle = shape_handles::handles(original)
                        .into_iter()
                        .map(|(handle, at)| (handle, start.distance(self.camera.screen(at, area))))
                        .filter(|(_, distance)| *distance <= courtyard::VERTEX_PICK_RADIUS)
                        .min_by(|a, b| a.1.total_cmp(&b.1))?
                        .0;
                    Some((id, handle, original.clone()))
                });
            if let Some((object, handle, original)) = resize {
                self.tool = Tool::ResizeShape { object, handle, original, revision: self.session.revision() };
            } else if show_courtyard
                && let Some((object, pts, _)) = self.selected_courtyard(&item)
                && let Some(vertex) = courtyard::pick_vertex(pts, &self.camera, area, start)
                && let Some(original) = item.objects.get(&object).cloned()
            {
                self.selected_vertex = Some(vertex);
                self.tool = Tool::DragCourtyardVertex { object, vertex, original, revision: self.session.revision() };
            } else if let Some((object, drag)) = path_drag {
                self.tool = Tool::EditPath { object, drag, revision: self.session.revision() };
            } else if let Some(id) = found {
                if !self.selection.contains(&id) {
                    let _ = self.select(Some(id));
                }
                let objects: Vec<_> = self.selection.iter().copied().collect();
                let originals = objects.iter().filter_map(|id| item.objects.get(id).cloned()).collect();
                self.tool = Tool::MoveGroup { objects, originals, anchor: self.camera.snap(start, area), revision: self.session.revision() };
            } else {
                self.tool = Tool::Box {
                    start,
                    initial: if ui.input(|i| i.modifiers.shift || i.modifiers.command) { self.selection.clone() } else { Default::default() },
                };
            }
        }
        // Keyboard commands follow the same rule as the tool reset above: a batch from an
        // unfocused viewport carries no key intent the canvas may act on, so no handler —
        // including the destructive M/E/Delete/Enter keys and Escape — may read key_pressed.
        let browser_focus = workspace::browser_has_keyboard_focus(ui.ctx());
        let keyboard_active = active && ui.is_enabled() && (!ui.ctx().egui_wants_keyboard_input() || browser_focus) && ui.input(|i| i.focused);
        let escape_pressed = keyboard_active && ui.input(|i| i.key_pressed(egui::Key::Escape));
        // Cancel before pointer release can commit a drag. Keyboard actions below still
        // see the tool that was active before Escape until they reach that key event.
        let tool_before_escape = escape_pressed.then(|| {
            let tool = std::mem::take(&mut self.tool);
            cancelled_path.unwrap_or(tool)
        });
        let mut preview = Vec::new();
        let mut fixed_polyline_preview: Option<Primitive> = None;
        let mut drag_invalid: Option<Point> = None;
        let mut path_preview = None;
        let mut path_alignment = None;
        // Objects the preview replaces, fixed while the drag tool is still active: the release
        // below returns the tool to Select, but this frame still paints the pre-commit snapshot.
        let mut replaced = std::collections::BTreeSet::new();
        let mut replacement_committed = false;
        let inserting = matches!(self.tool, Tool::Draw { .. } | Tool::Polyline { .. } | Tool::Courtyard { .. } | Tool::Paste { .. });
        let mut resizing = None;
        // Pins a rectangle resize moves along with a side, painted in their own slots.
        let mut moved_pins = BTreeMap::new();
        if let Some(point) = pointer.filter(|_| over && !path_cancelled) {
            let canvas = PathCanvas { camera: &self.camera, rect: area };
            let bypass = ui.input(|input| input.modifiers.alt);
            // Alt as the release event carried it, so a modifier change later in the same batch
            // cannot turn a shape-only resize into one that moves pins.
            let resize_alone = ui.input(release_modifiers).alt;
            let at = if let Tool::Polyline { points, .. } = &self.tool {
                let closure = if points.len() >= 3 { canvas.nearby_vertex(point, points.first().copied()) } else { None };
                let snap = canvas.snap(point, points.last().copied(), closure, bypass);
                path_alignment = Some(snap);
                snap.point
            } else {
                self.camera.snap(point, area)
            };
            if let Tool::EditPath { object, drag, .. } = &mut self.tool {
                let external = item
                    .objects
                    .iter()
                    .filter(|(id, _)| **id != *object)
                    .filter_map(|(_, primitive)| DefinitionPath::of(primitive))
                    .flat_map(|path| path.outline().points.iter().copied());
                drag.update(canvas, point, external, bypass);
                path_alignment = drag.alignment;
            }
            preview = match &self.tool {
                Tool::EditPath { object, drag, .. } => {
                    path_preview = Some(*object);
                    item.objects.get(object).and_then(DefinitionPath::of).map(|path| path.replace(drag.points.clone())).into_iter().collect()
                }
                Tool::Move { original, .. } => original
                    .translated(Point { x_nm: at.x_nm - original.anchor().x_nm, y_nm: at.y_nm - original.anchor().y_nm })
                    .into_iter()
                    .collect(),
                Tool::MoveGroup { originals, anchor, .. } | Tool::Paste { primitives: originals, anchor, .. } => {
                    originals.iter().filter_map(|p| p.translated(Point { x_nm: at.x_nm - anchor.x_nm, y_nm: at.y_nm - anchor.y_nm }).ok()).collect()
                }
                Tool::DragCourtyardVertex { vertex, original, .. } => {
                    match pcbcraft_engine::authoring::courtyard::with_moved_vertex(original, *vertex, at) {
                        Ok(primitive) => vec![primitive],
                        Err(_) => {
                            drag_invalid = Some(at);
                            Vec::new()
                        }
                    }
                }
                // The preview runs the same engine check as the release (drawing bounds included),
                // so a size the edit would refuse is flagged during the drag, never shown as valid.
                // Pins attached to a moving rectangle side follow it in the preview too; Alt
                // resizes the shape alone.
                Tool::ResizeShape { object, handle, original, revision } => {
                    match shape_handles::resize_edit(&item, *object, original, *handle, at, resize_alone)
                        .and_then(|(action, changes)| self.session.preview(*revision, action).map(|_| changes))
                    {
                        Ok(mut changes) => {
                            let shape = changes.remove(object);
                            moved_pins = changes;
                            shape.into_iter().collect()
                        }
                        Err(_) => {
                            drag_invalid = Some(at);
                            Vec::new()
                        }
                    }
                }
                Tool::Draw { kind: Place::Courtyard, .. } => Vec::new(),
                Tool::Draw { kind, start, .. } => self.placement_primitive(&item, *kind, start.unwrap_or(at), at).into_iter().collect(),
                Tool::Polyline { points, .. } => {
                    if hatch_unconfirmed_previews && points.len() >= 2 {
                        fixed_polyline_preview =
                            Some(graphic_object(points.clone(), false, item.kind, self.drawing_purpose, self.drawing_stroke_nm, self.drawing_fill));
                        if let Some(&last) = points.last()
                            && last != at
                        {
                            vec![graphic_object(vec![last, at], false, item.kind, self.drawing_purpose, self.drawing_stroke_nm, self.drawing_fill)]
                        } else {
                            Vec::new()
                        }
                    } else {
                        let mut points = points.clone();
                        if points.last() != Some(&at) {
                            points.push(at);
                        }
                        vec![graphic_object(points, false, item.kind, self.drawing_purpose, self.drawing_stroke_nm, self.drawing_fill)]
                    }
                }
                _ => Vec::new(),
            };
            match &self.tool {
                Tool::Move { object, .. } | Tool::DragCourtyardVertex { object, .. } => {
                    replaced.insert(*object);
                }
                Tool::ResizeShape { object, .. } => {
                    replaced.insert(*object);
                    resizing = Some(*object);
                }
                Tool::MoveGroup { objects, .. } => replaced.extend(objects.iter().copied()),
                _ => {}
            }
            if response.clicked() || response.drag_stopped() {
                let result = match self.tool.clone() {
                    // A release that ends a drag with no live tool (Escape cancelled the move,
                    // box or vertex drag, or pending fields kept one from starting) is not a
                    // click: it never selects, toggles or inserts at the release point.
                    Tool::Select if !response.clicked() => Ok(()),
                    Tool::Select => {
                        // Extend/toggle follows the release event's own modifiers — a
                        // modifier released or arriving in the same batch cannot swap
                        // the click's meaning after the fact.
                        let released = ui.input(release_modifiers);
                        let modify = released.shift || released.command;
                        if show_courtyard
                            && !modify
                            && let Some((_, pts, _)) = self.selected_courtyard(&item)
                            && let Some(vertex) = courtyard::pick_vertex(pts, &self.camera, area, point)
                        {
                            if self.pending() {
                                Err("Apply or reset the property fields before switching vertices.".into())
                            } else {
                                self.selected_vertex = Some(vertex);
                                Ok(())
                            }
                        } else if show_courtyard
                            && !modify
                            && !self.pending()
                            && let Some((object, pts, _)) = self.selected_courtyard(&item)
                            && pts.len() < pcbcraft_engine::authoring::courtyard::MAX_VERTICES
                            && let Some(edge) = courtyard::pick_edge_midpoint(pts, &self.camera, area, point)
                            && let Some(primitive) = item.objects.get(&object)
                        {
                            let inserted = pcbcraft_engine::authoring::courtyard::edge_midpoint(pts, edge)
                                .ok_or_else(|| "Unable to compute edge midpoint.".to_owned())
                                .and_then(|mid| pcbcraft_engine::authoring::courtyard::with_inserted_vertex(primitive, edge, mid))
                                .and_then(|candidate| self.execute(self.session.revision(), Action::Replace { object, primitive: candidate }));
                            if inserted.is_ok() {
                                self.selected_vertex = Some(edge + 1);
                            }
                            inserted
                        } else {
                            let found = pick_visible(&item, &self.camera, area, point, show_courtyard);
                            let mut ids = if modify { self.selection.clone() } else { Default::default() };
                            if let Some(id) = found
                                && !ids.insert(id)
                            {
                                ids.remove(&id);
                            }
                            let result = self.select_many(ids);
                            if response.double_clicked() && found.is_some() {
                                self.details_requested = true;
                            }
                            result
                        }
                    }
                    Tool::DragCourtyardVertex { object, vertex, original, revision } => {
                        let result = pcbcraft_engine::authoring::courtyard::with_moved_vertex(&original, vertex, at)
                            .and_then(|primitive| self.execute(revision, Action::Replace { object, primitive }));
                        if result.is_ok() {
                            self.selected_vertex = Some(vertex);
                            self.tool = Tool::Select;
                        }
                        result
                    }
                    Tool::Move { object, revision, .. } => preview
                        .first()
                        .cloned()
                        .ok_or("No move preview.".into())
                        .and_then(|primitive| self.execute(revision, Action::Replace { object, primitive })),
                    Tool::EditPath { object, revision, .. } => {
                        let result = preview
                            .first()
                            .cloned()
                            .ok_or("No outline preview.".into())
                            .and_then(|primitive| self.execute(revision, Action::Replace { object, primitive }));
                        self.tool = Tool::Select;
                        result
                    }
                    Tool::ResizeShape { object, handle, original, revision } => {
                        shape_handles::resize_edit(&item, object, &original, handle, at, resize_alone)
                            .and_then(|(action, _)| self.execute(revision, action))
                    }
                    Tool::VertexMenu { .. } => Ok(()),
                    Tool::MoveGroup { objects, originals, anchor, revision } => originals
                        .into_iter()
                        .map(|p| p.translated(Point { x_nm: at.x_nm - anchor.x_nm, y_nm: at.y_nm - anchor.y_nm }))
                        .collect::<Result<Vec<_>, _>>()
                        .and_then(|primitives| {
                            self.execute(revision, Action::ReplaceMany { primitives: objects.into_iter().zip(primitives).collect() })
                        }),
                    Tool::Paste { primitives, anchor, revision } => self
                        .execute(revision, Action::Paste { primitives, offset: Point { x_nm: at.x_nm - anchor.x_nm, y_nm: at.y_nm - anchor.y_nm } }),
                    Tool::Box { start, mut initial } => {
                        let rect = Rect::from_two_pos(start, point);
                        let crossing = point.x < start.x;
                        initial.extend(
                            item.objects
                                .iter()
                                .filter(|(_, p)| {
                                    visible(p) && {
                                        let b = bounds(p, &self.camera, area);
                                        if crossing { rect.intersects(b) } else { rect.contains_rect(b) }
                                    }
                                })
                                .map(|(id, _)| *id),
                        );
                        let result = self.select_many(initial);
                        self.tool = Tool::Select;
                        result
                    }
                    Tool::Draw { kind: Place::Courtyard, revision, .. } => {
                        self.tool = Tool::Courtyard { points: vec![at], revision };
                        Ok(())
                    }
                    Tool::Courtyard { mut points, revision } => {
                        let closing = points.len() >= pcbcraft_engine::authoring::courtyard::MIN_VERTICES
                            && (points.first() == Some(&at) || response.double_clicked());
                        if !closing && points.last() != Some(&at) {
                            points.push(at);
                        }
                        if closing || points.len() >= pcbcraft_engine::authoring::courtyard::MAX_VERTICES {
                            match pcbcraft_engine::authoring::courtyard::make_courtyard_polygon(points, self.drawing_stroke_nm) {
                                Ok(primitive) => {
                                    let result = self.execute(revision, Action::Insert { primitive });
                                    if result.is_ok() {
                                        self.show_courtyard = true;
                                        self.tool = Tool::Select;
                                    }
                                    result
                                }
                                Err(error) if revision != self.session.revision() => Err(error),
                                Err(error) => {
                                    self.error = Some(error);
                                    Ok(())
                                }
                            }
                        } else {
                            self.tool = Tool::Courtyard { points, revision };
                            Ok(())
                        }
                    }
                    Tool::Draw { kind: kind @ (Place::Polyline | Place::PolygonPad), revision, .. } => {
                        self.tool = Tool::Polyline { kind, points: vec![at], revision };
                        Ok(())
                    }
                    Tool::Polyline { kind, mut points, revision } => {
                        let closed = points.len() >= 3 && points.first() == Some(&at);
                        if points.last() != Some(&at) && !closed {
                            points.push(at);
                        }
                        if closed || response.double_clicked() {
                            match self.finish_polyline(kind, points.clone(), closed, revision) {
                                Ok(()) => {
                                    self.tool = Tool::Draw { kind, start: None, revision: self.session.revision() };
                                    Ok(())
                                }
                                Err(error) if kind == Place::PolygonPad && revision == self.session.revision() => {
                                    self.tool = Tool::Polyline { kind, points, revision };
                                    self.error = Some(error);
                                    Ok(())
                                }
                                Err(error) => Err(error),
                            }
                        } else {
                            if hatch_unconfirmed_previews && points.len() >= 2 {
                                preview.clear();
                                fixed_polyline_preview = Some(graphic_object(
                                    points.clone(),
                                    false,
                                    item.kind,
                                    self.drawing_purpose,
                                    self.drawing_stroke_nm,
                                    self.drawing_fill,
                                ));
                            }
                            self.tool = Tool::Polyline { kind, points, revision };
                            Ok(())
                        }
                    }
                    Tool::Draw { kind, start: None, revision } if matches!(kind, Place::Line | Place::Rectangle | Place::Circle | Place::Arc) => {
                        self.tool = Tool::Draw { kind, start: Some(at), revision };
                        Ok(())
                    }
                    Tool::Draw { kind, start, revision } => self.placement_primitive(&item, kind, start.unwrap_or(at), at).and_then(|primitive| {
                        let prototype = primitive.clone();
                        self.execute(revision, Action::Insert { primitive })?;
                        if matches!(kind, Place::Pin | Place::Pad | Place::Text) {
                            self.prototype = Some(prototype);
                        }
                        self.tool = Tool::Draw { kind, start: None, revision: self.session.revision() };
                        Ok(())
                    }),
                };
                if let Err(error) = result {
                    // A rejected replacement keeps the original, including in this release frame.
                    if !replaced.is_empty() {
                        preview.clear();
                    }
                    self.error = Some(error);
                    self.tool = Tool::Select;
                } else {
                    replacement_committed = (!replaced.is_empty() || path_preview.is_some()) && self.session.revision() != revision;
                }
            }
        } else if response.drag_stopped()
            || matches!(self.tool, Tool::EditPath { .. } | Tool::ResizeShape { .. }) && !ui.input(|i| i.pointer.primary_down())
        {
            self.tool = Tool::Select;
        }
        if keyboard_active && (over || (browser_focus && !egui::Popup::is_any_open(ui.ctx()))) {
            self.dispatch_canvas_keys(
                ui,
                &item,
                keymap,
                CanvasKeyContext { show_courtyard, tool_before_escape, selecting_at_start },
                cfg!(target_os = "windows"),
            );
        }
        // Both clicks and Enter can insert after the preview was computed. Paint the
        // accepted objects instead of either draft overlay on the commit frame.
        if hatch_unconfirmed_previews && inserting && self.session.revision() != revision {
            item = self.session.snapshot();
            preview.clear();
            fixed_polyline_preview = None;
        }
        // Resize previews occupy their original slot. Other previews replace hidden objects
        // and paint above committed fills, before any lettering.
        let resized_in_place = resizing.filter(|_| preview.len() == 1);
        let is_courtyard = pcbcraft_engine::authoring::courtyard::is_courtyard_primitive;
        let commit_state = pcbcraft_chrome::preview_style::PreviewState::commit(hatch_unconfirmed_previews && !replacement_committed);
        let shown: Vec<_> = item
            .objects
            .iter()
            .filter_map(|(&id, primitive)| {
                if !self.show_courtyard && is_courtyard(primitive) {
                    return None;
                }
                if resized_in_place == Some(id) {
                    Some((Some(id), &preview[0], true, commit_state))
                } else if let Some(highlight) = &highlight {
                    Some((Some(id), primitive, highlight.object == id, pcbcraft_chrome::preview_style::PreviewState::Solid))
                } else if let Some(pin) = moved_pins.get(&id).filter(|_| resized_in_place.is_some()) {
                    Some((Some(id), pin, self.selection.contains(&id), commit_state))
                } else if preview.is_empty() || path_preview != Some(id) && !replaced.contains(&id) {
                    Some((Some(id), primitive, self.selection.contains(&id), pcbcraft_chrome::preview_style::PreviewState::Solid))
                } else {
                    None
                }
            })
            .chain(fixed_polyline_preview.iter().map(|primitive| (None, primitive, true, pcbcraft_chrome::preview_style::PreviewState::Solid)))
            .chain(preview.iter().filter(|_| resized_in_place.is_none()).map(|primitive| (None, primitive, true, commit_state)))
            .collect();
        paint_shown_primitives(&painter, &shown, &self.camera, area, item.kind == Kind::Footprint);
        let scale = self.camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32;
        for path in self.user_artwork_paths.iter().flat_map(|(_, paths)| paths) {
            let points: Vec<_> = path.points.iter().map(|&point| self.camera.screen(point, area)).collect();
            board::GraphicDrawing::paint_physical(
                &painter,
                &points,
                &path.triangles,
                path.closed,
                path.stroke_nm as f32 * scale,
                pcbcraft_chrome::canvas_scheme::active().user,
            );
        }
        for slot in item.mechanical_slots.iter().filter_map(|slot| slot.resolve(slot.center, 0, false)) {
            let ends = slot.cap_centres().map(|point| self.camera.screen(point, area));
            board::non_plated_slot(&painter, ends, slot.width_nm() as f32 * scale / 2., false);
        }
        let outlines = item.outline_cutouts.iter().map(|ring| (ring, true)).chain(item.outline_segments.iter().map(|line| (line, false)));
        for (points, closed) in outlines {
            let points = points.iter().map(|&point| self.camera.screen(point, area)).collect();
            board::drawing(&painter, points, closed, None, false, false, pcbcraft_chrome::canvas_scheme::active().outline);
        }
        for ring in item.rule_areas.iter().flat_map(|rule| rule.rings()) {
            let points = ring.iter().map(|&point| self.camera.screen(point, area)).collect();
            board::drawing(&painter, points, true, None, false, false, pcbcraft_chrome::canvas_scheme::active().collision.gamma_multiply(0.65));
        }
        if item.kind == Kind::Symbol && self.show_pin_types {
            paint_pin_type_labels(&painter, &shown, &self.camera, area);
        }
        for (id, primitive, _, _) in &shown {
            let vertices = match id {
                Some(id) => self.selected == Some(*id) && resized_in_place != Some(*id) && !is_courtyard(primitive),
                None => path_preview.is_some(),
            };
            if vertices && let Some(path) = DefinitionPath::of(primitive) {
                let outline = path.outline();
                let points: Vec<_> = outline.points.iter().map(|point| self.camera.screen(*point, area)).collect();
                board::path_handles(&painter, &points, outline.closed, handle_color(item.kind));
            }
        }
        if let Some(snap) = path_alignment {
            (PathCanvas { camera: &self.camera, rect: area }).paint_guides(&painter, snap);
        }
        if self.show_courtyard
            && let Tool::Courtyard { points, .. } = &self.tool
            && let Some(point) = pointer.filter(|_| over)
        {
            courtyard::paint_draw_preview(&painter, points, self.camera.snap(point, area), &self.camera, area, hatch_unconfirmed_previews);
        }
        if self.show_courtyard
            && matches!(self.tool, Tool::Select | Tool::DragCourtyardVertex { .. })
            && let Some((_, pts, _)) = self.selected_courtyard(&item)
        {
            let hovered_vertex = pointer.filter(|_| over).and_then(|p| courtyard::pick_vertex(pts, &self.camera, area, p));
            let hovered_edge = if hovered_vertex.is_none() && pts.len() < pcbcraft_engine::authoring::courtyard::MAX_VERTICES {
                pointer.filter(|_| over).and_then(|p| courtyard::pick_edge_midpoint(pts, &self.camera, area, p))
            } else {
                None
            };
            courtyard::paint_handles(
                &painter,
                pts,
                self.selected_vertex,
                hovered_vertex,
                hovered_edge,
                &self.camera,
                area,
                !self.pending() && pts.len() < pcbcraft_engine::authoring::courtyard::MAX_VERTICES,
            );
        }
        if let Some(bad) = drag_invalid {
            let error = if item.kind == Kind::Footprint { pcbcraft_chrome::canvas_scheme::active().drc_error } else { t.error };
            painter.circle_stroke(self.camera.screen(bad, area), courtyard::VERTEX_HANDLE_RADIUS + 3.0, egui::Stroke::new(2.0, error));
        }
        if let Some(paths) = &reference {
            let width = pcbcraft_engine::board::silkscreen::Settings::default().stroke_width_nm as f32 / pcbcraft_engine::schematic::GRID_NM as f32
                * self.camera.unit_step();
            // The shared footprint painter gives physical strokes round ends and joins, as the
            // round Gerber aperture prints them; clipped strokes would otherwise end squarely.
            let graphics: Vec<_> = paths
                .iter()
                .map(|path| board::GraphicDrawing {
                    triangles: Vec::new(),
                    color: None,
                    points: path.iter().map(|point| self.camera.screen(*point, area)).collect(),
                    style: board::GraphicStyle::Silkscreen,
                    closed: false,
                    stroke_width: Some(width),
                    reference: true,
                })
                .collect();
            board::footprint(&painter, &[], &graphics, "", origin, board::copper_color(Some(true)), false, false, false, egui::Vec2::ZERO);
        }
        if let Some((paths, stroke_width_nm)) = &assembly_label {
            let width = *stroke_width_nm as f32 / pcbcraft_engine::schematic::GRID_NM as f32 * self.camera.unit_step();
            let stroke = egui::Stroke::new(width, pcbcraft_chrome::board::graphic_color(pcbcraft_chrome::board::GraphicStyle::Fabrication));
            for path in paths.iter() {
                painter.add(egui::Shape::line(path.iter().map(|point| self.camera.screen(*point, area)).collect(), stroke));
            }
        }
        // Keep both stationary and dragged resize handles above the artwork, reference and assembly label.
        let resize_handles = if resized_in_place.is_some() {
            preview.first()
        } else if self.selection.len() == 1 && matches!(self.tool, Tool::Select) {
            self.selected.filter(|id| preview.is_empty() || !replaced.contains(id)).and_then(|id| item.objects.get(&id))
        } else {
            None
        };
        if let Some(primitive) = resize_handles {
            board::vertex_handles(
                &painter,
                shape_handles::handles(primitive).into_iter().map(|(_, at)| self.camera.screen(at, area)),
                handle_color(item.kind),
            );
        }
        if let Tool::Box { start, .. } = self.tool
            && let Some(point) = pointer
        {
            let rect = Rect::from_two_pos(start, point);
            let crossing = point.x < start.x;
            let count = item
                .objects
                .values()
                .filter(|p| {
                    visible(p) && {
                        let b = bounds(p, &self.camera, area);
                        if crossing { rect.intersects(b) } else { rect.contains_rect(b) }
                    }
                })
                .count();
            if item.kind == Kind::Footprint {
                pcbcraft_chrome::selection::board_marquee(&painter, rect, crossing, count);
            } else {
                pcbcraft_chrome::selection::marquee(&painter, rect, crossing, count);
            }
        }
        if item.kind == Kind::Footprint {
            authoring::board_origin(&painter, origin);
        } else {
            authoring::origin(&painter, origin);
        }
    }

    /// Dispatch focused canvas keyboard shortcuts (platform-parameterized for deterministic
    /// Windows AltGr testing).
    fn dispatch_canvas_keys(&mut self, ui: &Ui, item: &Item, keymap: &crate::keymap::Keymap, state: CanvasKeyContext, windows: bool) {
        let CanvasKeyContext { show_courtyard, tool_before_escape, selecting_at_start } = state;
        enum CanvasKey {
            Key(crate::keymap::ChordKey),
            Paste,
        }
        let visible = |p: &Primitive| show_courtyard || !pcbcraft_engine::authoring::courtyard::is_courtyard_primitive(p);
        // Actions these editors never dispatch (#418) never block a fallback here.
        let inactive = crate::keymap::inactive_in_definition_editors();
        let mut select_all_ignore = inactive.clone();
        select_all_ignore.push(crate::keymap::ASSISTANT_TOGGLE);
        // Select All runs before the clipboard so a copy in the same frame takes the new
        // selection; the events it matched are dropped from the per-event chain below so one
        // press never also starts Move, Duplicate or another modifier-tolerant action.
        let select_all_hits: Vec<bool> = ui.input(|i| {
            if !i.focused {
                return Vec::new();
            }
            crate::keymap::chord_keys_on(i, windows)
                .into_iter()
                .map(|ev| ev.pressed && keymap.matches_chord_key_ignoring(crate::keymap::EDIT_SELECT_ALL, ev, &select_all_ignore))
                .collect()
        });
        if select_all_hits.contains(&true) {
            let _ = self.select_many(item.objects.iter().filter(|(_, p)| visible(p)).map(|(id, _)| *id).collect());
        }
        // Command-only C/X/V arrive as normalized clipboard events on desktop; a raw
        // key press only appears when another modifier bypasses that translation.
        // egui-winit emits Paste("") when the OS clipboard read is empty and
        // PasteImage when it holds only an image — both mean "paste intent" here.
        // A raw C/X/V or modified Delete bound exactly to an action active here runs that
        // action instead, before any clipboard operation can change the selection.
        let active = crate::keymap::active_in_definition_editors();
        let raw_clipboard = |i: &egui::InputState, clip: egui::Key| {
            crate::keymap::chord_keys_on(i, windows)
                .into_iter()
                .any(|ev| ev.pressed && ev.key == clip && ev.raw.command && !keymap.any_exact(&active, ev))
        };
        let copied = ui.input(|i| i.focused && (i.events.iter().any(|event| matches!(event, egui::Event::Copy)) || raw_clipboard(i, egui::Key::C)));
        let cut = ui.input(|i| i.focused && (i.events.iter().any(|event| matches!(event, egui::Event::Cut)) || raw_clipboard(i, egui::Key::X)));
        if copied {
            self.copy(ui.ctx());
        }
        if cut {
            self.cut(ui.ctx());
        }
        let keys = ui.input(|i| {
            if !i.focused {
                return Vec::new();
            }
            let mut out = Vec::new();
            let normalized = crate::keymap::chord_keys_on(i, windows);
            let mut norm_iter = normalized.into_iter().enumerate();
            for event in &i.events {
                match event {
                    egui::Event::Key { .. } => {
                        if let Some((index, ev)) = norm_iter.next()
                            && ev.pressed
                            && !select_all_hits.get(index).copied().unwrap_or(false)
                        {
                            out.push(CanvasKey::Key(ev));
                        }
                    }
                    egui::Event::Paste(_) | egui::Event::PasteImage(_) => out.push(CanvasKey::Paste),
                    _ => {}
                }
            }
            out
        });
        if let Some(tool) = tool_before_escape {
            self.tool = tool;
        }
        // A pointer action can finish a tool and leave its selection in place. Backspace
        // can act on that selection after a keyboard cancellation or transition to Select.
        let mut backspace_blocked = !selecting_at_start && matches!(self.tool, Tool::Select);
        for input_key in keys {
            let selecting = matches!(self.tool, Tool::Select);
            match input_key {
                CanvasKey::Paste => self.paste(ui.ctx()),
                CanvasKey::Key(ev) if ev.key == egui::Key::V && ev.raw.command && !keymap.any_exact(&active, ev) => self.paste(ui.ctx()),
                CanvasKey::Key(ev) => {
                    let key = ev.key;
                    let modifiers = ev.modifiers;
                    if key == egui::Key::Escape {
                        self.tool = Tool::Select;
                        backspace_blocked = false;
                    } else if key == egui::Key::Delete && selecting && !keymap.any_exact(&active, ev) {
                        self.delete();
                    } else if key == egui::Key::Backspace
                        && modifiers.is_none()
                        && let Tool::Polyline { kind: Place::PolygonPad, points, .. } = &mut self.tool
                    {
                        points.pop();
                        self.error = None;
                    } else if key == egui::Key::Backspace && selecting && !backspace_blocked && modifiers.is_none() {
                        self.backspace_in_select();
                    } else if keymap.matches_chord_key_ignoring(crate::keymap::EDIT_DUPLICATE, ev, &inactive) {
                        self.duplicate();
                    } else if keymap.matches_chord_key_with_mode(crate::keymap::LIBRARY_ROTATE_CW, ev, crate::keymap::MatchMode::AnyModifier) {
                        self.rotate_by(1);
                    } else if keymap.matches_chord_key_with_mode(crate::keymap::LIBRARY_ROTATE_CCW, ev, crate::keymap::MatchMode::AnyModifier) {
                        self.rotate_by(-1);
                    } else if keymap.matches_chord_key(crate::keymap::LIBRARY_PLACE_PIN_PAD, ev) {
                        self.start_tool(if item.kind == Kind::Symbol { Place::Pin } else { Place::Pad });
                    } else if keymap.matches_chord_key(crate::keymap::LIBRARY_PLACE_LINE, ev) {
                        self.start_tool(Place::Line);
                    } else if keymap.matches_chord_key(crate::keymap::LIBRARY_PLACE_TEXT, ev) {
                        self.start_tool(Place::Text);
                    } else if item.kind == Kind::Footprint
                        && keymap.matches_chord_key_with_mode(crate::keymap::LIBRARY_PLACE_COURTYARD, ev, crate::keymap::MatchMode::Exact)
                    {
                        self.start_tool(Place::Courtyard);
                        if matches!(self.tool, Tool::Draw { kind: Place::Courtyard, .. }) {
                            self.set_show_courtyard(true);
                        }
                    } else if keymap.matches_chord_key_with_mode(crate::keymap::LIBRARY_MOVE, ev, crate::keymap::MatchMode::AnyModifier) {
                        self.begin_move();
                    } else if self.selection.len() == 1
                        && keymap.matches_chord_key_with_mode(crate::keymap::LIBRARY_PROPERTIES, ev, crate::keymap::MatchMode::AnyModifier)
                    {
                        // One press runs at most one action: Properties only when no earlier
                        // branch (Move included) took this event.
                        self.details_requested = true;
                    }
                }
            }
            if !selecting && matches!(self.tool, Tool::Select) {
                backspace_blocked = false;
            }
        }
        // Only an unmodified Enter (by the event's own modifiers) commits a draft, so a modified
        // Enter bound to another action does not also finish the polyline.
        if ui.input(|i| {
            i.events.iter().any(|e| matches!(e, egui::Event::Key { key: egui::Key::Enter, pressed: true, modifiers, .. } if modifiers.is_none()))
        }) {
            match self.tool.clone() {
                Tool::Polyline { kind, points, revision } => match self.finish_polyline(kind, points, false, revision) {
                    Ok(()) if kind == Place::PolygonPad => self.tool = Tool::Draw { kind, start: None, revision: self.session.revision() },
                    Ok(()) => (),
                    Err(error) => self.error = Some(error),
                },
                Tool::Courtyard { points, revision } => {
                    match pcbcraft_engine::authoring::courtyard::make_courtyard_polygon(points, self.drawing_stroke_nm)
                        .and_then(|primitive| self.execute(revision, Action::Insert { primitive }))
                    {
                        Ok(()) => {
                            self.show_courtyard = true;
                            self.tool = Tool::Select;
                        }
                        Err(error) => self.error = Some(error),
                    }
                }
                _ => {}
            }
        }
    }
}
struct CanvasKeyContext {
    show_courtyard: bool,
    tool_before_escape: Option<Tool>,
    selecting_at_start: bool,
}

/// Build the usual artwork draft from the shared polyline gesture.
fn graphic_object(points: Vec<Point>, closed: bool, kind: Kind, purpose: GraphicPurpose, stroke_nm: i64, drawing_fill: Fill) -> Primitive {
    let graphic = Graphic {
        geometry: pcbcraft_engine::library_graphics::Geometry::Polyline { points, closed },
        stroke_nm,
        fill: if closed && kind == Kind::Symbol { drawing_fill } else { Fill::None },
    };
    if kind == Kind::Symbol { Primitive::Graphic { graphic } } else { Primitive::Artwork { artwork: foot::Artwork::new(purpose, graphic) } }
}

/// Allocate the lowest electrical number no unit uses through the engine's shared allocator, so
/// the Pin and Pad tools refuse only where paste, duplicate and arrays would; object allocation
/// remains inside the engine.
fn primitive(item: &Item, kind: Place, start: Point, end: Point) -> Result<Primitive, String> {
    if kind == Place::NonPlatedHole {
        return Ok(Primitive::NonPlatedHole {
            hole: foot::CircularNpth { center: end, diameter_nm: 1_000_000, machining: Vec::new(), finished_hole: None },
        });
    }
    // Seed "0": the allocator tries 1, 2, 3, ... and skips numbers of every unit.
    let number = pcbcraft_engine::authoring::next_number(item, "0")?;
    let min = Point { x_nm: start.x_nm.min(end.x_nm), y_nm: start.y_nm.min(end.y_nm) };
    let max = Point { x_nm: start.x_nm.max(end.x_nm), y_nm: start.y_nm.max(end.y_nm) };
    Ok(match kind {
        Place::Pin => Primitive::Pin {
            number,
            name: None,
            electrical_type: ElectricalType::Passive,
            alternates: Vec::new(),
            internal_pull: None,
            pull_resistance_range: None,
            at: end,
            appearance: Some(Default::default()),
        },
        Place::Pad => Primitive::Pad {
            pad: foot::RectPad {
                number,
                center: end,
                width_nm: 600_000,
                height_nm: 800_000,
                rotation: 0,
                shape: PadShape::Rectangle,
                copper: CopperBinding::ComponentSide,
                corner_radius_nm: 0,
                drill_nm: None,
                plated_slot: None,
                machining: Vec::new(),
                opposite_copper: None,
                pad_stack: None,
                process: None,
                castellated: false,
                finished_hole: None,
            },
        },
        Place::Arc | Place::Polyline | Place::PolygonPad | Place::NonPlatedHole | Place::Courtyard => {
            return Err("Choose drawing geometry through its parameterized tool.".into());
        }
        Place::Line => Primitive::Line { from: start, to: end },
        Place::Rectangle => Primitive::Rectangle { min, max },
        Place::Circle => {
            Primitive::Circle { center: start, radius_nm: ((end.x_nm - start.x_nm) as f64).hypot((end.y_nm - start.y_nm) as f64).round() as i64 }
        }
        Place::Text => Primitive::Text { at: end, text: "Text".into(), align: TextAlign::Start },
    })
}
/// A pin the open Pin table points at. The canvas marks it instead of the selection, which stays
/// as it is, and pans to keep it clear of the dialog.
#[derive(Clone, Debug)]
pub(super) struct PinHighlight {
    object: u64,
    /// The document with the pin's unit shown, when that is not the active unit.
    other_unit: Option<std::sync::Arc<Item>>,
    /// Where the dialog is drawn, and the window it is drawn in.
    dialog: Rect,
    viewport: egui::ViewportId,
}

impl PinHighlight {
    /// Point at pin `object` of `unit` in `item`, which the dialog at `dialog` covers. A view of
    /// another unit made by `previous` is kept while it still applies; the caller drops `previous`
    /// when the document changes. `None` when the unit has no such object.
    pub(super) fn new(
        item: &std::sync::Arc<Item>,
        unit: &str,
        object: u64,
        dialog: Rect,
        viewport: egui::ViewportId,
        previous: Option<&Self>,
    ) -> Option<Self> {
        let other_unit = if unit == item.unit {
            None
        } else {
            let kept = previous.and_then(|previous| previous.other_unit.clone()).filter(|shown| shown.unit == unit);
            Some(kept.or_else(|| {
                let mut shown = (**item).clone();
                shown.show_unit(unit).then(|| shown.into())
            })?)
        };
        other_unit.as_ref().unwrap_or(item).objects.contains_key(&object).then_some(Self { object, other_unit, dialog, viewport })
    }

    /// The other unit the canvas shows for the pin, if it is not in the active one.
    #[cfg(test)]
    pub(super) fn shown_unit(&self) -> Option<&str> {
        self.other_unit.as_ref().map(|item| item.unit.as_str())
    }

    /// The pin and the rectangle kept clear of it, which decide what the canvas shows.
    pub(super) fn place(&self) -> (u64, Rect) {
        (self.object, self.dialog)
    }
}

/// Project primitive bounds through the active definition camera.
fn bounds(primitive: &Primitive, camera: &crate::canvas_camera::Camera, area: Rect) -> Rect {
    points(primitive).into_iter().fold(Rect::NOTHING, |rect, point| rect.union(Rect::from_pos(camera.screen(point, area))))
}
/// The modifiers of this frame's last primary-button release, or the current modifiers when no
/// release arrived, so a modifier pressed or released later in the same batch cannot change what
/// the release meant.
fn release_modifiers(input: &egui::InputState) -> egui::Modifiers {
    input
        .events
        .iter()
        .rev()
        .find_map(|event| match event {
            egui::Event::PointerButton { button: egui::PointerButton::Primary, pressed: false, modifiers, .. } => Some(*modifiers),
            _ => None,
        })
        .unwrap_or(input.modifiers)
}

/// Paint `shown` primitives in layer order: filled graphics, then outlines and lettering, then
/// courtyards, then previews. Move and placement previews participate in the same fill order.
/// Selected drawings get a halo under their ink and a tint inside rectangles and circles. For
/// unfilled drawings both go straight above the fills, so they never cover pads, pins or
/// lettering. `footprint` draws the selection in the canvas scheme rather than the interface
/// palette.
fn paint_shown_primitives(
    painter: &egui::Painter,
    shown: &[(Option<u64>, &Primitive, bool, pcbcraft_chrome::preview_style::PreviewState)],
    camera: &crate::canvas_camera::Camera,
    area: Rect,
    footprint: bool,
) {
    let fills = LetteringFills::new(shown.iter().filter_map(|(_, primitive, _, state)| match primitive {
        Primitive::Graphic { graphic } if *state == pcbcraft_chrome::preview_style::PreviewState::Solid => Some(graphic),
        _ => None,
    }));
    let courtyard = pcbcraft_engine::authoring::courtyard::is_courtyard_primitive;
    let filled = |primitive: &Primitive| matches!(primitive, Primitive::Graphic { graphic } if graphic.fill != Fill::None);
    let accent = handle_color(if footprint { Kind::Footprint } else { Kind::Symbol });
    for (_, primitive, selected, state) in shown.iter().filter(|(_, primitive, _, _)| filled(primitive)) {
        if *selected {
            selection_halo::paint_halo(painter, primitive, camera, area, accent);
        }
        paint(painter, primitive, camera, area, *selected, &fills, footprint, *state);
        if *selected {
            selection_halo::paint_tint(painter, primitive, camera, area, accent);
        }
    }
    for (_, primitive, _, _) in shown.iter().filter(|(_, primitive, selected, _)| *selected && !filled(primitive)) {
        selection_halo::paint_tint(painter, primitive, camera, area, accent);
        selection_halo::paint_halo(painter, primitive, camera, area, accent);
    }
    for (_, primitive, selected, state) in shown
        .iter()
        .filter(|(id, primitive, _, _)| id.is_some() && !filled(primitive) && !courtyard(primitive))
        .chain(shown.iter().filter(|(id, primitive, _, _)| id.is_some() && courtyard(primitive)))
        .chain(shown.iter().filter(|(id, primitive, _, _)| id.is_none() && !filled(primitive)))
    {
        paint(painter, primitive, camera, area, *selected, &fills, footprint, *state);
    }
}

/// Model-space corners of a pin's electrical-type label, measured with the same font as
/// [`paint_pin_type_labels`], so Fit keeps the label in view. Other primitives and pins without a
/// native lead have no label and give `None`.
fn pin_type_label_extent(ui: &Ui, primitive: &Primitive) -> Option<[Point; 2]> {
    // Measure at a fixed size and scale, since the painted size follows the zoom.
    const MEASURE_SIZE: f32 = 100.0;
    let Primitive::Pin { at, electrical_type, appearance: Some(appearance), .. } = primitive else { return None };
    let text = pcbcraft_engine::authoring::pin_table::electrical_type_label(*electrical_type);
    let size = ui.painter().layout_no_wrap(text.to_owned(), egui::FontId::proportional(MEASURE_SIZE), egui::Color32::PLACEHOLDER).size();
    let nm_per_point = appearance.number_height_nm as f32 * pin_type_labels::HEIGHT_FRACTION / MEASURE_SIZE;
    pin_type_labels::extent(*at, appearance.end(*at), (size.x * nm_per_point).round() as i64, (size.y * nm_per_point).round() as i64)
}

/// Write each shown pin's electrical type beyond its connection point, scaled with the pin
/// numbers. Pins without a native lead have no direction to follow and are skipped, as are
/// labels too small to read at the current zoom.
fn paint_pin_type_labels(
    painter: &egui::Painter,
    shown: &[(Option<u64>, &Primitive, bool, pcbcraft_chrome::preview_style::PreviewState)],
    camera: &crate::canvas_camera::Camera,
    area: Rect,
) {
    let color = Tokens::drawing().accent;
    let scale = camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32;
    for (_, primitive, _, _) in shown {
        let Primitive::Pin { at, electrical_type, appearance: Some(appearance), .. } = primitive else { continue };
        let font_size = appearance.number_height_nm as f32 * scale * pin_type_labels::HEIGHT_FRACTION;
        if font_size < pin_type_labels::MIN_FONT_SIZE {
            continue;
        }
        let text = pcbcraft_engine::authoring::pin_table::electrical_type_label(*electrical_type);
        let galley = painter.layout_no_wrap(text.to_owned(), egui::FontId::proportional(font_size), color);
        let connection = camera.screen(*at, area);
        if let Some((pos, angle)) = pin_type_labels::layout(connection, camera.screen(appearance.end(*at), area), galley.size()) {
            painter.add(egui::epaint::TextShape::new(pos, galley, color).with_angle(angle));
        }
    }
}

/// Render symbol ink, numbered copper/drills and technical layers with existing chrome colors.
/// A symbol's Background fill uses the shared symbol-body colour. Lettering anchored on one of
/// the drawing's Solid fills uses canvas-coloured ink where needed for contrast.
/// `footprint` draws the selection box in the canvas scheme's selection colour.
#[allow(clippy::too_many_arguments)]
fn paint(
    painter: &egui::Painter,
    primitive: &Primitive,
    camera: &crate::canvas_camera::Camera,
    area: Rect,
    selected: bool,
    fills: &LetteringFills<'_>,
    footprint: bool,
    preview_state: pcbcraft_chrome::preview_style::PreviewState,
) {
    use pcbcraft_chrome::preview_style::{self, PreviewState};
    let t = Tokens::drawing();
    let hatched = preview_state == PreviewState::CommitHatched;
    let at = |point| camera.screen(point, area);
    let scale = camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32;
    let stroke = authoring::ink_stroke();
    let corners = |center: Point, w: i64, h: i64, rotation: u16| {
        let angle = (rotation as f32).to_radians();
        [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)].map(|(x, y)| {
            let (x, y) = (x * w as f32 * scale, y * h as f32 * scale);
            at(center) + vec2(x * angle.cos() - y * angle.sin(), x * angle.sin() + y * angle.cos())
        })
    };
    let lettering = |point, f: &dyn Fn(&egui::Painter, egui::Color32)| {
        crate::definition_graphics::paint_lettering(painter, fills, point, at, t.canvas_ink, t.canvas, f);
    };
    let paint_graphic = |graphic: &Graphic, state: PreviewState| {
        if let pcbcraft_engine::library_graphics::Geometry::Text { at: anchor, .. } = graphic.geometry {
            if state == PreviewState::CommitHatched {
                crate::definition_graphics::paint_lettering_hatch(painter, graphic, at, t.canvas_ink);
            }
            let text_state = if state == PreviewState::DeferredDimmed { PreviewState::DeferredDimmed } else { PreviewState::Solid };
            lettering(anchor, &|painter, ink| {
                crate::definition_graphics::paint_with_state(painter, graphic, at, scale, ink, t.symbol_body, text_state)
            });
        } else {
            crate::definition_graphics::paint_with_state(painter, graphic, at, scale, t.canvas_ink, t.symbol_body, state);
        }
    };
    match primitive {
        Primitive::Graphic { graphic } => paint_graphic(graphic, preview_state),
        Primitive::Artwork { artwork } => {
            let scheme = pcbcraft_chrome::canvas_scheme::active();
            let ink = match artwork.purpose {
                GraphicPurpose::Silkscreen => scheme.silkscreen.front,
                GraphicPurpose::Fabrication => scheme.fabrication.front,
                GraphicPurpose::Courtyard => scheme.courtyard.front,
            };
            if artwork.filled() {
                // Filled silkscreen may be concave, so paint its triangles as Layout does.
                let width = artwork.graphic.stroke_nm as f32 * scale;
                for path in artwork.graphic.paths() {
                    let triangles = artwork.fill_triangles(&path);
                    let points: Vec<_> = path.into_iter().map(&at).collect();
                    match preview_state {
                        PreviewState::Solid => {
                            board::GraphicDrawing::paint_physical(painter, &points, &triangles, true, width, ink);
                        }
                        PreviewState::CommitHatched => {
                            preview_style::hatched_artwork(painter, &points, &triangles, width, ink);
                        }
                        PreviewState::DeferredDimmed => {
                            let dimmed = preview_style::deferred_painter(painter);
                            board::GraphicDrawing::paint_physical(&dimmed, &points, &triangles, true, width, ink);
                        }
                    }
                }
            } else {
                crate::definition_graphics::paint_with_state(painter, &artwork.graphic, at, scale, ink, scheme.background, preview_state);
            }
        }
        Primitive::Pin { at: point, number, name, appearance: Some(a), .. } => {
            for graphic in a.graphics(*point, number, name.as_deref()) {
                let state = if matches!(graphic.geometry, pcbcraft_engine::library_graphics::Geometry::Text { .. })
                    && preview_state == PreviewState::CommitHatched
                {
                    PreviewState::Solid
                } else {
                    preview_state
                };
                paint_graphic(&graphic, state);
            }
            if selected {
                painter.circle_stroke(at(*point), authoring::PIN_RADIUS, authoring::selection_stroke());
            }
        }
        Primitive::Pin { at: point, number, name, .. } => {
            let point = at(*point);
            if hatched {
                preview_style::hatched_circle(painter, point, authoring::PIN_RADIUS, 0.0, stroke.color, None);
            } else {
                painter.circle_stroke(point, authoring::PIN_RADIUS, stroke);
            }
            let anchor = point + authoring::pin_label_offset();
            let text = format!("{number} {}", name.as_deref().unwrap_or(""));
            lettering(camera.unsnapped(anchor, area), &|painter, ink| {
                painter.text(anchor, egui::Align2::LEFT_BOTTOM, &text, egui::FontId::proportional(t.font_small), ink);
            });
        }
        Primitive::Line { from, to } => {
            if hatched {
                preview_style::hatched_segment(painter, [at(*from), at(*to)], stroke.width, stroke.color);
            } else {
                painter.line_segment([at(*from), at(*to)], stroke);
            }
        }
        Primitive::Rectangle { min, max } => {
            let rect = Rect::from_two_pos(at(*min), at(*max));
            if hatched {
                preview_style::hatched_rect(painter, rect, stroke.color, false);
            } else {
                painter.rect_stroke(rect, 0, stroke, egui::StrokeKind::Middle);
            }
        }
        Primitive::Circle { center, radius_nm } => {
            let r = *radius_nm as f32 * scale;
            if hatched {
                preview_style::hatched_circle(painter, at(*center), r, 0.0, stroke.color, None);
            } else {
                painter.circle_stroke(at(*center), r, stroke);
            }
        }
        Primitive::Text { at: point, text, align } => {
            let alignment = match align {
                TextAlign::Start => egui::Align2::LEFT_CENTER,
                TextAlign::Middle => egui::Align2::CENTER_CENTER,
                TextAlign::End => egui::Align2::RIGHT_CENTER,
            };
            if hatched {
                let galley = painter.layout_no_wrap(text.clone(), egui::FontId::proportional(t.font_body), stroke.color);
                let text_rect = alignment.anchor_size(at(*point), galley.size());
                preview_style::hatched_rect(painter, text_rect.expand(2.0), stroke.color, false);
            }
            lettering(*point, &|painter, ink| {
                painter.text(at(*point), alignment, text, egui::FontId::proportional(t.font_body), ink);
            });
        }
        Primitive::Polyline { points } => {
            let pts: Vec<_> = points.iter().map(|p| at(*p)).collect();
            if hatched {
                preview_style::hatched_polyline(painter, &pts, false, stroke.width, stroke.color);
            } else {
                painter.add(egui::Shape::line(pts, stroke));
            }
        }
        Primitive::NonPlatedHole { hole } => {
            board::non_plated_hole_with_state(painter, at(hole.center), hole.diameter_nm as f32 * scale / 2., selected, preview_state);
        }
        Primitive::Pad { pad } => {
            let land = mounting_land(pad);
            board::footprint_with_state(
                painter,
                &[board::PadDrawing {
                    color: Some(if pad.copper == CopperBinding::AllCopper {
                        pcbcraft_chrome::canvas_scheme::active().through_hole_pad
                    } else {
                        board::copper_color(Some(true))
                    }),
                    number: pad.number.clone(),
                    center: at(pad.center),
                    copper: land.as_ref().map(|land| land.corners.map(at)),
                    contour: crate::board_canvas::pad_ink(
                        land.as_ref().map_or(&pad.shape, |land| &land.shape),
                        land.as_ref().and_then(|land| land.analytic_material()),
                        land.as_ref().map_or(pad.corner_radius_nm, |land| land.corner_radius_nm),
                        scale,
                        at,
                    ),
                    drill_radius: pad.drill_nm.map(|r| r as f32 * scale / 2.0),
                    plated_slot: pad
                        .plated_slot
                        .and_then(|slot| slot.resolve(pad.center, 0, false))
                        .map(|slot| (slot.cap_centres().map(at), slot.width_nm() as f32 * scale / 2.0)),
                    through_hole: pad.copper == CopperBinding::AllCopper,
                    net: None,
                }],
                &[],
                "",
                at(pad.center),
                board::copper_color(Some(true)),
                selected,
                false,
                false,
                egui::Vec2::ZERO,
                preview_state,
            );
        }
        Primitive::Outline { graphic } => board::footprint_with_state(
            painter,
            &[],
            &[board::GraphicDrawing {
                triangles: Vec::new(),
                color: None,
                points: corners(graphic.center, graphic.width_nm, graphic.height_nm, graphic.rotation).to_vec(),
                style: match graphic.purpose {
                    GraphicPurpose::Fabrication => board::GraphicStyle::Fabrication,
                    GraphicPurpose::Silkscreen => board::GraphicStyle::Silkscreen,
                    GraphicPurpose::Courtyard => board::GraphicStyle::Courtyard,
                },
                closed: true,
                stroke_width: None,
                reference: false,
            }],
            "",
            at(graphic.center),
            board::copper_color(Some(true)),
            selected,
            false,
            false,
            egui::Vec2::ZERO,
            preview_state,
        ),
        Primitive::Silkscreen { path } => board::footprint_with_state(
            painter,
            &[],
            &[board::GraphicDrawing {
                triangles: Vec::new(),
                color: None,
                points: path.points.iter().map(|p| at(*p)).collect(),
                style: board::GraphicStyle::Silkscreen,
                closed: path.closed,
                stroke_width: None,
                reference: false,
            }],
            "",
            at(primitive.anchor()),
            board::copper_color(Some(true)),
            selected,
            false,
            false,
            egui::Vec2::ZERO,
            preview_state,
        ),
    }
    if selected {
        painter.rect_stroke(
            bounds(primitive, camera, area).expand(authoring::PICK_PADDING),
            0,
            if footprint { authoring::board_selection_stroke() } else { authoring::selection_stroke() },
            egui::StrokeKind::Outside,
        );
    }
}

/// Hit graphics on their ink, so an unfilled fabrication rectangle cannot intercept clicks
/// inside copper lands merely because its bounding box encloses them.
fn hit(primitive: &Primitive, camera: &crate::canvas_camera::Camera, area: Rect, pointer: egui::Pos2) -> bool {
    let at = |point| camera.screen(point, area);
    let scale = camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32;
    let near = |a: egui::Pos2, b: egui::Pos2| {
        let line = b - a;
        let length = line.length_sq();
        let fraction = if length > 0.0 { ((pointer - a).dot(line) / length).clamp(0.0, 1.0) } else { 0.0 };
        pointer.distance(a + line * fraction) <= authoring::PICK_PADDING
    };
    let rectangle = |center: Point, w: i64, h: i64, rotation: u16, filled: bool| {
        let offset = pointer - at(center);
        let angle = -(rotation as f32).to_radians();
        let local = vec2(offset.x * angle.cos() - offset.y * angle.sin(), offset.x * angle.sin() + offset.y * angle.cos());
        let extent = vec2(w as f32, h as f32) * scale / 2.0;
        if filled {
            local.x.abs() <= extent.x + authoring::PAD_PICK_PADDING && local.y.abs() <= extent.y + authoring::PAD_PICK_PADDING
        } else {
            let inside = local.x.abs() <= extent.x + authoring::PICK_PADDING && local.y.abs() <= extent.y + authoring::PICK_PADDING;
            inside && ((local.x.abs() - extent.x).abs() <= authoring::PICK_PADDING || (local.y.abs() - extent.y).abs() <= authoring::PICK_PADDING)
        }
    };
    match primitive {
        Primitive::Graphic { graphic } | Primitive::Artwork { artwork: foot::Artwork { graphic, .. } } => {
            graphic.paths().iter().any(|points| {
                points.windows(2).any(|p| near(at(p[0]), at(p[1])))
                    || (graphic.closed() && points.first().zip(points.last()).is_some_and(|(a, b)| near(at(*a), at(*b))))
            }) || (graphic.fill != pcbcraft_engine::library_graphics::Fill::None && bounds(primitive, camera, area).contains(pointer))
        }
        Primitive::Pin { at: point, number, name, appearance: Some(a), .. } => {
            pointer.distance(at(*point)) <= authoring::PIN_PICK_RADIUS
                || near(at(*point), at(a.end(*point)))
                || a.graphics(*point, number, name.as_deref()).iter().flat_map(|g| g.paths()).any(|p| p.windows(2).any(|p| near(at(p[0]), at(p[1]))))
        }
        Primitive::Pin { at: point, .. } => pointer.distance(at(*point)) <= authoring::PIN_PICK_RADIUS,
        Primitive::Text { .. } => bounds(primitive, camera, area).expand(authoring::TEXT_PICK_PADDING).contains(pointer),
        Primitive::Line { from, to } => near(at(*from), at(*to)),
        Primitive::Rectangle { min, max } => {
            let a = at(*min);
            let b = at(*max);
            [a, egui::pos2(b.x, a.y), b, egui::pos2(a.x, b.y), a].windows(2).any(|pair| near(pair[0], pair[1]))
        }
        Primitive::Circle { center, radius_nm } => (pointer.distance(at(*center)) - *radius_nm as f32 * scale).abs() <= authoring::PICK_PADDING,
        Primitive::Polyline { points } => points.windows(2).any(|pair| near(at(pair[0]), at(pair[1]))),
        Primitive::Pad { pad } => {
            let drill = pad.drill_nm.unwrap_or(0) as f32 * scale / 2.;
            let near_drill = pointer.distance(at(pad.center)) <= drill.max(authoring::PICK_PADDING);
            let on_land = pad.mounting_land().is_some_and(|source| {
                let Some(land) = source.place(pad.center, &|point| point) else { return false };
                if let Some(material) = land.analytic_material() {
                    let offset = (pointer - at(land.center)) / scale;
                    let point = [land.center.x_nm as f64 + f64::from(offset.x), land.center.y_nm as f64 + f64::from(offset.y)];
                    let padding_nm = f64::from(authoring::PAD_PICK_PADDING / scale);
                    return material.signed_point_margin_nm(point).is_ok_and(|margin| margin.is_some_and(|distance| distance <= padding_nm));
                }
                rectangle(land.center, land.size_nm.0, land.size_nm.1, source.geometry.rotation, true)
            });
            near_drill || on_land
        }
        Primitive::NonPlatedHole { hole } => pointer.distance(at(hole.center)) <= (hole.diameter_nm as f32 * scale / 2.).max(authoring::PICK_PADDING),
        Primitive::Outline { graphic } => rectangle(graphic.center, graphic.width_nm, graphic.height_nm, graphic.rotation, false),
        Primitive::Silkscreen { path } => {
            path.points.windows(2).any(|pair| near(at(pair[0]), at(pair[1])))
                || (path.closed && path.points.first().zip(path.points.last()).is_some_and(|(a, b)| near(at(*a), at(*b))))
        }
    }
}

/// Electrical objects win overlaps with body graphics so labels and lands remain directly editable.
/// Hidden courtyard primitives are skipped so an invisible layer never intercepts clicks.
fn pick_visible(item: &Item, camera: &crate::canvas_camera::Camera, area: Rect, at: egui::Pos2, show_courtyard: bool) -> Option<u64> {
    let visible = |p: &&Primitive| show_courtyard || !pcbcraft_engine::authoring::courtyard::is_courtyard_primitive(p);
    item.objects
        .iter()
        .rev()
        .filter(|(_, p)| visible(p) && matches!(p, Primitive::Pin { .. } | Primitive::Pad { .. }))
        .chain(item.objects.iter().rev().filter(|(_, p)| visible(p) && !matches!(p, Primitive::Pin { .. } | Primitive::Pad { .. })))
        .find(|(_, p)| hit(p, camera, area, at))
        .map(|(id, _)| *id)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Legacy pin lettering follows the same ordered contrast clips as other lettering.
    /// The attachment marker is drawn only once.
    #[test]
    fn legacy_pin_lettering_respects_overlapping_rectangle_fills() {
        use pcbcraft_engine::library_graphics::{Geometry, Graphic};
        let point = |x_nm, y_nm| Point { x_nm, y_nm };
        let rectangle =
            |min, max, fill| Primitive::Graphic { graphic: Graphic { geometry: Geometry::Rectangle { min, max }, stroke_nm: 100_000, fill } };
        let solid = rectangle(point(-5_080_000, -5_080_000), point(5_080_000, 5_080_000), Fill::Solid);
        let body = rectangle(point(0, -2_540_000), point(2_540_000, 2_540_000), Fill::Background);
        let pin = Primitive::Pin {
            at: point(0, 0),
            number: "1".into(),
            name: Some("IN".into()),
            electrical_type: ElectricalType::Passive,
            alternates: Vec::new(),
            internal_pull: None,
            pull_resistance_range: None,
            appearance: None,
        };
        let camera = crate::canvas_camera::Camera::default();
        let area = Rect::from_min_size(egui::pos2(0., 0.), egui::vec2(400., 300.));
        let ctx = egui::Context::default();
        let t = Tokens::get();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            let solid_state = pcbcraft_chrome::preview_style::PreviewState::Solid;
            paint_shown_primitives(
                ui.painter(),
                &[(Some(1), &solid, false, solid_state), (Some(2), &body, false, solid_state), (Some(3), &pin, false, solid_state)],
                &camera,
                area,
                false,
            );
        });
        output.textures_delta.clear();
        let labels: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|item| match &item.shape {
                egui::Shape::Text(text) if text.galley.job.text == "1 IN" => Some((text.fallback_color, item.clip_rect)),
                _ => None,
            })
            .collect();
        assert_eq!(labels.len(), 3);
        assert_eq!(labels[0].0, t.canvas_ink);
        assert_eq!(
            labels[1],
            (t.canvas, Rect::from_two_pos(camera.screen(point(-5_080_000, -5_080_000), area), camera.screen(point(5_080_000, 5_080_000), area)))
        );
        assert_eq!(
            labels[2],
            (t.canvas_ink, Rect::from_two_pos(camera.screen(point(0, -2_540_000), area), camera.screen(point(2_540_000, 2_540_000), area)))
        );
        assert_eq!(output.shapes.iter().filter(|shape| matches!(shape.shape, egui::Shape::Circle(_))).count(), 1);
    }

    /// A moved Solid circle is drawn before stationary lettering and a moved-away fill leaves
    /// no canvas-coloured lettering behind.
    #[test]
    fn moved_circle_previews_draw_before_stationary_lettering() {
        use pcbcraft_engine::library_graphics::{Geometry, Graphic};
        let origin = Point { x_nm: 0, y_nm: 0 };
        let circle = Primitive::Graphic {
            graphic: Graphic { geometry: Geometry::Circle { center: origin, radius_nm: 2_540_000 }, stroke_nm: 100_000, fill: Fill::Solid },
        };
        let legacy = Primitive::Text { at: origin, text: "IN".into(), align: TextAlign::Middle };
        let camera = crate::canvas_camera::Camera::default();
        let area = Rect::from_min_size(egui::pos2(0., 0.), egui::vec2(400., 300.));
        let t = Tokens::get();
        let ctx = egui::Context::default();
        let solid_state = pcbcraft_chrome::preview_style::PreviewState::Solid;
        let mut output = ctx.run_ui(Default::default(), |ui| {
            paint_shown_primitives(ui.painter(), &[(Some(1), &legacy, false, solid_state), (None, &circle, true, solid_state)], &camera, area, false);
        });
        output.textures_delta.clear();
        let fill =
            output.shapes.iter().position(|item| matches!(&item.shape, egui::Shape::Path(path) if path.closed && path.fill == t.canvas_ink)).unwrap();
        let lettering = output
            .shapes
            .iter()
            .position(|item| matches!(&item.shape, egui::Shape::Text(text) if text.galley.job.text == "IN" && text.fallback_color == t.canvas))
            .unwrap();
        assert!(fill < lettering);
        let mut output = ctx.run_ui(Default::default(), |ui| {
            paint_shown_primitives(ui.painter(), &[(Some(1), &legacy, false, solid_state)], &camera, area, false);
        });
        output.textures_delta.clear();
        assert!(
            output
                .shapes
                .iter()
                .any(|item| matches!(&item.shape, egui::Shape::Text(text) if text.galley.job.text == "IN" && text.fallback_color == t.canvas_ink))
        );
    }

    /// The tint and halo of a selected unfilled rectangle are painted before a pad inside it, even
    /// when the pad comes first in the drawing order, so the pad keeps its own colour.
    #[test]
    fn the_selection_tint_stays_below_pads() {
        let pad = Item::new(Kind::Footprint).unwrap().objects[&1].clone();
        assert!(matches!(pad, Primitive::Pad { .. }));
        let reach = 20_000_000;
        let around = Primitive::Rectangle { min: Point { x_nm: -reach, y_nm: -reach }, max: Point { x_nm: reach, y_nm: reach } };
        let camera = crate::canvas_camera::Camera::default();
        let area = Rect::from_min_size(egui::pos2(0., 0.), egui::vec2(400., 300.));
        let ctx = egui::Context::default();
        use pcbcraft_chrome::preview_style::PreviewState;
        let paint = |shown: &[(Option<u64>, &Primitive, bool, PreviewState)]| -> Vec<egui::Shape> {
            let mut output = ctx.run_ui(Default::default(), |ui| paint_shown_primitives(ui.painter(), shown, &camera, area, true));
            output.textures_delta.clear();
            output.shapes.into_iter().map(|clipped| clipped.shape).collect()
        };
        let alone = paint(&[(Some(1), &pad, false, PreviewState::Solid)]);
        let shapes = paint(&[(Some(1), &pad, false, PreviewState::Solid), (Some(2), &around, true, PreviewState::Solid)]);
        let fill = handle_color(Kind::Footprint).gamma_multiply(0.12);
        let tint = shapes.iter().position(|shape| matches!(shape, egui::Shape::Path(path) if path.closed && path.fill == fill)).expect("tint");
        let first = shapes.iter().position(|shape| *shape == alone[0]).expect("pad");
        assert!(tint < first, "tint at {tint}, pad at {first}");
    }

    /// An omitted mounting land leaves the finished drill inside the editor's physical bounds.
    #[test]
    fn pad_stack_bounds_include_drill_without_mounting_copper() {
        use pcbcraft_engine::board::padstack::{CopperOverride, CopperSelector, LayerFeature, PadStack};
        let item = Item::new(Kind::Footprint).unwrap();
        let Primitive::Pad { mut pad } = item.objects[&1].clone() else { panic!("expected pad") };
        pad.copper = CopperBinding::AllCopper;
        pad.drill_nm = Some(400_000);
        pad.pad_stack = Some(Box::new(PadStack {
            copper: vec![CopperOverride { layer: CopperSelector::Mounting, feature: LayerFeature::Omitted }],
            ..PadStack::default()
        }));
        let center = pad.center;
        let samples = points(&Primitive::Pad { pad });
        for offset in [-200_000, 200_000] {
            assert!(samples.contains(&Point { x_nm: center.x_nm + offset, y_nm: center.y_nm + offset }));
        }
    }

    /// Press at `from`, move to `to` and, unless `cancel`, release there; with `cancel`, press
    /// Escape before the release, as a user abandoning the drag would.
    fn drag(h: &mut egui_kittest::Harness<'_, crate::PcbApp>, from: egui::Pos2, to: egui::Pos2, cancel: bool) {
        h.hover_at(from);
        h.run();
        h.event(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
        h.run();
        h.hover_at(to);
        h.run();
        if cancel {
            h.key_press(egui::Key::Escape);
            h.run();
        }
        h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
        h.run();
    }

    /// Dragging a corner handle of the selected symbol body resizes it to the grid in one
    /// undoable edit; Escape during a drag leaves the rectangle and its history unchanged (#617).
    #[test]
    fn rectangle_handle_drag_snaps_commits_once_and_escape_cancels() {
        use egui_kittest::kittest::Queryable;
        let mut app = crate::PcbApp::default();
        app.new_library_item(Kind::Symbol);
        let id = app.library_editors.active.unwrap();
        let body = {
            let doc = app.library_editors.documents.get_mut(&id).unwrap();
            let item = doc.session.snapshot();
            let body = *item.objects.iter().find(|(_, p)| shape_handles::handles(p).len() == 8).expect("a new symbol has a rectangular body").0;
            doc.select(Some(body)).unwrap();
            body
        };
        let mut h =
            egui_kittest::Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut crate::PcbApp| app.frame(ui), app);
        h.run();
        let area = h.get_by_label("Library canvas").rect();
        let corner = |h: &egui_kittest::Harness<'_, crate::PcbApp>| {
            let item = h.state().library_editors.documents[&id].session.snapshot();
            // Handles 0 and 2 are the minimum and maximum corners.
            let handles = shape_handles::handles(&item.objects[&body]);
            (handles[0].1, handles[2].1)
        };
        let (min, max) = corner(&h);
        let revision = h.state().library_editors.documents[&id].session.revision();
        let (from, to, step) = {
            let doc = &h.state().library_editors.documents[&id];
            let step = doc.camera.snap_nm();
            // Aim a little off the grid; the release must land on it.
            let target = Point { x_nm: max.x_nm + 2 * step + step / 3, y_nm: max.y_nm + step + step / 3 };
            (doc.camera.screen(max, area), doc.camera.screen(target, area), step)
        };

        drag(&mut h, from, to, true);
        assert_eq!(corner(&h), (min, max));
        assert_eq!(h.state().library_editors.documents[&id].session.revision(), revision);
        assert!(matches!(h.state().library_editors.documents[&id].tool, Tool::Select));

        drag(&mut h, from, to, false);
        let (resized_min, resized_max) = corner(&h);
        assert_eq!(resized_min, min);
        assert_eq!(resized_max, Point { x_nm: max.x_nm + 2 * step, y_nm: max.y_nm + step });
        assert_eq!(h.state().library_editors.documents[&id].session.revision(), revision + 1);
        crate::tests::click(&mut h, "Undo Library Edit");
        assert_eq!(corner(&h), (min, max));
    }

    /// Closing a pin's expanded properties without Apply, by its Close button or by Escape,
    /// discards the edited fields. Unapplied fields refuse every canvas gesture, so a draft left
    /// behind by the closed dialog froze the Symbol Editor canvas: the pin could not be dragged.
    #[test]
    fn closing_pin_properties_without_apply_leaves_the_canvas_usable() {
        use egui_kittest::kittest::{NodeT, Queryable};
        for escape in [false, true] {
            let mut app = crate::PcbApp::default();
            app.new_library_item(Kind::Symbol);
            let id = app.library_editors.active.unwrap();
            let pin = {
                let doc = app.library_editors.documents.get_mut(&id).unwrap();
                let item = doc.session.snapshot();
                let pin = *item.objects.iter().find(|(_, p)| matches!(p, Primitive::Pin { .. })).expect("a new symbol has a pin").0;
                doc.select(Some(pin)).unwrap();
                pin
            };
            let mut h = egui_kittest::Harness::builder()
                .with_size(egui::vec2(1400.0, 900.0))
                .build_ui_state(|ui, app: &mut crate::PcbApp| app.frame(ui), app);
            h.run();
            h.get_by_label("More properties…").scroll_to_me();
            h.run();
            crate::tests::click(&mut h, "More properties…");
            assert!(matches!(h.state().dialog, crate::Dialog::LibraryProperties(..)), "escape={escape}");
            let enabled = "an enabled pin length field";
            h.query_all_by_label("Length (mm)").find(|node| !node.accesskit_node().is_disabled()).expect(enabled).click();
            h.run();
            h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::A);
            h.query_all_by_label("Length (mm)").find(|node| !node.accesskit_node().is_disabled()).expect(enabled).type_text("3.81");
            h.run();
            assert!(h.state().library_editors.documents[&id].pending(), "escape={escape}: the dialog holds an unapplied length");
            if escape {
                // The first Escape may only release the focused field.
                for _ in 0..2 {
                    if matches!(h.state().dialog, crate::Dialog::LibraryProperties(..)) {
                        h.key_press(egui::Key::Escape);
                        h.run();
                    }
                }
            } else {
                crate::tests::click(&mut h, "Close");
            }
            assert!(matches!(h.state().dialog, crate::Dialog::None), "escape={escape}: the dialog closed");
            let doc = &h.state().library_editors.documents[&id];
            assert!(!doc.pending(), "escape={escape}: closing without Apply discards the unapplied fields");
            let item = doc.session.snapshot();
            let at = item.objects[&pin].anchor();
            let revision = doc.session.revision();
            assert_eq!(revision, 0, "escape={escape}: nothing was applied");

            // The canvas still takes a drag: the pin moves one grid step away from the body.
            let area = h.get_by_label("Library canvas").rect();
            let (from, to, target) = {
                let doc = &h.state().library_editors.documents[&id];
                let step = doc.camera.snap_nm();
                let target = Point { x_nm: at.x_nm + if at.x_nm < 0 { -step } else { step }, y_nm: at.y_nm };
                (doc.camera.screen(at, area), doc.camera.screen(target, area), target)
            };
            drag(&mut h, from, to, false);
            let doc = &h.state().library_editors.documents[&id];
            assert_eq!(doc.session.snapshot().objects[&pin].anchor(), target, "escape={escape}: the canvas moved the pin");
            assert_eq!(doc.session.revision(), revision + 1, "escape={escape}");
        }
    }

    /// All painted shapes of the last frame, with nested shape lists flattened, in paint order.
    fn painted(h: &egui_kittest::Harness<'_, crate::PcbApp>) -> Vec<egui::Shape> {
        fn walk(shape: &egui::Shape, out: &mut Vec<egui::Shape>) {
            match shape {
                egui::Shape::Vec(shapes) => shapes.iter().for_each(|shape| walk(shape, out)),
                shape => out.push(shape.clone()),
            }
        }
        let mut out = Vec::new();
        h.output().shapes.iter().for_each(|clipped| walk(&clipped.shape, &mut out));
        out
    }

    /// An Input pin is labelled "Input" in the accent colour on the canvas, and the View ribbon's
    /// Pin types hides the label without changing the symbol.
    #[test]
    fn input_pin_shows_a_type_label_until_pin_types_is_switched_off() {
        let mut app = crate::PcbApp::default();
        app.new_library_item(Kind::Symbol);
        let id = app.library_editors.active.unwrap();
        let (pin, primitive) = app.library_editors.documents[&id]
            .session
            .snapshot()
            .objects
            .iter()
            .find_map(|(id, p)| matches!(p, Primitive::Pin { .. }).then(|| (*id, p.clone())))
            .unwrap();
        let mut input = primitive;
        let Primitive::Pin { electrical_type, .. } = &mut input else { panic!("pin expected") };
        *electrical_type = ElectricalType::Input;
        app.library_editors.edit(id, 0, Action::Replace { object: pin, primitive: input }).unwrap();
        let revision = app.library_editors.documents[&id].session.revision();
        let mut h =
            egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_ui_state(|ui, app: &mut crate::PcbApp| app.frame(ui), app);
        h.run();
        let accent = Tokens::drawing().accent;
        let labels = |h: &egui_kittest::Harness<'_, crate::PcbApp>| {
            painted(h)
                .iter()
                .filter(|shape| matches!(shape, egui::Shape::Text(text) if text.galley.text() == "Input" && text.fallback_color == accent))
                .count()
        };
        crate::tests::click_tab(&mut h, "View");
        assert_eq!(labels(&h), 1, "the Input pin is labelled");
        crate::tests::click(&mut h, "Pin types");
        assert_eq!(labels(&h), 0, "Pin types hides the label");
        assert_eq!(h.state().library_editors.documents[&id].session.revision(), revision, "a view setting, not an edit");
    }

    /// Fit keeps a type label in view even when it reaches beyond the drawing, here above a pin
    /// that points down into the body from well above it.
    #[test]
    fn fit_keeps_a_type_label_beyond_the_drawing_in_view() {
        let mut app = crate::PcbApp::default();
        app.new_library_item(Kind::Symbol);
        let id = app.library_editors.active.unwrap();
        let (pin, primitive) = app.library_editors.documents[&id]
            .session
            .snapshot()
            .objects
            .iter()
            .find_map(|(id, p)| matches!(p, Primitive::Pin { .. }).then(|| (*id, p.clone())))
            .unwrap();
        let mut input = primitive;
        let Primitive::Pin { electrical_type, appearance: Some(appearance), at, .. } = &mut input else { panic!("pin expected") };
        *electrical_type = ElectricalType::Input;
        appearance.orientation = pcbcraft_engine::schematic::PinOrientation::Down;
        *at = Point { x_nm: 0, y_nm: -7_620_000 };
        app.library_editors.edit(id, 0, Action::Replace { object: pin, primitive: input }).unwrap();
        app.library_editors.documents.get_mut(&id).unwrap().camera.request_fit();
        let mut h =
            egui_kittest::Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_ui_state(|ui, app: &mut crate::PcbApp| app.frame(ui), app);
        h.run();
        let label = h
            .output()
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                shape @ egui::Shape::Text(text) if text.galley.text() == "Input" => Some((clipped.clip_rect, shape.visual_bounding_rect())),
                _ => None,
            })
            .expect("the Input label is painted");
        assert!(label.0.contains_rect(label.1), "label {:?} lies inside the canvas {:?}", label.1, label.0);
    }

    /// A closed path filled with the symbol ink, as `Fill::Solid` paints it.
    fn ink_fill(shape: &egui::Shape, ink: egui::Color32) -> bool {
        matches!(shape, egui::Shape::Path(path) if path.closed && path.fill == ink)
    }

    /// An ink-coloured line that is not itself a filled area and lies entirely inside `inside`:
    /// within a symbol body, these are the pin names.
    fn ink_line_inside(shape: &egui::Shape, ink: egui::Color32, inside: Rect) -> bool {
        match shape {
            egui::Shape::Path(path) => {
                !ink_fill(shape, ink)
                    && path.stroke.width > 0.0
                    && path.stroke.color == egui::epaint::ColorMode::Solid(ink)
                    && path.points.iter().all(|p| inside.contains(*p))
            }
            egui::Shape::LineSegment { points, stroke } => stroke.width > 0.0 && stroke.color == ink && points.iter().all(|p| inside.contains(*p)),
            _ => false,
        }
    }

    /// While a solid-filled body is resized, its preview is painted in the fill pass, so the
    /// pin names inside the body are still painted after it. The frame that releases the drag paints the
    /// body once (the committed size), not the old snapshot and the preview together (#617).
    #[test]
    fn filled_resize_preview_keeps_pins_on_top_and_release_paints_one_body() {
        use egui_kittest::kittest::Queryable;
        use pcbcraft_engine::library_graphics::{Fill, Geometry, Graphic};
        let mut app = crate::PcbApp::default();
        app.new_library_item(Kind::Symbol);
        let id = app.library_editors.active.unwrap();
        let body = {
            let doc = app.library_editors.documents.get_mut(&id).unwrap();
            let item = doc.session.snapshot();
            let (body, min, max) = item
                .objects
                .iter()
                .find_map(|(id, p)| match p {
                    Primitive::Rectangle { min, max } => Some((*id, *min, *max)),
                    _ => None,
                })
                .expect("a new symbol has a rectangular body");
            // The same body as a solid-filled symbol graphic, which the pin names overlap.
            let primitive =
                Primitive::Graphic { graphic: Graphic { geometry: Geometry::Rectangle { min, max }, stroke_nm: 100_000, fill: Fill::Solid } };
            doc.execute(doc.session.revision(), Action::Replace { object: body, primitive }).unwrap();
            doc.select(Some(body)).unwrap();
            body
        };
        let mut h =
            egui_kittest::Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut crate::PcbApp| app.frame(ui), app);
        h.run();
        let area = h.get_by_label("Library canvas").rect();
        let revision = h.state().library_editors.documents[&id].session.revision();
        let (from, to, inside) = {
            let doc = &h.state().library_editors.documents[&id];
            let handles = shape_handles::handles(&doc.session.snapshot().objects[&body]);
            let (min, max) = (doc.camera.screen(handles[0].1, area), doc.camera.screen(handles[2].1, area));
            let step = doc.camera.snap_nm();
            let to = doc.camera.screen(Point { x_nm: handles[2].1.x_nm + 2 * step, y_nm: handles[2].1.y_nm + step }, area);
            // Inside the original body outline, clear of its stroke and the handles.
            (max, to, Rect::from_two_pos(min, max).shrink(12.0))
        };
        h.hover_at(from);
        h.run();
        h.event(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
        h.run();
        h.hover_at(to);
        h.run();
        assert!(matches!(h.state().library_editors.documents[&id].tool, Tool::ResizeShape { .. }));
        let ink = Tokens::get().canvas_ink;
        let shapes = painted(&h);
        let fills: Vec<_> = shapes.iter().enumerate().filter(|(_, s)| ink_fill(s, ink)).map(|(i, _)| i).collect();
        assert_eq!(fills.len(), 1, "only the preview is filled while resizing");
        let names: Vec<_> = shapes.iter().enumerate().filter(|(_, s)| ink_line_inside(s, ink, inside)).map(|(i, _)| i).collect();
        assert!(!names.is_empty(), "the pin names lie inside the body");
        assert!(names.iter().all(|i| *i > fills[0]), "pin names {names:?} must be painted after the filled preview at {}", fills[0]);

        h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
        h.step();
        assert_eq!(h.state().library_editors.documents[&id].session.revision(), revision + 1);
        assert_eq!(painted(&h).iter().filter(|s| ink_fill(s, ink)).count(), 1, "the release frame paints the body once");
    }

    /// A later filled graphic must not hide a selected rectangle's stationary resize handle.
    #[test]
    fn overlapping_fill_keeps_selected_resize_handle_visible() {
        use egui_kittest::kittest::Queryable;
        use pcbcraft_engine::library_graphics::{Fill, Geometry, Graphic};
        let mut app = crate::PcbApp::default();
        app.new_library_item(Kind::Symbol);
        let id = app.library_editors.active.unwrap();
        let doc = app.library_editors.documents.get_mut(&id).unwrap();
        let item = doc.session.snapshot();
        let (body, min, max) = item
            .objects
            .iter()
            .find_map(|(id, p)| match p {
                Primitive::Rectangle { min, max } => Some((*id, *min, *max)),
                _ => None,
            })
            .unwrap();
        let filled =
            |min, max| Primitive::Graphic { graphic: Graphic { geometry: Geometry::Rectangle { min, max }, stroke_nm: 100_000, fill: Fill::Solid } };
        doc.execute(doc.session.revision(), Action::Replace { object: body, primitive: filled(min, max) }).unwrap();
        let start = Point { x_nm: max.x_nm - 1_270_000, y_nm: max.y_nm - 1_270_000 };
        let end = Point { x_nm: max.x_nm + 1_270_000, y_nm: max.y_nm + 1_270_000 };
        doc.execute(doc.session.revision(), Action::Insert { primitive: filled(start, end) }).unwrap();
        doc.select(Some(body)).unwrap();
        let mut h =
            egui_kittest::Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut crate::PcbApp| app.frame(ui), app);
        h.run();
        let area = h.get_by_label("Library canvas").rect();
        let pos = h.state().library_editors.documents[&id].camera.screen(max, area);
        let tokens = Tokens::drawing();
        let shapes = painted(&h);
        let handle = shapes
            .iter()
            .position(|shape| matches!(shape, egui::Shape::Rect(r) if r.stroke.color == tokens.accent && r.rect.center().distance(pos) < 0.1))
            .expect("selected corner handle");
        let cover = shapes.iter().rposition(|shape| ink_fill(shape, tokens.canvas_ink)).expect("covering fill");
        assert!(handle > cover, "corner handle painted at {handle}, covering fill painted later at {cover}");
    }

    /// An out-of-bounds single or group move leaves the original drawing visible on release.
    /// The body starts near the ±500 mm format-8 bound, since a move past ±100 mm now moves the
    /// draft to format 8 instead of being refused (#1039).
    #[test]
    fn refused_move_release_paints_original_geometry() {
        use egui_kittest::kittest::Queryable;
        use pcbcraft_engine::library_graphics::{Fill, Geometry, Graphic};
        let min = Point { x_nm: 493_980_000, y_nm: 0 };
        let max = Point { x_nm: 499_060_000, y_nm: 5_080_000 };
        let center = Point { x_nm: 496_520_000, y_nm: 2_540_000 };
        for group in [false, true] {
            let mut app = crate::PcbApp::default();
            app.new_library_item(Kind::Symbol);
            let id = app.library_editors.active.unwrap();
            let doc = app.library_editors.documents.get_mut(&id).unwrap();
            let body = *doc.session.snapshot().objects.iter().find(|(_, p)| matches!(p, Primitive::Rectangle { .. })).unwrap().0;
            let original =
                Primitive::Graphic { graphic: Graphic { geometry: Geometry::Rectangle { min, max }, stroke_nm: 100_000, fill: Fill::Solid } };
            doc.execute(doc.session.revision(), Action::Replace { object: body, primitive: original.clone() }).unwrap();
            if group {
                let line = Primitive::Line { from: Point { x_nm: min.x_nm, y_nm: -2_540_000 }, to: Point { x_nm: center.x_nm, y_nm: -2_540_000 } };
                doc.execute(doc.session.revision(), Action::Insert { primitive: line }).unwrap();
                let other = *doc.session.snapshot().objects.last_key_value().unwrap().0;
                doc.select_many([body, other].into_iter().collect()).unwrap();
            } else {
                doc.select(Some(body)).unwrap();
            }
            let revision = doc.session.revision();
            let mut h = egui_kittest::Harness::builder()
                .with_size(egui::vec2(1200.0, 800.0))
                .build_ui_state(|ui, app: &mut crate::PcbApp| app.frame(ui), app);
            h.run();
            h.state_mut().library_editors.documents.get_mut(&id).unwrap().camera.center_on(center);
            h.run();
            let area = h.get_by_label("Library canvas").rect();
            let (from, to) = {
                let camera = &h.state().library_editors.documents[&id].camera;
                (camera.screen(center, area), camera.screen(Point { x_nm: 501_600_000, y_nm: center.y_nm }, area))
            };
            assert!(area.contains(to));
            let ink = Tokens::get().canvas_ink;
            let fill_right = |h: &egui_kittest::Harness<'_, crate::PcbApp>| {
                let fills: Vec<_> = painted(h).into_iter().filter(|s| ink_fill(s, ink)).map(|s| s.visual_bounding_rect().right()).collect();
                assert_eq!(fills.len(), 1, "exactly one body in the frame");
                fills[0]
            };
            let original_right = fill_right(&h);
            h.hover_at(from);
            h.run();
            if !group {
                h.key_press(egui::Key::M);
                h.run();
                h.hover_at(to);
                h.run();
            }
            let press_at = if group { from } else { to };
            h.event(egui::Event::PointerButton {
                pos: press_at,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::NONE,
            });
            h.run();
            h.hover_at(to);
            h.run();
            let tool = &h.state().library_editors.documents[&id].tool;
            assert!(if group { matches!(tool, Tool::MoveGroup { .. }) } else { matches!(tool, Tool::Move { .. }) });
            assert!(fill_right(&h) > original_right, "moving paints the preview");
            h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
            h.step();
            let doc = &h.state().library_editors.documents[&id];
            assert_eq!(doc.session.revision(), revision);
            assert_eq!(doc.session.snapshot().objects[&body], original);
            assert!(doc.error.is_some());
            assert_eq!(fill_right(&h), original_right, "release paints the original body (group: {group})");
        }
    }

    /// A resize past the ±500 mm drawing bound is flagged during the drag instead of being
    /// previewed as valid, and the release frame that refuses it paints the original body
    /// with the revision unchanged (#730). Past ±100 mm the draft moves to format 8 (#1039),
    /// so the body starts near the format-8 bound.
    #[test]
    fn resize_past_the_drawing_bound_is_flagged_and_release_paints_the_original() {
        use egui_kittest::kittest::Queryable;
        use pcbcraft_engine::library_graphics::{Fill, Geometry, Graphic};
        let mut app = crate::PcbApp::default();
        app.new_library_item(Kind::Symbol);
        let id = app.library_editors.active.unwrap();
        let (min, max) = (Point { x_nm: 495_000_000, y_nm: 0 }, Point { x_nm: 499_060_000, y_nm: 5_080_000 });
        let body = {
            let doc = app.library_editors.documents.get_mut(&id).unwrap();
            let body =
                *doc.session.snapshot().objects.iter().find(|(_, p)| matches!(p, Primitive::Rectangle { .. })).expect("a new symbol has a body").0;
            let primitive =
                Primitive::Graphic { graphic: Graphic { geometry: Geometry::Rectangle { min, max }, stroke_nm: 100_000, fill: Fill::Solid } };
            doc.execute(doc.session.revision(), Action::Replace { object: body, primitive }).unwrap();
            doc.select(Some(body)).unwrap();
            body
        };
        let mut h =
            egui_kittest::Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut crate::PcbApp| app.frame(ui), app);
        h.run();
        h.state_mut().library_editors.documents.get_mut(&id).unwrap().camera.center_on(max);
        h.run();
        let area = h.get_by_label("Library canvas").rect();
        let revision = h.state().library_editors.documents[&id].session.revision();
        let (from, to, bound_x) = {
            let doc = &h.state().library_editors.documents[&id];
            let screen = |point| doc.camera.screen(point, area);
            (screen(max), screen(Point { x_nm: 501_600_000, y_nm: max.y_nm }), screen(Point { x_nm: 500_000_000, y_nm: 0 }).x)
        };
        assert!(area.contains(to), "the drag target {to:?} must be on the canvas {area:?}");
        let ink = Tokens::get().canvas_ink;
        // Right edge of the painted body fill; exactly one fill is painted in each frame.
        let fill_right = |h: &egui_kittest::Harness<'_, crate::PcbApp>| {
            let fills: Vec<_> = painted(h).into_iter().filter(|s| ink_fill(s, ink)).map(|s| s.visual_bounding_rect().right()).collect();
            assert_eq!(fills.len(), 1, "one body fill");
            fills[0]
        };
        h.hover_at(from);
        h.run();
        h.event(egui::Event::PointerButton { pos: from, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
        h.run();
        h.hover_at(to);
        h.run();
        assert!(matches!(h.state().library_editors.documents[&id].tool, Tool::ResizeShape { .. }));
        assert!(fill_right(&h) < bound_x, "the out-of-bounds size must not be previewed");
        let error = Tokens::get().error;
        assert!(painted(&h).iter().any(|s| matches!(s, egui::Shape::Circle(c) if c.stroke.color == error)), "the drag flags the refused size");

        h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
        h.step();
        let doc = &h.state().library_editors.documents[&id];
        assert_eq!(doc.session.revision(), revision);
        assert!(
            matches!(&doc.session.snapshot().objects[&body], Primitive::Graphic { graphic } if graphic.geometry == Geometry::Rectangle { min, max })
        );
        assert!(fill_right(&h) < bound_x, "the release frame paints the original body");
    }

    /// Rotating an uncommitted pin preview must not consume or skip an electrical number.
    #[test]
    fn placement_rotation_keeps_the_next_number_and_selected_defaults() {
        let mut editors = super::super::Editors::default();
        let id = editors.open(Item::new(Kind::Symbol).unwrap(), false).unwrap();
        let doc = editors.documents.get_mut(&id).unwrap();
        doc.select(Some(1)).unwrap();
        doc.start_tool(Place::Pin);
        doc.rotate_by(1);
        doc.rotate_by(-1);
        let item = doc.session.snapshot();
        let at = Point { x_nm: -5_080_000, y_nm: 2_540_000 };
        let primitive = doc.placement_primitive(&item, Place::Pin, at, at).unwrap();
        let Primitive::Pin { number, appearance, .. } = &primitive else { panic!() };
        assert_eq!(number, "3");
        assert_eq!(appearance.as_ref().unwrap().orientation, pcbcraft_engine::schematic::PinOrientation::Right);
        assert_eq!(doc.session.revision(), 0);
        doc.execute(0, Action::Insert { primitive }).unwrap();
        assert_eq!(doc.session.snapshot().symbol().unwrap().pins().len(), 3);
    }
    /// Repeat placement in an added unit skips numbers that inactive units already use.
    #[test]
    fn repeat_pin_placement_in_an_added_unit_skips_numbers_of_other_units() {
        let mut editors = super::super::Editors::default();
        let id = editors.open(Item::new(Kind::Symbol).unwrap(), false).unwrap();
        let doc = editors.documents.get_mut(&id).unwrap();
        doc.prototype = Some(doc.session.snapshot().objects[&1].clone());
        doc.execute(0, Action::AddUnit { unit: "aux".into() }).unwrap();
        let item = doc.session.snapshot();
        let at = Point { x_nm: 0, y_nm: 0 };
        for primitive in [doc.placement_primitive(&item, Place::Pin, at, at).unwrap(), primitive(&item, Place::Pin, at, at).unwrap()] {
            let Primitive::Pin { number, .. } = primitive else { panic!("pin expected") };
            assert_eq!(number, "3");
        }
    }
    /// Pins 1-513 spread over two units still leave 514 for the Pin tool in an empty third unit:
    /// the tool shares the engine's allocator rather than a private number search limit.
    #[test]
    fn pin_tool_numbers_past_513_when_lower_numbers_fill_other_units() {
        let mut editors = super::super::Editors::default();
        let id = editors.open(Item::new(Kind::Symbol).unwrap(), false).unwrap();
        let doc = editors.documents.get_mut(&id).unwrap();
        let template = doc.session.snapshot().objects[&1].clone();
        // Distinct 1.27 mm grid points within 12.7 mm of the center, skipping the row of the
        // two template pins; `k` restarts in each unit.
        let pin = |n: u32, k: u32| match template.clone() {
            Primitive::Pin { electrical_type, alternates, appearance, .. } => {
                let row = i64::from(k / 21);
                Primitive::Pin {
                    number: n.to_string(),
                    name: None,
                    electrical_type,
                    alternates,
                    internal_pull: None,
                    pull_resistance_range: None,
                    at: Point { x_nm: (i64::from(k % 21) - 10) * 1_270_000, y_nm: (if row < 10 { row - 10 } else { row - 9 }) * 1_270_000 },
                    appearance,
                }
            }
            other => other,
        };
        for n in 3..=513 {
            if n == 258 {
                doc.execute(doc.session.revision(), Action::AddUnit { unit: "b".into() }).unwrap();
            }
            doc.execute(doc.session.revision(), Action::Insert { primitive: pin(n, if n < 258 { n } else { n - 258 }) }).unwrap();
        }
        doc.execute(doc.session.revision(), Action::AddUnit { unit: "c".into() }).unwrap();
        let item = doc.session.snapshot();
        assert_eq!(item.other_units.len(), 2);
        let at = Point { x_nm: 0, y_nm: 0 };
        let primitive = primitive(&item, Place::Pin, at, at).unwrap();
        let Primitive::Pin { number, .. } = &primitive else { panic!("pin expected") };
        assert_eq!(number, "514");
        doc.execute(doc.session.revision(), Action::Insert { primitive }).unwrap();
    }
    /// The assembly label preview stays on the canvas while a footprint draft has no pads or
    /// holes, centred on its fabrication body.
    #[test]
    fn assembly_label_preview_shows_for_a_draft_without_pads() {
        let mut editors = super::super::Editors::default();
        let id = editors.open(Item::new(Kind::Footprint).unwrap(), false).unwrap();
        let doc = editors.documents.get_mut(&id).unwrap();
        doc.execute(0, Action::Delete { objects: vec![1, 2, 3] }).unwrap();
        let body = pcbcraft_engine::board::definition::GraphicRect {
            purpose: pcbcraft_engine::board::definition::GraphicPurpose::Fabrication,
            center: Point { x_nm: 4_000_000, y_nm: 0 },
            width_nm: 1_600_000,
            height_nm: 800_000,
            rotation: 0,
            height_min_nm: None,
            height_max_nm: None,
        };
        doc.execute(1, Action::Insert { primitive: Primitive::Outline { graphic: body } }).unwrap();
        let item = doc.session.snapshot();
        assert!(item.footprint().is_err());
        let (paths, stroke) = doc.assembly_label_preview(&item).unwrap();
        assert_eq!(stroke, pcbcraft_engine::board::definition::AssemblyLabel::DEFAULT_SIZE.stroke_width_nm);
        let xs = || paths.iter().flatten().map(|point| point.x_nm);
        assert!(((xs().min().unwrap() + xs().max().unwrap()) / 2 - 4_000_000).abs() <= 1, "the label is centred on the body");
    }
    /// Selecting a drawing cannot turn the Text tool into a rectangle repetition tool.
    #[test]
    fn text_placement_and_closed_edge_picking_follow_geometry() {
        use pcbcraft_engine::library_graphics::{Fill, Geometry, Graphic};
        let mut editors = super::super::Editors::default();
        let id = editors.open(Item::new(Kind::Symbol).unwrap(), false).unwrap();
        let doc = editors.documents.get_mut(&id).unwrap();
        let origin = Point { x_nm: 0, y_nm: 0 };
        let g = Graphic {
            geometry: Geometry::Rectangle { min: origin, max: Point { x_nm: 2_540_000, y_nm: 2_540_000 } },
            stroke_nm: 100_000,
            fill: Fill::None,
        };
        doc.execute(0, Action::Insert { primitive: Primitive::Graphic { graphic: g.clone() } }).unwrap();
        doc.start_tool(Place::Text);
        assert!(matches!(
            doc.placement_primitive(&doc.session.snapshot(), Place::Text, origin, origin).unwrap(),
            Primitive::Graphic { graphic: Graphic { geometry: Geometry::Text { .. }, .. } }
        ));
        let area = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900., 600.));
        let point = doc.camera.screen(Point { x_nm: 0, y_nm: 1_270_000 }, area);
        assert!(hit(&Primitive::Graphic { graphic: g }, &doc.camera, area, point));
    }

    /// Shared Select behaviour in both library editors, shown in the Symbol editor: releasing
    /// over another pin after Escape cancelled a group move keeps the selection and revision,
    /// while a real click there selects it; unmodified Backspace deletes the selection in one
    /// undoable edit and Command+Backspace does not.
    #[test]
    fn symbol_release_after_cancelled_move_keeps_selection_and_backspace_deletes() {
        use egui_kittest::{Harness, kittest::Queryable};
        /// Press or release the primary button at `pos`. Each press first idles past the
        /// double-click interval in logical time, so consecutive clicks never pair up into a
        /// double-click (which would open the item properties dialog).
        fn press(h: &mut Harness<'_, crate::PcbApp>, pos: egui::Pos2, pressed: bool) {
            if pressed {
                h.run_steps(30);
            }
            h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
            h.run();
        }
        let mut app = crate::PcbApp::default();
        app.new_library_item(Kind::Symbol);
        let id = app.library_editors.active.unwrap();
        let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut crate::PcbApp| app.frame(ui), app);
        h.run();
        let area = h.get_by_label("Library canvas").rect();
        let (pin_in, pin_out) = {
            let doc = &h.state().library_editors.documents[&id];
            let item = doc.session.snapshot();
            let at = |object: u64| match item.objects.get(&object) {
                Some(Primitive::Pin { at, .. }) => doc.camera.screen(*at, area),
                other => panic!("expected pin {object}, found {other:?}"),
            };
            (at(1), at(3))
        };
        for pos in [pin_in, pin_out] {
            assert!(area.contains(pos));
        }
        h.hover_at(pin_in);
        h.run();
        press(&mut h, pin_in, true);
        press(&mut h, pin_in, false);
        assert_eq!(h.state().library_editors.documents[&id].selection.iter().copied().collect::<Vec<_>>(), vec![1]);
        let rev = h.state().library_editors.documents[&id].session.revision();

        // Drag pin 1 toward pin 2, cancel with Escape, release over pin 2.
        press(&mut h, pin_in, true);
        h.hover_at(pin_out);
        h.run();
        assert!(matches!(h.state().library_editors.documents[&id].tool, Tool::MoveGroup { .. }));
        h.key_press(egui::Key::Escape);
        h.run();
        press(&mut h, pin_out, false);
        let doc = &h.state().library_editors.documents[&id];
        assert!(matches!(doc.tool, Tool::Select));
        assert_eq!(doc.selection.iter().copied().collect::<Vec<_>>(), vec![1]);
        assert_eq!(doc.session.revision(), rev);

        // Positive control: a real click at the same point selects pin 2.
        press(&mut h, pin_out, true);
        press(&mut h, pin_out, false);
        assert_eq!(h.state().library_editors.documents[&id].selection.iter().copied().collect::<Vec<_>>(), vec![3]);
        assert!(matches!(h.state().dialog, Dialog::None));

        // Command+Backspace leaves the pin; plain Backspace deletes it as one undoable edit.
        h.key_press_modifiers(egui::Modifiers::COMMAND, egui::Key::Backspace);
        h.run();
        assert!(h.state().library_editors.documents[&id].session.snapshot().objects.contains_key(&3));
        h.key_press(egui::Key::Backspace);
        h.run();
        assert!(!h.state().library_editors.documents[&id].session.snapshot().objects.contains_key(&3));
        assert_eq!(h.state().library_editors.documents[&id].session.revision(), rev + 1);
        crate::tests::click(&mut h, "Undo Library Edit");
        assert!(h.state().library_editors.documents[&id].session.snapshot().objects.contains_key(&3));
    }

    /// Hidden courtyard outlines never intercept clicks; visible outlines expose vertex and
    /// midpoint handles for direct dragging and insertion.
    #[test]
    fn courtyard_vertex_pick_and_hidden_layer_picking() {
        let mut editors = super::super::Editors::default();
        let id = editors.open(Item::new(Kind::Footprint).unwrap(), false).unwrap();
        let doc = editors.documents.get_mut(&id).unwrap();
        // Zoom in so the 0.25 mm courtyard clearance sits well outside the pad pick padding.
        doc.camera.set_zoom(20.0);
        doc.execute(
            0,
            Action::GenerateCourtyard {
                clearance_nm: pcbcraft_engine::authoring::courtyard::DEFAULT_CLEARANCE_NM,
                source: pcbcraft_engine::authoring::courtyard::CourtyardSource::PadsAndBody,
                stroke_nm: pcbcraft_engine::authoring::courtyard::DEFAULT_STROKE_NM,
                replace_existing: true,
                discard_height_bands: false,
            },
        )
        .unwrap();
        let item = doc.session.snapshot();
        let (cy_id, pts, _) = doc.selected_courtyard(&item).unwrap();
        let area = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900., 600.));
        let v0_screen = doc.camera.screen(pts[0], area);
        let mid0 = pcbcraft_engine::authoring::courtyard::edge_midpoint(pts, 0).unwrap();
        let mid0_screen = doc.camera.screen(mid0, area);

        assert_eq!(pick_visible(&item, &doc.camera, area, v0_screen, false), None);
        assert_eq!(pick_visible(&item, &doc.camera, area, v0_screen, true), Some(cy_id));
        assert_eq!(courtyard::pick_vertex(pts, &doc.camera, area, v0_screen), Some(0));
        assert_eq!(courtyard::pick_edge_midpoint(pts, &doc.camera, area, mid0_screen), Some(0));
    }

    /// Dragging a courtyard vertex snaps to the active footprint grid, commits a single
    /// undoable edit, and rejects moves that would make the outline self-intersect.
    #[test]
    fn courtyard_vertex_drag_snaps_to_grid_and_commits_one_edit() {
        let mut editors = super::super::Editors::default();
        let id = editors.open(Item::new(Kind::Footprint).unwrap(), false).unwrap();
        let doc = editors.documents.get_mut(&id).unwrap();
        doc.camera.set_snap_nm(250_000);
        doc.execute(
            0,
            Action::GenerateCourtyard {
                clearance_nm: pcbcraft_engine::authoring::courtyard::DEFAULT_CLEARANCE_NM,
                source: pcbcraft_engine::authoring::courtyard::CourtyardSource::PadsAndBody,
                stroke_nm: pcbcraft_engine::authoring::courtyard::DEFAULT_STROKE_NM,
                replace_existing: true,
                discard_height_bands: false,
            },
        )
        .unwrap();
        let area = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900., 600.));
        let item = doc.session.snapshot();
        let (cy_id, pts, _) = doc.selected_courtyard(&item).unwrap();
        let original = item.objects[&cy_id].clone();
        let target_screen = doc.camera.screen(Point { x_nm: -1_480_000, y_nm: -980_000 }, area);
        let snapped = doc.camera.snap(target_screen, area);
        assert_eq!(snapped.x_nm % 250_000, 0);
        assert_eq!(snapped.y_nm % 250_000, 0);

        // Moving vertex 0 across the opposite edge creates a self-intersection and is refused.
        let crossed = Point { x_nm: (pts[2].x_nm + pts[3].x_nm) / 2, y_nm: pts[2].y_nm + 1_000_000 };
        assert!(pcbcraft_engine::authoring::courtyard::with_moved_vertex(&original, 0, crossed).is_err());

        let moved = pcbcraft_engine::authoring::courtyard::with_moved_vertex(&original, 0, snapped).unwrap();
        let rev = doc.session.revision();
        doc.execute(rev, Action::Replace { object: cy_id, primitive: moved }).unwrap();
        let updated = doc.session.snapshot();
        let (next_pts, _) = pcbcraft_engine::authoring::courtyard::courtyard_polygon(&updated.objects[&cy_id]).unwrap();
        assert_eq!(next_pts[0], snapped);
    }

    /// Plain Backspace and Delete only remove the selected primitive in Select mode; active
    /// drawing tools (including Courtyard) keep the selection intact.
    #[test]
    fn backspace_and_delete_only_remove_selection_in_select_tool() {
        use egui_kittest::{Harness, kittest::Queryable};
        let mut app = crate::PcbApp::default();
        app.new_library_item(Kind::Footprint);
        let id = app.library_editors.active.unwrap();
        let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut crate::PcbApp| app.frame(ui), app);
        h.run();
        let object = *h.state().library_editors.documents[&id].session.snapshot().objects.keys().next().unwrap();
        h.state_mut().library_editors.documents.get_mut(&id).unwrap().select(Some(object)).unwrap();
        h.run();
        let area = h.get_by_label("Library canvas").rect();
        h.hover_at(area.center());
        h.run();
        let rev = h.state().library_editors.documents[&id].session.revision();

        // Courtyard drawing tool keeps the selected primitive on Backspace and Delete.
        h.key_press(egui::Key::C);
        h.run();
        assert!(matches!(h.state().library_editors.documents[&id].tool, Tool::Draw { kind: Place::Courtyard, .. }));
        assert!(h.state().library_editors.documents[&id].selection.contains(&object));
        h.key_press(egui::Key::Backspace);
        h.run();
        assert!(h.state().library_editors.documents[&id].session.snapshot().objects.contains_key(&object));
        assert_eq!(h.state().library_editors.documents[&id].session.revision(), rev);
        h.key_press(egui::Key::Delete);
        h.run();
        assert!(h.state().library_editors.documents[&id].session.snapshot().objects.contains_key(&object));
        assert_eq!(h.state().library_editors.documents[&id].session.revision(), rev);

        // Other drawing tools (e.g. Line) also keep the selected primitive on Backspace and Delete.
        h.key_press(egui::Key::L);
        h.run();
        assert!(matches!(h.state().library_editors.documents[&id].tool, Tool::Draw { kind: Place::Line, .. }));
        assert!(h.state().library_editors.documents[&id].selection.contains(&object));
        h.key_press(egui::Key::Backspace);
        h.run();
        assert!(h.state().library_editors.documents[&id].session.snapshot().objects.contains_key(&object));
        assert_eq!(h.state().library_editors.documents[&id].session.revision(), rev);
        h.key_press(egui::Key::Delete);
        h.run();
        assert!(h.state().library_editors.documents[&id].session.snapshot().objects.contains_key(&object));
        assert_eq!(h.state().library_editors.documents[&id].session.revision(), rev);

        // Returning to Select mode restores Delete and plain Backspace deletion.
        h.key_press(egui::Key::Escape);
        h.run();
        assert!(matches!(h.state().library_editors.documents[&id].tool, Tool::Select));
        h.key_press(egui::Key::Delete);
        h.run();
        assert!(!h.state().library_editors.documents[&id].session.snapshot().objects.contains_key(&object));
        assert_eq!(h.state().library_editors.documents[&id].session.revision(), rev + 1);

        crate::tests::click(&mut h, "Undo Library Edit");
        h.state_mut().library_editors.documents.get_mut(&id).unwrap().select(Some(object)).unwrap();
        h.run();
        h.hover_at(area.center());
        h.run();
        h.key_press(egui::Key::Backspace);
        h.run();
        assert!(!h.state().library_editors.documents[&id].session.snapshot().objects.contains_key(&object));
    }

    /// Closing a self-intersecting courtyard draft by clicking the first vertex reports the
    /// validation error while keeping the drawing tool and editable points; a valid mouse close
    /// still commits in one edit and exits to Select, and a stale captured revision discards the
    /// draft so a fresh draft is required.
    #[test]
    fn courtyard_mouse_close_keeps_draft_on_geometry_error_and_discards_stale_revision() {
        use egui_kittest::{Harness, kittest::Queryable};
        fn click(h: &mut Harness<'_, crate::PcbApp>, pos: egui::Pos2) {
            h.hover_at(pos);
            h.run();
            h.run_steps(30);
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
                h.run();
            }
        }

        let mut app = crate::PcbApp::default();
        app.new_library_item(Kind::Footprint);
        let id = app.library_editors.active.unwrap();
        let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut crate::PcbApp| app.frame(ui), app);
        h.run();
        if let Some(doc) = h.state_mut().library_editors.documents.get_mut(&id) {
            let zoom = doc.camera.zoom();
            doc.camera.set_zoom(zoom / 4.0);
        }
        h.run();
        let area = h.get_by_label("Library canvas").rect();
        let p0 = Point { x_nm: -1_000_000, y_nm: -1_000_000 };
        let p1 = Point { x_nm: 1_000_000, y_nm: 1_000_000 };
        let p2 = Point { x_nm: 1_000_000, y_nm: -1_000_000 };
        let p3 = Point { x_nm: -1_000_000, y_nm: 1_000_000 };
        let (s0, s1, s2, s3) = {
            let doc = &h.state().library_editors.documents[&id];
            (doc.camera.screen(p0, area), doc.camera.screen(p1, area), doc.camera.screen(p2, area), doc.camera.screen(p3, area))
        };
        for pos in [s0, s1, s2, s3] {
            assert!(area.contains(pos));
        }

        let rev0 = h.state().library_editors.documents[&id].session.revision();
        h.hover_at(area.center());
        h.run();
        h.key_press(egui::Key::C);
        h.run();
        click(&mut h, s0);
        click(&mut h, s1);
        click(&mut h, s2);
        click(&mut h, s3);
        assert!(matches!(
            &h.state().library_editors.documents[&id].tool,
            Tool::Courtyard { points, revision } if points.as_slice() == [p0, p1, p2, p3] && *revision == rev0
        ));

        // Clicking the first vertex on a self-intersecting draft reports an error but keeps the
        // drawing tool and editable points so the user does not lose the outline.
        click(&mut h, s0);
        {
            let doc = &h.state().library_editors.documents[&id];
            assert!(doc.error.is_some());
            assert!(matches!(
                &doc.tool,
                Tool::Courtyard { points, revision } if points.as_slice() == [p0, p1, p2, p3] && *revision == rev0
            ));
            assert_eq!(doc.session.revision(), rev0);
        }

        // Cancel the invalid draft and verify a valid mouse close still commits in one edit.
        h.key_press(egui::Key::Escape);
        h.run();
        h.key_press(egui::Key::C);
        h.run();
        click(&mut h, s0);
        click(&mut h, s2);
        click(&mut h, s1);
        click(&mut h, s0);
        let cy_id = {
            let doc = &h.state().library_editors.documents[&id];
            assert_eq!(doc.error, None);
            assert!(matches!(doc.tool, Tool::Select));
            assert!(doc.show_courtyard);
            assert_eq!(doc.session.revision(), rev0 + 1);
            let cy_id = doc.selected.unwrap();
            assert_eq!(pcbcraft_engine::authoring::courtyard::courtyard_polygon(&doc.session.snapshot().objects[&cy_id]).unwrap().0.len(), 3);
            cy_id
        };

        // A stale captured revision still discards the draft and returns to Select on close.
        let rev1 = h.state().library_editors.documents[&id].session.revision();
        h.hover_at(area.center());
        h.run();
        h.key_press(egui::Key::C);
        h.run();
        click(&mut h, s0);
        click(&mut h, s2);
        click(&mut h, s1);
        h.state_mut().library_editors.documents.get_mut(&id).unwrap().session.execute(rev1, Action::Delete { objects: vec![cy_id] }).unwrap();
        let rev_stale = h.state().library_editors.documents[&id].session.revision();
        click(&mut h, s0);
        {
            let doc = &h.state().library_editors.documents[&id];
            assert!(doc.error.is_some());
            assert!(matches!(doc.tool, Tool::Select));
            assert_eq!(doc.session.revision(), rev_stale);
        }
    }

    /// Escape and pointer release in the same frame cancel a courtyard vertex drag without
    /// committing Action::Replace, while a release without Escape still commits the move.
    #[test]
    fn courtyard_vertex_drag_same_frame_escape_and_release_does_not_commit() {
        use egui_kittest::{Harness, kittest::Queryable};
        let mut app = crate::PcbApp::default();
        app.new_library_item(Kind::Footprint);
        let id = app.library_editors.active.unwrap();
        {
            let doc = app.library_editors.documents.get_mut(&id).unwrap();
            doc.camera.set_zoom(20.0);
            doc.camera.set_snap_nm(250_000);
            doc.execute(
                0,
                Action::GenerateCourtyard {
                    clearance_nm: pcbcraft_engine::authoring::courtyard::DEFAULT_CLEARANCE_NM,
                    source: pcbcraft_engine::authoring::courtyard::CourtyardSource::PadsAndBody,
                    stroke_nm: pcbcraft_engine::authoring::courtyard::DEFAULT_STROKE_NM,
                    replace_existing: true,
                    discard_height_bands: false,
                },
            )
            .unwrap();
        }
        let mut h = Harness::builder().with_size(egui::vec2(1200.0, 800.0)).build_ui_state(|ui, app: &mut crate::PcbApp| app.frame(ui), app);
        h.run();
        let area = h.get_by_label("Library canvas").rect();
        let (cy_id, original_v0, v0_screen, target_screen, snapped_target) = {
            let doc = &h.state().library_editors.documents[&id];
            let item = doc.session.snapshot();
            let (cy_id, pts, _) = doc.selected_courtyard(&item).unwrap();
            let v0 = pts[0];
            let v0_screen = doc.camera.screen(v0, area);
            let target_screen = doc.camera.screen(Point { x_nm: v0.x_nm - 500_000, y_nm: v0.y_nm - 500_000 }, area);
            let snapped = doc.camera.snap(target_screen, area);
            assert!(area.contains(v0_screen) && area.contains(target_screen));
            assert_ne!(snapped, v0);
            assert!(pcbcraft_engine::authoring::courtyard::with_moved_vertex(&item.objects[&cy_id], 0, snapped).is_ok());
            (cy_id, v0, v0_screen, target_screen, snapped)
        };
        let rev = h.state().library_editors.documents[&id].session.revision();

        // Start dragging vertex 0 toward the target.
        h.hover_at(v0_screen);
        h.run();
        h.event(egui::Event::PointerButton { pos: v0_screen, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
        h.run();
        h.hover_at(target_screen);
        h.run();
        assert!(matches!(h.state().library_editors.documents[&id].tool, Tool::DragCourtyardVertex { vertex: 0, .. }));

        // Escape and pointer release in the same frame must cancel without committing.
        h.key_press(egui::Key::Escape);
        h.event(egui::Event::PointerButton {
            pos: target_screen,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.run();
        {
            let doc = &h.state().library_editors.documents[&id];
            assert!(matches!(doc.tool, Tool::Select));
            assert_eq!(doc.selection.iter().copied().collect::<Vec<_>>(), vec![cy_id]);
            assert_eq!(doc.session.revision(), rev);
            let item = doc.session.snapshot();
            let (pts, _) = pcbcraft_engine::authoring::courtyard::courtyard_polygon(&item.objects[&cy_id]).unwrap();
            assert_eq!(pts[0], original_v0);
        }

        // Positive control: dragging vertex 0 without Escape commits the move in one edit.
        h.run_steps(30);
        h.hover_at(v0_screen);
        h.run();
        h.event(egui::Event::PointerButton { pos: v0_screen, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
        h.run();
        h.hover_at(target_screen);
        h.run();
        assert!(matches!(h.state().library_editors.documents[&id].tool, Tool::DragCourtyardVertex { vertex: 0, .. }));
        h.event(egui::Event::PointerButton {
            pos: target_screen,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: egui::Modifiers::NONE,
        });
        h.run();
        let doc = &h.state().library_editors.documents[&id];
        assert!(matches!(doc.tool, Tool::Select));
        assert_eq!(doc.session.revision(), rev + 1);
        let item = doc.session.snapshot();
        let (pts, _) = pcbcraft_engine::authoring::courtyard::courtyard_polygon(&item.objects[&cy_id]).unwrap();
        assert_eq!(pts[0], snapped_target);
    }

    /// Windows AltGr characters (normalized to Ctrl+Alt from raw events lacking Ctrl/Alt) must
    /// never duplicate, select all, paste, move, rotate, or open properties in the library canvas,
    /// even with an explicit Ctrl+Alt binding. Normal Ctrl chords continue to work.
    #[test]
    fn windows_altgr_does_not_duplicate_select_all_paste_or_trigger_canvas_tools() {
        let altgr_raw = |key: egui::Key, shift: bool| egui::RawInput {
            focused: true,
            events: vec![
                egui::Event::Key {
                    key: egui::Key::AltRight,
                    physical_key: Some(egui::Key::AltRight),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
                egui::Event::Key {
                    key,
                    physical_key: Some(key),
                    pressed: true,
                    repeat: false,
                    modifiers: if shift { egui::Modifiers::SHIFT } else { egui::Modifiers::NONE },
                },
                egui::Event::Key {
                    key: egui::Key::AltRight,
                    physical_key: Some(egui::Key::AltRight),
                    pressed: false,
                    repeat: false,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
            ..egui::RawInput::default()
        };

        for kind in [Kind::Symbol, Kind::Footprint] {
            let mut app = crate::PcbApp::default();
            app.new_library_item(kind);
            let id = app.library_editors.active.unwrap();
            let doc = app.library_editors.documents.get_mut(&id).unwrap();
            let item = doc.session.snapshot();
            assert!(item.objects.len() >= 2, "{kind:?}: fixture must have multiple objects to detect select-all");
            let first = *item.objects.keys().next().unwrap();
            doc.selection = [first].into_iter().collect();
            doc.selected = Some(first);
            let ctx = egui::Context::default();
            doc.copy(&ctx);
            let rev0 = doc.session.revision();
            let km = crate::keymap::Keymap::default();

            let key_ctx = || CanvasKeyContext { show_courtyard: true, tool_before_escape: None, selecting_at_start: true };
            for (key, shift) in [
                (egui::Key::D, false),
                (egui::Key::A, false),
                (egui::Key::A, true),
                (egui::Key::V, false),
                (egui::Key::M, false),
                (egui::Key::E, false),
                (egui::Key::R, false),
                (egui::Key::R, true),
                (egui::Key::L, false),
                (egui::Key::P, false),
                (egui::Key::T, false),
            ] {
                let mut output = ctx.run_ui(altgr_raw(key, shift), |ui| {
                    doc.dispatch_canvas_keys(ui, &item, &km, key_ctx(), true);
                });
                output.textures_delta.clear();
                assert!(matches!(doc.tool, Tool::Select), "{kind:?}: AltGr+{key:?} (shift={shift}) must not start a tool or duplicate/paste");
                assert_eq!(doc.selection.len(), 1, "{kind:?}: AltGr+{key:?} (shift={shift}) must not select all");
                assert!(!doc.details_requested, "{kind:?}: AltGr+{key:?} (shift={shift}) must not open properties");
                assert_eq!(doc.session.revision(), rev0, "{kind:?}: AltGr+{key:?} (shift={shift}) must not rotate or edit");
            }

            // An explicit Ctrl+Alt+D binding must not fire on Windows AltGr+D.
            let mut explicit = crate::keymap::Keymap::default();
            explicit.bind(crate::keymap::EDIT_DUPLICATE, "Ctrl+Alt+D", false).unwrap();
            let mut output = ctx.run_ui(altgr_raw(egui::Key::D, false), |ui| {
                doc.dispatch_canvas_keys(ui, &item, &explicit, key_ctx(), true);
            });
            output.textures_delta.clear();
            assert!(matches!(doc.tool, Tool::Select), "{kind:?}: AltGr+D must not duplicate");

            // Normal Ctrl+D (without AltGr) still duplicates under the default keymap.
            doc.tool = Tool::Select;
            let ctrl_d = egui::RawInput {
                focused: true,
                events: vec![egui::Event::Key {
                    key: egui::Key::D,
                    physical_key: Some(egui::Key::D),
                    pressed: true,
                    repeat: false,
                    modifiers: egui::Modifiers::COMMAND,
                }],
                ..egui::RawInput::default()
            };
            let mut output = ctx.run_ui(ctrl_d, |ui| {
                doc.dispatch_canvas_keys(ui, &item, &km, key_ctx(), true);
            });
            output.textures_delta.clear();
            assert!(matches!(doc.tool, Tool::Paste { .. }), "{kind:?}: normal Ctrl+D must still duplicate");
        }
    }

    #[test]
    fn polyline_click_frame_hatches_only_unaccepted_legs() {
        use egui_kittest::kittest::Queryable;
        for (closing, stale, enter) in [(false, false, false), (true, false, false), (true, true, false), (false, false, true)] {
            let mut app = crate::PcbApp::default();
            app.new_library_item(Kind::Symbol);
            app.preferences.hatch_unconfirmed_previews = true;
            let id = app.library_editors.active.unwrap();
            let mut h =
                egui_kittest::Harness::builder().with_size(egui::vec2(1200., 800.)).build_ui_state(|ui, app: &mut crate::PcbApp| app.frame(ui), app);
            h.run();
            let area = h.get_by_label("Library canvas").rect();
            let doc = h.state_mut().library_editors.documents.get_mut(&id).unwrap();
            let revision = doc.session.revision();
            let p = |x: i64, y: i64| Point { x_nm: x * 1_270_000, y_nm: y * 1_270_000 };
            let (a, b, c) = (p(-2, -2), p(2, -2), p(2, 2));
            let points = if closing { vec![a, b, c] } else { vec![a, b] };
            let to = doc.camera.screen(if closing { a } else { c }, area);
            let from = doc.camera.screen(*points.last().unwrap(), area);
            let region = Rect::from_center_size(from.lerp(to, 0.5), vec2(30., 30.));
            doc.tool = Tool::Polyline { kind: Place::Polyline, points, revision: revision + u64::from(stale) };
            let hatched = |h: &egui_kittest::Harness<'_, crate::PcbApp>| {
                painted(h).iter().any(|s| matches!(s, egui::Shape::LineSegment { points, stroke } if stroke.width == pcbcraft_chrome::preview_style::HATCH_STROKE_WIDTH && region.contains(points[0]) && region.contains(points[1])))
            };
            h.hover_at(to);
            h.run();
            assert!(hatched(&h));
            if enter {
                h.key_press(egui::Key::Enter);
                h.step();
            } else {
                for pressed in [true, false] {
                    h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
                    h.step();
                }
            }
            let doc = &h.state().library_editors.documents[&id];
            assert_eq!(doc.session.revision(), revision + u64::from((closing || enter) && !stale));
            if !closing && !enter {
                assert!(matches!(&doc.tool, Tool::Polyline { points, .. } if points == &[a,b,c]));
            }
            assert_eq!(hatched(&h), stale, "closing={closing}, stale={stale}");
        }
    }

    #[test]
    fn rectangle_insert_and_paste_stop_hatching_on_release() {
        use egui_kittest::kittest::Queryable;
        for paste in [false, true] {
            let mut app = crate::PcbApp::default();
            app.new_library_item(Kind::Symbol);
            app.preferences.hatch_unconfirmed_previews = true;
            let id = app.library_editors.active.unwrap();
            let mut h =
                egui_kittest::Harness::builder().with_size(egui::vec2(1200., 800.)).build_ui_state(|ui, app: &mut crate::PcbApp| app.frame(ui), app);
            h.run();
            let area = h.get_by_label("Library canvas").rect();
            let doc = h.state_mut().library_editors.documents.get_mut(&id).unwrap();
            let revision = doc.session.revision();
            let a = Point { x_nm: -2_540_000, y_nm: -2_540_000 };
            let b = Point { x_nm: 2_540_000, y_nm: 2_540_000 };
            let to = doc.camera.screen(b, area);
            let region = Rect::from_two_pos(doc.camera.screen(a, area), to).expand(10.);
            doc.tool = if paste {
                let rect = doc.placement_primitive(&doc.session.snapshot(), Place::Rectangle, a, b).unwrap();
                Tool::Paste { primitives: vec![rect], anchor: b, revision }
            } else {
                Tool::Draw { kind: Place::Rectangle, start: Some(a), revision }
            };
            let hatched = |h: &egui_kittest::Harness<'_, crate::PcbApp>| {
                painted(h).iter().any(|s| matches!(s, egui::Shape::LineSegment { points, stroke } if stroke.width == pcbcraft_chrome::preview_style::HATCH_STROKE_WIDTH && region.contains(points[0]) && region.contains(points[1])))
            };
            h.hover_at(to);
            h.run();
            assert!(hatched(&h));
            for pressed in [true, false] {
                h.event(egui::Event::PointerButton { pos: to, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
                h.step();
            }
            assert_eq!(h.state().library_editors.documents[&id].session.revision(), revision + 1);
            assert!(!hatched(&h), "paste={paste}");
        }
    }

    #[test]
    fn filled_artwork_hatched_preview_preserves_physical_stroke() {
        use pcbcraft_chrome::preview_style::{self, PreviewState};
        use pcbcraft_engine::{
            board::definition::{Artwork, GraphicPurpose},
            library_graphics::{Fill, Geometry, Graphic, LetteringFills},
        };
        let mut camera = crate::canvas_camera::Camera::default();
        camera.set_zoom(20.0);
        let area = Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(800.0, 600.0));
        let scale = camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32;
        let p = |x_nm, y_nm| Point { x_nm, y_nm };
        let poly = Geometry::Polyline {
            points: vec![p(-2_000_000, -1_000_000), p(2_000_000, -1_000_000), p(2_000_000, 1_000_000), p(-2_000_000, 1_000_000)],
            closed: true,
        };
        let thick_stroke_nm = (10.0 / scale).round() as i64;
        let expected_width = thick_stroke_nm as f32 * scale;
        assert!(expected_width > preview_style::HATCH_OUTLINE_WIDTH * 4.0);
        let thick_artwork = Primitive::Artwork {
            artwork: Artwork::new(GraphicPurpose::Silkscreen, Graphic { geometry: poly.clone(), stroke_nm: thick_stroke_nm, fill: Fill::Solid }),
        };
        let fills = LetteringFills::new(std::iter::empty());
        let ctx = egui::Context::default();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            paint(&ui.painter().with_clip_rect(area), &thick_artwork, &camera, area, false, &fills, true, PreviewState::CommitHatched);
        });
        output.textures_delta.clear();
        let outline = output
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Path(path) if path.closed => Some(path),
                _ => None,
            })
            .expect("combined perimeter");
        let bounds = Rect::from_points(&outline.points);
        assert!((bounds.width() - (4_000_000.0 * scale + expected_width)).abs() < 0.1);
        assert!((bounds.height() - (2_000_000.0 * scale + expected_width)).abs() < 0.1);
        assert!(outline.points.len() > 4, "physical round joins");
        assert_eq!(outline.stroke.width, preview_style::HATCH_OUTLINE_WIDTH);
        let hatches = output
            .shapes
            .iter()
            .filter(
                |s| matches!(&s.shape, egui::Shape::LineSegment { stroke, .. } if (stroke.width - preview_style::HATCH_STROKE_WIDTH).abs() < 0.05),
            )
            .count();
        assert!(!output.shapes.iter().any(|s| match &s.shape {
            egui::Shape::Circle(_) => true,
            egui::Shape::LineSegment { stroke, .. } => stroke.width > preview_style::HATCH_STROKE_WIDTH,
            _ => false,
        }));
        assert!((1..=preview_style::MAX_HATCH_STROKES_PER_PRIMITIVE).contains(&hatches));

        // Zero-stroke filled artwork still gets the crisp preview outline instead of disappearing.
        let zero_stroke =
            Primitive::Artwork { artwork: Artwork::new(GraphicPurpose::Silkscreen, Graphic { geometry: poly, stroke_nm: 0, fill: Fill::Solid }) };
        let mut output = ctx.run_ui(Default::default(), |ui| {
            paint(&ui.painter().with_clip_rect(area), &zero_stroke, &camera, area, false, &fills, true, PreviewState::CommitHatched);
        });
        output.textures_delta.clear();
        let outline_width = preview_style::HATCH_OUTLINE_WIDTH;
        let outline_paths = output
            .shapes
            .iter()
            .filter(|s| matches!(&s.shape, egui::Shape::Path(path) if path.closed && (path.stroke.width - outline_width).abs() < 0.05))
            .count();
        assert_eq!(outline_paths, 1, "zero-stroke filled artwork keeps its crisp preview outline");
    }
}
