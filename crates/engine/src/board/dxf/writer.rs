//! A small writer for AutoCAD 2000 (`AC1015`) DXF drawings holding circles and polylines.
//!
//! The file skeleton, meaning the classes, symbol tables, blocks and objects that release 2000
//! readers insist on, follows SolidCraft's writer (`solidcraft-io`, see `ATTRIBUTION.md`). Group
//! codes follow Autodesk's public DXF reference.
//!
//! Coordinates arrive in nanometres with Y up. Arcs stay exact: a whole circle is a `CIRCLE`, and
//! an arc inside a path is the bulge of a polyline vertex.

use std::fmt::Write as _;

/// The drawing unit of a file. The header names it, so readers scale the drawing correctly.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    #[default]
    Mm,
    Inch,
}

impl Unit {
    /// Nanometres in one drawing unit: divide a length in nanometres by this to write it.
    fn nm(self) -> f64 {
        match self {
            Self::Mm => 1e6,
            Self::Inch => 25.4e6,
        }
    }

    /// `$INSUNITS`, then `$MEASUREMENT`.
    fn header(self) -> (i32, i32) {
        match self {
            Self::Mm => (4, 1),
            Self::Inch => (1, 0),
        }
    }

    /// Decimals that keep half a nanometre, the radius step of a whole-nanometre diameter.
    fn decimals(self) -> usize {
        match self {
            Self::Mm => 7,
            Self::Inch => 9,
        }
    }
}

/// One polyline vertex. `bulge` describes the edge to the next vertex: the tangent of a quarter of
/// its counterclockwise sweep, 0 for a straight edge.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Vertex {
    pub at: [f64; 2],
    pub bulge: f64,
}

/// One drawn object, in nanometres with Y up.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Shape {
    Circle { center: [f64; 2], radius: f64 },
    Path { vertices: Vec<Vertex>, closed: bool },
}

impl Shape {
    /// Points whose box holds the shape, with the far side of every arc between its vertices.
    fn extent(&self) -> Vec<[f64; 2]> {
        match self {
            Self::Circle { center: [x, y], radius } => vec![[x - radius, y - radius], [x + radius, y + radius]],
            Self::Path { vertices, closed } => {
                let mut points: Vec<_> = vertices.iter().map(|vertex| vertex.at).collect();
                let next = vertices.iter().skip(1).chain(vertices.first().filter(|_| *closed));
                for (vertex, end) in vertices.iter().zip(next).filter(|(vertex, _)| vertex.bulge != 0.) {
                    points.extend(bow(*vertex, end.at));
                }
                points
            }
        }
    }
}

/// The points of the arc from `start` to `end` that lie furthest along an axis.
fn bow(start: Vertex, end: [f64; 2]) -> impl Iterator<Item = [f64; 2]> {
    let Vertex { at: [x, y], bulge } = start;
    let (dx, dy) = (end[0] - x, end[1] - y);
    let lift = (1. - bulge * bulge) / (4. * bulge);
    let center = [(x + end[0]) / 2. - dy * lift, (y + end[1]) / 2. + dx * lift];
    let (radius, sweep) = ((x - center[0]).hypot(y - center[1]), 4. * bulge.atan());
    let from = (y - center[1]).atan2(x - center[0]);
    [(0., [1., 0.]), (0.5, [0., 1.]), (1., [-1., 0.]), (1.5, [0., -1.])].into_iter().filter_map(move |(turn, axis): (f64, [f64; 2])| {
        let ahead = ((turn * std::f64::consts::PI - from) * sweep.signum()).rem_euclid(std::f64::consts::TAU);
        (ahead <= sweep.abs()).then_some([center[0] + radius * axis[0], center[1] + radius * axis[1]])
    })
}

/// A drawing layer: a valid, unique name, a colour index and its objects.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Layer {
    pub name: String,
    pub color: i16,
    pub shapes: Vec<Shape>,
}

