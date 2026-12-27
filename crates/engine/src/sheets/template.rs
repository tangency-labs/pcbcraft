//! Sheet templates: the border, zone markers and title block drawn on a sheet's paper.
//!
//! A template is a library item addressed by library, name and revision. One template fits every
//! paper size: its border follows the paper, and its lines and texts are placed relative to a
//! paper corner. Texts may hold parameter references such as `@sheet.Title`, resolved for each
//! sheet. On a sheet the frame is drawn behind everything and cannot be selected.
//!
//! Only the templates bundled with the app exist so far; sheets refer to them by revision and a
//! revision's content never changes. The Default template's title block is ported from Coline
//! (`crates/sheet/src/template.rs`, MIT OR Apache-2.0) with its Y axis flipped; see
//! `ATTRIBUTION.md`. Zone markers are new.

use std::fmt;
use std::ops::Range;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::page::Page;
use crate::parameters::Resolved;
use crate::schematic::Point;

/// The schema every template document declares.
pub const SCHEMA: &str = "pcbcraft-sheet-template/1";
/// The most lines, rectangles and texts one template holds.
const MAX_ITEMS: usize = 1000;
/// The longest text, title or description, in bytes.
const MAX_TEXT: usize = 1000;
/// Item offsets stay within the longest paper side.
const MAX_OFFSET_NM: i64 = 1_189_000_000;
/// The border and zone band together stay within this distance of the paper's edge.
const MAX_MARGIN_NM: i64 = 50_000_000;
/// Zones are at least this wide, so even A0 has a bounded number of markers.
const MIN_PITCH_NM: i64 = 10_000_000;
/// Text sizes are positive and at most this large.
const MAX_TEXT_SIZE_NM: i64 = 50_000_000;
/// Zone rows are lettered without I and O, which read like 1 and 0 (ISO 5457).
const ROW_LETTERS: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ";
/// A title-block text too wide for its room prints no smaller than this share of its size, in
/// percent, before it is shortened.
const MIN_FIT_PERCENT: i64 = 60;
/// Nor smaller than this, unless the template's own size is smaller.
const MIN_FIT_NM: i64 = 1_000_000;

/// The bundled template documents, parsed once by [`bundled`].
const BUNDLED: &[&str] = &[include_str!("../../../../libraries/basic-frames/templates/default.r1.json")];

/// The address a sheet stores for its template.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TemplateRef {
    /// The library's identity, such as `basic-frames`.
    pub library: String,
    /// The template's name within the library, such as `default`.
    pub name: String,
    /// The pinned revision, from 1.
    pub revision: u32,
}

impl TemplateRef {
    /// The bundled template this names, or `None` when there is no such template revision.
    pub fn resolve(&self) -> Option<&'static Template> {
        bundled().iter().find(|template| template.library == self.library && template.name == self.name && template.revision == self.revision)
    }
}

impl fmt::Display for TemplateRef {
    /// `library/name` and the revision, as in messages: `basic-frames/default r1`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{} r{}", self.library, self.name, self.revision)
    }
}

/// The paper corner an item is placed from. Offsets use the sheet's axes, so Y points down and
/// items in a bottom corner have negative Y offsets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Anchor {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

/// Which part of a text sits on its anchor point; the anchor is at mid height.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Align {
    Left,
    Center,
    Right,
}

/// How a frame text is drawn: a field label or the value it shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextStyle {
    /// Small, quiet captions such as `Drawn by` and zone markers.
    Label,
    /// The values the title block shows.
    Value,
}

/// The border run inside the paper's edge, with an optional band of zone markers inside it.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Border {
    /// Distance from the paper's edge to the border, in nanometres.
    inset_nm: i64,
    /// Zone markers, numbered across and lettered down.
    #[serde(default)]
    zones: Option<Zones>,
}

/// A band inside the border divided into equal zones about `pitch_nm` long on every side.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
struct Zones {
    /// The band's width; a second border runs this far inside the first.
    band_nm: i64,
    /// The preferred zone length; each side gets the nearest whole number of equal zones.
    pitch_nm: i64,
    /// Text size of the zone markers.
    size_nm: i64,
}

