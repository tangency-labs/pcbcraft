//! Phase breakdown of one successful, unobstructed `schematic.connect_pins` commit on a large
//! single sheet (#646). `generate` builds the workload through shared commands and the production
//! `.pc` encoder; `run` reports raw elapsed samples of the whole `Session::apply` and, when the
//! engine is built with `command-phase-timing`, of each nested engine phase. These are elapsed
//! synchronous service times, not isolated CPU, MCP transport, journal or presentation timing.
use pcbcraft_engine::{
    CONNECT_PINS, PLACE_SYMBOL, Project, Session, clipboard, persistence, phase_timing,
    schematic::{Point, Terminal},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    error::Error,
    fs::{File, OpenOptions},
    io::Write,
    path::Path,
    sync::Arc,
    time::Instant,
};

type Result<T> = std::result::Result<T, Box<dyn Error>>;

/// Calls before the recorded samples of the warm and after-edit conditions.
const WARMUP: usize = 8;
/// Horizontal distance between two chains of parts.
const COLUMN_PITCH_NM: i64 = 25_400_000;
/// Vertical distance between successive parts of a chain; their facing pins are 2.54 mm apart.
const ROW_PITCH_NM: i64 = 12_700_000;

/// A rectangular grid of vertical two-pin resistors: each column is one chain joined pin to pin,
/// and the top pins of column pairs (0, 1), (2, 3), ... are joined, so every net has two pins.
struct Recipe {
    name: &'static str,
    columns: i64,
    rows: i64,
}

/// `large-sheet-v1` approximates #646's sheet (4,032 symbols, 8,064 pins, 4,000 wires);
/// `smoke-v1` exercises the same steps quickly for correctness tests.
const RECIPES: [Recipe; 2] = [Recipe { name: "large-sheet-v1", columns: 64, rows: 63 }, Recipe { name: "smoke-v1", columns: 4, rows: 4 }];

/// Refuse replacement of an existing artifact or report. A failed write may leave a partial file.
fn write_new(path: &str, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)?;
    Ok(())
}

/// Sheet position of a grid cell, centered on the origin.
fn cell_position(recipe: &Recipe, column: i64, row: i64) -> (i64, i64) {
    ((column - recipe.columns / 2) * COLUMN_PITCH_NM, (row - recipe.rows / 2) * ROW_PITCH_NM)
}

/// The grid's column and row counts and each cell's two pins.
type Grid = (i64, i64, BTreeMap<(i64, i64), [Terminal; 2]>);

/// Index the sheet's symbols by (column, row), counted from the smallest x and y. Refuses anything
/// but a complete rectangular grid at the generator's pitch of parts with two vertically aligned pins.
fn grid(project: &Project) -> Result<Grid> {
    let symbols = project.symbols();
    let min_x = symbols.iter().map(|symbol| symbol.position.x_nm).min().ok_or("empty sheet")?;
    let min_y = symbols.iter().map(|symbol| symbol.position.y_nm).min().ok_or("empty sheet")?;
    let mut cells = BTreeMap::new();
    for symbol in symbols {
        let (dx, dy) = (symbol.position.x_nm - min_x, symbol.position.y_nm - min_y);
        let pins = symbol.pins();
        let terminals = symbol.terminals();
        if dx % COLUMN_PITCH_NM != 0 || dy % ROW_PITCH_NM != 0 || pins.len() != 2 || terminals.len() != 2 {
            return Err("symbol off the generator grid or without exactly two pins".into());
        }
        if pins.iter().any(|pin| pin.x_nm != symbol.position.x_nm) || pins[0].y_nm == pins[1].y_nm {
            return Err("parts must be vertical two-pin symbols".into());
        }
        // Upper (smaller y) terminal first.
        let ends = if pins[0].y_nm < pins[1].y_nm { [terminals[0], terminals[1]] } else { [terminals[1], terminals[0]] };
        if cells.insert((dx / COLUMN_PITCH_NM, dy / ROW_PITCH_NM), ends).is_some() {
            return Err("two symbols share a grid cell".into());
        }
    }
    let columns = cells.keys().map(|&(column, _)| column).max().map_or(0, |last| last + 1);
    let rows = cells.keys().map(|&(_, row)| row).max().map_or(0, |last| last + 1);
    if columns * rows != cells.len() as i64 {
        return Err("symbols do not fill a rectangular grid".into());
    }
    Ok((columns, rows, cells))
}

