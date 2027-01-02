//! Move reference and value text clear of what else is drawn on a schematic sheet.
//!
//! [`PLACE_FIELDS`] is an explicit, undoable edit; it never runs on placement or when a project
//! opens. For each addressed symbol it looks at the drawn reference and value. Text that covers
//! nothing stays. Other text is tried at a fixed list of spots around the symbol's body, and the
//! first clear one is saved as the field's offset, the same value that dragging the text stores.
//! Text with no clear spot stays where it is and is reported with what it covers.
//!
//! Obstacles are symbol bodies, pin leads with their numbers and names, sheet symbols, wires,
//! buses, net and hierarchical labels, sheet notes and all other fields. The engine has no
//! canvas font metrics, so the width of text is estimated as for wire cleanup (see
//! [`text_width`]); the drawn text may be slightly narrower or wider.

use super::{
    GRID_NM, MAX_CENTER_NM, Point, Shape, SymbolPlacement, TextAlign,
    fields::{self, Drawn, Layout, VerticalAlign},
    overlaps::{Extent, symbol_extent},
    place, unplace,
};
use crate::{
    CommandError, Project, Session,
    library_graphics::{Geometry, Graphic},
    sheet_graphics::SheetGraphic,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};

/// Move overlapping reference and value text to a clear spot around its symbol, in one undo step.
pub const PLACE_FIELDS: &str = "schematic.place_fields";

/// Gap between a body and the text beside it, as automatic placement leaves.
const GAP_NM: i64 = GRID_NM * 2 / 5;
/// Gap between a sheet symbol's box and its title, as the canvas draws it.
const TITLE_GAP_NM: i64 = GRID_NM * 3 / 10;
/// Distance between successive rows of candidate spots.
const ROW_NM: i64 = GRID_NM * 3 / 2;
/// Rows tried outward from each side of the body.
const ROWS: i64 = 3;
/// Most entries each report list holds; the counts still cover every field.
const MAX_LISTED: usize = 256;
/// Most obstacles named for one field that cannot be cleared.
const MAX_COVERS: usize = 4;
/// Side of one square cell of the obstacle index.
const CELL_NM: i64 = 8 * GRID_NM;
/// Obstacles spanning more cells than this are checked against every text instead of indexed.
const MAX_CELLS: i64 = 256;

/// Estimated width of one line of text: 0.6 of its height per character, as wire cleanup and
/// routing estimate label names.
pub(crate) fn text_width(text: &str, height_nm: i64) -> i64 {
    i64::try_from(text.chars().count()).unwrap_or(i64::MAX).saturating_mul(height_nm).saturating_mul(6) / 10
}

/// The box of one line of text anchored at `at`, turned counterclockwise by quarter turns.
fn text_box(at: Point, text: &str, height_nm: i64, rotation: u16, align: TextAlign, vertical: VerticalAlign) -> Extent {
    let width = text_width(text, height_nm);
    let left = match align {
        TextAlign::Start => 0,
        TextAlign::Middle => -width / 2,
        TextAlign::End => -width,
    };
    let top = match vertical {
        VerticalAlign::Top => 0,
        VerticalAlign::Center => -height_nm / 2,
        VerticalAlign::Bottom => -height_nm,
    };
    let turns = (rotation / 90 % 4) as u8;
    let corner = |x: i64, y: i64| {
        let (x, y) = super::rotate(x, y, turns);
        Point { x_nm: at.x_nm.saturating_add(x), y_nm: at.y_nm.saturating_add(y) }
    };
    bound([corner(left, top), corner(left + width, top + height_nm)]).unwrap_or(Extent { min: at, max: at })
}

/// The box of a set of points, or `None` without any.
fn bound(points: impl IntoIterator<Item = Point>) -> Option<Extent> {
    points.into_iter().map(|point| Extent { min: point, max: point }).reduce(Extent::union)
}

/// What an obstacle is, as the report names it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Symbol,
    Pin,
    SheetSymbol,
    Wire,
    Bus,
    NetLabel,
    HierarchicalLabel,
    Text,
    /// A line or rectangle drawn on the sheet.
    Drawing,
    Field,
}

/// A straight piece of a drawn path, with round ends.
#[derive(Clone, Copy)]
struct Leg {
    ends: [Point; 2],
    /// Half the width of its ink; zero for wires and buses, which have no physical width.
    half_nm: i64,
}

