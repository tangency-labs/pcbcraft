//! Definition previews share the physical board painter without creating a project placement.
use pcbcraft_chrome::{board, properties};
use pcbcraft_engine::board::{
    definition::{CopperBinding, FootprintDefinition, GraphicPurpose},
    user_artwork::{self, Path},
};
use pcbcraft_engine::schematic::Point;
use std::sync::Arc;

/// Preview navigation is local presentation state and never changes a pinned definition.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Camera {
    zoom: f32,
    pan: egui::Vec2,
}
impl Default for Camera {
    fn default() -> Self {
        Self { zoom: 1., pan: egui::Vec2::ZERO }
    }
}

impl Camera {
    /// Validate command-supplied navigation before publishing it to a pane. Values
    /// are relative to Fit and in logical canvas points, never authored coordinates.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn configured(&self, fit: bool, zoom: Option<f32>, pan: Option<egui::Vec2>) -> Result<Self, String> {
        if fit && (zoom.is_some() || pan.is_some()) {
            return Err("Fit cannot be combined with zoom or pan".into());
        }
        let mut next = if fit { Self::default() } else { self.clone() };
        if let Some(zoom) = zoom {
            if !zoom.is_finite() || !(0.25..=16.0).contains(&zoom) {
                return Err("Preview zoom must be between 25 and 1600 percent".into());
            }
            next.zoom = zoom;
        }
        if let Some(pan) = pan {
            if !pan.is_finite() || pan.abs().max_elem() > 100_000.0 {
                return Err("Preview pan is out of range".into());
            }
            next.pan = pan;
        }
        Ok(next)
    }

    /// Inspect disposable camera state without granting definition edit authority.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn inspect(&self) -> serde_json::Value {
        serde_json::json!({"zoom_percent":self.zoom*100.0,"pan":[self.pan.x,self.pan.y]})
    }

    /// Consume wheel zoom inside the canvas before its enclosing inspector scrolls.
    /// Panning remains view-only and uses the same drag gesture as the footprint picker.
    fn navigate(&mut self, ui: &mut egui::Ui, response: &egui::Response, rect: egui::Rect) {
        if response.hovered() {
            let delta = ui.input(|i| i.smooth_scroll_delta.y);
            if delta != 0. {
                let zoom = (self.zoom * (delta * 0.005).exp()).clamp(0.25, 16.);
                if let Some(pointer) = response.hover_pos() {
                    let offset = pointer - rect.center();
                    self.pan = offset - (offset - self.pan) * (zoom / self.zoom);
                }
                self.zoom = zoom;
                ui.input_mut(|i| {
                    i.smooth_scroll_delta = egui::Vec2::ZERO;
                });
            }
        }
        if response.dragged() {
            self.pan += ui.input(|i| i.pointer.delta());
        }
    }
}

/// A large read-only preview supports fit, pointer-centred zoom and dragging to pan.
pub(super) fn interactive_footprint(ui: &mut egui::Ui, definition: &FootprintDefinition, camera: &mut Camera) {
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("2D preview").strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if pcbcraft_chrome::controls::button(ui, "Fit").on_hover_text("Fit footprint preview").clicked() {
                *camera = Camera::default();
            }
            let zoom_in = pcbcraft_chrome::controls::button(ui, "+").on_hover_text("Zoom footprint preview in");
            zoom_in.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Zoom footprint preview in"));
            if zoom_in.clicked() {
                camera.zoom = (camera.zoom * 1.25).min(16.);
            }
            let zoom_out = pcbcraft_chrome::controls::button(ui, "−").on_hover_text("Zoom footprint preview out");
            zoom_out.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Zoom footprint preview out"));
            if zoom_out.clicked() {
                camera.zoom = (camera.zoom / 1.25).max(0.25);
            }
        });
    });
    let (rect, response) = properties::footprint_preview(ui, "Footprint preview");
    camera.navigate(ui, &response, rect);
    paint_footprint(&ui.painter_at(response.rect), rect, definition, camera.zoom, camera.pan);
}

/// Shared footprint preview projection, including the fitted finished-hole radii.
#[derive(Clone, Copy)]
struct FootprintProjection {
    origin: egui::Pos2,
    scale: f32,
}

impl FootprintProjection {
    /// Project a local footprint point for both paint and selection highlights.
    fn at(self, point: pcbcraft_engine::schematic::Point) -> egui::Pos2 {
        self.origin + egui::vec2(point.x_nm as f32, point.y_nm as f32) * self.scale
    }
}

