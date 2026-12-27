use super::{PadLocations, PcbApp, ViewId};
use crate::preferences::Navigation;
use egui::{Color32, Painter, Pos2, Rect, RichText, Sense, Shape, Stroke, Ui, pos2, vec2};
use pcbcraft_chrome::{Tokens, automation, board, canvas_navigation, controls};
use pcbcraft_engine::{
    board::fabrication::review::{
        Finding, Layer, LayerRole, Mark,
        connectivity::{NetRef, PadRef, Report, Verdict},
    },
    schematic::Point,
};

impl PcbApp {
    /// Render only inside this pane. The review never reads the editable board for geometry.
    /// The navigation bar keeps clear of `covered`, what the window floats over the pane.
    pub(crate) fn manufacturing_pane(&mut self, ui: &mut Ui, id: ViewId, covered: &[Rect]) {
        let navigation = self.preferences.navigation;
        let pane_focused = self.views.active.id() == id;
        let (name, blocked) = (self.canvas_name(id, "Fabrication canvas"), self.navigation_blocked());
        let revision = self.session.revision();
        let Some(view) = self.views.view_mut(id) else { return };
        let (Some(state), nav_toggle) = (view.manufacturing.as_mut(), &mut view.nav_toggle) else { return };
        let tokens = Tokens::get();
        let scheme = review_scheme();
        let reading = self.manufacturing_files.reading(id, &state.binding);
        let checking = self.manufacturing_checks.checking(id, &state.binding);
        let Some(opened) = state.opened.as_ref() else {
            nav_toggle.reset_last_pos();
            ui.painter().rect_filled(ui.max_rect(), 0, scheme.background);
            let label = if reading { "Opening fabrication ZIP…" } else { state.failure.as_deref().unwrap_or("Open a PCBcraft fabrication ZIP") };
            ui.centered_and_justified(|ui| {
                ui.add(egui::Label::new(RichText::new(label).color(scheme.text)).wrap());
            });
            return;
        };
        let area = ui.available_rect_before_wrap();
        let compact = area.width() < 510.0;
        let (details, canvas) = if compact {
            let split = (area.height() * 0.34).min(180.0);
            let boundary = area.top() + split;
            (Rect::from_min_max(area.min, pos2(area.right(), boundary)), Rect::from_min_max(pos2(area.left(), boundary), area.max))
        } else {
            let boundary = area.left() + (area.width() * 0.30).clamp(200.0, 320.0);
            (Rect::from_min_max(area.min, pos2(boundary, area.bottom())), Rect::from_min_max(pos2(boundary, area.top()), area.max))
        };
        let focused = ui
            .scope_builder(egui::UiBuilder::new().id_salt("manufacturing_details").max_rect(details), |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(details));
                ui.painter().rect_filled(details, 0, tokens.panel);
                // The point to centre on, and the copper layer to show for a pad; the profile
                // otherwise.
                let mut focus: Option<(Point, Option<usize>)> = None;
                egui::Frame::new().inner_margin(tokens.space_8).show(ui, |ui| {
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                        ui.add(egui::Label::new(RichText::new(&opened.name).strong()).truncate()).on_hover_text(&opened.name);
                        ui.label(format!("PCBcraft {} · SHA-256 verified", opened.package.generator_version));
                        if opened.package.selected_outputs {
                            ui.label("Selected outputs");
                        }
                        ui.label("Source revision unavailable");
                        if reading {
                            ui.label("Opening fabrication ZIP…");
                        }
                        if let Some(error) = &state.failure {
                            ui.add(egui::Label::new(RichText::new(error).color(tokens.error)).wrap());
                        }
                        ui.separator();
                        ui.label(RichText::new("Preflight").strong());
                        if opened.package.findings.is_empty() {
                            ui.label(if opened.package.selected_outputs {
                                "Included files passed preflight."
                            } else {
                                "Required files present. No open outline ends detected."
                            });
                        }
                        for finding in &opened.package.findings {
                            if let Finding::OpenOutline { endpoints, first } = finding {
                                if controls::button(ui, format!("Open outline ({endpoints} ends)")).clicked() {
                                    focus = Some((*first, None));
                                }
                            } else {
                                ui.label(finding_label(finding));
                            }
                        }

                        if checking || state.connectivity.is_some() {
                            ui.separator();
                            ui.label(RichText::new("Connectivity").strong());
                        }
                        if checking {
                            ui.label("Checking connectivity…");
                        }
                        if let Some(checked) = &state.connectivity
                            && let Some(pad) = connectivity(ui, id, &checked.report, &opened.pads, checked.revision != revision, tokens.error)
                        {
                            focus = Some(pad);
                        }

                        ui.separator();
                        ui.label(RichText::new("Layers").strong());
                        for (index, (layer, visible)) in opened.package.layers.iter().zip(&mut state.visible).enumerate() {
                            ui.push_id(index, |ui| {
                                ui.horizontal(|ui| {
                                    board::layer_swatch(ui, layer_color(layer, &scheme));
                                    let label = if layer.role == LayerRole::InnerCopper { layer.name.as_str() } else { layer.role.label() };
                                    controls::checkbox(ui, visible, label).on_hover_text(&layer.name);
                                });
                                if layer.role.is_drill() {
                                    if layer.tools.is_empty() {
                                        ui.label("No drill hits");
                                    }
                                    for tool in &layer.tools {
                                        let finished = tool.finished_hole.map(|hole| format!(" {}", hole.describe())).unwrap_or_default();
                                        let size = tool.diameter_nm as f64 / 1_000_000.0;
                                        ui.label(format!("T{} · {size:.3} mm{finished} · {} hits", tool.number, tool.hits));
                                    }
                                }
                            });
                        }
                    });
                });
                focus
            })
            .inner;
        if let Some((point, shown)) = focused {
            for (index, (layer, visible)) in opened.package.layers.iter().zip(&mut state.visible).enumerate() {
                if shown.map_or(layer.role == LayerRole::Profile, |shown| shown == index) {
                    *visible = true;
                }
            }
            state.camera.center_on(view_point(point));
            state.highlighted = Some(point);
        }
        // The artwork has no selection to frame, so the bar steps the zoom and fits; Fit frames
        // above it.
        let bar = canvas_navigation::layout(pcbcraft_chrome::workspace::catalog::uncovered(canvas, covered), false);
        ui.scope_builder(egui::UiBuilder::new().id_salt("manufacturing_canvas").max_rect(canvas), |ui| {
            ui.set_clip_rect(ui.clip_rect().intersect(canvas));
            state.camera.set_uncovered(canvas, pcbcraft_chrome::workspace::catalog::uncovered(canvas, &[bar.rect]));
            let (_, response) = ui.allocate_exact_size(canvas.size(), Sense::click_and_drag());
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::GenericContainer, ui.is_enabled(), "Fabrication canvas"));
            paint(ui, response, state, navigation, nav_toggle, pane_focused && !blocked);
            if let Some(command) = crate::editor_workspace::pane_navigation(ui, blocked, id, &bar, &name, false, false) {
                state.camera.navigate_bar(command);
                ui.ctx().request_repaint();
            }
        });
        self.note_navigation_bar(bar.rect);
    }
}

