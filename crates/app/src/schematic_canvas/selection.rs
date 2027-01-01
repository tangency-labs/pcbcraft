//! Disposable box gestures and hit testing over the same bodies and paths used by the canvas.

use super::Camera;
use egui::{PointerButton, Pos2, Rect};
use pcbcraft_engine::{Project, selection::Selection};

#[derive(Clone, Debug)]
pub(crate) struct BoxDrag {
    pub start: Pos2,
    pub base: Selection,
    pub add: bool,
    pub toggle: bool,
    pub button: PointerButton,
}

/// Pick enabled named-anchor ink, note lettering, the closest wire, symbol bodies, a
/// hierarchical label, a sheet pin, a sheet symbol's body or title, or a drawing's line in that
/// order. A broad symbol body box must not hide a wire that is visibly under the pointer, and a
/// drawing never hides an electrical object drawn over or inside it. A sheet pin or
/// hierarchical label over a sheet is that pin or label, not the sheet, as
/// [`crate::hierarchy::hit`] decides. Disabled types are ignored before applying precedence.
pub(super) fn at(
    ui: &egui::Ui,
    project: &Project,
    camera: &Camera,
    canvas: Rect,
    point: Pos2,
    filters: crate::selection_filters::Filters,
    appearances: &super::wires::Appearances,
) -> Selection {
    if let Some(target) = filters.no_connects.then(|| crate::no_connect::marker_at(project, camera, canvas, point)).flatten() {
        Selection::one_no_connect(target)
    } else if let Some(label) = project.net_labels().iter().rev().find(|label| {
        filters.allows_net_label(label.style) && crate::net_labels::bounds(project, ui.painter(), camera, canvas, label).contains(point)
    }) {
        Selection::one_net_label(label.id)
    } else if let Some(text) = project
        .texts()
        .iter()
        .rev()
        .find(|text| filters.text && crate::sheet_text::bounds(ui.ctx(), camera, canvas, &text.resolved(project)).contains(point))
    {
        Selection::one_text(text.id)
    } else if let Some(wire) = filters.wires.then(|| super::wires::at(project, camera, canvas, point, appearances)).flatten() {
        Selection::one_wire(wire)
    } else if let Some((symbol, _)) = filters.symbols.then(|| super::symbol_at(project, camera, canvas, point)).flatten() {
        Selection::one_symbol(symbol.id())
    } else if let Some((kind, id, _)) = crate::hierarchy::hit(project, camera, ui.ctx(), canvas, point, filters) {
        match kind {
            crate::hierarchy::Kind::Sheet => Selection::one_sheet(id),
            crate::hierarchy::Kind::Label => Selection::one_hierarchical_label(id),
            crate::hierarchy::Kind::SheetPin => Selection::one_sheet_pin(id),
        }
    } else if let Some(graphic) = filters.graphics.then(|| crate::sheet_graphics::at(project, camera, canvas, point)).flatten() {
        Selection::one_graphic(graphic.id)
    } else {
        Selection::default()
    }
}

/// Name the filter rows that leave out objects under `point`, for the status-bar hint after a
/// click that selected nothing. Pins are left out: a pin click inspects and never selects.
#[allow(clippy::too_many_arguments)]
pub(super) fn excluded_at(
    ui: &egui::Ui,
    project: &Project,
    camera: &Camera,
    canvas: Rect,
    point: Pos2,
    filters: crate::selection_filters::Filters,
    appearances: &super::wires::Appearances,
    sources: &super::fields::SourceLabels,
) -> Vec<&'static str> {
    let mut excluded = Vec::new();
    if !filters.no_connects && crate::no_connect::marker_at(project, camera, canvas, point).is_some() {
        excluded.push("no_connects");
    }
    if project.net_labels().iter().any(|label| {
        !filters.allows_net_label(label.style) && crate::net_labels::bounds(project, ui.painter(), camera, canvas, label).contains(point)
    }) {
        excluded.push("labels");
    }
    if !filters.text
        && project.texts().iter().any(|text| crate::sheet_text::bounds(ui.ctx(), camera, canvas, &text.resolved(project)).contains(point))
    {
        excluded.push("text");
    }
    if !filters.symbols
        && (super::symbol_at(project, camera, canvas, point).is_some() || super::fields::at(ui, project, camera, canvas, point, sources).is_some())
    {
        excluded.push("symbols");
    }
    if !filters.wires && super::wires::at(project, camera, canvas, point, appearances).is_some() {
        excluded.push("wires");
    }
    if !filters.graphics && crate::sheet_graphics::at(project, camera, canvas, point).is_some() {
        excluded.push("graphics");
    }
    let all = crate::selection_filters::Filters::ALL;
    if let Some((kind, ..)) = crate::hierarchy::hit(project, camera, ui.ctx(), canvas, point, all).filter(|(kind, ..)| !kind.allowed(filters)) {
        excluded.push(match kind {
            crate::hierarchy::Kind::Sheet | crate::hierarchy::Kind::SheetPin => "sheets",
            crate::hierarchy::Kind::Label => "labels",
        });
    }
    excluded
}

