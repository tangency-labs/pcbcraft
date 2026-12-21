//! `import-kicad --models` refuses anything that can't be searched for models.

use std::process::Command;

#[test]
fn models_must_be_an_existing_folder() {
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("body.step");
    std::fs::write(&file, "ISO-10303-21;").unwrap();
    let destination = folder.path().join("out");
    for (models, reason) in [(file, "--models needs a folder"), (folder.path().join("missing"), "missing: ")] {
        let output = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli"))
            .args(["import-kicad", "--models"])
            .arg(models)
            .arg(folder.path().join("board.kicad_sch"))
            .arg(&destination)
            .output()
            .unwrap();
        assert!(!output.status.success());
        let error = String::from_utf8_lossy(&output.stderr);
        assert!(error.contains(reason), "{error}");
        assert!(!destination.exists());
    }
}
