//! The fabrication drawing: one vector PDF that states the bare board for the fabricator. The
//! first page shows the Board Outline from the top at a stated scale, its overall size, and a
//! symbol at every hole. Beside it stand the drill table, which counts the same holes as the
//! drill files, the stackup from Board Setup and the board's finished thickness. Rows that do not
//! fit continue on more pages. A value the board does not state reads as [`UNKNOWN`].

use super::{DrillChart, DrillHits, DrillPlating, file_part, mm};
use crate::{
    Command, CommandError, Session,
    board::{
        drawing::Drawing,
        materials::{Construction, MaterialRef, PrepregPly},
        setup::{BaseMetal, BoardSetup, Side, Stratum, ThicknessBasis},
        view::BoardView,
    },
    library_graphics::Fill,
    schematic::{Point, TextAlign},
    schematic_pdf::{
        PdfError,
        pdf::{Bookmark, Document, Page},
    },
};
use base64::Engine as _;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// Generate a board's fabrication drawing as one PDF, without editing it.
pub const EXPORT_FABRICATION_DRAWING: &str = "pcb.export_fabrication_drawing";

pub(crate) const COMMAND: Command = Command {
    id: EXPORT_FABRICATION_DRAWING,
    title: "Generate Fabrication Drawing",
    summary: "Draw a board's fabrication drawing as one vector PDF without editing the project. It shows the closed Board Outline from the top at a stated scale with its overall size, a symbol at every hole, the drill table with the tools and counts of the drill files, the stackup from Board Setup and the finished thickness. Values the board does not state read Not specified. Refused without a closed Board Outline. Returns the suggested file name, its base64 contents and the page count; the caller writes the file.",
    params: &[crate::BOARD],
};

/// Printed for a value the board does not state.
const UNKNOWN: &str = "Not specified";

/// A4 landscape, in PDF points.
const PAPER: [f64; 2] = [841.89, 595.28];
const MARGIN: f64 = 36.;
const TITLE: f64 = 12.;
/// Room above the board and the tables for the title lines.
const TITLE_BAND: f64 = 50.;
/// From one title line to the next.
const TITLE_LINE: f64 = 17.;
/// Width of every table, and the gap between two of them or to the board.
const TABLE_WIDTH: f64 = 320.;
const GAP: f64 = 22.;
/// Room left of and below the board for its overall size.
const DIMENSION_BAND: f64 = 26.;
const TEXT: f64 = 7.;
const HEADING: f64 = 9.;
const LINE: f64 = 9.5;
/// Space inside a table cell at its left and right edge, and above and below its text.
const PADDING: [f64; 2] = [3., 2.5];
const OUTLINE_WIDTH: f64 = 1.;
const SYMBOL_WIDTH: f64 = 0.5;
const RULE_WIDTH: f64 = 0.4;
/// Smallest and largest half-size of a hole's symbol on the board; a hole larger than the largest
/// symbol is also drawn to size.
const SYMBOL_RADII: [f64; 2] = [2.2, 6.];
/// Page points in one nanometre at 1:1.
const POINTS_PER_NM: f64 = 72. / 25_400_000.;
/// Largest distance between an arc edge of the Board Outline and the straight pieces that draw it.
const ARC_TOLERANCE_NM: f64 = 1_000.;

/// One generated fabrication drawing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FabricationDrawing {
    /// Suggested file name: `<project>-Fabrication_Drawing.pdf`.
    pub name: String,
    /// Pages in the document; more than one when the tables do not fit beside the board.
    pub pages: usize,
    /// The PDF document.
    pub bytes: Vec<u8>,
}

/// The line around a hole's symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shape {
    Square,
    Diamond,
    Up,
    Down,
    Hexagon,
    Circle,
}

impl Shape {
    const ALL: [Self; 6] = [Self::Square, Self::Diamond, Self::Up, Self::Down, Self::Hexagon, Self::Circle];

    /// Corners around the origin within a circle of radius 1.
    fn corners(self) -> Vec<[f64; 2]> {
        let (count, first) = match self {
            Self::Square => (4, 45_f64),
            Self::Diamond => (4, 0.),
            Self::Up => (3, 90.),
            Self::Down => (3, -90.),
            Self::Hexagon => (6, 0.),
            Self::Circle => (24, 0.),
        };
        (0..count)
            .map(|index| {
                let (sin, cos) = (first.to_radians() + f64::from(index) * std::f64::consts::TAU / f64::from(count)).sin_cos();
                [cos, sin]
            })
            .collect()
    }
}

/// The lines inside a hole's symbol.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mark {
    Empty,
    Plus,
    Cross,
    Bar,
}