/// Apply one `schematic.connect_pins` from `from` to `to` at the current revision.
fn connect(session: &mut Session, [from, to]: [Terminal; 2]) -> Result<u64> {
    Ok(session.apply(CONNECT_PINS, &json!({"from":from.inspect(),"to":to.inspect(),"expected_revision":session.revision()}))?)
}

/// Look up a grid cell's [upper, lower] terminals.
fn cell(cells: &BTreeMap<(i64, i64), [Terminal; 2]>, column: i64, row: i64) -> Result<[Terminal; 2]> {
    cells.get(&(column, row)).copied().ok_or_else(|| "missing grid cell".into())
}

/// Build a recipe through shared commands: place and chain one column, copy it once, paste the
/// other columns, then join top pins in column pairs. Refuses an unknown recipe or existing output.
fn generate(name: &str, path: &str) -> Result<()> {
    let recipe = RECIPES.iter().find(|recipe| recipe.name == name).ok_or("recipe must be large-sheet-v1 or smoke-v1")?;
    if Path::new(path).exists() {
        return Err("artifact output already exists".into());
    }
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":"Wire commit workload"}))?;
    for row in 0..recipe.rows {
        let (x_nm, y_nm) = cell_position(recipe, 0, row);
        session
            .apply(PLACE_SYMBOL, &json!({"definition":"resistor","rotation":90,"x_nm":x_nm,"y_nm":y_nm,"expected_revision":session.revision()}))?;
    }
    let (_, _, cells) = grid(session.project().ok_or("missing project")?)?;
    for row in 0..recipe.rows - 1 {
        connect(&mut session, [cell(&cells, 0, row)?[1], cell(&cells, 0, row + 1)?[0]])?;
    }
    let project = session.snapshot().ok_or("missing project")?;
    let symbols: Vec<_> = project.symbols().iter().map(|symbol| symbol.id()).collect();
    let wires: Vec<_> = project.wires().iter().map(|wire| wire.id()).collect();
    let copied = session.execute(clipboard::COPY, &json!({"items":{"symbols":symbols,"wires":wires},"expected_revision":session.revision()}))?;
    let text = copied["clipboard"].as_str().ok_or("copy returned no clipboard text")?.to_owned();
    // Paste places the fragment's anchor (a column-0 symbol) at the given point: keep its row.
    let anchor_y = serde_json::from_str::<Value>(&text)?["anchor"]["y_nm"].as_i64().ok_or("clipboard without an anchor")?;
    for column in 1..recipe.columns {
        let (x_nm, _) = cell_position(recipe, column, 0);
        session.apply(clipboard::PASTE, &json!({"text":text,"x_nm":x_nm,"y_nm":anchor_y,"expected_revision":session.revision()}))?;
    }
    let (columns, rows, cells) = grid(session.project().ok_or("missing project")?)?;
    if (columns, rows) != (recipe.columns, recipe.rows) {
        return Err("pasted columns did not land on the grid".into());
    }
    for pair in 0..recipe.columns / 2 {
        connect(&mut session, [cell(&cells, 2 * pair, 0)?[0], cell(&cells, 2 * pair + 1, 0)?[0]])?;
    }
    let project = session.snapshot().ok_or("missing project")?;
    let expected_wires = recipe.columns * (recipe.rows - 1) + recipe.columns / 2;
    // Pasted wires keep explicit points even when straight, so judge the drawn path: every
    // point on one vertical or one horizontal line.
    let straight = |path: &[Point]| path.iter().all(|at| at.x_nm == path[0].x_nm) || path.iter().all(|at| at.y_nm == path[0].y_nm);
    let bent = project.wires().iter().filter(|wire| !straight(&project.wire_path(wire))).count();
    if project.wires().len() as i64 != expected_wires || bent > 0 {
        let found = project.wires().len();
        return Err(format!(
            "generated wires are not the expected straight pin-to-pin links: {found} wires (expected {expected_wires}), {bent} not straight"
        )
        .into());
    }
    write_new(path, &persistence::encode_packed(Arc::clone(&project))?)?;
    println!("{}: {} symbols, {} wires on one sheet -> {path}", recipe.name, project.symbols().len(), project.wires().len());
    Ok(())
}