/// Designator strokes cached with the definition they were laid out for.
type CachedReference = (Arc<FootprintDefinition>, Arc<[Vec<Point>]>);

/// The most designator layouts kept at once: enough for every preview pane on screen, while
/// browsing a large library retains no more than this many definitions.
const CACHED_REFERENCES: usize = 4;

/// The `REF` sample designator the Footprint Editor previews, in local footprint coordinates, or
/// no strokes when the definition has no reference font. Like the editor, the layout is computed
/// once and reused while zoom and pan only reproject it. The most recently laid-out definitions,
/// at most [`CACHED_REFERENCES`], are kept in `ctx`'s temporary data, and a cached layout is
/// reused only for an equal definition, so two conflicting copies of one revision never share
/// strokes. A new layout replaces any entry for the same item and revision and evicts the oldest.
fn reference_strokes(ctx: &egui::Context, definition: &FootprintDefinition) -> Arc<[Vec<Point>]> {
    if definition.reference.is_none() {
        return Arc::from(Vec::new());
    }
    let id = egui::Id::unique("library_preview_reference");
    let cached = ctx.data(|data| data.get_temp::<Vec<CachedReference>>(id)).unwrap_or_default();
    if let Some((_, strokes)) = cached.iter().find(|(cached, _)| **cached == *definition) {
        return strokes.clone();
    }
    let style = pcbcraft_engine::board::silkscreen::Settings::default();
    let strokes: Arc<[_]> = definition.reference_preview("REF", style, pcbcraft_engine::board::DEFAULT_REFERENCE_OFFSET).0.into();
    let same_item =
        |cached: &FootprintDefinition| cached.library == definition.library && cached.id == definition.id && cached.revision == definition.revision;
    ctx.data_mut(|data| {
        let cached = data.get_temp_mut_or_default::<Vec<CachedReference>>(id);
        cached.retain(|(cached, _)| !same_item(cached));
        cached.insert(0, (Arc::new(definition.clone()), strokes.clone()));
        cached.truncate(CACHED_REFERENCES);
    });
    strokes
}

/// The silkscreen a placement prints, in local footprint coordinates: the definition's own
/// `silkscreen` paths, then the `reference` designator strokes. Each path carries the default
/// board silkscreen stroke; the flag marks the designator strokes. Neither source stores an exact
/// circle or arc, so every path is drawn from its points (`curve: None`).
fn silkscreen_paths(definition: &FootprintDefinition, reference: &[Vec<Point>]) -> Vec<(Path, bool)> {
    let stroke_nm = pcbcraft_engine::board::silkscreen::Settings::default().stroke_width_nm;
    let path = |points, closed, reference| (Path { points, closed, stroke_nm, triangles: Vec::new(), curve: None }, reference);
    let silkscreen = definition.silkscreen.iter().map(|silk| path(silk.points.clone(), silk.closed, false));
    silkscreen.chain(reference.iter().map(|points| path(points.clone(), false, true))).collect()
}

/// Fit all physical features while retaining the existing margins on pads and artwork.
/// `paths` are stroked paths (user-layer artwork and silkscreen) that fit to their stroke edge.
fn footprint_projection(rect: egui::Rect, definition: &FootprintDefinition, paths: &[&Path], zoom: f32, pan: egui::Vec2) -> FootprintProjection {
    let mut extent = definition
        .pads
        .iter()
        .map(|p| (p.center, p.width_nm, p.height_nm))
        .chain(definition.graphics.iter().map(|g| (g.center, g.width_nm, g.height_nm)))
        .fold(1_000_000.0_f32, |extent, (p, w, h)| extent.max(p.x_nm.abs().max(p.y_nm.abs()) as f32 + w.max(h) as f32));
    for pad in &definition.pads {
        if let Some(land) = pad.mounting_land().and_then(|land| land.place(pad.center, &|point| point)) {
            for point in land.bounds_points() {
                extent = extent.max(point.x_nm.abs().max(point.y_nm.abs()) as f32);
            }
        }
    }
    for artwork in &definition.artwork {
        for p in artwork.graphic.paths().iter().flatten() {
            extent = extent.max(p.x_nm.abs().max(p.y_nm.abs()) as f32 + artwork.graphic.stroke_nm as f32);
        }
    }
    for path in paths {
        for point in &path.points {
            extent = extent.max(point.x_nm.abs().max(point.y_nm.abs()) as f32 + path.stroke_nm as f32 / 2.);
        }
    }
    for hole in &definition.non_plated_holes {
        extent = extent.max(hole.center.x_nm.abs().max(hole.center.y_nm.abs()) as f32 + hole.diameter_nm as f32 / 2.0);
    }
    for slot in definition.mechanical_slots.iter().filter_map(|slot| slot.resolve(slot.center, 0, false)) {
        for p in slot.cap_centres() {
            extent = extent.max(p.x_nm.abs().max(p.y_nm.abs()) as f32 + slot.width_nm() as f32 / 2.);
        }
    }
    FootprintProjection { origin: rect.center() + pan, scale: rect.width().min(rect.height()) / (2.0 * extent) * zoom }
}