/// The sign of one drill tool, the same in the table and on the board. Every tool of a drawing
/// has its own: past the drawn combinations the tool's name stands in their place.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Symbol {
    Drawn { shape: Option<Shape>, mark: Mark },
    Named(String),
}

impl Symbol {
    /// The sign of the row at `index` of the drill table, named `name`.
    fn new(index: usize, name: &str) -> Self {
        let open = [Mark::Plus, Mark::Cross].map(|mark| (None, mark));
        let framed = [Mark::Empty, Mark::Plus, Mark::Cross, Mark::Bar].into_iter().flat_map(|mark| Shape::ALL.map(|shape| (Some(shape), mark)));
        match open.into_iter().chain(framed).nth(index) {
            Some((shape, mark)) => Self::Drawn { shape, mark },
            None => Self::Named(name.to_owned()),
        }
    }

    /// Draw the sign around `at`, `radius` page points in size.
    fn draw(&self, page: &mut Page, at: [f64; 2], radius: f64) -> Result<(), PdfError> {
        let place = |[x, y]: [f64; 2]| [at[0] + x * radius, at[1] + y * radius];
        match self {
            Self::Named(name) => page.text(at, (radius * 1.2).max(3.), 0., TextAlign::Middle, name)?,
            Self::Drawn { shape, mark } => {
                if let Some(shape) = shape {
                    page.path(shape.corners().into_iter().map(place), SYMBOL_WIDTH, true, Fill::None);
                }
                let lines: &[[[f64; 2]; 2]] = match mark {
                    Mark::Empty => &[],
                    Mark::Plus => &[[[-1., 0.], [1., 0.]], [[0., -1.], [0., 1.]]],
                    Mark::Cross => &[[[-0.7, -0.7], [0.7, 0.7]], [[-0.7, 0.7], [0.7, -0.7]]],
                    Mark::Bar => &[[[-1., 0.], [1., 0.]]],
                };
                for line in lines {
                    page.path(line.map(place), SYMBOL_WIDTH, false, Fill::None);
                }
            }
        }
        Ok(())
    }
}

/// One drill tool with its holes in board coordinates.
struct Tool {
    symbol: Symbol,
    /// `PTH T1`, `PTH L1-L2 T1` or `NPTH T1`, as the drill files name and number their tools.
    name: String,
    size: String,
    /// `Plated`, `Non-plated`, or `Blind` or `Buried` for a blind or buried via file, whose
    /// layers the name gives.
    kind: String,
    diameter_nm: i64,
    /// The cap centres of each opening; equal centres are a round hole.
    openings: Vec<[Point; 2]>,
}

impl Tool {
    /// The tools of every drill file in the order of their drill chart: the plated file, the
    /// blind and buried via files by their layers (1-based, of `copper` copper layers), then the
    /// non-plated file.
    fn list(plated: &DrillHits, spans: &BTreeMap<[usize; 2], DrillHits>, non_plated: &DrillHits, copper: usize) -> Vec<Self> {
        let chart = DrillChart::new(plated, spans, non_plated);
        let hits = plated.iter().chain(spans.values().flatten()).chain(non_plated);
        chart
            .rows
            .into_iter()
            .zip(hits)
            .enumerate()
            .map(|(index, (row, (_, openings)))| {
                let (file, kind) = match (row.plating, row.layers) {
                    (DrillPlating::Plated, None) => ("PTH".to_owned(), "Plated".to_owned()),
                    (DrillPlating::Plated, Some(layers @ [first, last])) => {
                        (format!("PTH L{first}-L{last}"), super::depth(layers, copper).to_owned())
                    }
                    (DrillPlating::NonPlated, _) => ("NPTH".to_owned(), "Non-plated".to_owned()),
                };
                let name = format!("{file} T{}", row.tool);
                let mut openings = openings.clone();
                openings.sort_by_key(|[a, b]| (a.x_nm, a.y_nm, b.x_nm, b.y_nm));
                Self { symbol: Symbol::new(index, &name), name, size: row.size_mm, kind, diameter_nm: row.diameter_nm, openings }
            })
            .collect()
    }

    /// How many openings are slots.
    fn slots(&self) -> usize {
        self.openings.iter().filter(|[a, b]| a != b).count()
    }
}

/// One table cell.
enum Cell {
    Text(String),
    Symbol(Symbol),
}

impl From<String> for Cell {
    fn from(text: String) -> Self {
        Self::Text(text)
    }
}

impl From<&str> for Cell {
    fn from(text: &str) -> Self {
        Self::Text(text.to_owned())
    }
}