/// One drawn item, placed from a paper corner.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Item {
    /// A straight line between two offsets.
    Line { anchor: Anchor, from_nm: [i64; 2], to_nm: [i64; 2] },
    /// An outline from its top-left offset, with positive width and height.
    Rect { anchor: Anchor, at_nm: [i64; 2], size_nm: [i64; 2] },
    /// One line of text whose references are resolved for each sheet.
    Text { anchor: Anchor, at_nm: [i64; 2], size_nm: i64, align: Align, style: TextStyle, text: String },
}

/// A template document, as bundled in `libraries/basic-frames/templates`. Construct one with
/// [`parse`], which checks every field.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    schema: String,
    library: String,
    name: String,
    revision: u32,
    title: String,
    description: String,
    border: Border,
    items: Vec<Item>,
}

/// A template's border, zones, lines and resolved texts on one sheet's paper, in sheet
/// coordinates.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Frame {
    /// Straight lines; rectangles arrive as their four edges.
    pub lines: Vec<[Point; 2]>,
    /// Texts with references already resolved.
    pub texts: Vec<FrameText>,
}

/// One text of a [`Frame`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FrameText {
    /// The anchor point; the text's mid height sits on it.
    pub at: Point,
    /// Text size in nanometres, measured like component field text.
    pub size_nm: i64,
    /// Which part of the text sits on `at`.
    pub align: Align,
    /// Label or value.
    pub style: TextStyle,
    /// What to draw.
    pub text: String,
    /// Byte ranges of `text` that are unresolved references, drawn as typed and marked.
    pub unknown: Vec<Range<usize>>,
    /// How wide the text may print before it reaches a ruled line or the next text on its row,
    /// keeping a gap of half its size; see [`FrameText::fit`]. `None` for zone markers and texts
    /// with nothing beside them.
    pub room_nm: Option<i64>,
}

/// A frame text sized and shortened to fit its room, from [`FrameText::fit`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fitted {
    /// The size to print at, at most the template's size.
    pub size_nm: i64,
    /// What to print.
    pub text: String,
    /// Whether `text` was shortened, and so is to print as literal characters: markup in the
    /// original is reduced to its visible characters, and lines too wide end with the ellipsis.
    pub shortened: bool,
}

impl FrameText {
    /// Fit the text into [`Self::room_nm`], with `measure(size_nm, text, literal)` giving the
    /// printed width in nanometres in the caller's font: of `text` as typed when `literal` is
    /// false, or of its characters without reading markup when true, as a shortened text prints.
    /// Either is the width of the widest printed line, so line breaks and empty lines take no room.
    ///
    /// A text that fits, or that has no room, keeps its size and characters. A wider text prints
    /// smaller, down to 60 % of its size or 1 mm, whichever is larger but no larger than its size.
    /// A text still too wide at that size is shortened line by line: lines that fit stay whole,
    /// and each wider line keeps as many leading characters as fit followed by `ellipsis`, without
    /// trailing spaces before it; when not even one character fits, the ellipsis alone. Empty
    /// lines after the last printed one are dropped. Errors from `measure` are returned unchanged.
    pub fn fit<E>(&self, ellipsis: &str, mut measure: impl FnMut(i64, &str, bool) -> Result<i64, E>) -> Result<Fitted, E> {
        let kept = |size_nm| Fitted { size_nm, text: self.text.clone(), shortened: false };
        let Some(room) = self.room_nm else { return Ok(kept(self.size_nm)) };
        let mut size = self.size_nm;
        let floor = (self.size_nm * MIN_FIT_PERCENT / 100).max(MIN_FIT_NM).min(self.size_nm);
        // Measured widths need not scale exactly with size, as they are rounded up, so a size
        // just over the room takes another, smaller step.
        for _ in 0..3 {
            let width = measure(size, &self.text, false)?;
            if width <= room {
                return Ok(kept(size));
            }
            if size == floor {
                break;
            }
            size = ((i128::from(size) * i128::from(room) / i128::from(width)) as i64).min(size - 1).max(floor);
        }
        let plain: String = if pcbcraft_text::has_markup(&self.text) {
            pcbcraft_text::runs(&self.text).iter().map(|run| run.text).collect()
        } else {
            self.text.clone()
        };
        let mut lines = Vec::new();
        for line in plain.lines() {
            lines.push(if measure(floor, line, true)? <= room {
                line.to_owned()
            } else {
                shorten_line(line, ellipsis, |text| measure(floor, text, true).map(|width| width <= room))?
            });
        }
        while lines.last().is_some_and(String::is_empty) {
            lines.pop();
        }
        Ok(Fitted { size_nm: floor, text: lines.join("\n"), shortened: true })
    }
}

