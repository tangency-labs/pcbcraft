//! A compact, read-only schematic view for Home and for before/after reviews. It reuses the
//! canvas symbol painter and engine wire paths; egui remains the renderer, with no second
//! rasterizer or graphics device.

use super::*;

/// Bound cached geometry and per-frame paint work independently of the full project limits.
const MAX_POINTS: usize = 100_000;

#[derive(Debug)]
struct Symbol {
    placement: SymbolPlacement,
    reference: String,
    value: String,
    metadata: pcbcraft_engine::schematic::fields::Metadata,
}

/// Disposable geometry from a saved snapshot, with no session, selection, camera or undo state.
#[derive(Debug)]
pub(crate) struct Thumbnail {
    symbols: Vec<Symbol>,
    wires: Vec<Vec<Pos2>>,
    /// Where three or more wire ends meet. A crossing without a junction is not listed, so
    /// the two stay distinguishable.
    junctions: Vec<Pos2>,
    /// Local and global net labels, each with whether a wire or pin touches its anchor.
    net_labels: Vec<(pcbcraft_engine::net_labels::Label, bool)>,
    blocks: Vec<(Rect, String)>,
    labels: Vec<(Pos2, String, pcbcraft_engine::hierarchy::Direction, pcbcraft_engine::schematic::PinOrientation)>,
    /// The sheet's paper and its frame lines, in grid steps. Frame texts are too small to read
    /// on a card and are left out.
    paper: Option<(Rect, Vec<[Pos2; 2]>)>,
    bounds: Rect,
}

impl Thumbnail {
    /// Prepare on a worker, keeping pinned definitions and exact authored routes. Oversized
    /// drawings yield no preview instead of silently truncating or monopolizing the UI thread.
    pub(crate) fn new(project: &Project) -> Option<Self> {
        let mut points = 0;
        let mut bounds = Rect::NOTHING;
        let mut symbols = Vec::new();
        for symbol in project.symbols() {
            points += symbol
                .unit_definition()
                .graphics()
                .iter()
                .map(|shape| match shape {
                    Shape::Graphic(graphic) => graphic.paths().iter().map(Vec::len).sum(),
                    Shape::Polyline(points) => points.len(),
                    _ => 4,
                })
                .sum::<usize>();
            if points > MAX_POINTS {
                return None;
            }
            bounds = bounds
                .union(grid_bounds(symbol.unit_definition(), symbol.turns(), symbol.is_mirrored()).translate(grid_pos(symbol.position).to_vec2()));
            let mut metadata = project.component(symbol)?.metadata.clone();
            for field in metadata.fields.values_mut() {
                if pcbcraft_engine::parameters::needs_resolution(&field.name) {
                    field.name = project.resolve_symbol_text(symbol, &field.name).text;
                }
                if pcbcraft_engine::parameters::needs_resolution(&field.value) {
                    field.value = project.resolve_symbol_text(symbol, &field.value).text;
                }
            }
            points += metadata.fields.values().map(|f| f.name.len() + f.value.len()).sum::<usize>();
            if points > MAX_POINTS {
                return None;
            }
            symbols.push(Symbol {
                placement: symbol.clone(),
                reference: project.reference(symbol),
                value: project.resolve_symbol_text(symbol, &project.display_value(symbol)).text,
                metadata,
            });
        }
        let mut wires = Vec::new();
        for wire in project.wires() {
            let path = project.wire_path(wire);
            points += path.len();
            if points > MAX_POINTS {
                return None;
            }
            let path: Vec<_> = path.into_iter().map(grid_pos).collect();
            for point in &path {
                bounds = bounds.union(Rect::from_pos(*point));
            }
            wires.push(path);
        }
        let ends = wires::junction_ends(project);
        let junctions = project.junctions().filter(|(id, _)| ends.get(id).is_some_and(|ends| *ends >= 3)).map(|(_, at)| grid_pos(at)).collect();
        let attached = crate::net_labels::attached(project);
        let mut net_labels = Vec::new();
        for label in project.net_labels() {
            points += label.name.len();
            if points > MAX_POINTS {
                return None;
            }
            bounds = bounds.union(Rect::from_pos(grid_pos(label.at)));
            let mut resolved = label.clone();
            resolved.name = project.resolved_net_name(&label.name).into_owned();
            net_labels.push((resolved, attached.contains(&label.id)));
        }
        let blocks = project
            .sheet_symbols()
            .iter()
            .map(|block| {
                let size = project.sheet_symbol_size(block);
                let rect =
                    Rect::from_min_max(grid_pos(block.at), grid_pos(Point { x_nm: block.at.x_nm + size.x_nm, y_nm: block.at.y_nm + size.y_nm }));
                bounds = bounds.union(rect);
                (rect, project.child_name(block).to_owned())
            })
            .collect();
        let labels = project
            .hierarchical_labels()
            .iter()
            .map(|label| {
                let at = grid_pos(label.at);
                bounds = bounds.union(Rect::from_pos(at));
                (at, project.resolved_net_name(&label.name).into_owned(), label.direction, label.orientation())
            })
            .collect();
        let paper = project.page().zip(project.frame()).map(|(page, frame)| {
            let [min, max] = page.corners();
            (Rect::from_two_pos(grid_pos(min), grid_pos(max)), frame.lines.iter().map(|[a, b]| [grid_pos(*a), grid_pos(*b)]).collect::<Vec<_>>())
        });
        if let Some((sheet, _)) = &paper {
            bounds = bounds.union(*sheet);
        }
        Some(Self { symbols, wires, junctions, net_labels, blocks, labels, paper, bounds })
    }