/// A titled table whose columns fill [`TABLE_WIDTH`].
struct Table {
    title: &'static str,
    /// Heading, share of the width and alignment of each column. Empty headings are not printed.
    columns: Vec<(&'static str, f64, TextAlign)>,
    rows: Vec<Vec<Cell>>,
}

/// Millimetres without trailing zeros.
fn length(nm: i64) -> String {
    let text = mm(nm, 6);
    text.trim_end_matches('0').trim_end_matches('.').to_owned()
}

/// A stated length, or [`UNKNOWN`].
fn stated(nm: Option<i64>) -> String {
    nm.map_or_else(|| UNKNOWN.to_owned(), length)
}

/// A stated symmetric tolerance, or [`UNKNOWN`].
fn tolerance(nm: Option<i64>) -> String {
    nm.map_or_else(|| UNKNOWN.to_owned(), |nm| format!("±{}", length(nm)))
}

/// The finished thickness with its tolerance, saying which of them the board does not state. A
/// tolerance without a thickness is left out.
fn finished_thickness(thickness_nm: Option<i64>, tolerance_nm: Option<i64>) -> String {
    match (thickness_nm, tolerance_nm) {
        (Some(nm), Some(margin)) => format!("{} ±{}", length(nm), length(margin)),
        (Some(nm), None) => format!("{}, tolerance not specified", length(nm)),
        (None, _) => UNKNOWN.to_owned(),
    }
}

/// The drill table: one row per tool, then the totals.
fn drill_table(tools: &[Tool]) -> Table {
    let mut rows: Vec<Vec<Cell>> = tools
        .iter()
        .map(|tool| {
            let slots = tool.slots();
            vec![
                Cell::Symbol(tool.symbol.clone()),
                tool.name.as_str().into(),
                tool.size.as_str().into(),
                tool.kind.as_str().into(),
                (tool.openings.len() - slots).to_string().into(),
                slots.to_string().into(),
            ]
        })
        .collect();
    let slots: usize = tools.iter().map(Tool::slots).sum();
    let openings: usize = tools.iter().map(|tool| tool.openings.len()).sum();
    rows.push(vec!["".into(), "Total".into(), "".into(), "".into(), (openings - slots).to_string().into(), slots.to_string().into()]);
    Table {
        title: "Drill table",
        columns: vec![
            ("Symbol", 0.14, TextAlign::Middle),
            ("Tool", 0.195, TextAlign::Start),
            ("Finished size", 0.225, TextAlign::End),
            ("Plating", 0.2, TextAlign::Start),
            ("Holes", 0.12, TextAlign::End),
            ("Slots", 0.12, TextAlign::End),
        ],
        rows,
    }
}

/// The name of an embedded material.
fn material_name(setup: &BoardSetup, reference: Option<&MaterialRef>) -> Option<String> {
    let reference = reference?;
    setup.materials().iter().find(|material| material.reference() == *reference).map(|material| material.name.clone())
}

/// What a dielectric gap is made of: the core, or its plies from front to back with equal
/// neighbours counted, or the descriptive label of a gap without a construction.
fn dielectric(setup: &BoardSetup, construction: Option<&Construction>, label: Option<&String>) -> String {
    let words = |parts: [Option<String>; 2]| {
        let text = parts.into_iter().flatten().collect::<Vec<_>>().join(", ");
        if text.is_empty() { UNKNOWN.to_owned() } else { text }
    };
    match construction {
        None => words([label.cloned(), None]),
        Some(Construction::Core { material, glass_construction }) => {
            format!("Core: {}", words([material_name(setup, material.as_ref()).or_else(|| label.cloned()), glass_construction.clone()]))
        }
        Some(Construction::Prepreg { plies }) => {
            let ply = |ply: &PrepregPly| words([material_name(setup, ply.material.as_ref()).or_else(|| label.cloned()), ply.glass_style.clone()]);
            let plies: Vec<_> = plies.iter().map(ply).collect();
            let groups: Vec<_> = plies
                .chunk_by(|a, b| a == b)
                .map(|group| match group {
                    [one] => one.clone(),
                    [first, ..] => format!("{} × {first}", group.len()),
                    [] => String::new(),
                })
                .collect();
            format!("Prepreg: {}", groups.join(" + "))
        }
    }
}

/// The foil of a copper layer as ordered.
fn foil(stratum: &Stratum) -> String {
    let Stratum::Copper { base_copper: Some(base), .. } = stratum else { return "Copper".to_owned() };
    let weight = base.weight_milli_oz.map(|weight| {
        let ounces = format!("{}.{:03}", weight / 1000, weight % 1000);
        format!("{} oz", ounces.trim_end_matches('0').trim_end_matches('.'))
    });
    let thickness = base.thickness_nm.map(|nm| format!("{} mm", length(nm)));
    let parts: Vec<_> = weight.into_iter().chain(thickness).collect();
    if parts.is_empty() { "Copper".to_owned() } else { format!("Copper, foil {}", parts.join(", ")) }
}

/// The stackup from front to back, with the solder mask outside the copper.
fn stackup_table(setup: Option<&BoardSetup>) -> Table {
    let mut rows = Vec::new();
    if let Some(setup) = setup {
        let mask = |side: Side, name: &str| {
            let mask = setup.solder_mask(side);
            let material = mask.and_then(|mask| mask.material.clone()).unwrap_or_else(|| UNKNOWN.to_owned());
            vec![name.into(), material.into(), stated(mask.map(|mask| mask.thickness_nm)).into(), UNKNOWN.into()]
        };
        rows.push(mask(Side::Front, "Top solder mask"));
        for stratum in &setup.stackup().strata {
            rows.push(match stratum {
                Stratum::Copper { layer, thickness_nm, thickness_tolerance_nm, thickness_basis, .. } => {
                    let name = setup.layers().iter().find(|entry| entry.id == *layer).map_or("Copper", |entry| entry.name.as_str());
                    let least = if *thickness_basis == Some(ThicknessBasis::Minimum) { "min. " } else { "" };
                    vec![
                        name.into(),
                        foil(stratum).into(),
                        format!("{least}{}", stated(*thickness_nm)).into(),
                        tolerance(*thickness_tolerance_nm).into(),
                    ]
                }
                Stratum::Dielectric { material, construction, thickness_nm, thickness_tolerance_nm, .. } => vec![
                    "Dielectric".into(),
                    dielectric(setup, construction.as_ref(), material.as_ref()).into(),
                    stated(*thickness_nm).into(),
                    tolerance(*thickness_tolerance_nm).into(),
                ],
                Stratum::ThermalDielectric { material, thickness_nm, thickness_tolerance_nm, .. }
                | Stratum::MetalBase { material, thickness_nm, thickness_tolerance_nm, .. } => {
                    let name = match stratum {
                        Stratum::MetalBase { metal: BaseMetal::Aluminium, .. } => "Aluminium base",
                        Stratum::MetalBase { metal: BaseMetal::Copper, .. } => "Copper base",
                        _ => "Thermal dielectric",
                    };
                    vec![
                        name.into(),
                        material_name(setup, Some(material)).unwrap_or_else(|| UNKNOWN.to_owned()).into(),
                        stated(Some(*thickness_nm)).into(),
                        tolerance(*thickness_tolerance_nm).into(),
                    ]
                }
            });
        }
        if !setup.has_metal_base() || setup.solder_mask(Side::Back).is_some() {
            rows.push(mask(Side::Back, "Bottom solder mask"));
        }
    } else {
        rows.push(vec![UNKNOWN.into(), "".into(), "".into(), "".into()]);
    }
    Table {
        title: "Stackup, top to bottom",
        columns: vec![
            ("Layer", 0.228, TextAlign::Start),
            ("Material", 0.312, TextAlign::Start),
            ("Thickness", 0.23, TextAlign::End),
            ("Tolerance", 0.23, TextAlign::End),
        ],
        rows,
    }
}

/// The facts about the whole board: its size, layer count and finished thickness.
fn board_table(setup: Option<&BoardSetup>, size: [i64; 2], recesses: usize) -> Table {
    let stack = setup.map(BoardSetup::stackup);
    let layers = setup.map_or_else(|| UNKNOWN.to_owned(), |setup| setup.copper_stack().count().to_string());
    let finished =
        stack.map_or_else(|| UNKNOWN.to_owned(), |stack| finished_thickness(stack.finished_thickness_nm, stack.finished_thickness_tolerance_nm));
    let mut rows: Vec<Vec<Cell>> = vec![
        vec!["Size".into(), format!("{} × {}", length(size[0]), length(size[1])).into()],
        vec!["Copper layers".into(), layers.into()],
        vec!["Finished thickness".into(), finished.into()],
    ];
    if let Some(least) = stack.and_then(|stack| stack.declared_minimum_thickness_nm) {
        rows.push(vec!["Minimum thickness".into(), length(least).into()]);
    }
    if recesses > 0 {
        rows.push(vec!["Counterbores and countersinks".into(), format!("{recesses}, listed in the machining files").into()]);
    }
    Table { title: "Board", columns: vec![("", 0.42, TextAlign::Start), ("", 0.58, TextAlign::Start)], rows }
}

/// Break `text` into lines no wider than `width`, at spaces where possible.
fn wrap(page: &mut Page, text: &str, width: f64) -> Result<Vec<String>, PdfError> {
    let mut lines: Vec<String> = Vec::new();
    let mut line = String::new();
    for word in text.split_whitespace() {
        let joined = if line.is_empty() { word.to_owned() } else { format!("{line} {word}") };
        if page.text_width(TEXT, &joined)? <= width {
            line = joined;
            continue;
        }
        if !line.is_empty() {
            lines.push(std::mem::take(&mut line));
        }
        for c in word.chars() {
            line.push(c);
            if line.chars().count() > 1 && page.text_width(TEXT, &line)? > width {
                line.pop();
                lines.push(std::mem::replace(&mut line, c.to_string()));
            }
        }
    }
    lines.push(line);
    Ok(lines)
}

/// Places table rows from top to bottom: beside the board on the first page, then in as many
/// columns as fit on further pages.
struct Flow {
    /// Finished pages, in order.
    done: Vec<Page>,
    /// The page being filled.
    page: Page,
    /// Left edge of the current column.
    left: f64,
    /// Top of the next row.
    top: f64,
    /// Title lines repeated on every page.
    title: [String; 2],
}

impl Flow {
    /// Top of every column.
    const TOP: f64 = PAPER[1] - MARGIN - TITLE_BAND;

