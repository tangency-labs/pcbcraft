//! Overlapping symbol drawings: the one rule behind the schematic canvas's amber overlap badge
//! and the read-only `schematic.check_overlaps` query.
//!
//! A placed symbol's body is the extent of its own drawing strokes after its mirror, quarter
//! turns and position. Integrated pin leads, pin names and numbers, instance fields and wire
//! connections are excluded, so parts wired end to end never warn. Two bodies overlap only when
//! their extents share a positive area; edges that merely touch do not count.
//!
//! Drawing text (`Shape::Text`) contributes only its anchor point here. The canvas adds each
//! text's rendered glyph extent at the current zoom, which needs font metrics the engine does
//! not have, so the canvas can report an overlap caused only by symbol-internal text that this
//! check does not.

use crate::{
    CommandError, Project, Session, SheetTarget,
    schematic::{GRID_NM, Point, Shape, SymbolPlacement, SymbolUnit, place},
};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Report the overlapping symbol drawings on every sheet without editing anything.
pub const CHECK: &str = "schematic.check_overlaps";

/// The smallest extent a drawing has on either axis, a twentieth of a grid step, so a single
/// thin stroke still has an area that can overlap another body.
pub const MIN_EXTENT_NM: i64 = GRID_NM / 20;

/// Side of one square spatial-index cell.
const CELL_NM: i64 = 16 * GRID_NM;
/// Bodies spanning more cells than this are checked against everything instead of indexed.
const MAX_CELLS: i64 = 256;

/// An axis-aligned rectangle in schematic nanometers, `min` to `max` inclusive.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Extent {
    pub min: Point,
    pub max: Point,
}

impl Extent {
    /// The square of half-size `radius` around `at`; a zero radius gives a single point.
    fn around(at: Point, radius: i64) -> Self {
        Self {
            min: Point { x_nm: at.x_nm.saturating_sub(radius), y_nm: at.y_nm.saturating_sub(radius) },
            max: Point { x_nm: at.x_nm.saturating_add(radius), y_nm: at.y_nm.saturating_add(radius) },
        }
    }

    /// The smallest extent containing both.
    pub fn union(self, other: Self) -> Self {
        Self {
            min: Point { x_nm: self.min.x_nm.min(other.min.x_nm), y_nm: self.min.y_nm.min(other.min.y_nm) },
            max: Point { x_nm: self.max.x_nm.max(other.max.x_nm), y_nm: self.max.y_nm.max(other.max.y_nm) },
        }
    }

    /// This extent moved by `by`.
    pub fn translate(self, by: Point) -> Self {
        let shift = |p: Point| Point { x_nm: p.x_nm.saturating_add(by.x_nm), y_nm: p.y_nm.saturating_add(by.y_nm) };
        Self { min: shift(self.min), max: shift(self.max) }
    }

    /// Whether the two extents share a positive area. Touching edges or corners do not overlap.
    pub fn overlaps(&self, other: &Self) -> bool {
        self.min.x_nm.max(other.min.x_nm) < self.max.x_nm.min(other.max.x_nm) && self.min.y_nm.max(other.min.y_nm) < self.max.y_nm.min(other.max.y_nm)
    }
}