/// List the connectivity report: a status line, then one row per open, short and missing pad.
/// A row whose pad the copper plots name centres the canvas on that pad's first mark; the
/// return value is that point and the index of its copper layer. Handles are
/// `manufacturing:VIEW_ID:connectivity` for the status and `…:open:N`, `…:short:N` and
/// `…:missing:N` for the rows, in report order.
fn connectivity(ui: &mut Ui, id: ViewId, report: &Report, pads: &PadLocations, outdated: bool, error: Color32) -> Option<(Point, Option<usize>)> {
    let scope = format!("manufacturing:{}:connectivity", id.0);
    let status = match report.verdict {
        Verdict::Match => RichText::new(format!("Match · {} nets, {} pads", report.checked.nets, report.checked.pads)),
        Verdict::Mismatch => {
            RichText::new(format!("Mismatch · {} open, {} short, {} missing", report.opens.len(), report.shorts.len(), report.missing_pads.len()))
                .color(error)
        }
        Verdict::Incomplete => RichText::new("Incomplete").color(error),
    };
    let response = ui.add(egui::Label::new(status).wrap());
    automation::publish(ui, &response, scope.clone());
    if outdated {
        ui.label("The design changed after this check.");
    }
    for gap in &report.incomplete {
        ui.add(egui::Label::new(gap.message.as_str()).wrap());
    }
    let mut focus = None;
    let mut row = |ui: &mut Ui, label: String, handle: String, pad: Option<&PadRef>| {
        let target = pad.and_then(|pad| pads.get(pad).copied());
        if controls::named_button(ui, target.is_some(), label, handle).clicked() {
            focus = target.map(|(point, layer)| (point, Some(layer)));
        }
    };
    for (index, open) in report.opens.iter().enumerate() {
        let pieces = open.fragments.iter().map(|pads| pad_list(pads)).collect::<Vec<_>>().join(" / ");
        let first = open.fragments.first().and_then(|pads| pads.first());
        row(ui, format!("Open · {} · {pieces}", net_name(&open.net)), format!("{scope}:open:{index}"), first);
    }
    for (index, short) in report.shorts.iter().enumerate() {
        let nets = short.nets.iter().map(|net| format!("{} ({})", net_name(&net.net), pad_list(&net.pads))).collect::<Vec<_>>().join(" + ");
        let first = short.nets.first().and_then(|net| net.pads.first());
        row(ui, format!("Short · {nets}"), format!("{scope}:short:{index}"), first);
    }
    for (index, missing) in report.missing_pads.iter().enumerate() {
        row(ui, format!("Missing · {} · {}", net_name(&missing.net), pad_name(&missing.pad)), format!("{scope}:missing:{index}"), Some(&missing.pad));
    }
    focus
}