    /// An empty saved schematic has its own placeholder rather than pretending a load failed.
    pub(crate) fn is_empty(&self) -> bool {
        self.symbols.is_empty() && self.wires.is_empty() && self.net_labels.is_empty() && self.blocks.is_empty() && self.labels.is_empty()
    }

    /// Fit saved geometry and paper in the card using the resolved personal appearance, like
    /// the canvas. Canvas labels follow
    /// the existing zoom threshold; library strokes, rotations and wire corners use the same data.
    pub(crate) fn paint(&self, painter: &Painter, rect: Rect, appearance: pcbcraft_chrome::paper::Appearance) {
        self.paint_frame(painter, rect, appearance, self.bounds, &[], false);
    }

    /// Fit only the box around `focus` instead of the whole drawing, and stroke the
    /// `emphasized` routes on top in the accent colour. Two previews given the same focus
    /// frame the same region, so their drawings can be compared side by side. Without focus
    /// points the whole drawing is shown. A net label whose name is too small to draw keeps a
    /// marker on its anchor; [`Self::net_label_near`] names it.
    pub(crate) fn paint_focused(
        &self,
        painter: &Painter,
        rect: Rect,
        appearance: pcbcraft_chrome::paper::Appearance,
        focus: &[Point],
        emphasized: &[Vec<Point>],
    ) {
        self.paint_frame(painter, rect, appearance, self.focus_frame(focus), emphasized, true);
    }

    /// The name of the net label whose marker lies under `pointer` in a drawing painted by
    /// [`Self::paint_focused`] with the same `rect` and `focus`: the nearest one within reach.
    /// `None` while names are large enough to be drawn, which then need no marker.
    pub(crate) fn net_label_near(&self, rect: Rect, focus: &[Point], pointer: Pos2) -> Option<&str> {
        /// Screen points around a marker that still count as pointing at it.
        const REACH: f32 = 8.0;
        self.markers(rect, focus)
            .into_iter()
            .map(|(at, name)| (at.distance(pointer), name))
            .filter(|(distance, _)| *distance <= REACH)
            .min_by(|a, b| a.0.total_cmp(&b.0))
            .map(|(_, name)| name)
    }

    /// The names of the net labels shown as markers inside a drawing painted by
    /// [`Self::paint_focused`] with the same `rect` and `focus`, sorted and without repeats.
    /// Empty while names are large enough to be drawn.
    pub(crate) fn marked_net_labels(&self, rect: Rect, focus: &[Point]) -> Vec<&str> {
        let names: std::collections::BTreeSet<&str> =
            self.markers(rect, focus).into_iter().filter(|(at, _)| rect.contains(*at)).map(|(_, name)| name).collect();
        names.into_iter().collect()
    }

    /// Where each net label's marker is painted for this `rect` and `focus`, with its name.
    /// Empty when the drawing is, or while names are large enough to be drawn.
    fn markers(&self, rect: Rect, focus: &[Point]) -> Vec<(Pos2, &str)> {
        if self.is_empty() || !rect.is_positive() {
            return Vec::new();
        }
        let (step, screen) = fit(rect, self.focus_frame(focus));
        if step >= theme::SCHEMATIC_MIN_GRID_SPACING {
            return Vec::new();
        }
        self.net_labels.iter().map(|(label, _)| (screen(grid_pos(label.at)), label.name.as_str())).collect()
    }