/// Draw the pinned physical geometry and return the projection for any selection overlay.
fn paint_footprint(painter: &egui::Painter, rect: egui::Rect, definition: &FootprintDefinition, zoom: f32, pan: egui::Vec2) -> FootprintProjection {
    let mut artwork = std::borrow::Cow::Borrowed(definition.layer_artwork.as_slice());
    let mut fields = std::borrow::Cow::Borrowed(definition.fields.as_slice());
    if definition.source.kind == "kicad-board" && definition.library.starts_with("kicad-") {
        pcbcraft_engine::library::sources::inventory::upright_import_labels(artwork.to_mut(), fields.to_mut());
    }
    let paths: Vec<_> = user_artwork::paths(&artwork, &fields, None, |_| true).map(|(_, path)| path).collect();
    let silkscreen = silkscreen_paths(definition, &reference_strokes(painter.ctx(), definition));
    let fitted: Vec<_> = paths.iter().chain(silkscreen.iter().map(|(path, _)| path)).collect();
    let projection = footprint_projection(rect, definition, &fitted, zoom, pan);
    let scale = projection.scale;
    let at = |point| projection.at(point);
    let corners = |center, width: i64, height: i64, rotation: u16| {
        let (sin, cos) = f32::from(rotation).to_radians().sin_cos();
        [(-0.5, -0.5), (0.5, -0.5), (0.5, 0.5), (-0.5, 0.5)].map(|(x, y)| {
            let (x, y) = (x * width as f32 * scale, y * height as f32 * scale);
            at(center) + egui::vec2(x * cos - y * sin, x * sin + y * cos)
        })
    };
    let pads: Vec<_> = definition
        .pads
        .iter()
        .map(|pad| {
            let land = pad.mounting_land().and_then(|land| land.place(pad.center, &|point| point));
            board::PadDrawing {
                number: pad.number.clone(),
                center: at(pad.center),
                copper: land.as_ref().map(|land| land.corners.map(at)),
                color: Some(if pad.copper == CopperBinding::AllCopper {
                    pcbcraft_chrome::canvas_scheme::active().through_hole_pad
                } else {
                    board::copper_color(Some(true))
                }),
                contour: land.as_ref().map_or(board::PadContour::Rectangle, |land| {
                    crate::board_canvas::pad_ink(&land.shape, land.analytic_material(), land.corner_radius_nm, scale, at)
                }),
                drill_radius: pad.drill_nm.map(|d| d as f32 * scale / 2.0),
                plated_slot: pad
                    .plated_slot
                    .and_then(|slot| slot.resolve(pad.center, 0, false))
                    .map(|slot| (slot.cap_centres().map(at), slot.width_nm() as f32 * scale / 2.0)),
                through_hole: pad.copper == CopperBinding::AllCopper,
                net: None,
            }
        })
        .collect();
    let mut graphics: Vec<_> = definition
        .graphics
        .iter()
        .map(|g| board::GraphicDrawing {
            triangles: Vec::new(),
            points: corners(g.center, g.width_nm, g.height_nm, g.rotation).to_vec(),
            style: match g.purpose {
                GraphicPurpose::Fabrication => board::GraphicStyle::Fabrication,
                GraphicPurpose::Silkscreen => board::GraphicStyle::Silkscreen,
                GraphicPurpose::Courtyard => board::GraphicStyle::Courtyard,
            },
            color: None,
            closed: true,
            stroke_width: None,
            reference: false,
        })
        .collect();
    for artwork in &definition.artwork {
        for points in artwork.graphic.paths() {
            graphics.push(board::GraphicDrawing {
                triangles: artwork.fill_triangles(&points),
                color: None,
                points: points.into_iter().map(at).collect(),
                style: match artwork.purpose {
                    GraphicPurpose::Fabrication => board::GraphicStyle::Fabrication,
                    GraphicPurpose::Silkscreen => board::GraphicStyle::Silkscreen,
                    GraphicPurpose::Courtyard => board::GraphicStyle::Courtyard,
                },
                closed: artwork.graphic.closed(),
                stroke_width: Some(artwork.graphic.stroke_nm as f32 * scale),
                reference: false,
            });
        }
    }
    graphics.extend(paths.into_iter().map(|path| board::GraphicDrawing {
        triangles: path.triangles,
        color: None,
        points: path.points.into_iter().map(at).collect(),
        style: board::GraphicStyle::Fabrication,
        closed: path.closed,
        stroke_width: Some(path.stroke_nm as f32 * scale),
        reference: false,
    }));
    graphics.extend(silkscreen.into_iter().map(|(path, reference)| board::GraphicDrawing {
        triangles: Vec::new(),
        color: None,
        points: path.points.into_iter().map(at).collect(),
        style: board::GraphicStyle::Silkscreen,
        closed: path.closed,
        stroke_width: Some(path.stroke_nm as f32 * scale),
        reference,
    }));
    board::footprint(painter, &pads, &graphics, "", projection.origin, board::copper_color(Some(true)), false, false, false, egui::Vec2::ZERO);
    for hole in &definition.non_plated_holes {
        board::non_plated_hole(painter, at(hole.center), hole.diameter_nm as f32 * scale / 2.0, false);
    }
    for slot in definition.mechanical_slots.iter().filter_map(|slot| slot.resolve(slot.center, 0, false)) {
        board::non_plated_slot(painter, slot.cap_centres().map(at), slot.width_nm() as f32 * scale / 2., false);
    }
    projection
}