impl Leg {
    /// Whether the inside of `area` meets the ink.
    fn meets(&self, area: &Extent) -> bool {
        let [a, b] = self.ends;
        if crosses(area, a, b) {
            return true;
        }
        // Otherwise the nearest points are an end of the leg and the box, or a corner of the box
        // and the leg. Coordinates are wide enough for exact integer comparisons.
        let half = i128::from(self.half_nm);
        let outside = |at: i64, min: i64, max: i64| i128::from(at) - i128::from(at.clamp(min, max));
        let near_box = |p: Point| {
            let (x, y) = (outside(p.x_nm, area.min.x_nm, area.max.x_nm), outside(p.y_nm, area.min.y_nm, area.max.y_nm));
            x * x + y * y < half * half
        };
        let (dx, dy) = (i128::from(b.x_nm) - i128::from(a.x_nm), i128::from(b.y_nm) - i128::from(a.y_nm));
        let length = dx * dx + dy * dy;
        let near_leg = |x: i64, y: i64| {
            let (px, py) = (i128::from(x) - i128::from(a.x_nm), i128::from(y) - i128::from(a.y_nm));
            let cross = dx * py - dy * px;
            // A product too large to hold is far beyond any stroke.
            (0..=length).contains(&(px * dx + py * dy)) && cross.checked_mul(cross).is_some_and(|square| square < half * half * length)
        };
        half > 0
            && (near_box(a)
                || near_box(b)
                || near_leg(area.min.x_nm, area.min.y_nm)
                || near_leg(area.max.x_nm, area.min.y_nm)
                || near_leg(area.max.x_nm, area.max.y_nm)
                || near_leg(area.min.x_nm, area.max.y_nm))
    }
}

/// One thing drawn on the sheet that text must not cover.
struct Obstacle<'a> {
    kind: Kind,
    /// The object's stable ID; a field or pin gives its symbol.
    id: Arc<str>,
    extent: Extent,
    /// For a wire, bus, drawing, pin or symbol stroke, the leg whose ink counts instead of the
    /// whole box.
    leg: Option<Leg>,
    /// The dashed or dotted drawing `leg` belongs to, whose gaps are clear.
    pattern: Option<&'a SheetGraphic>,
    /// The field ID, for field text.
    field: Option<Arc<str>>,
    /// Cleared once the field this was has moved.
    live: bool,
}

impl Obstacle<'_> {
    /// Whether text filling `area` covers this, with a dashed or dotted drawing counted as a
    /// solid line. Touching edges do not count.
    fn covered_by(&self, area: &Extent) -> bool {
        self.leg.map_or_else(|| area.overlaps(&self.extent), |leg| leg.meets(area))
    }

    /// Whether text filling `area` covers a dash or dot of the drawing this leg belongs to. The
    /// answer is the same for every leg of one drawing. True for anything drawn solid.
    fn dashes_covered_by(&self, area: &Extent) -> bool {
        let (Some(leg), Some(drawing)) = (self.leg, self.pattern) else { return true };
        // Only the dashes near the text are worked out.
        let pieces = drawing.strokes_within([area.min, area.max]);
        pieces.iter().any(|piece| piece.windows(2).any(|ends| Leg { ends: [ends[0], ends[1]], ..leg }.meets(area)))
    }
}

/// Whether the inside of `area` meets the segment `a`–`b`.
fn crosses(area: &Extent, a: Point, b: Point) -> bool {
    let reach = Extent {
        min: Point { x_nm: a.x_nm.min(b.x_nm), y_nm: a.y_nm.min(b.y_nm) },
        max: Point { x_nm: a.x_nm.max(b.x_nm), y_nm: a.y_nm.max(b.y_nm) },
    };
    if reach.min.x_nm >= area.max.x_nm || reach.max.x_nm <= area.min.x_nm || reach.min.y_nm >= area.max.y_nm || reach.max.y_nm <= area.min.y_nm {
        return false;
    }
    // Within the shared box range, the segment misses the box only when all four corners lie on
    // one side of its line.
    let (dx, dy) = (i128::from(b.x_nm) - i128::from(a.x_nm), i128::from(b.y_nm) - i128::from(a.y_nm));
    let side = |x: i64, y: i64| dx * (i128::from(y) - i128::from(a.y_nm)) - dy * (i128::from(x) - i128::from(a.x_nm));
    let sides = [
        side(area.min.x_nm, area.min.y_nm),
        side(area.max.x_nm, area.min.y_nm),
        side(area.max.x_nm, area.max.y_nm),
        side(area.min.x_nm, area.max.y_nm),
    ];
    !(sides.iter().all(|side| *side >= 0) || sides.iter().all(|side| *side <= 0))
}