/// Which connection the measured command makes.
#[derive(Clone, Copy)]
enum Case {
    /// Two bare bottom pins of neighbouring columns: a new two-pin net.
    NewNet,
    /// Two wired top pins of the bottom row in neighbouring columns: two nets merge.
    Merge,
}

impl Case {
    /// The case's key in the report.
    fn name(self) -> &'static str {
        match self {
            Self::NewNet => "new_net",
            Self::Merge => "merge",
        }
    }

    /// The pair of terminals joined in the bottom row of `column` and `column + 1`. Each pair
    /// lies on one horizontal line with no pin or wire between the columns, so the route is straight.
    fn pair(self, cells: &BTreeMap<(i64, i64), [Terminal; 2]>, rows: i64, column: i64) -> Result<[Terminal; 2]> {
        let end = match self {
            Self::NewNet => 1,
            Self::Merge => 0,
        };
        Ok([cell(cells, column, rows - 1)?[end], cell(cells, column + 1, rows - 1)?[end]])
    }

    /// Check on the source snapshot that the pair really is unconnected bare pins (new net) or
    /// two different wired nets (merge).
    fn check_source(self, project: &Project, pair: [Terminal; 2]) -> Result<()> {
        let connectivity = project.connectivity();
        let ok = match self {
            Self::NewNet => pair.iter().all(|&terminal| connectivity.net_for(terminal).is_none_or(|net| net.len() <= 1)),
            Self::Merge => {
                pair.iter().all(|&terminal| connectivity.net_for(terminal).is_some_and(|net| net.len() >= 2))
                    && connectivity.net_index_for(pair[0]) != connectivity.net_index_for(pair[1])
            }
        };
        if ok { Ok(()) } else { Err(format!("{} pair does not have the expected source connectivity", self.name()).into()) }
    }
}

/// The cache state of the snapshot the measured command starts from.
#[derive(Clone, Copy)]
enum Condition {
    /// Sheet connectivity and the project graph already built; the edit is undone after each sample.
    Warm,
    /// The snapshot published by an untimed similar commit in columns 2 and 3, as during wiring.
    AfterEdit,
    /// A freshly decoded project, as the first edit after opening the file.
    First,
}

impl Condition {
    /// The condition's key in the report.
    fn name(self) -> &'static str {
        match self {
            Self::Warm => "warm",
            Self::AfterEdit => "after_edit",
            Self::First => "first_edit",
        }
    }
}

/// One timed command: elapsed milliseconds and per-phase (summed milliseconds, calls).
struct Sample {
    total_ms: f64,
    phases: BTreeMap<String, (f64, usize)>,
}

/// Time one `connect_pins` through `Session::apply`, collecting the phases it recorded.
fn timed_connect(session: &mut Session, pair: [Terminal; 2]) -> Result<Sample> {
    let params = json!({"from":pair[0].inspect(),"to":pair[1].inspect(),"expected_revision":session.revision()});
    phase_timing::take();
    let start = Instant::now();
    session.apply(CONNECT_PINS, &params)?;
    let total_ms = start.elapsed().as_secs_f64() * 1_000.0;
    let (recorded, dropped) = phase_timing::take();
    if dropped > 0 {
        return Err("phase record exceeded its retention limit".into());
    }
    let mut phases = BTreeMap::<String, (f64, usize)>::new();
    for phase in recorded {
        let entry = phases.entry(phase.path).or_default();
        entry.0 += phase.elapsed.as_secs_f64() * 1_000.0;
        entry.1 += 1;
    }
    Ok(Sample { total_ms, phases })
}

/// Whether `current` saves the same documents as `source`, apart from the record of the highest
/// ID ever used, which Undo keeps so that IDs aren't reused.
fn same_content(source: &Arc<Project>, current: &Arc<Project>) -> Result<bool> {
    let documents = |project: &Arc<Project>| -> Result<_> {
        let mut documents = persistence::encode_documents(Arc::clone(project))?;
        let mut entry: Value = serde_json::from_slice(documents.get("project.json").ok_or("missing project.json")?)?;
        entry.as_object_mut().ok_or("project.json isn't an object")?.remove("numeric_id_high_water");
        documents.insert("project.json".into(), serde_json::to_vec(&entry)?);
        Ok(documents)
    };
    Ok(Arc::ptr_eq(source, current) || documents(source)? == documents(current)?)
}

