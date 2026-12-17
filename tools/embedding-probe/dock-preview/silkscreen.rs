//! Resolve top silk through PCBcraft's own board projections for the local visual STEP.
use std::{
    error::Error,
    fs::OpenOptions,
    io::{BufWriter, Write},
    path::Path,
};

use pcbcraft_board_solid::board1_xy;
use pcbcraft_engine::{
    board::{
        arc::{Direction, geometry::ArcGeometry},
        definition::GraphicPurpose,
        drawing::Drawing,
        setup::{LayerPurpose, Side},
        view::BoardView,
    },
    schematic::Point,
};
use pcbcraft_geometry::{Body, planar::Regions};
use solidcore_record::{Plane, Region2};
use solidcore_step::write::product::{ExportBody, Header};

const DEFAULT_STROKE_NM: i64 = 120_000;
const SIMPLIFY_NM: f64 = 12_000.0;
const BASE_MM: f64 = 0.062;
const TOP_MM: f64 = 0.080;

/// The legacy package marks already have persistent names in the preview. Export the
/// remaining footprint artwork and resolved references, then the authored board silk.
pub(super) fn emit(board: BoardView<'_>, output: &Path) -> Result<(), Box<dyn Error>> {
    let mut out = BufWriter::new(OpenOptions::new().write(true).create_new(true).open(output)?);
    emit_paths(board, &mut out)?;
    out.flush()?;
    Ok(())
}

fn emit_paths(board: BoardView<'_>, out: &mut impl Write) -> Result<(), Box<dyn Error>> {
    let layers = board.layers();
    let front = |id| layers.iter().any(|layer| layer.id == id && layer.purpose == LayerPurpose::Silkscreen && layer.side == Some(Side::Front));
    if !layers.iter().any(|layer| front(layer.id)) {
        return Ok(());
    }
    for placement in board.footprints() {
        let legacy_count = board.footprint_definition(&placement.id).map_or(0, |definition| definition.silkscreen.len());
        let reference_count = placement.graphics.iter().filter(|graphic| graphic.reference).count();
        let reference_start = placement.graphics.len().saturating_sub(reference_count);
        let legacy_start = reference_start.saturating_sub(legacy_count);
        for (index, graphic) in placement.graphics.iter().enumerate() {
            if (legacy_start..reference_start).contains(&index) || graphic.purpose != GraphicPurpose::Silkscreen || graphic.side != Side::Front {
                continue;
            }
            let kind = if graphic.reference { "reference" } else { "mark" };
            stroke(out, &placement.id, kind, &graphic.points, graphic.closed, graphic.stroke_nm.unwrap_or(DEFAULT_STROKE_NM))?;
        }
    }
    for drawing in board.drawings().iter().filter(|drawing| front(drawing.layer)) {
        board_drawing(out, drawing)?;
    }
    Ok(())
}

