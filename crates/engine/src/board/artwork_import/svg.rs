//! A reader for the geometric subset of SVG 1.1/2 (W3C): `path`, `rect`, `circle`, `ellipse`,
//! `line`, `polyline` and `polygon`, inside `svg`, `g`, `a` and `switch` containers, with
//! `transform`, `display` and `fill-rule`. Lengths come out in millimetres with Y pointing down,
//! as on the board. Elements that draw something else, such as text, images and `<use>`, are
//! reported as unsupported rather than dropped; elements that never draw on their own
//! (definitions, styles, metadata, editor namespaces) are skipped.

use super::{
    Contour, FillRule, Finding, Parsed, ReadOptions, Shape, UNGROUPED,
    curves::{self, Detail, Ellipse, P, Traced},
};
use std::f64::consts::TAU;

const SVG_NS: &str = "http://www.w3.org/2000/svg";
const INKSCAPE_NS: &str = "http://www.inkscape.org/namespaces/inkscape";
/// The most XML nodes read from one file.
const MAX_NODES: u32 = 500_000;
/// The deepest element nesting followed.
const MAX_DEPTH: usize = 128;
/// The note for elements that aren't displayed.
const HIDDEN: &str = "hidden elements (display: none) left out";
/// CSS pixels per inch, which SVG user units default to.
const PX_PER_IN: f64 = 96.;

/// An affine map `(x, y) → (a·x + c·y + e, b·x + d·y + f)`, as SVG writes `matrix(a b c d e f)`.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Affine([f64; 6]);

impl Affine {
    const IDENTITY: Self = Self([1., 0., 0., 1., 0., 0.]);

    /// This map applied after `inner`, as nested `transform` attributes compose.
    fn then(self, inner: Self) -> Self {
        let [a1, b1, c1, d1, e1, f1] = self.0;
        let [a2, b2, c2, d2, e2, f2] = inner.0;
        Self([a1 * a2 + c1 * b2, b1 * a2 + d1 * b2, a1 * c2 + c1 * d2, b1 * c2 + d1 * d2, a1 * e2 + c1 * f2 + e1, b1 * e2 + d1 * f2 + f1])
    }

    fn apply(self, [x, y]: P) -> P {
        let [a, b, c, d, e, f] = self.0;
        [a * x + c * y + e, b * x + d * y + f]
    }

    /// The largest factor by which the map stretches a length in any direction: the larger
    /// singular value of its linear part.
    fn scale(self) -> f64 {
        let [a, b, c, d, ..] = self.0;
        ((a + d).hypot(b - c) + (a - d).hypot(b + c)) / 2.
    }

    fn translate(x: f64, y: f64) -> Self {
        Self([1., 0., 0., 1., x, y])
    }

    fn scaling(x: f64, y: f64) -> Self {
        Self([x, 0., 0., y, 0., 0.])
    }
}

/// Parse an SVG document into shapes in millimetres.
///
/// # Errors
/// Returns why the text isn't a readable SVG document, or that it needs more than
/// `options.max_points` points at the requested tolerance.
pub(super) fn read(text: &str, options: &ReadOptions<'_>) -> Result<Parsed, String> {
    let document = roxmltree::Document::parse_with_options(text, roxmltree::ParsingOptions { allow_dtd: true, nodes_limit: MAX_NODES })
        .map_err(|error| format!("it isn't well-formed XML ({error})"))?;
    let root = document.root_element();
    if root.tag_name().name() != "svg" || !matches!(root.tag_name().namespace(), None | Some(SVG_NS)) {
        return Err("its root element isn't <svg>".into());
    }
    let mut parsed = Parsed::default();
    let base = root_units(root, options, &mut parsed);
    let base = match root.attribute("transform").map(transform) {
        Some(Ok(own)) => base.then(own),
        Some(Err(error)) => return Err(format!("the root transform can't be read ({error})")),
        None => base,
    };
    let mut walk = Walk {
        line_ends: text.bytes().enumerate().filter(|(_, byte)| *byte == b'\n').map(|(offset, _)| offset).collect(),
        options,
        parsed,
        points: 0,
        detail: Detail::new(options.tolerance_mm, options.max_points),
        names: Vec::new(),
        listed: Vec::new(),
        ungrouped: false,
        blocked: false,
        fault: None,
    };
    if property(root, "display") == Some("none") {
        walk.parsed.note(HIDDEN);
        return Ok(walk.parsed);
    }
    walk.children(root, base, FillRule::NonZero, 0)?;
    if walk.ungrouped && !walk.parsed.layers.is_empty() {
        walk.parsed.layers.insert(UNGROUPED.to_owned());
    }
    Ok(walk.parsed)
}

