//! Qualify #263's coverage-query acceptance on the `bga-v1` workload: reference-copper
//! check latency against a retained fill, and cancellation through the bounded job.
//!
//! The board is the 32 x 32 ball grid array from the #240 harness, extended with only
//! ordinary shared commands: one internal-layer GND-style zone over an active ball net,
//! one straight top-layer track, and one saved reference profile. The zone is filled
//! once; every timed sample then captures a fresh reference-check job against the
//! retained fill, as the interactive editor does.
use pcbcraft_engine::{ADD_DRAWING, ADD_TRACKS, REFILL_ZONES, SET_BOARD_SETUP, Session, board::zones::ADD_ZONE, persistence::decode_packed};
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use std::time::Instant;

fn main() {
    let started = Instant::now();
    let artifact = pcbcraft_app::performance::generate("bga-v1", "263-coverage-qual").expect("generate bga-v1");
    let envelope: Value = serde_json::from_str(&artifact).expect("artifact envelope");
    let project: Vec<u8> = envelope["project"].as_array().expect("project bytes").iter().map(|b| b.as_u64().expect("byte") as u8).collect();
    let project = decode_packed(&project).expect("decode packed").project;
    println!("artifact: sha256={} generate_ms={}", envelope["project_sha256"].as_str().unwrap_or("?"), started.elapsed().as_millis());

    let mut session = Session::default();
    session.open_snapshot(project);
    let board = envelope["board"]["board"].as_str().expect("board uuid").to_owned();
    let inspection = session.inspect();
    let all_boards = inspection["project"]["boards"].as_array().expect("boards");
    let boards: Vec<Value> = all_boards.iter().filter(|b| b["id"] == board).cloned().collect();
    assert_eq!(boards.len(), 1, "the artifact addresses exactly one board");
    let boards = &boards;
    let layers: Vec<Value> = boards[0]["layers"].as_array().expect("layers").clone();
    let copper: Vec<&Value> = layers.iter().filter(|l| l["purpose"] == "copper").collect();
    let signal_layer =
        copper.iter().find(|l| l["side"] == "front").or_else(|| copper.first()).expect("signal layer")["id"].as_str().expect("id").to_owned();
    let plane_layer =
        copper.iter().find(|l| l["side"] == "back").or_else(|| copper.last()).expect("plane layer")["id"].as_str().expect("id").to_owned();
    let nets = session.project().expect("project").inspect_net_registry().expect("nets");
    let nets_debug = serde_json::to_string(&nets["nets"]).unwrap_or_default();
    println!("net_registry: {}", &nets_debug[..nets_debug.len().min(400)]);
    let net = nets["nets"]
        .as_array()
        .expect("net list")
        .iter()
        .find(|n| n["state"] == "active")
        .map(|n| n["id"].as_str().expect("net id").to_owned())
        .or_else(|| nets["nets"].as_array().unwrap().first().map(|n| n["id"].as_str().expect("net id").to_owned()))
        .expect("a net");
    // The harness places the 32 x 32 array (0.5 mm pitch, ~15.5 mm span) centered at
    // (40 mm, -40 mm) on the board; author the outline, zone and track around it.
    let (x0, x1, y0, y1) = (24_000_000_i64, 56_000_000, -56_000_000, -24_000_000);
    println!("extent=[{x0},{y0}..{x1},{y1}]");
    let ratsnest = boards[0].get("ratsnest").cloned().unwrap_or(json!([]));
    if let Some(lines) = ratsnest.as_array() {
        let ends: Vec<(i64, i64)> = lines
            .iter()
            .flat_map(|l| {
                let a = &l["from"];
                let b = &l["to"];
                [(a["x_nm"].as_i64(), a["y_nm"].as_i64()), (b["x_nm"].as_i64(), b["y_nm"].as_i64())]
            })
            .filter_map(|(x, y)| Some((x?, y?)))
            .collect();
        if !ends.is_empty() {
            println!(
                "ratsnest pads: n={} x=[{}..{}] y=[{}..{}]",
                ends.len(),
                ends.iter().map(|e| e.0).min().unwrap(),
                ends.iter().map(|e| e.0).max().unwrap(),
                ends.iter().map(|e| e.1).min().unwrap(),
                ends.iter().map(|e| e.1).max().unwrap()
            );
        }
    }
    println!("board: layers={} copper={} net={} zone=[{x0},{y0}..{x1},{y1}]", layers.len(), copper.len(), net);

    // The bga-v1 board ships without an outline; author one before any fill.
    let outline_layer = layers.iter().find(|l| l["purpose"] == "outline").expect("outline layer")["id"].as_str().expect("id").to_owned();
    let p = |x: i64, y: i64| json!({"x_nm": x, "y_nm": y});
    session
        .apply(
            ADD_DRAWING,
            &json!({"board":board,"layer":outline_layer,"closed":true,
                "points":[p(x0, y0), p(x1, y0), p(x1, y1), p(x0, y1)],
                "expected_revision":session.revision()}),
        )
        .expect("add outline");

    // One whole-layer zone on the other copper layer.
    let zone = json!({"board":board,"layer":plane_layer,"net":net,
        "points":[{"x_nm":x0,"y_nm":y0},{"x_nm":x1,"y_nm":y0},{"x_nm":x1,"y_nm":y1},{"x_nm":x0,"y_nm":y1}],
        "expected_revision":session.revision()});
    session.apply(ADD_ZONE, &zone).expect("add zone");

    // One straight top-layer track across the array.
    session
        .apply(
            ADD_TRACKS,
            &json!({"board":board,"layer":signal_layer,"width_nm":150_000,
                "points":[{"x_nm":x0 + 2_000_000,"y_nm":-40_000_000},{"x_nm":x1 - 2_000_000,"y_nm":-40_000_000}],
                "expected_revision":session.revision()}),
        )
        .expect("add track");
    let inspection = session.inspect();
    let all_tracks = inspection["project"]["boards"].as_array().expect("boards")[0]["tracks"].as_array().expect("tracks").clone();
    let track = all_tracks
        .iter()
        .find(|t| t["start"]["x_nm"] == json!(x0 + 2_000_000) && t["start"]["y_nm"] == json!(-40_000_000))
        .or_else(|| all_tracks.last())
        .expect("the authored track")["id"]
        .as_str()
        .expect("track id")
        .to_owned();

    // Save a reference profile naming the internal layer below the signal layer.
    let before = session.snapshot().expect("snapshot");
    let setup = json!(before.board_setup().expect("setup"));
    let profile = 0x263u128;
    session
        .apply(
            SET_BOARD_SETUP,
            &json!({"board":board,"setup":setup,
                "reference_intent":{"plane_defaults":[{"layer":plane_layer,"net":net}],
                    "profiles":[{"id":uuid(profile),"name":"Qualification return",
                        "signals":[{"signal_layer":signal_layer,"below":{"layer":plane_layer,"net":net}}]}]},
                "expected_revision":session.revision()}),
        )
        .expect("save profile");
    let revision = session.revision();

    // With every authoring edit done, retain the fill and then measure against it.
    let filled = Instant::now();
    let refill = session.apply(REFILL_ZONES, &json!({"board":board})).expect("refill");
    println!("fill_ms={}", filled.elapsed().as_millis());
    let status = serde_json::to_string_pretty(&refill).unwrap_or_default();
    println!("fill_status: {}", &status[..status.len().min(700)]);
    println!("prepared: track={} revision={}", track, revision);

    let fill = session.execute(pcbcraft_engine::board::fill::INSPECT_FILL, &json!({"board":board})).expect("inspect fill");
    let shown = serde_json::to_string_pretty(&fill).unwrap_or_default();
    println!("inspect_fill: {}", &shown[..shown.len().min(900)]);

    // Timed coverage queries: every sample captures a fresh job against the retained fill.
    let params = json!({"board":board,"track":track,"profile":uuid(profile),"expected_revision":revision});
    let mut first_ms = Vec::new();
    for _ in 0..12 {
        let started = Instant::now();
        let report = session.execute(pcbcraft_engine::board::reference_check::CHECK, &params).expect("check");
        let report = &report["result"].as_object().map(|_| &report["result"]).unwrap_or(&report);
        if first_ms.is_empty() {
            let shown = serde_json::to_string_pretty(report).unwrap_or_default();
            println!("first report: {}", &shown[..shown.len().min(2600)]);
        }
        first_ms.push(started.elapsed().as_secs_f64() * 1000.0);
    }
    println!("check_ms: {:?}", first_ms);

    // Cancellation: arm the flag between steps; the job must unwind without a report.
    let mut job = session.reference_check_job(&params).expect("job");
    assert!(job.step() || job.progress().total <= 1, "first step runs");
    job.cancellation().store(true, Ordering::Release);
    let started = Instant::now();
    while !job.step() {}
    let cancel_ms = started.elapsed().as_secs_f64() * 1000.0;
    assert!(job.take_report().is_none(), "canceled job publishes no report");
    assert_eq!(session.revision(), revision, "cancellation changed nothing");
    println!("cancel_ms={:.3} references={}", cancel_ms, job.progress().total);
    println!("done");
}

/// The deterministic profile id used by the qualification fixture.
fn uuid(id: u128) -> String {
    let bytes = id.to_be_bytes();
    let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &hex[0..8], &hex[8..12], &hex[12..16], &hex[16..20], &hex[20..32])
}
