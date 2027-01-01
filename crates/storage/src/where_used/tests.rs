use super::*;
use pcbcraft_engine::{
    ASSIGN_FOOTPRINT, PLACE_ASSIGNED_FOOTPRINT, PLACE_RESISTOR, Session,
    library::sources::Kind,
    persistence::{encode_documents, encode_packed},
};
use serde_json::{Value, json};

/// Command-generated synthetic projects, using the same bundled footprint revision. Placing
/// the first already-assigned footprint must not count twice.
fn fixture(name: &str, uses: i64) -> Session {
    let mut session = Session::default();
    session.apply("project.new", &json!({"name":name,"create_board":true})).unwrap();
    for i in 0..uses {
        session.apply(PLACE_RESISTOR, &json!({"x_nm":i*12_000_000,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let component = session.project().unwrap().components().last().unwrap().id();
        session
            .apply(
                ASSIGN_FOOTPRINT,
                &json!({"component":component,"library":"basic-components","definition":"resistor-0402",
            "definition_revision":4,"mapping":{"1":"2","2":"1"},"expected_revision":session.revision()}),
            )
            .unwrap();
        if i == 0 {
            session
                .apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":0,"y_nm":0,"expected_revision":session.revision()}))
                .unwrap();
        }
    }
    session
}

fn key() -> Key {
    Key { kind: Kind::Footprint, library: "basic-components".into(), id: "resistor-0402".into(), revision: 4 }
}

/// Functional cases use a fresh admission slot so test scheduling cannot affect the result.
fn search(query: Query, cancelled: impl Fn() -> bool) -> Result<Report, CommandError> {
    query.search_in(&Mutex::new(()), cancelled, |parent| fs::canonicalize(parent))
}

/// A full workspace still reaches both ends of the list, even across invalid and stale entries.
#[test]
fn registered_where_used_counts_shared_footprint_in_both_saved_projects() {
    let tmp = tempfile::tempdir().unwrap();
    let save = |name, uses| {
        let file = tmp.path().join(format!("{name}.pc"));
        fs::write(&file, encode_packed(fixture(name, uses).snapshot().unwrap()).unwrap()).unwrap();
        file.into_os_string().into_string().unwrap()
    };
    let mut paths = vec![save("Alpha", 2), "invalid".into(), save("Unrelated", 0)];
    paths.push(paths[0].clone());
    while paths.len() < MAX_REGISTERED_PROJECTS - 1 {
        paths.push(tmp.path().join(format!("missing-{}.pc", paths.len())).into_os_string().into_string().unwrap());
    }
    paths.push(save("Beta", 1));
    let report = search(Query::registered(key(), paths).unwrap(), || false).unwrap();
    assert_eq!(report.inputs.len(), MAX_REGISTERED_PROJECTS);
    assert_eq!(report.instance_count, 3);
    assert!(matches!(report.inputs[1].outcome, Outcome::Unreadable { .. }));
    assert!(matches!(report.inputs[3].outcome, Outcome::Duplicate { searched_input: 0 }));
    let counts: Vec<_> = report
        .inputs
        .iter()
        .filter_map(|input| match &input.outcome {
            Outcome::Searched { name, instance_count, instances, .. } => {
                assert_eq!(instances.len(), *instance_count);
                Some((name.as_str(), *instance_count))
            }
            _ => None,
        })
        .collect();
    assert_eq!(counts, [("Alpha", 2), ("Unrelated", 0), ("Beta", 1)]);
}

/// Discovery is repeated on each search and combines with picks and Recent without double counting.
#[test]
fn saved_where_used_rediscovers_revisions_and_keeps_partial_results() {
    use crate::tests::tree;
    use std::cell::Cell;
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let root = dir.to_str().unwrap().to_owned();
    let alpha = dir.join("Alpha.pc");
    let beta = dir.join("Beta");
    let broken = dir.join("broken.zip");
    let build = |name: &str, revision: u32| {
        let mut session = fixture(name, 0);
        let mut footprint: Value = serde_json::from_str(include_str!("../../../../examples/native-parts/footprints/resistor-0603.json")).unwrap();
        footprint["revision"] = json!(revision);
        let documents = json!({"library.json":include_str!("../../../../examples/native-parts/library.json"), "footprints/resistor-0603.json":footprint.to_string()});
        session.execute(pcbcraft_engine::library::sources::LOAD, &json!({"source":"demo","documents":documents})).unwrap();
        session.apply(PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
        let component = session.project().unwrap().components().next().unwrap().id();
        session.apply(ASSIGN_FOOTPRINT, &json!({"component":component,"library":"parts-demo","definition":"resistor-0603","definition_revision":revision,"mapping":{"1":"1","2":"2"},"expected_revision":session.revision()})).unwrap();
        session.snapshot().unwrap()
    };
    let item = Key { library: "parts-demo".into(), kind: Kind::Footprint, id: "resistor-0603".into(), revision: 1 };
    fs::write(&alpha, encode_packed(build("Alpha", 1)).unwrap()).unwrap();
    let desktop =
        || Query::desktop(item.clone(), vec![alpha.to_str().unwrap().into()], vec![alpha.to_str().unwrap().into()], vec![root.clone()]).unwrap();
    assert_eq!(search(desktop(), || false).unwrap().instance_count, 1);
    crate::save(&beta, None, &encode_documents(build("Beta", 2)).unwrap(), &mut |_| Ok(())).unwrap();
    fs::write(&broken, b"not a project").unwrap();
    let before = tree(dir);
    for all in [false, true] {
        let params = json!({"library":item.library,"definition":item.id,"kind":"footprint","definition_revision":1,"all_revisions":all,"project_paths":[alpha,beta,broken]});
        for query in [Query::from_params(&params).unwrap(), desktop().with_all_revisions(all)] {
            let report = search(query, || false).unwrap();
            assert!(report.incomplete && !report.cancelled);
            assert_eq!(report.instance_count, if all { 2 } else { 1 });
            assert!(report.inputs.iter().any(|row| matches!(row.outcome, Outcome::Unreadable { .. })));
            let rows: Vec<_> = report
                .inputs
                .iter()
                .filter_map(|row| match &row.outcome {
                    Outcome::Searched { boards, .. } => Some(boards),
                    _ => None,
                })
                .collect();
            assert_eq!(rows.len(), 2);
            assert_eq!(rows[0][0].revisions[0].revision, 1);
            if all {
                assert_eq!(rows[1][0].revisions[0].revision, 2);
                assert_eq!(rows[1][0].revisions[0].indices, [0]);
            } else {
                assert!(rows[1].is_empty());
            }
        }
    }
    let done = Cell::new(0);
    let report = Query::registered(item, vec![alpha.to_str().unwrap().into(), beta.to_str().unwrap().into()])
        .unwrap()
        .scan(
            &Mutex::new(()),
            || done.get() == 1,
            |path| fs::canonicalize(path),
            |n, total| {
                assert_eq!(total, 2);
                done.set(n);
            },
        )
        .unwrap();
    assert!(report.cancelled && report.incomplete);
    assert_eq!(report.instance_count, 1);
    assert!(matches!(report.inputs[1].outcome, Outcome::Skipped { .. }));
    assert_eq!(tree(dir), before);
}

/// Discovery must not turn a truncated or entirely unreadable collection into a clean zero.
#[test]
fn saved_where_used_marks_bounded_discovery_incomplete_without_editing_inputs() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for i in 0..=discovery::MAX_CANDIDATES {
        fs::write(root.join(format!("candidate-{i}.pc")), b"invalid archive").unwrap();
    }
    let before = crate::tests::tree(root);
    let query = Query::desktop(key(), vec![], vec![], vec![root.to_str().unwrap().into()]).unwrap();
    let report = search(query, || false).unwrap();
    assert!(report.incomplete && !report.cancelled);
    assert_eq!(report.instance_count, 0);
    assert_eq!(report.inputs.len(), 1 + discovery::MAX_CANDIDATES);
    assert!(matches!(&report.inputs[0].outcome, Outcome::Unreadable { reason } if reason.contains("Discovery limit")));
    assert!(report.inputs.iter().all(|input| matches!(input.outcome, Outcome::Unreadable { .. })));
    assert_eq!(before, crate::tests::tree(root));
}

/// Recent Projects can contain packed files with names outside the explicit archive picker.
#[test]
fn registered_where_used_recognizes_archives_by_encoding_like_desktop_open() {
    use crate::tests::tree;
    let tmp = tempfile::tempdir().unwrap();
    let packed = encode_packed(fixture("Alpha", 2).snapshot().unwrap()).unwrap();
    for name in [ENTRY_POINT, "Alpha.json"] {
        let file = tmp.path().join(name);
        fs::write(&file, &packed).unwrap();
        let (project, baseline) = crate::in_place::open(&file).unwrap();
        assert_eq!(baseline.encoding(), Encoding::Zip);
        let before = tree(tmp.path());
        let path = file.to_str().unwrap().to_owned();
        let registered = Query::registered(key(), vec![path.clone(), path.clone()]).unwrap();
        let report = search(registered, || false).unwrap();
        assert_eq!(report.instance_count, 2);
        assert!(matches!(&report.inputs[0].outcome, Outcome::Searched { name, instance_count: 2, .. } if name == project.name()));
        assert!(matches!(report.inputs[1].outcome, Outcome::Duplicate { searched_input: 0 }));
        let explicit = search(Query::new(key(), vec![path]).unwrap(), || false).unwrap();
        assert!(matches!(explicit.inputs[0].outcome, Outcome::Unreadable { .. }));
        assert_eq!(tree(tmp.path()), before);
        fs::remove_file(file).unwrap();
    }
}

/// The previous schematic layout and an archive can both be named project.pc. Only the
/// split entry shares a filesystem identity with its folder, even after a first-save migration.
#[test]
fn registered_where_used_distinguishes_previous_split_entries_from_archives() {
    use crate::tests::{project, tree};
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("old");
    let old = root.join("project.pc");
    let current = root.join(ENTRY_POINT);
    let archive = tmp.path().join("project.pc");
    let snapshot = project();
    fs::write(&archive, encode_packed(snapshot.clone()).unwrap()).unwrap();
    for (path, bytes) in encode_documents(snapshot).unwrap() {
        let file = root.join(if path == ENTRY_POINT { "project.pc" } else { &path });
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, bytes).unwrap();
    }
    let symbol = Key { kind: Kind::Symbol, library: "basic-components".into(), id: "resistor".into(), revision: 3 };
    let scan = |paths: &[&Path]| {
        let before = tree(tmp.path());
        let paths = paths.iter().map(|path| path.to_str().unwrap().to_owned()).collect();
        let report = search(Query::registered(symbol.clone(), paths).unwrap(), || false).unwrap();
        assert_eq!(tree(tmp.path()), before);
        report
    };
    for paths in [[&root, &old], [&old, &root]] {
        let report = scan(&[paths[0], paths[1], &archive]);
        assert_eq!(report.instance_count, 2);
        assert!(matches!(report.inputs[0].outcome, Outcome::Searched { instance_count: 1, .. }));
        assert!(matches!(report.inputs[1].outcome, Outcome::Duplicate { searched_input: 0 }));
        assert!(matches!(report.inputs[2].outcome, Outcome::Searched { instance_count: 1, .. }));
    }
    fs::copy(&old, &current).unwrap();
    let mixed = scan(&[&root, &old, &current]);
    assert!(mixed.inputs.iter().all(|input| matches!(input.outcome, Outcome::Unreadable { .. })));
    fs::remove_file(&old).unwrap();
    let migrated = scan(&[&old, &current, &root]);
    assert_eq!(migrated.instance_count, 1);
    assert!(matches!(migrated.inputs[0].outcome, Outcome::Searched { instance_count: 1, .. }));
    assert!(migrated.inputs[1..].iter().all(|input| matches!(input.outcome, Outcome::Duplicate { searched_input: 0 })));
    let explicit = Query::new(symbol, vec![old.to_str().unwrap().to_owned()]).unwrap();
    assert!(matches!(search(explicit, || false).unwrap().inputs[0].outcome, Outcome::Unreadable { .. }));
}

#[test]
fn registered_where_used_counts_the_selected_package_model_at_its_exact_revision() {
    let tmp = tempfile::tempdir().unwrap();
    let library = tmp.path().join("lib");
    let mut session = crate::model_storage_tests::embedded_project(&library, b"ISO-10303-21;\nEND-ISO-10303-21;\n");
    let component = session.project().unwrap().components().next().unwrap().id();
    session.apply(PLACE_ASSIGNED_FOOTPRINT, &json!({"component":component,"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let file = tmp.path().join("placed.pc");
    fs::write(&file, encode_packed(session.snapshot().unwrap()).unwrap()).unwrap();
    fs::remove_dir_all(library).unwrap();
    let count = |revision| {
        let model = Key { kind: Kind::Model, library: "parts-demo".into(), id: "resistor-body".into(), revision };
        let query = Query::registered(model, vec![file.to_str().unwrap().to_owned()]).unwrap();
        let report = search(query, || false).unwrap();
        assert!(matches!(report.inputs[0].outcome, Outcome::Searched { .. }));
        report.instance_count
    };
    assert_eq!(count(1), 1);
    assert_eq!(count(2), 0);
}

/// The two explicitly selected projects contribute 2 + 1 instances. Extra unrelated content,
/// a non-project parent, aliases, and pending recovery do not expand that set or mutate files.
#[test]
fn saved_where_used_rolls_up_exact_revisions_without_opening_or_writing_projects() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let first = fixture("Synthetic Alpha", 2);
    let second = fixture("Synthetic Beta", 1);
    let before = first.inspect();
    let first_snapshot = first.snapshot().unwrap();
    let docs = encode_documents(first_snapshot.clone()).unwrap();
    let folder = dir.join("alpha");
    crate::save(&folder, None, &docs, &mut |_| Ok(())).unwrap();
    let lock = dir.join(".alpha.pcbcraft-lock");
    fs::remove_file(&lock).unwrap();
    fs::write(folder.join("notes.txt"), "unrelated synthetic notes").unwrap();
    let unlisted_sheet = folder.join(format!("sheets/{}.json", first_snapshot.id()));
    assert!(!unlisted_sheet.exists());
    fs::write(&unlisted_sheet, "Not a registered sheet").unwrap();
    let archive = dir.join("beta.pc");
    let packed = encode_packed(second.snapshot().unwrap()).unwrap();
    fs::write(&archive, &packed).unwrap();
    let busy = dir.join("pending");
    crate::save(&busy, None, &docs, &mut |_| Ok(())).unwrap();
    fs::create_dir(busy.join(".pcbcraft-save")).unwrap();
    let empty = dir.join("empty.pc");
    fs::write(&empty, encode_packed(fixture("No Uses", 0).snapshot().unwrap()).unwrap()).unwrap();
    let paths: Vec<_> = [folder.clone(), archive.clone(), folder.join(ENTRY_POINT), dir.into(), dir.join("absent.pc"), busy.clone(), empty]
        .into_iter()
        .map(|p| p.into_os_string().into_string().unwrap())
        .collect();
    let query = || Query::new(key(), paths.clone()).unwrap();
    let output = serde_json::to_value(search(query(), || false).unwrap()).unwrap();
    assert_eq!(output["instance_count"], 3);
    assert_eq!(output["inputs"][0]["name"], "Synthetic Alpha");
    assert_eq!(output["inputs"][1]["name"], "Synthetic Beta");
    assert_eq!(output["inputs"][0]["instance_count"], 2);
    assert_eq!(output["inputs"][1]["instance_count"], 1);
    assert_eq!(output["inputs"][0]["instances"][0]["reference"], "R1");
    assert_eq!(output["inputs"][0]["instances"][0]["board"]["name"], first.project().unwrap().boards().next().unwrap().name());
    assert!(output["inputs"][0]["instances"][0]["board"]["footprint"].is_string());
    assert!(output["inputs"][0]["instances"][1]["board"]["footprint"].is_null());
    assert_eq!(output["inputs"][2], json!({"path":paths[2],"status":"duplicate","searched_input":0}));
    for index in [3, 4, 5] {
        assert_eq!(output["inputs"][index]["status"], "unreadable");
    }
    assert_eq!(output["inputs"][6]["status"], "searched");
    assert_eq!(output["inputs"][6]["instance_count"], 0);
    for (index, path) in paths.iter().enumerate() {
        assert_eq!(output["inputs"][index]["path"], json!(path));
    }
    let no_match = search(Query::new(Key { revision: 5, ..key() }, paths).unwrap(), || false).unwrap();
    assert_eq!(no_match.instance_count, 0);
    assert_eq!(first.inspect(), before);
    assert!(Arc::ptr_eq(&first_snapshot, &first.snapshot().unwrap()));
    assert!(!lock.exists());
    assert!(busy.join(".pcbcraft-save").is_dir());
    assert_eq!(fs::read(archive).unwrap(), packed);
    for (path, bytes) in &docs {
        assert_eq!(&fs::read(folder.join(path)).unwrap(), bytes, "{path}");
    }
    assert_eq!(fs::read(folder.join("notes.txt")).unwrap(), b"unrelated synthetic notes");
    assert_eq!(fs::read(unlisted_sheet).unwrap(), b"Not a registered sheet");

    #[cfg(unix)]
    {
        // A syntactically managed leaf pointing outside the project is reported unreadable.
        let managed = folder.join(docs.keys().find(|key| key.starts_with("sheets/")).unwrap());
        let outside = dir.join("outside.json");
        fs::rename(&managed, &outside).unwrap();
        std::os::unix::fs::symlink(&outside, &managed).unwrap();
        let path = folder.to_str().unwrap().to_owned();
        let report = search(Query::new(key(), vec![path]).unwrap(), || false).unwrap();
        assert!(matches!(&report.inputs[0].outcome, Outcome::Unreadable { .. }));
    }
}

/// One folder or archive under two spellings is searched and counted once. The hard-link
/// case runs on Windows as well as Unix, independent of case sensitivity or 8.3 name support.
#[test]
fn saved_where_used_counts_one_filesystem_object_once_across_spellings() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let docs = encode_documents(fixture("Synthetic Alias", 2).snapshot().unwrap()).unwrap();
    let folder = dir.join("Alpha");
    crate::save(&folder, None, &docs, &mut |_| Ok(())).unwrap();
    let archive = dir.join("beta.pc");
    fs::write(&archive, encode_packed(fixture("Synthetic Archive", 1).snapshot().unwrap()).unwrap()).unwrap();
    let text = |path: PathBuf| path.into_os_string().into_string().unwrap();
    let mut paths = vec![text(folder.clone()), text(archive.clone())];
    let mut duplicates = Vec::new();
    let folded = dir.join("alpha");
    if folded.join(ENTRY_POINT).is_file() {
        paths.push(text(folded.clone()));
        duplicates.push(0);
        paths.push(text(folded.join(ENTRY_POINT)));
        duplicates.push(0);
    }
    #[cfg(unix)]
    {
        let linked_parent = dir.join("linked-parent");
        std::os::unix::fs::symlink(dir, &linked_parent).unwrap();
        paths.push(text(linked_parent.join("Alpha")));
        duplicates.push(0);
    }
    #[cfg(any(unix, windows))]
    {
        let hard_link = dir.join("beta-copy-name.pc");
        fs::hard_link(&archive, &hard_link).unwrap();
        paths.push(text(hard_link));
        duplicates.push(1);
    }
    let report = search(Query::new(key(), paths.clone()).unwrap(), || false).unwrap();
    assert_eq!(report.instance_count, 3);
    assert!(matches!(report.inputs[0].outcome, Outcome::Searched { instance_count: 2, .. }));
    assert!(matches!(report.inputs[1].outcome, Outcome::Searched { instance_count: 1, .. }));
    assert_eq!(report.inputs.len(), 2 + duplicates.len());
    for (input, expected) in report.inputs[2..].iter().zip(duplicates) {
        assert!(matches!(input.outcome, Outcome::Duplicate { searched_input } if searched_input == expected), "{}", input.path);
    }
    for (input, path) in report.inputs.iter().zip(&paths) {
        assert_eq!(&input.path, path);
    }
    // Separate saved copies of one project UUID remain separate searched inputs.
    let copy = dir.join("copy");
    crate::save(&copy, None, &docs, &mut |_| Ok(())).unwrap();
    let report = search(Query::new(key(), vec![text(folder), text(copy)]).unwrap(), || false).unwrap();
    assert_eq!(report.instance_count, 4);
    assert!(report.inputs.iter().all(|input| matches!(input.outcome, Outcome::Searched { .. })));
}

/// Direct UNC selections are refused by name before any I/O.
#[cfg(windows)]
#[test]
fn saved_where_used_refuses_network_paths_with_a_dedicated_message() {
    for path in [r"\\synthetic-server\share\project", r"\\?\UNC\synthetic-server\share\project.pc"] {
        let error = Query::new(key(), vec![path.into()]).unwrap_err();
        assert!(matches!(&error, CommandError::InvalidParams(message) if message == NETWORK_REFUSAL), "{error:?}");
    }
    assert!(network_path(Path::new(r"\\synthetic-server\share")));
    assert!(!network_path(Path::new(r"C:\synthetic\project")));
}

/// Model what the OS might return for a mapped drive, without accessing a share or drive.
#[cfg(windows)]
#[test]
fn mapped_drive_is_unreadable_if_resolution_returns_unc() {
    let path = r"Z:\synthetic\project.pc";
    let query = || Query::new(key(), vec![path.into()]).unwrap();
    let report = query()
        .search_in(
            &Mutex::new(()),
            || false,
            |parent| {
                assert_eq!(parent, Path::new(r"Z:\synthetic"));
                Ok(PathBuf::from(r"\\?\UNC\synthetic-server\share\synthetic"))
            },
        )
        .unwrap();
    assert_eq!(report.instance_count, 0);
    assert_eq!(report.inputs[0].path, path);
    assert!(matches!(&report.inputs[0].outcome, Outcome::Unreadable { reason } if reason == NETWORK_REFUSAL));

    let report = query().search_in(&Mutex::new(()), || false, |_| Err(io::Error::other("synthetic resolution failed"))).unwrap();
    assert!(matches!(&report.inputs[0].outcome, Outcome::Unreadable { reason } if reason == "synthetic resolution failed"));
}

/// Busy and canceled scans return before even resolving the first selected input.
#[test]
fn saved_where_used_refuses_busy_or_canceled_scans_before_resolution() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("synthetic.pc").into_os_string().into_string().unwrap();
    let query = || Query::new(key(), vec![path.clone()]).unwrap();
    let slot = Mutex::new(());
    let occupied = slot.lock().unwrap();
    let busy = query().search_in(&slot, || false, |_| panic!("busy query resolved a path"));
    assert!(matches!(busy, Err(CommandError::Unavailable(message)) if message.contains("already running")));
    drop(occupied);
    let canceled = query().search_in(&slot, || true, |_| panic!("canceled query resolved a path"));
    assert!(matches!(canceled, Err(CommandError::Unavailable(message)) if message.contains("was canceled")));
}

/// The saved reader uses the captured folder and file, not a later occupant of either name.
#[cfg(unix)]
#[test]
fn saved_target_reads_the_object_it_identified_after_a_rename() {
    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let original = fixture("Original", 1).snapshot().unwrap();
    let replacement = fixture("Replacement", 0).snapshot().unwrap();
    let folder = dir.join("selected");
    crate::save(&folder, None, &encode_documents(original.clone()).unwrap(), &mut |_| Ok(())).unwrap();
    let archive = dir.join("selected.pc");
    fs::write(&archive, encode_packed(original).unwrap()).unwrap();

    let bind = |path: &Path| target(path, false, |parent| fs::canonicalize(parent)).unwrap();
    let captured_folder = bind(&folder.join(ENTRY_POINT));
    let captured_archive = bind(&archive);
    let folder_id = captured_folder.identity().unwrap();
    let archive_id = captured_archive.identity().unwrap();
    fs::rename(&folder, dir.join("moved")).unwrap();
    fs::rename(&archive, dir.join("moved.pc")).unwrap();
    crate::save(&folder, None, &encode_documents(replacement.clone()).unwrap(), &mut |_| Ok(())).unwrap();
    fs::write(&archive, encode_packed(replacement).unwrap()).unwrap();
    assert_ne!(bind(&folder).identity().unwrap(), folder_id);
    assert_ne!(bind(&archive).identity().unwrap(), archive_id);
    assert_eq!(captured_folder.read().unwrap().name(), "Original");
    assert_eq!(captured_archive.read().unwrap().name(), "Original");
}

/// Invalid selections are refused before I/O, not interpreted as open project or current folder.
#[test]
fn saved_where_used_validates_all_paths_and_exact_key_before_reading() {
    let mut params = json!({"library":"basic-components","kind":"footprint","definition":"resistor-0402","definition_revision":4});
    assert!(matches!(Query::from_params(&params), Err(CommandError::InvalidParams(message)) if message == "Missing project_paths"));
    for paths in [
        Value::Null,
        json!([]),
        json!(["relative.pc"]),
        json!(["a\u{0000}b"]),
        json!(vec!["a"; MAX_PROJECT_PATHS + 1]),
        json!(["a".repeat(MAX_PATH_BYTES + 1)]),
    ] {
        params["project_paths"] = paths;
        assert!(matches!(Query::from_params(&params), Err(CommandError::InvalidParams(_))));
    }
}

/// Newer split project headers fail with the versioned refusal before reading any sheet files,
/// even when the newer format introduces unknown fields.
#[test]
fn saved_where_used_refuses_newer_format_split_project_with_unknown_field() {
    let tmp = tempfile::tempdir().unwrap();
    let folder = tmp.path().join("newer-split");
    let docs = encode_documents(fixture("Newer Split", 1).snapshot().unwrap()).unwrap();
    crate::save(&folder, None, &docs, &mut |_| Ok(())).unwrap();
    let mut entry: Value = serde_json::from_slice(&docs[ENTRY_POINT]).unwrap();
    entry["format"] = json!("pcbcraft-project/999");
    entry["future_field"] = json!(true);
    let bytes = serde_json::to_vec(&entry).unwrap();
    fs::write(folder.join(ENTRY_POINT), &bytes).unwrap();
    // Remove registered sheets so only an early header check can return the newer-format refusal.
    for path in docs.keys().filter(|path| path.starts_with("sheets/")) {
        fs::remove_file(folder.join(path)).unwrap();
    }

    let direct = pcbcraft_engine::persistence::project_sheet_paths(&bytes).unwrap_err();
    assert!(direct.contains("saved by a newer PCBCraft") && direct.contains("pcbcraft-project/999"), "{direct}");

    let path = folder.into_os_string().into_string().unwrap();
    let report = search(Query::new(key(), vec![path]).unwrap(), || false).unwrap();
    assert_eq!(report.instance_count, 0);
    assert!(
        matches!(
            &report.inputs[0].outcome,
            Outcome::Unreadable { reason } if reason.contains("saved by a newer PCBCraft") && reason.contains("pcbcraft-project/999")
        ),
        "{:?}",
        report.inputs[0].outcome
    );
}

/// A saved split-folder project carrying a packaged footprint asset decodes and reports exact
/// instance counts, while keeping asset reads handle-bound and ignoring unrelated files in `assets/`.
#[test]
fn saved_where_used_searches_split_folder_with_packaged_footprint_asset() {
    use sha2::{Digest, Sha256};

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut docs = encode_documents(fixture("Packaged Asset Project", 2).snapshot().unwrap()).unwrap();
    let payload = b"synthetic packaged footprint asset bytes";
    let digest = format!("{:x}", Sha256::digest(payload));
    let asset_path = format!("assets/{digest}");
    let footprint_path = "library/footprints/basic-components/resistor-0402.r4.json";
    let mut footprint: Value = serde_json::from_slice(&docs[footprint_path]).unwrap();
    footprint["format"] = json!("pcbcraft-footprint/21");
    footprint["assets"] = json!([{
        "id": "drawing",
        "sha256": digest,
        "media_type": "image/png",
        "storage": "packaged",
        "path": asset_path,
    }]);
    docs.insert(footprint_path.to_owned(), serde_json::to_vec(&footprint).unwrap());
    docs.insert(asset_path.clone(), payload.to_vec());

    let folder = dir.join("packaged-split");
    crate::save(&folder, None, &docs, &mut |_| Ok(())).unwrap();
    fs::write(folder.join("assets/unrelated.txt"), b"ignored").unwrap();
    let archive = dir.join("packaged.pc");
    fs::write(&archive, encode_packed(decode_documents(&docs).unwrap()).unwrap()).unwrap();

    let paths: Vec<_> = [folder.clone(), archive].into_iter().map(|p| p.into_os_string().into_string().unwrap()).collect();
    let report = search(Query::new(key(), paths).unwrap(), || false).unwrap();
    assert_eq!(report.instance_count, 4);
    assert!(
        matches!(&report.inputs[0].outcome, Outcome::Searched { name, instance_count: 2, .. } if name == "Packaged Asset Project"),
        "{:?}",
        report.inputs[0].outcome
    );
    assert!(
        matches!(&report.inputs[1].outcome, Outcome::Searched { name, instance_count: 2, .. } if name == "Packaged Asset Project"),
        "{:?}",
        report.inputs[1].outcome
    );

    #[cfg(unix)]
    {
        // A symlink inside `assets/` is refused rather than followed.
        let managed = folder.join(&asset_path);
        let outside = dir.join("outside-asset");
        fs::rename(&managed, &outside).unwrap();
        std::os::unix::fs::symlink(&outside, &managed).unwrap();
        let path = folder.clone().into_os_string().into_string().unwrap();
        let report = search(Query::new(key(), vec![path]).unwrap(), || false).unwrap();
        assert!(matches!(&report.inputs[0].outcome, Outcome::Unreadable { .. }), "{:?}", report.inputs[0].outcome);
    }

    // Removing the packaged asset makes the project unreadable (confirming `assets/` was required).
    fs::remove_file(folder.join(&asset_path)).unwrap();
    let path = folder.into_os_string().into_string().unwrap();
    let report = search(Query::new(key(), vec![path]).unwrap(), || false).unwrap();
    assert!(
        matches!(&report.inputs[0].outcome, Outcome::Unreadable { reason } if reason.contains("missing or mismatched packaged footprint asset")),
        "{:?}",
        report.inputs[0].outcome
    );
}

/// A saved split-folder project with an assembly variant (project/69) reads its direct
/// `variants/` documents through the held folder, skips user files and subfolders there, and
/// reports a registered variant document that is missing as unreadable.
#[test]
fn saved_where_used_searches_split_folder_with_assembly_variant() {
    use pcbcraft_engine::{CREATE_VARIANT, persistence::VARIANT_PROJECT_FORMAT};

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let mut session = fixture("Variant Project", 2);
    let id = "00000000-0000-0000-0000-000000000069";
    session.apply(CREATE_VARIANT, &json!({"variant":id,"name":"Lite","expected_revision":session.revision()})).unwrap();
    let docs = encode_documents(session.snapshot().unwrap()).unwrap();
    let entry: Value = serde_json::from_slice(&docs[ENTRY_POINT]).unwrap();
    assert_eq!(entry["format"], VARIANT_PROJECT_FORMAT);
    let variant_path = format!("variants/{id}.json");
    assert!(docs.contains_key(&variant_path));

    let folder = dir.join("variant-split");
    crate::save(&folder, None, &docs, &mut |_| Ok(())).unwrap();
    fs::write(folder.join("variants/notes.txt"), b"unrelated user notes").unwrap();
    fs::create_dir_all(folder.join("variants/boards")).unwrap();
    fs::write(folder.join("variants/boards/outline.json"), b"not a variant document").unwrap();
    // A subfolder is skipped even when its name looks like a variant document.
    let lookalike = folder.join("variants/00000000-0000-0000-0000-000000000070.json");
    fs::create_dir(&lookalike).unwrap();
    fs::write(lookalike.join("notes.txt"), b"unrelated user notes").unwrap();

    let path = folder.clone().into_os_string().into_string().unwrap();
    let report = search(Query::new(key(), vec![path.clone()]).unwrap(), || false).unwrap();
    assert_eq!(report.instance_count, 2);
    assert!(
        matches!(&report.inputs[0].outcome, Outcome::Searched { name, instance_count: 2, .. } if name == "Variant Project"),
        "{:?}",
        report.inputs[0].outcome
    );

    // Neither an absent registered document nor a subfolder in its place counts as present.
    fs::remove_file(folder.join(&variant_path)).unwrap();
    for replaced_by_folder in [false, true] {
        if replaced_by_folder {
            fs::create_dir(folder.join(&variant_path)).unwrap();
        }
        let report = search(Query::new(key(), vec![path.clone()]).unwrap(), || false).unwrap();
        assert!(
            matches!(&report.inputs[0].outcome, Outcome::Unreadable { reason } if reason.contains("missing assembly variant document")),
            "{:?}",
            report.inputs[0].outcome
        );
    }

    #[cfg(unix)]
    {
        // A link to a folder is refused, not skipped as if it were a subfolder.
        fs::remove_dir(folder.join(&variant_path)).unwrap();
        fs::write(folder.join(&variant_path), &docs[&variant_path]).unwrap();
        fs::remove_dir_all(&lookalike).unwrap();
        std::os::unix::fs::symlink(folder.join("variants/boards"), &lookalike).unwrap();
        let report = search(Query::new(key(), vec![path]).unwrap(), || false).unwrap();
        assert!(matches!(&report.inputs[0].outcome, Outcome::Unreadable { .. }), "{:?}", report.inputs[0].outcome);
    }
}

/// Saved where-used must never run edit-time semantic migration (such as converting retired power
/// labels into `power/vcc r1` symbols): legacy files needing semantic migration are reported
/// unreadable and incomplete while valid neighbors survive and original bytes stay unchanged.
#[test]
fn saved_where_used_refuses_retired_power_markers_without_migrating() {
    use pcbcraft_engine::persistence::{decode, decode_packed, encode_packed_documents};

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    let neighbor_file = dir.join("valid-neighbor.pc");
    fs::write(&neighbor_file, encode_packed(fixture("Valid Neighbor", 2).snapshot().unwrap()).unwrap()).unwrap();

    for (style, definition) in [("power", "vcc"), ("power_bar", "vcc-bar"), ("ground", "gnd")] {
        let mut session = Session::default();
        session.open_snapshot(decode(include_bytes!("../../../app/tests/fixtures/two-resistors.pc")).unwrap());
        let resistor = session.project().unwrap().symbols()[0].clone();
        let at = resistor.pins()[0];
        session
            .apply(
                pcbcraft_engine::net_labels::ADD,
                &json!({"name":"SUPPLY","style":"global","x_nm":at.x_nm,"y_nm":at.y_nm,"rotation":90,"expected_revision":session.revision()}),
            )
            .unwrap();
        let marker = session.project().unwrap().net_labels()[0].id;
        let mut old = encode_documents(session.snapshot().unwrap()).unwrap();
        // Like the previous-entry migration fixture, use the pre-registry vocabulary.
        // Persistent net records cannot coexist with a retired marker or its old wire endpoint.
        let mut entry: Value = serde_json::from_slice(&old[ENTRY_POINT]).unwrap();
        entry["format"] = json!("pcbcraft-project/16");
        old.insert(ENTRY_POINT.into(), serde_json::to_vec(&entry).unwrap());
        let instances = session.project().unwrap().instances_document_path().unwrap();
        let mut records: Value = serde_json::from_slice(&old[&instances]).unwrap();
        records["format"] = json!("pcbcraft-instances/1");
        records.as_object_mut().unwrap().remove("net_registry");
        old.insert(instances, serde_json::to_vec(&records).unwrap());
        let sheet_path = format!("sheets/{}.json", session.project().unwrap().sheet_target().id());
        let mut sheet: Value = serde_json::from_slice(&old[&sheet_path]).unwrap();
        sheet["net_labels"][0]["style"] = json!(style);
        sheet["wires"][0]["from"] = json!({"net_label":marker});
        old.insert(sheet_path, serde_json::to_vec(&sheet).unwrap());

        let package = encode_packed_documents(old.clone()).unwrap();
        // Prove the fixture really triggers edit-time migration under ordinary open.
        let migrated = decode_packed(&package).unwrap();
        let symbols = migrated.project.symbols();
        assert!(symbols.iter().any(|s| s.definition.library == "power" && s.definition.id == definition && s.definition.revision() == 1));

        let case_dir = dir.join(style);
        let split_dir = case_dir.join("retired-split");
        for (relative, bytes) in &old {
            let dest = split_dir.join(relative);
            fs::create_dir_all(dest.parent().unwrap()).unwrap();
            fs::write(dest, bytes).unwrap();
        }
        let packed_file = case_dir.join("retired-packed.pc");
        fs::write(&packed_file, &package).unwrap();

        let before = crate::tests::tree(&case_dir);
        let paths: Vec<_> = [split_dir, packed_file, neighbor_file.clone()].into_iter().map(|p| p.into_os_string().into_string().unwrap()).collect();

        let power_item = Key { kind: Kind::Symbol, library: "power".into(), id: definition.into(), revision: 1 };
        for all in [false, true] {
            let report = search(Query::new(power_item.clone(), paths.clone()).unwrap().with_all_revisions(all), || false).unwrap();
            assert!(report.incomplete && !report.cancelled);
            assert_eq!(report.instance_count, 0, "retired {style} marker must not synthesize power/{definition} r1 uses");
            assert!(matches!(report.inputs[0].outcome, Outcome::Unreadable { .. }), "{:?}", report.inputs[0].outcome);
            assert!(matches!(report.inputs[1].outcome, Outcome::Unreadable { .. }), "{:?}", report.inputs[1].outcome);
            assert!(
                matches!(&report.inputs[2].outcome, Outcome::Searched { name, instance_count: 0, .. } if name == "Valid Neighbor"),
                "{:?}",
                report.inputs[2].outcome
            );
        }

        let neighbor_report = search(Query::new(key(), paths).unwrap(), || false).unwrap();
        assert!(neighbor_report.incomplete && !neighbor_report.cancelled);
        assert_eq!(neighbor_report.instance_count, 2);
        assert!(matches!(neighbor_report.inputs[0].outcome, Outcome::Unreadable { .. }));
        assert!(matches!(neighbor_report.inputs[1].outcome, Outcome::Unreadable { .. }));
        assert!(matches!(&neighbor_report.inputs[2].outcome, Outcome::Searched { name, instance_count: 2, .. } if name == "Valid Neighbor"));
        assert_eq!(crate::tests::tree(&case_dir), before);
    }
}

/// Split projects that own `comments/` validate their direct managed comment documents through
/// the held folder (with no-link enforcement), ignore user files/subfolders there, refuse corrupt
/// owned comments even on a zero-use query, and ignore unowned lookalike `comments/` files.
#[test]
fn saved_where_used_validates_owned_review_comments_in_split_folders() {
    use pcbcraft_engine::persistence::project_owns_comments;

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();

    let mut session = fixture("Commented Project", 2);
    let reply = session
        .execute(
            pcbcraft_engine::review_comments::ADD,
            &json!({"text":"Check clearances","author":"Reviewer","at":{"x_nm":1_000_000,"y_nm":2_000_000},"expected_revision":session.revision()}),
        )
        .unwrap();
    let comment_id = reply["comment"].as_str().unwrap().to_owned();
    let comment_rel = format!("comments/{comment_id}.json");
    let docs = encode_documents(session.snapshot().unwrap()).unwrap();
    assert!(project_owns_comments(&docs[ENTRY_POINT]));
    assert!(docs.contains_key(&comment_rel));

    let owned_dir = dir.join("owned-comments");
    crate::save(&owned_dir, None, &docs, &mut |_| Ok(())).unwrap();
    fs::write(owned_dir.join("comments/notes.txt"), b"unrelated user notes").unwrap();
    fs::create_dir_all(owned_dir.join("comments/extra")).unwrap();
    fs::write(owned_dir.join("comments/extra/sub.json"), b"not a comment document").unwrap();
    // A subfolder is skipped even when its name looks like a comment document.
    fs::create_dir(owned_dir.join("comments/00000000-0000-0000-0000-000000000070.json")).unwrap();

    let owned_path = owned_dir.clone().into_os_string().into_string().unwrap();
    let unused_key = Key { kind: Kind::Symbol, library: "power".into(), id: "vcc".into(), revision: 1 };

    let used = search(Query::new(key(), vec![owned_path.clone()]).unwrap(), || false).unwrap();
    assert!(!used.incomplete && used.instance_count == 2);
    assert!(matches!(&used.inputs[0].outcome, Outcome::Searched { name, instance_count: 2, .. } if name == "Commented Project"));

    let zero = search(Query::new(unused_key.clone(), vec![owned_path.clone()]).unwrap(), || false).unwrap();
    assert!(!zero.incomplete && zero.instance_count == 0);
    assert!(matches!(&zero.inputs[0].outcome, Outcome::Searched { name, instance_count: 0, .. } if name == "Commented Project"));

    // Corrupting an owned comment must mark even a zero-use search Unreadable and Incomplete.
    fs::write(owned_dir.join(&comment_rel), b"{corrupt comment json").unwrap();
    let corrupt_zero = search(Query::new(unused_key.clone(), vec![owned_path.clone()]).unwrap(), || false).unwrap();
    assert!(corrupt_zero.incomplete, "corrupt owned comment must not report Complete");
    assert_eq!(corrupt_zero.instance_count, 0);
    assert!(matches!(&corrupt_zero.inputs[0].outcome, Outcome::Unreadable { .. }), "{:?}", corrupt_zero.inputs[0].outcome);

    #[cfg(unix)]
    {
        // A symlink inside owned `comments/` is refused rather than followed.
        let outside = dir.join("outside-comment.json");
        fs::write(&outside, &docs[&comment_rel]).unwrap();
        let managed = owned_dir.join(&comment_rel);
        fs::remove_file(&managed).unwrap();
        std::os::unix::fs::symlink(&outside, &managed).unwrap();
        let linked = search(Query::new(unused_key.clone(), vec![owned_path]).unwrap(), || false).unwrap();
        assert!(linked.incomplete);
        assert!(matches!(&linked.inputs[0].outcome, Outcome::Unreadable { .. }), "{:?}", linked.inputs[0].outcome);
    }

    // Unowned lookalike `comments/<uuid>.json` in an older project without comment ownership is ignored.
    let unowned_docs = encode_documents(fixture("Unowned Comments", 1).snapshot().unwrap()).unwrap();
    assert!(!project_owns_comments(&unowned_docs[ENTRY_POINT]));
    let unowned_dir = dir.join("unowned-comments");
    crate::save(&unowned_dir, None, &unowned_docs, &mut |_| Ok(())).unwrap();
    fs::create_dir_all(unowned_dir.join("comments")).unwrap();
    fs::write(unowned_dir.join(&comment_rel), b"{lookalike user file, not valid json").unwrap();
    let unowned_path = unowned_dir.into_os_string().into_string().unwrap();
    let unowned_report = search(Query::new(key(), vec![unowned_path.clone()]).unwrap(), || false).unwrap();
    assert!(!unowned_report.incomplete && unowned_report.instance_count == 1);
    assert!(matches!(&unowned_report.inputs[0].outcome, Outcome::Searched { name, instance_count: 1, .. } if name == "Unowned Comments"));
    let unowned_zero = search(Query::new(unused_key, vec![unowned_path]).unwrap(), || false).unwrap();
    assert!(!unowned_zero.incomplete && unowned_zero.instance_count == 0);
}