/// Choose millimetres per user unit: the parameter, else the root's absolute width over its
/// viewBox width, else CSS pixels. Records the choice in `parsed` and returns the base map,
/// which puts the top-left corner of the viewBox, when there is one, at the file origin.
fn root_units(root: roxmltree::Node<'_, '_>, options: &ReadOptions<'_>, parsed: &mut Parsed) -> Affine {
    let view_box = root.attribute("viewBox").and_then(|text| numbers(text).ok()).filter(|n| n.len() == 4 && n[2] > 0. && n[3] > 0.);
    let corner = view_box.as_ref().map_or(Affine::IDENTITY, |n| Affine::translate(-n[0], -n[1]));
    if let Some(unit) = options.units {
        parsed.mm_per_unit = unit.mm();
        parsed.units = unit.key().to_owned();
        parsed.units_source = "parameter".into();
        return Affine::scaling(unit.mm(), unit.mm()).then(corner);
    }
    let width = root.attribute("width").and_then(absolute_mm);
    let height = root.attribute("height").and_then(absolute_mm);
    let px = 25.4 / PX_PER_IN;
    let (mm, source) = match (&view_box, width) {
        (Some(view_box), Some(width)) => {
            if let Some(height) = height
                && ((height / view_box[3]) - (width / view_box[2])).abs() > 1e-6 * (width / view_box[2])
            {
                parsed.note("non-uniform viewBox scaling: the width's scale was used for both axes");
            }
            (width / view_box[2], "the SVG width and viewBox")
        }
        _ => (px, "CSS pixels (96 per inch), as the SVG declares no absolute size"),
    };
    parsed.mm_per_unit = mm;
    parsed.units = if (mm - 1.).abs() < 1e-9 {
        "mm".into()
    } else if (mm - px).abs() < 1e-9 {
        "px".into()
    } else {
        format!("user units of {mm:.6} mm")
    };
    parsed.units_source = source.into();
    Affine::scaling(mm, mm).then(corner)
}

/// One pass over the element tree.
struct Walk<'a> {
    /// The byte offset of every line break, so naming an element's line doesn't scan the file.
    line_ends: Vec<usize>,
    options: &'a ReadOptions<'a>,
    parsed: Parsed,
    points: usize,
    /// The flattening tolerance in millimetres and the points the file's curves may still add.
    detail: Detail,
    /// IDs and labels of the enclosing groups, for the source-layer filter.
    names: Vec<String>,
    /// For each enclosing group that is listed as a source layer, where its names start.
    listed: Vec<usize>,
    /// Whether something is drawn outside every listed group.
    ungrouped: bool,
    /// Whether an enclosing coordinate system can't be read, so nothing in it can be placed.
    blocked: bool,
    /// Why, until the first chosen element in it reports it.
    fault: Option<Finding>,
}

