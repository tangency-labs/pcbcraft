//! Load KiCad sheet sources and resolve occurrences before constructing a native project.

use super::{Imported, MAX_TEXT_BYTES, Placed, Report, SheetNets, symbols, wiring};
use crate::hierarchy::{Direction, Label, ParentPin, PinEdge, SheetSymbol};
use crate::{CommandError, Point, Project, Session, WireEndpoint, schematic::PinOrientation};
use pcbcraft_kicad::schematic::{Justify, LabelKind, PlacedSymbol, ReferenceSource, Schematic};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

/// Total source budget across distinct files, in addition to the per-sheet limit.
const MAX_HIERARCHY_BYTES: usize = 32 << 20;

/// An occurrence of a source sheet. A repeated subsheet shares its parsed source, but has its
/// own path, parent symbol and resolved references.
#[derive(Debug)]
pub struct Occurrence {
    pub file: String,
    pub instance_path: String,
    pub source: Arc<Schematic>,
    /// The parent occurrence index and the index of the sheet symbol in its source.
    pub parent: Option<(usize, usize)>,
    /// Reference and unit in source placement order, resolved for this occurrence.
    pub placements: Vec<(String, u32)>,
    /// SHA-256 of the source text, which seeds the IDs [`import`] creates.
    pub source_sha256: [u8; 32],
}

/// Load one root and its referenced sheets in parent-first order. The caller supplies source
/// text by normalized path relative to the project directory and must bound each read to the
/// remaining byte allowance. The loader enforces that allowance again before parsing.
///
/// Records the reader couldn't read and that could carry a connection stay in each occurrence's
/// [`Schematic::lost`]; [`import`] refuses them together with every other sheet's reasons. A
/// file that can't be read, a cycle or a size limit stops the load where it is found.
pub fn load(root: &str, read: impl FnMut(&str, usize) -> Result<String, String>) -> Result<Vec<Occurrence>, CommandError> {
    let root = resolve("", root).ok_or_else(|| CommandError::InvalidParams("Invalid KiCad root schematic path.".into()))?;
    let mut loader = Loader {
        read,
        files: BTreeMap::new(),
        active: BTreeSet::new(),
        paths: BTreeSet::new(),
        occurrences: Vec::new(),
        remaining: MAX_HIERARCHY_BYTES,
    };
    let (source, _) = loader.source(&root)?;
    let root_path = source.uuid.as_ref().map_or_else(String::new, |id| format!("/{id}"));
    if root_path.is_empty() && !source.sheets.is_empty() {
        return Err(CommandError::InvalidParams(format!("{root}: the root with subsheets needs a sheet UUID.")));
    }
    loader.visit(root, root_path, None)?;
    Ok(loader.occurrences)
}

/// Build the native sheet tree and its interface anchors before placing symbols or routing
/// wires. The returned project's sheet order matches the source occurrences.
pub fn build_sheet_structure(occurrences: &[Occurrence], name: &str) -> Result<Project, CommandError> {
    let Some((root, children)) = occurrences.split_first() else {
        return Err(CommandError::InvalidParams("The KiCad hierarchy has no root sheet.".into()));
    };
    if root.parent.is_some() || occurrences.len() > crate::sheets::MAX_SHEETS {
        return Err(CommandError::InvalidParams("Invalid KiCad hierarchy root or sheet count.".into()));
    }
    let mut session = Session::default();
    let name = super::symbols::clip(name, 64).unwrap_or_else(|| "Imported".into());
    session.apply("project.new", &json!({"name":name}))?;
    let mut project = session.project().ok_or_else(|| CommandError::InvalidParams("Missing import project.".into()))?.clone();
    let mut names = BTreeSet::from([project.sheet_name().to_lowercase()]);
    let mut ordinal = project.highest_id();
    let mut allocate = || {
        ordinal += 1;
        ordinal
    };
    for (index, occurrence) in children.iter().enumerate() {
        let (parent, block_index) = occurrence
            .parent
            .filter(|(parent, _)| *parent <= index)
            .ok_or_else(|| CommandError::InvalidParams(format!("{}: missing parent of {}.", occurrence.file, occurrence.instance_path)))?;
        let block = occurrences[parent].source.sheets.get(block_index).ok_or_else(|| {
            CommandError::InvalidParams(format!("{}: missing parent sheet symbol for {}.", occurrence.file, occurrence.instance_path))
        })?;
        let at = native_point(block.at);
        // Pin edges come from the authored border; the symbol itself is stored at native size.
        let size = native_point(block.size);
        let native_size = enlarged_size(size);
        let fallback = occurrence.file.rsplit('/').next().unwrap_or("Sheet");
        let base = super::symbols::clip(&block.name, 60).or_else(|| super::symbols::clip(fallback, 60)).unwrap_or_else(|| "Sheet".into());
        let name = (1..=crate::sheets::MAX_SHEETS + 1)
            .map(|n| if n == 1 { base.clone() } else { format!("{base} ({n})") })
            .find(|name| names.insert(name.to_lowercase()))
            .ok_or_else(|| CommandError::InvalidParams(format!("{}: cannot assign a unique sheet name.", occurrence.file)))?;
        let id = crate::fresh_id()?;
        let mut child = project.new_sheet_record(id, name)?;
        let refused = |message| CommandError::InvalidParams(format!("{} ({}): {message}", occurrence.file, occurrence.instance_path));
        let mut ports = BTreeMap::<_, Vec<_>>::new();
        for label in occurrence.source.labels.iter().filter(|label| label.kind == LabelKind::Hierarchical) {
            ports.entry(label.name.as_str()).or_default().push(label);
        }
        let mut native_labels = Vec::new();
        let mut aliases = Vec::new();
        let mut assigned = BTreeSet::new();
        let mut occupied = BTreeSet::new();
        for (slot, pin) in block.pins.iter().enumerate() {
            let slot = u8::try_from(slot)
                .ok()
                .filter(|slot| usize::from(*slot) < crate::hierarchy::MAX_LABELS)
                .ok_or_else(|| refused("The sheet has too many interface pins.".into()))?;
            if !assigned.insert(pin.name.as_str()) {
                return Err(refused(format!("Duplicate parent pin {:?}.", pin.name)));
            }
            let Some((primary, extra)) =
                ports.remove(pin.name.as_str()).and_then(|labels| labels.split_first().map(|(first, rest)| (*first, rest.to_vec())))
            else {
                return Err(refused(format!("Parent pin {:?} has no matching hierarchical label.", pin.name)));
            };
            crate::hierarchy::check_label_name(&primary.name)
                .map_err(|reason| refused(format!("Port {:?}: {reason}", super::symbols::clip(&primary.name, 64).unwrap_or_default())))?;
            let parent_pin = ParentPin::from_border(at, size, native_point(pin.at))
                .ok_or_else(|| refused(format!("Pin {:?} is outside the sheet symbol border.", pin.name)))?;
            if !occupied.insert((pin.at.x_nm, pin.at.y_nm)) {
                return Err(refused(format!("Parent pin {:?} shares a position with another pin.", pin.name)));
            }
            let direction = direction(pin.shape.as_deref().or(primary.shape.as_deref()))
                .ok_or_else(|| refused(format!("Unrecognized direction for parent pin {:?}.", pin.name)))?;
            let mut port = Label {
                id: allocate(),
                name: primary.name.clone(),
                direction,
                at: native_point(primary.at),
                slot,
                parent_pin: Some(parent_pin),
                bus: false,
                bus_caption: None,
                imported_aliases: Vec::new(),
                // KiCad stores the axis in the angle and the side in justification.
                orientation: match (primary.rotation_mdeg.rem_euclid(180_000), primary.justify == Justify::Right) {
                    (0, false) => Some(PinOrientation::Right),
                    (0, true) => Some(PinOrientation::Left),
                    (90_000, false) => Some(PinOrientation::Up),
                    (90_000, true) => Some(PinOrientation::Down),
                    _ => None,
                },
            };
            for alias in extra {
                // Repeated occurrences of a child interface name are additional local anchors.
                // The named graph binds these to the same child port rather than adding parent pins.
                let rotation = if alias.rotation_mdeg % 90_000 == 0 { (alias.rotation_mdeg / 1000) as u16 } else { 0 };
                let id = allocate();
                port.imported_aliases.push(id);
                aliases.push(crate::net_labels::Label {
                    id,
                    name: alias.name.clone(),
                    style: crate::net_labels::Style::Local,
                    shape: None,
                    at: native_point(alias.at),
                    rotation,
                    text: Some(super::label_layout(alias, rotation)),
                });
            }
            native_labels.push(port);
        }
        if let Some((unmatched, _)) = ports.first_key_value() {
            return Err(refused(format!("Hierarchical label {unmatched:?} has no corresponding parent pin.")));
        }
        child.labels = Arc::new(native_labels);
        child.net_labels = Arc::new(aliases);
        let sheets = Arc::make_mut(&mut project.sheets);
        Arc::make_mut(&mut sheets[parent].subsheets).push(SheetSymbol { id: allocate(), child: id, at, size: Some(native_size) });
        sheets.push(child);
        let authored = project.sheets[parent].subsheets.last().ok_or_else(|| refused("Missing constructed sheet symbol.".into()))?;
        if project.sheet_symbol_size(authored) != native_size {
            return Err(refused("The sheet symbol's pins don't fit its native size.".into()));
        }
    }
    if root.source.labels.iter().any(|label| label.kind == LabelKind::Hierarchical) {
        return Err(CommandError::InvalidParams(format!("{}: the root sheet has hierarchical labels with no parent.", root.file)));
    }
    project.numeric_id_high_water = Some(ordinal);
    project.validate_hierarchy().map_err(CommandError::InvalidParams)?;
    project.validate_net_labels().map_err(CommandError::InvalidParams)?;
    Ok(project)
}