/// Library canvases share the picker's navigation while retaining their native palettes.
/// Stable caller scopes isolate symbol and footprint cameras and Fit controls.
pub(super) fn workspace_symbol(ui: &mut egui::Ui, definition: &pcbcraft_engine::schematic::SymbolDefinition, camera: &mut Camera) {
    workspace_symbol_sized(ui, definition, camera, None);
}

/// The catalog uses the same navigation and drawing with a bounded canvas height.
pub(super) fn workspace_symbol_sized(
    ui: &mut egui::Ui,
    definition: &pcbcraft_engine::schematic::SymbolDefinition,
    camera: &mut Camera,
    height: Option<f32>,
) {
    workspace_geometry(ui, "Symbol preview", false, camera, height, |painter, rect, camera| {
        let reference = definition.power_terminal().is_none().then(|| format!("{}1", definition.reference_prefix()));
        crate::schematic_canvas::paint_preview_transformed(
            painter,
            definition,
            rect,
            pcbcraft_chrome::Tokens::get().canvas_ink,
            camera.zoom,
            camera.pan,
            reference.as_deref(),
        );
    });
}

/// One unit of a symbol with several, by position; a position past the end shows the default
/// unit. Navigation and controls are those of [`workspace_symbol`].
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn symbol_unit(ui: &mut egui::Ui, definition: &pcbcraft_engine::schematic::SymbolDefinition, unit: usize, camera: &mut Camera) {
    workspace_geometry(ui, "Symbol preview", false, camera, None, |painter, rect, camera| {
        let unit = definition.units().get(unit).unwrap_or(definition.default_unit());
        crate::schematic_canvas::paint_part_preview(painter, unit, None, rect, camera.zoom, camera.pan);
    });
}

/// Draw the exact footprint revision without creating or changing a board placement.
pub(super) fn workspace_footprint(ui: &mut egui::Ui, definition: &FootprintDefinition, camera: &mut Camera) {
    workspace_footprint_sized(ui, definition, camera, None);
}

/// Bound a physical preview without changing its camera, palette or exact native definition.
pub(super) fn workspace_footprint_sized(ui: &mut egui::Ui, definition: &FootprintDefinition, camera: &mut Camera, height: Option<f32>) {
    workspace_geometry(ui, "Footprint preview", true, camera, height, |painter, rect, camera| {
        paint_footprint(painter, rect, definition, camera.zoom, camera.pan);
    });
}