impl Walk<'_> {
    /// Visit the element children of `node` under `ctm` and the inherited fill rule.
    fn children(&mut self, node: roxmltree::Node<'_, '_>, ctm: Affine, rule: FillRule, depth: usize) -> Result<(), String> {
        if depth > MAX_DEPTH {
            return Err(format!("elements nest deeper than {MAX_DEPTH} levels"));
        }
        for child in node.children().filter(roxmltree::Node::is_element) {
            self.element(child, ctm, rule, depth)?;
        }
        Ok(())
    }

    /// Where an element starts in the file, for findings.
    fn location(&self, node: roxmltree::Node<'_, '_>) -> String {
        let row = self.line_ends.partition_point(|&end| end < node.range().start) + 1;
        match node.attribute("id") {
            Some(id) => format!("<{}> \"{id}\" at line {row}", node.tag_name().name()),
            None => format!("<{}> at line {row}", node.tag_name().name()),
        }
    }

    /// Whether the caller's source layers leave out an element drawn at this point; counts it in
    /// the notes when so. The innermost listed group decides, or a named group inside it, so
    /// leaving out a layer works inside a chosen one too.
    fn left_out(&mut self) -> bool {
        let chosen = &self.options.layers;
        let inside = self.names[self.listed.last().copied().unwrap_or(0)..].iter().any(|name| chosen.contains(name));
        let left_out = !(chosen.is_empty() || inside || (self.listed.is_empty() && chosen.contains(UNGROUPED)));
        self.ungrouped |= self.listed.is_empty();
        if left_out {
            self.parsed.note("elements outside the chosen source layers left out");
        }
        left_out
    }

    fn unsupported(&mut self, node: roxmltree::Node<'_, '_>, what: impl Into<String>) {
        let location = self.location(node);
        self.parsed.unsupported.push(Finding { what: what.into(), location });
    }

    /// Visit one element: descend into containers, trace shapes, skip what never draws and
    /// report what draws but can't be traced.
    fn element(&mut self, node: roxmltree::Node<'_, '_>, ctm: Affine, inherited: FillRule, depth: usize) -> Result<(), String> {
        if !matches!(node.tag_name().namespace(), None | Some(SVG_NS)) {
            return Ok(());
        }
        let name = node.tag_name().name();
        if matches!(
            name,
            "defs"
                | "symbol"
                | "clipPath"
                | "mask"
                | "pattern"
                | "marker"
                | "linearGradient"
                | "radialGradient"
                | "filter"
                | "style"
                | "title"
                | "desc"
                | "metadata"
                | "script"
                | "font"
                | "font-face"
                | "cursor"
                | "view"
                | "animate"
                | "animateMotion"
                | "animateTransform"
                | "set"
        ) {
            return Ok(());
        }
        if property(node, "display") == Some("none") {
            self.parsed.note(HIDDEN);
            return Ok(());
        }
        let ctm = match node.attribute("transform").map(transform) {
            Some(Ok(own)) => ctm.then(own),
            Some(Err(error)) => {
                return self.blocking(node, format!("unreadable transform ({error})"), |walk| walk.visit(node, ctm, inherited, depth));
            }
            None => ctm,
        };
        self.visit(node, ctm, inherited, depth)
    }

    /// Run `visit` on elements whose coordinates can't be read because of `what` on `node`.
    /// Their groups are still listed; the first element the caller chose reports `what`, so a
    /// fault in a source layer that is left out doesn't matter. Inside another such element
    /// only the outer fault is reported.
    fn blocking(&mut self, node: roxmltree::Node<'_, '_>, what: String, visit: impl FnOnce(&mut Self) -> Result<(), String>) -> Result<(), String> {
        if self.blocked {
            return visit(self);
        }
        self.blocked = true;
        self.fault = Some(Finding { what, location: self.location(node) });
        let result = visit(self);
        self.blocked = false;
        self.fault = None;
        result
    }

    /// Descend into a container or trace a shape whose own transform is already in `ctm`.
    fn visit(&mut self, node: roxmltree::Node<'_, '_>, ctm: Affine, inherited: FillRule, depth: usize) -> Result<(), String> {
        let name = node.tag_name().name();
        let rule = match property(node, "fill-rule") {
            Some("evenodd") => FillRule::EvenOdd,
            Some("nonzero") => FillRule::NonZero,
            _ => inherited,
        };
        match name {
            "g" | "a" => {
                let (names, listed) = self.group_names(node, depth);
                let (before, outer) = (self.names.len(), self.listed.len());
                if listed {
                    self.listed.push(before);
                }
                self.names.extend(names);
                let result = self.children(node, ctm, rule, depth + 1);
                self.names.truncate(before);
                self.listed.truncate(outer);
                result
            }
            "svg" => match nested_viewport(node) {
                Ok(viewport) => self.children(node, ctm.then(viewport), rule, depth + 1),
                Err(error) => self.blocking(node, error, |walk| walk.children(node, ctm, rule, depth + 1)),
            },
            "switch" => match node.first_element_child() {
                Some(first) => self.element(first, ctm, rule, depth + 1),
                None => Ok(()),
            },
            _ if self.left_out() || self.options.names_only => Ok(()),
            _ if self.blocked => {
                self.parsed.unsupported.extend(self.fault.take());
                Ok(())
            }
            "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon" => self.shape(node, ctm, rule),
            "text" => {
                self.unsupported(node, "text (convert it to paths in your drawing program)");
                Ok(())
            }
            "image" => {
                self.unsupported(node, "embedded image");
                Ok(())
            }
            "use" => {
                self.unsupported(node, "reused element (<use>); unlink the clone in your drawing program");
                Ok(())
            }
            other => {
                self.unsupported(node, format!("<{other}> element"));
                Ok(())
            }
        }
    }

    /// The names a group contributes to the source-layer filter: its ID and Inkscape label,
    /// unless they are empty.
    /// Labelled layers and top-level groups are listed as the file's layers; the flag says
    /// whether this one was.
    fn group_names(&mut self, node: roxmltree::Node<'_, '_>, depth: usize) -> (Vec<String>, bool) {
        let label = node.attribute((INKSCAPE_NS, "label")).filter(|name| !name.is_empty());
        let id = node.attribute("id").filter(|name| !name.is_empty());
        let layer = node.attribute((INKSCAPE_NS, "groupmode")) == Some("layer");
        let listed = label.filter(|_| layer).or(label.filter(|_| depth == 0)).or(id.filter(|_| depth == 0));
        if let Some(name) = listed {
            self.parsed.layers.insert(name.to_owned());
        }
        (label.into_iter().chain(id).map(str::to_owned).collect(), listed.is_some())
    }

    /// Trace one basic shape or path into a shape, or report why it can't be read.
    fn shape(&mut self, node: roxmltree::Node<'_, '_>, ctm: Affine, rule: FillRule) -> Result<(), String> {
        let detail = &mut self.detail;
        let traced = match node.tag_name().name() {
            "path" => node.attribute("d").map_or(Ok(Vec::new()), |d| path(d, ctm, detail)),
            "rect" => rect(node, ctm, detail),
            "circle" => circle(node, ctm, detail),
            "ellipse" => ellipse(node, ctm, detail),
            "line" => line(node, ctm),
            "polyline" => poly(node, ctm, false),
            _ => poly(node, ctm, true),
        };
        if self.detail.spent() {
            return Err(format!("it needs more than {} points at this tolerance", self.options.max_points));
        }
        let traced = match traced {
            Ok(traced) => traced,
            Err(error) => {
                self.unsupported(node, format!("unreadable geometry ({error})"));
                return Ok(());
            }
        };
        if traced.is_empty() {
            return Ok(());
        }
        self.points += traced.iter().map(|(points, _)| points.len()).sum::<usize>();
        if self.points > self.options.max_points {
            return Err(format!("it needs more than {} points at this tolerance", self.options.max_points));
        }
        let source = self.location(node);
        let contours = traced.into_iter().map(|(points, closed)| Contour { points, closed, source: source.clone() }).collect();
        self.parsed.shapes.push(Shape { contours, fill_rule: rule });
        Ok(())
    }
}

