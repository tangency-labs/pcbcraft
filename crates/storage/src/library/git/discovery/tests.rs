use super::*;

#[cfg(target_os = "linux")]
fn peak_kib() -> Result<usize, String> {
    fs::read_to_string("/proc/self/status")
        .map_err(|e| e.to_string())?
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:")?.split_whitespace().next()?.parse().ok())
        .ok_or_else(|| "VmHWM unavailable".into())
}

#[test]
fn discovery_large_library_preview_peak_and_revision_choices() -> Result<(), String> {
    let root = tempfile::tempdir().map_err(|e| e.to_string())?;
    let cancel = AtomicBool::new(false);
    let git = Fetch { root: root.path(), cancel: &cancel, start: Instant::now() };
    git.run(&["init", "--quiet", "--template=", "--initial-branch=production"], 1024)?;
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
    #[cfg(target_os = "linux")]
    let before = peak_kib()?;
    let result = discover(&selection, &cancel)?;
    #[cfg(target_os = "linux")]
    {
        let after = peak_kib()?;
        eprintln!("Preview process peak RSS: {before} -> {after} KiB");
        assert!(after.saturating_sub(before) < 16 * 1024, "preview peak grew from {before} to {after} KiB");
    }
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
    cancel.store(true, Ordering::Relaxed);
    assert!(discover(&selection, &cancel).is_err());
    Ok(())
}
