//! Symbol Editor pin table: review and edit every pin of the open symbol in one table.
//!
//! The dialog owns unapplied rows only. OK submits the field changes, added and deleted rows as
//! one [`Action::EditPins`] transaction, so a single Undo reverts them. Changed numbers of existing
//! pins change electrical identity; they are handed to the pin remap review afterwards rather than
//! applied here. Importing CSV/TSV stays with the separate pin-table preview.

use super::*;
use pcbcraft_chrome::{
    controls,
    library_workspace::{self, ColumnSort, RowMenuItem},
    shell,
    units::{self, Unit},
};
use pcbcraft_engine::{
    authoring::{Primitive, pin_edit::PinChange},
    schematic::{ElectricalType, PinAppearance, PinOrientation, PinStyle, Point},
};
use std::collections::{BTreeMap, BTreeSet};

/// Dialog width in logical points, giving the pin columns room for their editors.
const DIALOG_WIDTH: f32 = 980.0;
/// Minimum widths of the columns in [`HEADERS`], so headings and values such as `-12.7` stay whole.
const MIN_WIDTHS: [f32; 9] = [56.0, 72.0, 96.0, 124.0, 104.0, 96.0, 88.0, 72.0, 72.0];
/// The Unit filter's key for all units; unit IDs never contain `*`.
const ALL_UNITS: &str = "*";
/// Width of the Unit label and its dropdown above the table.
const UNIT_FILTER_WIDTH: f32 = 260.0;
/// Height of the scrolling table area.
const TABLE_HEIGHT: f32 = 420.0;
/// Electrical types in the order the Properties panel lists them.
const TYPES: [ElectricalType; 11] = [
    ElectricalType::Passive,
    ElectricalType::Input,
    ElectricalType::Output,
    ElectricalType::Bidirectional,
    ElectricalType::PowerIn,
    ElectricalType::PowerOut,
    ElectricalType::Unspecified,
    ElectricalType::TriState,
    ElectricalType::OpenCollector,
    ElectricalType::OpenEmitter,
    ElectricalType::NoConnect,
];
const TYPE_LABELS: [&str; 11] = [
    "Passive",
    "Input",
    "Output",
    "Bidirectional",
    "Power in",
    "Power out",
    "Unspecified",
    "Tri-state",
    "Open collector",
    "Open emitter",
    "No connect",
];
const STYLES: [PinStyle; 4] = [PinStyle::Line, PinStyle::Inverted, PinStyle::Clock, PinStyle::InvertedClock];
/// Live MCP option names of [`STYLES`], as the native format spells them.
const STYLE_KEYS: [&str; 4] = ["line", "inverted", "clock", "inverted_clock"];
const STYLE_LABELS: [&str; 4] = ["Line", "Inverted", "Clock", "Inverted clock"];
const ORIENTATIONS: [PinOrientation; 4] = [PinOrientation::Right, PinOrientation::Down, PinOrientation::Left, PinOrientation::Up];
/// Live MCP option names of [`ORIENTATIONS`], as the native format spells them.
const ORIENTATION_KEYS: [&str; 4] = ["right", "down", "left", "up"];
const ORIENTATION_LABELS: [&str; 4] = ["Right", "Down", "Left", "Up"];
/// Column headers; the first is the unit, shown only for symbols with more than one unit.
/// Live MCP target names of the columns in [`HEADERS`].
const COLUMN_KEYS: [&str; 9] = ["unit", "number", "name", "type", "style", "orientation", "length", "x", "y"];
/// Live MCP target prefix of the pin table, matching its form's `primary` and `cancel` targets.
const HANDLE: &str = "library_pin_list";
const HEADERS: [&str; 9] = ["Unit", "Number", "Name", "Electrical type", "Style", "Orientation", "Length (mm)", "X (mm)", "Y (mm)"];
/// Seconds after the last typed letter in a dropdown cell before typing starts a new search.
const TYPE_AHEAD_SECONDS: f64 = 1.0;
/// The row context menu, in the order of [`RowAction::ALL`]. Item `key`s are the live MCP target
/// suffixes `library_pin_list:pin-{key}:menu:{key}`.
const ROW_MENU: [RowMenuItem<'static>; 3] = [
    RowMenuItem { key: "insert_above", label: "Insert pin above", shortcut: "Ctrl+Shift+=", separated: false, enabled: true, danger: false },
    RowMenuItem { key: "insert_below", label: "Insert pin below", shortcut: "Ctrl+=", separated: false, enabled: true, danger: false },
    RowMenuItem { key: "delete", label: "Delete pin", shortcut: "Ctrl+-", separated: true, enabled: true, danger: true },
];

/// A key that moves or ends the edit of the current cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CellKey {
    /// Tab: the next editable cell.
    Next,
    /// Shift+Tab: the previous editable cell.
    Previous,
    /// Enter: the first editable cell of the next row, adding a pin after the last row.
    NextRow,
    /// Escape: restore the cell and end the edit.
    Cancel,
}

/// An action of the row context menu, also reachable by its shortcut on the edited row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RowAction {
    InsertAbove,
    InsertBelow,
    Delete,
}

impl RowAction {
    /// Every action, in the order of [`ROW_MENU`].
    const ALL: [Self; 3] = [Self::InsertAbove, Self::InsertBelow, Self::Delete];
}

/// Whether `event` is a key the table reads for the edited cell ([`Draft::keyboard`]): Tab,
/// Enter, Escape or a row shortcut.
fn is_table_key(event: &egui::Event) -> bool {
    use egui::Key;
    match event {
        egui::Event::Key { key: Key::Tab | Key::Enter | Key::Escape, pressed: true, .. } => true,
        egui::Event::Key { key: Key::Plus | Key::Equals | Key::Minus, pressed: true, modifiers, .. } => modifiers.command,
        _ => false,
    }
}

/// Whether `event` changes the text of a focused editor: typed or pasted text, or a key press.
fn is_typing(event: &egui::Event) -> bool {
    matches!(event, egui::Event::Text(_) | egui::Event::Paste(_) | egui::Event::Key { pressed: true, .. })
}

/// One editable pin row. Lengths and coordinates stay as typed text until OK parses them.
#[derive(Clone, Debug)]
struct Row {
    /// Dialog-local identity, stable while rows are sorted, added or deleted.
    key: u64,
    /// Position in the listed order, the order an unsorted table shows: opened rows, with added
    /// rows at the end and inserted rows next to the row they were inserted at.
    listed: u64,
    unit: String,
    /// The pin's primitive ID, or `None` for a row added in this dialog.
    object: Option<u64>,
    /// The pin as it was when the dialog opened, which keeps fields the table does not show.
    original: Option<Primitive>,
    number: String,
    name: String,
    electrical_type: usize,
    style: usize,
    orientation: usize,
    /// Empty for a pin without a native lead, which keeps it that way.
    length: String,
    x: String,
    y: String,
}