/// `line`'s most leading characters for which `fits` holds with `ellipsis` after them, trailing
/// spaces before the ellipsis dropped; the ellipsis alone when not even one character fits.
/// `fits` must hold for a prefix whenever it holds for a longer one.
fn shorten_line<E>(line: &str, ellipsis: &str, mut fits: impl FnMut(&str) -> Result<bool, E>) -> Result<String, E> {
    let ends: Vec<usize> = line.char_indices().map(|(at, _)| at).collect();
    let shortened = |count: usize| format!("{}{ellipsis}", line[..ends.get(count).copied().unwrap_or(line.len())].trim_end());
    // The most leading characters that fit with the ellipsis; widths grow with the count.
    let (mut fitting, mut too_many) = (0, ends.len());
    while too_many - fitting > 1 {
        let middle = fitting + (too_many - fitting) / 2;
        if fits(&shortened(middle))? {
            fitting = middle;
        } else {
            too_many = middle;
        }
    }
    Ok(shortened(fitting))
}

/// Read and check a template document. Errors name the first problem found.
pub fn parse(text: &str) -> Result<Template, String> {
    let template: Template = serde_json::from_str(text).map_err(|error| error.to_string())?;
    template.validate()?;
    Ok(template)
}

/// Every bundled template, in library and name order. A bundled document that fails [`parse`]
/// is left out rather than stopping the app; tests check that every one parses.
pub fn bundled() -> &'static [Template] {
    static ALL: OnceLock<Vec<Template>> = OnceLock::new();
    ALL.get_or_init(|| {
        let mut all: Vec<_> = BUNDLED.iter().filter_map(|text| parse(text).ok()).collect();
        all.sort_by(|a, b| (&a.library, &a.name, a.revision).cmp(&(&b.library, &b.name, b.revision)));
        all
    })
}

/// The template new sheets start with: `basic-frames/default` revision 1. `None` only if that
/// bundled document failed to parse, in which case new sheets get a plain border.
pub fn default_template() -> Option<&'static Template> {
    TemplateRef { library: "basic-frames".into(), name: "default".into(), revision: 1 }.resolve()
}