/// A presentation property from the `style` attribute, which takes precedence, or from the
/// attribute of the same name. Values are trimmed; `!important` is ignored.
fn property<'a>(node: roxmltree::Node<'a, '_>, name: &str) -> Option<&'a str> {
    let from_style = node.attribute("style").and_then(|style| {
        style
            .split(';')
            .filter_map(|declaration| declaration.split_once(':'))
            .find_map(|(key, value)| (key.trim() == name).then(|| value.trim().trim_end_matches("!important").trim()))
    });
    from_style.or_else(|| node.attribute(name).map(str::trim))
}

/// The map a nested `<svg>` applies: its x/y offset, then its viewBox scaled to its width and
/// height when both are given in user units.
fn nested_viewport(node: roxmltree::Node<'_, '_>) -> Result<Affine, String> {
    let x = attribute_length(node, "x")?;
    let y = attribute_length(node, "y")?;
    let mut map = Affine::translate(x, y);
    if let Some(view_box) = node.attribute("viewBox") {
        let view_box = numbers(view_box)?;
        let (width, height) = (node.attribute("width").map(length).transpose()?, node.attribute("height").map(length).transpose()?);
        if let ([min_x, min_y, vb_width, vb_height], Some(width), Some(height)) = (view_box.as_slice(), width, height)
            && *vb_width > 0.
            && *vb_height > 0.
        {
            map = map.then(Affine::scaling(width / vb_width, height / vb_height)).then(Affine::translate(-min_x, -min_y));
        } else {
            return Err("nested <svg> viewBox without a width and height".into());
        }
    }
    Ok(map)
}