/// The body of one unit drawing around its center after the placement's mirror and quarter
/// turns, or `None` when the unit has no drawing strokes of its own (for example a symbol drawn
/// only by integrated pins). Every stroke point, circle extent and text anchor counts; pin
/// leads and text glyph extents do not. Each axis is widened symmetrically to at least
/// [`MIN_EXTENT_NM`].
pub fn drawing_extent(unit: &SymbolUnit, turns: u8, mirrored: bool) -> Option<Extent> {
    let mut extent: Option<Extent> = None;
    let mut add = |at: Point, radius: i64| {
        let next = Extent::around(at, radius.max(0));
        extent = Some(extent.map_or(next, |extent| extent.union(next)));
    };
    for shape in &unit.drawing {
        match shape {
            // Lettering counts by its anchor, like `Shape::Text`; its glyph strokes do not.
            Shape::Graphic(graphic) => match &graphic.geometry {
                crate::library_graphics::Geometry::Text { at, .. } => add(*at, 0),
                _ => graphic.paths().into_iter().flatten().for_each(|point| add(point, 0)),
            },
            Shape::Line(from, to) | Shape::Rect(from, to) => {
                add(*from, 0);
                add(*to, 0);
            }
            Shape::Polyline(points) => points.iter().for_each(|point| add(*point, 0)),
            Shape::Circle(center, radius) => add(*center, *radius),
            Shape::Text(at, _, _) => add(*at, 0),
        }
    }
    let Extent { min, max } = extent?;
    let widen = |low: i64, high: i64| {
        let short = (MIN_EXTENT_NM - (high - low)).max(0);
        (low - short / 2, high + (short - short / 2))
    };
    let (min_x, max_x) = widen(min.x_nm, max.x_nm);
    let (min_y, max_y) = widen(min.y_nm, max.y_nm);
    // Quarter turns and the horizontal mirror keep opposite corners opposite.
    let (ax, ay) = place(min_x, min_y, turns, mirrored);
    let (bx, by) = place(max_x, max_y, turns, mirrored);
    Some(Extent { min: Point { x_nm: ax.min(bx), y_nm: ay.min(by) }, max: Point { x_nm: ax.max(bx), y_nm: ay.max(by) } })
}

/// A placed symbol's body in sheet coordinates; see [`drawing_extent`].
pub fn symbol_extent(symbol: &SymbolPlacement) -> Option<Extent> {
    drawing_extent(symbol.unit_definition(), symbol.turns(), symbol.is_mirrored()).map(|extent| extent.translate(symbol.position))
}

/// The cell range an extent covers, or `None` when it spans more than [`MAX_CELLS`] cells.
fn cells(extent: Extent) -> Option<(i64, i64, i64, i64)> {
    let (left, top, right, bottom) = (
        extent.min.x_nm.div_euclid(CELL_NM),
        extent.min.y_nm.div_euclid(CELL_NM),
        extent.max.x_nm.div_euclid(CELL_NM),
        extent.max.y_nm.div_euclid(CELL_NM),
    );
    (right - left + 1).checked_mul(bottom - top + 1).is_some_and(|count| count <= MAX_CELLS).then_some((left, top, right, bottom))
}