/// Name the filter rows that leave out objects a box reached, for the status-bar hint after a
/// box that selected nothing. Called only then, so every category it finds was filtered out.
pub(super) fn excluded_in_box(ui: &egui::Ui, project: &Project, camera: &Camera, canvas: Rect, start: Pos2, end: Pos2) -> Vec<&'static str> {
    let hits = boxed(ui, project, camera, canvas, start, end, crate::selection_filters::Filters::ALL);
    [
        ("symbols", hits.symbols.is_empty()),
        ("wires", hits.wires.is_empty() && hits.buses.is_empty() && hits.bus_entries.is_empty()),
        ("labels", hits.net_labels.is_empty() && hits.hierarchical_labels.is_empty()),
        ("no_connects", hits.no_connects.is_empty()),
        ("text", hits.texts.is_empty()),
        ("graphics", hits.graphics.is_empty()),
        ("sheets", hits.sheets.is_empty() && hits.sheet_pins.is_empty()),
    ]
    .into_iter()
    .filter_map(|(key, empty)| (!empty).then_some(key))
    .collect()
}

/// Window selection contains whole symbol bodies and complete wire paths; crossing selection
/// touches bodies or actual orthogonal segments, never merely a wire's overall bounding box.
/// Named-net anchors, including power/ground symbols, use their painted glyph/text bounds.
/// Drawings, buses and bus entries are contained by all their points and crossed by any of
/// their segments; buses and entries follow the Wires filter. A sheet symbol is contained by its
/// whole outline and crossed by any part of it; its title and pins come along with it.
/// Hierarchical labels use their painted marker and name, under the Labels filter. A sheet pin
/// uses its stub and name, under the Sheets filter, and is listed only when its sheet symbol is
/// not: a box that takes the sheet takes its pins with it.
/// Disabled categories are excluded from both containment and crossing selection.
#[allow(clippy::too_many_arguments)]
pub(super) fn boxed(
    ui: &egui::Ui,
    project: &Project,
    camera: &Camera,
    canvas: Rect,
    start: Pos2,
    end: Pos2,
    filters: crate::selection_filters::Filters,
) -> Selection {
    let window = Rect::from_two_pos(start, end);
    let crossing = end.x < start.x;
    let mut hits = Selection::default();
    for symbol in project.symbols().iter().filter(|_| filters.symbols) {
        let body = super::body(symbol.unit_definition(), symbol.turns(), symbol.is_mirrored());
        let center = camera.screen(symbol.position, canvas);
        let body = Rect::from_min_max(center + body.min.to_vec2() * camera.unit_step(), center + body.max.to_vec2() * camera.unit_step());
        if if crossing { window.intersects(body) } else { window.contains_rect(body) } {
            hits.symbols.insert(symbol.id());
        }
    }
    for label in project.net_labels().iter().filter(|label| filters.allows_net_label(label.style)) {
        let bounds = crate::net_labels::bounds(project, ui.painter(), camera, canvas, label);
        if if crossing { window.intersects(bounds) } else { window.contains_rect(bounds) } {
            hits.net_labels.insert(label.object_id());
        }
    }
    for text in project.texts().iter().filter(|_| filters.text) {
        let bounds = crate::sheet_text::bounds(ui.ctx(), camera, canvas, &text.resolved(project));
        if if crossing { window.intersects(bounds) } else { window.contains_rect(bounds) } {
            hits.texts.insert(text.object_id());
        }
    }
    for wire in project.wires().iter().filter(|_| filters.wires) {
        let path: Vec<_> = project.wire_path(wire).into_iter().map(|point| camera.screen(point, canvas)).collect();
        let hit = if crossing {
            path.windows(2).any(|pair| window.intersects(Rect::from_two_pos(pair[0], pair[1])))
        } else {
            !path.is_empty() && path.iter().all(|point| window.contains(*point))
        };
        if hit {
            hits.wires.insert(wire.id());
        }
    }
    let polyline = |points: &[Pos2]| {
        if crossing {
            points.windows(2).any(|pair| segment_intersects(window, pair[0], pair[1]))
        } else {
            !points.is_empty() && points.iter().all(|point| window.contains(*point))
        }
    };
    for bus in project.buses().iter().filter(|_| filters.wires) {
        let points: Vec<_> = bus.points.iter().map(|&point| camera.screen(point, canvas)).collect();
        if polyline(&points) {
            hits.buses.insert(bus.object_id());
        }
    }
    for entry in project.bus_entries().iter().filter(|_| filters.wires) {
        if polyline(&[camera.screen(entry.at, canvas), camera.screen(entry.wire_end(), canvas)]) {
            hits.bus_entries.insert(entry.object_id());
        }
    }
    for graphic in project.graphics().iter().filter(|_| filters.graphics) {
        let outline = crate::sheet_graphics::screen_outline(camera, canvas, graphic);
        let hit = if crossing {
            outline.windows(2).any(|pair| segment_intersects(window, pair[0], pair[1]))
        } else {
            outline.iter().all(|point| window.contains(*point))
        };
        if hit {
            hits.graphics.insert(graphic.object_id());
        }
    }
    for block in project.sheet_symbols().iter().filter(|_| filters.sheets) {
        let outline = crate::hierarchy::block_rect(project, block, camera, canvas);
        if if crossing { window.intersects(outline) } else { window.contains_rect(outline) } {
            hits.sheets.insert(format!("sheet-symbol-{}", block.id));
        }
    }
    let inside = |bounds: Rect| if crossing { window.intersects(bounds) } else { bounds.is_finite() && window.contains_rect(bounds) };
    for label in project.hierarchical_labels().iter().filter(|_| filters.labels) {
        if inside(crate::hierarchy::bounds(ui.painter(), project, camera, canvas, crate::hierarchy::Kind::Label, label.id)) {
            hits.hierarchical_labels.insert(format!("label-{}", label.id));
        }
    }
    for block in project.sheet_symbols().iter().filter(|_| filters.sheets) {
        // A box that took the sheet symbol takes its pins with it.
        if hits.sheets.contains(&format!("sheet-symbol-{}", block.id)) {
            continue;
        }
        for pin in project.sheet_pins(block) {
            if inside(crate::hierarchy::bounds(ui.painter(), project, camera, canvas, crate::hierarchy::Kind::SheetPin, pin.label.id)) {
                hits.sheet_pins.insert(format!("label-{}", pin.label.id));
            }
        }
    }
    if filters.no_connects {
        let extent = crate::no_connect::radius(camera.unit_step());
        for (target, at) in project.no_connect_appearances() {
            let center = camera.screen(at, canvas);
            let bounds = Rect::from_center_size(center, egui::vec2(2. * extent, 2. * extent));
            let hit = if crossing {
                window.intersects(bounds)
                    && [-1., 1.].into_iter().any(|sign| {
                        segment_intersects(window, center - egui::vec2(extent, sign * extent), center + egui::vec2(extent, sign * extent))
                    })
            } else {
                window.contains_rect(bounds)
            };
            if hit {
                hits.no_connects.insert(target);
            }
        }
    }
    hits
}

/// Clip a straight X stroke against a selection rectangle; its empty bounding-box corners
/// must not count as crossing hits. Parallel axes are tested without dividing by zero.
fn segment_intersects(rect: Rect, a: Pos2, b: Pos2) -> bool {
    let (mut near, mut far) = (0f32, 1f32);
    for (start, end, min, max) in [(a.x, b.x, rect.min.x, rect.max.x), (a.y, b.y, rect.min.y, rect.max.y)] {
        let delta = end - start;
        if delta.abs() < f32::EPSILON {
            if start < min || start > max {
                return false;
            }
        } else {
            let (t1, t2) = ((min - start) / delta, (max - start) / delta);
            near = near.max(t1.min(t2));
            far = far.min(t1.max(t2));
            if near > far {
                return false;
            }
        }
    }
    true
}

#[cfg(test)]
mod tests;