/// Make `name` a valid DXF layer name that no entry of `taken` uses, ignoring case, and record it.
/// Reserved and control characters, and those [`ascii`] cannot write, become `_`; a name in use
/// gets a number.
pub(super) fn layer_name(name: &str, taken: &mut Vec<String>) -> String {
    let cleaned: String = name
        .trim()
        .chars()
        .take(200)
        .map(|c| if c.is_control() || u32::from(c) > 0xFFFF || "<>/\\\":;?*|=,`".contains(c) { '_' } else { c })
        .collect();
    // "0" is the layer every drawing has; nothing is drawn on it.
    let base = if cleaned.is_empty() || cleaned == "0" { "Layer".to_owned() } else { cleaned };
    let mut unique = base.clone();
    let mut number = 2;
    while taken.iter().any(|used| used.to_lowercase() == unique.to_lowercase()) {
        unique = format!("{base}_{number}");
        number += 1;
    }
    taken.push(unique.clone());
    unique
}

/// Text in the file's ASCII: other letters as `\U+XXXX`, beyond U+FFFF as `_`.
fn ascii(text: &str) -> String {
    text.chars().fold(String::new(), |mut out, c| {
        match u32::from(c) {
            code if c.is_ascii() || code > 0xFFFF => out.push(if c.is_ascii() { c } else { '_' }),
            code => {
                let _ = write!(out, "\\U+{code:04X}");
            }
        }
        out
    })
}

/// Group codes and handles in file order.
struct Out {
    text: String,
    next: u64,
    unit: Unit,
}

impl Out {
    fn code(&mut self, code: i32, value: impl std::fmt::Display) {
        let _ = write!(self.text, "{code:>3}\n{value}\n");
    }

    /// Write `value` rounded to `decimals` places with trailing zeros removed, always keeping
    /// one decimal place so readers see a real number. Negative zero is written as `0.0`.
    fn decimal(&mut self, code: i32, value: f64, decimals: usize) {
        let text = format!("{value:.decimals$}");
        let trimmed = text.trim_end_matches('0').trim_end_matches('.');
        let whole = if matches!(trimmed, "" | "-0" | "-") { "0" } else { trimmed };
        let dot = if whole.contains('.') { "" } else { ".0" };
        self.code(code, format_args!("{whole}{dot}"));
    }

    /// A dimensionless number.
    fn number(&mut self, code: i32, value: f64) {
        self.decimal(code, value, 12);
    }

    /// A length given in nanometres, written in the file's unit.
    fn length(&mut self, code: i32, nm: f64) {
        self.decimal(code, nm / self.unit.nm(), self.unit.decimals());
    }

    fn point2(&mut self, code: i32, [x, y]: [f64; 2]) {
        self.length(code, x);
        self.length(code + 10, y);
    }

    fn point(&mut self, code: i32, at: [f64; 2]) {
        self.point2(code, at);
        self.length(code + 20, 0.);
    }

    fn handle(&mut self) -> String {
        let handle = format!("{:X}", self.next);
        self.next += 1;
        handle
    }

    fn section(&mut self, name: &str) {
        self.code(0, "SECTION");
        self.code(2, name);
    }

    /// Start a symbol table and return its handle.
    fn table(&mut self, name: &str, entries: usize) -> String {
        let handle = self.handle();
        self.code(0, "TABLE");
        self.code(2, name);
        self.code(5, &handle);
        self.code(330, 0);
        self.code(100, "AcDbSymbolTable");
        self.code(70, entries);
        handle
    }

    /// Start a record of the symbol table `table`.
    fn record(&mut self, kind: &str, subclass: &str, table: &str) {
        let handle = self.handle();
        self.code(0, kind);
        self.code(5, handle);
        self.code(330, table);
        self.code(100, "AcDbSymbolTableRecord");
        self.code(100, subclass);
    }

    /// The owner of an object held by a dictionary.
    fn owned(&mut self, owner: &str) {
        self.code(102, "{ACAD_REACTORS");
        self.code(330, owner);
        self.code(102, "}");
        self.code(330, owner);
    }