/// Build the sheet connectivity and the project graph of the session's current snapshot. Undo
/// may publish a new snapshot, so the warm conditions do this before every sample.
fn warm(session: &Session) -> Result<Arc<Project>> {
    let project = session.snapshot().ok_or("missing project")?;
    project.borrowed_electrical_connectivity();
    project.connectivity();
    Ok(project)
}

/// Check the commit outside the timed boundary: a newer revision, exactly one more wire joining
/// `pair` without bends, and (when `deep`) one net holding both terminals. Then Undo must restore
/// the source's content.
fn check_and_undo(session: &mut Session, source: &Arc<Project>, revision: u64, pair: [Terminal; 2], deep: bool) -> Result<()> {
    let after = session.snapshot().ok_or("missing edited project")?;
    let newest = after.wires().iter().max_by_key(|wire| wire.ordinal()).ok_or("no wire")?;
    let mut joined = newest.terminals();
    joined.sort_unstable();
    let mut expected = pair.to_vec();
    expected.sort_unstable();
    if session.revision() <= revision || after.wires().len() != source.wires().len() + 1 || joined != expected || newest.bends().is_some() {
        return Err("commit did not add exactly one straight wire between the requested pins".into());
    }
    if deep {
        let connectivity = after.connectivity();
        if connectivity.net_index_for(pair[0]).is_none() || connectivity.net_index_for(pair[0]) != connectivity.net_index_for(pair[1]) {
            return Err("committed wire did not join its pins in one net".into());
        }
    }
    session.apply("edit.undo", &Value::Null)?;
    if !same_content(source, &session.snapshot().ok_or("missing restored project")?)? {
        return Err("Undo did not restore the source's content".into());
    }
    Ok(())
}

/// Collect `iterations` samples of one case and condition.
fn measure(bytes: &[u8], source: &Arc<Project>, case: Case, condition: Condition, iterations: usize) -> Result<Vec<Sample>> {
    let (_, rows, cells) = grid(source)?;
    let target = case.pair(&cells, rows, 0)?;
    let prior = case.pair(&cells, rows, 2)?;
    case.check_source(source, target)?;
    let mut samples = Vec::with_capacity(iterations);
    match condition {
        Condition::Warm | Condition::AfterEdit => {
            let mut session = Session::default();
            session.open_snapshot(Arc::clone(source));
            for index in 0..iterations + WARMUP {
                let base = warm(&session)?;
                let start = if matches!(condition, Condition::AfterEdit) {
                    let revision = session.revision();
                    connect(&mut session, prior)?;
                    let edited = session.snapshot().ok_or("missing edited project")?;
                    let newest = edited.wires().iter().max_by_key(|wire| wire.ordinal()).ok_or("no wire")?;
                    if session.revision() <= revision || edited.wires().len() != base.wires().len() + 1 || newest.bends().is_some() {
                        return Err("the prior commit did not add one straight wire".into());
                    }
                    edited
                } else {
                    Arc::clone(&base)
                };
                let revision = session.revision();
                let sample = timed_connect(&mut session, target)?;
                check_and_undo(&mut session, &start, revision, target, index == 0)?;
                if matches!(condition, Condition::AfterEdit) {
                    session.apply("edit.undo", &Value::Null)?;
                    if !same_content(&base, &session.snapshot().ok_or("missing restored project")?)? {
                        return Err("Undo did not restore the warm source's content".into());
                    }
                }
                if index >= WARMUP {
                    samples.push(sample);
                }
            }
        }
        Condition::First => {
            for index in 0..iterations {
                let mut session = Session::default();
                session.open_snapshot(persistence::decode_packed(bytes)?.project);
                let fresh = session.snapshot().ok_or("missing opened project")?;
                let revision = session.revision();
                let sample = timed_connect(&mut session, target)?;
                check_and_undo(&mut session, &fresh, revision, target, index == 0)?;
                samples.push(sample);
            }
        }
    }
    Ok(samples)
}