/// A length attribute in user units; absent is zero.
fn attribute_length(node: roxmltree::Node<'_, '_>, name: &str) -> Result<f64, String> {
    node.attribute(name).map_or(Ok(0.), length)
}

/// Split a number and its unit suffix.
fn split_unit(text: &str) -> Result<(f64, &str), String> {
    let text = text.trim();
    let mut cursor = Cursor::new(text);
    let value = cursor.number()?;
    Ok((value, text[cursor.index..].trim()))
}

/// A length in user units (CSS pixels) from a number with an optional absolute unit.
fn length(text: &str) -> Result<f64, String> {
    let (value, unit) = split_unit(text)?;
    let factor = match unit {
        "" | "px" => 1.,
        "mm" => PX_PER_IN / 25.4,
        "cm" => PX_PER_IN / 2.54,
        "in" => PX_PER_IN,
        "pt" => PX_PER_IN / 72.,
        "pc" => PX_PER_IN / 6.,
        other => return Err(format!("relative or unknown length unit `{other}`")),
    };
    Ok(value * factor)
}

/// The root width or height in millimetres when it is a positive absolute length.
fn absolute_mm(text: &str) -> Option<f64> {
    let (value, unit) = split_unit(text).ok()?;
    let mm = match unit {
        "mm" => value,
        "cm" => value * 10.,
        "in" => value * 25.4,
        "pt" => value * 25.4 / 72.,
        "pc" => value * 25.4 / 6.,
        "" | "px" => value * 25.4 / PX_PER_IN,
        _ => return None,
    };
    (mm.is_finite() && mm > 0.).then_some(mm)
}

/// A whitespace- or comma-separated list of numbers.
fn numbers(text: &str) -> Result<Vec<f64>, String> {
    let mut cursor = Cursor::new(text);
    let mut out = Vec::new();
    while !cursor.done() {
        out.push(cursor.number()?);
    }
    Ok(out)
}

/// A byte cursor over SVG number syntax.
struct Cursor<'a> {
    bytes: &'a [u8],
    index: usize,
}

impl<'a> Cursor<'a> {
    fn new(text: &'a str) -> Self {
        Self { bytes: text.as_bytes(), index: 0 }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.index).copied()
    }

    /// Skip whitespace and commas.
    fn skip(&mut self) {
        while self.peek().is_some_and(|byte| byte.is_ascii_whitespace() || byte == b',') {
            self.index += 1;
        }
    }

    /// Whether only separators remain.
    fn done(&mut self) -> bool {
        self.skip();
        self.index >= self.bytes.len()
    }

    fn digits(&mut self) -> bool {
        let start = self.index;
        while self.peek().is_some_and(|byte| byte.is_ascii_digit()) {
            self.index += 1;
        }
        self.index > start
    }

    /// One number: sign, digits, fraction and exponent, as SVG path data allows them to run
    /// together (`1.5.5` is 1.5 then .5).
    fn number(&mut self) -> Result<f64, String> {
        self.skip();
        let start = self.index;
        if matches!(self.peek(), Some(b'+' | b'-')) {
            self.index += 1;
        }
        let mut any = self.digits();
        if self.peek() == Some(b'.') {
            self.index += 1;
            any |= self.digits();
        }
        if !any {
            return Err(format!("expected a number at character {}", start + 1));
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            let mark = self.index;
            self.index += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.index += 1;
            }
            if !self.digits() {
                self.index = mark;
            }
        }
        let text = std::str::from_utf8(&self.bytes[start..self.index]).map_err(|error| error.to_string())?;
        text.parse::<f64>().ok().filter(|value| value.is_finite()).ok_or_else(|| format!("number `{text}` out of range"))
    }

    /// An arc flag: a single `0` or `1`, which may run into the next number.
    fn flag(&mut self) -> Result<bool, String> {
        self.skip();
        match self.peek() {
            Some(b'0') => {
                self.index += 1;
                Ok(false)
            }
            Some(b'1') => {
                self.index += 1;
                Ok(true)
            }
            _ => Err(format!("expected an arc flag at character {}", self.index + 1)),
        }
    }

    fn pair(&mut self) -> Result<P, String> {
        Ok([self.number()?, self.number()?])
    }
}

