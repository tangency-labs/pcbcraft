//! Exercise read-only CLI startup on both native storage layouts.

use std::{
    collections::BTreeMap,
    fs::{self, File},
    hash::{DefaultHasher, Hash, Hasher},
    path::{Path, PathBuf},
    process::Command,
};

/// Fingerprint the entire archive, including the files inside it and their metadata.
fn fingerprint(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

/// A real stdio request can inspect a saved project but a valid rename receives `out_of_scope`.
/// The archive remains byte-identical after both operations, not just equivalent on decode.
#[test]
fn read_only_cli_leaves_the_archive_unchanged() -> Result<(), Box<dyn std::error::Error>> {
    let dir = tempfile::tempdir()?;
    let project = dir.path().join("--review.pc");
    let mut editor = pcbcraft_engine::Session::default();
    editor.apply("project.new", &Default::default())?;
    let bytes = pcbcraft_engine::persistence::encode_packed(editor.snapshot().ok_or("missing synthetic project")?)?;
    fs::write(&project, &bytes)?;

    let requests = dir.path().join("requests.jsonl");
    fs::write(
        &requests,
        concat!(
            "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2024-11-05\"}}\n",
            "{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/call\",\"params\":{\"name\":\"inspect_project\",\"arguments\":{}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":3,\"method\":\"tools/call\",\"params\":{\"name\":\"execute\",\"arguments\":{\"command\":\"project.rename\",\"params\":{\"name\":\"Must not appear in the project\"}}}}\n",
            "{\"jsonrpc\":\"2.0\",\"id\":4,\"method\":\"tools/call\",\"params\":{\"name\":\"inspect_project\",\"arguments\":{}}}\n",
        ),
    )?;
    let editable = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).current_dir(dir.path()).args(["mcp", "--project", "--review.pc"]).output()?;
    assert!(editable.status.success(), "{}", String::from_utf8_lossy(&editable.stderr));
    let reply = Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli"))
        .current_dir(dir.path())
        .args(["mcp", "--read-only", "--project", "--review.pc"])
        .stdin(File::open(requests)?)
        .output()?;
    assert!(reply.status.success(), "{}", String::from_utf8_lossy(&reply.stderr));
    let stdout = String::from_utf8(reply.stdout)?;
    let [_, before, refusal, after] = stdout.lines().collect::<Vec<_>>()[..] else {
        return Err(format!("unexpected MCP replies: {stdout}").into());
    };
    assert!(before.contains(r#"\"scope\":\"read_only\""#) && before.contains(r#"\"name\":\"Untitled\""#), "{before}");
    assert!(refusal.contains(r#""code":"out_of_scope""#), "{refusal}");
    assert_eq!(before.replacen(r#""id":2"#, r#""id":4"#, 1), after);
    let readback = fs::read(project)?;
    assert_eq!(fingerprint(&readback), fingerprint(&bytes));
    assert_eq!(readback, bytes);
    Ok(())
}

/// Snapshot creates a new PNG with exact rendered pixels across views while leaving both native
/// storage layouts byte-identical.
#[test]
fn snapshot_cli_creates_a_new_png_without_replacing_project_files() -> Result<(), Box<dyn std::error::Error>> {
    use pcbcraft_board_3d::{Image, NamedView, Scene, render::BACKGROUND, snapshot};
    use pcbcraft_engine::{INITIALIZE_BOARD_SETUP, board::drawing::ADD_DRAWING, board::setup::LayerPurpose, persistence};
    use serde_json::json;

    let dir = tempfile::tempdir()?;
    let mut editor = pcbcraft_engine::Session::default();
    editor.apply("project.new", &json!({"create_board": true}))?;
    editor.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": editor.revision()}))?;
    let project = editor.project().ok_or("missing synthetic project")?;
    let board = project.board_target().and_then(|target| project.board_view(target)).ok_or("missing synthetic board")?;
    let layer = board.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).ok_or("missing outline layer")?.id;
    editor.apply(
        ADD_DRAWING,
        &json!({
            "layer": layer, "closed": true, "stroke_nm": 250_000, "expected_revision": editor.revision(),
            "points": [
                {"x_nm": 0, "y_nm": 0}, {"x_nm": 20_000_000, "y_nm": 0},
                {"x_nm": 20_000_000, "y_nm": 10_000_000}, {"x_nm": 0, "y_nm": 10_000_000}
            ],
        }),
    )?;
    let project = editor.snapshot().ok_or("missing synthetic project")?;
    let board = project.board_target().and_then(|target| project.board_view(target)).ok_or("missing synthetic board")?;
    let scene = Scene::board(board)?;
    let expected_top = snapshot(&scene, NamedView::Top, [64, 48])?;
    let expected_iso = snapshot(&scene, NamedView::Iso, [64, 48])?;
    let expected_front = snapshot(&scene, NamedView::Front, [64, 48])?;
    assert_ne!(expected_top, expected_iso);
    assert_ne!(expected_iso, expected_front);
    assert_ne!(expected_top, expected_front);

    let archive = dir.path().join("project.pc");
    let archive_bytes = persistence::encode_packed(project.clone())?;
    fs::write(&archive, &archive_bytes)?;
    let folder = dir.path().join("split");
    for (name, bytes) in persistence::encode_documents(project)? {
        let path = folder.join(name);
        fs::create_dir_all(path.parent().ok_or("missing document directory")?)?;
        fs::write(path, bytes)?;
    }
    let split_before = inventory(&folder)?;
    // Between selection and PNG creation, replacing the selected directory with an unrelated
    // empty directory must not grant permission to write there. Windows pins the name instead.
    let selected = dir.path().join("exports");
    let moved = dir.path().join("moved-exports");
    fs::create_dir(&selected)?;
    let (_, source) = pcbcraft_storage::preview_with_folder_root(&folder)?;
    let source = source.ok_or("split preview did not retain its folder")?;
    #[cfg(unix)]
    {
        let renamed = dir.path().join("renamed-project");
        fs::rename(&folder, &renamed)?;
        fs::create_dir(&folder)?;
        assert!(pcbcraft_storage::ExternalOutput::bind(&renamed.join("sheets/frame.png"), &source).is_err());
        assert_eq!(inventory(&renamed)?, split_before);
        fs::remove_dir(&folder)?;
        fs::rename(&renamed, &folder)?;
    }
    #[cfg(windows)]
    assert!(fs::rename(&folder, dir.path().join("renamed-project")).is_err());
    let bound = pcbcraft_storage::ExternalOutput::bind(&selected.join("frame.png"), &source)?;
    #[cfg(unix)]
    {
        fs::rename(&selected, &moved)?;
        fs::create_dir(&selected)?;
        assert!(bound.create_new().is_err());
        assert!(fs::read_dir(&moved)?.next().is_none());
        assert!(fs::read_dir(&selected)?.next().is_none());
    }
    #[cfg(windows)]
    {
        assert!(fs::rename(&selected, &moved).is_err());
        drop(bound.create_new()?);
        assert!(selected.join("frame.png").is_file());
    }
    assert_eq!(inventory(&folder)?, split_before);
    let run_view = |source: &Path, view: &str, destination: &Path, size: &str| {
        Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).arg("snapshot").arg(source).arg(view).arg(destination).args(["--size", size]).output()
    };
    let run = |source: &Path, destination: &Path| run_view(source, "top", destination, "64x48");
    for input in [&archive, &folder] {
        for spelling in ["not-a-file.png/", "not-a-file.png/."] {
            let reply = run(input, &dir.path().join(spelling))?;
            assert!(!reply.status.success());
            assert!(String::from_utf8_lossy(&reply.stderr).contains("ordinary filename"));
            assert!(!dir.path().join("not-a-file.png").try_exists()?);
        }
    }
    let png_matches = |source: &Path, view: &str, output: &Path, expected: &Image| -> Result<Image, Box<dyn std::error::Error>> {
        let reply = run_view(source, view, output, "64x48")?;
        assert!(reply.status.success(), "{}", String::from_utf8_lossy(&reply.stderr));
        let bytes = fs::read(output)?;
        assert!(bytes.starts_with(b"\x89PNG\r\n\x1a\n"));
        let decoded = Image::from_png(&bytes)?;
        assert_eq!(&decoded, expected);
        assert!(decoded.rgba().as_chunks::<4>().0.iter().any(|px| *px != BACKGROUND), "no solid pixels rendered for {view}");
        Ok(decoded)
    };
    // Independently of the renderer: the 20 x 10 mm board, 1.6 mm nominal, fitted to 90% of a
    // 64 x 48 image is 347,222 nm per pixel and centred. Seen from the top it covers x 3.2 to
    // 60.8 and y 9.6 to 38.4, so the pixel centres of columns 3..=60 and rows 10..=37; seen from
    // the front it is 4.6 px high, rows 22..=25. Every covered pixel is the one flat face colour.
    let top = png_matches(&archive, "top", &dir.path().join("packed.png"), &expected_top)?;
    assert_eq!(solid_rectangle(&top), Some([3, 10, 60, 37]), "top view framing of the CLI output");
    let iso = png_matches(&archive, "iso", &dir.path().join("packed-iso.png"), &expected_iso)?;
    assert_eq!(solid_rectangle(&iso), None, "the iso view shows sides at an angle, not one flat rectangle");
    let front = png_matches(&archive, "front", &dir.path().join("packed-front.png"), &expected_front)?;
    assert_eq!(solid_rectangle(&front), Some([3, 22, 60, 25]), "front view framing of the CLI output");
    let reply = run(&archive, &archive)?;
    assert!(!reply.status.success());
    assert!(String::from_utf8_lossy(&reply.stderr).contains("snapshot output already exists"));
    assert_eq!(fs::read(&archive)?, archive_bytes);

    let sheets = folder.join("sheets");
    assert!(sheets.is_dir());
    let blocked = [folder.join(persistence::ENTRY_POINT), sheets.join("new.png"), sheets.join("..").join("relative.png")];
    #[cfg(unix)]
    let blocked = {
        let alias = dir.path().join("sheets-alias");
        std::os::unix::fs::symlink(&sheets, &alias)?;
        blocked.into_iter().chain([alias.join("new.png")]).collect::<Vec<_>>()
    };
    for (index, source) in [folder.clone(), folder.join(persistence::ENTRY_POINT), folder.join("project.pc")].iter().enumerate() {
        #[cfg(windows)]
        {
            let invalid = dir.path().join("snapshot.png:metadata");
            let reply = run(source, &invalid)?;
            assert!(!reply.status.success());
            assert!(String::from_utf8_lossy(&reply.stderr).contains("snapshot output must have an ordinary filename"));
        }
        for destination in &blocked {
            let reply = run(source, destination)?;
            assert!(!reply.status.success(), "unexpected output to {}", destination.display());
            assert!(String::from_utf8_lossy(&reply.stderr).contains("snapshot output must be outside the input project folder"));
        }
        assert_eq!(inventory(&folder)?, split_before);
        pcbcraft_storage::preview(source)?;
        let split = png_matches(source, "top", &dir.path().join(format!("split-{index}.png")), &expected_top)?;
        assert_eq!(split, top, "split and packed storage give the same top pixels");
        assert_eq!(inventory(&folder)?, split_before);
    }
    Ok(())
}

/// The bounding box of the non-background pixels, `[left, top, right, bottom]` inclusive, when
/// they fill that box completely in one colour; `None` for an empty or any other image.
fn solid_rectangle(image: &pcbcraft_board_3d::Image) -> Option<[u32; 4]> {
    let background = pcbcraft_board_3d::render::BACKGROUND;
    let mut found: Option<([u32; 4], [u8; 4])> = None;
    let mut count = 0_u64;
    for y in 0..image.height() {
        for x in 0..image.width() {
            let pixel = image.pixel(x, y)?;
            if pixel == background {
                continue;
            }
            count += 1;
            let (bounds, colour) = found.get_or_insert(([x, y, x, y], pixel));
            if *colour != pixel {
                return None;
            }
            *bounds = [bounds[0].min(x), bounds[1].min(y), bounds[2].max(x), bounds[3].max(y)];
        }
    }
    let ([left, top, right, bottom], _) = found?;
    (count == u64::from(right - left + 1) * u64::from(bottom - top + 1)).then_some([left, top, right, bottom])
}

/// The CLI accepts the smallest size, 1 x 1, through the same fitted renderer, and refuses a zero
/// or 4097 side without creating the output. That the 1 x 1 fit keeps the whole board inside
/// the frame is proven on the camera by `tiny_viewport_still_fits_without_clipping`.
#[test]
fn snapshot_cli_enforces_size_bounds_and_renders_1x1() -> Result<(), Box<dyn std::error::Error>> {
    use pcbcraft_board_3d::{Image, NamedView, Scene, render::BACKGROUND, snapshot};
    use pcbcraft_engine::{INITIALIZE_BOARD_SETUP, board::drawing::ADD_DRAWING, board::setup::LayerPurpose, persistence};
    use serde_json::json;

    let dir = tempfile::tempdir()?;
    let mut editor = pcbcraft_engine::Session::default();
    editor.apply("project.new", &json!({"create_board": true}))?;
    editor.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": editor.revision()}))?;
    let project = editor.project().ok_or("missing synthetic project")?;
    let board = project.board_target().and_then(|target| project.board_view(target)).ok_or("missing synthetic board")?;
    let layer = board.layers().into_iter().find(|layer| layer.purpose == LayerPurpose::Outline).ok_or("missing outline layer")?.id;
    editor.apply(
        ADD_DRAWING,
        &json!({
            "layer": layer, "closed": true, "stroke_nm": 250_000, "expected_revision": editor.revision(),
            "points": [
                {"x_nm": 0, "y_nm": 0}, {"x_nm": 20_000_000, "y_nm": 0},
                {"x_nm": 20_000_000, "y_nm": 10_000_000}, {"x_nm": 0, "y_nm": 10_000_000}
            ],
        }),
    )?;
    let project = editor.snapshot().ok_or("missing synthetic project")?;
    let board = project.board_target().and_then(|target| project.board_view(target)).ok_or("missing synthetic board")?;
    let scene = Scene::board(board)?;
    let archive = dir.path().join("project.pc");
    fs::write(&archive, persistence::encode_packed(project)?)?;

    // 1x1 must succeed, match the shared renderer, and render board substrate (not background).
    let tiny_out = dir.path().join("tiny.png");
    let reply =
        Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).arg("snapshot").arg(&archive).arg("top").arg(&tiny_out).args(["--size", "1x1"]).output()?;
    assert!(reply.status.success(), "{}", String::from_utf8_lossy(&reply.stderr));
    let decoded = Image::from_png(&fs::read(&tiny_out)?)?;
    assert_eq!([decoded.width(), decoded.height()], [1, 1]);
    assert_eq!(decoded, snapshot(&scene, NamedView::Top, [1, 1])?);
    assert_ne!(decoded.pixel(0, 0).ok_or("missing 1x1 pixel")?, BACKGROUND);

    // Out-of-range dimensions must fail without creating output files.
    for bad in ["0x10", "10x0", "4097x10", "10x4097"] {
        let out = dir.path().join(format!("bad-{bad}.png"));
        let reply =
            Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).arg("snapshot").arg(&archive).arg("top").arg(&out).args(["--size", bad]).output()?;
        assert!(!reply.status.success(), "expected failure for --size {bad}");
        assert!(
            String::from_utf8_lossy(&reply.stderr).contains("between 1 and 4096"),
            "unexpected stderr for {bad}: {}",
            String::from_utf8_lossy(&reply.stderr)
        );
        assert!(!out.exists(), "refused size {bad} created an output file");
    }
    Ok(())
}

/// Key entries by their full path within the tree, so renaming the root does not change the inventory.
/// Include empty directories, every file name, and the bytes of every file (including locks).
fn inventory(root: &Path) -> std::io::Result<BTreeMap<PathBuf, Option<Vec<u8>>>> {
    let mut entries = BTreeMap::new();
    let mut directories = vec![PathBuf::new()];
    while let Some(parent) = directories.pop() {
        for entry in fs::read_dir(root.join(&parent))? {
            let entry = entry?;
            let relative = parent.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                directories.push(relative.clone());
                entries.insert(relative, None);
            } else {
                entries.insert(relative, Some(fs::read(entry.path())?));
            }
        }
    }
    Ok(entries)
}

/// A lock-free split project stays lock-free, and startup refuses a real interrupted save
/// without changing its journal, staged documents, or any other file.
#[test]
fn read_only_cli_does_not_lock_or_recover_a_split_project() -> Result<(), Box<dyn std::error::Error>> {
    use pcbcraft_engine::persistence::encode_documents;

    let dir = tempfile::tempdir()?;
    let root = dir.path().join("split");
    let mut editor = pcbcraft_engine::Session::default();
    editor.apply("project.new", &Default::default())?;
    let original = encode_documents(editor.snapshot().ok_or("missing synthetic project")?)?;
    for (name, bytes) in &original {
        let file = root.join(name);
        fs::create_dir_all(file.parent().ok_or("missing document directory")?)?;
        fs::write(file, bytes)?;
    }
    let run = |path: &Path| Command::new(env!("CARGO_BIN_EXE_pcbcraft-cli")).args(["mcp", "--read-only", "--project"]).arg(path).output();
    let before = inventory(dir.path())?;
    assert!(!dir.path().join(".split.pcbcraft-lock").exists());
    let reply = run(&root.join("project.json"))?;
    assert!(reply.status.success(), "{}", String::from_utf8_lossy(&reply.stderr));
    assert_eq!(inventory(dir.path())?, before);

    let changed = std::sync::Arc::new(editor.project().ok_or("missing synthetic project")?.renamed("After recovery")?);
    let changed = encode_documents(changed)?;
    let interrupted = pcbcraft_storage::save(&root, Some(&original), &changed, &mut |phase| {
        if phase == "journal" { Err("simulated interruption".to_owned()) } else { Ok(()) }
    });
    assert!(matches!(interrupted, Err(ref message) if message.contains("simulated interruption")), "{interrupted:?}");
    let pending = inventory(dir.path())?;
    for path in [&root, &root.join("project.json")] {
        let refusal = run(path)?;
        assert!(!refusal.status.success());
        assert!(String::from_utf8_lossy(&refusal.stderr).contains("needs recovery"));
        assert_eq!(inventory(dir.path())?, pending);
    }
    assert_eq!(pcbcraft_storage::load(&root)?, changed);
    Ok(())
}
