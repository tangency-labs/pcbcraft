//! `--library FOLDER` through the built executable: a part whose 3D model only a library folder
//! holds is written by `export-step` and by headless `pcb.export_step` exactly as a session with
//! that library installed writes it, and is listed as missing without the flag.
#![allow(clippy::unwrap_used)]

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::Arc,
};

use pcbcraft_app::step_export::{self, Options};
use pcbcraft_engine::{
    INITIALIZE_BOARD_SETUP, PLACE_ASSIGNED_FOOTPRINT, SET_BOARD_SETUP, Session,
    board::{drawing::ADD_DRAWING, setup::LayerPurpose},
    library::{
        parts::{BOUND_PART_FORMAT, Reference},
        sources::part_digest,
    },
    part_instances::PLACE_PART,
};
use serde_json::{Value, json};

/// The part's model asset inside its library folder.
const ASSETS: &str = "models/assets";

fn repository(path: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..").join(path)
}

fn read_json(path: &Path) -> Value {
    serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap()
}

fn write_json(path: &Path, value: &Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, serde_json::to_vec_pretty(value).unwrap()).unwrap();
}

/// Write the native part example's resistor as a library folder of its own, bound to a model
/// record under that library's identity with its STEP file in `models/assets/`. The bundled
/// libraries supply models by library identity, so none of them can stand in for this one.
fn library(root: &Path) {
    let example = repository("examples/native-parts");
    for file in ["library.json", "symbols/resistor.json", "footprints/resistor-0603.json", "categories/resistor.json"] {
        write_json(&root.join(file), &read_json(&example.join(file)));
    }
    let mut part = read_json(&example.join("parts/resistor.json"));
    part["format"] = json!(BOUND_PART_FORMAT);
    part["packages"]["0603"]["model"] = json!({"kind": "library", "definition": {"library": "parts-demo", "id": "body", "revision": 1}});
    write_json(&root.join("parts/resistor.json"), &part);
    let models = repository("libraries/basic-components/models");
    let mut model = read_json(&models.join("chip-resistor-0603.json"));
    model["library"] = json!("parts-demo");
    model["id"] = json!("body");
    write_json(&root.join("models/body.json"), &model);
    let asset = format!("{}.step", model["geometry"]["sha256"].as_str().unwrap());
    fs::create_dir(root.join(ASSETS)).unwrap();
    fs::copy(models.join("assets").join(&asset), root.join(ASSETS).join(asset)).unwrap();
}

/// A folder holding `lib` (see [`library`]) and `board.pc`: a 20 mm by 10 mm board, 1.6 mm thick,
/// with that library's resistor as its only footprint.
struct Fixture {
    dir: tempfile::TempDir,
    reference: String,
    /// What a session with the library installed, such as the desktop's, exports.
    expected: Vec<u8>,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("lib");
        library(&folder);
        let mut session = Session::default();
        session.apply("project.new", &json!({"create_board": true})).unwrap();
        let source = pcbcraft_storage::library::load(&folder).unwrap();
        assert!(source.problems().is_empty(), "{:?}", source.problems());
        session.install_library_source("personal", Arc::new(source)).unwrap();
        let apply = |session: &mut Session, command: &str, mut params: Value| {
            params["expected_revision"] = json!(session.revision());
            session.apply(command, &params).unwrap();
        };
        apply(&mut session, INITIALIZE_BOARD_SETUP, json!({"copper_layers": 2}));
        let mut setup = session.inspect()["project"]["board"]["setup"].clone();
        setup["stackup"]["finished_thickness_nm"] = json!(1_600_000);
        apply(&mut session, SET_BOARD_SETUP, json!({"setup": setup}));
        let outline = {
            let project = session.project().unwrap();
            let board = project.board_view(project.board_target().unwrap()).unwrap();
            board.layers().iter().find(|layer| layer.purpose == LayerPurpose::Outline).unwrap().id
        };
        let points = [(0, 0), (20, 0), (20, 10), (0, 10)].map(|(x, y)| json!({"x_nm": x * 1_000_000, "y_nm": y * 1_000_000}));
        apply(&mut session, ADD_DRAWING, json!({"layer": outline, "points": points, "closed": true, "stroke_nm": 250_000}));
        let part = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
        let digest = part_digest(session.libraries().resolve_part(&part).unwrap());
        let params = json!({"library": part.library, "definition": part.id, "definition_revision": 1, "package": "0603",
            "definition_digest": digest, "x_nm": 0, "y_nm": 0, "connect_pins": false});
        apply(&mut session, PLACE_PART, params);
        let component = session.project().unwrap().components().next().unwrap().id();
        apply(&mut session, PLACE_ASSIGNED_FOOTPRINT, json!({"component": component, "x_nm": 5_000_000, "y_nm": 5_000_000}));

