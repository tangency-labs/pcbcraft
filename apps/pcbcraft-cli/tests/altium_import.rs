//! Native storage round trips and refusals through the real CLI.

use std::{fs, path::Path, process::Command};

const SHEET: &[u8] = include_bytes!("../../../crates/engine/tests/fixtures/altium-synthetic.SchDoc");

fn run(source: &Path, destination: &Path) -> std::io::Result<std::process::Output> {
    Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).arg("import-altium").arg(source).arg(destination).output()
}

#[test]
fn imports_and_reopens_both_native_layouts_without_overwrite() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let source = tmp.path().join("synthetic.SchDoc");
    fs::write(&source, SHEET)?;
    for name in ["project.pc", "project-folder"] {
        let destination = tmp.path().join(name);
        let reply = run(&source, &destination)?;
        assert!(reply.status.success(), "{}", String::from_utf8_lossy(&reply.stderr));
        assert!(String::from_utf8_lossy(&reply.stdout).contains("left out or changed"));
        let project = pcbcraft_storage::preview(&destination)?;
        assert_eq!(project.symbols().len(), 9);
        assert_eq!(project.connectivity().unconnected.len(), 1);
        assert!(project.connectivity().nets.iter().any(|net| net.len() == 5));
        assert!(!run(&source, &destination)?.status.success());
        assert_eq!(pcbcraft_storage::preview(&destination)?.symbols().len(), 9);
    }
    assert_eq!(fs::read(source)?, SHEET);
    Ok(())
}

#[test]
fn refuses_binary_without_creating_a_destination() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let source = tmp.path().join("binary.SchDoc");
    let original = [0xD0, 0xCF, 0x11, 0xE0];
    fs::write(&source, original)?;
    let destination = tmp.path().join("refused.pc");
    assert!(!run(&source, &destination)?.status.success());
    assert!(!destination.exists());
    assert_eq!(fs::read(source)?, original);
    Ok(())
}