    /// Start the first page, whose only column is at the right edge.
    fn new(title: [String; 2]) -> Result<Self, PdfError> {
        let page = Self::titled(&title)?;
        Ok(Self { done: Vec::new(), page, left: PAPER[0] - MARGIN - TABLE_WIDTH, top: Self::TOP, title })
    }

    /// An empty page with its title lines.
    fn titled(title: &[String; 2]) -> Result<Page, PdfError> {
        let mut page = Page::new(PAPER);
        let y = PAPER[1] - MARGIN;
        for (line, text) in title.iter().enumerate() {
            let width = page.text_width(TITLE, text)?;
            let size = TITLE * ((PAPER[0] - 2. * MARGIN) / width.max(1.)).min(1.);
            page.text([MARGIN, y - TITLE_LINE * line as f64], size, 0., TextAlign::Start, text)?;
        }
        Ok(page)
    }

    /// Continue in the next column, or on the next page.
    fn column(&mut self) -> Result<(), PdfError> {
        let next = self.left + TABLE_WIDTH + GAP;
        if next + TABLE_WIDTH <= PAPER[0] - MARGIN {
            (self.left, self.top) = (next, Self::TOP);
            return Ok(());
        }
        let page = Self::titled(&self.title)?;
        self.done.push(std::mem::replace(&mut self.page, page));
        (self.left, self.top) = (MARGIN, Self::TOP);
        Ok(())
    }