/// A net's name, or a placeholder for an unconnected terminal.
fn net_name(net: &NetRef) -> &str {
    net.net.as_deref().unwrap_or("unconnected")
}

/// A pad as `R1.2`.
fn pad_name(pad: &PadRef) -> String {
    format!("{}.{}", pad.reference, pad.pad)
}

/// Pads joined with commas.
fn pad_list(pads: &[PadRef]) -> String {
    pads.iter().map(pad_name).collect::<Vec<_>>().join(", ")
}

/// Use the same pan, zoom and Fit semantics as the definition editors, with Y-up output.
fn paint(
    ui: &Ui,
    response: egui::Response,
    state: &mut super::State,
    navigation: Navigation,
    nav_toggle: &mut crate::nav_mode::NavToggleState,
    nav_enabled: bool,
) {
    let Some(opened) = state.opened.as_ref() else { return };
    let camera = &mut state.camera;
    let visible = &state.visible;
    let rect = response.rect;
    let painter = ui.painter_at(rect);
    let scheme = review_scheme();
    painter.rect_filled(rect, 0, scheme.background);
    let bounds = opened.package.bounds.into_iter().flatten().map(view_point);
    camera.navigate_definition(&response, rect, bounds, ui.is_enabled(), navigation, nav_toggle, nav_enabled && ui.is_enabled());
    let screen = |at| camera.screen(view_point(at), rect);
    let points_per_nm = camera.unit_step() / pcbcraft_engine::schematic::GRID_NM as f32;
    for drill in [false, true] {
        for (layer, _) in opened.package.layers.iter().zip(visible).filter(|(layer, shown)| **shown && layer.role.is_drill() == drill) {
            let color = layer_color(layer, &scheme);
            for mark in &layer.marks {
                let [a, b] = mark.bounds();
                if Rect::from_two_pos(screen(a), screen(b)).intersects(rect) {
                    paint_mark(&painter, mark, screen, points_per_nm, color, drill.then_some(scheme.background));
                }
            }
        }
    }
    if let Some(point) = state.highlighted {
        painter.circle_stroke(screen(point), 6.0, Stroke::new(2.0, scheme.selection));
    }
}