/// What happened to one drawn cell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CellEvent {
    /// A click on a cell the table edits.
    Edit,
    /// The edit of this cell ended.
    Done,
    /// A click on a read-only cell.
    Pick,
}

/// Unapplied pin-table rows belong to the dialog, not the symbol document.
#[derive(Debug)]
pub(crate) struct Draft {
    pub(super) document: u64,
    revision: u64,
    units: Vec<String>,
    /// The unit the editor shows, which receives added pins while all units are listed.
    active_unit: String,
    rows: Vec<Row>,
    deleted: Vec<(String, u64)>,
    next_key: u64,
    sort: ColumnSort,
    /// Index into `units`, or `None` for all units.
    unit_filter: Option<usize>,
    /// The cell being edited, by row key and [`HEADERS`] column.
    editing: Option<(u64, usize)>,
    /// The row clicked or edited last, whose pin the canvas highlights.
    picked: Option<u64>,
    /// The edited cell opened this frame, so its field takes the keyboard.
    opened: bool,
    /// The edited row as it was when the edit started, which Escape restores the cell from.
    before: Option<Row>,
    /// Letters typed into the edited dropdown cell, and when the last one was typed.
    typed: (String, f64),
    /// Input held back for the next frame: a table key and what followed it, when text was typed
    /// before it in the same frame ([`Self::keyboard`]).
    deferred: Vec<egui::Event>,
    error: Option<String>,
    notice: Option<String>,
    #[cfg(not(target_arch = "wasm32"))]
    export_job: Option<std::sync::mpsc::Receiver<Result<Option<String>, String>>>,
}

/// Format nanometres as millimetres without trailing zeros.
fn mm(nm: i64) -> String {
    format!("{}", nm as f64 / 1_000_000.0)
}

/// Position of a value in a constant option list, falling back to the first option.
fn index_of<T: PartialEq>(options: &[T], value: &T) -> usize {
    options.iter().position(|option| option == value).unwrap_or(0)
}

impl Row {
    /// Build a row from an existing pin primitive of `unit`; other primitives yield `None`.
    fn from_pin(key: u64, unit: &str, object: u64, primitive: &Primitive) -> Option<Self> {
        let Primitive::Pin { number, name, electrical_type, at, appearance, .. } = primitive else {
            return None;
        };
        let appearance_or_default = appearance.clone().unwrap_or_default();
        Some(Self {
            key,
            listed: key,
            unit: unit.into(),
            object: Some(object),
            original: Some(primitive.clone()),
            number: number.clone(),
            name: name.clone().unwrap_or_default(),
            electrical_type: index_of(&TYPES, electrical_type),
            style: index_of(&STYLES, &appearance_or_default.style),
            orientation: index_of(&ORIENTATIONS, &appearance_or_default.orientation),
            length: appearance.as_ref().map(|a| mm(a.length_nm)).unwrap_or_default(),
            x: mm(at.x_nm),
            y: mm(at.y_nm),
        })
    }

    /// The text of a column, used for sorting and CSV export.
    fn cell(&self, column: usize) -> &str {
        match column {
            0 => &self.unit,
            1 => &self.number,
            2 => &self.name,
            3 => TYPE_LABELS[self.electrical_type],
            4 => STYLE_LABELS[self.style],
            5 => ORIENTATION_LABELS[self.orientation],
            6 => &self.length,
            7 => &self.x,
            _ => &self.y,
        }
    }

    /// Parse the row into a pin with `number`, keeping fields the table does not show.
    ///
    /// An empty length keeps a pin without a native lead unchanged; a length on such a pin gives
    /// it a default lead with the chosen style and orientation. Errors name the row's number.
    fn primitive(&self, number: &str) -> Result<Primitive, String> {
        let label = if self.number.trim().is_empty() { "a new pin".to_owned() } else { format!("pin {}", self.number) };
        let length = |text: &str, what: &str| units::parse_length(text, Unit::Mm).map_err(|e| format!("{what} of {label}: {e}"));
        let at = Point { x_nm: length(&self.x, "X")?, y_nm: length(&self.y, "Y")? };
        let (alternates, internal_pull, pull_resistance_range, previous) = match &self.original {
            Some(Primitive::Pin { alternates, internal_pull, pull_resistance_range, appearance, .. }) => {
                (alternates.clone(), *internal_pull, *pull_resistance_range, appearance.clone())
            }
            _ => (Vec::new(), None, None, Some(PinAppearance::default())),
        };
        let appearance = if self.length.trim().is_empty() && previous.is_none() {
            None
        } else {
            let length_nm = length(&self.length, "Length")?;
            Some(PinAppearance { orientation: ORIENTATIONS[self.orientation], length_nm, style: STYLES[self.style], ..previous.unwrap_or_default() })
        };
        let name = self.name.trim();
        Ok(Primitive::Pin {
            number: number.into(),
            name: (!name.is_empty()).then(|| name.to_owned()),
            electrical_type: TYPES[self.electrical_type],
            alternates,
            internal_pull,
            pull_resistance_range,
            at,
            appearance,
        })
    }
}

impl Draft {
    /// Collect every pin of every unit, in drawing order, for one document revision.
    pub(super) fn new(document: u64, revision: u64, item: &Item) -> Self {
        let mut units: Vec<String> = if item.unit_order.is_empty() { vec![item.unit.clone()] } else { item.unit_order.clone() };
        for unit in std::iter::once(&item.unit).chain(item.other_units.keys()) {
            if !units.contains(unit) {
                units.push(unit.clone());
            }
        }
        let mut rows = Vec::new();
        for unit in &units {
            let objects = if *unit == item.unit { Some(&item.objects) } else { item.other_units.get(unit) };
            for (object, primitive) in objects.into_iter().flatten() {
                if let Some(row) = Row::from_pin(rows.len() as u64, unit, *object, primitive) {
                    rows.push(row);
                }
            }
        }
        rows.sort_by(|a, b| {
            a.unit_rank(&units).cmp(&b.unit_rank(&units)).then_with(|| pcbcraft_chrome::library_workspace::natural_cmp(&a.number, &b.number))
        });
        // The listed order is the order the table opens in, then added rows.
        for (key, row) in rows.iter_mut().enumerate() {
            row.key = key as u64;
            row.listed = key as u64;
        }
        let next_key = rows.len() as u64;
        Self {
            document,
            revision,
            units,
            active_unit: item.unit.clone(),
            rows,
            deleted: Vec::new(),
            next_key,
            sort: ColumnSort::default(),
            unit_filter: None,
            editing: None,
            picked: None,
            opened: false,
            before: None,
            typed: (String::new(), 0.0),
            deferred: Vec::new(),
            error: None,
            notice: None,
            #[cfg(not(target_arch = "wasm32"))]
            export_job: None,
        }
    }