    /// Whether `height` still fits in this column.
    fn fits(&self, height: f64) -> bool {
        self.top - height >= MARGIN
    }

    /// Print the title and the column headings.
    fn heading(&mut self, table: &Table, continued: bool) -> Result<(), PdfError> {
        let title = if continued { format!("{} (continued)", table.title) } else { table.title.to_owned() };
        let at = [self.left, self.top - HEADING / 2.];
        self.page.text(at, HEADING, 0., TextAlign::Start, &title)?;
        self.top -= HEADING + 4.;
        if table.columns.iter().any(|(heading, ..)| !heading.is_empty()) {
            let cells: Vec<Cell> = table.columns.iter().map(|(heading, ..)| (*heading).into()).collect();
            self.row(table, &cells)?;
        } else {
            self.rule()?;
        }
        Ok(())
    }

    /// Draw a line across the column at the top of the next row.
    fn rule(&mut self) -> Result<(), PdfError> {
        let (left, top) = (self.left, self.top);
        self.page.path([[left, top], [left + TABLE_WIDTH, top]], RULE_WIDTH, false, Fill::None);
        Ok(())
    }

    /// Wrap the cells of one row and measure it.
    fn measure(&mut self, table: &Table, cells: &[Cell]) -> Result<(Vec<Vec<String>>, f64), PdfError> {
        let mut texts = Vec::new();
        for (cell, (_, share, _)) in cells.iter().zip(&table.columns) {
            let width = share * TABLE_WIDTH - 2. * PADDING[0];
            texts.push(match cell {
                Cell::Text(text) => wrap(&mut self.page, text, width)?,
                Cell::Symbol(_) => vec![String::new()],
            });
        }
        let lines = texts.iter().map(Vec::len).max().unwrap_or(1);
        Ok((texts, lines as f64 * LINE + 2. * PADDING[1]))
    }

