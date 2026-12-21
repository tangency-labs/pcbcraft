//! Export the guest's board as a read-only STEP reference with optional presentation geometry.
use pcbcraft_engine::board::{
    arc::{Direction, geometry::ArcGeometry},
    setup::{LayerPurpose, Side},
    view::BoardView,
};
use pcbcraft_geometry::planar::{Edge, Regions};
use pcbcraft_geometry::{Body, Transform};
use solidcore_record::{Loop2, Plane, Region2, Seg2, Vec2};
use solidcore_step::write::product::{ExportBody, Header};
use std::{
    collections::BTreeSet,
    error::Error,
    fs::{File, OpenOptions},
    io::{self, BufRead, BufWriter, Write},
    path::{Path, PathBuf},
    time::Instant,
};

mod silkscreen;
mod stock_preview;

const NM_PER_MM: f64 = 1_000_000.0;
const COPPER_BASE_MM: f64 = 0.003;
const COPPER_TOP_MM: f64 = 0.021;
const COPPER_CHORD_NM: i64 = 2_000;
const STOCK_CHORD_NM: i64 = 2_000;

/// Emit stage timings when inspecting the presentation export locally.
fn log_timing(label: &str, start: Instant) {
    if std::env::var_os("PCBCRAFT_PROFILE_VISUAL").is_some() {
        eprintln!("{}: {:.3}s", label, start.elapsed().as_secs_f64());
    }
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut args = std::env::args_os().skip(1).map(PathBuf::from);
    let first = args.next().ok_or("Provide an archive or select --top-copper-mesh, --stock-mesh, --silkscreen, or --silkscreen-mesh")?;
    let copper_mesh = first.as_os_str() == "--top-copper-mesh";
    let stock_mesh = first.as_os_str() == "--stock-mesh";
    let silk = first.as_os_str() == "--silkscreen";
    let silk_mesh = first.as_os_str() == "--silkscreen-mesh";
    let input = if copper_mesh || stock_mesh || silk || silk_mesh { args.next().ok_or("Provide the project archive")? } else { first };
    let output = args.next().ok_or("Provide a new output file path")?;
    let project = pcbcraft_storage::preview(&input)?;
    let target = project.board_target().ok_or("The project needs one addressable board")?;
    let board = project.board_view(target).ok_or("The board could not be resolved")?;
    if copper_mesh {
        return write_top_copper_mesh(board, &output);
    }
    if stock_mesh {
        return write_stock_mesh(board, &output);
    }
    if silk {
        return silkscreen::emit(board, &output);
    }
    if silk_mesh {
        return silkscreen::mesh(board, &output);
    }
    let visual = args.next().is_some();
    // The immutable board supplies both the substrate and the copper. Each calculation
    // holds independent kernel bodies, so the presentation export can overlap them.
    let (reference, copper) = std::thread::scope(|scope| {
        let copper = visual.then(|| scope.spawn(move || top_copper(board).map_err(|error| error.to_string())));
        let start = Instant::now();
        let reference = pcbcraft_board_solid::BoardSolid::build(board);
        log_timing("board solid", start);
        let copper = match copper {
            Some(worker) => worker.join().map_err(|_| "The copper exporter stopped unexpectedly")??,
            None => Vec::new(),
        };
        Ok::<_, Box<dyn Error>>((reference?, copper))
    })?;
    println!("Reference bounds in nanometres: {:?}", reference.body.bounding_box()?);
    let mut bodies = vec![reference.body];
    if visual {
        for body in &copper {
            println!("Copper body: {}", body.name());
        }
        bodies.extend(copper);
        for line in io::stdin().lock().lines() {
            let line = line?;
            let (name, rest) = line.split_once('\t').ok_or("Expected a named overlay")?;
            if let Some(coordinates) = rest.strip_prefix("fill ") {
                bodies.push(silkscreen::filled_body(name, coordinates)?);
                continue;
            }
            let values = rest.split_whitespace().map(str::parse::<i64>).collect::<Result<Vec<_>, _>>()?;
            let [x, y, z, width, depth, height, millidegrees]: [i64; 7] = values.try_into().map_err(|_| "Expected seven overlay values")?;
            let (sin, cos) = ((millidegrees as f64 / 1000.0).to_radians()).sin_cos();
            let box_body = Body::cuboid(name, [-width / 2, -depth / 2, 0], [width, depth, height])?;
            let pose = Transform { axes: [[cos, sin, 0.0], [-sin, cos, 0.0], [0.0, 0.0, 1.0]], translation_nm: [x, y, z] };
            bodies.push(box_body.transformed(&pose)?);
        }
    }
    let start = Instant::now();
    let step = pcbcraft_geometry::write_step("Sensor node PCB reference", &bodies)?;
    log_timing("presentation STEP", start);
    OpenOptions::new().write(true).create_new(true).open(output)?.write_all(&step)?;
    Ok(())
}