/// Parse a `transform` list, composing left to right as SVG does.
fn transform(text: &str) -> Result<Affine, String> {
    let mut result = Affine::IDENTITY;
    let mut rest = text.trim();
    while !rest.is_empty() {
        let open = rest.find('(').ok_or("expected `(`")?;
        let close = rest.find(')').ok_or("expected `)`")?;
        if close < open {
            return Err("unbalanced parentheses".into());
        }
        let name = rest[..open].trim().trim_start_matches(',').trim();
        let args = numbers(&rest[open + 1..close])?;
        let step = match (name, args.as_slice()) {
            ("matrix", [a, b, c, d, e, f]) => Affine([*a, *b, *c, *d, *e, *f]),
            ("translate", [x]) => Affine::translate(*x, 0.),
            ("translate", [x, y]) => Affine::translate(*x, *y),
            ("scale", [s]) => Affine::scaling(*s, *s),
            ("scale", [x, y]) => Affine::scaling(*x, *y),
            ("rotate", [angle]) => rotation(*angle),
            ("rotate", [angle, x, y]) => Affine::translate(*x, *y).then(rotation(*angle)).then(Affine::translate(-x, -y)),
            ("skewX", [angle]) => Affine([1., 0., angle.to_radians().tan(), 1., 0., 0.]),
            ("skewY", [angle]) => Affine([1., angle.to_radians().tan(), 0., 1., 0., 0.]),
            _ => return Err(format!("unknown transform `{name}` with {} arguments", args.len())),
        };
        result = result.then(step);
        rest = rest[close + 1..].trim_start().trim_start_matches(',').trim_start();
    }
    if result.0.iter().any(|value| !value.is_finite()) {
        return Err("non-finite transform".into());
    }
    Ok(result)
}

fn rotation(degrees: f64) -> Affine {
    let (sin, cos) = degrees.to_radians().sin_cos();
    Affine([cos, sin, -sin, cos, 0., 0.])
}

/// Trace SVG path data (all commands of the SVG 1.1 path grammar) through `ctm`.
///
/// # Errors
/// Returns the first syntax error; SVG would draw up to it, but a partial logo isn't wanted.
fn path(data: &str, ctm: Affine, detail: &mut Detail) -> Result<Traced, String> {
    let map = |p: P| ctm.apply(p);
    let scale = ctm.scale();
    let mut cursor = Cursor::new(data);
    let mut out = Vec::new();
    let mut points: Vec<P> = Vec::new();
    let (mut current, mut start, mut control) = ([0., 0.], [0., 0.], [0., 0.]);
    let mut command: Option<u8> = None;
    let mut previous = b' ';
    while !cursor.done() {
        let byte = cursor.peek().unwrap_or(b' ');
        if byte.is_ascii_alphabetic() {
            cursor.index += 1;
            if matches!(byte, b'Z' | b'z') {
                if points.len() > 1 {
                    out.push((std::mem::take(&mut points), true));
                }
                points.clear();
                current = start;
                previous = b'Z';
                command = Some(byte);
                continue;
            }
            if !b"MmLlHhVvCcSsQqTtAa".contains(&byte) {
                return Err(format!("unknown path command `{}`", byte as char));
            }
            command = Some(byte);
        }
        let Some(letter) = command.filter(|letter| !matches!(letter, b'Z' | b'z')) else {
            return Err(format!("expected a path command at character {}", cursor.index + 1));
        };
        let relative = letter.is_ascii_lowercase();
        let upper = letter.to_ascii_uppercase();
        let base = if relative { current } else { [0., 0.] };
        let at = |p: P| [base[0] + p[0], base[1] + p[1]];
        if upper != b'M' && points.is_empty() {
            points.push(map(current));
        }
        match upper {
            b'M' => {
                let p = at(cursor.pair()?);
                if points.len() > 1 {
                    out.push((std::mem::take(&mut points), false));
                }
                points.clear();
                points.push(map(p));
                (current, start) = (p, p);
                command = Some(if relative { b'l' } else { b'L' });
            }
            b'L' => {
                current = at(cursor.pair()?);
                points.push(map(current));
            }
            b'H' => {
                let x = cursor.number()? + if relative { current[0] } else { 0. };
                current = [x, current[1]];
                points.push(map(current));
            }
            b'V' => {
                let y = cursor.number()? + if relative { current[1] } else { 0. };
                current = [current[0], y];
                points.push(map(current));
            }
            b'C' | b'S' => {
                let first = if upper == b'C' {
                    at(cursor.pair()?)
                } else if matches!(previous, b'C' | b'S') {
                    reflect(current, control)
                } else {
                    current
                };
                let second = at(cursor.pair()?);
                let end = at(cursor.pair()?);
                curves::cubic(map(current), map(first), map(second), map(end), detail, &mut points);
                (control, current) = (second, end);
            }
            b'Q' | b'T' => {
                let middle = if upper == b'Q' {
                    at(cursor.pair()?)
                } else if matches!(previous, b'Q' | b'T') {
                    reflect(current, control)
                } else {
                    current
                };
                let end = at(cursor.pair()?);
                curves::quadratic(map(current), map(middle), map(end), detail, &mut points);
                (control, current) = (middle, end);
            }
            _ => {
                let (rx, ry, rotation) = (cursor.number()?, cursor.number()?, cursor.number()?);
                let (large, sweep) = (cursor.flag()?, cursor.flag()?);
                let end = at(cursor.pair()?);
                arc(current, [rx, ry], rotation, large, sweep, end, &map, scale, detail, &mut points);
                current = end;
            }
        }
        previous = upper;
    }
    if points.len() > 1 {
        out.push((points, false));
    }
    Ok(out)
}

