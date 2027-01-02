//! Paint and pick component fields using the same anchors used by independent text dragging.
use super::*;
use pcbcraft_engine::schematic::fields::{Drawn, Layouts, VerticalAlign, drawn, drawn_resolved};

/// Display-only source values keyed by stable component ID.
pub(crate) type SourceLabels = std::collections::BTreeMap<String, String>;

/// A field hit retains its owner, stable field ID and pointer-to-anchor offset.
#[derive(Clone, Debug)]
pub(crate) struct Drag {
    pub symbol: String,
    pub field: String,
    pub offset: Vec2,
    /// Additional preview rotation accumulated while dragging; committed with its final position.
    pub rotation: u16,
}

/// A drawn field owns its exact glyph bounds; hidden/empty text cannot steal body or wire input.
struct Ink {
    // Inline editing needs the requested height even when the font atlas uses a larger glyph.
    height: f32,
    id: String,
    anchor: Pos2,
    shape: egui::epaint::TextShape,
    bounds: Rect,
}

/// Borrowed component text can be painted by canvases and saved-project thumbnails alike.
pub(super) struct Content<'a> {
    pub reference: &'a str,
    pub value: &'a str,
    pub metadata: &'a pcbcraft_engine::schematic::fields::Metadata,
}

/// Paint read-only component text with the same layout as interactive canvas fields.
pub(super) fn paint_labels(painter: &Painter, symbol: &SymbolPlacement, content: Content<'_>, center: Pos2, step: f32, color: egui::Color32) {
    paint_drawn(painter, symbol, drawn(symbol, &symbol.display_reference(content.reference), content.value, content.metadata), center, step, color);
}

/// The area that [`paint_labels`] covers around the symbol's center at `step`, or nothing when no
/// text is drawn.
pub(super) fn label_bounds(painter: &Painter, symbol: &SymbolPlacement, content: Content<'_>, step: f32) -> Rect {
    let fields = drawn(symbol, &symbol.display_reference(content.reference), content.value, content.metadata);
    let ink = ink(painter, symbol, fields, Pos2::ZERO, step, egui::Color32::WHITE);
    ink.iter().filter(|ink| !ink.shape.galley.text().is_empty()).fold(Rect::NOTHING, |bounds, ink| bounds.union(ink.bounds))
}

/// Paint precomputed field text with the same zoom-dependent placement as the editor.
pub(super) fn paint_drawn(painter: &Painter, symbol: &SymbolPlacement, fields: Vec<Drawn>, center: Pos2, step: f32, color: egui::Color32) {
    for ink in ink(painter, symbol, fields, center, step, color) {
        painter.add(ink.shape);
    }
}

/// Bind a sheet's component content and camera to the common field painter/picker.
/// Source overrides affect only rendered values. Other parts use their authored display value.
fn instance_ink(
    painter: &Painter,
    project: &Project,
    symbol: &SymbolPlacement,
    camera: &Camera,
    rect: Rect,
    color: egui::Color32,
    sources: &SourceLabels,
) -> Vec<Ink> {
    if camera.unit_step() < theme::SCHEMATIC_MIN_GRID_SPACING {
        return Vec::new();
    }
    let Some(component) = project.component(symbol) else { return Vec::new() };
    let value = if sources.is_empty() {
        component.display_value()
    } else {
        sources.get(&component.id()).map_or_else(|| component.display_value(), |text| std::borrow::Cow::Borrowed(text.as_str()))
    };
    ink(
        painter,
        symbol,
        drawn_resolved(project, symbol, &symbol.display_reference(component.reference()), &value, &component.metadata),
        camera.screen(symbol.position, rect),
        camera.unit_step(),
        color,
    )
}