    /// Print one row with a line below it.
    fn row(&mut self, table: &Table, cells: &[Cell]) -> Result<(), PdfError> {
        let (texts, _) = self.measure(table, cells)?;
        self.print(table, cells, texts, true)
    }

    /// Print the wrapped lines of one row, or of a part of it, with a line below. Symbols are
    /// drawn only when `symbols` is set, so a row continued in another column shows them once.
    fn print(&mut self, table: &Table, cells: &[Cell], texts: Vec<Vec<String>>, symbols: bool) -> Result<(), PdfError> {
        let height = texts.iter().map(Vec::len).max().unwrap_or(1).max(1) as f64 * LINE + 2. * PADDING[1];
        let first = self.top - PADDING[1] - LINE / 2.;
        let mut left = self.left;
        for ((cell, lines), (_, share, align)) in cells.iter().zip(texts).zip(&table.columns) {
            let width = share * TABLE_WIDTH;
            let x = match align {
                TextAlign::Start => left + PADDING[0],
                TextAlign::Middle => left + width / 2.,
                TextAlign::End => left + width - PADDING[0],
            };
            let page = &mut self.page;
            match cell {
                Cell::Symbol(symbol) if symbols => symbol.draw(page, [x, first], LINE * 0.42)?,
                Cell::Symbol(_) => {}
                Cell::Text(_) => {
                    for (line, text) in lines.iter().enumerate() {
                        page.text([x, first - line as f64 * LINE], TEXT, 0., *align, text)?;
                    }
                }
            }
            left += width;
        }
        self.top -= height;
        self.rule()
    }

    /// Print a whole table, continuing it in the next column where it does not fit.
    fn table(&mut self, table: &Table) -> Result<(), PdfError> {
        // Keep the headings together with at least one row.
        let head = HEADING + 4. + LINE + 2. * PADDING[1];
        let first = match table.rows.first() {
            Some(row) => self.measure(table, row)?.1,
            None => 0.,
        };
        if !self.fits(head + first) {
            self.column()?;
        }
        self.heading(table, false)?;
        // No row has been printed under the headings of this column yet.
        let mut fresh = true;
        for row in &table.rows {
            let (mut texts, mut height) = self.measure(table, row)?;
            let mut symbols = true;
            while !self.fits(height) {
                // A row taller than a whole column prints the lines that fit and goes on in the
                // next column, so nothing runs off the page.
                let room = ((self.top - MARGIN - 2. * PADDING[1]) / LINE).floor();
                if fresh && room >= 1. {
                    let rest: Vec<_> = texts.iter_mut().map(|lines| lines.split_off((room as usize).min(lines.len()))).collect();
                    self.print(table, row, std::mem::replace(&mut texts, rest), symbols)?;
                    symbols = false;
                    height = texts.iter().map(Vec::len).max().unwrap_or(1).max(1) as f64 * LINE + 2. * PADDING[1];
                }
                self.column()?;
                self.heading(table, true)?;
                fresh = true;
            }
            self.print(table, row, texts, symbols)?;
            fresh = false;
        }
        self.top -= GAP * 0.75;
        Ok(())
    }
}

/// One closed contour of the Board Outline as it is drawn and measured.
struct Contour {
    /// The vertices in order, with every arc edge followed to [`ARC_TOLERANCE_NM`].
    path: Vec<Point>,
    /// The vertices and the points where an arc edge reaches furthest along X or Y, so the
    /// bounds are those of the curves and not of their chords.
    extremes: Vec<Point>,
}

impl Contour {
    /// Follow the edges of a closed outline drawing. Refuses an arc edge whose geometry is not
    /// valid, rather than drawing its chord.
    fn new(drawing: &Drawing) -> Result<Self, String> {
        let mut path = Vec::with_capacity(drawing.points.len());
        let mut extremes = drawing.points.clone();
        for (index, point) in drawing.points.iter().enumerate() {
            path.push(*point);
            let Some(arc) = drawing.arcs.iter().find(|arc| arc.edge == index) else { continue };
            let geometry = drawing.arc_geometry(arc)?;
            let samples = geometry.display_points(ARC_TOLERANCE_NM);
            // The first sample is this vertex and the last is the next one.
            path.extend(samples.iter().skip(1).take(samples.len().saturating_sub(2)));
            let quarter = std::f64::consts::FRAC_PI_2;
            for angle in [0., quarter, std::f64::consts::PI, -quarter] {
                if geometry.contains_angle(angle) {
                    let (x, y) = geometry.point_at_angle(angle);
                    extremes.push(Point { x_nm: x.round() as i64, y_nm: y.round() as i64 });
                }
            }
        }
        Ok(Self { path, extremes })
    }
}

/// The outline from the top at one scale, centred in the part of the first page left of the
/// tables.
struct Plan {
    min: [i64; 2],
    max: [i64; 2],
    /// Page points in one board nanometre.
    scale: f64,
    /// The scale as printed, such as `2:1`.
    ratio: String,
    offset: [f64; 2],
}

/// The largest usual drawing scale that is not above `fit`, as a factor and as printed. Reduced
/// scales are 1:1.5 and whole numbers.
fn usual_scale(fit: f64) -> (f64, String) {
    if let Some(factor) = [10., 5., 4., 3., 2., 1.5, 1.].into_iter().find(|factor| *factor <= fit) {
        return (factor, format!("{factor}:1"));
    }
    if fit >= 1. / 1.5 {
        return (1. / 1.5, "1:1.5".to_owned());
    }
    let divisor = (1. / fit).ceil();
    (1. / divisor, format!("1:{divisor}"))
}

impl Plan {
    /// Fit the outline's bounds, arcs included, into the room beside the tables.
    fn new(outline: &[Contour]) -> Self {
        let points = outline.iter().flat_map(|contour| &contour.extremes);
        let (min, max) = points.fold(([i64::MAX; 2], [i64::MIN; 2]), |(min, max), p| {
            ([min[0].min(p.x_nm), min[1].min(p.y_nm)], [max[0].max(p.x_nm), max[1].max(p.y_nm)])
        });
        let corner = [MARGIN + DIMENSION_BAND, MARGIN + DIMENSION_BAND];
        let area = [PAPER[0] - MARGIN - TABLE_WIDTH - GAP - corner[0], Flow::TOP - corner[1]];
        let size = [0, 1].map(|axis| (max[axis] - min[axis]).max(1) as f64);
        let (factor, ratio) = usual_scale((area[0] / size[0]).min(area[1] / size[1]) / POINTS_PER_NM);
        let scale = factor * POINTS_PER_NM;
        let offset = [0, 1].map(|axis| corner[axis] + (area[axis] - size[axis] * scale) / 2.);
        Self { min, max, scale, ratio, offset }
    }