#[cfg(test)]
thread_local! {
    /// Geometry tests [`Index::new`] ran, so tests can bound the work without timing it.
    static PAIR_TESTS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Take and reset the number of pair geometry tests run by [`Index::new`] on this thread.
#[cfg(test)]
pub(crate) fn take_pair_tests() -> usize {
    PAIR_TESTS.replace(0)
}

/// Overlap groups over a set of bodies, indexed once. Every overlapping pair found through the
/// cell index is joined, so bodies connected through any chain of overlaps form one group.
/// The canvas badge and [`CHECK`] share this grouping.
#[derive(Clone, Debug, Default)]
pub struct Index {
    extents: Vec<Extent>,
    /// Cell range of each body, or `None` for a body too large for the cell index.
    ranges: Vec<Option<(i64, i64, i64, i64)>>,
    cells: BTreeMap<(i64, i64), Vec<usize>>,
    large: Vec<usize>,
    overlapping: Vec<usize>,
    groups: Vec<Vec<usize>>,
}

impl Index {
    /// Index the bodies and group those that overlap another. Positions in `extents` are the
    /// indices used by [`Index::overlapping`] and [`Index::groups`].
    ///
    /// Work stays near linear for the common dense cases. A body identical to an earlier one
    /// joins it directly and is not indexed, so a stack of copies costs no pair tests. Each
    /// remaining pair is tested at most once, in the first cell the two bodies share, and a
    /// pair already in one group is skipped before its geometry test. The worst case is many
    /// distinct bodies that all share one cell, such as a stack offset by a few nanometers:
    /// every pair is then still visited, at the cost of a group lookup per pair.
    pub fn new(extents: Vec<Extent>) -> Self {
        let count = extents.len();
        let ranges: Vec<_> = extents.iter().map(|extent| cells(*extent)).collect();
        let mut index = Self { extents, ranges, ..Self::default() };
        let mut parents: Vec<_> = (0..count).collect();
        let mut overlapping = vec![false; count];
        let mut first = BTreeMap::new();
        for i in 0..count {
            let extent = index.extents[i];
            let key = (extent.min.x_nm, extent.min.y_nm, extent.max.x_nm, extent.max.y_nm);
            if let Some(&twin) = first.get(&key) {
                // A copy overlaps its twin exactly when it has an area, and shares its other pairs.
                if extent.overlaps(&extent) {
                    overlapping[i] = true;
                    overlapping[twin] = true;
                    union(&mut parents, i, twin);
                }
                continue;
            }
            first.insert(key, i);
            index.for_each_earlier_candidate(i, |other| {
                if root(&mut parents, i) == root(&mut parents, other) {
                    // Joining only follows overlaps, so both are already marked.
                    return;
                }
                #[cfg(test)]
                PAIR_TESTS.set(PAIR_TESTS.get() + 1);
                if index.extents[other].overlaps(&extent) {
                    overlapping[i] = true;
                    overlapping[other] = true;
                    union(&mut parents, i, other);
                }
            });
            match index.ranges[i] {
                Some((left, top, right, bottom)) => {
                    for x in left..=right {
                        for y in top..=bottom {
                            index.cells.entry((x, y)).or_default().push(i);
                        }
                    }
                }
                None => index.large.push(i),
            }
        }
        index.overlapping = (0..count).filter(|&i| overlapping[i]).collect();
        let mut groups = BTreeMap::<usize, Vec<usize>>::new();
        for &i in &index.overlapping {
            groups.entry(root(&mut parents, i)).or_default().push(i);
        }
        index.groups = groups.into_values().collect();
        index
    }

    /// The indexed bodies, in the order given to [`Index::new`].
    pub fn extents(&self) -> &[Extent] {
        &self.extents
    }

    /// Indices of every body that overlaps at least one other, in ascending order.
    pub fn overlapping(&self) -> &[usize] {
        &self.overlapping
    }

    /// Groups of mutually linked overlapping bodies, each in ascending index order. Every group
    /// has at least two members.
    pub fn groups(&self) -> &[Vec<usize>] {
        &self.groups
    }

    /// Whether `extent` overlaps any indexed body, for warning about a placement before it exists.
    pub fn overlaps_any(&self, extent: Extent) -> bool {
        self.neighbor(extent, None).is_some()
    }

    /// Call `visit` once with each already indexed body that could overlap body `i`: every
    /// oversized body, and each cell candidate in the first cell the two bodies share. When `i`
    /// is oversized every indexed body is a candidate. Callers test the geometry themselves.
    fn for_each_earlier_candidate(&self, i: usize, mut visit: impl FnMut(usize)) {
        let Some((left, top, right, bottom)) = self.ranges[i] else {
            self.cells.values().flatten().chain(&self.large).copied().collect::<std::collections::BTreeSet<_>>().into_iter().for_each(visit);
            return;
        };
        self.large.iter().copied().for_each(&mut visit);
        for x in left..=right {
            for y in top..=bottom {
                for &other in self.cells.get(&(x, y)).into_iter().flatten() {
                    let Some((other_left, other_top, ..)) = self.ranges[other] else { continue };
                    if (x, y) == (left.max(other_left), top.max(other_top)) {
                        visit(other);
                    }
                }
            }
        }
    }

    /// The first indexed body other than `except` that overlaps `extent`: oversized bodies
    /// first, then cell candidates column by column. Oversized queries scan every body.
    fn neighbor(&self, extent: Extent, except: Option<usize>) -> Option<usize> {
        let overlaps = |i: usize| Some(i) != except && self.extents[i].overlaps(&extent);
        let Some((left, top, right, bottom)) = cells(extent) else {
            return (0..self.extents.len()).find(|&i| overlaps(i));
        };
        self.large.iter().copied().find(|&i| overlaps(i)).or_else(|| {
            (left..=right).find_map(|x| {
                (top..=bottom).find_map(|y| self.cells.get(&(x, y)).and_then(|candidates| candidates.iter().copied().find(|&i| overlaps(i))))
            })
        })
    }
}

/// Join the groups of `a` and `b`; joining two members of one group changes nothing.
fn union(parents: &mut [usize], a: usize, b: usize) {
    let (a, b) = (root(parents, a), root(parents, b));
    if a != b {
        parents[a] = b;
    }
}

/// Follow witness links to a group's root, compressing the path on the way.
fn root(parents: &mut [usize], mut i: usize) -> usize {
    while parents[i] != i {
        let next = parents[parents[i]];
        parents[i] = next;
        i = next;
    }
    i
}

/// One symbol in an overlap group.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Member {
    /// Stable placement ID, such as `symbol-3`.
    pub symbol: String,
    /// The reference shown on the sheet, with the unit letter for a multi-unit part.
    pub reference: String,
}