/// Paint each field where the engine's shared rule places it (see `fields::drawn`), so the
/// canvas and project inspection agree. Zoomed far out, automatic text below or beside the body
/// keeps a minimum screen gap from the symbol center, and a turned body's value clears its
/// reference by a small screen nudge; neither changes the sheet geometry.
#[allow(clippy::too_many_arguments)]
fn ink(painter: &Painter, symbol: &SymbolPlacement, fields: Vec<Drawn>, center: Pos2, step: f32, color: egui::Color32) -> Vec<Ink> {
    if step < theme::SCHEMATIC_MIN_GRID_SPACING {
        return Vec::new();
    }
    let t = Tokens::drawing();
    let vertical = pcbcraft_engine::schematic::fields::side_fields(symbol);
    fields
        .into_iter()
        .map(|field| {
            let mut anchor = center + grid_pos(field.offset).to_vec2() * step;
            if field.layout.offset.is_none() && field.index == 1 && vertical {
                anchor.x = anchor.x.max(center.x + t.space_12);
                anchor.y += t.space_2;
            } else if field.layout.offset.is_none() && field.index > 0 {
                anchor.y = anchor.y.max(center.y + t.space_12 + (field.index - 1) as f32 * step * 1.5);
            }
            let align = Align2([horizontal(field.align), vertical_align(field.vertical_align)]);
            let height = (step * field.layout.height_nm as f32 / GRID_NM as f32).max(1.);
            let galley = pcbcraft_chrome::canvas_text::layout_no_wrap(painter, field.text, FontId::proportional(height), color);
            let pos = align.anchor_size(anchor, galley.size()).min;
            let shape = egui::epaint::TextShape::new(pos, galley, color).with_angle_and_anchor(-(field.layout.rotation as f32).to_radians(), align);
            let bounds = shape.visual_bounding_rect();
            Ink { id: field.id, anchor, shape, bounds, height }
        })
        .collect()
}

/// The canvas alignment of a field's justification along its reading direction.
fn horizontal(align: TextAlign) -> egui::Align {
    match align {
        TextAlign::Start => egui::Align::Min,
        TextAlign::Middle => egui::Align::Center,
        TextAlign::End => egui::Align::Max,
    }
}

/// The canvas alignment of a field's justification across its reading direction.
fn vertical_align(align: VerticalAlign) -> egui::Align {
    match align {
        VerticalAlign::Top => egui::Align::Min,
        VerticalAlign::Center => egui::Align::Center,
        VerticalAlign::Bottom => egui::Align::Max,
    }
}

/// Draw the field text after bodies and wires. `painted` receives the bounds of each text as it is
/// drawn, so the editor can mark the one under the pointer; text open in an inline editor is left
/// out. The fields of a part that `build` (None is Base) does not populate are dimmed unless selected or highlighted, and a `DNP`
/// tag in the full ink follows its reference, or its body when the reference is hidden.
#[allow(clippy::too_many_arguments)]
pub(super) fn paint(
    painter: &Painter,
    project: &Project,
    camera: &Camera,
    rect: Rect,
    selected: &Selection,
    highlighted: &Selection,
    editing: Option<&crate::inline_text::Target>,
    sources: &SourceLabels,
    build: Option<&pcbcraft_engine::board::assembly::variants::Variant>,
    preview: Option<&Drag>,
    mut painted: impl FnMut(Rect),
) {
    for symbol in project.symbols() {
        let (color, emphasised) = if selected.symbols.contains(&symbol.id()) {
            (Tokens::drawing().accent, true)
        } else if highlighted.symbols.contains(&symbol.id()) {
            (Tokens::drawing().schematic_highlight, true)
        } else {
            (Tokens::drawing().text, false)
        };
        let unfitted = dnp::marked(project, symbol, build);
        let mut reference = None;
        for field in instance_ink(painter, project, symbol, camera, rect, dnp::ink(color, unfitted, emphasised), sources) {
            if unfitted && field.id == "reference" {
                reference = Some((field.shape.clone(), field.height));
            }
            if matches!(editing,Some(crate::inline_text::Target::Symbol {symbol:owner,field:id}) if *owner==symbol.id() && *id==field.id) {
                continue;
            }
            if rect.intersects(field.bounds) {
                if preview.is_some_and(|drag| drag.symbol == symbol.id() && drag.field == field.id) {
                    pcbcraft_chrome::preview_style::hatched_rect(painter, field.bounds.expand(2.), color, false);
                }
                painter.add(field.shape);
                painted(field.bounds);
            }
        }
        // Fields are not drawn when zoomed far out, and neither is the tag that reads with them.
        if unfitted && camera.unit_step() >= theme::SCHEMATIC_MIN_GRID_SPACING {
            let center = camera.screen(symbol.position, rect);
            let tag = dnp::tag(painter, reference.as_ref().map(|(shape, height)| (shape, *height)), symbol, center, camera.unit_step(), color);
            if rect.intersects(tag.visual_bounding_rect()) {
                painter.add(tag);
            }
        }
    }
}