    /// The box around the focus points with some surroundings, or the whole drawing without
    /// focus points.
    fn focus_frame(&self, focus: &[Point]) -> Rect {
        /// Grid steps of surroundings kept around the focus points.
        const CONTEXT: f32 = 3.0;
        let frame = focus.iter().fold(Rect::NOTHING, |frame, point| frame.union(Rect::from_pos(grid_pos(*point))));
        if frame.is_finite() { frame.expand(CONTEXT) } else { self.bounds }
    }

    /// Paint the part of the drawing inside `frame`, in grid steps, fitted to `rect`.
    /// Junction dots scale with the drawing. Net labels follow the canvas zoom threshold for
    /// label text, so a card that fits a whole sheet stays free of unreadable names; with
    /// `markers`, a label below that threshold is drawn as a small diamond on its anchor.
    fn paint_frame(
        &self,
        painter: &Painter,
        rect: Rect,
        appearance: pcbcraft_chrome::paper::Appearance,
        frame: Rect,
        emphasized: &[Vec<Point>],
        markers: bool,
    ) {
        if self.is_empty() || !rect.is_positive() {
            return;
        }
        let t = Tokens::drawing();
        let (step, screen) = fit(rect, frame);
        let painter = painter.with_clip_rect(painter.clip_rect().intersect(rect));
        // A sheet with paper sits on its surround, as in the editor; one without is all canvas.
        painter.rect_filled(rect, 0, if self.paper.is_some() { appearance.surround } else { appearance.canvas });
        if let Some((sheet, lines)) = &self.paper {
            let paper = pcbcraft_chrome::paper::Paper {
                sheet: Rect::from_min_max(screen(sheet.min), screen(sheet.max)),
                frame: pcbcraft_chrome::paper::Frame { lines: lines.iter().map(|[a, b]| [screen(*a), screen(*b)]).collect(), texts: Vec::new() },
            };
            painter.extend(pcbcraft_chrome::paper::sheet(&painter, rect, &paper, appearance));
        }
        for path in &self.wires {
            painter
                .add(egui::Shape::line(path.iter().copied().map(screen).collect(), Stroke::new(theme::SCHEMATIC_PREVIEW_STROKE, t.schematic_wire)));
        }
        for (bounds, name) in &self.blocks {
            let bounds = Rect::from_min_max(screen(bounds.min), screen(bounds.max));
            painter.rect_stroke(bounds, 0, Stroke::new(theme::SCHEMATIC_PREVIEW_STROKE, t.text), egui::StrokeKind::Middle);
            crate::hierarchy::paint_title(&painter, bounds, name, step, t.text);
        }
        for (at, name, direction, orientation) in &self.labels {
            crate::hierarchy::paint_label(&painter, screen(*at), name, *direction, *orientation, step, t.schematic_wire);
        }
        if step >= theme::SCHEMATIC_MIN_GRID_SPACING {
            for (label, attached) in &self.net_labels {
                pcbcraft_chrome::net_label::paint_with_text(
                    &painter,
                    screen(grid_pos(label.at)),
                    &label.name,
                    crate::net_labels::visual(label),
                    label.rotation,
                    step,
                    t.text,
                    *attached,
                    crate::net_labels::visual_text(label, step).as_ref(),
                );
            }
        }
        for symbol in &self.symbols {
            let placement = &symbol.placement;
            paint_symbol(
                &painter,
                placement.unit_definition().graphics(),
                screen(grid_pos(placement.position)),
                step,
                placement.turns(),
                placement.is_mirrored(),
                Stroke::new(theme::SCHEMATIC_PREVIEW_STROKE, t.text),
                if self.paper.as_ref().is_some_and(|(sheet, _)| sheet.contains(grid_pos(placement.position))) {
                    appearance.fill()
                } else if self.paper.is_some() {
                    appearance.surround
                } else {
                    appearance.canvas
                },
            );
            fields::paint_labels(
                &painter,
                placement,
                fields::Content { reference: &symbol.reference, value: &symbol.value, metadata: &symbol.metadata },
                screen(grid_pos(placement.position)),
                step,
                t.text,
            );
        }
        for route in emphasized {
            painter.add(egui::Shape::line(
                route.iter().map(|point| screen(grid_pos(*point))).collect(),
                Stroke::new(2.0 * theme::SCHEMATIC_PREVIEW_STROKE, t.accent),
            ));
        }
        // Dots go on top so a junction on an emphasized route stays visible.
        let dot = (theme::SCHEMATIC_JUNCTION_RADIUS * step / theme::SCHEMATIC_GRID_SPACING).max(theme::SCHEMATIC_PREVIEW_STROKE);
        for at in &self.junctions {
            painter.circle_filled(screen(*at), dot, t.schematic_wire);
        }
        if markers && step < theme::SCHEMATIC_MIN_GRID_SPACING {
            for (label, _) in &self.net_labels {
                let at = screen(grid_pos(label.at));
                let corners = [vec2(0., -LABEL_MARKER), vec2(LABEL_MARKER, 0.), vec2(0., LABEL_MARKER), vec2(-LABEL_MARKER, 0.)];
                painter.add(egui::Shape::convex_polygon(corners.iter().map(|corner| at + *corner).collect(), t.text, Stroke::NONE));
            }
        }
    }
}

