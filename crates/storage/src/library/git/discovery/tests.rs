use super::*;

fn init_fixture(git: &Fetch<'_>, command: &mut Command) -> Result<(), String> {
    // The connector and the raw tree fixture both require 20-byte object IDs.
    git.configure_command(command, &["init", "--quiet", "--object-format=sha1", "--template=", "--initial-branch=production"], false);
    assert!(command.status().map_err(|e| e.to_string())?.success());
    Ok(())
}

#[cfg(target_os = "linux")]
fn peak_kib() -> Result<usize, String> {
    fs::read_to_string("/proc/self/status")
        .map_err(|e| e.to_string())?
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:")?.split_whitespace().next()?.parse().ok())
        .ok_or_else(|| "VmHWM unavailable".into())
}

#[test]
fn discovery_targets_root_after_manifest_count_or_byte_overflow() -> Result<(), String> {
    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    let cancel = AtomicBool::new(false);
    let git = Fetch { root: root.path(), cancel: &cancel, start: Instant::now() };
    init_fixture(&git, &mut Command::new("git"))?;
    let manifest = include_str!("../../../../../../examples/native-parts/library.json");
    let symbol = include_str!("../../../../../../examples/native-parts/symbols/resistor.json");
    let write = |path: &str, text: &str| fs::write(root.path().join(path), text).map_err(|e| e.to_string());
    fs::create_dir(root.path().join("symbols")).map_err(|e| e.to_string())?;
    write("library.json", manifest)?;
    write("symbols/resistor.json", symbol)?;
    let origin = root.path().to_str().ok_or("path")?.into();
    let mut selection = Selection { origin, reference: "refs/heads/production".into(), folder: String::new() };
    for (count, size, expected) in [(256, 2, "More than 256"), (33, MAX_FILE_BYTES, "Manifest budget exceeded")] {
        let unrelated = format!("{{}}{}", " ".repeat(size - 2));
        for i in 0..count {
            let folder = format!("archive/{i:03}");
            fs::create_dir_all(root.path().join(&folder)).map_err(|e| e.to_string())?;
            write(&format!("{folder}/library.json"), &unrelated)?;
        }
        git.run(&["add", "-f", "archive", "library.json", "symbols"], 1024)?;
        let bytes = git.run(&["write-tree"], 128)?;
        let tree = std::str::from_utf8(&bytes).map_err(|e| e.to_string())?.trim();
        let author = "Fixture <fixture@example.invalid> 1700000000 +0000";
        write("commit.txt", &format!("tree {tree}\nauthor {author}\ncommitter {author}\n\nRoot fixture\n"))?;
        let bytes = git.run(&["hash-object", "-w", "-t", "commit", "commit.txt"], 128)?;
        git.run(&["update-ref", &selection.reference, String::from_utf8_lossy(&bytes).trim()], 1024)?;
        selection.folder.clear();
        assert!(discover(&selection, &cancel).unwrap_err().contains(expected));
        selection.folder = ".".into();
        let preview = discover(&selection, &cancel)?;
        assert_eq!(preview.libraries.len(), 1);
        assert_eq!(preview.libraries[0].folder, "");
        selection.folder.clone_from(&preview.libraries[0].folder);
        let (_, snapshot) = fetch(&root.path().join("cache"), selection.clone(), None, &cancel, |_| {})?;
        assert!(preview.matches_snapshot(&snapshot));
    }
    Ok(())
}