    /// Pin count, number range and numbers repeated within one unit. A number shown in several
    /// units is one shared terminal, not a duplicate.
    fn summary(&self) -> (usize, String, Vec<String>) {
        let mut numbers: Vec<&str> = self.rows.iter().map(|row| row.number.as_str()).filter(|n| !n.trim().is_empty()).collect();
        numbers.sort_by(|a, b| pcbcraft_chrome::library_workspace::natural_cmp(a, b));
        numbers.dedup();
        let range = match (numbers.first(), numbers.last()) {
            (Some(first), Some(last)) if first == last => (*first).to_owned(),
            (Some(first), Some(last)) => format!("{first}–{last}"),
            _ => "none".into(),
        };
        let mut seen = BTreeSet::new();
        let mut duplicates = BTreeSet::new();
        for row in &self.rows {
            if !seen.insert((row.unit.as_str(), row.number.as_str())) {
                duplicates.insert(row.number.clone());
            }
        }
        (self.rows.len(), range, duplicates.into_iter().collect())
    }

    /// Add a pin to the filtered unit, or to the active unit when all units are shown, numbered
    /// after the highest number. It continues the unit's last row: the same X, style, orientation
    /// and lead length, one pin pitch below the lowest pin on that X, comparing X as a length so
    /// `0` and `0.0` are one column. An empty unit starts at the origin with the default lead.
    ///
    /// The added pin's first editable cell starts editing, as after Enter on the last row: Unit
    /// with several units, Number otherwise.
    ///
    /// When the highest number has no successor, no row is added, no edit starts and the draft
    /// keeps an error that asks for the number to be corrected.
    fn add_row(&mut self) {
        let unit = self.unit_filter.and_then(|index| self.units.get(index)).unwrap_or(&self.active_unit).clone();
        if let Some(key) = self.add_row_to(unit) {
            self.begin_row(key);
        }
    }

    /// The number after the highest numeric pin number, or `None` with the draft's error set when
    /// the highest number has no successor.
    fn next_number(&mut self) -> Option<String> {
        let highest = self.rows.iter().filter_map(|row| row.number.trim().parse::<u64>().ok()).max();
        let number = highest.map_or(Some(1), |n| n.checked_add(1));
        if number.is_none() {
            self.error = Some(format!("Pin number {} is the highest possible number. Correct it before adding a pin.", u64::MAX));
        }
        number.map(|number| number.to_string())
    }

    /// [`Self::add_row`] for `unit`. Returns the added row's key, or `None` when no number is free.
    fn add_row_to(&mut self, unit: String) -> Option<u64> {
        let number = self.next_number()?;
        let default = PinAppearance::default();
        let (x, style, orientation, length) = match self.rows.iter().rev().find(|row| row.unit == unit) {
            Some(last) => {
                (last.x.clone(), last.style, last.orientation, if last.length.is_empty() { mm(default.length_nm) } else { last.length.clone() })
            }
            None => ("0".into(), index_of(&STYLES, &default.style), index_of(&ORIENTATIONS, &default.orientation), mm(default.length_nm)),
        };
        let column = units::parse_length(&x, Unit::Mm).ok();
        let lowest = self
            .rows
            .iter()
            .filter(|row| row.unit == unit && column.map_or(row.x == x, |x_nm| units::parse_length(&row.x, Unit::Mm) == Ok(x_nm)))
            .filter_map(|row| units::parse_length(&row.y, Unit::Mm).ok())
            .max();
        let y = lowest.map_or(0, |y| y + pcbcraft_engine::schematic::GRID_NM * 2);
        let key = self.next_key;
        self.rows.push(Row {
            key,
            listed: self.rows.iter().map(|row| row.listed + 1).max().unwrap_or(0),
            unit,
            object: None,
            original: None,
            number,
            name: String::new(),
            electrical_type: index_of(&TYPES, &ElectricalType::Passive),
            style,
            orientation,
            length,
            x,
            y: mm(y),
        });
        self.next_key += 1;
        Some(key)
    }

    /// Insert a pin next to the row `at`, above or below it, and return its key. The new pin takes
    /// that row's unit, the next free number ([`Self::next_number`]) and its lead: the same X,
    /// style, orientation and length, one pin pitch above or below its pin. The row is placed next
    /// to `at` in the displayed and the listed order without resorting, so a sorted table moves
    /// it once an edit ends in the sorted column. Returns `None` for an unknown row or when no
    /// number is free.
    fn insert_row(&mut self, at: u64, below: bool) -> Option<u64> {
        let index = self.rows.iter().position(|row| row.key == at)?;
        let number = self.next_number()?;
        let neighbour = &self.rows[index];
        let pitch = pcbcraft_engine::schematic::GRID_NM * 2;
        let y = units::parse_length(&neighbour.y, Unit::Mm).map_or_else(|_| neighbour.y.clone(), |y| mm(if below { y + pitch } else { y - pitch }));
        let length = if neighbour.length.trim().is_empty() { mm(PinAppearance::default().length_nm) } else { neighbour.length.clone() };
        let listed = neighbour.listed + u64::from(below);
        let row = Row {
            key: self.next_key,
            listed,
            unit: neighbour.unit.clone(),
            object: None,
            original: None,
            number,
            name: String::new(),
            electrical_type: index_of(&TYPES, &ElectricalType::Passive),
            style: neighbour.style,
            orientation: neighbour.orientation,
            length,
            x: neighbour.x.clone(),
            y,
        };
        for other in &mut self.rows {
            if other.listed >= listed {
                other.listed += 1;
            }
        }
        self.rows.insert(index + usize::from(below), row);
        self.next_key += 1;
        Some(self.next_key - 1)
    }

    /// Whether the draft holds anything OK would apply: a deleted or added row, a changed number,
    /// or a row whose pin differs from the one it was opened with. A row that does not parse counts
    /// as changed, since its typed text would otherwise be lost.
    fn has_edits(&self) -> bool {
        !self.deleted.is_empty()
            || self.rows.iter().any(|row| match &row.original {
                Some(original @ Primitive::Pin { number, .. }) => {
                    row.number.trim() != number || row.primitive(number).map_or(true, |primitive| primitive != *original)
                }
                _ => true,
            })
    }

    /// Remove a row; an existing pin is remembered for deletion on OK.
    fn delete_row(&mut self, key: u64) {
        if let Some(index) = self.rows.iter().position(|row| row.key == key) {
            let row = self.rows.remove(index);
            if let Some(object) = row.object {
                self.deleted.push((row.unit, object));
            }
        }
    }