/// Raw samples with nearest-rank p50/p95/p99 and max, in milliseconds.
fn distribution(samples: &[f64]) -> Value {
    let mut ordered = samples.to_vec();
    ordered.sort_by(f64::total_cmp);
    let percentile = |percent: usize| ordered.get((ordered.len() * percent).div_ceil(100).saturating_sub(1)).copied();
    json!({"samples_ms":samples,"p50_ms":percentile(50),"p95_ms":percentile(95),"p99_ms":percentile(99),"max_ms":ordered.last()})
}

/// Per-sample inclusive milliseconds of every recorded path, plus `<parent>/~other`: the parent's
/// time not covered by its direct children, and the top-level `~other` outside every phase.
fn phase_series(samples: &[Sample]) -> BTreeMap<String, (Vec<f64>, usize)> {
    let paths: BTreeSet<&String> = samples.iter().flat_map(|sample| sample.phases.keys()).collect();
    let parents: BTreeSet<&str> = paths.iter().filter_map(|path| path.rsplit_once('/').map(|(parent, _)| parent)).collect();
    let mut series = BTreeMap::new();
    for path in &paths {
        let values = samples.iter().map(|sample| sample.phases.get(*path).map_or(0.0, |phase| phase.0)).collect();
        let calls = samples.iter().map(|sample| sample.phases.get(*path).map_or(0, |phase| phase.1)).max().unwrap_or(0);
        series.insert((*path).clone(), (values, calls));
    }
    let child_sum = |sample: &Sample, parent: Option<&str>| -> f64 {
        sample.phases.iter().filter(|(path, _)| path.rsplit_once('/').map(|(up, _)| up) == parent).map(|(_, phase)| phase.0).sum()
    };
    for parent in parents {
        let values = samples.iter().map(|sample| sample.phases.get(parent).map_or(0.0, |phase| phase.0) - child_sum(sample, Some(parent))).collect();
        series.insert(format!("{parent}/~other"), (values, 1));
    }
    series.insert("~other".into(), (samples.iter().map(|sample| sample.total_ms - child_sum(sample, None)).collect(), 1));
    series
}

/// Measure both cases under every condition and write the raw report; print a p50 summary.
fn run(path: &str, output: &str, iterations: usize) -> Result<()> {
    if !(1..=1_000).contains(&iterations) {
        return Err("iterations must be 1 through 1000".into());
    }
    if Path::new(output).exists() {
        return Err("report output already exists".into());
    }
    let bytes = persistence::read_bytes(File::open(path)?)?;
    let source = persistence::decode_packed(&bytes)?.project;
    if source.sheets().count() != 1 {
        return Err("use a single-sheet artifact generated by this example".into());
    }
    let (columns, rows, _) = grid(&source)?;
    if columns < 4 || rows < 2 {
        return Err("the grid needs at least four columns and two rows".into());
    }
    let pins: usize = source.symbols().iter().map(|symbol| symbol.terminals().len()).sum();
    let mut results = serde_json::Map::new();
    for case in [Case::NewNet, Case::Merge] {
        let mut conditions = serde_json::Map::new();
        for condition in [Condition::Warm, Condition::AfterEdit, Condition::First] {
            let samples = measure(&bytes, &source, case, condition, iterations)?;
            let totals: Vec<f64> = samples.iter().map(|sample| sample.total_ms).collect();
            let total = distribution(&totals);
            let total_p50 = total["p50_ms"].as_f64().unwrap_or(0.0);
            println!("\n{} / {}: total p50 {total_p50:.3} ms, p95 {:.3} ms", case.name(), condition.name(), total["p95_ms"].as_f64().unwrap_or(0.0));
            let mut phases = serde_json::Map::new();
            for (path, (values, calls)) in phase_series(&samples) {
                let mut entry = distribution(&values);
                let p50 = entry["p50_ms"].as_f64().unwrap_or(0.0);
                entry["max_calls_per_sample"] = json!(calls);
                if p50 >= 0.05 {
                    let share = if total_p50 > 0.0 { 100.0 * p50 / total_p50 } else { 0.0 };
                    println!("  {path:72} p50 {p50:9.3} ms {share:5.1}%  p95 {:9.3} ms  x{calls}", entry["p95_ms"].as_f64().unwrap_or(0.0));
                }
                phases.insert(path, entry);
            }
            conditions.insert(condition.name().into(), json!({"total":total,"phases":phases}));
        }
        results.insert(case.name().into(), Value::Object(conditions));
    }
    let report = json!({
        "schema":"pcbcraft-wire-commit-performance/1",
        "boundary":"elapsed synchronous Session::apply(schematic.connect_pins) service time; phases are nested inclusive engine timers",
        "phase_timing_enabled":phase_timing::ENABLED,
        "artifact_sha256":format!("{:x}",Sha256::digest(&bytes)),
        "sheet":{"columns":columns,"rows":rows,"symbols":source.symbols().len(),"pins":pins,"wires":source.wires().len()},
        "iterations":iterations,
        "warmup":{"warm":WARMUP,"after_edit":WARMUP,"first_edit":0},
        "cases":{"new_net":"bare bottom pins of the last row, columns 0 and 1: a new two-pin net",
            "merge":"wired top pins of the last row, columns 0 and 1: two two-pin nets merge"},
        "conditions":{"warm":"sheet connectivity and project graph built before timing; each sample is undone",
            "after_edit":"starts from the snapshot an untimed similar commit in columns 2 and 3 published",
            "first_edit":"freshly decoded project in a new session, as the first edit after opening"},
        "results":results,
        "live_mcp":"NOT MEASURED","rendering":"NOT MEASURED","edit_observer":"NOT MEASURED (no recovery journal attached)",
        "notes":"Each phase records one clock pair and a path string; ~other is parent time outside its direct children. Environment, compiler, profile and executable/revision hashes must accompany this raw report. No CI wall-clock threshold."
    });
    write_new(output, &serde_json::to_vec_pretty(&report)?)
}