/// Half a stroke's width, rounded up so an odd width never measures narrower than it is drawn.
fn half_stroke(width_nm: i64) -> i64 {
    width_nm / 2 + width_nm % 2
}

/// `extent` with `by_nm` more on every side.
fn grown(extent: Extent, by_nm: i64) -> Extent {
    let moved = |point: Point, by: i64| Point { x_nm: point.x_nm.saturating_add(by), y_nm: point.y_nm.saturating_add(by) };
    Extent { min: moved(extent.min, -by_nm), max: moved(extent.max, by_nm) }
}

/// The sheet's obstacles, bucketed by cell so each candidate spot is tested only against what is
/// near it.
#[derive(Default)]
struct Scene<'a> {
    obstacles: Vec<Obstacle<'a>>,
    cells: BTreeMap<(i64, i64), Vec<usize>>,
    large: Vec<usize>,
}

/// The cells a box covers, or `None` when it spans more than [`MAX_CELLS`].
fn cells(extent: &Extent) -> Option<impl Iterator<Item = (i64, i64)> + use<>> {
    let [left, top, right, bottom] = [extent.min.x_nm, extent.min.y_nm, extent.max.x_nm, extent.max.y_nm].map(|at| at.div_euclid(CELL_NM));
    (right - left + 1)
        .checked_mul(bottom - top + 1)
        .is_some_and(|count| count <= MAX_CELLS)
        .then(|| (left..=right).flat_map(move |x| (top..=bottom).map(move |y| (x, y))))
}

impl<'a> Scene<'a> {
    /// Register one drawn object as a live obstacle. It is listed in every cell its box covers,
    /// or once in `large` when the box spans more than [`MAX_CELLS`], so a search of a cell must
    /// also test `large`. `leg` and `field` are as in [`Obstacle`].
    fn add(&mut self, kind: Kind, id: &Arc<str>, extent: Extent, leg: Option<Leg>, field: Option<&str>) {
        let index = self.obstacles.len();
        match cells(&extent) {
            Some(cells) => cells.for_each(|cell| self.cells.entry(cell).or_default().push(index)),
            None => self.large.push(index),
        }
        self.obstacles.push(Obstacle { kind, id: id.clone(), extent, leg, pattern: None, field: field.map(Into::into), live: true });
    }

    /// Add each straight leg of a path drawn `width_nm` wide.
    fn add_path(&mut self, kind: Kind, id: &str, path: &[Point], width_nm: i64) {
        let id = id.into();
        let half_nm = half_stroke(width_nm);
        for leg in path.windows(2) {
            if let Some(line) = bound(leg.iter().copied()) {
                self.add(kind, &id, grown(line, half_nm), Some(Leg { ends: [leg[0], leg[1]], half_nm }), None);
            }
        }
    }