/// The reflection of `control` about `point`, for the smooth curve commands.
fn reflect(point: P, control: P) -> P {
    [2. * point[0] - control[0], 2. * point[1] - control[1]]
}

/// Append an SVG elliptical arc from `from` to `to`, converted from endpoint to centre form as
/// SVG's implementation notes describe, with out-of-range radii scaled up and zero radii drawn as
/// a straight line. The last point is `to` exactly.
#[allow(clippy::too_many_arguments)]
fn arc(from: P, radii: P, rotation: f64, large: bool, sweep: bool, to: P, map: &dyn Fn(P) -> P, scale: f64, detail: &mut Detail, out: &mut Vec<P>) {
    if from == to {
        return;
    }
    let (mut rx, mut ry) = (radii[0].abs(), radii[1].abs());
    if rx == 0. || ry == 0. {
        out.push(map(to));
        return;
    }
    let phi = rotation.to_radians();
    let (sin, cos) = phi.sin_cos();
    let (dx, dy) = ((from[0] - to[0]) / 2., (from[1] - to[1]) / 2.);
    let (x1, y1) = (cos * dx + sin * dy, -sin * dx + cos * dy);
    let lambda = (x1 * x1) / (rx * rx) + (y1 * y1) / (ry * ry);
    if lambda > 1. {
        rx *= lambda.sqrt();
        ry *= lambda.sqrt();
    }
    let numerator = rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1;
    let denominator = rx * rx * y1 * y1 + ry * ry * x1 * x1;
    let mut coefficient = if denominator == 0. { 0. } else { (numerator / denominator).max(0.).sqrt() };
    if large == sweep {
        coefficient = -coefficient;
    }
    let (cx1, cy1) = (coefficient * rx * y1 / ry, -coefficient * ry * x1 / rx);
    let center = [cos * cx1 - sin * cy1 + (from[0] + to[0]) / 2., sin * cx1 + cos * cy1 + (from[1] + to[1]) / 2.];
    let angle = |u: P, v: P| (u[0] * v[1] - u[1] * v[0]).atan2(u[0] * v[0] + u[1] * v[1]);
    let u = [(x1 - cx1) / rx, (y1 - cy1) / ry];
    let v = [(-x1 - cx1) / rx, (-y1 - cy1) / ry];
    let start = angle([1., 0.], u);
    let mut delta = angle(u, v);
    if !sweep && delta > 0. {
        delta -= TAU;
    } else if sweep && delta < 0. {
        delta += TAU;
    }
    Ellipse { center, rx, ry, phi, start, sweep: delta }.flatten(scale, detail, map, out);
    if let Some(last) = out.last_mut() {
        *last = map(to);
    }
}

