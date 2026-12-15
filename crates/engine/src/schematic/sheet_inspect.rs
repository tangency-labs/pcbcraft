//! Bounded, read-only inspection of one schematic sheet.
//!
//! Project inspection returns every sheet's full schematic, which for a project with imported
//! symbols runs to hundreds of thousands of characters. This module reads one sheet of the
//! current immutable snapshot, optionally only the items meeting a rectangle and only some item
//! kinds, and pages the records by count and by serialized bytes like `pcb.inspect_region`. A
//! continuation is tied to the revision that produced it.
//!
//! Every object carries, unchanged under `record`, the record project inspection reports for the
//! sheet, built by the same function, beside its `kind` and, when a rectangle is given, its
//! `relation` to it. Selection is
//! a linear scan of the sheet: a symbol meets the rectangle by the box of its drawn body and pin
//! ends, a sheet symbol by its box, a wire or bus by its drawn path, a standalone line or
//! rectangle by its outline without the line width, and a junction, label, bus entry or text by
//! its anchor point. All tests are exact in integer nanometres.

use super::{Point, overlaps::symbol_extent};
use crate::{CommandError, Project, Session, board::region};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Inspect one schematic sheet, or the items of a rectangle on it, in pages.
pub const INSPECT_SHEET: &str = "schematic.inspect_sheet";

/// Version of the sheet report contract, raised when the reply shape changes.
pub(crate) const REPORT_VERSION: u8 = 1;

/// Item kinds in reply order, as named by `kinds` and by project inspection's lists.
pub const KINDS: [&str; 10] =
    ["symbols", "wires", "junctions", "net_labels", "hierarchical_labels", "sheet_symbols", "buses", "bus_entries", "texts", "graphics"];

/// Each record's `kind`: the singular of the matching entry of [`KINDS`].
const RECORD_KINDS: [&str; 10] =
    ["symbol", "wire", "junction", "net_label", "hierarchical_label", "sheet_symbol", "bus", "bus_entry", "text", "graphic"];

/// Axis-aligned rectangle in sheet nanometres, inclusive on every edge.
#[derive(Clone, Copy, Debug)]
struct Rect {
    min: Point,
    max: Point,
}

impl Rect {
    /// Whether a `[min, max]` box meets this rectangle, edges included.
    fn meets(&self, [lo, hi]: [Point; 2]) -> bool {
        lo.x_nm <= self.max.x_nm && hi.x_nm >= self.min.x_nm && lo.y_nm <= self.max.y_nm && hi.y_nm >= self.min.y_nm
    }

    /// Whether a `[min, max]` box lies wholly inside this rectangle.
    fn contains(&self, [lo, hi]: [Point; 2]) -> bool {
        lo.x_nm >= self.min.x_nm && hi.x_nm <= self.max.x_nm && lo.y_nm >= self.min.y_nm && hi.y_nm <= self.max.y_nm
    }

    /// Whether any point of segment `a`–`b` lies in this rectangle. The segment's box must meet
    /// the rectangle and the rectangle's corners must not all lie strictly on one side of the
    /// segment's line; both tests are exact.
    fn meets_segment(&self, a: Point, b: Point) -> bool {
        if !self.meets(points_box([a, b]).unwrap_or([a, b])) {
            return false;
        }
        let (dx, dy) = (i128::from(b.x_nm) - i128::from(a.x_nm), i128::from(b.y_nm) - i128::from(a.y_nm));
        let side = |x: i64, y: i64| dx * (i128::from(y) - i128::from(a.y_nm)) - dy * (i128::from(x) - i128::from(a.x_nm));
        let sides = [
            side(self.min.x_nm, self.min.y_nm),
            side(self.max.x_nm, self.min.y_nm),
            side(self.max.x_nm, self.max.y_nm),
            side(self.min.x_nm, self.max.y_nm),
        ];
        !(sides.iter().all(|s| *s > 0) || sides.iter().all(|s| *s < 0))
    }

    /// Whether a drawn path meets this rectangle: a single point by itself, otherwise any leg.
    fn meets_path(&self, path: &[Point]) -> bool {
        match path {
            [] => false,
            [point] => self.meets([*point, *point]),
            _ => path.windows(2).any(|leg| self.meets_segment(leg[0], leg[1])),
        }
    }

    /// `inside` when the box lies wholly in this rectangle, otherwise `crossing`.
    fn relation(&self, b: [Point; 2]) -> &'static str {
        if self.contains(b) { "inside" } else { "crossing" }
    }
}

