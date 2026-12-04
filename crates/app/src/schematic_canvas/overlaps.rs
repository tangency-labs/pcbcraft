//! View-only warnings over drawing bounds, excluding pins, instance fields and wire connections.
//! The body and grouping rule is the engine's `schematic::overlaps`, shared with
//! `schematic.check_overlaps`; only drawing text glyph extents are measured here.
use super::*;
use pcbcraft_engine::schematic::overlaps::{self as rule, Extent};

#[derive(Clone, Debug)]
struct Cached {
    project: Project,
    revision: u64,
    step: f32,
    pixels_per_point: f32,
    index: Arc<Index>,
}

/// One view's derived body warnings; dropping or resetting the view releases its snapshot.
#[derive(Debug, Default)]
pub(crate) struct Cache {
    cached: Option<Cached>,
}

/// Symbol IDs beside the engine's overlap index over their bodies, in the same order.
#[derive(Debug)]
pub(super) struct Index {
    ids: Vec<String>,
    index: rule::Index,
}

impl Cache {
    /// Reuse immutable sheet geometry between frames, retaining the old snapshot to prevent
    /// pointer reuse on reopen. Revision and sheet identity guard references and projections;
    /// zoom and display scale invalidate the clamped, pixel-rounded drawing text extents.
    pub(super) fn get(&mut self, project: &Project, revision: u64, painter: &Painter, step: f32) -> Arc<Index> {
        if let Some(cache) = &self.cached
            && cache.revision == revision
            && cache.step == step
            && cache.pixels_per_point == painter.pixels_per_point()
            && cache.project.sheet_target() == project.sheet_target()
            && std::ptr::eq(cache.project.symbols(), project.symbols())
        {
            return cache.index.clone();
        }
        let entries: Vec<_> = project
            .symbols()
            .iter()
            .filter_map(|symbol| {
                bounds(painter, symbol.unit_definition(), symbol.turns(), symbol.is_mirrored(), symbol.position, step)
                    .map(|bounds| (symbol.id(), bounds))
            })
            .collect();
        // A zoom or scale change that leaves every body unchanged, as for drawings without
        // native text, keeps the grouped index instead of rebuilding it.
        let index = match &self.cached {
            Some(cache) if cache.revision == revision && cache.index.matches(&entries) => cache.index.clone(),
            _ => Arc::new(Index::new(entries)),
        };
        self.cached = Some(Cached { project: project.clone(), revision, step, pixels_per_point: painter.pixels_per_point(), index: index.clone() });
        index
    }
}

/// The engine's drawing body for a unit at `at` (see [`rule::drawing_extent`]), grown by the
/// rendered ink of its native drawing text at this zoom. Native text stays upright after
/// rotation; its glyph extent needs the painter's font metrics, which the engine lacks, and is
/// rounded outward to whole nanometers. Fields and pin leads are excluded; an empty drawing has
/// no body to warn about.
fn bounds(painter: &Painter, unit: &pcbcraft_engine::schematic::SymbolUnit, turns: u8, mirrored: bool, at: Point, step: f32) -> Option<Extent> {
    let mut drawing = rule::drawing_extent(unit, turns, mirrored)?;
    if let Some(font) = drawing_text_font(step) {
        for shape in &unit.drawing {
            if let Shape::Text(anchor, text, align) = shape {
                let (x, y) = grid(*anchor);
                let (x, y) = turn(x, y, turns, mirrored);
                let galley = pcbcraft_chrome::canvas_text::layout_no_wrap(painter, text.clone(), font.clone(), egui::Color32::WHITE);
                let origin = text_anchor(*align, turns, mirrored).anchor_size(pos2(x * step, y * step), galley.size()).min;
                let ink = galley.mesh_bounds.translate(origin.to_vec2());
                drawing = drawing.union(extent(Rect::from_min_max(ink.min / step, ink.max / step)));
            }
        }
    }
    Some(drawing.translate(at))
}