/// The native size of an authored sheet symbol: each side grown to
/// [`MIN_SHEET_SYMBOL_SIZE`](crate::hierarchy::MIN_SHEET_SYMBOL_SIZE) when it is shorter. Pins on
/// the border never raise it further, since their offsets lie within the authored sides.
fn enlarged_size(size: Point) -> Point {
    let minimum = crate::hierarchy::MIN_SHEET_SYMBOL_SIZE;
    Point { x_nm: size.x_nm.max(minimum.x_nm), y_nm: size.y_nm.max(minimum.y_nm) }
}

/// A sheet pin that [`enlarge_sheet_symbols`] moved out with a grown edge. Its stub wire, from
/// `from` to `to`, is appended to the sheet's wires in the same order as the moved pins.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MovedPin {
    /// The sheet symbol's name, clipped for messages.
    pub(super) sheet: String,
    /// The pin's name, clipped for messages.
    pub(super) pin: String,
    /// The authored pin position, where the source wiring ends.
    pub(super) from: pcbcraft_kicad::Point,
    /// The pin's position on the grown edge.
    pub(super) to: pcbcraft_kicad::Point,
}

/// Prepare a parent sheet's source for sheet symbols that [`build_sheet_structure`] enlarged,
/// returning the pins it moved.
///
/// The symbol stays anchored at its authored top-left corner, so pins on its left and top edges
/// keep their positions. Pins on a right or bottom edge that grew move outward with that edge, at
/// the same offset along it; each gets a straight stub wire from its authored position, where the
/// source wiring ends, to its new one, appended after the source wires. [`check_stubs`] later
/// refuses a stub that would touch anything not already on the pin's source net, so connectivity
/// is unchanged. Each enlarged
/// symbol is reported by name with its old and new size, with a second note when the grown area
/// covers other sheet items, imported text included. Symbols already at least the native minimum
/// are left alone.
fn enlarge_sheet_symbols(schematic: &mut Schematic, report: &mut Report) -> Vec<MovedPin> {
    let mm = |p: Point| format!("{} × {} mm", super::exact_mm(p.x_nm), super::exact_mm(p.y_nm));
    let mut stubs = Vec::new();
    let mut moves = Vec::new();
    let mut grown = Vec::new();
    for (index, block) in schematic.sheets.iter_mut().enumerate() {
        let at = native_point(block.at);
        let size = native_point(block.size);
        let native = enlarged_size(size);
        if native == size {
            continue;
        }
        let name = super::symbols::clip(&block.name, 60).unwrap_or_else(|| block.file.clone());
        let mut moved = 0;
        for pin in &mut block.pins {
            let to = match ParentPin::from_border(at, size, native_point(pin.at)).map(|pin| pin.edge) {
                Some(PinEdge::Right) => pcbcraft_kicad::Point { x_nm: at.x_nm + native.x_nm, ..pin.at },
                Some(PinEdge::Bottom) => pcbcraft_kicad::Point { y_nm: at.y_nm + native.y_nm, ..pin.at },
                // Pins off the border are refused by the structure builder.
                _ => continue,
            };
            if to != pin.at {
                stubs.push(pcbcraft_kicad::schematic::Line { uuid: None, points: vec![pin.at, to] });
                let pin_name = super::symbols::clip(&pin.name, 64).unwrap_or_default();
                moves.push(MovedPin { sheet: name.clone(), pin: pin_name, from: pin.at, to });
                pin.at = to;
                moved += 1;
            }
        }
        let mut note = format!("sheet symbol {name:?} enlarged from {} to {}, the smallest native sheet symbol", mm(size), mm(native));
        if moved > 0 {
            note.push_str(&format!("; {moved} pin(s) moved with the grown edge, joined to their wires by a short wire"));
        }
        report.note(&note);
        grown.push((index, name, at, size, native));
    }
    // Whether two bodies, each given by its corner and size, share interior area.
    let overlaps = |a: Point, b: Point, c: Point, d: Point| {
        a.x_nm < c.x_nm + d.x_nm && c.x_nm < a.x_nm + b.x_nm && a.y_nm < c.y_nm + d.y_nm && c.y_nm < a.y_nm + b.y_nm
    };
    for (index, name, at, size, native) in &grown {
        let inside = |point: pcbcraft_kicad::Point| {
            let (x, y) = (point.x_nm - at.x_nm, point.y_nm - at.y_nm);
            (0..=native.x_nm).contains(&x) && (0..=native.y_nm).contains(&y) && !((0..=size.x_nm).contains(&x) && (0..=size.y_nm).contains(&y))
        };
        // A wire piece crosses the grown area when its part within the enlarged body isn't
        // wholly within the authored body. Source wires are horizontal or vertical.
        let crosses = |a: pcbcraft_kicad::Point, b: pcbcraft_kicad::Point| {
            let (x0, x1) = (a.x_nm.min(b.x_nm).max(at.x_nm), a.x_nm.max(b.x_nm).min(at.x_nm + native.x_nm));
            let (y0, y1) = (a.y_nm.min(b.y_nm).max(at.y_nm), a.y_nm.max(b.y_nm).min(at.y_nm + native.y_nm));
            x0 <= x1 && y0 <= y1 && !(x1 <= at.x_nm + size.x_nm && y1 <= at.y_nm + size.y_nm)
        };
        // Another sheet symbol whose final body the grown body reaches when the authored bodies
        // were apart.
        let others = schematic.sheets.iter().enumerate().filter(|(other, _)| other != index).any(|(_, other)| {
            let (a, b) = (native_point(other.at), native_point(other.size));
            overlaps(a, enlarged_size(b), *at, *native) && !overlaps(a, b, *at, *size)
        });
        let covers = others
            || schematic.wires.iter().flat_map(|wire| wire.points.windows(2)).any(|piece| crosses(piece[0], piece[1]))
            || schematic.wires.iter().flat_map(|wire| wire.points.iter().copied()).any(inside)
            || schematic.symbols.iter().any(|symbol| inside(symbol.at))
            || schematic.labels.iter().any(|label| inside(label.at))
            || schematic.junctions.iter().chain(&schematic.no_connects).any(|marker| inside(marker.at))
            || schematic.texts.iter().filter(|text| super::notes::imported(text)).any(|text| inside(text.at))
            || schematic.text_boxes.iter().filter(|text_box| super::notes::imported(&text_box.text)).any(|text_box| {
                // The box's body, from its top-left corner as KiCad draws it, reaches the grown
                // area when it meets the enlarged body without lying wholly within the authored one.
                let (written, extent) = (native_point(text_box.text.at), native_point(text_box.size));
                let corner = Point { x_nm: written.x_nm + extent.x_nm.min(0), y_nm: written.y_nm + extent.y_nm.min(0) };
                let extent = Point { x_nm: extent.x_nm.abs(), y_nm: extent.y_nm.abs() };
                let within = corner.x_nm >= at.x_nm
                    && corner.y_nm >= at.y_nm
                    && corner.x_nm + extent.x_nm <= at.x_nm + size.x_nm
                    && corner.y_nm + extent.y_nm <= at.y_nm + size.y_nm;
                overlaps(corner, extent, *at, *native) && !within
            });
        if covers {
            report.note(&format!("enlarged sheet symbol {name:?} now overlaps other items on its sheet; check its placement"));
        }
    }
    schematic.wires.extend(stubs);
    moves
}