/// Shared controls sit outside the canvas so wheel input over metadata still scrolls normally.
fn workspace_geometry(
    ui: &mut egui::Ui,
    label: &str,
    footprint: bool,
    camera: &mut Camera,
    height: Option<f32>,
    paint: impl FnOnce(&egui::Painter, egui::Rect, &Camera),
) {
    ui.push_id(label, |ui| {
        ui.horizontal(|ui| {
            if height.is_some() {
                ui.label(if footprint { "Footprint" } else { "Symbol" });
            }
            for (text, factor, action) in [("−", 0.8, "Zoom out"), ("+", 1.25, "Zoom in"), ("Fit", 0., "Fit")] {
                let response = pcbcraft_chrome::controls::button(ui, text);
                response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, ui.is_enabled(), format!("{action} {label}")));
                if response.on_hover_text(format!("{action} {label}")).clicked() {
                    if factor == 0. {
                        *camera = Camera::default();
                    } else {
                        camera.zoom = (camera.zoom * factor).clamp(0.25, 16.);
                    }
                }
            }
        });
        let (rect, response) = match height {
            Some(height) => properties::geometry_preview_sized(ui, label, footprint, height),
            None => properties::geometry_preview(ui, label, footprint),
        };
        if response.double_clicked() {
            *camera = Camera::default();
        }
        camera.navigate(ui, &response, rect);
        response.clone().on_hover_cursor(if response.dragged() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
        paint(&ui.painter_at(response.rect), rect, camera);
    });
}