/// Whether `id` is a usable library or template name: a lowercase letter followed by up to 63
/// lowercase letters, digits and `-`.
fn valid_id(id: &str) -> bool {
    id.len() <= 64
        && id.starts_with(|c: char| c.is_ascii_lowercase())
        && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

impl Template {
    /// The address sheets store for this template.
    pub fn reference(&self) -> TemplateRef {
        TemplateRef { library: self.library.clone(), name: self.name.clone(), revision: self.revision }
    }

    /// The name shown in the interface, such as `Default`.
    pub fn title(&self) -> &str {
        &self.title
    }

    /// What the template is for.
    pub fn description(&self) -> &str {
        &self.description
    }

    /// The listing shape used by `template.list`.
    pub(crate) fn summary(&self) -> Value {
        json!({"library":self.library,"name":self.name,"revision":self.revision,"title":self.title,"description":self.description})
    }

    /// Check every field: the schema, identities, the border and zone sizes and each item's
    /// offsets, sizes and text length.
    fn validate(&self) -> Result<(), String> {
        if self.schema != SCHEMA {
            return Err(format!("schema must be {SCHEMA}"));
        }
        if !valid_id(&self.library) || !valid_id(&self.name) {
            return Err("library and name use 1 to 64 lowercase letters, digits and -, starting with a letter".into());
        }
        if self.revision == 0 {
            return Err("revision starts at 1".into());
        }
        if self.title.trim().is_empty() || self.title.len() > 200 || self.description.len() > MAX_TEXT {
            return Err("the title needs 1 to 200 bytes and the description at most 1000".into());
        }
        let band = self.border.zones.as_ref().map_or(0, |zones| zones.band_nm);
        if self.border.inset_nm < 0 || band < 0 || self.border.inset_nm + band > MAX_MARGIN_NM {
            return Err("the border and its zone band stay within 50 mm of the paper's edge".into());
        }
        if let Some(zones) = &self.border.zones
            && (zones.band_nm == 0 || zones.pitch_nm < MIN_PITCH_NM || !(1..=zones.band_nm).contains(&zones.size_nm))
        {
            return Err("zones need a band, a pitch of at least 10 mm and a text size within the band".into());
        }
        if self.items.len() > MAX_ITEMS {
            return Err(format!("a template holds at most {MAX_ITEMS} items"));
        }
        let offset = |p: &[i64; 2]| p.iter().all(|v| v.abs() <= MAX_OFFSET_NM);
        for item in &self.items {
            let ok = match item {
                Item::Line { from_nm, to_nm, .. } => offset(from_nm) && offset(to_nm),
                Item::Rect { at_nm, size_nm, .. } => offset(at_nm) && size_nm.iter().all(|v| (1..=MAX_OFFSET_NM).contains(v)),
                Item::Text { at_nm, size_nm, text, .. } => {
                    offset(at_nm) && (1..=MAX_TEXT_SIZE_NM).contains(size_nm) && !text.is_empty() && text.len() <= MAX_TEXT
                }
            };
            if !ok {
                return Err("items need offsets within 1189 mm, rectangles a positive size, and texts 1 to 1000 bytes with a size up to 50 mm".into());
            }
        }
        Ok(())
    }

    /// The frame on `page`'s paper. `resolve` replaces the references of each item text.
    pub fn frame(&self, page: Page, resolve: &dyn Fn(&str) -> Resolved) -> Frame {
        let mut frame = Frame::default();
        let [min, max] = page.corners();
        let inset = self.border.inset_nm;
        let outer = [Point { x_nm: min.x_nm + inset, y_nm: min.y_nm + inset }, Point { x_nm: max.x_nm - inset, y_nm: max.y_nm - inset }];
        frame.lines.extend(edges(outer));
        if let Some(zones) = &self.border.zones {
            add_zones(&mut frame, outer, zones);
        }
        // Zone markers are centred in their zones and keep their size; item texts get a room.
        let items = frame.texts.len();
        for item in &self.items {
            match item {
                Item::Line { anchor, from_nm, to_nm } => frame.lines.push([place(page, *anchor, *from_nm), place(page, *anchor, *to_nm)]),
                Item::Rect { anchor, at_nm, size_nm } => {
                    let a = place(page, *anchor, *at_nm);
                    frame.lines.extend(edges([a, Point { x_nm: a.x_nm + size_nm[0], y_nm: a.y_nm + size_nm[1] }]));
                }
                Item::Text { anchor, at_nm, size_nm, align, style, text } => {
                    let resolved = resolve(text);
                    frame.texts.push(FrameText {
                        at: place(page, *anchor, *at_nm),
                        size_nm: *size_nm,
                        align: *align,
                        style: *style,
                        text: resolved.text,
                        unknown: resolved.unknown_spans,
                        room_nm: None,
                    });
                }
            }
        }
        let rooms: Vec<_> = (items..frame.texts.len()).map(|index| room(&frame, index)).collect();
        for (text, room) in frame.texts[items..].iter_mut().zip(rooms) {
            text.room_nm = room;
        }
        frame
    }

    /// The zone of `page` that holds `at`, divided as the markers in the border show. None when
    /// the template has no zones or the point lies outside its border.
    pub(crate) fn zone(&self, page: Page, at: Point) -> Option<Zone> {
        let zones = self.border.zones.as_ref()?;
        let [min, max] = page.corners();
        let inset = self.border.inset_nm;
        let along = |at: i64, min: i64, max: i64| {
            let (start, length) = (min + inset, max - min - 2 * inset);
            let count = zone_count(length, zones.pitch_nm);
            (length > 0 && (0..=length).contains(&(at - start))).then(|| (1..count).take_while(|i| start + length * i / count <= at).count())
        };
        Some(Zone { row: along(at.y_nm, min.y_nm, max.y_nm)?, column: along(at.x_nm, min.x_nm, max.x_nm)? })
    }

    /// The area the title block and other items cover on `page`, as top-left and bottom-right
    /// corners, so an adopted drawing can avoid it. Text extents are estimated generously.
    /// `None` for a template with only a border.
    pub(crate) fn items_bounds(&self, page: Page) -> Option<[Point; 2]> {
        let mut bounds: Option<[Point; 2]> = None;
        let mut add = |p: Point| {
            let [min, max] = bounds.get_or_insert([p, p]);
            *min = Point { x_nm: min.x_nm.min(p.x_nm), y_nm: min.y_nm.min(p.y_nm) };
            *max = Point { x_nm: max.x_nm.max(p.x_nm), y_nm: max.y_nm.max(p.y_nm) };
        };
        for item in &self.items {
            match item {
                Item::Line { anchor, from_nm, to_nm } => [from_nm, to_nm].into_iter().for_each(|p| add(place(page, *anchor, *p))),
                Item::Rect { anchor, at_nm, size_nm } => {
                    let a = place(page, *anchor, *at_nm);
                    add(a);
                    add(Point { x_nm: a.x_nm + size_nm[0], y_nm: a.y_nm + size_nm[1] });
                }
                Item::Text { anchor, at_nm, size_nm, .. } => {
                    let a = place(page, *anchor, *at_nm);
                    add(Point { x_nm: a.x_nm, y_nm: a.y_nm - size_nm });
                    add(Point { x_nm: a.x_nm, y_nm: a.y_nm + size_nm });
                }
            }
        }
        bounds
    }
}

/// The room of `frame.texts[index]`: the distance from its anchor to the nearest obstacle on the
/// side or sides it extends to, less a gap of half its size, and never negative. Obstacles are
/// the frame lines that cross the text's mid height, other than horizontal ones, and the anchors
/// of other texts on its row (within half the larger size) that start, for a left-aligned text,
/// or end, for a right-aligned one, beyond it. A centred text gets twice the nearer side. `None`
/// when a side the text extends to has no obstacle.
fn room(frame: &Frame, index: usize) -> Option<i64> {
    let text = &frame.texts[index];
    let Point { x_nm: x, y_nm: y } = text.at;
    let crossings = frame.lines.iter().filter_map(|&[a, b]| {
        let (low, high) = (a.y_nm.min(b.y_nm), a.y_nm.max(b.y_nm));
        (low < high && (low..=high).contains(&y))
            .then(|| a.x_nm + (i128::from(b.x_nm - a.x_nm) * i128::from(y - a.y_nm) / i128::from(b.y_nm - a.y_nm)) as i64)
    });
    let row = frame
        .texts
        .iter()
        .enumerate()
        .filter(|&(other, neighbour)| other != index && (neighbour.at.y_nm - y).abs() * 2 < neighbour.size_nm.max(text.size_nm));
    let starts = row.clone().filter(|(_, neighbour)| neighbour.align == Align::Left).map(|(_, neighbour)| neighbour.at.x_nm);
    let ends = row.filter(|(_, neighbour)| neighbour.align == Align::Right).map(|(_, neighbour)| neighbour.at.x_nm);
    let right = || crossings.clone().chain(starts.clone()).filter(|&at| at > x).map(|at| at - x).min();
    let left = || crossings.clone().chain(ends.clone()).filter(|&at| at < x).map(|at| x - at).min();
    let gap = text.size_nm / 2;
    let room = match text.align {
        Align::Left => right()? - gap,
        Align::Right => left()? - gap,
        Align::Center => 2 * (right()?.min(left()?) - gap),
    };
    Some(room.max(0))
}

/// An item offset from `anchor`'s paper corner, in sheet coordinates.
fn place(page: Page, anchor: Anchor, offset: [i64; 2]) -> Point {
    let [min, max] = page.corners();
    let x = match anchor {
        Anchor::TopLeft | Anchor::BottomLeft => min.x_nm,
        Anchor::TopRight | Anchor::BottomRight => max.x_nm,
    };
    let y = match anchor {
        Anchor::TopLeft | Anchor::TopRight => min.y_nm,
        Anchor::BottomLeft | Anchor::BottomRight => max.y_nm,
    };
    Point { x_nm: x + offset[0], y_nm: y + offset[1] }
}

/// The four edges of the rectangle between two opposite corners.
pub(crate) fn edges([a, b]: [Point; 2]) -> [[Point; 2]; 4] {
    let (tr, bl) = (Point { x_nm: b.x_nm, y_nm: a.y_nm }, Point { x_nm: a.x_nm, y_nm: b.y_nm });
    [[a, tr], [tr, b], [b, bl], [bl, a]]
}

/// The zone band inside `outer`: a second border, a tick between neighbouring zones and a
/// marker centred in each zone, numbered from 1 at the left and lettered from A at the top, on
/// both opposite sides.
fn add_zones(frame: &mut Frame, outer: [Point; 2], zones: &Zones) {
    let [min, max] = outer;
    let band = zones.band_nm;
    frame.lines.extend(edges([Point { x_nm: min.x_nm + band, y_nm: min.y_nm + band }, Point { x_nm: max.x_nm - band, y_nm: max.y_nm - band }]));
    let label = |at: Point, text: String| FrameText {
        at,
        size_nm: zones.size_nm,
        align: Align::Center,
        style: TextStyle::Label,
        text,
        unknown: Vec::new(),
        room_nm: None,
    };
    let width = max.x_nm - min.x_nm;
    let columns = zone_count(width, zones.pitch_nm);
    for i in 0..columns {
        let (left, right) = (min.x_nm + width * i / columns, min.x_nm + width * (i + 1) / columns);
        if i > 0 {
            frame.lines.push([Point { x_nm: left, y_nm: min.y_nm }, Point { x_nm: left, y_nm: min.y_nm + band }]);
            frame.lines.push([Point { x_nm: left, y_nm: max.y_nm - band }, Point { x_nm: left, y_nm: max.y_nm }]);
        }
        let x = left + (right - left) / 2;
        for y in [min.y_nm + band / 2, max.y_nm - band / 2] {
            frame.texts.push(label(Point { x_nm: x, y_nm: y }, (i + 1).to_string()));
        }
    }
    let height = max.y_nm - min.y_nm;
    let rows = zone_count(height, zones.pitch_nm);
    for i in 0..rows {
        let (top, bottom) = (min.y_nm + height * i / rows, min.y_nm + height * (i + 1) / rows);
        if i > 0 {
            frame.lines.push([Point { x_nm: min.x_nm, y_nm: top }, Point { x_nm: min.x_nm + band, y_nm: top }]);
            frame.lines.push([Point { x_nm: max.x_nm - band, y_nm: top }, Point { x_nm: max.x_nm, y_nm: top }]);
        }
        let y = top + (bottom - top) / 2;
        for x in [min.x_nm + band / 2, max.x_nm - band / 2] {
            frame.texts.push(label(Point { x_nm: x, y_nm: y }, row_letter(i as usize)));
        }
    }
}

/// One zone of a sheet's frame, shown as its row letter and column number, such as `B3`. Zones
/// order by row, then column.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Zone {
    /// Row from the top, from 0.
    row: usize,
    /// Column from the left, from 0.
    column: usize,
}

impl fmt::Display for Zone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", row_letter(self.row), self.column + 1)
    }
}

/// How many equal zones of about `pitch` fit along `length`: the nearest whole number, at
/// least one.
fn zone_count(length: i64, pitch: i64) -> i64 {
    ((length + pitch / 2) / pitch).max(1)
}

/// The marker for zone row `index`: A to Z without I and O, then AA, AB and so on.
fn row_letter(index: usize) -> String {
    let n = ROW_LETTERS.len();
    let letter = |i: usize| char::from(ROW_LETTERS[i]);
    if index < n { letter(index).to_string() } else { format!("{}{}", letter((index / n - 1) % n), letter(index % n)) }
}

#[cfg(test)]
mod tests;