/// Most candidate items [`check_stubs`] examines on one sheet, across all its moved pins: wire
/// runs, other stubs and terminals found along a stub's line. Connectivity is built once per
/// sheet, so ordinary sheets use a handful per pin; only a contrived pile of items along the
/// stubs reaches this.
const MAX_STUB_VISITS: usize = 256 * super::MAX_WIRE_PIECES;

/// Closed spans along horizontal (rows, keyed by y) or vertical (columns, keyed by x) lines:
/// `(start, end, value)`, sorted by start.
type Lines = BTreeMap<i64, Vec<(i64, i64, usize)>>;

/// The index into a `[Lines; 2]` pair: rows first, then columns.
fn side(horizontal: bool) -> usize {
    usize::from(!horizontal)
}

/// A horizontal or vertical piece as the line it lies on: whether it is horizontal, the line's y
/// (horizontal) or x (vertical), and its closed span along the line. A zero-length piece counts
/// as horizontal. `None` for a diagonal piece, which the import refuses before stubs are checked.
fn on_line(a: pcbcraft_kicad::Point, b: pcbcraft_kicad::Point) -> Option<(bool, i64, i64, i64)> {
    if a.y_nm == b.y_nm {
        Some((true, a.y_nm, a.x_nm.min(b.x_nm), a.x_nm.max(b.x_nm)))
    } else if a.x_nm == b.x_nm {
        Some((false, a.x_nm, a.y_nm.min(b.y_nm), a.y_nm.max(b.y_nm)))
    } else {
        None
    }
}

/// The point at `at` along a row (`horizontal`) or column numbered `line`.
fn along(horizontal: bool, line: i64, at: i64) -> pcbcraft_kicad::Point {
    if horizontal { pcbcraft_kicad::Point { x_nm: at, y_nm: line } } else { pcbcraft_kicad::Point { x_nm: line, y_nm: at } }
}

/// The value of the span in `spans` that contains `at`, when the spans are disjoint and sorted.
fn run_at(spans: &[(i64, i64, usize)], at: i64) -> Option<usize> {
    let index = spans.partition_point(|span| span.0 <= at);
    index.checked_sub(1).map(|index| spans[index]).filter(|span| span.1 >= at).map(|span| span.2)
}

/// The union-find root of `index`, halving the path on the way.
fn find(parent: &mut [usize], mut index: usize) -> usize {
    while parent[index] != index {
        parent[index] = parent[parent[index]];
        index = parent[index];
    }
    index
}

/// Join the union-find sets of `a` and `b`.
fn union(parent: &mut [usize], a: usize, b: usize) {
    let (a, b) = (find(parent, a), find(parent, b));
    if a != b {
        parent[a] = b;
    }
}

/// A sheet's authored wiring, connected once for every moved pin on it.
///
/// Wire pieces join where they share an end or where one's end lies on the other (a T-join);
/// pieces that only cross mid-segment stay apart, as in the source tool, and zero-length pieces
/// are ignored, as the rest of the import ignores them. Collinear pieces that overlap or touch
/// on one line are merged into a run, since each of them has an end on another; runs on a line
/// are then disjoint, so a point finds the run through it with one binary search per direction.
struct SourceWiring {
    /// The merged runs on each line, each with its connected component.
    runs: [Lines; 2],
}