    /// Translate the rows into one pin transaction plus the renumbering left for the remap review.
    ///
    /// Existing pins keep their number in the transaction; a changed number is returned as a map
    /// from the current terminal number to the new one. Unchanged rows produce no change. Errors
    /// report the first row that does not parse, a missing number, a terminal shown in several
    /// units whose rows were given different new numbers, and an added pin that uses a number
    /// being renumbered: the remap review renumbers by terminal and would renumber it too.
    fn changes(&self) -> Result<(Vec<PinChange>, BTreeMap<String, String>), String> {
        let mut changes: Vec<PinChange> =
            self.deleted.iter().map(|(unit, object)| PinChange::Delete { unit: unit.clone(), object: *object }).collect();
        let mut targets: BTreeMap<String, String> = BTreeMap::new();
        let mut added = Vec::new();
        for row in &self.rows {
            let number = row.number.trim();
            if number.is_empty() {
                return Err("Every pin needs a number.".into());
            }
            match (row.object, &row.original) {
                (Some(object), Some(original @ Primitive::Pin { number: before, .. })) => {
                    let primitive = row.primitive(before)?;
                    if primitive != *original {
                        changes.push(PinChange::Replace { unit: row.unit.clone(), object, primitive });
                    }
                    if targets.insert(before.clone(), number.into()).is_some_and(|other| other != number) {
                        return Err(format!("Pin {before} appears in several units; give it the same new number in each."));
                    }
                }
                _ => {
                    added.push(number.to_owned());
                    changes.push(PinChange::Insert { unit: row.unit.clone(), primitive: row.primitive(number)? });
                }
            }
        }
        let remaps: BTreeMap<String, String> = targets.into_iter().filter(|(before, after)| before != after).collect();
        if let Some(number) = added.iter().find(|number| remaps.contains_key(*number) || remaps.values().any(|after| after == *number)) {
            return Err(format!("Pin {number} is being renumbered. Apply the renumbering first, then add the new pin."));
        }
        Ok((changes, remaps))
    }

    /// Reorder the rows by the selected sort, starting from the listed order ([`Row::listed`]),
    /// so rows keep their keys and with them the edited cell and delete targets.
    fn resort(&mut self) {
        self.rows.sort_by_key(|row| row.listed);
        let sort = self.sort;
        let first = self.first_column();
        sort.apply(&mut self.rows, |row, index| row.cell(index + first));
    }

    /// The [`HEADERS`] column of the table's first displayed column: Unit only for several units.
    fn first_column(&self) -> usize {
        if self.units.len() > 1 { 0 } else { 1 }
    }

    /// Keys of the rows the unit filter shows, in the displayed order.
    fn shown_keys(&self) -> Vec<u64> {
        self.rows.iter().filter(|row| self.shows(row)).map(|row| row.key).collect()
    }

    /// The displayed columns of row `key` that the table edits, left to right.
    fn editable_cells(&self, key: u64) -> Vec<usize> {
        let first = self.first_column();
        self.rows
            .iter()
            .find(|row| row.key == key)
            .map_or_else(Vec::new, |row| (first..HEADERS.len()).filter(|&column| row.editable(column)).collect())
    }

    /// Start editing a cell: its editor opens and takes the keyboard, the row is kept for Escape
    /// and its pin is the one the canvas highlights.
    fn begin_edit(&mut self, key: u64, column: usize) {
        self.editing = Some((key, column));
        self.picked = Some(key);
        self.opened = true;
        self.before = self.rows.iter().find(|row| row.key == key).cloned();
        self.typed.0.clear();
    }

    /// End the edit of the current cell, keeping its value.
    fn end_edit(&mut self) {
        self.editing = None;
        self.before = None;
        self.typed.0.clear();
    }

    /// Start editing the first editable cell of row `key`, or end the edit when it has none.
    fn begin_row(&mut self, key: u64) {
        match self.editable_cells(key).first() {
            Some(&column) => self.begin_edit(key, column),
            None => self.end_edit(),
        }
    }

    /// Apply a cell key to the edited cell. Tab and Shift+Tab move to the next or previous editable
    /// cell, continuing on the next or previous row and staying put past the table's ends. Enter
    /// moves to the first editable cell of the next row; on the last row it adds a pin to that
    /// row's unit, as Add pin does, and edits it. Escape restores the cell and ends the edit.
    ///
    /// Returns whether the rows should be resorted: an edit left or was cancelled in the sorted
    /// column, which may hold an inserted row out of place, or a pin was added. Does nothing
    /// without an edited cell.
    fn cell_key(&mut self, cell_key: CellKey) -> bool {
        let Some((key, column)) = self.editing else { return false };
        let leaves_sorted = self.sort.column() == Some(column.wrapping_sub(self.first_column()));
        let shown = self.shown_keys();
        let row = shown.iter().position(|&shown| shown == key);
        let cells = self.editable_cells(key);
        let at = cells.iter().position(|&cell| cell == column);
        match cell_key {
            CellKey::Cancel => {
                if let (Some(before), Some(row)) = (self.before.take(), self.rows.iter_mut().find(|row| row.key == key)) {
                    row.restore(column, &before);
                }
                self.follow_unit_of(key);
                self.end_edit();
                return leaves_sorted;
            }
            CellKey::Next => match at.and_then(|at| cells.get(at + 1)) {
                Some(&next) => self.begin_edit(key, next),
                None => match row.and_then(|row| shown.get(row + 1)) {
                    Some(&next) => self.begin_row(next),
                    None => return false,
                },
            },
            CellKey::Previous => match at.filter(|&at| at > 0).map(|at| cells[at - 1]) {
                Some(previous) => self.begin_edit(key, previous),
                None => match row.filter(|&row| row > 0).map(|row| shown[row - 1]) {
                    Some(previous) => match self.editable_cells(previous).last() {
                        Some(&last) => self.begin_edit(previous, last),
                        None => return false,
                    },
                    None => return false,
                },
            },
            CellKey::NextRow => match row.and_then(|row| shown.get(row + 1)) {
                Some(&next) => self.begin_row(next),
                None => {
                    let unit = self.rows.iter().find(|row| row.key == key).map(|row| row.unit.clone()).unwrap_or_default();
                    match self.add_row_to(unit) {
                        Some(added) => {
                            self.begin_row(added);
                            return true;
                        }
                        None => self.end_edit(),
                    }
                }
            },
        }
        leaves_sorted
    }