/// Draw the same resolved ink as the STEP presentation in one replaceable OBJ.
pub(super) fn mesh(board: BoardView<'_>, output: &Path) -> Result<(), Box<dyn Error>> {
    let mut paths = Vec::new();
    emit_paths(board, &mut paths)?;
    let mut ink = Vec::new();
    for line in std::str::from_utf8(&paths)?.lines() {
        let row: Vec<_> = line.split('\t').collect();
        let points = coordinates(row[3])?;
        if row[2] == "fill" {
            ink.push(Regions::polygon(&points)?);
            continue;
        }
        let width = row[2].parse::<f64>()?;
        if width > 0.0 {
            for segment in points.windows(2).filter(|segment| segment[0] != segment[1]) {
                ink.push(Regions::rounded_core(segment, width / 2.0)?);
            }
        }
    }
    // Join the strokes before tessellation so each letter has a continuous face.
    let mesh = Regions::union_all(&ink)?.display_mesh(SIMPLIFY_NM as i64)?;
    if mesh.triangles.is_empty() {
        println!(r#"{{"vertices":0,"triangles":0}}"#);
        return Ok(());
    }
    let mut obj = super::create_obj(output, "Top silkscreen preview")?;
    let triangles = super::write_relief(&mut obj, &mesh.vertices_nm, &mesh.triangles, 0, BASE_MM, TOP_MM)?;
    obj.flush()?;
    let vertices = mesh.vertices_nm.len() * 2;
    println!(r#"{{"vertices":{vertices},"triangles":{triangles}}}"#);
    Ok(())
}

/// Emit native text paths, sampled drawing arcs, or the authored polygon and optional outline.
fn board_drawing(out: &mut impl Write, drawing: &Drawing) -> Result<(), Box<dyn Error>> {
    let owner = drawing.id.to_string();
    let width = drawing.stroke_nm.unwrap_or(DEFAULT_STROKE_NM);
    if drawing.text.is_some() {
        for path in drawing.text_paths() {
            stroke(out, &owner, "board", &path, false, width)?;
        }
        return Ok(());
    }
    if drawing.filled {
        row(out, &owner, "board", "fill", &drawing.points)?;
        if drawing.stroke_nm.is_none() {
            return Ok(());
        }
    }
    if drawing.arcs.is_empty() {
        stroke(out, &owner, "board", &drawing.points, drawing.closed, width)?;
    } else {
        let count = if drawing.closed { drawing.points.len() } else { drawing.points.len().saturating_sub(1) };
        for (edge, (&start, &end)) in drawing.points.iter().zip(drawing.points.iter().cycle().skip(1)).take(count).enumerate() {
            if let Some(arc) = drawing.arcs.iter().find(|arc| arc.edge == edge) {
                let geometry = ArcGeometry::from_stroke(arc.center, start, end, arc.direction, width)?;
                let direction = if arc.direction == Direction::Clockwise { 1.0 } else { -1.0 };
                let max_step = (1.0 - SIMPLIFY_NM / geometry.radius()).clamp(-1.0, 1.0).acos() * 2.0;
                let count = (geometry.sweep() / max_step).ceil().clamp(1.0, 1024.0) as usize;
                let mut points = vec![start];
                points.extend((1..count).map(|index| {
                    let radians = geometry.start_angle() + direction * geometry.sweep() * index as f64 / count as f64;
                    let (x, y) = geometry.point_at_angle(radians);
                    Point { x_nm: x.round() as i64, y_nm: y.round() as i64 }
                }));
                points.push(end);
                stroke(out, &owner, "board", &points, false, width)?;
            } else {
                stroke(out, &owner, "board", &[start, end], false, width)?;
            }
        }
    }
    Ok(())
}

/// Keep the resolved line positions while dropping sub-12 μm subdivisions of the font curves.
fn stroke(out: &mut impl Write, owner: &str, kind: &str, points: &[Point], closed: bool, width: i64) -> std::io::Result<()> {
    let mut points = points.to_vec();
    points.dedup();
    if closed && points.last() != points.first() {
        points.extend(points.first().copied());
    }
    if points.len() < 2 {
        return Ok(());
    }
    let mut simplified = vec![points[0]];
    simplify(&points, &mut simplified);
    row(out, owner, kind, &width.to_string(), &simplified)
}

fn simplify(points: &[Point], out: &mut Vec<Point>) {
    let Some((&a, rest)) = points.split_first() else {
        return;
    };
    let Some((&b, inner)) = rest.split_last() else {
        return;
    };
    let [dx, dy] = [(b.x_nm - a.x_nm) as f64, (b.y_nm - a.y_nm) as f64];
    let len2 = dx * dx + dy * dy;
    let deviation = |p: &Point| {
        let [x, y] = [(p.x_nm - a.x_nm) as f64, (p.y_nm - a.y_nm) as f64];
        let t = if len2 == 0.0 { 0.0 } else { ((x * dx + y * dy) / len2).clamp(0.0, 1.0) };
        (x - t * dx).hypot(y - t * dy)
    };
    if let Some((index, _)) = inner.iter().map(deviation).enumerate().max_by(|a, b| a.1.total_cmp(&b.1)).filter(|&(_, d)| d > SIMPLIFY_NM) {
        let split = index + 1;
        simplify(&points[..=split], out);
        simplify(&points[split..], out);
    } else {
        out.push(b);
    }
}

fn row(out: &mut impl Write, owner: &str, kind: &str, width: &str, points: &[Point]) -> std::io::Result<()> {
    write!(out, "{owner}\t{kind}\t{width}\t")?;
    for (i, &point) in points.iter().enumerate() {
        let [x, y] = board1_xy(point);
        if i > 0 {
            write!(out, " ")?;
        }
        write!(out, "{x} {y}")?;
    }
    writeln!(out)
}

/// Raise a validated authored filled drawing above the mask as one exact planar prism.
fn coordinates(input: &str) -> Result<Vec<[i64; 2]>, Box<dyn Error>> {
    let raw = input.split_whitespace().map(str::parse::<i64>).collect::<Result<Vec<_>, _>>()?;
    let (pairs, tail) = raw.as_chunks::<2>();
    if !tail.is_empty() {
        return Err("Filled silkscreen requires XY coordinate pairs".into());
    }
    Ok(pairs.to_vec())
}

pub(super) fn filled_body(name: &str, input: &str) -> Result<Body, Box<dyn Error>> {
    let region = Regions::polygon(&coordinates(input)?)?;
    let boundary = region.boundaries()?.pop().ok_or("Expected a filled silkscreen boundary")?;
    let profile = Region2 { outer: super::kernel_loop(&boundary.outer), holes: boundary.holes.iter().map(|hole| super::kernel_loop(hole)).collect() };
    let solid = solidcore_ops::prism::extrude_planar_regions(&Plane::XY, &[profile], BASE_MM, TOP_MM)?;
    let (record, _) = solid.to_record()?;
    let step = solidcore_step::write::product::bodies(
        vec![ExportBody { name: name.into(), record: &record, color: None, faces: Vec::new(), layer: String::new() }],
        &Header::default(),
    )
    .map_err(|error| format!("Export filled silkscreen: {error:?}"))?;
    let mut read = pcbcraft_geometry::read_step(step.as_bytes())?;
    if !read.refused.is_empty() || read.bodies.len() != 1 {
        return Err("Could not recover the filled silkscreen body".into());
    }
    read.bodies.pop().ok_or_else(|| "Missing filled silkscreen body".into())
}