#[test]
fn discovery_large_library_preview_peak_and_revision_choices() -> Result<(), String> {
    #[cfg(target_os = "linux")]
    if let Some(origin) = std::env::var_os("PCBCRAFT_PREVIEW_PEAK_FIXTURE") {
        let selection = Selection { origin: origin.into_string().map_err(|_| "path")?, reference: String::new(), folder: String::new() };
        let before = peak_kib()?;
        let result = discover(&selection, &AtomicBool::new(false))?;
        let after = peak_kib()?;
        assert_eq!(result.libraries.len(), 2);
        eprintln!("Preview process peak RSS: {before} -> {after} KiB");
        assert!(after.saturating_sub(before) < 16 * 1024, "preview peak grew from {before} to {after} KiB");
        return Ok(());
    }
    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    let cancel = AtomicBool::new(false);
    let git = Fetch { root: root.path(), cancel: &cancel, start: Instant::now() };
    // Exercise alternate host defaults on Git versions that support them, without changing the test process environment.
    let mut init = Command::new("git");
    init.args(["-c", "init.defaultObjectFormat=sha256"]).env("GIT_DEFAULT_REF_FORMAT", "reftable");
    init_fixture(&git, &mut init)?;
    let manifest = include_str!("../../../../../../examples/native-parts/library.json");
    let symbol = include_str!("../../../../../../examples/native-parts/symbols/resistor.json");
    let write = |path: &str, text: &str| fs::write(root.path().join(path), text).map_err(|e| e.to_string());
    for dir in ["first/symbols", "second"] {
        fs::create_dir_all(root.path().join(dir)).map_err(|e| e.to_string())?;
    }
    write("first/library.json", manifest)?;
    write("second/library.json", &manifest.replace("Native Parts Demo", "Other parts"))?;
    // Thirty distinct, nearly 1 MiB native documents. Preview must not retain even one copy of the set.
    for i in 0..30 {
        let mut item = symbol.replace("\"resistor\"", &format!("\"resistor-{i}\""));
        item.extend(std::iter::repeat_n(' ', 1_048_000 - item.len()));
        write(&format!("first/symbols/resistor-{i}.json"), &item)?;
    }
    git.run(&["add", "-f", "first", "second"], 1024)?;
    let bytes = git.run(&["write-tree"], 128)?;
    let tree = std::str::from_utf8(&bytes).map_err(|e| e.to_string())?.trim();
    let author = "Fixture <fixture@example.invalid> 1700000000 +0000";
    write("commit.txt", &format!("tree {tree}\nauthor {author}\ncommitter {author}\n\nFixture\n"))?;
    let bytes = git.run(&["hash-object", "-w", "-t", "commit", "commit.txt"], 128)?;
    let commit = String::from_utf8_lossy(&bytes);
    for name in ["refs/heads/production", "refs/heads/alternate", "refs/tags/v1"] {
        git.run(&["update-ref", name, commit.trim()], 1024)?;
    }
    let mut selection = Selection { origin: root.path().to_str().ok_or("path")?.into(), reference: String::new(), folder: String::new() };
    // A fresh test process excludes both fixture construction and other tests from VmHWM.
    #[cfg(target_os = "linux")]
    {
        let output = std::process::Command::new(std::env::current_exe().map_err(|e| e.to_string())?)
            .args(["--exact", std::thread::current().name().ok_or("missing test name")?, "--nocapture"])
            .env("PCBCRAFT_PREVIEW_PEAK_FIXTURE", root.path())
            .output()
            .map_err(|e| e.to_string())?;
        let report = String::from_utf8_lossy(&output.stderr);
        eprintln!("{report}");
        assert!(output.status.success() && report.contains("Preview process peak RSS:"), "{output:?}");
    }
    let result = discover(&selection, &cancel)?;
    assert_eq!(result.reference, "refs/heads/production");
    assert_eq!(result.commit, commit.trim());
    assert_eq!(result.references, ["refs/heads/alternate", "refs/heads/production", "refs/tags/v1"]);
    assert_eq!(
        result.libraries.iter().map(|l| (l.name.as_str(), l.folder.as_str())).collect::<Vec<_>>(),
        [("Native Parts Demo", "first"), ("Other parts", "second")]
    );
    selection.reference = "refs/tags/v1".into();
    selection.folder = "second".into();
    let tagged = discover(&selection, &cancel)?;
    assert_eq!(tagged.reference, selection.reference);
    assert_eq!(tagged.libraries.len(), 1);
    assert_eq!(tagged.libraries[0].folder, "second");
    let (_, mut snapshot) = fetch(&root.path().join("cache"), selection.clone(), None, &cancel, |_| {})?;
    assert!(tagged.matches_snapshot(&snapshot));
    snapshot.object = "0".repeat(40);
    assert!(!tagged.matches_snapshot(&snapshot));
    // Explicit selection must still work when both automatic listing budgets are exceeded.
    let tags = (0..4096).map(|i| format!("create refs/tags/extra-{i:04} {}\n", commit.trim())).collect::<String>();
    write("tags.txt", &tags)?;
    let mut update = Command::new("git");
    git.configure_command(&mut update, &["update-ref", "--stdin"], false);
    update.stdin(fs::File::open(root.path().join("tags.txt")).map_err(|e| e.to_string())?);
    assert!(update.status().map_err(|e| e.to_string())?.success());
    selection.reference.clear();
    assert!(discover(&selection, &cancel).unwrap_err().contains("Too many Git branches"));
    selection.reference = "refs/heads/production".into();
    assert_eq!(discover(&selection, &cancel)?.libraries[0].folder, "second");

    // Building the second fixture is a new operation. The first fixture's deadline
    // can expire during the independent discovery, fetch and 4096-tag checks above.
    let git = Fetch { root: root.path(), cancel: &cancel, start: Instant::now() };
    // Repeat one subtree under long names to exceed 4 MiB without creating thousands of files.
    let raw_tree = |id: &str, prefix: &str, count: usize| -> Result<String, String> {
        let mut data = Vec::new();
        for i in 0..count {
            data.extend_from_slice(format!("40000 {prefix}{i:04}\0").as_bytes());
            for j in (0..40).step_by(2) {
                data.push(u8::from_str_radix(&id[j..j + 2], 16).map_err(|e| e.to_string())?);
            }
        }
        fs::write(root.path().join("tree.bin"), data).map_err(|e| e.to_string())?;
        let bytes = git.run(&["hash-object", "-w", "-t", "tree", "tree.bin"], 128)?;
        Ok(String::from_utf8_lossy(&bytes).trim().into())
    };
    let large = raw_tree(tree, &"x".repeat(160), 650)?;
    write("commit.txt", &format!("tree {large}\nauthor {author}\ncommitter {author}\n\nLarge fixture\n"))?;
    let large_commit = git.run(&["hash-object", "-w", "-t", "commit", "commit.txt"], 128)?;
    git.run(&["update-ref", &selection.reference, String::from_utf8_lossy(&large_commit).trim()], 1024)?;
    selection.folder = format!("{}0000/second", "x".repeat(160));
    let targeted = discover(&selection, &cancel)?;
    assert_eq!(targeted.libraries[0].folder, selection.folder);
    let (_, snapshot) = fetch(&root.path().join("cache"), selection.clone(), None, &cancel, |_| {})?;
    assert!(targeted.matches_snapshot(&snapshot));
    cancel.store(true, Ordering::Relaxed);
    assert!(discover(&selection, &cancel).is_err());
    Ok(())
}
