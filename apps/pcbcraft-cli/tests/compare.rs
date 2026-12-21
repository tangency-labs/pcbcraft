//! `pcbcraft-cli compare` runs a netlist comparison without an editor. These run the built
//! executable so the exit status and streams are what a script would see.

use std::{
    ffi::OsStr,
    fs,
    process::{Command, Output},
};

/// A hand-written schematic netlist with U1.3 joined to R1.1, or to R1.2 when `moved`.
fn netlist(moved: bool) -> String {
    let part = |id: &str, reference: &str, terminals: &[&str]| {
        let terminals: Vec<String> = terminals.iter().map(|n| format!(r#"{{"terminal":"{n}","name":null,"electrical_type":"passive"}}"#)).collect();
        format!(
            r#"{{"id":"{id}","kind":"part","reference":"{reference}","value":"","definition":{{"library":"test","id":"{reference}","revision":1}},"units":[],"terminals":[{}]}}"#,
            terminals.join(",")
        )
    };
    let (first, second) = if moved { ("", r#",{"part":"component-1","terminal":"3"}"#) } else { (r#",{"part":"component-1","terminal":"3"}"#, "") };
    format!(
        r#"{{"format":"pcbcraft-netlist/1","project":{{"id":"00000000-0000-4000-8000-000000000099","name":"Compare"}},"basis":"schematic","components":[{},{}],"nets":[{{"id":"00000000-0000-4000-8000-000000000001","name":"N1","names":["N1"],"terminals":[{{"part":"component-1","terminal":"1"}},{{"part":"component-2","terminal":"1"}}{first}]}},{{"id":"00000000-0000-4000-8000-000000000002","name":"N2","names":["N2"],"terminals":[{{"part":"component-1","terminal":"2"}},{{"part":"component-2","terminal":"2"}}{second}]}}],"unconnected":[]}}"#,
        part("component-1", "U1", &["1", "2", "3"]),
        part("component-2", "R1", &["1", "2"]),
    )
}

/// Run `pcbcraft-cli compare` with `args`.
fn compare<P: AsRef<OsStr>>(args: &[P]) -> std::io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).arg("compare").args(args).output()
}

#[test]
fn cli_compare_keeps_exit_status_on_closed_pipes() -> std::io::Result<()> {
    let dir = tempfile::tempdir()?;
    let reference = dir.path().join("reference.json");
    let moved = dir.path().join("moved.json");
    let missing = dir.path().join("missing.json");
    fs::write(&reference, netlist(false))?;
    fs::write(&moved, netlist(true))?;
    for (other, expected) in [(Some(&reference), 0), (Some(&moved), 1), (Some(&missing), 2), (None, 2)] {
        let (reader, writer) = std::io::pipe()?;
        drop(reader);
        let status = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli"))
            .arg("compare")
            .arg(&reference)
            .args(other)
            .stdout(writer.try_clone()?)
            .stderr(writer)
            .status()?;
        assert_eq!(status.code(), Some(expected));
    }
    Ok(())
}

/// On the mirror, U1 has a different ID and pins 1 and 2 trade places. Only pin 3 changes net.
#[test]
fn cli_compare_mapped_twins() -> Result<(), Box<dyn std::error::Error>> {
    use serde_json::{Value, json};
    let dir = tempfile::tempdir()?;
    let reference = dir.path().join("reference.json");
    let twin = dir.path().join("twin.json");
    let map = dir.path().join("map.json");
    fs::write(&reference, netlist(false))?;
    let pair = |a: &str, b: &str| json!({"reference":{"part":"component-1","terminal":a},"twin":{"part":"component-9","terminal":b}});
    fs::write(&map, json!([pair("1", "2"), pair("2", "1"), pair("3", "3")]).to_string())?;
    let run = || compare(&[OsStr::new("--pin-map"), map.as_os_str(), reference.as_os_str(), twin.as_os_str()]);
    for moved in [false, true] {
        let mut mirror: Value = serde_json::from_str(&netlist(moved).replace("component-1", "component-9"))?;
        mirror["nets"][0]["terminals"][0]["terminal"] = json!("2");
        mirror["nets"][1]["terminals"][0]["terminal"] = json!("1");
        fs::write(&twin, mirror.to_string())?;
        let result = run()?;
        assert_eq!(result.status.code(), Some(i32::from(moved)), "{}", String::from_utf8_lossy(&result.stderr));
        let report: Value = serde_json::from_slice(&result.stdout)?;
        let mut row = pair("3", "3");
        row["reference_net"] = json!("N1");
        row["twin_net"] = json!("N2");
        assert_eq!(report["differences"], if moved { json!([row]) } else { json!([]) });
    }
    // Each original file exists, so silently collapsing absent/.. would produce a report.
    for index in 0..3 {
        let mut inputs = ["map.json", "reference.json", "twin.json"];
        let invalid = format!("absent/../{}", inputs[index]);
        inputs[index] = &invalid;
        let result = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).current_dir(dir.path()).args(["compare", "--pin-map"]).args(inputs).output()?;
        assert_eq!(result.status.code(), Some(2));
        assert!(result.stdout.is_empty());
        assert!(String::from_utf8(result.stderr)?.contains(&invalid));
    }
    for invalid in [json!([]), json!([pair("1", "2"), pair("2", "2")]), json!([pair("1", "2"), pair("1", "1")]), json!([pair("9", "1")])] {
        fs::write(&map, invalid.to_string())?;
        let result = run()?;
        assert_eq!(result.status.code(), Some(2));
        assert!(result.stdout.is_empty());
    }
    Ok(())
}

/// A saved project folder named without a file name, `.` from the folder itself or `..` from
/// a folder inside it, is read as that project rather than refused.
#[test]
fn cli_compare_reads_a_project_folder_named_by_dot_or_dot_dot() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let mut editor = pcbcraft_engine::Session::default();
    editor.apply("project.new", &Default::default())?;
    let folder = dir.path().join("board");
    let project = editor.snapshot().ok_or("missing synthetic project")?;
    pcbcraft_storage::conversion::create(project, &folder, pcbcraft_storage::conversion::encoding_for(&folder))?;
    let mut reader = pcbcraft_engine::Session::default();
    reader.open_snapshot(pcbcraft_storage::preview(&folder)?);
    let export = reader.execute(pcbcraft_engine::netlist::EXPORT_NETLIST, &Default::default())?;
    let exported = dir.path().join("export.json");
    fs::write(&exported, export["netlist"]["files"][0]["contents"].as_str().ok_or("missing export text")?)?;
    let inside = folder.join("scratch");
    fs::create_dir(&inside)?;
    for (cwd, name) in [(&folder, "."), (&inside, ".."), (&inside, "../scratch/..")] {
        let run = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).current_dir(cwd).arg("compare").arg(name).arg(&exported).output()?;
        assert_eq!(run.status.code(), Some(0), "{name}: {}", String::from_utf8_lossy(&run.stderr));
    }
    fs::write(inside.join("file"), b"not a directory")?;
    for name in ["../absent/..", "file/../..", "../absent/../../export.json"] {
        let run = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).current_dir(&inside).arg("compare").arg(name).arg(&exported).output()?;
        assert_eq!(run.status.code(), Some(2), "{name}");
        assert!(run.stdout.is_empty());
        assert!(String::from_utf8(run.stderr)?.contains(name));
    }
    Ok(())
}