impl SourceWiring {
    /// Connect `wires`, which must be horizontal or vertical: one sort per line and a near-linear
    /// union-find over the pieces' ends. Diagonal pieces, refused earlier, are skipped.
    fn new(wires: &[pcbcraft_kicad::schematic::Line]) -> Self {
        let mut lines: [Lines; 2] = Default::default();
        let mut ends = Vec::new();
        for piece in wires.iter().flat_map(|wire| wire.points.windows(2)) {
            if piece[0] == piece[1] {
                continue;
            }
            if let Some((horizontal, line, low, high)) = on_line(piece[0], piece[1]) {
                lines[side(horizontal)].entry(line).or_default().push((low, high, ends.len()));
                ends.push([piece[0], piece[1]]);
            }
        }
        let mut parent: Vec<usize> = (0..ends.len()).collect();
        let mut runs: [Lines; 2] = Default::default();
        for (index, lines) in lines.into_iter().enumerate() {
            for (line, mut spans) in lines {
                spans.sort_unstable();
                let mut merged: Vec<(i64, i64, usize)> = Vec::new();
                for (low, high, piece) in spans {
                    match merged.last_mut() {
                        Some(run) if low <= run.1 => {
                            run.1 = run.1.max(high);
                            union(&mut parent, run.2, piece);
                        }
                        _ => merged.push((low, high, piece)),
                    }
                }
                runs[index].insert(line, merged);
            }
        }
        let mut wiring = Self { runs };
        for (piece, ends) in ends.iter().enumerate() {
            for end in ends {
                for other in wiring.components_at(*end).into_iter().flatten() {
                    union(&mut parent, piece, other);
                }
            }
        }
        for run in wiring.runs.iter_mut().flat_map(|lines| lines.values_mut()).flatten() {
            run.2 = find(&mut parent, run.2);
        }
        wiring
    }

    /// The components of the row run and the column run through `point`, if any. Before
    /// [`SourceWiring::new`] finishes, these are pieces in each run rather than components.
    fn components_at(&self, point: pcbcraft_kicad::Point) -> [Option<usize>; 2] {
        [
            self.runs[0].get(&point.y_nm).and_then(|spans| run_at(spans, point.x_nm)),
            self.runs[1].get(&point.x_nm).and_then(|spans| run_at(spans, point.y_nm)),
        ]
    }
}

/// Points on a sheet indexed by row and by column, with how many lie at each.
struct Marks([BTreeMap<(i64, i64), usize>; 2]);

impl Marks {
    /// Index `points`; repeated points are counted.
    fn new(points: impl IntoIterator<Item = pcbcraft_kicad::Point>) -> Self {
        let mut marks: [BTreeMap<(i64, i64), usize>; 2] = Default::default();
        for point in points {
            *marks[0].entry((point.y_nm, point.x_nm)).or_default() += 1;
            *marks[1].entry((point.x_nm, point.y_nm)).or_default() += 1;
        }
        Self(marks)
    }

    /// Each distinct point on the row (`horizontal`) or column `line` from `low` to `high`
    /// inclusive, in order along it, with its count.
    fn along(&self, horizontal: bool, line: i64, low: i64, high: i64) -> impl Iterator<Item = (pcbcraft_kicad::Point, usize)> + '_ {
        self.0[side(horizontal)].range((line, low)..=(line, high)).map(move |(&(_, at), &count)| (along(horizontal, line, at), count))
    }
}

/// Counts the candidates [`check_stubs`] examines, refusing the import past its limit.
struct Budget {
    used: usize,
    limit: usize,
}

impl Budget {
    /// Count one candidate; a `CapExceeded` error once more than `limit` have been counted.
    fn visit(&mut self) -> Result<(), CommandError> {
        self.used += 1;
        if self.used > self.limit {
            return Err(CommandError::CapExceeded(format!(
                "Checking the short wires that join moved sheet pins to their wiring examines more than {} items on this sheet; \
                 an import examines at most that many for now. Enlarge the small sheet symbols in KiCad",
                self.limit
            )));
        }
        Ok(())
    }
}

/// Refuse a stub wire from [`enlarge_sheet_symbols`] that would touch anything on its sheet
/// that isn't already on the pin's source net, since the native wiring would connect it there
/// and change the authored nets.
///
/// The source net is the authored wiring connected to the pin's authored position (see
/// [`SourceWiring`]); a stub may run along it, and items or wire ends lying on it are already
/// connected in KiCad. Beyond that, each stub, from the authored position (exclusive) to the new
/// one (inclusive), must stay clear of other wire pieces, including other stubs and crossings
/// without a dot; symbol pins; labels and hierarchical labels; junction dots and no-connect
/// marks; and sheet pins other than its own. The stubs must be the last `moved.len()` wires, in
/// order. The error names the sheet symbol, the pin, what is in the way and where.
///
/// The authored connectivity and the item indexes are built once per sheet and shared by every
/// moved pin, so the work is about `(wires + items) log(wires + items)` plus what lies along the
/// stubs; the latter is capped at [`MAX_STUB_VISITS`] with a `CapExceeded` error.
pub(super) fn check_stubs(
    schematic: &Schematic,
    moved: &[MovedPin],
    placed: &[Placed],
    sheet_pins: &[pcbcraft_kicad::Point],
    interface_labels: &[(String, pcbcraft_kicad::Point)],
) -> Result<(), CommandError> {
    check_stubs_within(schematic, moved, placed, sheet_pins, interface_labels, MAX_STUB_VISITS).map(|_| ())
}

