//! A reader for the 2D geometry of ASCII DXF files, following Autodesk's public DXF reference:
//! `LINE`, `ARC`, `CIRCLE`, `ELLIPSE`, `LWPOLYLINE` and `POLYLINE` (with bulges) and `SPLINE`
//! (evaluated from its control points, knots and weights) in the ENTITIES section. Drawing units
//! come from `$INSUNITS`. Coordinates come out in millimetres with Y flipped to point down, as on
//! the board. Other entities, such as text, hatches and block references, are reported as
//! unsupported; paper-space entities and other drawing layers are left out with a note.

use super::{
    Contour, FillRule, Finding, JOIN_MM, Parsed, ReadOptions, Shape,
    curves::{self, Detail, Ellipse, P, Traced},
};
use std::f64::consts::TAU;

/// The most entities read from one file.
const MAX_ENTITIES: usize = 200_000;

/// One group code and its value, with the 1-based line of the code.
#[derive(Clone, Copy, Debug)]
struct Pair<'a> {
    code: i32,
    value: &'a str,
    line: usize,
}

/// Split the file into group pairs.
///
/// # Errors
/// Returns the line of the first group code that isn't an integer.
fn pairs(text: &str) -> Result<Vec<Pair<'_>>, String> {
    let mut lines = text.lines().enumerate();
    let mut out = Vec::new();
    while let Some((index, code)) = lines.next() {
        let code = code.trim();
        if code.is_empty() {
            continue;
        }
        let code: i32 = code.parse().map_err(|_| format!("line {} should hold a group code, not `{code}`", index + 1))?;
        let Some((_, value)) = lines.next() else {
            return Err(format!("group code {code} on line {} has no value", index + 1));
        };
        out.push(Pair { code, value: value.trim(), line: index + 1 });
    }
    Ok(out)
}

/// Millimetres per drawing unit for a `$INSUNITS` code, with the unit's name.
fn insunits(code: i64) -> Option<(f64, &'static str)> {
    Some(match code {
        1 => (25.4, "in"),
        2 => (304.8, "ft"),
        4 => (1., "mm"),
        5 => (10., "cm"),
        6 => (1000., "m"),
        8 => (25.4e-6, "µin"),
        9 => (0.0254, "mil"),
        10 => (914.4, "yd"),
        13 => (0.001, "µm"),
        14 => (100., "dm"),
        _ => return None,
    })
}

/// One entity's group pairs after its type.
struct Entity<'a> {
    kind: &'a str,
    line: usize,
    pairs: &'a [Pair<'a>],
}

impl<'a> Entity<'a> {
    fn get(&self, code: i32) -> Option<&'a str> {
        self.pairs.iter().find(|pair| pair.code == code).map(|pair| pair.value)
    }

    /// A real value, or `default` when the code is absent.
    fn real(&self, code: i32, default: Option<f64>) -> Result<f64, String> {
        match self.get(code) {
            Some(value) => value.parse::<f64>().ok().filter(|v| v.is_finite()).ok_or_else(|| format!("group {code} isn't a number")),
            None => default.ok_or_else(|| format!("group {code} is missing")),
        }
    }

    /// An integer group, or zero when it is missing or not an integer.
    fn integer(&self, code: i32) -> i64 {
        self.get(code).and_then(|value| value.parse().ok()).unwrap_or(0)
    }

    /// The entity's layer name; an absent or empty one means layer "0", as in DXF.
    fn layer(&self) -> &'a str {
        self.get(8).filter(|name| !name.is_empty()).unwrap_or("0")
    }

    fn location(&self) -> String {
        let handle = self.get(5).map(|handle| format!(", handle {handle}")).unwrap_or_default();
        format!("{} at line {}{handle}, layer \"{}\"", self.kind, self.line, self.layer())
    }

    /// Every value of a repeated real group, in order.
    fn reals(&self, code: i32) -> Result<Vec<f64>, String> {
        self.pairs
            .iter()
            .filter(|pair| pair.code == code)
            .map(|pair| pair.value.parse::<f64>().ok().filter(|v| v.is_finite()).ok_or_else(|| format!("group {code} isn't a number")))
            .collect()
    }

    /// Points from repeated x/y groups (`x_code`, `x_code + 10`), each started by its x. An x
    /// without its y, or a y without an x waiting for it, is an error.
    fn points(&self, x_code: i32) -> Result<Vec<P>, String> {
        let mut out: Vec<P> = Vec::new();
        let mut needs_y = false;
        let missing = || format!("group {} is missing", x_code + 10);
        for pair in self.pairs {
            let value = || pair.value.parse::<f64>().ok().filter(|v| v.is_finite()).ok_or_else(|| format!("group {} isn't a number", pair.code));
            if pair.code == x_code {
                if needs_y {
                    return Err(missing());
                }
                out.push([value()?, 0.]);
                needs_y = true;
            } else if pair.code == x_code + 10 {
                let Some(last) = out.last_mut().filter(|_| needs_y) else {
                    return Err(format!("group {} doesn't follow a group {x_code}", pair.code));
                };
                last[1] = value()?;
                needs_y = false;
            }
        }
        if needs_y { Err(missing()) } else { Ok(out) }
    }
}