    /// Apply a row action to row `key`. An inserted pin's first editable cell starts editing. A
    /// deleted row that held the edited cell hands the edit to the same column of the row shown
    /// after it, or before it on the last row, so typing can continue; otherwise the edit ends.
    fn row_action(&mut self, key: u64, action: RowAction) {
        match action {
            RowAction::InsertAbove | RowAction::InsertBelow => {
                if let Some(inserted) = self.insert_row(key, action == RowAction::InsertBelow) {
                    self.begin_row(inserted);
                }
            }
            RowAction::Delete => {
                let shown = self.shown_keys();
                let edited = self.editing.filter(|(edited, _)| *edited == key).map(|(_, column)| column);
                self.delete_row(key);
                let Some(column) = edited else { return };
                let row = shown.iter().position(|&shown| shown == key);
                match row.and_then(|row| shown.get(row + 1).or_else(|| row.checked_sub(1).and_then(|row| shown.get(row)))) {
                    Some(&next) if self.editable_cells(next).contains(&column) => self.begin_edit(next, column),
                    Some(&next) => self.begin_row(next),
                    None => self.end_edit(),
                }
            }
        }
    }

    /// Pick an option of the edited dropdown cell from typed text: letters typed within
    /// [`TYPE_AHEAD_SECONDS`] of each other search option labels by prefix, ignoring case, and a
    /// letter that extends no match starts a new search. Up and Down step through the options.
    /// An added pin's Unit cell picks among the symbol's units the same way. Does nothing unless a
    /// dropdown cell is being edited.
    fn type_to_select(&mut self, text: &str, step: i32, now: f64) {
        let Some((key, column @ (0 | 3..=5))) = self.editing else { return };
        let Some(row) = self.rows.iter_mut().find(|row| row.key == key) else { return };
        let unit_labels: Vec<&str> = self.units.iter().map(String::as_str).collect();
        let mut unit = unit_labels.iter().position(|unit| *unit == row.unit).unwrap_or(0);
        let (value, labels): (&mut usize, &[&str]) = match column {
            0 => (&mut unit, &unit_labels[..]),
            3 => (&mut row.electrical_type, &TYPE_LABELS[..]),
            4 => (&mut row.style, &STYLE_LABELS[..]),
            _ => (&mut row.orientation, &ORIENTATION_LABELS[..]),
        };
        if step != 0 {
            *value = (*value as i32 + step).clamp(0, labels.len() as i32 - 1) as usize;
            self.typed.0.clear();
        }
        let find = |typed: &str| labels.iter().position(|label| label.to_lowercase().starts_with(&typed.to_lowercase()));
        for letter in text.chars().filter(|letter| !letter.is_control()) {
            if now - self.typed.1 > TYPE_AHEAD_SECONDS {
                self.typed.0.clear();
            }
            self.typed.1 = now;
            self.typed.0.push(letter);
            if find(&self.typed.0).is_none() {
                self.typed.0 = letter.to_string();
            }
            if let Some(found) = find(&self.typed.0) {
                *value = found;
            }
        }
        if column == 0
            && let Some(name) = unit_labels.get(unit)
        {
            row.unit = (*name).to_owned();
            self.follow_unit_of(key);
        }
    }

    /// Point an active unit filter at row `key`'s unit when the filter hides that row, so a pin
    /// whose Unit cell picks another unit stays shown and the keyboard keeps moving through the
    /// rows of its unit. Returns whether the filter changed; does nothing for an unknown row, a
    /// shown row or while all units are shown.
    fn follow_unit_of(&mut self, key: u64) -> bool {
        let Some(unit) = self.rows.iter().find(|row| row.key == key).filter(|row| !self.shows(row)).map(|row| row.unit.clone()) else {
            return false;
        };
        self.unit_filter = self.units.iter().position(|name| *name == unit);
        true
    }

    /// Read the table's keys for the edited cell from this frame's input and apply them, before the
    /// dialog's form sees them: Tab, Shift+Tab, Enter and Escape move or end the edit, so they never
    /// reach egui focus or the dialog's OK and Cancel; the row shortcuts insert or delete pins at
    /// the edited row; letters and Up/Down pick an option in a dropdown cell. Ctrl+= and Ctrl+-
    /// are taken from egui's interface zoom while a cell is edited. Returns whether the rows should
    /// be resorted.
    ///
    /// Input is applied in event order: when text or an editing key precedes a table key in the
    /// same frame, the table key and everything after it wait for the next frame, so the edited
    /// cell's editor takes the text first; held input is replayed even if the edit has ended. Escape
    /// with a row menu open closes the menu and leaves any edit as it is.
    fn keyboard(&mut self, ctx: &Context) -> bool {
        use egui::{Key, Modifiers};
        let deferred = std::mem::take(&mut self.deferred);
        let editing = self.editing.is_some();
        let held = ctx.input_mut(|input| {
            let mut events = deferred;
            events.append(&mut input.events);
            input.events = events;
            let at = input.events.iter().position(is_table_key).filter(|_| editing)?;
            input.events[..at].iter().any(is_typing).then(|| input.events.split_off(at))
        });
        if let Some(held) = held {
            self.deferred = held;
            ctx.request_repaint();
        }
        let rows: Vec<String> = self.shown_keys().iter().map(|key| format!("pin-{key}")).collect();
        if ctx.input(|input| input.key_pressed(Key::Escape)) && library_workspace::close_row_menu(ctx, HANDLE, rows.iter().map(String::as_str)) {
            ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
            return false;
        }
        let Some((key, column)) = self.editing else { return false };
        let command_shift = Modifiers::COMMAND | Modifiers::SHIFT;
        let (cell_key, action, text, step, now) = ctx.input_mut(|input| {
            let cell_key = if input.consume_key(Modifiers::SHIFT, Key::Tab) {
                Some(CellKey::Previous)
            } else if input.consume_key(Modifiers::NONE, Key::Tab) {
                Some(CellKey::Next)
            } else if input.consume_key(Modifiers::NONE, Key::Enter) {
                Some(CellKey::NextRow)
            } else if input.consume_key(Modifiers::NONE, Key::Escape) {
                Some(CellKey::Cancel)
            } else {
                None
            };
            // Match the shifted chords first: an unshifted match also accepts Shift.
            let action = if input.consume_key(command_shift, Key::Plus)
                || input.consume_key(command_shift, Key::Equals)
                || input.consume_key(Modifiers::COMMAND, Key::Plus)
            {
                Some(RowAction::InsertAbove)
            } else if input.consume_key(Modifiers::COMMAND, Key::Equals) {
                Some(RowAction::InsertBelow)
            } else if input.consume_key(Modifiers::COMMAND, Key::Minus) {
                Some(RowAction::Delete)
            } else {
                None
            };
            let mut text = String::new();
            let mut step = 0;
            if matches!(column, 0 | 3..=5) {
                input.events.retain(|event| match event {
                    egui::Event::Text(typed) => {
                        text.push_str(typed);
                        false
                    }
                    _ => true,
                });
                step = i32::from(input.consume_key(Modifiers::NONE, Key::ArrowDown)) - i32::from(input.consume_key(Modifiers::NONE, Key::ArrowUp));
            }
            (cell_key, action, text, step, input.time)
        });
        self.type_to_select(&text, step, now);
        if let Some(action) = action {
            self.row_action(key, action);
            return false;
        }
        cell_key.is_some_and(|cell_key| self.cell_key(cell_key))
    }