    /// Everything drawn on the addressed sheet, with every field where it is drawn now.
    fn new(sheet: &'a Project) -> Self {
        let mut scene = Self::default();
        for symbol in sheet.symbols() {
            let id: Arc<str> = symbol.id().into();
            let body = symbol_extent(symbol);
            if let Some(extent) = body {
                scene.add(Kind::Symbol, &id, extent, None, None);
            }
            let posed = |point: Point| {
                let (x, y) = place(point.x_nm, point.y_nm, symbol.turns(), symbol.is_mirrored());
                Point { x_nm: symbol.position.x_nm.saturating_add(x), y_nm: symbol.position.y_nm.saturating_add(y) }
            };
            // The box around the drawn strokes, not only their centre lines.
            let lettering = |graphic: &Graphic| {
                let upright = graphic.in_pose(symbol.turns(), symbol.is_mirrored());
                let at = symbol.position;
                let moved = |point: Point| Point { x_nm: at.x_nm.saturating_add(point.x_nm), y_nm: at.y_nm.saturating_add(point.y_nm) };
                Some(grown(bound(upright.paths().into_iter().flatten().map(moved))?, half_stroke(graphic.stroke_nm)))
            };
            let unit = symbol.unit_definition();
            for shape in &unit.drawing {
                match shape {
                    // The body extent counts lettering only by its anchor.
                    Shape::Text(at, text, align) => {
                        let align = align.in_pose(symbol.turns(), symbol.is_mirrored());
                        scene.add(Kind::Symbol, &id, text_box(posed(*at), text, GRID_NM, 0, align, VerticalAlign::Center), None, None);
                    }
                    Shape::Graphic(graphic) if matches!(graphic.geometry, Geometry::Text { .. }) => {
                        if let Some(extent) = lettering(graphic) {
                            scene.add(Kind::Symbol, &id, extent, None, None);
                        }
                    }
                    // The body extent follows the centre lines, so ink past it counts by its legs.
                    Shape::Graphic(graphic) => {
                        let half_nm = half_stroke(graphic.stroke_nm);
                        for path in graphic.paths() {
                            // Closed shapes leave out the side back to their first point.
                            let back = path.first().copied().filter(|_| graphic.closed());
                            let path: Vec<_> = path.into_iter().chain(back).map(posed).collect();
                            for leg in path.windows(2) {
                                let ink = bound(leg.iter().copied()).map(|line| grown(line, half_nm));
                                if ink.is_some_and(|ink| body.is_none_or(|body| body.union(ink) != body)) {
                                    scene.add_path(Kind::Symbol, &id, leg, graphic.stroke_nm);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            // The generated pin ink follows the body's own strokes.
            for shape in sheet.symbol_graphics(symbol).into_iter().skip(unit.drawing.len()) {
                let Shape::Graphic(graphic) = shape else { continue };
                if matches!(graphic.geometry, Geometry::Text { .. }) {
                    if let Some(extent) = lettering(&graphic) {
                        scene.add(Kind::Pin, &id, extent, None, None);
                    }
                } else {
                    for path in graphic.paths() {
                        let path: Vec<_> = path.into_iter().map(posed).collect();
                        scene.add_path(Kind::Pin, &id, &path, graphic.stroke_nm);
                    }
                }
            }
            for field in drawn(sheet, symbol) {
                scene.add(Kind::Field, &id, field_box(symbol.position, &field), None, Some(&field.id));
            }
        }
        for block in sheet.sheet_symbols() {
            let size = sheet.sheet_symbol_size(block);
            let far = Point { x_nm: block.at.x_nm.saturating_add(size.x_nm), y_nm: block.at.y_nm.saturating_add(size.y_nm) };
            let id: Arc<str> = format!("sheet-symbol-{}", block.id).into();
            scene.add(Kind::SheetSymbol, &id, Extent { min: block.at, max: far }, None, None);
            // The child's name sits above the box and is shortened to its width.
            let name = Point { x_nm: block.at.x_nm, y_nm: block.at.y_nm.saturating_sub(TITLE_GAP_NM) };
            let mut title = text_box(name, sheet.child_name(block), GRID_NM, 0, TextAlign::Start, VerticalAlign::Bottom);
            title.max.x_nm = title.max.x_nm.min(far.x_nm);
            scene.add(Kind::SheetSymbol, &id, title, None, None);
        }
        for wire in sheet.wires() {
            scene.add_path(Kind::Wire, &wire.id(), &sheet.wire_path(wire), 0);
        }
        for bus in sheet.buses() {
            scene.add_path(Kind::Bus, &bus.object_id(), &bus.points, 0);
        }
        for entry in sheet.bus_entries() {
            scene.add_path(Kind::Bus, &entry.object_id(), &[entry.at, entry.wire_end()], 0);
        }
        for label in sheet.net_labels() {
            let mut shown = label.clone();
            shown.name = sheet.resolved_net_name(&label.name).into_owned();
            for [min, max] in crate::wire::cleanup::label_extents(&shown) {
                scene.add(Kind::NetLabel, &label.object_id().into(), Extent { min, max }, None, None);
            }
        }
        for label in sheet.hierarchical_labels() {
            scene.add(
                Kind::HierarchicalLabel,
                &format!("label-{}", label.id).into(),
                hierarchical_box(label, &sheet.resolved_net_name(&label.name)),
                None,
                None,
            );
        }
        for note in sheet.texts() {
            let id: Arc<str> = note.object_id().into();
            let note = note.resolved(sheet);
            let (rotation, align) = note.drawn();
            for (at, line) in note.lines() {
                scene.add(Kind::Text, &id, text_box(at, line, note.height_nm, rotation, align, VerticalAlign::Center), None, None);
            }
        }
        // Only the outline counts, so text inside a drawn frame is clear.
        for drawing in sheet.graphics() {
            let graphic = drawing.graphic();
            let first = scene.obstacles.len();
            for mut path in graphic.paths() {
                if graphic.closed() && path.first() != path.last() {
                    path.extend(path.first().copied());
                }
                scene.add_path(Kind::Drawing, &drawing.object_id(), &path, drawing.stroke_width_nm);
            }
            if drawing.pattern_period_nm().is_some() {
                scene.obstacles[first..].iter_mut().for_each(|obstacle| obstacle.pattern = Some(drawing));
            }
        }
        scene
    }

    /// Indices of the live obstacles that text of `owner`'s `field` would cover at `area`, in
    /// index order without repeats. The text never covers itself.
    fn covered(&self, owner: &str, field: &str, area: &Extent) -> Vec<usize> {
        let mut near: Vec<usize> = match cells(area) {
            Some(cells) => cells.filter_map(|cell| self.cells.get(&cell)).flatten().chain(&self.large).copied().collect(),
            None => (0..self.obstacles.len()).collect(),
        };
        near.sort_unstable();
        near.dedup();
        // Working out a drawing's dashes walks its whole outline, so do it once for all its legs.
        let mut dashes: BTreeMap<*const SheetGraphic, bool> = BTreeMap::new();
        near.retain(|&index| {
            let obstacle = &self.obstacles[index];
            obstacle.live
                && !(obstacle.field.as_deref() == Some(field) && &*obstacle.id == owner)
                && obstacle.covered_by(area)
                && obstacle
                    .pattern
                    .is_none_or(|drawing| *dashes.entry(std::ptr::from_ref(drawing)).or_insert_with(|| obstacle.dashes_covered_by(area)))
        });
        near
    }

    /// Put `owner`'s `field` at `area` for the texts handled after it.
    fn move_field(&mut self, owner: &str, field: &str, area: Extent) {
        if let Some(old) = self.obstacles.iter_mut().find(|o| o.live && o.field.as_deref() == Some(field) && &*o.id == owner) {
            old.live = false;
        }
        self.add(Kind::Field, &owner.into(), area, None, Some(field));
    }
}

/// The `[min, max]` of everything drawn on the addressed sheet except notes, whose strokes can be
/// measured exactly, with fields, labels and titles at their estimated width (see [`text_width`]).
/// `None` when nothing else is drawn.
pub(crate) fn drawn_extent(sheet: &Project) -> Option<[Point; 2]> {
    let all = bound(
        Scene::new(sheet)
            .obstacles
            .iter()
            .filter(|obstacle| !matches!(obstacle.kind, Kind::Text))
            .flat_map(|obstacle| [obstacle.extent.min, obstacle.extent.max]),
    )?;
    Some([all.min, all.max])
}

/// The box a hierarchical label's marker and name occupy: one and a half grid steps of marker,
/// then `name`, its name as shown on the sheet, along its orientation.
fn hierarchical_box(label: &crate::hierarchy::Label, name: &str) -> Extent {
    use super::PinOrientation::{Down, Left, Right, Up};
    let reach = text_width(name, GRID_NM).saturating_add(GRID_NM * 3 / 2);
    let half = GRID_NM / 2;
    let [a, b] = match label.orientation() {
        Right => [(0, -half), (reach, half)],
        Left => [(-reach, -half), (0, half)],
        Up => [(-half, -reach), (half, 0)],
        Down => [(-half, 0), (half, reach)],
    };
    let at = |(x, y): (i64, i64)| Point { x_nm: label.at.x_nm.saturating_add(x), y_nm: label.at.y_nm.saturating_add(y) };
    Extent { min: at(a), max: at(b) }
}

/// A placed unit's drawn fields, as the canvas has them: variables are replaced by their values.
fn drawn(sheet: &Project, symbol: &SymbolPlacement) -> Vec<Drawn> {
    sheet.component(symbol).map_or_else(Vec::new, |part| {
        fields::drawn_resolved(sheet, symbol, &symbol.display_reference(part.reference()), &part.display_value(), &part.metadata)
    })
}

/// The estimated box of a drawn field on the sheet.
fn field_box(center: Point, field: &Drawn) -> Extent {
    let at = Point { x_nm: center.x_nm.saturating_add(field.offset.x_nm), y_nm: center.y_nm.saturating_add(field.offset.y_nm) };
    text_box(at, &field.text, field.layout.height_nm, field.layout.rotation, field.align, field.vertical_align)
}

/// A side of the body that text can sit on, as seen on the sheet.
#[derive(Clone, Copy)]
enum Side {
    Above,
    Below,
    Left,
    Right,
}

/// Candidate text centres in order of preference, with the alignment that keeps the text clear
/// of the body when it later grows. The sides follow automatic placement: the reference goes
/// above and the value below a horizontal body, and both beside a vertical one. On each side the
/// rows run outward, and each row tries the middle before its ends.
fn candidates(reference: bool, vertical: bool, body: &Extent, size: Point) -> impl Iterator<Item = (Point, TextAlign)> {
    let sides = match (reference, vertical) {
        (true, false) => [Side::Above, Side::Right, Side::Left, Side::Below],
        (false, false) => [Side::Below, Side::Right, Side::Left, Side::Above],
        (true, true) => [Side::Right, Side::Left, Side::Above, Side::Below],
        (false, true) => [Side::Right, Side::Left, Side::Below, Side::Above],
    };
    let body = *body;
    let middle = Point { x_nm: (body.min.x_nm + body.max.x_nm) / 2, y_nm: (body.min.y_nm + body.max.y_nm) / 2 };
    let (half_w, half_h) = (size.x_nm / 2, size.y_nm / 2);
    // Beside a vertical body the reference prefers the upper row and the value the lower one.
    let first = if reference { -1 } else { 1 };
    sides.into_iter().flat_map(move |side| {
        (0..ROWS).flat_map(move |row| {
            let spots: [(Point, TextAlign); 3] = match side {
                Side::Above | Side::Below => {
                    let out = GAP_NM + half_h + row * ROW_NM;
                    let y_nm = if matches!(side, Side::Above) { body.min.y_nm - out } else { body.max.y_nm + out };
                    [
                        (Point { x_nm: middle.x_nm, y_nm }, TextAlign::Middle),
                        (Point { x_nm: middle.x_nm + GAP_NM + half_w, y_nm }, TextAlign::Start),
                        (Point { x_nm: middle.x_nm - GAP_NM - half_w, y_nm }, TextAlign::End),
                    ]
                }
                Side::Left | Side::Right => {
                    let (x_nm, align) = if matches!(side, Side::Left) {
                        (body.min.x_nm - GAP_NM - half_w, TextAlign::End)
                    } else {
                        (body.max.x_nm + GAP_NM + half_w, TextAlign::Start)
                    };
                    let step = row * ROW_NM + ROW_NM / 2;
                    let at = |y: i64| (Point { x_nm, y_nm: middle.y_nm + y }, align);
                    [at(first * step), at(-first * step), at(first * row * ROW_NM)]
                }
            };
            spots
        })
    })
}

/// The layout that draws `text` centred on `center`, or `None` when the offset would leave the
/// allowed range. Upright text is anchored at the end facing the body; turned text at its middle.
fn layout_at(symbol: &SymbolPlacement, text: &str, layout: &Layout, center: Point, align: TextAlign) -> Option<Layout> {
    let align = if layout.rotation == 0 { align } else { TextAlign::Middle };
    let half = text_width(text, layout.height_nm) / 2;
    let x = match align {
        TextAlign::Start => center.x_nm - half,
        TextAlign::Middle => center.x_nm,
        TextAlign::End => center.x_nm + half,
    };
    let (x_nm, y_nm) = unplace(x - symbol.position.x_nm, center.y_nm - symbol.position.y_nm, symbol.turns(), symbol.is_mirrored());
    let valid = |at: i64| at.unsigned_abs() <= MAX_CENTER_NM.unsigned_abs();
    (valid(x_nm) && valid(y_nm)).then(|| Layout { offset: Some(Point { x_nm, y_nm }), align, ..layout.clone() })
}

/// An object a field covers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct Cover {
    kind: Kind,
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    field: Option<String>,
}

/// One reported field: where its text is anchored on the sheet, and where it goes or what it covers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
struct Entry {
    symbol: String,
    field: String,
    at: Point,
    #[serde(skip_serializing_if = "Option::is_none")]
    to: Option<Point>,
    /// At most [`MAX_COVERS`] of the objects the text covers where it is.
    covers: Vec<Cover>,
    covers_count: usize,
}

/// A planned placement: new layouts by symbol index on the sheet, and the bounded report.
struct Plan {
    layouts: BTreeMap<usize, BTreeMap<String, Layout>>,
    report: Value,
}

impl Project {
    /// Plan where the reference and value text of `symbols` (indices on this sheet) goes. Symbols
    /// are handled in ascending ID order and each text sees those already moved, so the result
    /// does not depend on request order. Hidden and empty fields are not drawn and not considered;
    /// text with a saved offset is left alone unless `include_moved`.
    fn plan_fields(&self, symbols: &[usize], include_moved: bool) -> Plan {
        let mut scene = Scene::new(self);
        let mut order = symbols.to_vec();
        order.sort_unstable_by_key(|&index| self.symbols()[index].ordinal);
        let mut plan = Plan { layouts: BTreeMap::new(), report: Value::Null };
        let (mut moved, mut blocked) = (Vec::new(), Vec::new());
        let (mut checked, mut moved_count, mut blocked_count, mut kept_count) = (0usize, 0usize, 0usize, 0usize);
        for index in order {
            let symbol = &self.symbols()[index];
            let id = symbol.id();
            let body = fields::field_body_bounds(symbol);
            let [min, max] = body.map(|p| Point { x_nm: symbol.position.x_nm + p.x_nm, y_nm: symbol.position.y_nm + p.y_nm });
            let body = Extent { min, max };
            for field in drawn(self, symbol).into_iter().filter(|field| field.index < 2) {
                checked += 1;
                let now = field_box(symbol.position, &field);
                let covered = scene.covered(&id, &field.id, &now);
                if covered.is_empty() {
                    continue;
                }
                if field.layout.offset.is_some() && !include_moved {
                    kept_count += 1;
                    continue;
                }
                let mut covers = covers(&scene, &covered);
                let covers_count = covers.len();
                covers.truncate(MAX_COVERS);
                let mut entry = Entry {
                    symbol: id.clone(),
                    field: field.id.clone(),
                    at: Point { x_nm: symbol.position.x_nm + field.offset.x_nm, y_nm: symbol.position.y_nm + field.offset.y_nm },
                    to: None,
                    covers,
                    covers_count,
                };
                let size = Point { x_nm: now.max.x_nm - now.min.x_nm, y_nm: now.max.y_nm - now.min.y_nm };
                let spot = candidates(field.index == 0, fields::side_fields(symbol), &body, size).find_map(|(center, align)| {
                    let layout = layout_at(symbol, &field.text, &field.layout, center, align)?;
                    let offset = layout.offset?;
                    let (x, y) = place(offset.x_nm, offset.y_nm, symbol.turns(), symbol.is_mirrored());
                    let next = Drawn {
                        offset: Point { x_nm: x, y_nm: y },
                        align: layout.align,
                        vertical_align: VerticalAlign::Center,
                        layout,
                        ..field.clone()
                    };
                    let area = field_box(symbol.position, &next);
                    scene.covered(&id, &field.id, &area).is_empty().then_some((next, area))
                });
                let Some((next, area)) = spot else {
                    blocked_count += 1;
                    if blocked.len() < MAX_LISTED {
                        blocked.push(entry);
                    }
                    continue;
                };
                scene.move_field(&id, &field.id, area);
                entry.to = Some(Point { x_nm: symbol.position.x_nm + next.offset.x_nm, y_nm: symbol.position.y_nm + next.offset.y_nm });
                plan.layouts.entry(index).or_default().insert(field.id, next.layout);
                moved_count += 1;
                if moved.len() < MAX_LISTED {
                    moved.push(entry);
                }
            }
        }
        plan.report = json!({
            "checked_count": checked,
            "moved": moved,
            "moved_count": moved_count,
            "blocked": blocked,
            "blocked_count": blocked_count,
            "kept_count": kept_count,
        });
        plan
    }

    /// Read the `symbols` parameter as indices on this sheet; every symbol when it is omitted.
    ///
    /// # Errors
    /// A symbol that is unknown, on another sheet or listed twice refuses the request.
    fn field_symbols(&self, params: &Value) -> Result<Vec<usize>, CommandError> {
        let Some(list) = params.get("symbols").and_then(Value::as_array) else { return Ok((0..self.symbols().len()).collect()) };
        let ids: BTreeSet<u64> = list
            .iter()
            .map(|id| id.as_str().and_then(|id| super::wiring::parse_id(id, "symbol-")))
            .collect::<Option<_>>()
            .ok_or_else(|| CommandError::InvalidParams("symbols must be symbol IDs".into()))?;
        if ids.len() != list.len() {
            return Err(CommandError::InvalidParams("list each symbol once".into()));
        }
        ids.into_iter()
            .map(|id| match self.symbol_index(id) {
                Some(index) => Ok(index),
                None if self.all_symbols().any(|symbol| symbol.ordinal == id) => {
                    Err(CommandError::InvalidParams(format!("symbol-{id} is on another sheet; place the fields of one sheet at a time")))
                }
                None => Err(CommandError::NotFound(format!("unknown symbol symbol-{id}"))),
            })
            .collect()
    }

    /// The plan for one request on this sheet.
    fn field_plan(&self, params: &Value) -> Result<Plan, CommandError> {
        let include_moved = params.get("include_moved").and_then(Value::as_bool).unwrap_or(false);
        Ok(self.plan_fields(&self.field_symbols(params)?, include_moved))
    }
}

/// The distinct objects behind a list of covered obstacles; a wire counts once for all its legs.
fn covers(scene: &Scene, covered: &[usize]) -> Vec<Cover> {
    let objects: BTreeSet<_> = covered.iter().map(|&index| &scene.obstacles[index]).map(|o| (o.kind, &*o.id, o.field.as_deref())).collect();
    objects.into_iter().map(|(kind, id, field)| Cover { kind, id: id.to_owned(), field: field.map(Into::into) }).collect()
}

impl Session {
    /// Move overlapping reference and value text on one sheet to clear spots as one undo step, or
    /// preview it with `dry_run`. The reply holds the plan's report under `field_placement` with
    /// the revision. The edit runs in a disposable transaction and the whole candidate is checked
    /// with the native encoder, so a refusal, a dry run or a request that moves nothing leaves
    /// the project, revision and history unchanged.
    pub(crate) fn place_fields(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.authorize_command(PLACE_FIELDS)?;
        self.refuse_stale(PLACE_FIELDS, params)?;
        self.validate_project_command(PLACE_FIELDS, params)?;
        self.check_revision(params)?;
        let project = self.open_project()?;
        let target = project.resolve_sheet(params.get("sheet").and_then(Value::as_str))?;
        let sheet = project.for_sheet(target).ok_or_else(|| CommandError::NotFound("unknown sheet ID".into()))?;
        let plan = sheet.field_plan(params)?;
        let dry_run = params["dry_run"].as_bool() == Some(true);
        if !dry_run && !plan.layouts.is_empty() {
            let mut transaction = Self {
                project: self.project.clone(),
                libraries: self.libraries.clone(),
                revision: self.revision,
                history_root_revision: self.history_root_revision,
                ..Self::default()
            };
            transaction.apply_to_sheet(PLACE_FIELDS, params)?;
            let candidate = self.retain_allocation_watermark(Arc::new(transaction.open_project()?.clone()));
            crate::persistence::encode_documents(candidate.clone()).map_err(CommandError::InvalidParams)?;
            self.publish_change(candidate, transaction.revision);
            self.report_committed(PLACE_FIELDS, params);
        }
        let mut reply = json!({"revision": self.revision, "field_placement": plan.report});
        if dry_run {
            reply["dry_run"] = json!(true);
        }
        Ok(reply)
    }

    /// The edit itself, run on a sheet projection inside [`Self::place_fields`]'s transaction:
    /// plan again on the same snapshot, which gives the same placement, and save the layouts.
    pub(crate) fn place_fields_edit(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let plan = project.field_plan(params)?;
        if plan.layouts.is_empty() {
            return Ok(());
        }
        let mut project = project.clone();
        let symbols = Arc::make_mut(&mut project.sheet_mut().symbols);
        for (index, layouts) in plan.layouts {
            symbols[index].field_layout.extend(layouts);
        }
        self.change(project)
    }
}

#[cfg(test)]
mod tests;