    fn size(&self) -> [i64; 2] {
        [self.max[0] - self.min[0], self.max[1] - self.min[1]]
    }

    /// Page point of a board point. Board Y grows downward.
    fn map(&self, point: Point) -> [f64; 2] {
        [self.offset[0] + (point.x_nm - self.min[0]) as f64 * self.scale, self.offset[1] + (self.max[1] - point.y_nm) as f64 * self.scale]
    }

    /// Dimension the outline's width below it and its height left of it.
    fn dimensions(&self, page: &mut Page) -> Result<(), PdfError> {
        let [left, bottom] = self.offset;
        let [width, height] = self.size();
        let [right, top] = [left + width as f64 * self.scale, bottom + height as f64 * self.scale];
        let line = 14.;
        // Two points are a line, three are a filled arrow head.
        let mut draw = |points: &[[f64; 2]]| {
            let head = points.len() > 2;
            page.path(points.iter().copied(), RULE_WIDTH, head, if head { Fill::Solid } else { Fill::None });
        };
        let [x, y] = [left - line, bottom - line];
        for at in [left, right] {
            draw(&[[at, bottom - 4.], [at, y - 3.]]);
        }
        for at in [bottom, top] {
            draw(&[[left - 4., at], [x - 3., at]]);
        }
        draw(&[[left, y], [right, y]]);
        draw(&[[x, bottom], [x, top]]);
        // Arrow heads that point outward, at most a third of a short line each.
        let head = |span: f64| (span / 3.).min(5.);
        let (across, up) = (head(right - left), head(top - bottom));
        draw(&[[left, y], [left + across, y + across / 4.], [left + across, y - across / 4.]]);
        draw(&[[right, y], [right - across, y + across / 4.], [right - across, y - across / 4.]]);
        draw(&[[x, bottom], [x + up / 4., bottom + up], [x - up / 4., bottom + up]]);
        draw(&[[x, top], [x + up / 4., top - up], [x - up / 4., top - up]]);
        page.text([(left + right) / 2., y - 7.], TEXT, 0., TextAlign::Middle, &length(width))?;
        page.text([x - 7., (bottom + top) / 2.], TEXT, std::f64::consts::FRAC_PI_2, TextAlign::Middle, &length(height))
    }