    /// Whether the dialog shows `row` under the unit filter.
    fn shows(&self, row: &Row) -> bool {
        self.unit_filter.and_then(|index| self.units.get(index)).is_none_or(|unit| row.unit == *unit)
    }

    /// The displayed rows as comma-separated text with a header: those the unit filter shows, in
    /// the displayed order. Every column is written, including Unit for a single-unit symbol.
    fn csv(&self) -> String {
        let quote = |text: &str| if text.contains([',', '"', '\n']) { format!("\"{}\"", text.replace('"', "\"\"")) } else { text.to_owned() };
        let mut text = HEADERS.join(",");
        text.push('\n');
        for row in self.rows.iter().filter(|row| self.shows(row)) {
            text.push_str(&(0..HEADERS.len()).map(|column| quote(row.cell(column))).collect::<Vec<_>>().join(","));
            text.push('\n');
        }
        text
    }

    /// Whether a file export is still waiting for its file dialog or write.
    fn is_exporting(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        return self.export_job.is_some();
        #[cfg(target_arch = "wasm32")]
        false
    }

    /// Collect a finished file export, reporting where the table was saved or why it failed.
    /// A worker that ended without a result clears the job silently, so a new export can start.
    #[cfg(not(target_arch = "wasm32"))]
    fn poll_export(&mut self) {
        let Some(job) = &self.export_job else { return };
        match job.try_recv() {
            Ok(Ok(Some(name))) => {
                self.notice = Some(format!("Saved the pin table to {name}."));
                self.export_job = None;
            }
            Ok(Ok(None)) => self.export_job = None,
            Ok(Err(error)) => {
                self.error = Some(error);
                self.export_job = None;
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => {}
            Err(std::sync::mpsc::TryRecvError::Disconnected) => self.export_job = None,
        }
    }

    /// Ask for a file on a background thread and write the table there as CSV.
    ///
    /// The worker owns a snapshot of the rows and touches no document, so the dialog stays
    /// responsive and the symbol cannot change through it. One export runs at a time. Closing the
    /// dialog drops the receiver without cancelling the file dialog; a file chosen afterwards is
    /// still written, and its result is discarded.
    #[cfg(not(target_arch = "wasm32"))]
    fn start_export(&mut self, ctx: &Context) {
        if self.export_job.is_some() {
            return;
        }
        let text = self.csv();
        let (send, receive) = std::sync::mpsc::sync_channel(1);
        let picker = crate::native_picker::NativePicker::start(ctx);
        let spawned = std::thread::Builder::new().name("pin-table-export".into()).spawn(move || {
            let outcome = match rfd::FileDialog::new().set_title("Save pin table").add_filter("CSV", &["csv"]).set_file_name("pins.csv").save_file() {
                Some(path) => std::fs::write(&path, text)
                    .map(|()| Some(path.file_name().and_then(|name| name.to_str()).unwrap_or("the file").to_owned()))
                    .map_err(|error| format!("Could not save the pin table: {error}")),
                None => Ok(None),
            };
            let _ = send.send(outcome);
            drop(picker);
        });
        match spawned {
            Ok(_) => self.export_job = Some(receive),
            Err(error) => self.error = Some(format!("Could not start the file dialog: {error}")),
        }
    }
}

impl Row {
    /// Drawing-order position of the row's unit, for the initial ordering.
    fn unit_rank(&self, units: &[String]) -> usize {
        units.iter().position(|unit| *unit == self.unit).unwrap_or(usize::MAX)
    }
}

/// Whether `text` is a length the table accepts in `column`: a lead length may be empty.
fn valid_length(column: usize, text: &str) -> bool {
    (column == 6 && text.trim().is_empty()) || units::parse_length(text, Unit::Mm).is_ok()
}

impl Row {
    /// Whether the value in [`HEADERS`] column `column` will not apply: a missing number or a
    /// length that is not in millimetres.
    fn invalid(&self, column: usize) -> bool {
        match column {
            1 => self.number.trim().is_empty(),
            6 if self.length.trim().is_empty() => self.has_lead(),
            6 => !valid_length(6, &self.length),
            7 => !valid_length(7, &self.x),
            8 => !valid_length(8, &self.y),
            _ => false,
        }
    }

    /// Whether the table edits `column` of this row. Only a pin added in this dialog picks its
    /// unit; an existing pin's unit is fixed. Style and orientation describe the lead, so a pin
    /// without a native lead offers them only once a length is entered; otherwise OK would keep
    /// the pin without a lead and drop the choice. The Unit column is shown only for several units.
    fn editable(&self, column: usize) -> bool {
        match column {
            0 => self.object.is_none(),
            4 | 5 => self.has_lead() || !self.length.trim().is_empty(),
            _ => true,
        }
    }

    /// Whether the pin needs a lead length: every pin except an existing one drawn without a
    /// native lead.
    fn has_lead(&self) -> bool {
        !matches!(self.original, Some(Primitive::Pin { appearance: None, .. }))
    }

    /// Copy the value of [`HEADERS`] column `column` back from `before`, leaving the other cells.
    fn restore(&mut self, column: usize, before: &Row) {
        match column {
            0 => self.unit.clone_from(&before.unit),
            1 => self.number.clone_from(&before.number),
            2 => self.name.clone_from(&before.name),
            3 => self.electrical_type = before.electrical_type,
            4 => self.style = before.style,
            5 => self.orientation = before.orientation,
            6 => self.length.clone_from(&before.length),
            7 => self.x.clone_from(&before.x),
            8 => self.y.clone_from(&before.y),
            _ => {}
        }
    }