/// Fuse overlapping routed strokes in their authored widths and the shared board/1 frame.
fn top_copper_profile(board: BoardView<'_>) -> Result<Regions, Box<dyn Error>> {
    let layers = board.layers();
    let top = layers.iter().find(|layer| layer.purpose == LayerPurpose::Copper && layer.side == Some(Side::Front));
    let Some(top) = top else {
        return Ok(Regions::default());
    };
    let start = Instant::now();
    let mut strokes = Vec::new();
    for track in board.tracks().iter().filter(|track| track.layer == top.id) {
        let start = [track.start.x_nm, -track.start.y_nm];
        let end = [track.end.x_nm, -track.end.y_nm];
        strokes.push(Regions::rounded_core(&[start, end], track.width_nm as f64 / 2.0)?);
    }
    for track in board.arc_tracks().iter().filter(|track| track.layer == top.id) {
        let geometry = ArcGeometry::from_track(track).map_err(|detail| format!("Resolve copper arc {}: {detail}", track.id))?;
        let sweep = match geometry.direction() {
            Direction::Clockwise => -geometry.sweep(),
            Direction::Counterclockwise => geometry.sweep(),
        };
        strokes.push(Regions::circular_stroke(
            [track.center.x_nm, -track.center.y_nm],
            geometry.radius(),
            -geometry.start_angle(),
            sweep,
            track.width_nm as f64 / 2.0,
        )?);
    }
    let joined = Regions::union_all(&strokes)?;
    log_timing("joined copper outlines", start);
    Ok(joined)
}

/// Raise a separate analytic prism for each copper island for the full CraftX exchange.
fn top_copper(board: BoardView<'_>) -> Result<Vec<Body>, Box<dyn Error>> {
    let joined = top_copper_profile(board)?;
    if joined.is_empty() {
        return Ok(Vec::new());
    }

    // Round-trip only the copper records through the existing neutral STEP boundary. The
    // source substrate, overlays and package bodies continue through the same PCBcraft writer.
    let start = Instant::now();
    let mut records = Vec::new();
    for (index, boundary) in joined.boundaries()?.into_iter().enumerate() {
        let profile = Region2 { outer: kernel_loop(&boundary.outer), holes: boundary.holes.iter().map(|hole| kernel_loop(hole)).collect() };
        let body = solidcore_ops::prism::extrude_planar_regions(&Plane::XY, &[profile], COPPER_BASE_MM, COPPER_TOP_MM)?;
        let (record, _) = body.to_record()?;
        records.push((format!("Top copper {:03}", index + 1), record));
    }
    log_timing("copper island solids", start);
    let start = Instant::now();
    let items = records
        .iter()
        .map(|(name, record)| ExportBody { name: name.clone(), record, color: None, faces: Vec::new(), layer: String::new() })
        .collect();
    let step = solidcore_step::write::product::bodies(items, &Header::default()).map_err(|error| format!("Export copper: {error:?}"))?;
    let read = pcbcraft_geometry::read_step(step.as_bytes())?;
    log_timing("copper STEP readback", start);
    if !read.refused.is_empty() || read.bodies.len() != records.len() {
        return Err("Could not recover every copper island from STEP".into());
    }
    Ok(read.bodies)
}