/// Parse a DXF file's model-space entities into one even-odd shape in millimetres.
///
/// # Errors
/// Returns why the text isn't a readable ASCII DXF file, or that it needs more than
/// `options.max_points` points at the requested tolerance.
pub(super) fn read(text: &str, options: &ReadOptions<'_>) -> Result<Parsed, String> {
    if text.starts_with("AutoCAD Binary DXF") {
        return Err("binary DXF isn't supported; save the drawing as ASCII DXF".into());
    }
    let pairs = pairs(text)?;
    let mut parsed = Parsed { chain: true, ..Parsed::default() };
    let declared = pairs.windows(2).find(|w| w[0].code == 9 && w[0].value == "$INSUNITS" && w[1].code == 70).map(|w| w[1].value);
    let (mm, units, source) = match (options.units, declared.and_then(|value| value.parse::<i64>().ok())) {
        (Some(unit), _) => (unit.mm(), unit.key().to_owned(), "parameter".to_owned()),
        (None, Some(code)) if insunits(code).is_some() => {
            let (mm, name) = insunits(code).unwrap_or((1., "mm"));
            (mm, name.to_owned(), "the drawing's $INSUNITS".to_owned())
        }
        (None, Some(0) | None) => (1., "mm".to_owned(), "default millimetres, as the drawing declares no units".to_owned()),
        (None, Some(code)) => (1., "mm".to_owned(), format!("default millimetres, as $INSUNITS {code} isn't a length unit this import reads")),
    };
    parsed.mm_per_unit = mm;
    parsed.units = units;
    parsed.units_source = source;
    let start = pairs
        .windows(2)
        .position(|w| w[0].code == 0 && w[0].value == "SECTION" && w[1].code == 2 && w[1].value == "ENTITIES")
        .ok_or("it has no ENTITIES section")?
        + 2;
    let end = pairs[start..].iter().position(|pair| pair.code == 0 && pair.value == "ENDSEC").map_or(pairs.len(), |offset| start + offset);
    let mut entities = Vec::new();
    let mut index = start;
    while index < end {
        let head = pairs[index];
        let body_end = pairs[index + 1..end].iter().position(|pair| pair.code == 0).map_or(end, |offset| index + 1 + offset);
        if head.code == 0 {
            entities.push(Entity { kind: head.value, line: head.line, pairs: &pairs[index + 1..body_end] });
        }
        index = body_end;
    }
    if entities.len() > MAX_ENTITIES {
        return Err(format!("it has more than {MAX_ENTITIES} entities"));
    }
    let mut reader =
        Reader { options, detail: Detail::new(options.tolerance_mm / mm, options.max_points), mm, parsed, contours: Vec::new(), points: 0 };
    let mut index = 0;
    while index < entities.len() {
        let entity = &entities[index];
        index += 1;
        if entity.kind == "POLYLINE" {
            let vertices = entities[index..].iter().take_while(|vertex| vertex.kind == "VERTEX").count();
            let polyline = &entities[index..index + vertices];
            index += vertices;
            if entities.get(index).is_some_and(|next| next.kind == "SEQEND") {
                index += 1;
            }
            reader.entity(entity, polyline)?;
        } else {
            reader.entity(entity, &[])?;
        }
    }
    let Reader { mut parsed, contours, .. } = reader;
    if !contours.is_empty() {
        parsed.shapes.push(Shape { contours, fill_rule: FillRule::EvenOdd });
    }
    Ok(parsed)
}

/// Converts entities in drawing units (Y up) to contours in millimetres (Y down).
struct Reader<'a> {
    options: &'a ReadOptions<'a>,
    /// The chord tolerance in drawing units and the points the file's curves may still add.
    detail: Detail,
    mm: f64,
    parsed: Parsed,
    contours: Vec<Contour>,
    points: usize,
}