    /// Draw one cell: plain text, or the editor while it is the cell being edited.
    ///
    /// A click anywhere in a cell starts editing it; a dropdown opens its list at once. A text
    /// field ends the edit when it loses focus, a dropdown when an option is picked or its list
    /// closes. Read-only cells ([`Row::editable`]) are plain labels whose click only picks the row.
    /// The cell is the live MCP target `library_pin_list:pin-{key}:{column}`, and a choice option
    /// adds `:{option}`.
    /// `units` are the symbol's units, the options of an added pin's Unit cell.
    fn draw_cell(&mut self, ui: &mut Ui, units: &[String], column: usize, editing: bool, opened: bool) -> Option<CellEvent> {
        let handle = format!("{HANDLE}:pin-{}:{}", self.key, COLUMN_KEYS[column]);
        if !self.editable(column) {
            return library_workspace::cell_text(ui, self.cell(column), HEADERS[column], &handle).then_some(CellEvent::Pick);
        }
        if !editing {
            let clicked = library_workspace::cell_value(ui, self.cell(column), HEADERS[column], self.invalid(column), &handle);
            return clicked.then_some(CellEvent::Edit);
        }
        let id = ("library_pin_list_cell", self.key, column);
        let choice = |ui: &mut Ui, value: &mut usize, keys: &[&str], labels: &[&str]| {
            let options: Vec<(&str, &str)> = keys.iter().copied().zip(labels.iter().copied()).collect();
            match library_workspace::cell_choice(ui, id, value, &options, opened, &handle) {
                library_workspace::ChoiceCell::Open => None,
                library_workspace::ChoiceCell::Picked | library_workspace::ChoiceCell::Dismissed => Some(CellEvent::Done),
            }
        };
        match column {
            0 => {
                let names: Vec<&str> = units.iter().map(String::as_str).collect();
                let mut index = names.iter().position(|unit| *unit == self.unit).unwrap_or(0);
                let state = choice(ui, &mut index, &names, &names);
                if let Some(unit) = units.get(index) {
                    self.unit.clone_from(unit);
                }
                state
            }
            3 => choice(ui, &mut self.electrical_type, &TYPES.map(ElectricalType::as_str), &TYPE_LABELS),
            4 => choice(ui, &mut self.style, &STYLE_KEYS, &STYLE_LABELS),
            5 => choice(ui, &mut self.orientation, &ORIENTATION_KEYS, &ORIENTATION_LABELS),
            _ => {
                let value = match column {
                    1 => &mut self.number,
                    2 => &mut self.name,
                    6 => &mut self.length,
                    7 => &mut self.x,
                    _ => &mut self.y,
                };
                library_workspace::cell_field(ui, value, opened, &handle).lost_focus().then_some(CellEvent::Done)
            }
        }
    }
}

impl PcbApp {
    /// Open the pin table for an open symbol without changing it.
    pub(super) fn begin_library_pin_list(&mut self, document: u64) -> Result<(), String> {
        if !matches!(self.dialog, Dialog::None) || self.library_editors.busy() {
            return Err("Finish the current dialog or library operation before opening the pin table.".into());
        }
        let doc = self.library_editors.documents.get(&document).ok_or("Unknown library document ID.")?;
        if doc.session.snapshot().kind != Kind::Symbol {
            return Err("The pin table applies only to symbol definitions.".into());
        }
        if doc.pending_any() {
            return Err("Apply or reset the pending property fields before opening the pin table.".into());
        }
        self.dialog = Dialog::LibraryPinList(Box::new(Draft::new(document, doc.session.revision(), &doc.session.snapshot())));
        Ok(())
    }

    /// Apply the dialog's rows as one transaction, then open the remap review for changed numbers.
    ///
    /// Returns `Ok(true)` when the dialog is finished. A stale revision, pending property fields or
    /// a refused transaction leave the document unchanged and keep the dialog open with the error.
    /// With changed numbers, the other changes are applied first as their own Undo step; cancelling
    /// the remap review that follows keeps them and leaves the numbers unchanged.
    fn apply_library_pin_list(&mut self, draft: &Draft) -> Result<bool, String> {
        let doc = self.library_editors.documents.get(&draft.document).ok_or("The symbol was closed.")?;
        if doc.session.revision() != draft.revision {
            return Err("The symbol changed while the pin table was open. Close the table and open it again.".into());
        }
        if doc.pending_any() {
            return Err("Apply or reset the pending property fields first.".into());
        }
        let (changes, remaps) = draft.changes()?;
        let mut revision = draft.revision;
        let applied = !changes.is_empty();
        if applied {
            self.library_editors.edit(draft.document, revision, Action::EditPins { changes })?;
            revision = self.library_editors.documents.get(&draft.document).map_or(revision, |doc| doc.session.revision());
        }
        if remaps.is_empty() {
            return Ok(true);
        }
        let doc = self.library_editors.documents.get(&draft.document).ok_or("The symbol was closed.")?;
        self.dialog = Dialog::LibraryPinRemap(Box::new(remap::Draft::with_numbers(draft.document, revision, &doc.session.snapshot(), &remaps)));
        self.library_editors.notice =
            Some(if applied { "Pin changes applied. Review the changed pin numbers next." } else { "Review the changed pin numbers." }.into());
        Ok(false)
    }