/// Box of a set of points, or None when empty.
fn points_box(points: impl IntoIterator<Item = Point>) -> Option<[Point; 2]> {
    points.into_iter().fold(None, |acc: Option<[Point; 2]>, p| {
        Some(acc.map_or([p, p], |[lo, hi]| {
            [Point { x_nm: lo.x_nm.min(p.x_nm), y_nm: lo.y_nm.min(p.y_nm) }, Point { x_nm: hi.x_nm.max(p.x_nm), y_nm: hi.y_nm.max(p.y_nm) }]
        }))
    })
}

/// Box of a placed symbol: its drawn body (see [`symbol_extent`]) and its pin ends, or its
/// position when it has neither.
fn symbol_box(symbol: &super::SymbolPlacement) -> [Point; 2] {
    let body = symbol_extent(symbol).map(|extent| [extent.min, extent.max]);
    points_box(body.into_iter().flatten().chain(symbol.pins())).unwrap_or([symbol.position, symbol.position])
}

/// Parsed and validated request.
struct Request {
    rect: Option<Rect>,
    kinds: [bool; 10],
    offset: usize,
    limit: usize,
    max_bytes: usize,
}

impl Request {
    /// Read the catalog-checked parameters. A continuation (`offset` above zero) must name the
    /// revision of the page that produced it, so pages never silently mix two snapshots; the
    /// shared stale-revision check has already refused a mismatched one.
    fn parse(params: &Value) -> Result<Self, CommandError> {
        let rect = match params.get("bounds") {
            None | Some(Value::Null) => None,
            Some(bounds) => {
                let point = |key: &str| serde_json::from_value::<Point>(bounds.get(key).cloned().unwrap_or_default()).ok();
                let (Some(min), Some(max)) = (point("min"), point("max")) else {
                    return Err(CommandError::InvalidParams("bounds needs min and max points".into()));
                };
                if min.x_nm > max.x_nm || min.y_nm > max.y_nm {
                    return Err(CommandError::InvalidParams("bounds min may not exceed max on either axis".into()));
                }
                Some(Rect { min, max })
            }
        };
        let mut kinds = [true; 10];
        if let Some(list) = params.get("kinds").and_then(Value::as_array) {
            kinds = [false; 10];
            for kind in list.iter().filter_map(Value::as_str) {
                let index = KINDS.iter().position(|k| *k == kind).ok_or_else(|| CommandError::InvalidParams(format!("unknown kind {kind}")))?;
                kinds[index] = true;
            }
        }
        let offset = params.get("offset").and_then(Value::as_u64).unwrap_or(0);
        if offset > 0 && params.get("expected_revision").is_none() {
            return Err(CommandError::InvalidParams("a continuation needs expected_revision from the page that returned its offset".into()));
        }
        let limit = params.get("limit").and_then(Value::as_u64).unwrap_or(region::DEFAULT_LIMIT);
        let max_bytes = params.get("max_bytes").and_then(Value::as_u64).unwrap_or(region::DEFAULT_MAX_BYTES);
        Ok(Self {
            rect,
            kinds,
            offset: usize::try_from(offset).unwrap_or(usize::MAX),
            limit: usize::try_from(limit).unwrap_or(usize::MAX),
            max_bytes: usize::try_from(max_bytes).unwrap_or(usize::MAX),
        })
    }

    /// Whether the item with this box is selected, and its relation when a rectangle is given.
    fn select(&self, b: [Point; 2], meets: impl FnOnce(&Rect) -> bool) -> Option<Option<&'static str>> {
        match &self.rect {
            None => Some(None),
            Some(rect) => meets(rect).then(|| Some(rect.relation(b))),
        }
    }
}

/// One selected item before serialization: its kind index, its relation and a builder for its
/// record. Records are built only for the requested page, so a large sheet costs a scan and one
/// page of records.
struct Candidate<'v> {
    kind: usize,
    relation: Option<&'static str>,
    build: Box<dyn Fn() -> Value + 'v>,
}