/// [`check_stubs`] with the candidate limit given, returning how many candidates the moved pins
/// examined together. The count doesn't include building the shared indexes.
fn check_stubs_within(
    schematic: &Schematic,
    moved: &[MovedPin],
    placed: &[Placed],
    sheet_pins: &[pcbcraft_kicad::Point],
    interface_labels: &[(String, pcbcraft_kicad::Point)],
    limit: usize,
) -> Result<usize, CommandError> {
    let mut budget = Budget { used: 0, limit };
    if moved.is_empty() {
        return Ok(0);
    }
    let first_stub = schematic.wires.len().saturating_sub(moved.len());
    let wiring = SourceWiring::new(&schematic.wires[..first_stub]);
    let mut stubs: [Lines; 2] = Default::default();
    for (index, pin) in moved.iter().enumerate() {
        if let Some((horizontal, line, low, high)) = on_line(pin.from, pin.to) {
            stubs[side(horizontal)].entry(line).or_default().push((low, high, index));
        }
    }
    for spans in stubs.iter_mut().flat_map(|lines| lines.values_mut()) {
        spans.sort_unstable();
    }
    let terminals = [
        ("a symbol pin", Marks::new(placed.iter().flat_map(|part| &part.pins).map(|(_, point)| *point))),
        ("a label", Marks::new(schematic.labels.iter().map(|label| label.at).chain(interface_labels.iter().map(|(_, point)| *point)))),
        ("a junction", Marks::new(schematic.junctions.iter().map(|marker| marker.at))),
        ("a no-connect mark", Marks::new(schematic.no_connects.iter().map(|marker| marker.at))),
    ];
    let sheet_pins = Marks::new(sheet_pins.iter().copied());
    for (offset, pin) in moved.iter().enumerate() {
        // Stubs run along a grown edge's normal, so they are never diagonal.
        let Some((horizontal, line, low, high)) = on_line(pin.from, pin.to) else { continue };
        let source = wiring.components_at(pin.from);
        let on_source = |component: usize| source.contains(&Some(component));
        // A point on the stub beyond its authored end that isn't already on its source net.
        let blocks = |point: pcbcraft_kicad::Point| point != pin.from && !wiring.components_at(point).into_iter().flatten().any(on_source);
        let span_blocks =
            |start: i64, end: i64| [start.max(low), end.min(high)].into_iter().map(|at| along(horizontal, line, at)).find(|point| blocks(*point));
        let mut found = None;
        // Authored runs along the stub's line; the runs are disjoint, so the overlapping ones
        // are consecutive.
        if let Some(spans) = wiring.runs[side(horizontal)].get(&line) {
            let first = spans.partition_point(|span| span.1 < low);
            for &(start, end, component) in spans[first..].iter().take_while(|span| span.0 <= high) {
                budget.visit()?;
                if !on_source(component)
                    && let Some(point) = span_blocks(start, end)
                {
                    found = Some(("a wire", point));
                    break;
                }
            }
        }
        // Authored runs crossing the stub's line.
        if found.is_none() {
            for (&at, spans) in wiring.runs[side(!horizontal)].range(low..=high) {
                budget.visit()?;
                let point = along(horizontal, line, at);
                if run_at(spans, line).is_some_and(|component| !on_source(component)) && blocks(point) {
                    found = Some(("a wire", point));
                    break;
                }
            }
        }
        // Other stubs on the same line, then across it.
        if found.is_none()
            && let Some(spans) = stubs[side(horizontal)].get(&line)
        {
            for &(start, end, index) in spans.iter().take_while(|span| span.0 <= high) {
                budget.visit()?;
                if index != offset
                    && end >= low
                    && let Some(point) = span_blocks(start, end)
                {
                    found = Some(("a wire", point));
                    break;
                }
            }
        }
        if found.is_none() {
            'across: for (&at, spans) in stubs[side(!horizontal)].range(low..=high) {
                for &(start, end, _) in spans {
                    budget.visit()?;
                    let point = along(horizontal, line, at);
                    if (start..=end).contains(&line) && blocks(point) {
                        found = Some(("a wire", point));
                        break 'across;
                    }
                }
            }
        }
        for (what, marks) in &terminals {
            if found.is_some() {
                break;
            }
            for (point, _) in marks.along(horizontal, line, low, high) {
                budget.visit()?;
                if blocks(point) {
                    found = Some((*what, point));
                    break;
                }
            }
        }
        if found.is_none() {
            // The pin's own new place is `to`; any other sheet pin on the stub is in the way.
            for (point, count) in sheet_pins.along(horizontal, line, low, high) {
                budget.visit()?;
                if blocks(point) && (point != pin.to || count > 1) {
                    found = Some(("another sheet pin", point));
                    break;
                }
            }
        }
        if let Some((what, point)) = found {
            return Err(CommandError::InvalidParams(format!(
                "sheet symbol {:?} is smaller than the native minimum of 10.16 × 7.62 mm; the wire joining its pin {:?} to its source wiring \
                 after enlarging would touch {what} at ({} mm, {} mm) and change the connections. Enlarge the sheet symbol in KiCad or move that item clear",
                pin.sheet,
                pin.pin,
                super::exact_mm(point.x_nm),
                super::exact_mm(point.y_nm)
            )));
        }
    }
    Ok(budget.used)
}

fn native_point(point: pcbcraft_kicad::Point) -> Point {
    Point { x_nm: point.x_nm, y_nm: point.y_nm }
}

fn direction(shape: Option<&str>) -> Option<Direction> {
    match shape {
        Some("input") => Some(Direction::Input),
        Some("output") => Some(Direction::Output),
        Some("bidirectional") => Some(Direction::Bidirectional),
        Some("tri_state") => Some(Direction::TriState),
        None | Some("passive") => Some(Direction::Passive),
        _ => None,
    }
}

/// Convert the loaded occurrences and verify the complete terminal partition before returning
/// the native project.
///
/// Every sheet occurrence is converted even after one is refused, so the refusal names the
/// reasons of every sheet, each led by its file and instance path; a file used by several sheet
/// symbols is named once when its reasons are the same. It lists what the import would leave
/// out or change as not blocking. Content the reader lost in a sheet's file is one of that
/// sheet's reasons. A refused or failed sheet leaves the project and the placement state as they
/// were, and nothing is returned while any sheet is refused. A size limit stops at once. Problems
/// in the sheet structure itself, such as a sheet pin without its hierarchical label, still stop
/// at the first, since the sheets can't be converted without it; that refusal also names every
/// file's lost content, which can be its cause.
///
/// New IDs are seeded by `name` and every occurrence's file, path and source digest, so the same
/// hierarchy gives the same project.
pub fn import(occurrences: &[Occurrence], name: &str) -> Result<Imported, CommandError> {
    import_with_settings(occurrences, name, None)
}

/// Import a hierarchy with project text variables. Electrical expressions in hierarchical
/// contexts are refused until sheet-field substitution can be preserved exactly.
pub fn import_with_settings(occurrences: &[Occurrence], name: &str, settings: Option<&serde_json::Value>) -> Result<Imported, CommandError> {
    import_with_progress(occurrences, name, settings, &mut |_| {})
}