/// Text is picked before bodies, but only in the symbol selection category.
pub(crate) fn at(ui: &Ui, project: &Project, camera: &Camera, rect: Rect, pointer: Pos2, sources: &SourceLabels) -> Option<Drag> {
    project.symbols().iter().rev().find_map(|symbol| {
        instance_ink(ui.painter(), project, symbol, camera, rect, Tokens::drawing().text, sources)
            .into_iter()
            .rev()
            .find(|field| field.bounds.contains(pointer))
            .map(|field| Drag { symbol: symbol.id(), field: field.id, offset: field.anchor - pointer, rotation: 0 })
    })
}

/// Snap the field anchor, convert into local coordinates and apply its pending rotation.
/// Other field appearances remain unchanged until the revision-checked drag commit.
pub(super) fn destination(project: &Project, camera: &Camera, rect: Rect, drag: &Drag, pointer: Pos2) -> Option<Layouts> {
    let symbol = project.symbols().iter().find(|symbol| symbol.id() == drag.symbol)?;
    let point = camera.snap(pointer + drag.offset, rect);
    let dx = point.x_nm.checked_sub(symbol.position.x_nm)?;
    let dy = point.y_nm.checked_sub(symbol.position.y_nm)?;
    let (x_nm, y_nm) = pcbcraft_engine::schematic::unplace(dx, dy, symbol.turns(), symbol.is_mirrored());
    let mut layouts = symbol.field_layout.clone();
    let layout = layouts.entry(drag.field.clone()).or_default();
    layout.offset = Some(Point { x_nm, y_nm });
    layout.rotation = (layout.rotation + drag.rotation) % 360;
    pcbcraft_engine::schematic::fields::validate_layouts(&layouts, &project.component(symbol)?.metadata).ok()?;
    Some(layouts)
}

/// Preview edits only the temporary sheet snapshot; commit uses the revision-checked command.
pub(super) fn preview(project: &Project, symbol: &str, layouts: Layouts) -> Option<Project> {
    project.with_field_layout(symbol, layouts).ok()
}

/// Rotate one visible field a quarter turn about its existing anchor without changing offsets or other fields.
/// Keeping automatic placement implicit prevents a rotation from creating a position override.
pub(crate) fn rotated(project: &Project, drag: &Drag, turn: pcbcraft_engine::schematic::QuarterTurn) -> Option<Layouts> {
    let symbol = project.symbols().iter().find(|symbol| symbol.id() == drag.symbol)?;
    let mut layouts = symbol.field_layout.clone();
    let layout = layouts.entry(drag.field.clone()).or_default();
    layout.rotation = turn.degrees(layout.rotation);
    pcbcraft_engine::schematic::fields::validate_layouts(&layouts, &project.component(symbol)?.metadata).ok()?;
    Some(layouts)
}

/// Locate a saved field independently of hover state, so its inline editor follows its own view.
pub(crate) fn edit_geometry(ui: &Ui, project: &Project, camera: &Camera, rect: Rect, owner: &str, field: &str) -> Option<(Rect, f32)> {
    let symbol = project.symbols().iter().find(|symbol| symbol.id() == owner)?;
    let ink = instance_ink(ui.painter(), project, symbol, camera, rect, Tokens::drawing().text, &SourceLabels::new())
        .into_iter()
        .find(|ink| ink.id == field)?;
    Some((ink.bounds, ink.height))
}