/// The byte limit is inclusive; one extra byte is refused without printing a report.
#[test]
fn cli_compare_enforces_netlist_byte_limit() -> Result<(), Box<dyn std::error::Error>> {
    use std::io::Write;

    let dir = tempfile::tempdir()?;
    let reference = dir.path().join("reference.json");
    let at_limit = dir.path().join("at-limit.json");
    let text = netlist(false);
    fs::write(&reference, &text)?;
    let mut padded = text.into_bytes();
    padded.resize(pcbcraft_engine::netlist::compare::MAX_TEXT_BYTES, b' ');
    fs::write(&at_limit, padded)?;

    let output = compare(&[&reference, &at_limit])?;
    assert_eq!(output.status.code(), Some(0), "{}", String::from_utf8_lossy(&output.stderr));
    fs::OpenOptions::new().append(true).open(&at_limit)?.write_all(b" ")?;
    let output = compare(&[&reference, &at_limit])?;
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(String::from_utf8(output.stderr)?.contains("larger than the 8 MiB netlist limit"));
    Ok(())
}

/// Identical inputs exit 0, one moved pin exits 1 and names it, a renamed net that still matches
/// exits 1, and malformed JSON exits 2 with the reason on stderr and no report. `--full` may come
/// anywhere. A saved project compares with its own export.
#[test]
fn cli_compare_exit_codes() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let (reference, copy, moved, broken) =
        (dir.path().join("a.json"), dir.path().join("b.json"), dir.path().join("c.json"), dir.path().join("d.json"));
    let renamed = dir.path().join("e.json");
    fs::write(&reference, netlist(false))?;
    let text = netlist(false);
    assert_eq!(text.matches(r#""name":"N1","names":["N1"]"#).count(), 1);
    fs::write(&renamed, text.replace(r#""name":"N1","names":["N1"]"#, r#""name":"VIN","names":["VIN"]"#))?;
    fs::write(&copy, netlist(false))?;
    fs::write(&moved, netlist(true))?;
    fs::write(&broken, "{\"format\":")?;

    let same = compare(&[&reference, &copy])?;
    assert_eq!(same.status.code(), Some(0), "{}", String::from_utf8_lossy(&same.stderr));
    let report = String::from_utf8(same.stdout)?;
    assert!(report.contains(r#""matches":true"#), "{report}");
    assert!(same.stderr.is_empty());

    let differs = compare(&[&reference, &copy, &moved])?;
    assert_eq!(differs.status.code(), Some(1), "{}", String::from_utf8_lossy(&differs.stderr));
    let report = String::from_utf8(differs.stdout)?;
    assert!(report.contains(r#""kind":"terminal_moved""#) && report.contains(r#""part":"component-1""#), "{report}");
    assert!(report.contains(r#""terminal":"3""#), "{report}");

    let notes_only = compare(&[&reference, &renamed])?;
    assert_eq!(notes_only.status.code(), Some(1), "{}", String::from_utf8_lossy(&notes_only.stderr));
    let report = String::from_utf8(notes_only.stdout)?;
    assert!(report.contains(r#""matches":true"#) && report.contains(r#""identical":false"#), "{report}");

    let last = compare(&[reference.as_os_str(), moved.as_os_str(), OsStr::new("--full")])?;
    assert_eq!(last.status.code(), Some(1), "{}", String::from_utf8_lossy(&last.stderr));
    assert!(String::from_utf8(last.stdout)?.contains(r#""status":["same","differs"]"#));

    let full = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).args(["compare", "--full"]).arg(&reference).arg(&moved).output()?;
    assert_eq!(full.status.code(), Some(1));
    let report = String::from_utf8(full.stdout)?;
    assert!(report.contains(r#""status":["same","differs"]"#), "{report}");

    for args in [&[&reference, &broken][..], &[&reference], &[&reference, &dir.path().join("absent.json")]] {
        let refused = compare(args)?;
        assert_eq!(refused.status.code(), Some(2), "{args:?}");
        assert!(refused.stdout.is_empty(), "{args:?}: {}", String::from_utf8_lossy(&refused.stdout));
        assert!(String::from_utf8_lossy(&refused.stderr).starts_with("pcbcraft-cli: "), "{args:?}");
    }

    let too_many = compare(&[&broken; 9])?;
    assert_eq!(too_many.status.code(), Some(2));
    assert!(too_many.stdout.is_empty());
    assert!(String::from_utf8(too_many.stderr)?.contains("a comparison reads 2 to 8 inputs, not 9"));

    let mut editor = pcbcraft_engine::Session::default();
    editor.apply("project.new", &Default::default())?;
    let saved = dir.path().join("saved.pc");
    fs::write(&saved, pcbcraft_engine::persistence::encode_packed(editor.snapshot().ok_or("missing synthetic project")?)?)?;
    let export = editor.execute(pcbcraft_engine::netlist::EXPORT_NETLIST, &Default::default())?;
    let text = export["netlist"]["files"][0]["contents"].as_str().ok_or("missing export text")?;
    let exported = dir.path().join("saved-netlist.json");
    fs::write(&exported, text)?;
    let own = compare(&[&saved, &exported])?;
    assert_eq!(own.status.code(), Some(0), "{}", String::from_utf8_lossy(&own.stderr));
    let other = compare(&[&saved, &reference])?;
    assert_eq!(other.status.code(), Some(1), "{}", String::from_utf8_lossy(&other.stderr));
    Ok(())
}