/// Convert a hierarchy with per-sheet and within-sheet progress.
pub fn import_with_progress(
    occurrences: &[Occurrence],
    name: &str,
    settings: Option<&serde_json::Value>,
    progress: &mut dyn FnMut(super::Progress),
) -> Result<Imported, CommandError> {
    for occurrence in occurrences {
        super::text_variables::validate_source(&occurrence.source, settings, occurrences.len() == 1 && occurrence.source.sheets.is_empty())?;
    }
    let mut seed: Vec<&[u8]> = vec![b"kicad-hierarchy".as_slice(), name.as_bytes()];
    for occurrence in occurrences {
        seed.extend([occurrence.file.as_bytes(), occurrence.instance_path.as_bytes(), &occurrence.source_sha256[..]]);
    }
    let _ids = crate::id_entropy::SeededScope::new(&seed);
    if let [root] = occurrences
        && root.source.sheets.is_empty()
    {
        let (mut imported, nets) = super::import_sheet((*root.source).clone(), name, None, &[], &mut super::PlacementState::default(), progress)
            .map_err(super::Blocked::into_error)?;
        super::text_variables::finish(&mut imported, settings)?;
        check_shared_pins(&nets, &imported.project).map_err(|refusals| refusals.into_error(super::SCHEMATIC_REFUSED, &imported.report))?;
        return Ok(imported);
    }
    let structure = build_sheet_structure(occurrences, name).map_err(|error| {
        let mut lost = super::Refusals::default();
        for occurrence in occurrences {
            for (reason, count) in occurrence.source.lost.iter() {
                let file = &occurrence.file;
                lost.add(if count > 1 { format!("{file}: {reason} ({count}×)") } else { format!("{file}: {reason}") });
            }
        }
        if lost.is_empty() { error } else { lost.stop(error, super::SCHEMATIC_REFUSED, &Report::default()) }
    })?;
    let mut project = Arc::new(structure);
    let sheets = project.sheets().map(|sheet| sheet.target).collect::<Vec<_>>();
    let mut report = Report::default();
    let mut source = SheetNets::new();
    let mut placement = super::PlacementState {
        reserved: occurrences
            .iter()
            .flat_map(|occurrence| occurrence.placements.iter().map(|(reference, _)| reference))
            .filter(|reference| !reference.ends_with('?') && super::check_reference(reference).is_ok())
            .cloned()
            .collect(),
        ..Default::default()
    };
    // Every sheet is checked, so one attempt names every sheet's reasons. A refused sheet leaves
    // the project as it was and is never returned: any refusal fails the whole import.
    let mut refusals = super::Refusals::default();
    // Every reason set already named for a file, so a file used by several sheet symbols is
    // named once per distinct set, whatever order the sets come in.
    let mut refused_files = BTreeSet::<(&str, Vec<String>)>::new();
    for (done, (occurrence, sheet)) in occurrences.iter().zip(sheets).enumerate() {
        progress(super::Progress::Sheet(done, occurrences.len()));
        let mut schematic = (*occurrence.source).clone();
        let moved = enlarge_sheet_symbols(&mut schematic, &mut report);
        for (symbol, (reference, unit)) in schematic.symbols.iter_mut().zip(&occurrence.placements) {
            symbol.reference.clone_from(reference);
            symbol.unit = *unit;
            if symbol.reference_from == ReferenceSource::OtherRecord {
                symbol.reference_from = ReferenceSource::OwnRecord;
            }
        }
        let address = format!("{} ({})", occurrence.file, occurrence.instance_path);
        // Each attempt places into its own copy, kept only when the sheet imports, so a refused
        // or failed sheet leaves no components or references for a later sheet to reuse.
        let mut attempt = placement.clone();
        let (imported, groups) = match super::import_sheet(schematic, name, Some((Arc::clone(&project), sheet)), &moved, &mut attempt, progress) {
            Ok(done) => {
                placement = attempt;
                done
            }
            Err(super::Blocked::Refused(found, notes)) => {
                // A file used by several sheet symbols is named once for the same reasons.
                let reasons: Vec<String> = found.named.iter().chain(&found.more).cloned().collect();
                if refused_files.insert((occurrence.file.as_str(), reasons)) {
                    refusals.absorb(found, &address);
                }
                for (note, count) in notes.notes() {
                    report.add(note, count);
                }
                continue;
            }
            Err(super::Blocked::Failed(CommandError::CapExceeded(error))) => return Err(CommandError::CapExceeded(format!("{address}: {error}"))),
            Err(super::Blocked::Failed(error)) => {
                refusals.add(format!("{address}: {error}"));
                continue;
            }
        };
        for (note, count) in imported.report.notes() {
            report.add(note, count);
        }
        project = imported.project;
        source.extend(groups);
    }
    if !refusals.is_empty() {
        refusals.skip_check("connections between sheets");
        return Err(refusals.into_error(super::SCHEMATIC_REFUSED, &report));
    }
    check_shared_pins(&source, &project).map_err(|refusals| refusals.into_error(super::SCHEMATIC_REFUSED, &report))?;
    verify_nets(source, &project)?;
    let mut imported = Imported { project, report };
    super::text_variables::finish(&mut imported, settings)?;
    Ok(imported)
}

/// One thing a KiCad net reaches or is named by. Equal contacts are always on one net.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Contact {
    /// A part's pin, by native component and pin number.
    Terminal(u64, String),
    /// One placed unit's copy of a part's pin. Units can wire their copies of a pin they share
    /// apart, so copies of one pin are only equal within a unit.
    Copy {
        symbol: u64,
        component: u64,
        number: String,
        /// The part's reference in the file.
        reference: String,
    },
    Interface(u64),
    /// The net of every global label and power symbol of this name, on any sheet.
    Global(String),
    /// A name that stays on its sheet, by the sheet's position in the project.
    Local(usize, String),
}

/// Resolve KiCad's wired components separately on each source sheet. Explicit interface IDs and
/// global names are the only keys that can connect nets across sheet boundaries.
///
/// `segments` must be the authored wiring, without the stubs of `moved`; a sheet pin that
/// [`enlarge_sheet_symbols`] moved is resolved at its authored position. The result is then the
/// partition the KiCad source defines, which the imported wiring, stubs included, must match.
///
/// Each group also holds the names its net has on this sheet. Pins are [`Contact::Copy`], so
/// units that wire a shared pin apart stay in separate groups for [`check_shared_pins`].
pub(super) fn source_nets(
    schematic: &Schematic,
    segments: &[wiring::Segment],
    placed: &[Placed],
    converted: &BTreeMap<&str, symbols::Converted>,
    sheet: &Project,
    labels: &[(String, pcbcraft_kicad::Point)],
    moved: &[MovedPin],
) -> Result<SheetNets, CommandError> {
    let mut contacts = wiring::Contacts { pins: Vec::new(), labels: Vec::new(), power: Vec::new() };
    let on_sheet = |name: String| Contact::Local(sheet.sheet_index, name);
    let mut cuts: BTreeSet<_> = schematic.junctions.iter().map(|marker| marker.at).collect();
    for part in placed {
        let symbol = &schematic.symbols[part.source];
        let power = converted.get(symbol.lib_symbol.as_str()).and_then(|converted| converted.power_terminal.as_deref());
        for (number, point) in &part.pins {
            let key = Contact::Copy { symbol: part.symbol, component: part.component, number: number.clone(), reference: symbol.reference.clone() };
            if power == Some(number.as_str())
                && let Some(name) = symbol.property("Value")
            {
                // On its own sheet a power symbol of either kind joins labels and ports of its name.
                contacts.pins.push((on_sheet(name.to_owned()), *point));
                if !schematic.lib_symbols.get(&symbol.lib_symbol).is_some_and(|lib| lib.power_local) {
                    contacts.pins.push((Contact::Global(name.to_owned()), *point));
                }
            }
            contacts.pins.push((key, *point));
        }
    }
    for label in &schematic.labels {
        if label.kind == LabelKind::Global {
            contacts.pins.push((Contact::Global(label.name.clone()), label.at));
        }
        contacts.pins.push((on_sheet(label.name.clone()), label.at));
        cuts.insert(label.at);
    }
    for (end, point) in sheet.hierarchy_endpoints() {
        if let WireEndpoint::SheetPin(id) = end {
            let point = pcbcraft_kicad::Point { x_nm: point.x_nm, y_nm: point.y_nm };
            let authored = moved.iter().find(|pin| pin.to == point).map_or(point, |pin| pin.from);
            contacts.pins.push((Contact::Interface(id), authored));
        }
    }
    for (name, point) in labels {
        let label = sheet
            .hierarchical_labels()
            .iter()
            .find(|label| label.name == *name)
            .ok_or_else(|| CommandError::InvalidParams(format!("Missing native port for {name:?}.")))?;
        contacts.pins.push((Contact::Interface(label.id), *point));
        contacts.pins.push((on_sheet(name.clone()), *point));
    }
    cuts.extend(contacts.pins.iter().map(|(_, point)| *point));
    Ok(wiring::kicad_nets(&wiring::split(segments, &cuts), &contacts))
}