/// Tessellate only the joined copper and write an indexed display mesh. Boundary edges get
/// walls and the bottom mirrors the cap so the thin relief draws correctly while orbiting.
fn write_top_copper_mesh(board: BoardView<'_>, output: &Path) -> Result<(), Box<dyn Error>> {
    let start = Instant::now();
    let mesh = top_copper_profile(board)?.display_mesh(COPPER_CHORD_NM)?;
    if mesh.triangles.is_empty() {
        println!(r#"{{"vertices":0,"triangles":0}}"#);
        return Ok(());
    }
    let mut obj = create_obj(output, "Top copper preview")?;
    let triangles = write_relief(&mut obj, &mesh.vertices_nm, &mesh.triangles, 0, COPPER_BASE_MM, COPPER_TOP_MM)?;
    obj.flush()?;
    log_timing("top copper OBJ", start);
    println!(r#"{{"vertices":{},"triangles":{triangles}}}"#, mesh.vertices_nm.len() * 2);
    Ok(())
}

fn write_relief(obj: &mut impl Write, vertices: &[[f64; 2]], triangles: &[[u32; 3]], offset: usize, base: f64, top: f64) -> std::io::Result<usize> {
    let n = vertices.len();
    for z in [top, base] {
        for [x, y] in vertices {
            writeln!(obj, "v {:.9} {:.9} {z}", x / NM_PER_MM, y / NM_PER_MM)?;
        }
    }
    let mut boundary = BTreeSet::new();
    for triangle in triangles {
        let [a, b, c] = triangle.map(|index| index as usize + offset + 1);
        for (from, to) in [(a, b), (b, c), (c, a)] {
            if !boundary.remove(&(to, from)) {
                boundary.insert((from, to));
            }
        }
        writeln!(obj, "f {a} {b} {c}")?;
        writeln!(obj, "f {} {} {}", a + n, c + n, b + n)?;
    }
    for &(a, b) in &boundary {
        writeln!(obj, "f {b} {a} {}", a + n)?;
        writeln!(obj, "f {b} {} {}", a + n, b + n)?;
    }
    Ok((triangles.len() + boundary.len()) * 2)
}

/// Export the board's shared display mesh, including closed cutouts and through drills.
/// The exact substrate package and all native PCB project data remain independent.
fn write_stock_mesh(board: BoardView<'_>, output: &Path) -> Result<(), Box<dyn Error>> {
    let start = Instant::now();
    let (mesh, thickness) = stock_preview::mesh(board, STOCK_CHORD_NM)?;
    let mut obj = create_obj(output, "Board substrate preview")?;
    for point in &mesh.positions_nm {
        let [x, y, z] = point.map(|nm| nm as f64 / NM_PER_MM);
        writeln!(obj, "v {x:.9} {y:.9} {z:.9}")?;
    }
    for face in &mesh.triangles {
        let [a, b, c] = face.map(|index| index as usize + 1);
        writeln!(obj, "f {a} {b} {c}")?;
    }
    obj.flush()?;
    log_timing("stock OBJ", start);
    println!(
        r#"{{"vertices":{},"triangles":{},"thickness_mm":{},"nominal_thickness":{}}}"#,
        mesh.positions_nm.len(),
        mesh.triangles.len(),
        thickness.nm() as f64 / NM_PER_MM,
        thickness == pcbcraft_board_solid::Thickness::NominalFallback,
    );
    Ok(())
}

/// Start a fresh indexed OBJ output with the body name SolidCraft should retain.
fn create_obj(output: &Path, object_name: &str) -> io::Result<BufWriter<File>> {
    let file = OpenOptions::new().write(true).create_new(true).open(output)?;
    let mut obj = BufWriter::new(file);
    writeln!(obj, "o {object_name}")?;
    Ok(obj)
}

/// Convert the ordered nanometre boundary to a kernel loop without substituting chords.
fn kernel_loop(edges: &[Edge]) -> Loop2 {
    let point = |coordinates: [f64; 2]| Vec2::new(coordinates[0] / NM_PER_MM, coordinates[1] / NM_PER_MM);
    let start = |edge: &Edge| match edge {
        Edge::Line { start_nm } | Edge::Arc { start_nm, .. } => point(*start_nm),
    };
    let segs = edges
        .iter()
        .zip(edges.iter().cycle().skip(1))
        .map(|(edge, next)| match edge {
            Edge::Line { .. } => Seg2::Line { a: start(edge), b: start(next) },
            Edge::Arc { start_nm, center_nm, radius_nm, sweep_rad } => {
                let offset = point(*start_nm) - point(*center_nm);
                Seg2::Arc { center: point(*center_nm), radius: radius_nm / NM_PER_MM, start: offset.y.atan2(offset.x), sweep: *sweep_rad }
            }
        })
        .collect();
    Loop2 { segs }
}