/// Keep generation and measurement finite and refuse ambiguous arguments before touching outputs.
fn main() -> Result<()> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [action, recipe, path] if action == "generate" => generate(recipe, path),
        [action, artifact, iterations, output] if action == "run" && Path::new(artifact).is_file() => run(artifact, output, iterations.parse()?),
        _ => Err("usage: wire_commit_perf generate large-sheet-v1|smoke-v1 OUTPUT.pc | run ARTIFACT.pc ITERATIONS OUTPUT.json".into()),
    }
}

/// Generate the small recipe in `directory`, check that generation refuses to overwrite, and
/// return the one-iteration report.
#[cfg(test)]
fn smoke_report(directory: &Path) -> Result<Value> {
    let artifact = directory.join("smoke.pc");
    let report = directory.join("report.json");
    let artifact = artifact.to_str().ok_or("non-UTF-8 temporary path")?;
    generate("smoke-v1", artifact)?;
    if generate("smoke-v1", artifact).is_ok() {
        return Err("generation replaced an existing artifact".into());
    }
    run(artifact, report.to_str().ok_or("non-UTF-8 temporary path")?, 1)?;
    Ok(serde_json::from_slice(&std::fs::read(&report)?)?)
}

/// The small recipe generates, measures every case and condition with its correctness checks,
/// and reports phases exactly when the engine records them.
#[test]
fn smoke_recipe_generates_and_measures() -> Result<()> {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?.as_nanos();
    let directory = std::env::temp_dir().join(format!("wire-commit-perf-{}-{stamp}", std::process::id()));
    std::fs::create_dir(&directory)?;
    let outcome = smoke_report(&directory);
    std::fs::remove_dir_all(&directory)?;
    let report = outcome?;
    assert_eq!(report["sheet"], json!({"columns":4,"rows":4,"symbols":16,"pins":32,"wires":14}));
    for case in ["new_net", "merge"] {
        for condition in ["warm", "after_edit", "first_edit"] {
            let result = &report["results"][case][condition];
            assert_eq!(result["total"]["samples_ms"].as_array().map(Vec::len), Some(1), "{case}/{condition}");
            let phases = result["phases"].as_object().ok_or("missing phases")?;
            assert_eq!(phases.contains_key("command/transaction/route"), phase_timing::ENABLED, "{case}/{condition}");
            assert!(phases.contains_key("~other"), "{case}/{condition}");
        }
    }
    Ok(())
}