impl Reader<'_> {
    /// Read one entity; `vertices` are a POLYLINE's VERTEX entities.
    fn entity(&mut self, entity: &Entity<'_>, vertices: &[Entity<'_>]) -> Result<(), String> {
        if entity.get(67) == Some("1") {
            self.parsed.note("paper-space entities left out");
            return Ok(());
        }
        self.parsed.layers.insert(entity.layer().to_owned());
        if self.options.names_only {
            return Ok(());
        }
        if !self.options.layers.is_empty() && !self.options.layers.contains(entity.layer()) {
            self.parsed.note("entities outside the chosen source layers left out");
            return Ok(());
        }
        let traced = match self.trace(entity, vertices) {
            Ok(Some(traced)) => traced,
            Ok(None) => return Ok(()),
            Err(what) => {
                self.parsed.unsupported.push(Finding { what, location: entity.location() });
                return Ok(());
            }
        };
        if self.detail.spent() {
            return Err(format!("it needs more than {} points at this tolerance", self.options.max_points));
        }
        self.points += traced.iter().map(|(points, _)| points.len()).sum::<usize>();
        if self.points > self.options.max_points {
            return Err(format!("it needs more than {} points at this tolerance", self.options.max_points));
        }
        let source = entity.location();
        let mm = self.mm;
        for (points, closed) in traced {
            let points = points.into_iter().map(|[x, y]| [x * mm, -y * mm]).collect();
            self.contours.push(Contour { points, closed, source: source.clone() });
        }
        Ok(())
    }

    /// Trace one entity in drawing units, or say why it can't be imported. `None` draws nothing.
    fn trace(&mut self, entity: &Entity<'_>, vertices: &[Entity<'_>]) -> Result<Option<Traced>, String> {
        let malformed = |error: String| format!("malformed {} ({error})", entity.kind);
        // Object coordinate systems with a -Z extrusion mirror X; other planes aren't flat on the board.
        let (nx, ny, nz) = (
            entity.real(210, Some(0.)).map_err(malformed)?,
            entity.real(220, Some(0.)).map_err(malformed)?,
            entity.real(230, Some(1.)).map_err(malformed)?,
        );
        if nx.abs() > 1e-9 || ny.abs() > 1e-9 || nz.abs() < 1e-9 {
            return Err(format!("{} in a tilted drawing plane", entity.kind));
        }
        let mirror = nz < 0.;
        let ocs = |points: Vec<P>| if mirror { points.into_iter().map(|[x, y]| [-x, y]).collect() } else { points };
        let detail = &mut self.detail;
        let traced = match entity.kind {
            "LINE" => {
                let from = [entity.real(10, None).map_err(malformed)?, entity.real(20, None).map_err(malformed)?];
                let to = [entity.real(11, None).map_err(malformed)?, entity.real(21, None).map_err(malformed)?];
                vec![(vec![from, to], false)]
            }
            "CIRCLE" | "ARC" => {
                let center = [entity.real(10, None).map_err(malformed)?, entity.real(20, None).map_err(malformed)?];
                let radius = entity.real(40, None).map_err(malformed)?;
                if radius <= 0. {
                    return Ok(None);
                }
                let (start, sweep) = if entity.kind == "CIRCLE" {
                    (0., TAU)
                } else {
                    let (from, to) = (entity.real(50, Some(0.)).map_err(malformed)?, entity.real(51, Some(360.)).map_err(malformed)?);
                    let sweep = (to - from).rem_euclid(360.);
                    (from.to_radians(), if sweep == 0. { TAU } else { sweep.to_radians() })
                };
                let arc = Ellipse { center, rx: radius, ry: radius, phi: 0., start, sweep };
                let mut points = ocs(elliptical(arc, detail));
                let closed = sweep_closes(sweep);
                if closed {
                    points.pop();
                }
                vec![(points, closed)]
            }
            "ELLIPSE" => {
                let center = [entity.real(10, None).map_err(malformed)?, entity.real(20, None).map_err(malformed)?];
                let major = [entity.real(11, None).map_err(malformed)?, entity.real(21, None).map_err(malformed)?];
                let ratio = entity.real(40, None).map_err(malformed)?;
                let (from, to) = (entity.real(41, Some(0.)).map_err(malformed)?, entity.real(42, Some(TAU)).map_err(malformed)?);
                let length = major[0].hypot(major[1]);
                if length <= 0. || ratio <= 0. {
                    return Ok(None);
                }
                let sweep = (to - from).rem_euclid(TAU);
                let sweep = if sweep < 1e-12 { TAU } else { sweep };
                let ry = if mirror { -length * ratio } else { length * ratio };
                let arc = Ellipse { center, rx: length, ry, phi: major[1].atan2(major[0]), start: from, sweep };
                let mut points = elliptical(arc, detail);
                let closed = sweep_closes(sweep);
                if closed {
                    points.pop();
                }
                vec![(points, closed)]
            }
            "LWPOLYLINE" => {
                let vertices = entity.points(10).map_err(malformed)?;
                // Each bulge follows its vertex's coordinates.
                let mut bulges = vec![0.; vertices.len()];
                let mut vertex = None::<usize>;
                for pair in entity.pairs {
                    match pair.code {
                        10 => vertex = Some(vertex.map_or(0, |v| v + 1)),
                        42 => {
                            if let Some(slot) = vertex.and_then(|v| bulges.get_mut(v)) {
                                *slot = pair
                                    .value
                                    .parse::<f64>()
                                    .ok()
                                    .filter(|b| b.is_finite())
                                    .ok_or_else(|| malformed("group 42 isn't a number".into()))?;
                            }
                        }
                        40 | 41 | 43 if pair.value.parse::<f64>().is_ok_and(|width| width != 0.) => {
                            self.parsed.note("polyline widths ignored; centre lines imported");
                        }
                        _ => {}
                    }
                }
                bulged(&vertices, &bulges, entity.integer(70) & 1 == 1, detail).map(|traced| vec![(ocs(traced.0), traced.1)]).unwrap_or_default()
            }
            "POLYLINE" => {
                let flags = entity.integer(70);
                if flags & (16 | 64) != 0 {
                    return Err("polygon or polyface mesh".into());
                }
                if flags & 8 != 0 {
                    self.parsed.note("3D polylines flattened onto the drawing plane");
                }
                let mut points = Vec::new();
                let mut bulges = Vec::new();
                for vertex in vertices {
                    let vertex_flags = vertex.integer(70);
                    if vertex_flags & 128 != 0 {
                        return Err("polyface mesh".into());
                    }
                    if vertex_flags & 16 != 0 {
                        continue;
                    }
                    points.push([vertex.real(10, None).map_err(malformed)?, vertex.real(20, None).map_err(malformed)?]);
                    bulges.push(vertex.real(42, Some(0.)).map_err(malformed)?);
                }
                let traced = bulged(&points, &bulges, flags & 1 == 1, detail);
                match traced {
                    Some((points, closed)) if flags & 8 == 0 => vec![(ocs(points), closed)],
                    Some(traced) => vec![traced],
                    None => Vec::new(),
                }
            }
            "SPLINE" => {
                let control = entity.points(10).map_err(malformed)?;
                if control.is_empty() {
                    return Err(if entity.get(11).is_some() {
                        "SPLINE defined only by fit points".into()
                    } else {
                        malformed("no control points".into())
                    });
                }
                let degree = usize::try_from(entity.integer(71)).unwrap_or(0);
                let mut points = Vec::new();
                curves::nurbs(degree, &entity.reals(40).map_err(malformed)?, &control, &entity.reals(41).map_err(malformed)?, detail, &mut points)
                    .map_err(|error| format!("SPLINE that can't be evaluated: {error}"))?;
                // The ends meet when they coincide as joined pieces do, whatever the tolerance.
                let join = JOIN_MM / self.mm;
                let ends_meet = points.len() > 2 && points.first().zip(points.last()).is_some_and(|(a, b)| (a[0] - b[0]).hypot(a[1] - b[1]) <= join);
                let closed = entity.integer(70) & 1 == 1 || ends_meet;
                if ends_meet {
                    points.pop();
                }
                vec![(points, closed)]
            }
            "TEXT" | "MTEXT" | "ATTDEF" | "ATTRIB" => return Err("text (explode it to lines in your CAD program)".into()),
            "INSERT" => return Err("block reference (explode it in your CAD program)".into()),
            "HATCH" => return Err("hatch fill".into()),
            "DIMENSION" | "LEADER" | "MLEADER" | "TOLERANCE" => return Err("dimension or annotation".into()),
            "POINT" => return Err("point".into()),
            "SOLID" | "TRACE" | "3DFACE" => return Err("filled solid".into()),
            "IMAGE" | "WIPEOUT" => return Err("raster image".into()),
            other => return Err(format!("{other} entity")),
        };
        Ok(Some(traced.into_iter().filter(|(points, _)| points.len() > 1).collect()))
    }
}

/// Whether a sweep is a whole turn.
fn sweep_closes(sweep: f64) -> bool {
    (sweep.abs() - TAU).abs() < 1e-9
}

/// An elliptical arc's points including its start.
fn elliptical(arc: Ellipse, detail: &mut Detail) -> Vec<P> {
    let mut points = vec![arc.at(arc.start)];
    arc.flatten(1., detail, &|p| p, &mut points);
    points
}

/// A polyline's points with each bulge traced as an arc; a closed polyline's last bulge leads
/// back to its first vertex. `None` for fewer than two vertices.
fn bulged(vertices: &[P], bulges: &[f64], closed: bool, detail: &mut Detail) -> Option<(Vec<P>, bool)> {
    let (&first, rest) = vertices.split_first()?;
    if rest.is_empty() {
        return None;
    }
    let mut points = vec![first];
    for (index, &next) in rest.iter().enumerate() {
        curves::bulge(vertices[index], next, bulges.get(index).copied().unwrap_or(0.), detail, &mut points);
    }
    if closed {
        let last = vertices.len() - 1;
        curves::bulge(vertices[last], first, bulges.get(last).copied().unwrap_or(0.), detail, &mut points);
        points.pop();
    }
    Some((points, closed))
}