        apply(&mut session, "project.create_variant", json!({"variant": "11110000-0000-4000-8000-000000000001", "name": "Full"}));

        let project = session.project().unwrap();
        let board = project.board_view(project.board_target().unwrap()).unwrap();
        let reference = board.footprints().next().unwrap().reference.into_owned();
        let export = step_export::export(project, board, Some(&*session.model_catalog()), Options::default()).unwrap();
        assert_eq!((export.components.len(), export.unbound.len()), (1, 0));
        fs::write(dir.path().join("board.pc"), pcbcraft_engine::persistence::encode_packed(session.snapshot().unwrap()).unwrap()).unwrap();
        Self { dir, reference, expected: export.step }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    /// Run the executable in the fixture's folder with `input` on stdin.
    fn run(&self, args: &[&str], input: &str) -> Output {
        let mut child = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli"))
            .current_dir(self.dir.path())
            .env_remove(pcbcraft_mcp::TIMING_ENV)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        // A refused command exits without reading its input.
        let _ = child.stdin.take().unwrap().write_all(input.as_bytes());
        child.wait_with_output().unwrap()
    }

    /// Run one headless session started with `args` and return the JSON each command replies.
    fn mcp(&self, args: &[&str], commands: &[(&str, Value)]) -> Vec<Value> {
        let requests: String = commands
            .iter()
            .map(|(command, params)| {
                let arguments = json!({"command": command, "params": params});
                format!("{}\n", json!({"jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": {"name": "execute", "arguments": arguments}}))
            })
            .collect();
        let output = self.run(&[&["mcp"], args].concat(), &requests);
        assert!(output.status.success(), "{}", text(&output.stderr));
        let replies = text(&output.stdout).lines().map(|line| {
            let result = serde_json::from_str::<Value>(line).unwrap()["result"].clone();
            assert_ne!(result["isError"], true, "{result}");
            serde_json::from_str(result["content"][0]["text"].as_str().unwrap()).unwrap()
        });
        replies.collect()
    }
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

/// `export-step` writes the library's part with the flag, and lists it as before without it.
#[test]
fn export_step_reads_models_from_a_library_folder() {
    let fixture = Fixture::new();
    let output = fixture.run(&["export-step", "board.pc", "full.step", "--library", "lib"], "");
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(text(&output.stdout).contains("the board and 1 component(s)"), "{}", text(&output.stdout));
    assert!(!text(&output.stdout).contains("No 3D model"), "{}", text(&output.stdout));
    assert!(output.stderr.is_empty(), "{}", text(&output.stderr));
    assert!(fs::read(fixture.path("full.step")).unwrap() == fixture.expected, "the desktop session writes the same bytes");

    let output = fixture.run(&["export-step", "board.pc", "bundled.step"], "");
    assert!(output.status.success(), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(stdout.contains("the board and 0 component(s)"), "{stdout}");
    assert!(stdout.contains(&format!("No 3D model was written for {} (", fixture.reference)), "{stdout}");
}

/// A named assembly variant reads its fitted parts' models from the library folder too.
#[test]
fn a_variant_reads_models_from_a_library_folder() {
    let fixture = Fixture::new();
    let output = fixture.run(&["export-step", "board.pc", "variant.step", "--variant", "Full", "--library", "lib"], "");
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(text(&output.stdout).contains("the board and 1 component(s)"), "{}", text(&output.stdout));
    assert!(!text(&output.stdout).contains("No 3D model"), "{}", text(&output.stdout));
}

/// A headless session started with the flag lists the library and exports its model; one started
/// without it reports the part as unbound.
#[test]
fn headless_mcp_reads_models_from_a_library_folder() {
    let fixture = Fixture::new();
    let export = |name: &str| ("pcb.export_step", json!({"path": fs::canonicalize(fixture.dir.path()).unwrap().join(name)}));
    let replies = fixture.mcp(&["--library", "lib", "--project", "board.pc"], &[export("full.step"), ("library.list_sources", json!({}))]);
    assert_eq!(replies[0]["components"].as_array().unwrap().len(), 1, "{}", replies[0]);
    assert_eq!(replies[0]["unbound"], json!([]));
    assert!(fs::read(fixture.path("full.step")).unwrap() == fixture.expected, "the desktop session writes the same bytes");
    assert!(replies[1].to_string().contains("parts-demo"), "{}", replies[1]);

    let replies = fixture.mcp(&["--project", "board.pc"], &[export("bundled.step"), ("library.list_sources", json!({}))]);
    assert_eq!(replies[0]["components"], json!([]), "{}", replies[0]);
    assert_eq!(replies[0]["unbound"][0]["reference"], json!(fixture.reference), "{}", replies[0]);
    assert!(!replies[1].to_string().contains("parts-demo"), "{}", replies[1]);
}

/// A folder that is missing, is not a library, or changes a revision another library holds stops
/// both commands with the reason and the folder, and writes nothing.
#[test]
fn refused_library_folders_stop_the_command() {
    let fixture = Fixture::new();
    fs::create_dir(fixture.path("empty")).unwrap();
    library(&fixture.path("changed"));
    let model = fixture.path("changed/models/body.json");
    let mut record = read_json(&model);
    record["name"] = json!("Another body");
    write_json(&model, &record);

    for (folders, reason) in [
        (&["missing"][..], "could not load library missing: "),
        (&["empty"], "could not load library empty: This folder is not a PCBcraft library"),
        (&["lib", "changed"], "could not load library changed: models/body.json: conflicting Model parts-demo/body revision 1; use a new revision"),
    ] {
        let flags: Vec<_> = folders.iter().flat_map(|folder| ["--library", folder]).collect();
        for command in [&["export-step", "board.pc", "out.step"][..], &["mcp", "--project", "board.pc"]] {
            let output = fixture.run(&[command, &flags].concat(), "");
            assert_eq!(output.status.code(), Some(1), "{command:?} {folders:?}");
            assert!(text(&output.stderr).contains(reason), "{command:?}: {}", text(&output.stderr));
            assert!(output.stdout.is_empty(), "{command:?}: {}", text(&output.stdout));
        }
        assert!(!fixture.path("out.step").exists());
    }
}

/// An unreadable item file is a warning naming it; the rest of its library still loads. The
/// same library given twice is not a conflict.
#[test]
fn a_damaged_item_file_is_a_warning() {
    let fixture = Fixture::new();
    fs::write(fixture.path("lib/symbols/broken.json"), "{").unwrap();
    let output = fixture.run(&["export-step", "board.pc", "full.step", "--library", "lib", "--library", "lib"], "");
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(text(&output.stderr).contains("warning: library lib: symbols/broken.json: "), "{}", text(&output.stderr));
    assert!(fs::read(fixture.path("full.step")).unwrap() == fixture.expected);
}

/// A model file that no longer matches its record, or is gone, leaves its part out with the
/// reason; it is never written in place of the recorded model.
#[test]
fn a_changed_or_missing_model_file_leaves_its_part_unbound() {
    let fixture = Fixture::new();
    let asset = fs::read_dir(fixture.path("lib").join(ASSETS)).unwrap().next().unwrap().unwrap().path();
    let mut bytes = fs::read(&asset).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    fs::write(&asset, bytes).unwrap();
    let export = |name: &str, reason: &str| {
        let output = fixture.run(&["export-step", "board.pc", name, "--library", "lib"], "");
        assert!(output.status.success(), "{}", text(&output.stderr));
        let stdout = text(&output.stdout);
        assert!(stdout.contains("the board and 0 component(s)"), "{stdout}");
        assert!(stdout.contains(&format!("No 3D model was written for {} (", fixture.reference)), "{stdout}");
        assert!(stdout.contains(reason), "{stdout}");
    };
    export("changed.step", "Saved model geometry hash does not match the selected revision.");
    fs::remove_file(asset).unwrap();
    export("missing.step", "Saved model geometry is missing from the library.");
}
