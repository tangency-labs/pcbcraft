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
        let mut groups = Vec::new();
        for net in &project.connectivity().nets {
            let mut pins = Vec::new();
            for pin in net {
                let address = pin.inspect();
                let symbol = project.symbol(address["symbol"].as_str().ok_or("missing symbol id")?).ok_or("missing symbol")?;
                pins.push(format!("{}.{}", project.reference(symbol), pin.number()));
            }
            pins.sort_unstable();
            groups.push(pins.join(","));
        }
        groups.sort_unstable();
        assert_eq!(groups, ["C21.1,C22.1", "R31.1,R32.1,R33.1,R34.1,R35.1", "R36.1"]);
        let isolated = project.connectivity().unconnected[0].inspect();
        assert_eq!(isolated["terminal"], "1");
        assert_eq!(project.reference(project.symbol(isolated["symbol"].as_str().ok_or("missing id")?).ok_or("missing R37")?), "R37");
        assert!(!run(&source, &destination)?.status.success());
        assert_eq!(pcbcraft_storage::preview(&destination)?.symbols().len(), 9);
    }
    assert_eq!(fs::read(source)?, SHEET);
    Ok(())
}

#[test]
fn refuses_invalid_input_without_creating_a_destination() -> Result<(), Box<dyn std::error::Error>> {
    let tmp = tempfile::tempdir()?;
    let source = tmp.path().join("binary.SchDoc");
    let destination = tmp.path().join("refused.pc");
    for original in [
        vec![0xD0, 0xCF, 0x11, 0xE0],
        b"|HEADER=broken\n|RECORD=1\n".to_vec(),
        [SHEET, b"|RECORD=999\n"].concat(),
        vec![b' '; pcbcraft_engine::altium_import::MAX_TEXT_BYTES + 1],
    ] {
        fs::write(&source, &original)?;
        assert!(!run(&source, &destination)?.status.success());
        assert!(!destination.exists());
        assert_eq!(fs::read(&source)?, original);
    }
    Ok(())
}