/// A `<rect>`, with rounded corners when `rx`/`ry` are given. Zero width or height draws nothing.
fn rect(node: roxmltree::Node<'_, '_>, ctm: Affine, detail: &mut Detail) -> Result<Traced, String> {
    let (x, y) = (attribute_length(node, "x")?, attribute_length(node, "y")?);
    let (width, height) = (attribute_length(node, "width")?, attribute_length(node, "height")?);
    if width <= 0. || height <= 0. {
        return Ok(Vec::new());
    }
    let radius = |name: &str| node.attribute(name).filter(|value| value.trim() != "auto").map(length).transpose();
    let (rx, ry) = match (radius("rx")?, radius("ry")?) {
        (Some(rx), Some(ry)) => (rx, ry),
        (Some(r), None) | (None, Some(r)) => (r, r),
        (None, None) => (0., 0.),
    };
    let (rx, ry) = (rx.abs().min(width / 2.), ry.abs().min(height / 2.));
    let map = |p: P| ctm.apply(p);
    if rx == 0. || ry == 0. {
        return Ok(vec![([[x, y], [x + width, y], [x + width, y + height], [x, y + height]].map(map).to_vec(), true)]);
    }
    let mut points = vec![map([x + rx, y])];
    let corners = [
        ([x + width - rx, y], [x + width - rx, y + ry], -TAU / 4.),
        ([x + width, y + height - ry], [x + width - rx, y + height - ry], 0.),
        ([x + rx, y + height], [x + rx, y + height - ry], TAU / 4.),
        ([x, y + ry], [x + rx, y + ry], TAU / 2.),
    ];
    for (line_end, center, start) in corners {
        points.push(map(line_end));
        Ellipse { center, rx, ry, phi: 0., start, sweep: TAU / 4. }.flatten(ctm.scale(), detail, &map, &mut points);
    }
    points.pop();
    Ok(vec![(points, true)])
}

/// A full ellipse as one closed contour, starting at angle zero.
fn full_ellipse(center: P, rx: f64, ry: f64, ctm: Affine, detail: &mut Detail) -> Traced {
    if rx <= 0. || ry <= 0. {
        return Vec::new();
    }
    let map = |p: P| ctm.apply(p);
    let mut points = vec![map([center[0] + rx, center[1]])];
    Ellipse { center, rx, ry, phi: 0., start: 0., sweep: TAU }.flatten(ctm.scale(), detail, &map, &mut points);
    points.pop();
    vec![(points, true)]
}

fn circle(node: roxmltree::Node<'_, '_>, ctm: Affine, detail: &mut Detail) -> Result<Traced, String> {
    let r = attribute_length(node, "r")?;
    Ok(full_ellipse([attribute_length(node, "cx")?, attribute_length(node, "cy")?], r, r, ctm, detail))
}

/// An `<ellipse>`. A missing or `auto` radius copies the other one; without either, or with a
/// radius that isn't positive, it draws nothing.
fn ellipse(node: roxmltree::Node<'_, '_>, ctm: Affine, detail: &mut Detail) -> Result<Traced, String> {
    let radius = |name: &str| node.attribute(name).filter(|value| value.trim() != "auto").map(length).transpose();
    let (rx, ry) = match (radius("rx")?, radius("ry")?) {
        (Some(rx), Some(ry)) => (rx, ry),
        (Some(r), None) | (None, Some(r)) => (r, r),
        (None, None) => (0., 0.),
    };
    Ok(full_ellipse([attribute_length(node, "cx")?, attribute_length(node, "cy")?], rx, ry, ctm, detail))
}

fn line(node: roxmltree::Node<'_, '_>, ctm: Affine) -> Result<Traced, String> {
    let from = [attribute_length(node, "x1")?, attribute_length(node, "y1")?];
    let to = [attribute_length(node, "x2")?, attribute_length(node, "y2")?];
    Ok(vec![(vec![ctm.apply(from), ctm.apply(to)], false)])
}

/// A `<polyline>` or `<polygon>`. An odd trailing coordinate is ignored, as SVG specifies.
fn poly(node: roxmltree::Node<'_, '_>, ctm: Affine, closed: bool) -> Result<Traced, String> {
    let values = numbers(node.attribute("points").unwrap_or_default())?;
    let points: Vec<P> = values.as_chunks::<2>().0.iter().map(|&pair| ctm.apply(pair)).collect();
    if points.len() < 2 {
        return Ok(Vec::new());
    }
    Ok(vec![(points, closed)])
}