    /// Draw every opening of a tool: its symbol, and its edge to size for a slot or a hole larger
    /// than the symbol.
    fn tool(&self, page: &mut Page, tool: &Tool) -> Result<(), PdfError> {
        let edge = tool.diameter_nm as f64 * self.scale / 2.;
        let radius = edge.clamp(SYMBOL_RADII[0], SYMBOL_RADII[1]);
        for opening in &tool.openings {
            let [a, b] = opening.map(|point| self.map(point));
            if a != b || edge > SYMBOL_RADII[1] {
                let angle = (b[1] - a[1]).atan2(b[0] - a[0]);
                let half = |centre: [f64; 2], from: f64| {
                    (0..=12).map(move |step| {
                        let (sin, cos) = (from + f64::from(step) * std::f64::consts::PI / 12.).sin_cos();
                        [centre[0] + cos * edge, centre[1] + sin * edge]
                    })
                };
                let quarter = std::f64::consts::FRAC_PI_2;
                page.path(half(b, angle - quarter).chain(half(a, angle + quarter)), SYMBOL_WIDTH, true, Fill::None);
            }
            tool.symbol.draw(page, [(a[0] + b[0]) / 2., (a[1] + b[1]) / 2.], radius)?;
        }
        Ok(())
    }
}

impl BoardView<'_> {
    /// Draw this board's fabrication drawing as one PDF, as [`EXPORT_FABRICATION_DRAWING`]
    /// describes. Refuses a board without a closed Board Outline and one whose holes the drill
    /// files cannot hold. Blind and buried vias are listed under the tools of their own drill
    /// files, with their layers.
    pub fn fabrication_drawing(self) -> Result<FabricationDrawing, CommandError> {
        let drawings = self.profile_drawings().map_err(CommandError::Unavailable)?;
        let outline: Vec<_> =
            drawings.iter().filter(|drawing| drawing.closed).map(Contour::new).collect::<Result<_, _>>().map_err(CommandError::Unavailable)?;
        if outline.is_empty() {
            return Err(CommandError::Unavailable("Draw a closed Board Outline before generating a fabrication drawing.".into()));
        }
        let order = self.setup().map(super::copper_order).unwrap_or_default();
        let (plated, spans) = self.plated_drill_files(&order).map_err(CommandError::Unavailable)?;
        let non_plated = self.non_plated_drill_hits().map_err(CommandError::Unavailable)?;
        let tools = Tool::list(&plated, &spans, &non_plated, order.len());
        let name = &self.project().name;
        let (pages, bytes) = self.draw_fabrication(name, &outline, &tools).map_err(|error| CommandError::Unavailable(error.to_string()))?;
        Ok(FabricationDrawing { name: format!("{}-Fabrication_Drawing.pdf", file_part(name)), pages, bytes })
    }

    /// Lay out the board and the tables, and encode the document with its page count.
    fn draw_fabrication(self, name: &str, outline: &[Contour], tools: &[Tool]) -> Result<(usize, Vec<u8>), PdfError> {
        let plan = Plan::new(outline);
        let mut flow = Flow::new(["Fabrication drawing".to_owned(), name.replace(['\r', '\n'], " ")])?;
        let page = &mut flow.page;
        let note = format!("Viewed from the top. Scale {} on A4. All sizes in millimeters.", plan.ratio);
        page.text([MARGIN, PAPER[1] - MARGIN - 2. * TITLE_LINE + 2.], TEXT, 0., TextAlign::Start, &note)?;
        for contour in outline {
            page.path(contour.path.iter().map(|&point| plan.map(point)), OUTLINE_WIDTH, true, Fill::None);
        }
        for tool in tools {
            plan.tool(page, tool)?;
        }
        plan.dimensions(page)?;
        let setup = self.setup();
        flow.table(&board_table(setup, plan.size(), self.machined_recesses().count()))?;
        flow.table(&drill_table(tools))?;
        flow.table(&stackup_table(setup))?;
        flow.done.push(flow.page);
        let titles: Vec<_> =
            (1..=flow.done.len()).map(|page| if page == 1 { "Fabrication drawing".to_owned() } else { format!("Tables, page {page}") }).collect();
        let bookmarks: Vec<_> = titles.iter().map(|title| Bookmark { title, parent: None }).collect();
        let mut document = Document::new();
        for page in flow.done {
            document.add_page(page);
        }
        Ok((titles.len(), document.finish(&bookmarks)?))
    }
}

impl Session {
    /// Answer [`EXPORT_FABRICATION_DRAWING`] for the addressed board with the PDF as base64 and
    /// its page count. Edits nothing.
    pub(crate) fn fabrication_drawing_report(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let drawing = view.fabrication_drawing()?;
        let contents = base64::engine::general_purpose::STANDARD.encode(&drawing.bytes);
        Ok(json!({"revision": self.revision, "file": {"name": drawing.name, "encoding": "base64", "contents": contents}, "pages": drawing.pages}))
    }
}

#[cfg(test)]
mod tests;