/// Symbols whose drawings overlap, with the extent that covers all of them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Group {
    pub symbols: Vec<Member>,
    pub bounds: Extent,
}

/// The overlap groups found on one sheet.
#[derive(Clone, Debug, Serialize)]
pub struct SheetOverlaps {
    pub sheet: SheetTarget,
    pub name: String,
    pub groups: Vec<Group>,
}

/// Snapshot-qualified overlap findings. Only sheets with at least one group are listed.
#[derive(Clone, Debug, Serialize)]
pub struct Report {
    pub project: uuid::Uuid,
    pub revision: u64,
    pub sheets: Vec<SheetOverlaps>,
    pub total_groups: usize,
    pub total_symbols: usize,
}

impl Project {
    /// Group overlapping symbol drawings sheet by sheet, by the rule in this module. Symbols
    /// without drawing strokes are skipped. Reads only this snapshot.
    pub fn check_symbol_overlaps(&self, revision: u64) -> Report {
        let mut report = Report { project: self.id(), revision, sheets: Vec::new(), total_groups: 0, total_symbols: 0 };
        for sheet in self.sheets() {
            let Some(view) = self.for_sheet(sheet.target) else { continue };
            let (symbols, extents): (Vec<_>, Vec<_>) =
                view.symbols().iter().filter_map(|symbol| symbol_extent(symbol).map(|extent| (symbol, extent))).unzip();
            let index = Index::new(extents);
            let groups: Vec<_> = index
                .groups()
                .iter()
                .filter_map(|group| {
                    let bounds = group.iter().map(|&i| index.extents()[i]).reduce(Extent::union)?;
                    let members = group
                        .iter()
                        .map(|&i| Member { symbol: symbols[i].id(), reference: symbols[i].display_reference(&view.reference(symbols[i])) })
                        .collect();
                    Some(Group { symbols: members, bounds })
                })
                .collect();
            if groups.is_empty() {
                continue;
            }
            report.total_groups += groups.len();
            report.total_symbols += groups.iter().map(|group| group.symbols.len()).sum::<usize>();
            report.sheets.push(SheetOverlaps { sheet: sheet.target, name: sheet.name.to_owned(), groups });
        }
        report
    }
}

impl Session {
    /// Return the open project's overlap report, qualified by the current revision.
    pub(crate) fn symbol_overlap_report(&self) -> Result<Value, CommandError> {
        Ok(json!({"revision": self.revision(), "overlap_check": self.open_project()?.check_symbol_overlaps(self.revision())}))
    }
}

#[cfg(test)]
mod tests;