/// Merge the groups that share a contact, such as a port or a global name on several sheets.
fn joined(groups: impl IntoIterator<Item = BTreeSet<Contact>>) -> Vec<BTreeSet<Contact>> {
    let mut neighbors = BTreeMap::<Contact, Vec<Contact>>::new();
    for group in groups {
        if let Some(first) = group.first().cloned() {
            neighbors.entry(first.clone()).or_default();
            for contact in group.into_iter().skip(1) {
                neighbors.entry(first.clone()).or_default().push(contact.clone());
                neighbors.entry(contact).or_default().push(first.clone());
            }
        }
    }
    let mut out = Vec::new();
    while let Some(first) = neighbors.first_key_value().map(|(key, _)| key.clone()) {
        let mut pending = vec![first];
        let mut group = BTreeSet::new();
        while let Some(key) = pending.pop() {
            if let Some(next) = neighbors.remove(&key) {
                group.insert(key);
                pending.extend(next);
            }
        }
        out.push(group);
    }
    out
}

/// Refuse a file whose units wire a pin they share to differently named nets, naming each such
/// part and pin with both nets. KiCad keeps those nets apart, but the pin is one pad on the
/// board and one native terminal, so importing would merge them and drop a name.
///
/// `source` is every sheet's [`source_nets`]. Its groups with a name in common are one net, and
/// two nets may share a pin unless both are named. Nets are joined pin by pin, so two names that
/// meet only through unnamed nets are refused too, at the pin that brings them together.
/// `project` must already hold the file's text variables: names are compared as those spell
/// them, before any net is joined.
pub(super) fn check_shared_pins(source: &SheetNets, project: &Project) -> Result<(), super::Refusals> {
    let resolved = |name: &str| project.resolved_net_name(name).into_owned();
    let nets = joined(source.iter().map(|net| {
        let contacts = net.iter().map(|contact| match contact {
            Contact::Global(name) => Contact::Global(resolved(name)),
            Contact::Local(sheet, name) => Contact::Local(*sheet, resolved(name)),
            other => other.clone(),
        });
        contacts.collect()
    }));
    // One name of each net, with the sheet it stays on. Different nets never share a name here.
    let mut names: Vec<Option<(Option<usize>, &str)>> = Vec::new();
    let mut pins = BTreeMap::<(u64, &str), (&str, BTreeSet<usize>)>::new();
    for (index, net) in nets.iter().enumerate() {
        let mut named = None;
        for contact in net {
            match contact {
                Contact::Global(name) => named = named.or(Some((None, name.as_str()))),
                Contact::Local(sheet, name) => named = named.or(Some((Some(*sheet), name.as_str()))),
                Contact::Copy { component, number, reference, .. } => {
                    pins.entry((*component, number)).or_insert_with(|| (reference, BTreeSet::new())).1.insert(index);
                }
                Contact::Terminal(..) | Contact::Interface(_) => {}
            }
        }
        names.push(named);
    }
    let shown = |(sheet, name): (Option<usize>, &str)| match sheet.and_then(|index| project.sheets.get(index)) {
        Some(sheet) if project.sheets.len() > 1 => format!("`{name}` on sheet {}", sheet.sheet_name),
        _ => format!("`{name}`"),
    };
    let mut refusals = super::Refusals::default();
    let mut sets = wiring::Sets((0..nets.len()).collect());
    for ((_, number), (reference, on)) in pins {
        let mut on = on.into_iter();
        let Some(first) = on.next() else { continue };
        for other in on {
            let (from, to) = (sets.find(other), sets.find(first));
            if from == to {
                continue;
            }
            if let (Some(a), Some(b)) = (names[to], names[from]) {
                let (a, b) = (a.min(b), a.max(b));
                refusals.add(format!(
                    "{reference} pin {number} joins the net {} to the net {}: units of {reference} share the pin but wire it to different nets",
                    shown(a),
                    shown(b)
                ));
                continue;
            }
            names[to] = names[to].or(names[from]);
            sets.join(from, to);
        }
    }
    if refusals.is_empty() { Ok(()) } else { Err(refusals) }
}

/// Check that the native hierarchy connects exactly the pins and ports the sources do, with
/// every unit's copy of a shared pin as one pin.
fn verify_nets(source: SheetNets, project: &Project) -> Result<(), CommandError> {
    let copies: Vec<_> = source
        .iter()
        .flatten()
        .filter_map(|contact| match contact {
            Contact::Copy { component, number, .. } => Some(BTreeSet::from([contact.clone(), Contact::Terminal(*component, number.clone())])),
            _ => None,
        })
        .collect();
    let mut expected = BTreeSet::new();
    for mut group in joined(source.into_iter().chain(copies)) {
        group.retain(|contact| matches!(contact, Contact::Terminal(..) | Contact::Interface(_)));
        if !group.is_empty() {
            expected.insert(group);
        }
    }
    let graph = project.electrical_connectivity();
    let mut connected = BTreeMap::<_, BTreeSet<_>>::new();
    let mut bare = BTreeSet::new();
    for symbol in project.all_symbols() {
        for terminal in symbol.terminals() {
            let key = Contact::Terminal(symbol.component, terminal.number().to_owned());
            if let Some(index) = graph.net_index_for(terminal) {
                connected.entry(index).or_default().insert(key);
            } else {
                bare.insert(key);
            }
        }
    }
    let mut port_names = BTreeMap::new();
    for sheet in project.sheets.iter() {
        for label in sheet.labels.iter() {
            port_names.insert(label.id, format!("{} / {}", sheet.sheet_name, label.name));
            // The native graph joins both sides of each port. Use its child anchor
            // to compare one identity per port, just as the source partition does.
            let key = Contact::Interface(label.id);
            if let Some(index) = graph.overview_net_index(WireEndpoint::Label(label.id)) {
                connected.entry(index).or_default().insert(key);
            } else {
                bare.insert(key);
            }
        }
    }
    let grouped: BTreeSet<_> = connected.values().flatten().cloned().collect();
    let actual: BTreeSet<_> = connected.into_values().chain(bare.difference(&grouped).map(|key| BTreeSet::from([key.clone()]))).collect();
    if actual == expected {
        return Ok(());
    }
    let display = |group: &BTreeSet<Contact>| {
        let mut labels: Vec<_> = group
            .iter()
            .take(8)
            .filter_map(|contact| match contact {
                Contact::Terminal(part, pin) => project.components.get(part).map(|component| format!("{}.{}", component.reference(), pin)),
                Contact::Interface(id) => port_names.get(id).map(|name| format!("port {name}")),
                _ => None,
            })
            .collect();
        if group.len() > 8 {
            labels.push(format!("and {} more", group.len() - 8));
        }
        labels.join(", ")
    };
    let detail = expected
        .difference(&actual)
        .next()
        .and_then(|group| {
            let first = group.first()?;
            let found = actual.iter().find(|other| other.contains(first))?;
            Some(format!(" (source: {}; native: {})", display(group), display(found)))
        })
        .unwrap_or_default();
    Err(CommandError::InvalidParams(format!("The imported hierarchy's terminal or port connections differ from the KiCad sources{detail}.")))
}