    /// A dictionary `handle` naming each entry's handle. A child dictionary records `owner`
    /// as its reactor and owner; the root dictionary has no owner and writes handle 0.
    fn dictionary(&mut self, handle: &str, owner: Option<&str>, entries: &[(&str, &str)]) {
        self.code(0, "DICTIONARY");
        self.code(5, handle);
        match owner {
            Some(owner) => self.owned(owner),
            None => self.code(330, 0),
        }
        self.code(100, "AcDbDictionary");
        self.code(281, 1);
        for (name, entry) in entries {
            self.code(3, name);
            self.code(350, entry);
        }
    }

    /// An empty block and its end, owned by the block record `owner`.
    fn block(&mut self, owner: &str, name: &str, paper: bool) {
        for (kind, subclass) in [("BLOCK", "AcDbBlockBegin"), ("ENDBLK", "AcDbBlockEnd")] {
            let handle = self.handle();
            self.code(0, kind);
            self.code(5, handle);
            self.code(330, owner);
            self.code(100, "AcDbEntity");
            if paper {
                self.code(67, 1);
            }
            self.code(8, "0");
            self.code(100, subclass);
            if kind == "BLOCK" {
                self.code(2, name);
                self.code(70, 0);
                self.point(10, [0.; 2]);
                self.code(3, name);
                self.code(1, "");
            }
        }
    }

    /// The layout of one space: no plotter, ISO A3 landscape at 1:1.
    fn layout(&mut self, [handle, owner, name, block_record]: [&str; 4], paper: bool, extents: [[f64; 2]; 2]) {
        self.code(0, "LAYOUT");
        self.code(5, handle);
        self.owned(owner);
        self.code(100, "AcDbPlotSettings");
        self.code(1, "");
        self.code(2, "none_device");
        self.code(4, "");
        self.code(6, "");
        for code in [40, 41, 42, 43] {
            self.number(code, 0.);
        }
        // The paper size is in millimetres whatever the drawing unit.
        self.number(44, 420.);
        self.number(45, 297.);
        for code in [46, 47, 48, 49, 140, 141] {
            self.number(code, 0.);
        }
        self.number(142, 1.);
        self.number(143, 1.);
        // Standard scale, plot styles, lineweights, viewports first; 1024 marks the model layout.
        self.code(70, 16 + 32 + 128 + 512 + if paper { 0 } else { 1024 });
        for (code, value) in [(72, "1"), (73, "0"), (74, "5"), (7, ""), (75, "16")] {
            self.code(code, value);
        }
        self.code(100, "AcDbLayout");
        self.code(1, name);
        self.code(70, 1);
        self.code(71, i32::from(paper));
        self.point2(10, [0.; 2]);
        self.number(11, 420.);
        self.number(21, 297.);
        self.point(12, [0.; 2]);
        let [low, high] = if paper { [[0.; 2]; 2] } else { extents };
        self.point(14, low);
        self.point(15, high);
        self.length(146, 0.);
        self.point(13, [0.; 2]);
        for (code, x, y) in [(16, 1., 0.), (17, 0., 1.)] {
            self.number(code, x);
            self.number(code + 10, y);
            self.number(code + 20, 0.);
        }
        self.code(76, 0);
        self.code(330, block_record);
    }

    /// One entity owned by the model space block record `model`, on layer `layer`: a whole
    /// circle as a `CIRCLE`, any other shape as an `LWPOLYLINE` whose arcs are vertex bulges.
    fn entity(&mut self, layer: &str, model: &str, shape: &Shape) {
        let handle = self.handle();
        self.code(0, if matches!(shape, Shape::Circle { .. }) { "CIRCLE" } else { "LWPOLYLINE" });
        self.code(5, handle);
        self.code(330, model);
        self.code(100, "AcDbEntity");
        self.code(8, layer);
        match shape {
            Shape::Circle { center, radius } => {
                self.code(100, "AcDbCircle");
                self.point(10, *center);
                self.length(40, *radius);
            }
            Shape::Path { vertices, closed } => {
                self.code(100, "AcDbPolyline");
                self.code(90, vertices.len());
                self.code(70, i32::from(*closed));
                for vertex in vertices {
                    self.point2(10, vertex.at);
                    if vertex.bulge != 0. {
                        self.number(42, vertex.bulge);
                    }
                }
            }
        }
    }
}