/// Plot filled, physical aperture geometry. Drill hits reveal the hole and outline its diameter.
fn paint_mark(p: &Painter, mark: &Mark, screen: impl Fn(Point) -> Pos2, scale: f32, color: Color32, drill: Option<Color32>) {
    match mark {
        Mark::Stroke { ends, diameter_nm } => {
            let [a, b] = ends.map(screen);
            let diameter = *diameter_nm as f32 * scale;
            let radius = diameter / 2.0;
            if a == b {
                if let Some(fill) = drill {
                    let border = radius.min(1.0);
                    p.circle(a, radius - border / 2.0, fill, Stroke::new(border, color));
                } else {
                    p.circle_filled(a, radius, color);
                }
            } else {
                p.line_segment([a, b], Stroke::new(diameter, color));
                p.circle_filled(a, radius, color);
                p.circle_filled(b, radius, color);
            }
        }
        Mark::Strip { ends, width_nm } => {
            let [a, b] = ends.map(screen);
            let edge = (b - a).rot90().normalized() * (*width_nm as f32 * scale / 2.0);
            p.add(Shape::convex_polygon(vec![a + edge, a - edge, b - edge, b + edge], color, Stroke::NONE));
        }
        Mark::Rectangle { center, size_nm: [w, h] } => {
            p.rect_filled(Rect::from_center_size(screen(*center), vec2(*w as f32, *h as f32) * scale), 0, color);
        }
        Mark::Polygon(vertices) => {
            // An unfeathered mesh, as the board canvas draws pours: regions arrive split into
            // adjacent convex pieces, and feathered edges would show seams between them and
            // spikes at the sharp corners of thin pieces.
            let mut mesh = egui::Mesh::default();
            for &vertex in vertices.iter() {
                mesh.colored_vertex(screen(vertex), color);
            }
            for index in 2..mesh.vertices.len() as u32 {
                mesh.add_triangle(0, index - 1, index);
            }
            p.add(Shape::mesh(mesh));
        }
    }
}

/// The fabrication review's colours: the PCB canvas scheme in use, so the review follows the
/// interface theme or the chosen scheme like the board canvas does.
fn review_scheme() -> std::rc::Rc<pcbcraft_chrome::canvas_scheme::CanvasScheme> {
    pcbcraft_chrome::canvas_scheme::active()
}

fn view_point(point: Point) -> Point {
    Point { y_nm: -point.y_nm, ..point }
}

/// Review layer colours from [`review_scheme`]: each layer takes the scheme's colour for that
/// layer, assembly drawings its fabrication colours, plated drills its through-hole pad colour
/// and non-plated drills its mechanical colour.
fn layer_color(layer: &Layer, scheme: &pcbcraft_chrome::canvas_scheme::CanvasScheme) -> Color32 {
    match layer.role {
        LayerRole::TopCopper => scheme.copper_front,
        // `L2` is the first inner layer; the number comes from the file, not the visible order.
        LayerRole::InnerCopper => scheme.inner(usize::from(layer.copper.unwrap_or(2).saturating_sub(2))),
        LayerRole::BottomCopper => scheme.copper_back,
        LayerRole::TopMask => scheme.mask.front,
        LayerRole::BottomMask => scheme.mask.back,
        LayerRole::TopPaste => scheme.paste.front,
        LayerRole::BottomPaste => scheme.paste.back,
        LayerRole::TopAdhesive => scheme.adhesive.front,
        LayerRole::BottomAdhesive => scheme.adhesive.back,
        LayerRole::TopSilkscreen => scheme.silkscreen.front,
        LayerRole::BottomSilkscreen => scheme.silkscreen.back,
        LayerRole::TopAssembly => scheme.fabrication.front,
        LayerRole::BottomAssembly => scheme.fabrication.back,
        LayerRole::Profile => scheme.outline,
        LayerRole::PlatedDrill => scheme.through_hole_pad,
        LayerRole::NonPlatedDrill => scheme.mechanical,
    }
}

/// Present one finding from the shared preflight report.
fn finding_label(finding: &Finding) -> std::borrow::Cow<'static, str> {
    let text = match finding {
        Finding::MissingTopCopper => "Top copper file is missing.",
        Finding::MissingBottomCopper => "Bottom copper file is missing.",
        Finding::MissingPlatedDrill => "Plated drill file is missing.",
        Finding::MissingOutline => "Board outline file is missing.",
        Finding::EmptyOutline => "Board outline file contains no edges.",
        Finding::OpenOutline { .. } => "Board outline has open ends.",
        Finding::UnverifiedNetlistHoles { plated, holes } => {
            let plating = if *plated { "plated" } else { "non-plated" };
            let noun = if *holes == 1 { "hole" } else { "holes" };
            return format!("Test netlist lists {holes} {plating} {noun}, but the package has no {plating} drill file to check them against.").into();
        }
    };
    text.into()
}