/// Half the diagonal, in screen points, of the diamond that stands for a net label whose name
/// is too small to draw.
const LABEL_MARKER: f32 = 4.0;

/// Fit `frame`, in grid steps, into the card `rect`: the screen points per grid step and the
/// mapping from a grid position to the screen.
fn fit(rect: Rect, frame: Rect) -> (f32, impl Fn(Pos2) -> Pos2 + Copy) {
    let target = rect.shrink(Tokens::drawing().space_8);
    let bounds = frame.expand(theme::SCHEMATIC_FIT_MARGIN / theme::SCHEMATIC_GRID_SPACING);
    let step = (target.width() / bounds.width()).min(target.height() / bounds.height()).min(theme::SCHEMATIC_PREVIEW_MAX_STEP);
    (step, move |point: Pos2| target.center() + (point - bounds.center()) * step)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;
    use pcbcraft_engine::Session;
    use serde_json::json;

    /// Snapshot preparation preserves every authored route and rotated symbol without touching
    /// the project; an empty document remains a valid, distinguishable empty preview.
    #[test]
    fn thumbnail_uses_saved_geometry_without_editor_state() {
        let project = pcbcraft_engine::persistence::decode(include_bytes!("../../tests/fixtures/two-resistors.pc")).unwrap();
        let preview = Thumbnail::new(&project).unwrap();
        assert_eq!(preview.symbols.len(), project.symbols().len());
        assert_eq!(preview.wires[0], project.wire_path(&project.wires()[0]).into_iter().map(grid_pos).collect::<Vec<_>>());
        assert!(preview.bounds.is_finite());
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Empty"})).unwrap();
        assert!(Thumbnail::new(session.project().unwrap()).unwrap().is_empty());
        session
            .apply(pcbcraft_engine::hierarchy::CREATE_CHILD, &json!({"name":"Child","x_nm":0,"y_nm":0,"expected_revision":session.revision()}))
            .unwrap();
        let preview = Thumbnail::new(session.project().unwrap()).unwrap();
        assert!(!preview.is_empty());
        assert!(preview.bounds.is_finite());
        assert_eq!(preview.blocks[0].1, "Child");
    }

    /// A review drawing marks the junction of three wire ends with one dot, leaves a plain
    /// crossing unmarked and shows local and global net labels by name.
    #[test]
    fn focused_drawing_marks_junctions_and_shows_net_labels() {
        let p = |x: i64, y: i64| Point { x_nm: x * GRID_NM, y_nm: y * GRID_NM };
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Review"})).unwrap();
        // The branch splits the trunk at (5, 0), where three ends then meet; the last wire
        // only crosses the trunk.
        let draw = |session: &mut Session, from: serde_json::Value, to: Point| {
            session.apply(pcbcraft_engine::DRAW_WIRE, &json!({"from":from,"to":to,"bends":[],"expected_revision":session.revision()})).unwrap();
        };
        draw(&mut session, json!(p(0, 0)), p(10, 0));
        let trunk = session.project().unwrap().wires()[0].id();
        draw(&mut session, json!({"wire":trunk,"at":p(5, 0)}), p(5, 5));
        draw(&mut session, json!(p(2, -3)), p(2, 3));
        for (name, style, at) in [("SIG", "local", p(8, 0)), ("VBUS", "global", p(5, 5))] {
            let params = json!({"name":name,"style":style,"x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":session.revision()});
            session.apply(pcbcraft_engine::net_labels::ADD, &params).unwrap();
        }
        let preview = Thumbnail::new(session.project().unwrap()).unwrap();
        assert_eq!(preview.junctions, [grid_pos(p(5, 0))]);
        let ctx = egui::Context::default();
        pcbcraft_chrome::fonts::install(&ctx);
        ctx.begin_pass(egui::RawInput::default());
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(600., 400.));
        preview.paint_focused(&ctx.layer_painter(egui::LayerId::background()), rect, Default::default(), &[p(0, -3), p(10, 5)], &[]);
        let mut output = ctx.end_pass();
        output.textures_delta.clear();
        assert_eq!(output.shapes.iter().filter(|s| matches!(s.shape, egui::Shape::Circle(_))).count(), 1);
        let text: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.job.text.as_str()),
                _ => None,
            })
            .collect();
        assert!(text.contains(&"SIG") && text.contains(&"VBUS"), "{text:?}");
    }

    /// A review that has to fit a long route cannot draw label names, but a local and a global
    /// label each keep a marker on their anchor, and pointing at a marker names its label.
    #[test]
    fn focused_drawing_keeps_label_markers_when_names_are_too_small() {
        let p = |x: i64, y: i64| Point { x_nm: x * GRID_NM, y_nm: y * GRID_NM };
        let mut session = Session::default();
        session.apply("project.new", &json!({"name":"Review"})).unwrap();
        session.apply(pcbcraft_engine::DRAW_WIRE, &json!({"from":p(0, 0),"to":p(60, 0),"bends":[],"expected_revision":session.revision()})).unwrap();
        for (name, style, at) in [("SIG", "local", p(8, 0)), ("VBUS", "global", p(40, 0))] {
            let params = json!({"name":name,"style":style,"x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":session.revision()});
            session.apply(pcbcraft_engine::net_labels::ADD, &params).unwrap();
        }
        let preview = Thumbnail::new(session.project().unwrap()).unwrap();
        let (rect, focus) = (Rect::from_min_size(Pos2::ZERO, vec2(280., 200.)), [p(0, 0), p(60, 0)]);
        let (step, screen) = fit(rect, preview.focus_frame(&focus));
        assert!(step < theme::SCHEMATIC_MIN_GRID_SPACING);
        let ctx = egui::Context::default();
        pcbcraft_chrome::fonts::install(&ctx);
        ctx.begin_pass(egui::RawInput::default());
        preview.paint_focused(&ctx.layer_painter(egui::LayerId::background()), rect, Default::default(), &focus, &[]);
        let mut output = ctx.end_pass();
        output.textures_delta.clear();
        let markers: Vec<Pos2> = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Path(path) if path.closed && path.points.len() == 4 && path.fill == Tokens::get().text => {
                    Some(path.points[0] + vec2(0., LABEL_MARKER))
                }
                _ => None,
            })
            .collect();
        assert_eq!(markers.len(), 2, "{markers:?}");
        for at in [p(8, 0), p(40, 0)] {
            assert!(markers.iter().any(|marker| marker.distance(screen(grid_pos(at))) < 0.01), "{markers:?}");
        }
        assert!(!output.shapes.iter().any(|s| matches!(&s.shape, egui::Shape::Text(t) if ["SIG", "VBUS"].contains(&t.galley.job.text.as_str()))));
        assert_eq!(preview.net_label_near(rect, &focus, screen(grid_pos(p(8, 0))) + vec2(3., 3.)), Some("SIG"));
        assert_eq!(preview.net_label_near(rect, &focus, screen(grid_pos(p(40, 0)))), Some("VBUS"));
        assert_eq!(preview.net_label_near(rect, &focus, screen(grid_pos(p(24, 0)))), None);
        assert_eq!(preview.marked_net_labels(rect, &focus), ["SIG", "VBUS"]);
        // With room for the names there are no markers to point at.
        let roomy = Rect::from_min_size(Pos2::ZERO, vec2(600., 400.));
        assert_eq!(preview.net_label_near(roomy, &[p(6, 0), p(10, 0)], Pos2::ZERO), None);
        assert!(preview.marked_net_labels(roomy, &[p(6, 0), p(10, 0)]).is_empty());
    }

    /// Home previews use saved visibility and optional field content rather than reconstructing
    /// reference/value labels from the library's automatic layout.
    #[test]
    fn thumbnail_respects_saved_field_visibility_and_metadata() {
        use pcbcraft_engine::schematic::fields::{Field, Layout, Metadata};
        let project = pcbcraft_engine::persistence::decode(include_bytes!("../../tests/fixtures/two-resistors.pc")).unwrap();
        let mut session = Session::default();
        session.open_snapshot(project);
        let mut metadata = Metadata::default();
        metadata.fields.insert("manufacturer".into(), Field { name: "Manufacturer".into(), value: "ACME".into() });
        session.apply(pcbcraft_engine::SET_SYMBOL_FIELDS, &json!({"symbol":"symbol-2","reference":"R1","value":"1k","metadata":metadata,
            "field_layout":{"reference":Layout{visible:false,..Layout::default()},"manufacturer":Layout{offset:Some(Point{x_nm:0,y_nm:5_080_000}),..Layout::default()}},"expected_revision":session.revision()})).unwrap();
        let preview = Thumbnail::new(session.project().unwrap()).unwrap();
        let ctx = egui::Context::default();
        pcbcraft_chrome::fonts::install(&ctx);
        ctx.begin_pass(egui::RawInput::default());
        preview.paint(&ctx.layer_painter(egui::LayerId::background()), Rect::from_min_size(Pos2::ZERO, vec2(1200., 800.)), Default::default());
        let mut output = ctx.end_pass();
        output.textures_delta.clear();
        let text: Vec<_> = output
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.job.text.as_str()),
                _ => None,
            })
            .collect();
        assert!(!text.contains(&"R1"));
        assert!(text.contains(&"R2"));
        assert!(text.contains(&"ACME"));
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod native_power_tests {
    use super::*;
    use pcbcraft_engine::{
        PLACE_SYMBOL, Session,
        persistence::{decode_documents, encode_documents},
    };
    use serde_json::json;

    /// Recent previews render pinned native power bodies and Value fields through the same
    /// symbol painter as other components, including when the source catalog is absent.
    #[test]
    fn saved_native_power_symbols_render_in_the_common_thumbnail_path() {
        let mut s = Session::default();
        s.apply("project.new", &json!({})).unwrap();
        for (id, x) in [("gnd", 0), ("vcc-bar", 8 * GRID_NM)] {
            let d = s.libraries().latest_symbol("power", id).unwrap();
            s.apply(PLACE_SYMBOL,&json!({"library":"power","definition":id,"definition_revision":d.revision(),"definition_digest":pcbcraft_engine::library::sources::symbol_digest(&d).unwrap(),"x_nm":x,"y_nm":0,"expected_revision":s.revision()})).unwrap();
        }
        let docs = encode_documents(s.snapshot().unwrap()).unwrap();
        let pinned = decode_documents(&docs).unwrap();
        let preview = Thumbnail::new(&pinned).unwrap();
        assert_eq!(preview.symbols.len(), 2);
        assert!(pinned.net_labels().is_empty());
        let ctx = egui::Context::default();
        pcbcraft_chrome::fonts::install(&ctx);
        ctx.begin_pass(egui::RawInput::default());
        // The preview frames the whole A4 sheet; a large card keeps field text above the label zoom.
        preview.paint(&ctx.layer_painter(egui::LayerId::background()), Rect::from_min_size(Pos2::ZERO, vec2(1600., 1100.)), Default::default());
        let mut out = ctx.end_pass();
        out.textures_delta.clear();
        let text: Vec<_> = out
            .shapes
            .iter()
            .filter_map(|s| match &s.shape {
                egui::Shape::Text(t) => Some(t.galley.text()),
                _ => None,
            })
            .collect();
        assert!(text.contains(&"GND"));
        assert!(text.contains(&"VCC"));
        assert!(!text.iter().any(|t| t.starts_with("PWR")));
        // Six symbol strokes, the paper's four edges and every frame line.
        let frame = preview.paper.as_ref().map_or(0, |(_, lines)| lines.len());
        assert!(frame > 4, "the Default frame has zones and a title block");
        assert_eq!(out.shapes.iter().filter(|s| matches!(s.shape, egui::Shape::LineSegment { .. })).count(), 6 + 4 + frame);
        assert_eq!(encode_documents(pinned).unwrap(), docs);
    }
}
