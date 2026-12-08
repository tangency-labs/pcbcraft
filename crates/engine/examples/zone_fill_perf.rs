//! Bounded fill-only diagnostic using a saved native archive, separate from editor timing.
use pcbcraft_engine::{
    Session,
    board::fill::ProblemKind,
    persistence::{decode_packed, encode_documents},
};
use serde_json::json;
use std::{fs, time::Instant};

/// Time capture, calculation and first/repeat connectivity reads without changing saved intent.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args = std::env::args().collect::<Vec<_>>();
    let path = args.get(1).ok_or("usage: zone_fill_perf ARCHIVE REPORT")?;
    let output = args.get(2).ok_or("missing report path")?;
    let worker = match args.get(3).map(String::as_str) {
        None => false,
        Some("worker") => true,
        _ => return Err("expected worker or no third argument".into()),
    };
    let bytes = fs::read(path)?;
    let mut session = Session::default();
    session.open_snapshot(decode_packed(&bytes)?.project);
    // Optional larger-board fill: pour the net of the named copper object (for example
    // `footprint-138:4`) over the outline bounds on every copper layer, through the shared
    // command, before timing. Unset, the fixture's zones are used as saved.
    if let Some(object) = std::env::var_os("ZONE_ADD_PLANES") {
        let object = object.to_str().ok_or("ZONE_ADD_PLANES is not text")?.to_owned();
        let target = session.project().and_then(|p| p.board_target()).ok_or("missing board")?;
        let view = session.project().and_then(|p| p.board_view(target)).ok_or("missing view")?;
        let (min, max) = view.outline_bounds().ok_or("missing outline")?;
        let layers: Vec<_> =
            view.layers().into_iter().filter(|l| l.purpose == pcbcraft_engine::board::setup::LayerPurpose::Copper).map(|l| l.id).collect();
        let points = [[min.x_nm, min.y_nm], [max.x_nm, min.y_nm], [max.x_nm, max.y_nm], [min.x_nm, max.y_nm]];
        let points: Vec<_> = points.iter().map(|[x, y]| json!({"x_nm":x,"y_nm":y})).collect();
        for layer in layers {
            let view = session.project().and_then(|p| p.board_view(target)).ok_or("missing view")?;
            let net = view.net_class_target_for_copper(&object)?.ok_or("the object has no net")?;
            let params = json!({"layer":layer,"target":net,"points":points,"expected_revision":session.revision()});
            session.apply(pcbcraft_engine::board::zones::ADD_ZONE, &params)?;
        }
    }
    // Optional measurement of the zone minimum width: set it on every zone through the shared
    // command before timing. Unset, the fixture's zones keep their saved options.
    if let Some(width) = std::env::var_os("ZONE_MIN_WIDTH_NM") {
        let width: i64 = width.to_str().ok_or("ZONE_MIN_WIDTH_NM is not text")?.parse()?;
        let target = session.project().and_then(|p| p.board_target()).ok_or("missing board")?;
        let zones = session.project().and_then(|p| p.board_view(target)).ok_or("missing view")?.zones().to_vec();
        for zone in zones {
            let options = pcbcraft_engine::board::zones::Options { min_width_nm: width, ..zone.options };
            let params = json!({"zone":zone.id,"options":options,"expected_revision":session.revision()});
            session.apply(pcbcraft_engine::board::zones::SET_ZONE, &params)?;
        }
    }
    let native = encode_documents(session.snapshot().ok_or("missing project")?)?;
    let revision = session.revision();
    let target = session.project().and_then(|p| p.board_target()).ok_or("missing board")?;
    let mut samples = Vec::new();
    for _ in 0..if worker { 1 } else { 3 } {
        let start = Instant::now();
        let mut job = session.prepare_zone_fill(target, true)?;
        let capture_ms = start.elapsed().as_secs_f64() * 1e3;
        let start = Instant::now();
        let (fill, transport) = if worker {
            let input = job.worker_request()?;
            let response = pcbcraft_engine::board::fill::worker::execute(&input);
            let fill = job.accept_worker_response(&response)?.ok_or("canceled")?;
            (fill, Some(json!({"request_bytes":input.len(),"response_bytes":response.len()})))
        } else {
            job.step(1);
            (job.take_result()?.ok_or("canceled")?, None)
        };
        let compute_ms = start.elapsed().as_secs_f64() * 1e3;
        let view = session.project().and_then(|p| p.board_view(target)).ok_or("missing view")?;
        let start = Instant::now();
        let lines = view.ratsnest()?.lines.len();
        let first_ratsnest_ms = start.elapsed().as_secs_f64() * 1e3;
        let start = Instant::now();
        assert_eq!(view.ratsnest()?.lines.len(), lines);
        let repeat_ratsnest_ms = start.elapsed().as_secs_f64() * 1e3;
        // A pad with too few thermal spokes is a design finding, not a failed fill.
        let failures = fill.problems.iter().filter(|p| !matches!(p.kind, ProblemKind::ThermalSpokes)).collect::<Vec<_>>();
        assert!(failures.is_empty(), "{failures:?}");
        samples.push(json!({"transport":transport,"contacts":fill.zones.iter().flat_map(|z|&z.islands).map(|i|i.contacts.len()).sum::<usize>(),"capture_ms":capture_ms,"compute_ms":compute_ms,"first_ratsnest_ms":first_ratsnest_ms,"repeat_ratsnest_ms":repeat_ratsnest_ms,"zones":fill.zones.len(),"islands":fill.zones.iter().map(|z|z.islands.len()).sum::<usize>(),"triangles":fill.zones.iter().flat_map(|z|&z.islands).map(|i|i.mesh.triangles.len()).sum::<usize>(),"airwires":lines}));
    }
    assert_eq!(session.revision(), revision);
    assert_eq!(encode_documents(session.snapshot().ok_or("missing project")?)?, native);
    let view = session.project().and_then(|p| p.board_view(target)).ok_or("missing view")?;
    let start = Instant::now();
    let drc = view.check_design(view.effective_rules().values);
    let drc_ms = start.elapsed().as_secs_f64() * 1e3;
    // Optional: time one fabrication export of the filled board, which trims zones that set a
    // minimum width. A refusal is recorded as text rather than failing the run.
    let export = if std::env::var_os("ZONE_EXPORT").is_some() {
        let start = Instant::now();
        let result = view.fabrication();
        let export_ms = start.elapsed().as_secs_f64() * 1e3;
        Some(match result {
            Ok(fabrication) => json!({"export_ms":export_ms,"files":fabrication.files.len(),"trimmed_islands":fabrication.trimmed_islands.len()}),
            Err(refusal) => json!({"export_ms":export_ms,"refused":refusal}),
        })
    } else {
        None
    };
    let report = json!({"debug_assertions":cfg!(debug_assertions),"fixture":path,"samples":samples,
        "footprints":view.footprints().count(),"pads":view.footprints().map(|f|f.pads.len()).sum::<usize>(),
        "tracks":view.tracks().len(),"vias":view.vias().len(),"drc_ms":drc_ms,"drc_counts":drc.counts,"export":export,
        "unchanged_native_and_revision":true});
    fs::write(output, serde_json::to_vec_pretty(&report)?)?;
    println!("{report}");
    Ok(())
}
