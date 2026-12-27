//! `pcbcraft-cli export-step` through the built executable: the assembly of a bundled example
//! board, identical reruns, left-out do-not-populate parts, and the refusals, with the project
//! file left as it was.
#![allow(clippy::unwrap_used)]

use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

use pcbcraft_engine::{INITIALIZE_BOARD_SETUP, SET_BOARD_SETUP, SET_SYMBOL_FIELDS, Session};
use serde_json::json;

/// The bundled dual-LED example with a declared finished thickness, open in a session.
fn example() -> Session {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/dual-led.pc");
    let mut session = Session::default();
    session.open_snapshot(pcbcraft_storage::preview(&path).unwrap());
    let mut setup = session.inspect()["project"]["board"]["setup"].clone();
    setup["stackup"]["finished_thickness_nm"] = json!(1_600_000);
    session.apply(SET_BOARD_SETUP, &json!({"setup": setup, "expected_revision": session.revision()})).unwrap();
    session
}

/// Write the session's project as a package `name` in `dir`.
fn save(session: &Session, dir: &Path, name: &str) -> Vec<u8> {
    let bytes = pcbcraft_engine::persistence::encode_packed(session.snapshot().unwrap()).unwrap();
    fs::write(dir.join(name), &bytes).unwrap();
    bytes
}

fn run(dir: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).current_dir(dir).args(args).output().unwrap()
}

fn text(bytes: &[u8]) -> &str {
    std::str::from_utf8(bytes).unwrap()
}

/// The occurrence names in a written assembly, in file order.
fn occurrences(path: &Path) -> Vec<String> {
    let step = fs::read_to_string(path).unwrap();
    step.match_indices("NEXT_ASSEMBLY_USAGE_OCCURRENCE('")
        .map(|(at, prefix)| {
            let rest = &step[at + prefix.len()..];
            rest[..rest.find('\'').unwrap()].to_owned()
        })
        .collect()
}

/// Resolve nameless directory inputs without changing where relative outputs are written.
#[test]
fn split_project_from_current_or_parent_directory() {
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("source");
    let docs = pcbcraft_engine::persistence::encode_documents(example().snapshot().unwrap()).unwrap();
    pcbcraft_storage::save(&project, None, &docs, &mut |_| Ok(())).unwrap();
    let child = project.join("child");
    fs::create_dir(&child).unwrap();
    for (cwd, input, output) in [(&project, ".", "../a.step"), (&child, "..", "../../b.step")] {
        let result = run(cwd, &["export-step", input, output]);
        assert!(result.status.success(), "{}", text(&result.stderr));
        assert_eq!(occurrences(&cwd.join(output)).len(), 15);
    }
}

/// The example exports as the board and its 14 parts named by reference; a rerun writes the
/// same bytes; an existing output is refused and kept; the project file is never changed.
#[test]
fn example_board_exports_as_one_assembly() {
    let dir = tempfile::tempdir().unwrap();
    let session = example();
    let saved = save(&session, dir.path(), "board.pc");
    let project = session.project().unwrap();
    let board = project.board_view(project.board_target().unwrap()).unwrap();
    let mut expected = vec!["board".to_owned()];
    expected.extend(board.footprints().map(|footprint| footprint.reference.into_owned()));
    assert_eq!(expected.len(), 15);

    let output = run(dir.path(), &["export-step", "board.pc", "board.step"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    assert!(text(&output.stdout).contains("the board and 14 component(s)"), "{}", text(&output.stdout));
    assert!(!text(&output.stdout).contains("No 3D model"), "{}", text(&output.stdout));
    assert_eq!(occurrences(&dir.path().join("board.step")), expected);

    let again = run(dir.path(), &["export-step", "board.pc", "again.step"]);
    assert!(again.status.success(), "{}", text(&again.stderr));
    let first = fs::read(dir.path().join("board.step")).unwrap();
    assert_eq!(fs::read(dir.path().join("again.step")).unwrap(), first, "a rerun writes the same bytes");

    let taken = run(dir.path(), &["export-step", "board.pc", "board.step", "--copper"]);
    assert_eq!(taken.status.code(), Some(1));
    assert!(text(&taken.stderr).contains("already exists"), "{}", text(&taken.stderr));
    assert_eq!(fs::read(dir.path().join("board.step")).unwrap(), first);

    let copper = run(dir.path(), &["export-step", "board.pc", "copper.step", "--no-components", "--copper"]);
    assert!(copper.status.success(), "{}", text(&copper.stderr));
    assert!(text(&copper.stdout).contains("the board and 0 component(s)"));
    assert!(text(&copper.stdout).contains("Copper layers: "), "{}", text(&copper.stdout));
    assert_eq!(occurrences(&dir.path().join("copper.step")).len(), 3);
    assert_eq!(fs::read(dir.path().join("board.pc")).unwrap(), saved);
}

/// `--exclude-dnp` leaves a do-not-populate part out and names it; without the flag it stays.
#[test]
fn exclude_dnp_leaves_the_part_out() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = example();
    let (reference, params) = {
        let project = session.project().unwrap();
        let board = project.board_view(project.board_target().unwrap()).unwrap();
        let footprint = board.footprints().next().unwrap();
        let part = project.components().find(|part| part.id() == footprint.component).unwrap();
        let symbol = project.symbols().iter().find(|symbol| symbol.component_id() == footprint.component).unwrap().id();
        let mut metadata = part.metadata.clone();
        metadata.attributes.do_not_populate = true;
        let params = json!({"symbol": symbol, "reference": part.reference(), "value": part.value(), "metadata": metadata});
        (footprint.reference.into_owned(), params)
    };
    let mut params = params;
    params["expected_revision"] = json!(session.revision());
    session.apply(SET_SYMBOL_FIELDS, &params).unwrap();
    save(&session, dir.path(), "dnp.pc");

    let kept = run(dir.path(), &["export-step", "dnp.pc", "all.step"]);
    assert!(kept.status.success(), "{}", text(&kept.stderr));
    assert!(occurrences(&dir.path().join("all.step")).contains(&reference));

    let output = run(dir.path(), &["export-step", "dnp.pc", "fitted.step", "--exclude-dnp"]);
    assert!(output.status.success(), "{}", text(&output.stderr));
    let stdout = text(&output.stdout);
    assert!(stdout.contains("the board and 13 component(s)"), "{stdout}");
    assert!(stdout.contains(&format!("Left out {reference} (do not populate)")), "{stdout}");
    let names = occurrences(&dir.path().join("fitted.step"));
    assert_eq!(names.len(), 14);
    assert!(!names.contains(&reference));
}

/// A board with no outline is refused with the reason and nothing is written; unknown flags are
/// refused with the usage.
#[test]
fn refusals_write_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let mut session = Session::default();
    session.apply("project.new", &json!({"create_board": true})).unwrap();
    session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": session.revision()})).unwrap();
    save(&session, dir.path(), "empty.pc");

    let output = run(dir.path(), &["export-step", "empty.pc", "empty.step"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).contains("the board has no outline; draw a closed Board Outline"), "{}", text(&output.stderr));
    assert!(!dir.path().join("empty.step").exists());

    let output = run(dir.path(), &["export-step", "empty.pc", "flag.step", "--colour"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(text(&output.stderr).contains("unrecognized export-step options"), "{}", text(&output.stderr));
    assert!(!dir.path().join("flag.step").exists());
}