struct Loader<F> {
    read: F,
    files: BTreeMap<String, (Arc<Schematic>, [u8; 32])>,
    active: BTreeSet<String>,
    paths: BTreeSet<String>,
    occurrences: Vec<Occurrence>,
    remaining: usize,
}

impl<F: FnMut(&str, usize) -> Result<String, String>> Loader<F> {
    /// Read and parse `file` once, returning the shared parse and its text's SHA-256. A repeated
    /// subsheet reuses the first read; a read beyond the remaining allowance is refused.
    fn source(&mut self, file: &str) -> Result<(Arc<Schematic>, [u8; 32]), CommandError> {
        if let Some((source, digest)) = self.files.get(file) {
            return Ok((Arc::clone(source), *digest));
        }
        let text = (self.read)(file, self.remaining.min(MAX_TEXT_BYTES)).map_err(|error| CommandError::InvalidParams(format!("{file}: {error}")))?;
        if text.len() > MAX_TEXT_BYTES {
            return Err(CommandError::CapExceeded(format!("{file}: a KiCad sheet exceeds {} MiB of source text.", MAX_TEXT_BYTES >> 20)));
        }
        self.remaining = self.remaining.checked_sub(text.len()).ok_or_else(|| {
            CommandError::CapExceeded(format!("{file}: the KiCad hierarchy exceeds {} MiB of source text.", MAX_HIERARCHY_BYTES >> 20))
        })?;
        let source = Arc::new(pcbcraft_kicad::read_schematic(&text).map_err(|error| CommandError::InvalidParams(format!("{file}: {error}")))?);
        if source.symbols.len() > super::MAX_SYMBOLS {
            return Err(CommandError::CapExceeded(format!("{file}: more than {} placed symbols.", super::MAX_SYMBOLS)));
        }
        let digest: [u8; 32] = <sha2::Sha256 as sha2::Digest>::digest(text.as_bytes()).into();
        self.files.insert(file.to_owned(), (Arc::clone(&source), digest));
        Ok((source, digest))
    }

    fn visit(&mut self, file: String, path: String, parent: Option<(usize, usize)>) -> Result<(), CommandError> {
        if !self.active.insert(file.clone()) {
            return Err(CommandError::InvalidParams(format!("{file}: a sheet cycle reaches this file again at {path}.")));
        }
        if !self.paths.insert(path.clone()) {
            return Err(CommandError::InvalidParams(format!("{file}: duplicate sheet occurrence {path}.")));
        }
        let index = self.occurrences.len();
        if index >= crate::sheets::MAX_SHEETS {
            return Err(CommandError::CapExceeded(format!("{file}: the hierarchy exceeds {} sheet occurrences.", crate::sheets::MAX_SHEETS)));
        }
        let (source, source_sha256) = self.source(&file)?;
        let root_records = self.occurrences.first().map_or(&source.legacy_instances, |root| &root.source.legacy_instances);
        let root_path = self.occurrences.first().map_or(path.as_str(), |root| root.instance_path.as_str());
        let placements = source
            .symbols
            .iter()
            .map(|symbol| placement(symbol, &path, root_path, root_records, parent.is_none()))
            .collect::<Result<_, _>>()
            .map_err(|error| CommandError::InvalidParams(format!("{file} ({path}): {error}")))?;
        self.occurrences.push(Occurrence {
            file: file.clone(),
            instance_path: path.clone(),
            source: Arc::clone(&source),
            parent,
            placements,
            source_sha256,
        });
        for (sheet, child) in source.sheets.iter().enumerate() {
            let child_file = resolve(&file, &child.file)
                .ok_or_else(|| CommandError::InvalidParams(format!("{file}: invalid child path {:?} in sheet {:?}.", child.file, child.name)))?;
            let id = child.uuid.as_deref().ok_or_else(|| {
                CommandError::InvalidParams(format!("{file}: sheet {:?} pointing to {child_file} has no sheet symbol UUID.", child.name))
            })?;
            self.visit(child_file, format!("{path}/{id}"), Some((index, sheet)))?;
        }
        self.active.remove(&file);
        Ok(())
    }
}

/// Select the reference for the actual sheet occurrence, never another project's first record.
fn placement(
    symbol: &PlacedSymbol,
    path: &str,
    root_path: &str,
    root_records: &BTreeMap<String, (String, Option<u32>)>,
    root: bool,
) -> Result<(String, u32), String> {
    let occurrence_record = |record: &&pcbcraft_kicad::schematic::Instance| record.path == path;
    let mut matches = symbol.instances.iter().filter(occurrence_record);
    if let Some(first) = matches.next() {
        let unit = first.unit.unwrap_or(symbol.declared_unit);
        if matches.any(|other| other.reference != first.reference || other.unit.unwrap_or(symbol.declared_unit) != unit) {
            return Err(format!("conflicting instance records for {}.", symbol.lib_symbol));
        }
        return Ok((first.reference.clone(), unit));
    }
    if let Some(uuid) = &symbol.uuid {
        let relative = path.strip_prefix(root_path).unwrap_or(path);
        let record = root_records.get(&format!("{relative}/{uuid}")).or_else(|| root_records.get(&format!("{path}/{uuid}")));
        if let Some((reference, unit)) = record {
            return Ok((reference.clone(), unit.unwrap_or(symbol.declared_unit)));
        }
    }
    if !root && !symbol.instances.is_empty() {
        return Err(format!("no matching instance record for {}.", symbol.lib_symbol));
    }
    Ok((symbol.reference.clone(), symbol.unit))
}

/// Resolve slash-delimited paths relative to the parent source's directory. A child may use
/// ".." within the project directory. Keep absolute paths and drive prefixes out of the map.
fn resolve(parent: &str, child: &str) -> Option<String> {
    if child.is_empty() || child.starts_with('/') || child.contains(['\\', ':', '\0']) {
        return None;
    }
    let mut parts: Vec<_> = parent.rsplit_once('/').map_or_else(Vec::new, |(folder, _)| folder.split('/').collect());
    for part in child.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            _ => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

#[cfg(test)]
mod tests;