/// A rectangle in grid steps as whole nanometers, rounded outward so it never shrinks.
fn extent(rect: Rect) -> Extent {
    let nm = |value: f32, round: fn(f64) -> f64| round(f64::from(value) * f64::from(GRID)) as i64;
    Extent {
        min: Point { x_nm: nm(rect.min.x, f64::floor), y_nm: nm(rect.min.y, f64::floor) },
        max: Point { x_nm: nm(rect.max.x, f64::ceil), y_nm: nm(rect.max.y, f64::ceil) },
    }
}

/// An engine extent in grid steps, for painting.
fn grid_rect(extent: Extent) -> Rect {
    Rect::from_min_max(grid_pos(extent.min), grid_pos(extent.max))
}

impl Index {
    /// Whether this index was built from exactly these symbol IDs and bodies, in this order.
    fn matches(&self, entries: &[(String, Extent)]) -> bool {
        self.ids.len() == entries.len()
            && self.ids.iter().zip(self.index.extents()).zip(entries).all(|((id, extent), (other_id, other))| id == other_id && extent == other)
    }

    /// Group bodies by the engine's overlap rule, keeping their symbol IDs for badges and tips.
    fn new(entries: Vec<(String, Extent)>) -> Self {
        let (ids, extents) = entries.into_iter().unzip();
        Self { ids, index: rule::Index::new(extents) }
    }

    /// Paint one small shared warning badge per witness group, leaving symbol ink unobscured.
    /// Warnings are presentation only and remain visible for placements made through MCP/reopen.
    pub(super) fn paint(&self, ui: &mut Ui, id: egui::Id, project: &Project, camera: &Camera, canvas: Rect) {
        if !canvas.is_positive() {
            return;
        }
        let origin = camera.screen(Point { x_nm: 0, y_nm: 0 }, canvas);
        for group in self.index.groups() {
            let world = group.iter().fold(Rect::NOTHING, |bounds, &i| bounds.union(grid_rect(self.index.extents()[i])));
            let rect = Rect::from_min_max(origin + world.min.to_vec2() * camera.unit_step(), origin + world.max.to_vec2() * camera.unit_step());
            if !rect.intersects(canvas) {
                continue;
            }
            let response = pcbcraft_chrome::canvas_warning::badge(
                ui,
                id.with(("overlap", &self.ids[group[0]])),
                rect.right_top() + vec2(6., -9.),
                canvas,
                &group.len().to_string(),
            );
            response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, "Overlapping symbols"));
            response.on_hover_ui(|ui| {
                let mut names: Vec<_> = group
                    .iter()
                    .take(8)
                    .filter_map(|&i| {
                        let symbol = project.symbols().iter().find(|symbol| symbol.id() == self.ids[i])?;
                        Some(symbol.display_reference(&project.reference(symbol)))
                    })
                    .collect();
                if group.len() > names.len() {
                    names.push(format!("and {} more", group.len() - names.len()));
                }
                ui.label(format!("{} overlapping symbols: {}.", group.len(), names.join(", ")));
                ui.label("Finish placement, then right-click → Select symbol.");
            });
        }
    }

    /// Warn beside a new placement without preventing its commit or changing connection rules.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn preview(
        &self,
        ui: &mut Ui,
        camera: &Camera,
        canvas: Rect,
        unit: &pcbcraft_engine::schematic::SymbolUnit,
        turns: u8,
        mirrored: bool,
        at: Point,
    ) {
        if bounds(ui.painter(), unit, turns, mirrored, at, camera.unit_step()).is_some_and(|bounds| self.index.overlaps_any(bounds)) {
            pcbcraft_chrome::canvas_warning::badge(
                ui,
                ui.scope_id().with("overlap_preview"),
                camera.screen(at, canvas) + vec2(14., 18.),
                canvas,
                "Symbol overlap",
            );
        }
    }
}

#[cfg(test)]
mod tests;