    /// Render the modal pin table in the Symbol Editor.
    pub(crate) fn library_pin_list_dialog(&mut self, ctx: &Context, mut draft: Box<Draft>) {
        #[cfg(not(target_arch = "wasm32"))]
        draft.poll_export();
        // Set again below while the dialog stays open.
        let highlight = self.library_editors.documents.get_mut(&draft.document).and_then(|doc| doc.pin_highlight.take());
        let tokens = pcbcraft_chrome::Tokens::get();
        let (count, range, duplicates) = draft.summary();
        let several_units = draft.units.len() > 1;
        let edited = draft.has_edits();
        let mut copy = false;
        // The browser has no file export; only native builds set this.
        #[cfg_attr(target_arch = "wasm32", allow(unused_mut))]
        let mut save = false;
        let mut import = false;
        let mut resorted = false;
        let mut added = false;
        let mut delete = None;
        let mut row_action = None;
        // The table's keys go first, so Tab, Enter and Escape never reach the dialog's buttons.
        if draft.keyboard(ctx) {
            draft.resort();
        }
        // A Unit cell picked with the mouse moves the unit filter after the table is drawn.
        let unit_cell = draft.editing.filter(|&(_, column)| column == 0).map(|(key, _)| key);
        let form = pcbcraft_chrome::catalog::property_form_enabled(ctx, HANDLE, "Pin table", DIALOG_WIDTH, "OK", true, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("Pins: {count}"));
                ui.add_space(tokens.space_12);
                ui.label(format!("Numbers: {range}"));
                ui.add_space(tokens.space_12);
                if duplicates.is_empty() {
                    ui.label("Duplicate numbers: none");
                } else {
                    ui.label(shell::error(format!("Duplicate numbers: {}", duplicates.join(", "))));
                }
            });
            ui.horizontal(|ui| {
                if several_units {
                    let mut value = draft.unit_filter.and_then(|index| draft.units.get(index)).cloned().unwrap_or_else(|| ALL_UNITS.to_owned());
                    let options: Vec<(&str, String)> = std::iter::once((ALL_UNITS, "All units".to_owned()))
                        .chain(draft.units.iter().map(|unit| (unit.as_str(), unit.clone())))
                        .collect();
                    ui.allocate_ui(egui::vec2(UNIT_FILTER_WIDTH, tokens.control_height), |ui| {
                        pcbcraft_chrome::properties::named_choice(
                            ui,
                            "Unit",
                            "library_pin_list_unit",
                            &mut value,
                            &options,
                            &format!("{HANDLE}:unit"),
                        );
                    });
                    draft.unit_filter = draft.units.iter().position(|unit| *unit == value);
                    ui.add_space(tokens.space_12);
                }
                copy = controls::form_button(ui, true, "Copy CSV", format!("{HANDLE}:copy")).clicked();
                if !IN_BROWSER {
                    save = controls::form_button(ui, !draft.is_exporting(), "Save CSV…", format!("{HANDLE}:save")).clicked();
                }
                // Import replaces this dialog, so it waits until no table edit would be lost.
                import = controls::form_button(ui, !edited, "Import…", format!("{HANDLE}:import"))
                    .on_disabled_hover_text("Apply or cancel the table changes before importing.")
                    .clicked();
            });
            let first = draft.first_column();
            let headers: Vec<(&str, f32)> = (first..HEADERS.len()).map(|column| (HEADERS[column], MIN_WIDTHS[column])).collect();
            let shown: Vec<usize> = (0..draft.rows.len()).filter(|&index| draft.shows(&draft.rows[index])).collect();
            let keys: Vec<String> = shown.iter().map(|&index| format!("pin-{}", draft.rows[index].key)).collect();
            let editing = draft.editing;
            let opened = std::mem::take(&mut draft.opened);
            // The edited row is always built, so its editor keeps the keyboard while scrolled off
            // screen, and it scrolls into view when its editor opens, as after a keyboard move.
            let edited = editing.and_then(|(key, _)| shown.iter().position(|&index| draft.rows[index].key == key));
            let mut started = None;
            let mut ended = None;
            let mut picked = draft.picked;
            let rows = &mut draft.rows;
            let units = &draft.units;
            let output = library_workspace::edit_table(
                ui,
                library_workspace::EditTable {
                    id: "library_pin_list_table",
                    headers: &headers,
                    height: TABLE_HEIGHT,
                    add_label: "Add pin",
                    handle: HANDLE,
                    row_menu: &ROW_MENU,
                    edited,
                    reveal: opened,
                    compact: true,
                },
                &mut draft.sort,
                &keys,
                |ui, row, col| {
                    let index = shown[row];
                    let column = col + first;
                    let key = rows[index].key;
                    let active = editing == Some((key, column));
                    match rows[index].draw_cell(ui, units, column, active, active && opened) {
                        Some(CellEvent::Edit) => started = Some((key, column)),
                        Some(CellEvent::Done) if active => ended = Some(col),
                        Some(CellEvent::Pick) => picked = Some(key),
                        _ => {}
                    }
                },
            );
            draft.picked = picked;
            // A click on another cell wins over the end of the previous edit in the same frame.
            if let Some((key, column)) = started {
                draft.begin_edit(key, column);
            } else if ended.is_some() {
                draft.end_edit();
            }
            // An edit that ends in the sorted column can move its row.
            resorted = output.sorted || (ended.is_some() && ended == draft.sort.column());
            added = output.added;
            delete = output.deleted.and_then(|row| shown.get(row)).map(|&index| draft.rows[index].key);
            row_action = output.row_action.and_then(|(row, action)| Some((draft.rows[*shown.get(row)?].key, RowAction::ALL[action])));
            ui.label(shell::dim("OK applies the changes as one Undo step. Changed numbers of existing pins go to the pin remap review."));
            if let Some(notice) = &draft.notice {
                ui.label(shell::dim(notice));
            }
            if let Some(error) = &draft.error {
                ui.label(shell::error(error));
            }
        });
        let ok = form.primary;
        if form.close {
            return;
        }
        if unit_cell.is_some_and(|key| draft.follow_unit_of(key)) {
            ctx.request_repaint();
        }
        if added {
            draft.add_row();
        }
        if resorted || added {
            draft.resort();
        }
        if let Some(key) = delete {
            draft.row_action(key, RowAction::Delete);
        }
        if let Some((key, action)) = row_action {
            draft.row_action(key, action);
        }
        if copy {
            ctx.copy_text(draft.csv());
            draft.notice = Some("Copied the pin table as CSV.".into());
        }
        #[cfg(not(target_arch = "wasm32"))]
        if save {
            draft.start_export(ctx);
        }
        #[cfg(target_arch = "wasm32")]
        let _ = save;
        if import && !draft.has_edits() {
            match self.begin_library_pin_table(draft.document) {
                Ok(()) => return,
                Err(error) => draft.error = Some(error),
            }
        }
        if ok {
            match self.apply_library_pin_list(&draft) {
                Ok(finished) => {
                    self.repaint_editors(ctx);
                    if finished {
                        self.library_editors.notice = Some("Pin table applied.".into());
                    }
                    return;
                }
                Err(error) => draft.error = Some(error),
            }
        }
        self.highlight_library_pin(ctx, &draft, highlight);
        self.dialog = Dialog::LibraryPinList(draft);
    }

    /// Stop highlighting a pin once the pin table is no longer open, however it was closed.
    pub(crate) fn end_library_pin_highlight(&mut self) {
        if !matches!(self.dialog, Dialog::LibraryPinList(_)) {
            for doc in self.library_editors.documents.values_mut() {
                doc.pin_highlight = None;
            }
        }
    }

    /// Point the canvas at the pin of the row picked in the pin table, with `previous` the pin it
    /// pointed at before. Nothing is highlighted before a row is picked, for a pin added in the
    /// table, or once the document changed under the table.
    fn highlight_library_pin(&mut self, ctx: &Context, draft: &Draft, previous: Option<canvas::PinHighlight>) {
        let row = draft.picked.and_then(|key| draft.rows.iter().find(|row| row.key == key));
        let pin = row.and_then(|row| Some((row.unit.as_str(), row.object?)));
        let target = pin.zip(shell::dialog_rect(ctx, HANDLE));
        let Some(doc) = self.library_editors.documents.get_mut(&draft.document).filter(|doc| doc.session.revision() == draft.revision) else {
            return;
        };
        let moved = |next: &Option<canvas::PinHighlight>| {
            next.as_ref().map(canvas::PinHighlight::place) != previous.as_ref().map(canvas::PinHighlight::place)
        };
        let next = target.and_then(|((unit, object), dialog)| {
            canvas::PinHighlight::new(&doc.session.snapshot(), unit, object, dialog, ctx.viewport_id(), previous.as_ref())
        });
        // The canvas is drawn before the dialog, so it follows in the next frame.
        if moved(&next) {
            ctx.request_repaint();
        }
        doc.pin_highlight = next;
    }
}

#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod tests;