/// Write `layers` as one drawing in `unit`. The text depends only on the arguments. Layer names
/// must come from [`layer_name`], and coordinates must be finite.
pub(super) fn write(layers: &[Layer], unit: Unit) -> String {
    let points = layers.iter().flat_map(|layer| &layer.shapes).flat_map(Shape::extent);
    let extents = points.fold(None, |bounds: Option<[[f64; 2]; 2]>, at| {
        let [low, high] = bounds.unwrap_or([at; 2]);
        Some([[low[0].min(at[0]), low[1].min(at[1])], [high[0].max(at[0]), high[1].max(at[1])]])
    });
    let [low, high] = extents.unwrap_or_default();
    let mut o = Out { text: String::new(), next: 0x20, unit };
    let [model, paper, root, layouts, model_layout, paper_layout, plot_styles, normal] = std::array::from_fn(|_| o.handle());

    // The object types below that are not built in, which release 2000 wants named.
    o.section("CLASSES");
    for (record, class) in [("ACDBDICTIONARYWDFLT", "AcDbDictionaryWithDefault"), ("ACDBPLACEHOLDER", "AcDbPlaceHolder"), ("LAYOUT", "AcDbLayout")] {
        o.code(0, "CLASS");
        o.code(1, record);
        o.code(2, class);
        o.code(3, "ObjectDBX Classes");
        o.code(90, 0);
        o.code(280, 0);
        o.code(281, 0);
    }
    o.code(0, "ENDSEC");

    // Strict readers refuse a file without all nine tables, so the empty ones are written too.
    o.section("TABLES");
    let table = o.table("VPORT", 1);
    o.record("VPORT", "AcDbViewportTableRecord", &table);
    o.code(2, "*Active");
    o.code(70, 0);
    o.point2(10, [0.; 2]);
    o.number(11, 1.);
    o.number(21, 1.);
    o.point2(12, [(low[0] + high[0]) / 2., (low[1] + high[1]) / 2.]);
    o.point2(13, [0.; 2]);
    for code in [14, 24, 15, 25] {
        o.number(code, 10.);
    }
    for (code, value) in [(16, 0.), (26, 0.), (36, 1.), (17, 0.), (27, 0.), (37, 0.)] {
        o.number(code, value);
    }
    // Open showing the whole drawing in a 3:2 window.
    o.length(40, ((high[1] - low[1]).max((high[0] - low[0]) / 1.5) * 1.1).max(unit.nm()));
    for (code, value) in [(41, 1.5), (42, 50.), (43, 0.), (44, 0.), (50, 0.), (51, 0.)] {
        o.number(code, value);
    }
    for (code, value) in [(71, 0), (72, 1000), (73, 1), (74, 3), (75, 0), (76, 0), (77, 0), (78, 0)] {
        o.code(code, value);
    }
    o.code(0, "ENDTAB");
    let table = o.table("LTYPE", 3);
    for (name, description) in [("ByBlock", ""), ("ByLayer", ""), ("Continuous", "Solid line")] {
        o.record("LTYPE", "AcDbLinetypeTableRecord", &table);
        o.code(2, name);
        o.code(70, 0);
        o.code(3, description);
        o.code(72, 65);
        o.code(73, 0);
        o.number(40, 0.);
    }
    o.code(0, "ENDTAB");
    let names: Vec<_> = layers.iter().map(|layer| ascii(&layer.name)).collect();
    let table = o.table("LAYER", layers.len() + 1);
    for (name, color) in std::iter::once(("0", 7)).chain(names.iter().map(String::as_str).zip(layers.iter().map(|layer| layer.color))) {
        o.record("LAYER", "AcDbLayerTableRecord", &table);
        o.code(2, name);
        o.code(70, 0);
        o.code(62, color);
        o.code(6, "Continuous");
        o.code(370, -3);
        o.code(390, &normal);
    }
    o.code(0, "ENDTAB");
    let table = o.table("STYLE", 1);
    o.record("STYLE", "AcDbTextStyleTableRecord", &table);
    o.code(2, "Standard");
    o.code(70, 0);
    for (code, value) in [(40, 0.), (41, 1.), (50, 0.)] {
        o.number(code, value);
    }
    o.code(71, 0);
    o.number(42, 2.5);
    o.code(3, "txt");
    o.code(4, "");
    o.code(0, "ENDTAB");
    for name in ["VIEW", "UCS"] {
        o.table(name, 0);
        o.code(0, "ENDTAB");
    }
    let table = o.table("APPID", 1);
    o.record("APPID", "AcDbRegAppTableRecord", &table);
    o.code(2, "ACAD");
    o.code(70, 0);
    o.code(0, "ENDTAB");
    // This table has a subclass of its own, and its records keep their handle under 105.
    let table = o.table("DIMSTYLE", 1);
    o.code(100, "AcDbDimStyleTable");
    let handle = o.handle();
    o.code(0, "DIMSTYLE");
    o.code(105, handle);
    o.code(330, &table);
    o.code(100, "AcDbSymbolTableRecord");
    o.code(100, "AcDbDimStyleTableRecord");
    o.code(2, "Standard");
    o.code(70, 0);
    o.code(0, "ENDTAB");
    let table = o.table("BLOCK_RECORD", 2);
    for (handle, name, layout) in [(&model, "*Model_Space", &model_layout), (&paper, "*Paper_Space", &paper_layout)] {
        o.code(0, "BLOCK_RECORD");
        o.code(5, handle);
        o.code(330, &table);
        o.code(100, "AcDbSymbolTableRecord");
        o.code(100, "AcDbBlockTableRecord");
        o.code(2, name);
        o.code(340, layout);
    }
    o.code(0, "ENDTAB");
    o.code(0, "ENDSEC");

    o.section("BLOCKS");
    o.block(&model, "*Model_Space", false);
    o.block(&paper, "*Paper_Space", true);
    o.code(0, "ENDSEC");

    o.section("ENTITIES");
    for (layer, name) in layers.iter().zip(&names) {
        for shape in &layer.shapes {
            o.entity(name, &model, shape);
        }
    }
    o.code(0, "ENDSEC");

    o.section("OBJECTS");
    let groups = o.handle();
    o.dictionary(&root, None, &[("ACAD_GROUP", &groups), ("ACAD_LAYOUT", &layouts), ("ACAD_PLOTSTYLENAME", &plot_styles)]);
    o.dictionary(&groups, Some(&root), &[]);
    o.dictionary(&layouts, Some(&root), &[("Layout1", &paper_layout), ("Model", &model_layout)]);
    o.code(0, "ACDBDICTIONARYWDFLT");
    o.code(5, &plot_styles);
    o.owned(&root);
    o.code(100, "AcDbDictionary");
    o.code(281, 1);
    o.code(3, "Normal");
    o.code(350, &normal);
    o.code(100, "AcDbDictionaryWithDefault");
    o.code(340, &normal);
    o.code(0, "ACDBPLACEHOLDER");
    o.code(5, &normal);
    o.owned(&plot_styles);
    o.layout([&model_layout, &layouts, "Model", &model], false, [low, high]);
    o.layout([&paper_layout, &layouts, "Layout1", &paper], true, [low, high]);
    o.code(0, "ENDSEC");
    o.code(0, "EOF");

    // The header comes first in the file but needs the next free handle.
    let mut head = Out { text: String::new(), next: 0, unit };
    let (insunits, measurement) = unit.header();
    head.section("HEADER");
    head.code(9, "$ACADVER");
    head.code(1, "AC1015");
    head.code(9, "$DWGCODEPAGE");
    head.code(3, "ANSI_1252");
    head.code(9, "$HANDSEED");
    head.code(5, format_args!("{:X}", o.next));
    head.code(9, "$INSUNITS");
    head.code(70, insunits);
    head.code(9, "$MEASUREMENT");
    head.code(70, measurement);
    head.code(9, "$EXTMIN");
    head.point(10, low);
    head.code(9, "$EXTMAX");
    head.point(10, high);
    head.code(0, "ENDSEC");
    head.text.push_str(&o.text);
    head.text
}