/// Collect every selected item in reply order: kind order of [`KINDS`], then the sheet's stored
/// order. The order is a function of the snapshot alone, so pages of one revision partition the
/// full result.
fn select<'v>(sheet: &'v Project, request: &Request, bus_entries: &'v [Value]) -> Vec<Candidate<'v>> {
    let mut out = Vec::new();
    let mut push = |kind: usize, relation: Option<Option<&'static str>>, build: Box<dyn Fn() -> Value + 'v>| {
        if let Some(relation) = relation {
            out.push(Candidate { kind, relation, build });
        }
    };
    let point = |p: Point| request.select([p, p], |rect| rect.meets([p, p]));
    // A drawn path's box; a stored wire or bus always has at least two points.
    let path_box = |path: &[Point]| points_box(path.iter().copied()).unwrap_or([Point { x_nm: 0, y_nm: 0 }; 2]);
    for kind in (0..KINDS.len()).filter(|kind| request.kinds[*kind]) {
        match kind {
            0 => sheet.symbols.iter().for_each(|symbol| {
                let b = symbol_box(symbol);
                push(kind, request.select(b, |rect| rect.meets(b)), Box::new(move || sheet.inspect_symbol(symbol)));
            }),
            1 => sheet.wires.iter().for_each(|wire| {
                let path = sheet.wire_path(wire);
                let b = path_box(&path);
                push(kind, request.select(b, |rect| rect.meets_path(&path)), Box::new(move || sheet.inspect_wire(wire)));
            }),
            2 => sheet.junctions().for_each(|(id, at)| push(kind, point(at), Box::new(move || sheet.inspect_junction(id, at)))),
            3 => sheet.net_labels.iter().for_each(|label| push(kind, point(label.at), Box::new(move || label.inspect()))),
            4 => sheet.labels.iter().for_each(|label| push(kind, point(label.at), Box::new(move || Project::inspect_hierarchical_label(label)))),
            5 => sheet.subsheets.iter().for_each(|block| {
                let size = sheet.sheet_symbol_size(block);
                let far = Point { x_nm: block.at.x_nm.saturating_add(size.x_nm), y_nm: block.at.y_nm.saturating_add(size.y_nm) };
                let b = [block.at, far];
                push(kind, request.select(b, |rect| rect.meets(b)), Box::new(move || sheet.inspect_sheet_symbol(block)));
            }),
            6 => sheet.buses.iter().for_each(|bus| {
                let b = path_box(&bus.points);
                push(kind, request.select(b, |rect| rect.meets_path(&bus.points)), Box::new(move || bus.inspect()));
            }),
            7 => sheet.bus_entries.iter().zip(bus_entries).for_each(|(entry, record)| {
                push(kind, point(entry.at), Box::new(move || record.clone()));
            }),
            8 => sheet.texts.iter().for_each(|text| push(kind, point(text.at), Box::new(move || text.inspect()))),
            _ => sheet.graphics.iter().for_each(|graphic| {
                let outline = graphic.shape.outline();
                let b = path_box(&outline);
                push(kind, request.select(b, |rect| rect.meets_path(&outline)), Box::new(move || graphic.inspect()));
            }),
        }
    }
    out
}

impl Session {
    /// Inspect one schematic sheet without changing revision, history or saved bytes. The
    /// result remains available when MCP suppresses ordinary project inspection.
    ///
    /// Pages hold at most `limit` records and at most `max_bytes` of serialized records, but
    /// always at least one record while any remain, so every page makes progress. `next` holds
    /// the parameters for the following page, including the revision it must still match.
    pub(crate) fn sheet_query(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_sheet(params["sheet"].as_str())?;
        let sheet = project.for_sheet(target).ok_or_else(|| CommandError::NotFound("unknown sheet ID".into()))?;
        let request = Request::parse(params)?;
        // Bus entries report their resolved bus state, which project inspection computes for
        // the whole sheet at once; build that list once and reuse its records.
        let bus_entries = if request.kinds[7] { sheet.inspect_bus_entries() } else { Vec::new() };
        let selected = select(&sheet, &request, &bus_entries);
        let total = selected.len();
        let start = request.offset.min(total);
        let mut objects = Vec::new();
        let mut bytes = 0usize;
        let mut counts = BTreeMap::<&str, usize>::new();
        for candidate in selected.iter().skip(start) {
            if objects.len() >= request.limit {
                break;
            }
            // The record stays exactly as project inspection builds it (a symbol record has its
            // own `kind`, the definition), so the item kind and relation wrap it.
            let mut record = json!({"kind": RECORD_KINDS[candidate.kind], "record": (candidate.build)()});
            if let Some(relation) = candidate.relation {
                record["relation"] = json!(relation);
            }
            let size = serde_json::to_vec(&record).map_or(0, |bytes| bytes.len()) + 1;
            if !objects.is_empty() && bytes + size > request.max_bytes {
                break;
            }
            bytes += size;
            *counts.entry(RECORD_KINDS[candidate.kind]).or_default() += 1;
            objects.push(record);
        }
        let end = start + objects.len();
        let revision = self.revision();
        let next = (end < total).then(|| json!({"offset": end, "expected_revision": revision}));
        Ok(json!({
            "revision": revision,
            "sheet": {
                "version": REPORT_VERSION,
                "id": target.id(),
                "name": sheet.sheet_name,
                "bounds": request.rect.map(|rect| json!({"min": rect.min, "max": rect.max})),
                "kinds": KINDS.iter().zip(request.kinds).filter(|(_, on)| *on).map(|(k, _)| *k).collect::<Vec<_>>(),
                "total": total,
                "offset": start,
                "returned": objects.len(),
                "returned_by_kind": counts,
                "bytes": bytes,
                "objects": objects,
                "next": next,
            }
        }))
    }
}

#[cfg(test)]
mod tests;