/// Part mapping inspection highlights a terminal on its actual unit, including non-default units.
pub(super) fn part_symbol(ui: &mut egui::Ui, definition: &pcbcraft_engine::schematic::SymbolDefinition, terminal: Option<&str>, camera: &mut Camera) {
    workspace_geometry(ui, "Symbol preview", false, camera, None, |painter, rect, camera| {
        let unit = terminal
            .and_then(|terminal| definition.units().iter().find(|unit| unit.pins().iter().any(|pin| pin.number == terminal)))
            .unwrap_or(definition.default_unit());
        crate::schematic_canvas::paint_part_preview(painter, unit, terminal, rect, camera.zoom, camera.pan);
    });
}
/// The selected table row identifies one physical pad without creating a board assignment.
pub(super) fn part_footprint(ui: &mut egui::Ui, definition: &FootprintDefinition, pad: Option<&str>, camera: &mut Camera) {
    workspace_geometry(ui, "Footprint preview", true, camera, None, |painter, rect, camera| {
        let projection = paint_footprint(painter, rect, definition, camera.zoom, camera.pan);
        if let Some(pad) = pad.and_then(|number| definition.pads.iter().find(|pad| pad.number == number)) {
            painter.circle_stroke(
                projection.at(pad.center),
                (pad.width_nm.max(pad.height_nm) as f32 * projection.scale * 0.6).max(5.),
                egui::Stroke::new(2., pcbcraft_chrome::Tokens::get().accent),
            );
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A hole-only definition fits its finished edge, not just its center.
    #[test]
    fn offset_non_plated_opening_drives_preview_fit() {
        use pcbcraft_engine::authoring::{Item, Kind};
        use pcbcraft_engine::board::definition::CircularNpth;
        use pcbcraft_engine::schematic::Point;

        let mut definition = Item::new(Kind::Footprint).unwrap().footprint().unwrap();
        definition.pads.clear();
        definition.graphics.clear();
        definition.artwork.clear();
        let center = Point { x_nm: 8_000_000, y_nm: 0 };
        definition.non_plated_holes.push(CircularNpth { center, diameter_nm: 4_000_000, machining: Vec::new(), finished_hole: None });
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(200., 200.));
        let projection = footprint_projection(rect, &definition, &[], 1., egui::Vec2::ZERO);
        let edge = projection.at(center).x + 2_000_000. * projection.scale;
        assert!((edge - rect.right()).abs() < 0.01);
    }

    /// Silkscreen beyond the pads fits to its stroke edge, and the `REF` designator appears
    /// only when the definition generates a reference (#1751).
    #[test]
    fn silkscreen_and_reference_are_drawn_and_fitted() {
        use pcbcraft_engine::authoring::{Item, Kind};
        use pcbcraft_engine::board::definition::SilkPath;
        use pcbcraft_engine::schematic::Point;

        let mut definition = Item::new(Kind::Footprint).unwrap().footprint().unwrap();
        definition.graphics.clear();
        definition.artwork.clear();
        definition.reference = None;
        let far = Point { x_nm: 9_000_000, y_nm: 0 };
        definition.silkscreen = vec![SilkPath { points: vec![Point { x_nm: 9_000_000, y_nm: -1_000_000 }, far], closed: false }];

        let ctx = egui::Context::default();
        assert!(reference_strokes(&ctx, &definition).is_empty());
        let without_reference = silkscreen_paths(&definition, &[]);
        assert_eq!(without_reference.len(), 1);
        assert!(!without_reference[0].1);
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(200., 200.));
        let fitted: Vec<_> = without_reference.iter().map(|(path, _)| path).collect();
        let projection = footprint_projection(rect, &definition, &fitted, 1., egui::Vec2::ZERO);
        let stroke = pcbcraft_engine::board::silkscreen::Settings::default().stroke_width_nm as f32;
        let edge = projection.at(far).x + stroke / 2. * projection.scale;
        assert!((edge - rect.right()).abs() < 0.01);

        definition.reference = Some("pcbcraft-technical-1".into());
        let strokes = reference_strokes(&ctx, &definition);
        assert!(!strokes.is_empty(), "the REF designator adds strokes");
        let with_reference = silkscreen_paths(&definition, &strokes);
        assert_eq!(with_reference.len(), 1 + strokes.len());
        assert!(with_reference.iter().skip(1).all(|(path, reference)| *reference && !path.points.is_empty()));
    }

    #[test]
    fn paint_footprint_fits_the_offset_reference_stroke() {
        use pcbcraft_engine::authoring::{Item, Kind};

        let mut definition = Item::new(Kind::Footprint).unwrap().footprint().unwrap();
        definition.reference = Some("pcbcraft-technical-1".into());
        definition.reference_offset = Some(Point { x_nm: 9_000_000, y_nm: 0 });
        let ctx = egui::Context::default();
        let rect = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(200., 200.));
        let strokes = reference_strokes(&ctx, &definition);
        let rightmost = *strokes.iter().flatten().max_by_key(|point| point.x_nm).expect("REF has strokes");
        let radius = pcbcraft_engine::board::silkscreen::Settings::default().stroke_width_nm as f32 / 2.;
        let edge = |projection: FootprintProjection| projection.at(rightmost).x + radius * projection.scale;
        let bare = footprint_projection(rect, &definition, &[], 1., egui::Vec2::ZERO);
        assert!(edge(bare) > rect.right(), "REF must extend beyond the pad fit");

        let mut output = ctx.run_ui(Default::default(), |ui| {
            let painted = paint_footprint(ui.painter(), rect, &definition, 1., egui::Vec2::ZERO);
            assert!((edge(painted) - rect.right()).abs() < 0.01, "Fit must include the outer edge of REF");
        });
        output.textures_delta.clear();
    }

    /// Repaints reuse the designator layout; a different definition under the same item and
    /// revision, such as a conflicting copy, is laid out again (#1751).
    #[test]
    fn reference_layout_is_cached_per_definition() {
        use pcbcraft_engine::authoring::{Item, Kind};

        let ctx = egui::Context::default();
        let mut definition = Item::new(Kind::Footprint).unwrap().footprint().unwrap();
        definition.reference = Some("pcbcraft-technical-1".into());
        let first = reference_strokes(&ctx, &definition);
        assert!(Arc::ptr_eq(&first, &reference_strokes(&ctx, &definition)));
        definition.pads[0].center.x_nm += 1_000_000;
        assert!(!Arc::ptr_eq(&first, &reference_strokes(&ctx, &definition)));

        // Browsing many footprints retains a bounded number of layouts.
        for revision in 2..2 + 2 * CACHED_REFERENCES as u32 {
            definition.revision = revision;
            reference_strokes(&ctx, &definition);
        }
        let retained = ctx.data(|data| data.get_temp::<Vec<CachedReference>>(egui::Id::unique("library_preview_reference"))).unwrap();
        assert_eq!(retained.len(), CACHED_REFERENCES);
        assert_eq!(retained[0].0.revision, 1 + 2 * CACHED_REFERENCES as u32, "the latest layout is kept");
    }
}
