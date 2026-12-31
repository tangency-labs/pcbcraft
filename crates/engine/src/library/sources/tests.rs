use super::*;
use crate::persistence::{decode_documents, encode_documents};

const SYMBOL: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../libraries/basic-components/symbols/resistor-v2.json"));
const FOOTPRINT: &str = include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../libraries/basic-components/footprints/resistor-0603.json"));

/// Original project-owned definitions with a distinct native library identity and retained license.
fn documents() -> Documents {
    let mut footprint: Value = serde_json::from_str(FOOTPRINT).unwrap();
    footprint["library"] = json!("local-demo");
    BTreeMap::from([
        (
            "library.json".into(),
            json!({"format":"pcbcraft-library/1","id":"local-demo","name":"Local demo","license":"MIT OR Apache-2.0"}).to_string(),
        ),
        ("symbols/resistor.json".into(), SYMBOL.into()),
        ("footprints/resistor.json".into(), footprint.to_string()),
    ])
}

fn resistor_documents() -> Documents {
    Documents::from([
        ("library.json".into(), include_str!("../../../../../examples/native-parts/library.json").into()),
        ("symbols/resistor.json".into(), include_str!("../../../../../examples/native-parts/symbols/resistor.json").into()),
        ("footprints/resistor-0603.json".into(), include_str!("../../../../../examples/native-parts/footprints/resistor-0603.json").into()),
        ("categories/resistor.json".into(), include_str!("../../../../../examples/native-parts/categories/resistor.json").into()),
        ("parts/resistor.json".into(), include_str!("../../../../../examples/native-parts/parts/resistor.json").into()),
    ])
}

/// Local errors stop resolution before the later, footprint-dependent package loop can yield.
#[test]
fn cooperative_part_validation_meters_packages_and_maps_before_resolving_footprints() {
    use std::{
        future::Future,
        task::{Context, Poll, Waker},
    };

    let docs = resistor_documents();
    let mut session = Session::default();
    session.install_library_source("demo", Arc::new(NativeSource::load(&docs).unwrap())).unwrap();
    let catalog = session.libraries();
    let check = |part: PartDefinition, reason: &str, minimum: usize| {
        let part = Arc::new(part);
        let expected = catalog.validate_part(part.clone()).unwrap_err();
        assert!(expected.contains(reason), "{expected}");
        let meter = WorkMeter::default();
        let mut future = std::pin::pin!(catalog.validate_part_cooperative(part, &meter));
        let mut cx = Context::from_waker(Waker::noop());
        let mut yields = 0;
        loop {
            meter.set_budget(1);
            match future.as_mut().poll(&mut cx) {
                Poll::Pending => yields += 1,
                Poll::Ready(Err(error)) => {
                    assert_eq!(error, expected);
                    assert!(yields >= minimum, "only {yields} yields before {error}");
                    break;
                }
                Poll::Ready(Ok(_)) => panic!("expected {expected}"),
            }
        }
    };

    let mut part = PartDefinition::read(&docs["parts/resistor.json"]).unwrap();
    let mut package = part.packages["0603"].clone();
    // Even a single long row must yield before the duplicate at its end.
    let pads = part.packages.get_mut("0603").unwrap().mapping.get_mut("1").unwrap();
    *pads = (1..=1023).map(|i| i.to_string()).collect();
    pads.push("1".into());
    check(part.clone(), "mapped more than once", 32);

    // Empty maps do no pad work, so only per-package charges can account for this pass.
    part.format = crate::library::parts::PART_FORMAT.into();
    part.symbol = None;
    package.mapping.clear();
    part.packages = (0..64).map(|i| (format!("pkg-{i:02}"), package.clone())).collect();
    part.packages.get_mut("pkg-63").unwrap().unconnected_pads.push("1".into());
    check(part, "without a symbol", 64);
}

fn git(docs: Documents) -> Arc<NativeSource> {
    let mut source = NativeSource::load(&docs).unwrap();
    source.set_git_origin(GitOrigin {
        origin: "https://example.invalid/resistors.git".into(),
        commit: "a".repeat(40),
        folder: "native".into(),
        snapshot_sha256: "b".repeat(64),
    });
    Arc::new(source)
}

thread_local! {
    pub(super) static STRUCTURAL_EVALUATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The 128 variants share two structural evaluations per catalog, not placement
/// cache entries. Cache broken roots too, but still reject a variant's bad package.
#[test]
fn git_validation_resolves_each_exact_part_once_per_catalog_pass() {
    let mut docs = resistor_documents();
    let symbols = Documents::from([
        ("library.json".into(), docs["library.json"].clone()),
        ("symbols/resistor.json".into(), docs.remove("symbols/resistor.json").unwrap()),
    ]);
    let mut second: Value = serde_json::from_str(&docs["parts/resistor.json"]).unwrap();
    second["revision"] = json!(2);
    docs.insert("parts/resistor-v2.json".into(), second.to_string());
    let mut record = ManufacturerPart::read(include_str!("../../../../../examples/native-parts/manufacturer-parts/test-resistor-100m.json")).unwrap();
    for i in 0..128 {
        record.id = format!("variant-{i}");
        record.mpn = format!("TEST-{i}");
        record.part.revision = 1 + i % 2;
        docs.insert(format!("manufacturer-parts/{}.json", record.id), record.encode().unwrap());
    }
    let source = git(docs.clone());
    assert!(source.problems().is_empty(), "{:?}", source.problems());
    assert_eq!(source.items().iter().filter_map(Item::manufacturer_part).count(), 128);
    let mut live = Catalog::default();
    live.install("symbols", git(symbols)).unwrap();
    STRUCTURAL_EVALUATIONS.set(0);
    live.install("parts", source).unwrap();
    assert_eq!(STRUCTURAL_EVALUATIONS.replace(0), 2);
    assert!(!live.part_is_cached(&record.part), "structural validation cannot authorize placement");

    let mut candidate = live.clone();
    live.check_git_consumers("", &candidate).unwrap();
    assert_eq!(STRUCTURAL_EVALUATIONS.replace(0), 4, "two revisions each on live and staged catalogs");
    candidate.mark_unavailable("symbols");
    assert!(live.check_git_consumers("", &candidate).unwrap_err().to_string().contains("Symbol"));
    STRUCTURAL_EVALUATIONS.set(0);
    candidate.check_git_consumers("", &live).unwrap();
    assert_eq!(STRUCTURAL_EVALUATIONS.replace(0), 2, "broken roots are cached and do not prevent repairs");

    // A cached generic part must not excuse an invalid package on a later orderable variant.
    record.id = "zzz-invalid".into();
    record.package = "absent".into();
    docs.insert("manufacturer-parts/zzz-invalid.json".into(), record.encode().unwrap());
    let mut invalid = live.clone();
    let error = invalid.install("parts", git(docs)).unwrap_err().to_string();
    assert!(error.contains("declared package variant"), "{error}");
}

/// Two four-record reviews fill the test budget even after disconnect. Replacing
/// one fits; a third must fail without evicting the first review's provider checks.
#[test]
fn part_fetch_review_limit_survives_disconnects_and_counts_replacements_once() {
    let mut session = Session::default();
    // Two reviews of four records apiece (part, category, footprint and symbol).
    Arc::make_mut(&mut session.libraries).review_record_limit = Some(8);
    let mut parts = resistor_documents();
    let symbols = Documents::from([
        ("library.json".into(), parts["library.json"].clone()),
        ("symbols/resistor.json".into(), parts.remove("symbols/resistor.json").unwrap()),
    ]);
    let preview = |session: &Session, revision: u32| {
        let mut docs = parts.clone();
        let mut part: Value = serde_json::from_str(&docs["parts/resistor.json"]).unwrap();
        part["revision"] = json!(revision);
        docs.insert("parts/resistor.json".into(), part.to_string());
        session.begin_part_fetch().preview(BTreeMap::from([("parts".into(), git(docs)), ("symbols".into(), git(symbols.clone()))])).unwrap()
    };
    for revision in [1, 2, 1] {
        let offer = preview(&session, revision);
        let key = offer.parts()[0].clone();
        session.accept_part_fetch(offer, &key).unwrap();
        for id in ["parts", "symbols"] {
            session.execute(REMOVE, &json!({"source":id})).unwrap();
        }
        assert!(session.libraries().placement_parts("parts-demo").is_empty());
    }
    let before = session.libraries.clone();
    let offer = preview(&session, 3);
    let key = offer.parts()[0].clone();
    assert!(session.accept_part_fetch(offer, &key).unwrap_err().contains("at most 8"));
    assert!(Arc::ptr_eq(&before, &session.libraries));
    assert_eq!(session.libraries().fetched_parts.len(), 2);

    // Refusing a new review must not evict the first one or permit an identical folder
    // to substitute for its missing Git symbol on reconnect.
    session.install_library_source("symbols", git(symbols.clone())).unwrap();
    session.install_library_source("parts", git(parts)).unwrap();
    let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    assert!(session.libraries().resolve_part(&reference).unwrap().reviewed_digest.is_some());
    session.execute(REMOVE, &json!({"source":"symbols"})).unwrap();
    assert!(session.libraries().resolve_part(&reference).is_err());
    session.install_library_source("folder", Arc::new(NativeSource::load(&symbols).unwrap())).unwrap();
    assert!(session.libraries().resolve_part(&reference).unwrap_err().contains("reviewed Git source"));
    assert!(session.libraries().placement_parts("parts-demo").is_empty());
}

/// With one work unit per poll, cooperative resolution must cache the same reviewed
/// digest as synchronous resolution and reject an identical but unreviewed symbol source.
#[test]
fn resolve_part_cooperative_enforces_reviewed_closure_and_caches_digest() {
    use std::{
        future::Future,
        task::{Context, Poll, Waker},
    };
    let resolve_coop = |catalog: &Catalog, reference: &Reference| -> Result<ResolvedPart, String> {
        let meter = WorkMeter::default();
        let mut future = std::pin::pin!(catalog.resolve_part_cooperative(reference, &meter));
        let mut cx = Context::from_waker(Waker::noop());
        loop {
            meter.set_budget(1);
            match future.as_mut().poll(&mut cx) {
                Poll::Pending => continue,
                Poll::Ready(result) => return result.cloned(),
            }
        }
    };

    let mut session = Session::default();
    let mut parts = resistor_documents();
    let symbols = Documents::from([
        ("library.json".into(), parts["library.json"].clone()),
        ("symbols/resistor.json".into(), parts.remove("symbols/resistor.json").unwrap()),
    ]);
    let providers = BTreeMap::from([("parts".into(), git(parts)), ("symbols".into(), git(symbols.clone()))]);
    let offer = session.begin_part_fetch().preview(providers).unwrap();
    let key = offer.parts()[0].clone();
    session.accept_part_fetch(offer, &key).unwrap();

    let reference = Reference { library: "parts-demo".into(), id: "resistor".into(), revision: 1 };
    let cold_sync = session.libraries().clone();
    assert!(!session.libraries().part_is_cached(&reference));
    let coop = resolve_coop(session.libraries(), &reference).unwrap();
    assert!(session.libraries().part_is_cached(&reference));
    let sync = cold_sync.resolve_part(&reference).unwrap();
    assert!(coop.reviewed_digest.is_some());
    assert_eq!(coop.reviewed_digest, sync.reviewed_digest);
    assert_eq!(part_digest(&coop), part_digest(sync));

    // Replacing the reviewed Git symbol provider with an identical folder copy must fail
    // on the cooperative path too, never caching an unreviewed success.
    session.execute(REMOVE, &json!({"source":"symbols"})).unwrap();
    session.install_library_source("folder", Arc::new(NativeSource::load(&symbols).unwrap())).unwrap();
    assert!(!session.libraries().part_is_cached(&reference));
    let error = resolve_coop(session.libraries(), &reference).unwrap_err();
    assert!(error.contains("reviewed Git source"), "{error}");
    assert!(session.libraries().resolve_part(&reference).unwrap_err().contains("reviewed Git source"));
}

/// A legacy part needs both its authored Git records and the normalized placement
/// records. With built-in Basic components enabled, preview and acceptance must
/// give an actionable disable-built-in refusal; once disabled, selecting both Git
/// providers succeeds and an identical folder must not take over normalized records.
#[test]
fn part_fetch_reviews_authored_and_normalized_git_dependencies() {
    let mut session = Session::default();
    let subset = |docs: Documents| {
        Documents::from([
            ("library.json".into(), docs["library.json"].clone()),
            ("symbols/resistor-v2.json".into(), docs["symbols/resistor-v2.json"].clone()),
            ("footprints/resistor-0603.json".into(), docs["footprints/resistor-0603.json"].clone()),
        ])
    };
    let legacy = subset(crate::library::compatibility::documents());
    let current = subset(crate::library::bundled_documents().find(|(id, _)| *id == "basic-components").unwrap().1);
    let mut parts = resistor_documents();
    parts.remove("symbols/resistor.json");
    parts.remove("footprints/resistor-0603.json");
    let mut part: Value = serde_json::from_str(&parts["parts/resistor.json"]).unwrap();
    part["symbol"] = json!({"library":"starter","id":"resistor","revision":2});
    part["packages"]["0603"]["footprint"] = json!({"library":"starter","id":"resistor-0603","revision":4});
    parts.insert("parts/resistor.json".into(), part.to_string());

    let target = git(current.clone());
    // With built-in Basic components enabled, built-in records win over Git connections
    // and cannot be selected; report an actionable refusal for both bundled sources.
    for (current_id, expected_source) in [("current", "bundled-basic-components"), ("a-current", "bundled-starter")] {
        let providers =
            BTreeMap::from([("parts".into(), git(parts.clone())), ("legacy".into(), git(legacy.clone())), (current_id.into(), target.clone())]);
        let preview = session.begin_part_fetch().preview(providers).unwrap();
        let key = preview.parts()[0].clone();
        let error = preview.records(&key).unwrap_err();
        assert!(error.contains(expected_source), "{error}");
        assert!(error.contains("disable the built-in Basic components provider"), "{error}");
        assert!(error.contains("legacy starter compatibility source"), "{error}");
        assert!(!error.contains("Select the connection"), "{error}");
        assert_eq!(session.accept_part_fetch(preview, &key).unwrap_err(), error);
        assert!(!session.libraries().has_available_source("parts"));
    }

    session.set_builtin_library_enabled("basic-components", false).unwrap();
    session.install_library_source("current", target.clone()).unwrap();
    let mut providers = BTreeMap::from([("parts".into(), git(parts)), ("legacy".into(), git(legacy))]);
    let preview = session.begin_part_fetch().preview(providers.clone()).unwrap();
    let key = preview.parts()[0].clone();
    assert!(preview.records(&key).unwrap_err().contains("catalog source current"));
    assert!(session.accept_part_fetch(preview, &key).unwrap_err().contains("catalog source current"));
    assert!(!session.libraries().has_available_source("parts"));

    providers.insert("current".into(), target);
    let preview = session.begin_part_fetch().preview(providers).unwrap();
    session.accept_part_fetch(preview, &key).unwrap();
    let reviewed = &session.libraries().fetched_parts[&key];
    for (library, provider) in [("starter", "legacy"), ("basic-components", "current")] {
        for (kind, id, revision) in [(Kind::Symbol, "resistor", 2), (Kind::Footprint, "resistor-0603", 4)] {
            let dependency = Key { kind, library: library.into(), id: id.into(), revision };
            assert_eq!(reviewed[&dependency].source_id, provider);
        }
    }
    let reference = Reference { library: key.library, id: key.id, revision: key.revision };
    assert!(session.libraries().resolve_part(&reference).is_ok());
    session.execute(REMOVE, &json!({"source":"current"})).unwrap();
    session.install_library_source("folder", Arc::new(NativeSource::load(&current).unwrap())).unwrap();
    assert!(session.libraries().resolve_part(&reference).unwrap_err().contains("reviewed Git source current"));
}

/// I2 No poisoning: once the provider loads, `good` validates alone with no alone-valid rival and
/// restores, while `bad` stays out. If both are usable, the earlier ID wins.
#[test]
fn offline_restore_rechecks_deferred_conflicts_after_provider_loads() {
    let mut session = Session::default();
    let mut good = resistor_documents();
    let provider = Documents::from([
        ("library.json".into(), good["library.json"].clone()),
        ("symbols/resistor.json".into(), good.remove("symbols/resistor.json").unwrap()),
    ]);
    let mut bad = good.clone();
    let mut part: Value = serde_json::from_str(&bad["parts/resistor.json"]).unwrap();
    part["name"] = json!("Conflicting resistor");
    bad.insert("parts/resistor.json".into(), part.to_string());
    // With both snapshots independently usable, arbitrate by source ID.
    let mut tied = Session::default();
    tied.install_library_source("provider", git(provider.clone())).unwrap();
    let mut peers: BTreeMap<String, _> = BTreeMap::from([("a".into(), git(good.clone())), ("b".into(), git(bad.clone()))]);
    let (errors, _) = restore_checked(&mut tied, &mut peers);
    assert_eq!(peers.keys().collect::<Vec<_>>(), ["b"]);
    assert!(errors["b"].contains("Conflicting"), "{errors:?}");
    assert!(tied.libraries().has_available_source("a"));

    bad.remove("footprints/resistor-0603.json");
    let mut deferred: BTreeMap<String, _> = BTreeMap::from([("bad".into(), git(bad)), ("good".into(), git(good))]);
    assert_eq!(session.restore_git_sources(&mut deferred).len(), 2);
    assert_eq!(deferred.len(), 2);
    session.install_library_source("provider", git(provider)).unwrap();
    let errors = session.restore_git_sources(&mut deferred);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors["bad"].contains("Conflicting"));
    assert!(!deferred.contains_key("good"));
    let reference = json!({"library":"parts-demo","definition":"resistor","definition_revision":1});
    session.execute("library.resolve_part", &reference).unwrap();
}

/// I2 No poisoning: two identical copies validate alone and do not dispute each other, so both
/// restore beside the split group that disputes them.
#[test]
fn offline_restore_installs_duplicate_copies_beside_a_split_rival() {
    check_split_rival(false);
}

/// Accepted consequence 1 (I2): libraries that validate alone restore even though a group of
/// cached libraries that could only load together disputes them. That group stays unavailable
/// with a conflict status.
#[test]
fn offline_restore_installs_alone_valid_libraries_beside_a_disputing_joint_group() {
    check_split_rival(true);
}

fn check_split_rival(distinct: bool) {
    let mut good = resistor_documents();
    let provider = git(Documents::from([
        ("library.json".into(), good["library.json"].clone()),
        ("symbols/resistor.json".into(), good.remove("symbols/resistor.json").unwrap()),
    ]));
    let mut rival = good.clone();
    let mut part: Value = serde_json::from_str(&rival["parts/resistor.json"]).unwrap();
    part["packages"]["0603"]["footprint"]["id"] = json!("alt");
    rival.insert("parts/resistor.json".into(), part.to_string());
    let mut footprint: Value = serde_json::from_str(&rival.remove("footprints/resistor-0603.json").unwrap()).unwrap();
    footprint["id"] = json!("alt");
    part["id"] = json!("additional");
    let alt = Documents::from([
        ("library.json".into(), good["library.json"].clone()),
        ("footprints/alt.json".into(), footprint.to_string()),
        ("parts/additional.json".into(), part.to_string()),
    ]);
    let mut second = good.clone();
    if distinct {
        let mut additional: Value = serde_json::from_str(&second.remove("parts/resistor.json").unwrap()).unwrap();
        additional["id"] = json!("additional");
        second.insert("parts/additional.json".into(), additional.to_string());
    }
    let copies: BTreeMap<String, _> = BTreeMap::from([("a1".into(), git(good)), ("a2".into(), git(second))]);
    let split = BTreeMap::from([("b".into(), git(rival)), ("c".into(), git(alt))]);
    let reference = json!({"library":"parts-demo","definition":"resistor","definition_revision":1});
    let additional = json!({"library":"parts-demo","definition":"additional","definition_revision":1});
    for mut side in [copies.clone(), split.clone()] {
        let mut control = Session::default();
        control.install_library_source("provider", provider.clone()).unwrap();
        assert!(control.restore_git_sources(&mut side).is_empty());
        control.execute("library.resolve_part", &reference).unwrap();
        if distinct {
            control.execute("library.resolve_part", &additional).unwrap();
        }
    }

    let mut deferred = copies;
    deferred.extend(split);
    let mut session = Session::default();
    assert_eq!(session.restore_git_sources(&mut deferred).len(), 4);
    assert_eq!(deferred.len(), 4);
    session.install_library_source("provider", provider).unwrap();
    let errors = session.restore_git_sources(&mut deferred);
    for id in ["a1", "a2"] {
        assert!(!session.libraries().source_items(id).is_empty(), "{id}: {errors:?}");
    }
    session.execute("library.resolve_part", &reference).unwrap();
    session.execute("library.resolve_part", &additional).unwrap();
    // `b` breaks the restored resistor. With distinct copies `c` breaks the restored additional
    // part too. With identical copies `c` needs only the category `a1` restored, so it validates
    // alone in the next pass of the same restore.
    let unavailable: &[&str] = if distinct { &["b", "c"] } else { &["b"] };
    assert_eq!(errors.keys().collect::<Vec<_>>(), unavailable, "{errors:?}");
    assert_eq!(deferred.keys().collect::<Vec<_>>(), unavailable);
    for id in unavailable {
        assert!(errors[*id].contains("Conflicting"), "{errors:?}");
        assert!(session.libraries().source_items(id).is_empty());
    }
    if !distinct {
        assert!(!session.libraries().source_items("c").is_empty());
    }
}

/// I2 No poisoning: `good` validates alone and its rival does not, so `good` restores and the
/// rival stays out with a conflict.
#[test]
fn offline_restore_rejects_a_rival_that_also_conflicts_with_the_live_catalog() {
    let mut good = resistor_documents();
    let mut bad = good.clone();
    let provider = git(Documents::from([
        ("library.json".into(), good["library.json"].clone()),
        ("symbols/resistor.json".into(), good.remove("symbols/resistor.json").unwrap()),
    ]));
    for path in ["symbols/resistor.json", "parts/resistor.json"] {
        let mut record: Value = serde_json::from_str(&bad[path]).unwrap();
        record["name"] = json!("Rival");
        bad.insert(path.into(), record.to_string());
    }
    let mut session = Session::default();
    session.install_library_source("provider", provider).unwrap();
    let mut deferred = BTreeMap::from([("good".into(), git(good)), ("bad".into(), git(bad))]);
    let errors = session.restore_git_sources(&mut deferred);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors["bad"].contains("Conflicting"));
    assert!(!session.libraries().source_items("good").is_empty());
    assert!(session.libraries().source_items("bad").is_empty());
}

/// I2 No poisoning: the dependent validates alone once its provider is live, whatever its
/// provider's inadmissible rival does.
#[test]
fn offline_restore_installs_a_dependent_beside_an_inadmissible_rival_of_its_live_provider() {
    for broken in [false, true] {
        check_provider_rival(true, broken);
    }
}

/// I2 No poisoning and I4 Progress: the provider restores in one pass and its dependent in the
/// next pass of the same call.
#[test]
fn offline_restore_installs_a_deferred_provider_and_dependent_beside_an_inadmissible_rival() {
    check_provider_rival(false, true);
}

/// Either provider can supply the symbol. The earlier ID wins and the dependent loads.
#[test]
fn offline_restore_loads_a_dependent_of_a_tied_provider() {
    check_provider_rival(false, false);
}

/// `bad` disputes only the symbol that `good` needs from `provider`, so it is not a rival of `good`.
fn check_provider_rival(live: bool, broken: bool) {
    let mut good = resistor_documents();
    let symbol = good.remove("symbols/resistor.json").unwrap();
    let provider = git(Documents::from([("library.json".into(), good["library.json"].clone()), ("symbols/resistor.json".into(), symbol.clone())]));
    let mut record: Value = serde_json::from_str(&symbol).unwrap();
    record["name"] = json!("Rival");
    let mut bad = Documents::from([("library.json".into(), good["library.json"].clone()), ("symbols/resistor.json".into(), record.to_string())]);
    if broken {
        let mut part: Value = serde_json::from_str(&good["parts/resistor.json"]).unwrap();
        part["id"] = json!("broken");
        part["packages"]["0603"]["footprint"]["id"] = json!("missing");
        bad.insert("parts/broken.json".into(), part.to_string());
    }
    let good = git(good);
    let bad = git(bad);
    assert!(!good.git_rivals()(&bad) && !bad.git_rivals()(&good));
    assert!(provider.git_rivals()(&bad));
    let reference = json!({"library":"parts-demo","definition":"resistor","definition_revision":1});

    let mut session = Session::default();
    let mut deferred = BTreeMap::from([("good".into(), good.clone()), ("bad".into(), bad)]);
    if live {
        session.install_library_source("provider", provider.clone()).unwrap();
        let mut control = Session::default();
        control.install_library_source("provider", provider).unwrap();
        control.install_library_source("good", good).unwrap();
    } else {
        deferred.insert("provider".into(), provider);
    }
    let errors = session.restore_git_sources(&mut deferred);
    if !live && !broken {
        assert_eq!(deferred.keys().collect::<Vec<_>>(), ["provider"]);
        assert!(errors["provider"].contains("Conflicting Symbol"), "{errors:?}");
        assert!(session.libraries().has_available_source("bad"));
        session.execute("library.resolve_part", &reference).unwrap();
        return;
    }
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors["bad"].contains("Conflicting") || (broken && errors["bad"].contains("Unavailable")), "{errors:?}");
    assert_eq!(deferred.keys().collect::<Vec<_>>(), ["bad"]);
    for id in ["good", "provider"] {
        assert!(!session.libraries().source_items(id).is_empty(), "{id}");
    }
    assert!(session.libraries().source_items("bad").is_empty());
    session.execute("library.resolve_part", &reference).unwrap();
}

/// I2 No poisoning: a field rival that cannot validate alone does not keep `good` out.
#[test]
fn offline_restore_rechecks_incompatible_fields_before_missing_footprints() {
    for library in ["parts-demo", "other-demo"] {
        let mut bad = resistor_documents();
        bad.remove("footprints/resistor-0603.json");
        let mut category: Value = serde_json::from_str(&bad["categories/resistor.json"]).unwrap();
        category["id"] = json!("incompatible");
        category["fields"]["pcbcraft:resistance"]["value_type"] = json!({"type":"quantity","quantity":"voltage","unit":"V"});
        bad.insert("categories/resistor.json".into(), category.to_string());
        let mut part: Value = serde_json::from_str(&bad["parts/resistor.json"]).unwrap();
        part["id"] = json!("broken");
        part["category"]["definition"]["id"] = json!("incompatible");
        part["packages"]["0603"]["footprint"]["id"] = json!("missing");
        bad.insert("parts/resistor.json".into(), part.to_string());
        for text in bad.values_mut() {
            *text = text.replace("parts-demo", library);
        }
        // Keep the dispute between the deferred peers, not the bundled resistor.
        let mut good = resistor_documents();
        for text in good.values_mut().chain(bad.values_mut()) {
            *text = text.replace("pcbcraft:resistance", "probe:resistance");
        }
        let good = git(good);
        let bad = git(bad);
        assert!(good.git_rivals()(&bad));
        let mut session = Session::default();
        let error = session.install_library_source("bad", bad.clone()).unwrap_err().to_string();
        assert!(error.contains("Unavailable Footprint"), "{error}");
        let mut deferred = BTreeMap::from([("good".into(), good), ("bad".into(), bad)]);
        let errors = session.restore_git_sources(&mut deferred);
        assert_eq!(errors.len(), 1, "{errors:?}");
        assert!(errors["bad"].contains("Conflicting type definitions"));
        assert!(!session.libraries().source_items("good").is_empty());
    }
}

/// I2 No poisoning: a lifecycle-assertion rival that cannot validate alone does not keep `good` out.
#[test]
fn offline_restore_excludes_assertion_rivals_without_git_history() {
    let mut good = resistor_documents();
    let mut assertion = lifecycle::Assertion {
        format: lifecycle::FORMAT.into(),
        address: Reference { library: "parts-demo".into(), id: "drawing-assessment".into(), revision: 1 },
        target: Key { library: "parts-demo".into(), kind: Kind::Symbol, id: "resistor".into(), revision: 1 },
        scheme: lifecycle::Policy::standard().scheme,
        state: "draft".into(),
        reason: "Pending review".into(),
        provenance: lifecycle::Provenance { publisher: "Parts demo".into() },
    };
    let path = "lifecycle-assertions/drawing-assessment.r1.json";
    good.insert(path.into(), assertion.encode().unwrap());
    let mut bad = good.clone();
    assertion.reason = "Different review".into();
    bad.insert(path.into(), assertion.encode().unwrap());
    bad.remove("footprints/resistor-0603.json");
    let good = git(good);
    let bad = git(bad);
    assert!(good.git_rivals()(&bad));
    let mut deferred = BTreeMap::from([("good".into(), good), ("bad".into(), bad)]);
    let mut session = Session::default();
    let errors = session.restore_git_sources(&mut deferred);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors["bad"].contains("Conflicting Git lifecycle assertion"));
    assert!(!session.libraries().source_items("good").is_empty());
}

/// I2 No poisoning: a rival that only works through a broken provider does not keep `good` out.
#[test]
fn offline_restore_rechecks_rivals_after_pruning_a_broken_provider() {
    check_broken_provider(false);
}

/// I2 No poisoning: as above, with another dispute among the failing libraries.
#[test]
fn offline_restore_prunes_a_broken_provider_despite_an_earlier_dispute() {
    check_broken_provider(true);
}

fn check_broken_provider(dispute: bool) {
    let mut good = resistor_documents();
    let provider = git(Documents::from([
        ("library.json".into(), good["library.json"].clone()),
        ("symbols/resistor.json".into(), good.remove("symbols/resistor.json").unwrap()),
    ]));
    let mut bad = good.clone();
    let mut part: Value = serde_json::from_str(&bad["parts/resistor.json"]).unwrap();
    part["packages"]["0603"]["footprint"]["id"] = json!("alt");
    bad.insert("parts/resistor.json".into(), part.to_string());
    let mut footprint: Value = serde_json::from_str(&bad.remove("footprints/resistor-0603.json").unwrap()).unwrap();
    footprint["id"] = json!("alt");
    let mut alt = Documents::from([("library.json".into(), good["library.json"].clone()), ("footprints/alt.json".into(), footprint.to_string())]);
    // The rival really would work if its footprint provider were admissible.
    let mut control = Session::default();
    control.install_library_source("provider", provider.clone()).unwrap();
    control.install_library_source("alt", git(alt.clone())).unwrap();
    control.install_library_source("bad", git(bad.clone())).unwrap();

    part["id"] = json!("broken");
    part["symbol"]["id"] = json!("missing");
    alt.insert("parts/broken.json".into(), part.to_string());
    let mut deferred: BTreeMap<String, _> = BTreeMap::from([("bad".into(), git(bad)), ("good".into(), git(good))]);
    if dispute {
        footprint["id"] = json!("disputed");
        alt.insert("footprints/disputed.json".into(), footprint.to_string());
        footprint["name"] = json!("Other footprint");
        let other =
            Documents::from([("library.json".into(), alt["library.json"].clone()), ("footprints/disputed.json".into(), footprint.to_string())]);
        deferred.insert("other".into(), git(other));
    }
    deferred.insert("alt".into(), git(alt));
    let mut session = Session::default();
    if !dispute {
        assert_eq!(session.restore_git_sources(&mut deferred).len(), 3);
        assert_eq!(deferred.len(), 3);
    }
    session.install_library_source("provider", provider).unwrap();
    let errors = session.restore_git_sources(&mut deferred);
    assert_eq!(errors.len(), 2, "{errors:?}");
    for id in ["alt", "bad"] {
        assert!(errors.contains_key(id));
        assert!(session.libraries().source_items(id).is_empty());
    }
    assert!(!deferred.contains_key("good"));
    assert!(!session.libraries().source_items("good").is_empty());
    session.execute("library.resolve_part", &json!({"library":"parts-demo","definition":"resistor","definition_revision":1})).unwrap();
}

/// Ascending order picks `bad` without the footprint; descending order restores the pair.
#[test]
fn offline_restore_repeats_the_same_choice_for_a_disputed_dependent_pair() {
    let mut left = resistor_documents();
    let mut part: Value = serde_json::from_str(&left["parts/resistor.json"]).unwrap();
    part["id"] = json!("additional");
    let right = Documents::from([
        ("library.json".into(), left["library.json"].clone()),
        ("symbols/resistor.json".into(), left.remove("symbols/resistor.json").unwrap()),
        ("parts/additional.json".into(), part.to_string()),
    ]);
    let mut bad = left.clone();
    part["id"] = json!("resistor");
    part["name"] = json!("Conflicting resistor");
    bad.insert("parts/resistor.json".into(), part.to_string());
    bad.remove("footprints/resistor-0603.json");
    let cached: BTreeMap<String, _> = BTreeMap::from([("left".into(), git(left)), ("bad".into(), git(bad)), ("right".into(), git(right))]);
    let start = || {
        let (mut session, _) = project_with_git_resistor();
        let saved = encode_documents(session.snapshot().unwrap()).unwrap();
        let mut deferred = cached.clone();
        for (id, source) in &deferred {
            assert!(session.install_library_source(id, source.clone()).is_err());
        }
        let (errors, _) = restore_checked(&mut session, &mut deferred);
        assert_eq!(deferred.keys().collect::<Vec<_>>(), ["bad"]);
        assert!(errors["bad"].contains("Conflicting") && errors["bad"].contains("parts-demo/resistor r1"), "{errors:?}");
        for id in ["resistor", "additional"] {
            session.execute("library.resolve_part", &json!({"library":"parts-demo","definition":id,"definition_revision":1})).unwrap();
        }
        assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
        errors
    };
    assert_eq!(start(), start());
}

/// I5 Joint load: the pair that needs each other restores together once the library that breaks
/// the folder part is taken out of the batch. I1 Publication: the folder part still resolves.
#[test]
fn offline_restore_isolates_a_peer_conflict_from_a_dependent_pair() {
    let mut session = Session::default();
    let mut deferred = dependent_pair(&mut session);
    for (id, source) in &deferred {
        assert!(session.install_library_source(id, source.clone()).is_err());
    }
    let reference = json!({"library":"parts-demo","definition":"resistor","definition_revision":1});
    let before = session.execute("library.resolve_part", &reference).unwrap();
    let errors = session.restore_git_sources(&mut deferred);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(errors["middle"].contains("Conflicting type definitions"));
    // The library that breaks the folder part stays cached and is retried on the next change.
    assert_eq!(deferred.keys().collect::<Vec<_>>(), ["middle"]);
    assert_eq!(session.execute("library.resolve_part", &reference).unwrap(), before);
    for id in ["resistor", "additional"] {
        session.execute("library.resolve_part", &json!({"library":"pair-demo","definition":id,"definition_revision":1})).unwrap();
    }
}

/// I5 Joint load: a cached library that only fails to validate, and disputes nothing, is taken out
/// of the batch, and the pair that needs each other still restores together in the same call.
#[test]
fn offline_restore_loads_a_dependent_pair_beside_a_broken_library() {
    let mut session = Session::default();
    let mut deferred = dependent_pair(&mut session);
    deferred.remove("middle");
    let orphan = snapshot(vec![example_part("broken", "missing")]);
    assert!(deferred.values().all(|source| !orphan.git_rivals()(source) && !source.git_rivals()(&orphan)));
    deferred.insert("orphan".into(), orphan);
    let reference = json!({"library":"parts-demo","definition":"resistor","definition_revision":1});
    let before = session.execute("library.resolve_part", &reference).unwrap();
    let (errors, passes) = restore_checked(&mut session, &mut deferred);
    assert_eq!(errors.keys().collect::<Vec<_>>(), ["orphan"], "{errors:?}");
    assert!(errors["orphan"].contains("Unavailable Footprint"), "{errors:?}");
    assert_eq!(deferred.keys().collect::<Vec<_>>(), ["orphan"]);
    assert_eq!(passes, 2);
    assert_eq!(session.execute("library.resolve_part", &reference).unwrap(), before);
    for id in ["resistor", "additional"] {
        session.execute("library.resolve_part", &json!({"library":"pair-demo","definition":id,"definition_revision":1})).unwrap();
    }
}

/// I7 Bounded: the batch is tried at most twice in a pass. `broken` fails to validate, `linked`
/// only fails once `broken` is gone, and `left` and `right` need each other. The first round takes
/// out `broken`, the second fails on `linked`, and none of the four loads alone, so the pass
/// installs nothing. It staged and validated 4 + 3 libraries in the batch and 4 alone: 11, within
/// the cap of `GIT_RESTORE_CHECKS * 4`. All four stay unavailable with a reason, and the catalog is
/// unchanged. I5 Joint load: once the user removes `broken`, the next restore installs the pair.
#[test]
fn offline_restore_tries_the_batch_twice_per_pass_beside_a_failing_chain() {
    let mut session = Session::default();
    let mut deferred = dependent_pair(&mut session);
    deferred.remove("middle");
    let (_, footprint) = example("footprints/resistor-0603.json", |footprint| footprint["id"] = json!("chain"));
    deferred.insert("broken".into(), snapshot(vec![("footprints/chain.json".into(), footprint), example_part("broken", "missing")]));
    deferred.insert("linked".into(), snapshot(vec![example_part("linked", "chain")]));
    let generation = session.libraries().generation();
    let (errors, passes, work) = restore_counted(&mut session, &mut deferred);
    assert_eq!(errors.keys().collect::<Vec<_>>(), ["broken", "left", "linked", "right"], "{errors:?}");
    assert_eq!(deferred.len(), 4);
    assert_eq!(passes, 1);
    assert_eq!((work.stagings, work.validations), (11, 11));
    assert_eq!(session.libraries().generation(), generation);
    deferred.remove("broken");
    let (errors, _, work) = restore_counted(&mut session, &mut deferred);
    assert_eq!(errors.keys().collect::<Vec<_>>(), ["linked"], "{errors:?}");
    assert!(work.validations <= GIT_RESTORE_CHECKS * 3);
    for id in ["resistor", "additional"] {
        session.execute("library.resolve_part", &json!({"library":"pair-demo","definition":id,"definition_revision":1})).unwrap();
    }
}

/// Install the folder library in `session` and return three cached Git libraries: `left` and
/// `right` need each other, and `middle` would break the folder part with a field conflict.
fn dependent_pair(session: &mut Session) -> BTreeMap<String, Arc<NativeSource>> {
    let folder = resistor_documents();
    session.install_library_source("folder", Arc::new(NativeSource::load(&folder).unwrap())).unwrap();
    let mut category: Value = serde_json::from_str(&folder["categories/resistor.json"]).unwrap();
    category["id"] = json!("incompatible-field");
    category["fields"]["pcbcraft:resistance"]["value_type"] = json!({"type":"quantity","quantity":"voltage","unit":"V"});
    let conflict =
        git(Documents::from([("library.json".into(), folder["library.json"].clone()), ("categories/other.json".into(), category.to_string())]));
    // The left part needs the right symbol; the right part needs the left category and footprint.
    let mut left = Documents::new();
    let mut right = Documents::new();
    for (path, text) in folder {
        let text = text.replace("parts-demo", "pair-demo").replace("pcbcraft:resistance", "pair:resistance");
        if path == "symbols/resistor.json" {
            right.insert(path, text);
        } else {
            left.insert(path, text);
        }
    }
    right.insert("library.json".into(), left["library.json"].clone());
    let mut part: Value = serde_json::from_str(&left["parts/resistor.json"]).unwrap();
    part["id"] = json!("additional");
    right.insert("parts/additional.json".into(), part.to_string());
    BTreeMap::from([("left".into(), git(left)), ("middle".into(), conflict), ("right".into(), git(right))])
}

/// Run one offline restore and check I1 Publication and I6 No side effects on it. Every library
/// it installed validates on the published catalog, and every part that resolved before resolves
/// to the same definitions. The project, its revision and every cached snapshot left are unchanged,
/// and each library left has a reason. I7 Bounded is checked as in [`restore_counted`].
fn restore_checked(session: &mut Session, deferred: &mut BTreeMap<String, Arc<NativeSource>>) -> (BTreeMap<String, String>, usize) {
    let (errors, passes, _) = restore_counted(session, deferred);
    (errors, passes)
}

/// [`restore_checked`], also returning the most work one pass did. I7 Bounded: with D libraries
/// deferred, the restore ran at most D passes, and no pass staged or validated more than
/// `GIT_RESTORE_CHECKS * D` libraries.
fn restore_counted(session: &mut Session, deferred: &mut BTreeMap<String, Arc<NativeSource>>) -> (BTreeMap<String, String>, usize, RestoreWork) {
    let before = session.libraries().clone();
    let cached = deferred.clone();
    let project = session.snapshot();
    let revision = session.revision();
    let result = session.restore_git_passes(deferred);
    let cap = cached.len();
    assert!(result.1 <= cap, "{} passes for {cap} libraries", result.1);
    assert!(result.2.validations <= GIT_RESTORE_CHECKS * cap, "{:?} for {cap} libraries", result.2);
    assert!(result.2.stagings <= GIT_RESTORE_CHECKS * cap, "{:?} for {cap} libraries", result.2);
    let after = session.libraries();
    for (id, source) in &cached {
        if let Some(left) = deferred.get(id) {
            assert!(Arc::ptr_eq(left, source), "{id}");
            assert!(result.0.contains_key(id), "{id} needs a reason: {:?}", result.0);
        } else {
            assert!(after.validate_git(source).is_ok(), "{id}");
            assert!(!after.source_items(id).is_empty(), "{id}");
        }
    }
    for (_, item) in before.search_revisions("", Some(Kind::Part)) {
        let reference = item.part().unwrap().reference();
        if let Ok(resolved) = before.resolve_part(&reference) {
            assert_eq!(after.resolve_part(&reference), Ok(resolved), "{reference:?}");
        }
    }
    let now = session.snapshot();
    assert_eq!(project.is_some(), now.is_some());
    if let (Some(project), Some(now)) = (&project, &now) {
        assert!(Arc::ptr_eq(project, now));
    }
    assert_eq!(session.revision(), revision);
    result
}

/// One record of the example library, edited, under its own path.
fn example(path: &str, edit: impl FnOnce(&mut Value)) -> (String, String) {
    let mut record: Value = serde_json::from_str(&resistor_documents()[path]).unwrap();
    edit(&mut record);
    (path.into(), record.to_string())
}

/// The example resistor part as part `id` on footprint `footprint`.
fn example_part(id: &str, footprint: &str) -> (String, String) {
    let (_, text) = example("parts/resistor.json", |part| {
        part["id"] = json!(id);
        part["packages"]["0603"]["footprint"]["id"] = json!(footprint);
    });
    (format!("parts/{id}.json"), text)
}

/// A Git snapshot of the example library that holds only `records`.
fn snapshot(records: Vec<(String, String)>) -> Arc<NativeSource> {
    let mut docs: Documents = records.into_iter().collect();
    docs.insert("library.json".into(), resistor_documents()["library.json"].clone());
    git(docs)
}

fn rival(path: &str) -> (String, String) {
    example(path, |record| record["name"] = json!("Rival"))
}

/// Review 11B fixture (visit 19639): `provider` holds the symbol, and `m` the footprint, the
/// category and a part that needs the symbol. `good` holds a second part that needs all three.
/// `bad` and `bad2` dispute the symbol and the footprint, and each carries a part that never resolves.
fn provider_chain() -> (Arc<NativeSource>, BTreeMap<String, Arc<NativeSource>>) {
    let provider = snapshot(vec![example("symbols/resistor.json", |_| {})]);
    let m = [example("footprints/resistor-0603.json", |_| {}), example("categories/resistor.json", |_| {}), example("parts/resistor.json", |_| {})];
    let deferred = BTreeMap::from([
        ("m".into(), snapshot(m.into())),
        ("good".into(), snapshot(vec![example_part("second", "resistor-0603")])),
        ("bad".into(), snapshot(vec![rival("symbols/resistor.json"), example_part("broken", "missing")])),
        ("bad2".into(), snapshot(vec![rival("footprints/resistor-0603.json"), example_part("broken2", "missing2")])),
    ]);
    (provider, deferred)
}

/// I1 Publication: the library that would break the folder part stays out, the other one is
/// published on a validated catalog, and a restore that installs nothing leaves the catalog as it was.
#[test]
fn offline_restore_publishes_only_validated_catalogs() {
    let mut session = Session::default();
    let folder = resistor_documents();
    session.install_library_source("folder", Arc::new(NativeSource::load(&folder).unwrap())).unwrap();
    let mut breaker = folder.clone();
    let mut part: Value = serde_json::from_str(&breaker["parts/resistor.json"]).unwrap();
    part["name"] = json!("Conflicting resistor");
    breaker.insert("parts/resistor.json".into(), part.to_string());
    let addition: Documents = folder.iter().map(|(path, text)| (path.clone(), text.replace("parts-demo", "other-demo"))).collect();
    let mut deferred = BTreeMap::from([("addition".into(), git(addition)), ("breaker".into(), git(breaker))]);
    let (errors, _) = restore_checked(&mut session, &mut deferred);
    assert_eq!(errors.keys().collect::<Vec<_>>(), ["breaker"], "{errors:?}");
    assert!(errors["breaker"].contains("Conflicting Part parts-demo/resistor r1"), "{errors:?}");
    assert!(!session.libraries().source_items("addition").is_empty());
    session.execute("library.resolve_part", &json!({"library":"other-demo","definition":"resistor","definition_revision":1})).unwrap();
    let generation = session.libraries().generation();
    let (errors, passes) = restore_checked(&mut session, &mut deferred);
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert_eq!(passes, 1);
    assert_eq!(session.libraries().generation(), generation);
}

/// Review 11A trace (visit 19636), regression for I2 No poisoning and I4 Progress. The provider
/// restores in the first pass and `good` in the second pass of the same call, beside inadmissible
/// rivals of the provider's symbol and of the live footprint.
#[test]
fn offline_restore_installs_a_dependent_after_its_provider_beside_rivals_of_both_records() {
    let mut session = Session::default();
    let live = snapshot(vec![example("footprints/resistor-0603.json", |_| {}), example("categories/resistor.json", |_| {})]);
    session.install_library_source("live", live).unwrap();
    let mut deferred = BTreeMap::from([
        ("provider".into(), snapshot(vec![example("symbols/resistor.json", |_| {}), example_part("m", "resistor-0603")])),
        ("good".into(), snapshot(vec![example("parts/resistor.json", |_| {})])),
        ("bad".into(), snapshot(vec![rival("symbols/resistor.json"), example_part("broken", "missing")])),
        ("bad2".into(), snapshot(vec![rival("footprints/resistor-0603.json")])),
    ]);
    let (errors, passes) = restore_checked(&mut session, &mut deferred);
    assert_eq!(errors.keys().collect::<Vec<_>>(), ["bad", "bad2"], "{errors:?}");
    assert_eq!(deferred.keys().collect::<Vec<_>>(), ["bad", "bad2"]);
    assert!(errors.values().all(|error| error.contains("Conflicting")), "{errors:?}");
    assert_eq!(passes, 3);
    for id in ["good", "provider"] {
        assert!(!session.libraries().source_items(id).is_empty(), "{id}");
    }
    for id in ["resistor", "m"] {
        session.execute("library.resolve_part", &json!({"library":"parts-demo","definition":id,"definition_revision":1})).unwrap();
    }
}

/// Review 11B trace (visit 19639), regression for I2 No poisoning, I4 Progress and I7 Bounded.
/// The provider, `m` and `good` restore in successive passes of one call, within the cap of one
/// pass per deferred library, while `bad` and `bad2` dispute the symbol and the footprint. The
/// second form has the provider already live.
#[test]
fn offline_restore_installs_a_provider_chain_beside_rivals_in_one_call() {
    for live_provider in [false, true] {
        let (provider, mut deferred) = provider_chain();
        let mut session = Session::default();
        if live_provider {
            session.install_library_source("provider", provider).unwrap();
        } else {
            deferred.insert("provider".into(), provider);
        }
        let cap = deferred.len();
        let (errors, passes) = restore_checked(&mut session, &mut deferred);
        assert_eq!(errors.keys().collect::<Vec<_>>(), ["bad", "bad2"], "{errors:?}");
        assert_eq!(deferred.keys().collect::<Vec<_>>(), ["bad", "bad2"]);
        assert!(errors.values().all(|error| error.contains("Conflicting")), "{errors:?}");
        // One pass for each link of the chain, then one that installs nothing.
        assert_eq!(passes, if live_provider { 3 } else { 4 });
        assert!(passes <= cap);
        for id in ["good", "m", "provider"] {
            assert!(!session.libraries().source_items(id).is_empty(), "{id}");
        }
        for id in ["resistor", "second"] {
            session.execute("library.resolve_part", &json!({"library":"parts-demo","definition":id,"definition_revision":1})).unwrap();
        }
    }
}

/// I6 No side effects: with a project open and a placed, pinned part, a restore that installs some
/// cached libraries and leaves others out changes neither the project, its revision, its saved
/// pins nor any cached snapshot. The restore itself reads no file and makes no network request.
#[test]
fn offline_restore_leaves_the_project_pins_and_caches_unchanged() {
    let (provider, mut deferred) = provider_chain();
    deferred.insert("provider".into(), provider);
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.apply(crate::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    let (errors, _) = restore_checked(&mut session, &mut deferred);
    assert_eq!(errors.len(), 2, "{errors:?}");
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), saved);
}

/// Both fit alone. Priority resolves the tie without exceeding the live budget.
#[test]
fn offline_restore_chooses_a_rival_within_budget() {
    let mut rival = resistor_documents();
    let mut part: Value = serde_json::from_str(&rival["parts/resistor.json"]).unwrap();
    part["name"] = json!("Conflicting resistor");
    rival.insert("parts/resistor.json".into(), part.to_string());
    let (a, b) = (git(resistor_documents()), git(rival));
    assert!(a.git_rivals()(&b));
    let mut session = Session::default();
    let live: usize = session.libraries().sources.values().map(|source| source.bytes()).sum();
    let (small, large) = (a.bytes().min(b.bytes()), a.bytes().max(b.bytes()));
    Arc::make_mut(&mut session.libraries).budget = Some(live + large + small - 1);
    assert!(session.libraries().check_budget("probe", large).is_ok());
    assert!(session.libraries().check_budget("probe", small + large).is_err());
    let mut deferred = BTreeMap::from([("a".into(), a), ("b".into(), b)]);
    let (errors, passes) = restore_checked(&mut session, &mut deferred);
    assert_eq!(passes, 2);
    assert_eq!(deferred.keys().collect::<Vec<_>>(), ["b"]);
    assert!(!errors["b"].is_empty());
    assert!(session.libraries().has_available_source("a"));
}

/// Even when validation misses a dispute, priority checks field meanings: `a` gives
/// field `probe:x` one meaning, `b` another, and `c` holds `b`'s category with different content.
/// On the batch the category key conflict hides the field dispute, so only `b` and `c` fail
/// validation; `a` leaves the batch with them because it disputes `b`. All three validate alone and
/// each has an alone-valid rival. The priority pass keeps `a` and any compatible peer. The second
/// form gives `c` the same meaning as `a`, so `a` and `c` do not dispute each other.
#[test]
fn offline_restore_checks_a_field_rival_hidden_by_a_key_conflict() {
    let category = |id: &str, quantity: &str, unit: &str, name: &str| {
        snapshot(vec![example("categories/resistor.json", |category| {
            category["id"] = json!(id);
            category["name"] = json!(name);
            category["fields"] = json!({"probe:x": {"name": "X", "value_type": {"type": "quantity", "quantity": quantity, "unit": unit}}});
        })])
    };
    for same_as_a in [false, true] {
        let a = category("probe-a", "resistance", "Ohm", "Probe A");
        let b = category("probe-b", "voltage", "V", "Probe B");
        let c = if same_as_a { category("probe-b", "resistance", "Ohm", "Rival") } else { category("probe-b", "voltage", "V", "Rival") };
        assert!(a.git_rivals()(&b) && b.git_rivals()(&a));
        assert!(b.git_rivals()(&c) && c.git_rivals()(&b));
        assert_eq!(a.git_rivals()(&c), !same_as_a);
        let mut deferred: BTreeMap<String, _> = BTreeMap::from([("a".into(), a), ("b".into(), b), ("c".into(), c)]);
        for (id, source) in &deferred {
            Session::default().install_library_source(id, source.clone()).unwrap();
        }
        let mut session = Session::default();
        let (errors, _) = restore_checked(&mut session, &mut deferred);
        assert!(errors.values().all(|error| error.starts_with("Conflicting")), "{errors:?}");
        assert!(session.libraries().has_available_source("a"));
        assert!(deferred.contains_key("b"));
        assert_eq!(session.libraries().has_available_source("c"), same_as_a);
    }
}

/// Rule step 4: a cached library that conflicts with a record of a live library, which no resolving
/// consumer uses, stays out with a status that names the record and the live library holding it.
/// The forms cover a different content, a conflicting revision history and a different lifecycle
/// assertion.
#[test]
fn offline_restore_names_the_live_record_and_library_a_cached_library_conflicts_with() {
    let symbol = || example("symbols/resistor.json", |_| {});
    let assertion = |reason: &str| {
        let assertion = lifecycle::Assertion {
            format: lifecycle::FORMAT.into(),
            address: Reference { library: "parts-demo".into(), id: "drawing-assessment".into(), revision: 1 },
            target: Key { library: "parts-demo".into(), kind: Kind::Symbol, id: "resistor".into(), revision: 1 },
            scheme: lifecycle::Policy::standard().scheme,
            state: "draft".into(),
            reason: reason.into(),
            provenance: lifecycle::Provenance { publisher: "Parts demo".into() },
        };
        ("lifecycle-assertions/drawing-assessment.r1.json".to_string(), assertion.encode().unwrap())
    };
    let with_history = |source: Arc<NativeSource>| {
        let mut source = (*source).clone();
        source.extend_git_history(GitHistory::default()).unwrap();
        Arc::new(source)
    };
    let cases = [
        (snapshot(vec![symbol()]), snapshot(vec![rival("symbols/resistor.json")]), "Conflicting Git revision Symbol parts-demo/resistor r1"),
        (
            with_history(snapshot(vec![symbol()])),
            with_history(snapshot(vec![rival("symbols/resistor.json")])),
            "Conflicting Git revision history across sources: Symbol parts-demo/resistor r1",
        ),
        (
            snapshot(vec![symbol(), assertion("Pending review")]),
            snapshot(vec![symbol(), assertion("Different review")]),
            "Conflicting Git lifecycle assertion parts-demo/drawing-assessment r1",
        ),
    ];
    for (live, cached, conflict) in cases {
        let mut session = Session::default();
        session.install_library_source("live", live).unwrap();
        let mut deferred = BTreeMap::from([("cached".into(), cached)]);
        let generation = session.libraries().generation();
        let (errors, _) = restore_checked(&mut session, &mut deferred);
        assert!(errors["cached"].contains(&format!("{conflict} in library source live")), "{errors:?}");
        assert_eq!(deferred.len(), 1);
        assert_eq!(session.libraries().generation(), generation);
    }
}

fn project_with_git_resistor() -> (Session, u32) {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let mut symbol: Value = serde_json::from_str(SYMBOL).unwrap();
    let revision = session.libraries().latest_symbol("basic-components", "resistor").unwrap().revision() + 1;
    symbol["revision"] = json!(revision);
    let docs = Documents::from([
        (
            "library.json".into(),
            json!({"format":"pcbcraft-library/1","id":"basic-components","name":"Git resistors","license":"MIT OR Apache-2.0"}).to_string(),
        ),
        ("symbols/git-resistor.json".into(), symbol.to_string()),
    ]);
    let mut source = NativeSource::load(&docs).unwrap();
    source.set_git_origin(GitOrigin {
        origin: "https://example.invalid/resistors.git".into(),
        commit: "a".repeat(40),
        folder: "native".into(),
        snapshot_sha256: "b".repeat(64),
    });
    session.install_library_source("resistors", Arc::new(source)).unwrap();
    session.apply(crate::PLACE_RESISTOR, &json!({"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    (session, revision)
}

#[test]
fn place_resistor_pins_the_latest_git_symbol_offline() {
    let (mut session, revision) = project_with_git_resistor();
    let selected = session.libraries().symbol("basic-components", "resistor", revision).unwrap();
    let saved = encode_documents(session.snapshot().unwrap()).unwrap();
    session.execute(REMOVE, &json!({"source":"resistors"})).unwrap();
    let reopened = decode_documents(&saved).unwrap();
    assert_eq!(reopened.symbols()[0].definition.revision(), revision);
    let offline = encode_documents(reopened).unwrap();
    assert_eq!(offline, saved);
    let local: Value = serde_json::from_slice(&offline["library/project-items.json"]).unwrap();
    let pin = &local["git_pins"][0];
    assert_eq!(pin["key"]["revision"], revision);
    assert_eq!(pin["repository"]["origin"], "https://example.invalid/resistors.git");
    assert_eq!(pin["repository"]["commit"], "a".repeat(40));
    assert_eq!(pin["repository"]["folder"], "native");
    assert_eq!(pin["path"], "symbols/git-resistor.json");
    assert_eq!(pin["definition_sha256"], symbol_digest(&selected).unwrap());
}

/// Source commands preserve the project pointer/history; only an explicit placement creates an undo step.
#[test]
fn source_commands_place_and_pin_offline_through_the_existing_command_path() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    session.execute(LOAD, &json!({"source":"personal","documents":documents()})).unwrap();
    let search = session.execute(SEARCH, &json!({"query":"RESISTOR"})).unwrap();
    let hits = search.as_array().unwrap();
    assert_eq!(hits.iter().filter(|item| item["source"] == "personal").count(), 2);
    for size in ["0402", "0603", "0805", "1206"] {
        let model = format!("chip-resistor-{size}");
        assert!(hits.iter().any(|item| item["source"] == "bundled-basic-components" && item["key"]["id"] == model));
    }
    assert!(search.as_array().unwrap().iter().any(|item| item["key"]["kind"] == "footprint" && item["source"] == "personal"));
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(revision, session.revision());
    session
        .apply(
            crate::PLACE_SYMBOL,
            &json!({"library":"local-demo","definition":"resistor","definition_revision":2,"definition_digest":session.libraries().search("",Some(Kind::Symbol)).into_iter().find(|(source,_)| *source == "personal").unwrap().1.inspect()["digest"],"x_nm":0,"y_nm":0,"expected_revision":revision}),
        )
        .unwrap();
    let pinned = encode_documents(session.snapshot().unwrap()).unwrap();
    let state = session.snapshot().unwrap();
    session.execute(REMOVE, &json!({"source":"personal"})).unwrap();
    assert!(Arc::ptr_eq(&state, &session.snapshot().unwrap()));
    let reopened = decode_documents(&pinned).unwrap();
    assert_eq!(encode_documents(reopened.clone()).unwrap(), pinned);
    let symbol = &reopened.symbols()[0].definition;
    assert_eq!(symbol.library, "local-demo");
    assert_eq!(symbol.provenance.as_ref().unwrap().license, "MIT OR Apache-2.0");
    assert!(!String::from_utf8(pinned.values().flatten().copied().collect()).unwrap().contains("personal"));
    session.apply("edit.undo", &Value::Null).unwrap();
    crate::assert_same_content(&before, &session.snapshot().unwrap());
}

/// Bundled registrations reject mutation without changing project/catalog state; protection
/// follows their delivery origin, while external registrations remain removable.
#[test]
fn bundled_sources_are_read_only_without_changing_project_or_catalog() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let project = session.snapshot().unwrap();
    let revision = session.revision();
    let catalog = session.libraries().inspect();
    let generation = session.libraries().generation();
    let bytes = encode_documents(project.clone()).unwrap();
    for source in ["bundled-basic-components", "bundled-power", "bundled-simulation"] {
        assert!(session.execute(REMOVE, &json!({"source":source})).unwrap_err().to_string().contains("read-only"));
        assert!(session.execute(LOAD, &json!({"source":source,"documents":documents()})).unwrap_err().to_string().contains("read-only"));
        session.mark_library_unavailable(source);
        assert_eq!(session.libraries().inspect(), catalog);
        assert_eq!(session.libraries().generation(), generation);
        assert!(catalog.as_array().unwrap().iter().any(|entry| entry["source"] == source && entry["builtin"] == true));
    }
    session.execute(LOAD, &json!({"source":"bundled-personal","documents":documents()})).unwrap();
    assert!(session.libraries().inspect().as_array().unwrap().iter().any(|entry| entry["source"] == "bundled-personal" && entry["builtin"] == false));
    session.execute(REMOVE, &json!({"source":"bundled-personal"})).unwrap();
    assert_eq!(session.libraries().inspect(), catalog);
    assert!(Arc::ptr_eq(&project, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
    assert_eq!(encode_documents(session.snapshot().unwrap()).unwrap(), bytes);
}

/// Invalid files are isolated, malformed manifests/transport bounds fail, and upload/folder data agree.
#[test]
fn native_validation_reports_paths_and_bounds_before_adoption() {
    let mut files = documents();
    files.insert("symbols/bad.json".into(), "no JSON".into());
    let loaded = NativeSource::load(&files).unwrap();
    assert_eq!(loaded.items.len(), 2);
    assert!(loaded.problems[0].contains("symbols/bad.json"));
    let bundle = json!({"format":"pcbcraft-library-bundle/1","documents":files}).to_string();
    assert_eq!(NativeSource::from_bundle(bundle.as_bytes()).unwrap().items.len(), 2);
    let duplicate = br#"{"format":"pcbcraft-library-bundle/1","documents":{"library.json":"a","library.json":"b"}}"#;
    assert!(NativeSource::from_bundle(duplicate).unwrap_err().contains("duplicate"));
    let too_many: Documents = (0..=MAX_FILES).map(|i| (format!("symbols/file-{i}.json"), String::new())).collect();
    let bundle = json!({"format":"pcbcraft-library-bundle/1","documents":too_many}).to_string();
    assert!(NativeSource::from_bundle(bundle.as_bytes()).unwrap_err().contains("Too many"));
    let mut files = documents();
    files.insert("symbols/../../escape.json".into(), SYMBOL.into());
    assert!(NativeSource::load(&files).is_err());
    let mut files = documents();
    files.insert("library.json".into(), "bad".into());
    assert!(NativeSource::load(&files).is_err());
    let mut files = documents();
    files.insert("symbols/large.json".into(), " ".repeat(MAX_FILE_BYTES + 1));
    assert!(NativeSource::load(&files).is_err());
}

/// A suffix alone was a legal native basename; malformed wrappers still get per-file diagnostics.
#[test]
fn legacy_release_suffix_does_not_hide_native_items() {
    let mut files = documents();
    files.remove("symbols/resistor.json");
    files.insert("symbols/resistor.pcrelease.json".into(), SYMBOL.into());
    files.insert(
        "symbols/malformed.pcrelease.json".into(),
        json!({"format":"pcbcraft-library-release/1", "change":{"reason":"other"}, "native":SYMBOL}).to_string(),
    );
    files.insert(
        "symbols/unsupported.pcrelease.json".into(),
        json!({"format":"pcbcraft-library-release/2", "change":{"reason":"other","note":"An explanation"}, "native":SYMBOL}).to_string(),
    );
    let mut session = Session::default();
    let catalog = session.execute(LOAD, &json!({"source":"local","documents":files})).unwrap();
    let local = catalog.as_array().unwrap().iter().find(|entry| entry["source"] == "local").unwrap();
    let problems = local["problems"].as_array().unwrap();
    assert_eq!(problems.len(), 2);
    assert!(problems[0].as_str().unwrap().contains("symbols/malformed.pcrelease.json: missing field `note`"));
    assert!(problems[1].as_str().unwrap().contains("symbols/unsupported.pcrelease.json: Unsupported library release record format"));
    let rows = session.execute(SEARCH, &json!({"query":"resistor", "kind":"symbol"})).unwrap();
    let item = rows.as_array().unwrap().iter().find(|entry| entry["source"] == "local").unwrap();
    assert_eq!(item["file"], "symbols/resistor.pcrelease.json");
    assert!(item.get("change").is_none());
}

/// No source ordering or filename may silently resolve conflicting content at the same revision.
#[test]
fn conflicts_are_quarantined_within_between_and_across_source_refreshes() {
    let files = documents();
    let mut changed = files.clone();
    let mut symbol: Value = serde_json::from_str(SYMBOL).unwrap();
    symbol["default_value"] = json!("2k");
    changed.insert("symbols/resistor.json".into(), symbol.to_string());
    let mut catalog = Catalog::default();
    catalog.install("first", Arc::new(NativeSource::load(&files).unwrap())).unwrap();
    catalog.install("second", Arc::new(NativeSource::load(&files).unwrap())).unwrap();
    assert_eq!(catalog.search("", Some(Kind::Symbol)).len(), 1);
    catalog.install("second", Arc::new(NativeSource::load(&changed).unwrap())).unwrap();
    assert!(catalog.search("", Some(Kind::Symbol)).is_empty());
    assert!(catalog.inspect().to_string().contains("conflicting"));
    catalog.remove("second").unwrap();
    assert_eq!(catalog.search("", Some(Kind::Symbol)).len(), 1);
    catalog.install("first", Arc::new(NativeSource::load(&changed).unwrap())).unwrap();
    assert!(catalog.search("", Some(Kind::Symbol)).is_empty());
    let mut within = files;
    within.insert("symbols/duplicate.json".into(), symbol.to_string());
    let mut catalog = Catalog::default();
    catalog.install("within", Arc::new(NativeSource::load(&within).unwrap())).unwrap();
    assert!(catalog.search("", Some(Kind::Symbol)).is_empty());
    assert_eq!(catalog.search("", Some(Kind::Footprint)).len(), 1);
}

/// Duplicates in a refreshed source must not overwrite each other in the comparison index.
#[test]
fn duplicate_refresh_preserves_quarantine() {
    let original = documents();
    let mut symbol: Value = serde_json::from_str(SYMBOL).unwrap();
    symbol["default_value"] = json!("2k");
    let divergent = symbol.to_string();
    let mut catalog = Catalog::default();
    let load = |files: &Documents| Arc::new(NativeSource::load(files).unwrap());
    let mut identical = original.clone();
    identical.insert("symbols/another-copy.json".into(), SYMBOL.into());
    catalog.install("local", load(&identical)).unwrap();
    catalog.install("local", load(&original)).unwrap();
    assert_eq!(catalog.search("", Some(Kind::Symbol)).len(), 1);

    // Arrange for the conflicting copy to sort both before and after the unchanged copy.
    for path in ["symbols/another-copy.json", "symbols/zz-copy.json"] {
        let mut different = original.clone();
        different.insert(path.into(), divergent.clone());
        catalog.remove("local").unwrap();
        // A disagreement on the first install is remembered even across a later omission.
        catalog.install("local", load(&different)).unwrap();
        assert!(catalog.search("", Some(Kind::Symbol)).is_empty());
        catalog.install("local", load(&original)).unwrap();
        assert!(catalog.search("", Some(Kind::Symbol)).is_empty());
        assert_eq!(catalog.search("", Some(Kind::Footprint)).len(), 1);
        catalog.remove("local").unwrap();
        catalog.install("local", load(&original)).unwrap();
        assert_eq!(catalog.search("", Some(Kind::Symbol)).len(), 1);
        // A divergent copy among the incoming records also makes a sticky conflict.
        catalog.install("local", load(&different)).unwrap();
        assert!(catalog.observed["local"].values().any(Option::is_none));
    }
}

/// Use the same install boundary as the desktop after loading a full source on its worker.
#[test]
fn catalog_refresh_visits_each_key_once_at_file_limit() {
    let source = |count: usize| {
        let mut files = documents();
        files.retain(|path, _| path == "library.json");
        let mut symbol: Value = serde_json::from_str(SYMBOL).unwrap();
        for i in 0..count {
            let id = format!("item-{i}");
            files.insert(format!("symbols/{id}.json"), {
                symbol["id"] = json!(id);
                symbol.to_string()
            });
        }
        let source = NativeSource::load(&files).unwrap();
        assert!(source.problems().is_empty(), "{:?}", source.problems().first());
        assert_eq!(source.items().len(), count);
        Arc::new(source)
    };
    for count in [1024, MAX_FILES - 1] {
        let next = source(count);
        let mut session = Session::default();
        session.install_library_source("local", next.clone()).unwrap();
        REFRESH_KEY_VISITS.with(|visits| visits.set(0));
        let started = std::time::Instant::now();
        session.install_library_source("local", next.clone()).unwrap();
        eprintln!("refresh {count} unchanged native records: {:?}", started.elapsed());
        REFRESH_KEY_VISITS.with(|visits| assert_eq!(visits.get(), count));
        assert!(next.items().iter().all(|item| session.libraries().item(&item.key).is_ok()));
    }
}

/// Release wrappers must refuse unpaired UTF-16 surrogate escapes inside the enclosed native JSON,
/// matching the offline schema checker, while accepting valid surrogate pairs.
#[test]
fn release_wrapper_rejects_unpaired_surrogates_inside_enclosed_native() {
    use super::super::revision_change::{Change, Reason};
    let change = Change { reason: Reason::Other, note: "Check enclosed surrogate escapes".into() };
    // serde_json reports a leading surrogate at the end of a string as an unexpected end of the
    // escape pair, and a trailing surrogate (alone or first) or a leading one followed by a
    // non-surrogate escape as a lone leading surrogate.
    for (escape, expected_err) in [
        (r"\ud800", "invalid symbol JSON: unexpected end of hex escape"),
        (r"\udc00", "invalid symbol JSON: lone leading surrogate in hex escape"),
        (r"\udc00\ud800", "invalid symbol JSON: lone leading surrogate in hex escape"),
        (r"\ud800\u0041", "invalid symbol JSON: lone leading surrogate in hex escape"),
    ] {
        let mut files = documents();
        files.remove("symbols/resistor.json");
        files.remove("footprints/resistor.json");
        let native = SYMBOL.replacen(r#""name": "Resistor""#, &format!(r#""name": "Bad {escape}""#), 1);
        assert_ne!(native, SYMBOL, "fixture must contain the replaced name");
        files.insert("symbols/resistor.pcrelease.json".into(), change.encode_record(&native).unwrap());
        let source = NativeSource::load(&files).unwrap();
        assert!(source.items().is_empty(), "expected refusal for {escape}");
        assert!(source.problems().iter().any(|problem| problem.contains(expected_err)), "expected {expected_err:?} in {:?}", source.problems());
    }
    let mut files = documents();
    files.remove("symbols/resistor.json");
    files.remove("footprints/resistor.json");
    let native = SYMBOL.replacen(r#""name": "Resistor""#, r#""name": "Good \ud83d\ude00""#, 1);
    assert_ne!(native, SYMBOL, "fixture must contain the replaced name");
    files.insert("symbols/resistor.pcrelease.json".into(), change.encode_record(&native).unwrap());
    let source = NativeSource::load(&files).unwrap();
    assert!(source.problems().is_empty(), "{:?}", source.problems());
    assert_eq!(source.items().len(), 1);
    assert_eq!(source.items()[0].name, "Good 😀");
}

/// Failed/stale placements and conflicting pinned definitions leave the exact project/history intact.
#[test]
fn source_refresh_cannot_replace_pinned_geometry_or_bypass_revision_checks() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let files = documents();
    session.execute(LOAD, &json!({"source":"source","documents":files})).unwrap();
    let revision = session.revision();
    let mut params = json!({"library":"local-demo","definition":"resistor","definition_revision":2,"definition_digest":session.libraries().search("",Some(Kind::Symbol)).into_iter().find(|(source,_)| *source == "source").unwrap().1.inspect()["digest"],"x_nm":0,"y_nm":0,"expected_revision":revision});
    session.apply(crate::PLACE_SYMBOL, &params).unwrap();
    let pinned = session.snapshot().unwrap();
    assert!(session.apply(crate::PLACE_SYMBOL, &params).is_err());
    session.execute(REMOVE, &json!({"source":"source"})).unwrap();
    let mut files = documents();
    let mut symbol: Value = serde_json::from_str(SYMBOL).unwrap();
    symbol["default_value"] = json!("2k");
    files.insert("symbols/resistor.json".into(), symbol.to_string());
    session.execute(LOAD, &json!({"source":"source","documents":files})).unwrap();
    params["expected_revision"] = json!(session.revision());
    assert!(session.apply(crate::PLACE_SYMBOL, &params).is_err());
    params["definition_digest"] =
        session.libraries().search("", Some(Kind::Symbol)).into_iter().find(|(source, _)| *source == "source").unwrap().1.inspect()["digest"].clone();
    assert!(session.apply(crate::PLACE_SYMBOL, &params).unwrap_err().to_string().contains("pinned project copy"));
    assert!(Arc::ptr_eq(&pinned, &session.snapshot().unwrap()));
}

/// Omitted external identity guards report the missing parameter before lookup or digest checks;
/// rejected calls preserve the exact document, revision and undo history.
#[test]
fn external_symbol_placement_names_missing_revision_and_digest_parameters() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    session.execute(LOAD, &json!({"source":"personal","documents":documents()})).unwrap();
    let before = session.snapshot().unwrap();
    let state = session.inspect();
    let params = json!({
        "library":"local-demo", "definition":"resistor", "definition_revision":2,
        "definition_digest":session.libraries().search("",Some(Kind::Symbol)).into_iter().find(|(source,_)| *source == "personal").unwrap().1.inspect()["digest"],
        "x_nm":0, "y_nm":0, "expected_revision":session.revision()
    });
    for name in ["definition_revision", "definition_digest"] {
        let mut missing = params.clone();
        missing.as_object_mut().unwrap().remove(name);
        let error = session.apply(crate::PLACE_SYMBOL, &missing).unwrap_err();
        assert!(
            matches!(&error, crate::CommandError::InvalidParams(message) if message == &format!("`{name}` is required for explicit library selections")),
            "{error}"
        );
        assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
        assert_eq!(session.inspect(), state);
    }
    session.apply(crate::PLACE_SYMBOL, &params).unwrap();
    assert_eq!(session.project().unwrap().symbols().len(), 1);
}

/// Source browsing retains old/quarantined revisions without weakening placement search.
#[test]
fn browse_retains_revisions_and_quarantine_and_redundancy_is_content_exact() {
    let documents = super::super::bundled_documents().next().unwrap().1;
    let source = Arc::new(NativeSource::load(&documents).unwrap());
    let mut catalog = Catalog::default();
    catalog.install("first", source.clone()).unwrap();
    assert!(catalog.contains_source(&source));
    assert_eq!(catalog.source_items("first").len(), source.items().len());
    catalog.mark_unavailable("first");
    assert!(catalog.source_items("first").is_empty());
    assert!(!catalog.contains_source(&source));
    catalog.install("first", source.clone()).unwrap();
    let mut different = documents.clone();
    let path = different.keys().find(|p| p.starts_with("symbols/")).unwrap().clone();
    let mut symbol: Value = serde_json::from_str(&different[&path]).unwrap();
    symbol["name"] = json!("Conflicting original test name");
    different.insert(path, symbol.to_string());
    let conflicting = Arc::new(NativeSource::load(&different).unwrap());
    catalog.install("other", conflicting).unwrap();
    assert!(catalog.source_items("first").iter().any(|item| catalog.conflicting(&item.key)));
    assert!(!catalog.contains_source(&source));
}

/// Explicit revision browsing shares matching and quarantine rules with latest-only placement
/// search, de-duplicates identical sources and leaves project/history authority unchanged.
#[test]
fn explicit_revision_search_is_shared_and_never_falls_back_from_conflicts() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let before = session.snapshot().unwrap();
    let revision = session.revision();
    let mut files = documents();
    files.insert("symbols/resistor-old.json".into(), include_str!("../../../../../libraries/basic-components/symbols/resistor-v1.json").into());
    session.execute(LOAD, &json!({"source":"one","documents":files})).unwrap();
    session.execute(LOAD, &json!({"source":"two","documents":files})).unwrap();
    let local = |value: Value| {
        value
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["key"]["library"] == "local-demo" && row["key"]["kind"] == "symbol")
            .map(|row| row["key"]["revision"].as_u64().unwrap())
            .collect::<Vec<_>>()
    };
    assert_eq!(local(session.execute(SEARCH, &json!({"kind":"symbol","query":"resistor"})).unwrap()), vec![2]);
    assert_eq!(local(session.execute(SEARCH, &json!({"kind":"symbol","query":"RESISTOR","include_older":true})).unwrap()), vec![1, 2]);
    let mut changed: Value = serde_json::from_str(&files["symbols/resistor.json"]).unwrap();
    changed["name"] = json!("Conflicting resistor");
    files.insert("symbols/resistor.json".into(), changed.to_string());
    session.execute(LOAD, &json!({"source":"two","documents":files})).unwrap();
    assert!(local(session.execute(SEARCH, &json!({"kind":"symbol","query":"resistor"})).unwrap()).is_empty());
    assert_eq!(local(session.execute(SEARCH, &json!({"kind":"symbol","query":"resistor","include_older":true})).unwrap()), vec![1]);
    session.mark_library_unavailable("one");
    session.mark_library_unavailable("two");
    assert!(local(session.execute(SEARCH, &json!({"kind":"symbol","query":"resistor","include_older":true})).unwrap()).is_empty());
    assert!(Arc::ptr_eq(&before, &session.snapshot().unwrap()));
    assert_eq!(session.revision(), revision);
}

/// Excluding a built-in collection changes discovery, not pinned project bytes or authored history.
#[test]
fn builtin_switches_are_independent_reversible_and_keep_pinned_projects() {
    let mut session = crate::Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let definition = session.libraries().latest_symbol("basic-components", "resistor").unwrap();
    session.apply(crate::PLACE_SYMBOL,&json!({"library":"basic-components","definition":"resistor","definition_revision":definition.revision(),"definition_digest":super::symbol_digest(&definition).unwrap(),"x_nm":0,"y_nm":0,"expected_revision":session.revision()})).unwrap();
    let before = crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap();
    let revision = session.revision();
    session.set_builtin_library_enabled("basic-components", false).unwrap();
    assert!(session.libraries().latest_symbol("basic-components", "resistor").is_none());
    assert!(session.libraries().latest_symbol("starter", "resistor").is_none());
    assert!(session.libraries().latest_symbol("power", "gnd").is_some());
    assert!(session.libraries().search("", Some(Kind::Footprint)).is_empty());
    assert_eq!(session.revision(), revision);
    assert_eq!(crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap(), before);
    session.set_builtin_library_enabled("power", false).unwrap();
    assert!(session.libraries().latest_symbol("simulation", "voltage-source").is_some());
    session.set_builtin_library_enabled("simulation", false).unwrap();
    assert!(session.libraries().search("", None).is_empty());
    session.set_builtin_library_enabled("basic-components", true).unwrap();
    assert!(session.libraries().latest_symbol("basic-components", "resistor").is_some());
    assert!(session.libraries().latest_symbol("power", "gnd").is_none());
    assert!(session.libraries().latest_symbol("simulation", "voltage-source").is_none());
    session.set_builtin_library_enabled("simulation", true).unwrap();
    assert!(session.libraries().latest_symbol("simulation", "voltage-source").is_some());
    assert_eq!(session.revision(), revision);
    assert_eq!(crate::persistence::encode_documents(session.snapshot().unwrap()).unwrap(), before);
}

/// A canonical 3D model record for the `local-demo` source used by these tests.
fn model(library: &str, hash_digit: char) -> String {
    json!({"format":"pcbcraft-model/1","library":library,"id":"sot-23","revision":1,"name":"SOT-23 body","license":"CC0-1.0",
        "source":{"kind":"original","reference":"pcbcraft","locator":"tests"},"redistribution":"unknown",
        "geometry":{"kind":"step","sha256":hash_digit.to_string().repeat(64),"size_bytes":2048}})
    .to_string()
}

/// `models/*.json` loads as its own item kind; a wrong library is a per-file problem, the
/// geometry folder is not a document path, and conflicting content under one identity is quarantined.
#[test]
fn model_records_load_as_their_own_kind_and_conflicts_are_quarantined() {
    let mut session = Session::default();
    session.apply("project.new", &json!({})).unwrap();
    let mut files = documents();
    files.insert("models/sot-23.r1.json".into(), model("local-demo", 'a'));
    files.insert("models/other.r1.json".into(), model("someone-else", 'b'));
    session.execute(LOAD, &json!({"source":"personal","documents":files})).unwrap();
    let found = session.execute(SEARCH, &json!({"query":"sot-23","kind":"model"})).unwrap();
    let found = found.as_array().unwrap();
    assert_eq!(found.len(), 1);
    assert_eq!(found[0]["key"]["kind"], "model");
    assert_eq!(found[0]["format"], "pcbcraft-model/1");
    let key = Key { library: "local-demo".into(), kind: Kind::Model, id: "sot-23".into(), revision: 1 };
    let record = session.libraries().item(&key).unwrap().model().unwrap();
    assert_eq!(record.redistribution, crate::library::parts::Redistribution::Unknown);
    let listed = session.execute(LIST, &json!({})).unwrap();
    let personal = listed.as_array().unwrap().iter().find(|source| source["source"] == "personal").unwrap();
    assert_eq!(personal["models"], 1);
    assert!(personal["problems"].as_array().unwrap().iter().any(|problem| problem.as_str().unwrap().starts_with("models/other.r1.json")));
    let uses = session.execute(WHERE_USED, &json!({"library":"local-demo","kind":"model","definition":"sot-23","definition_revision":1})).unwrap();
    assert_eq!(uses["instances"], json!([]), "{uses}");

    let mut other = documents();
    other.insert("models/sot-23.r1.json".into(), model("local-demo", 'c'));
    session.execute(LOAD, &json!({"source":"second","documents":other})).unwrap();
    assert!(session.libraries().conflicting(&key));

    assert!(is_document_path("models/sot-23.r1.json"));
    assert!(!is_document_path("models/assets/aaaa.step"));
    assert!(!is_document_path("models/assets"));
}

/// Partial refreshes keep file diagnostics and do not forget an immutable model revision.
#[test]
fn model_revision_conflicts_survive_missing_and_invalid_refreshes() {
    let mut session = Session::default();
    let mut files = documents();
    let path = "models/sot-23.r1.json";
    let key = Key { library: "local-demo".into(), kind: Kind::Model, id: "sot-23".into(), revision: 1 };
    let original = model("local-demo", 'a');
    files.insert(path.into(), original.clone());
    session.execute(LOAD, &json!({"source":"personal","documents":files})).unwrap();
    let digest = session.libraries().item(&key).unwrap().inspect()["digest"].clone();

    let mut invalid: Value = serde_json::from_str(&original).unwrap();
    invalid["source_frame"] = Value::Null;
    files.insert(path.into(), invalid.to_string());
    session.execute(LOAD, &json!({"source":"personal","documents":files})).unwrap();
    assert!(session.libraries().item(&key).is_err());
    assert_eq!(session.libraries().highest_revision("local-demo", Kind::Model, "sot-23"), 1);
    let listed = session.execute(LIST, &json!({})).unwrap();
    let personal = listed.as_array().unwrap().iter().find(|source| source["source"] == "personal").unwrap();
    assert!(personal["problems"][0].as_str().unwrap().starts_with(path));

    let reformatted = serde_json::to_string_pretty(&serde_json::from_str::<Value>(&original).unwrap()).unwrap();
    files.insert(path.into(), reformatted);
    session.execute(LOAD, &json!({"source":"personal","documents":files})).unwrap();
    assert_eq!(session.libraries().item(&key).unwrap().inspect()["digest"], digest);

    files.remove(path);
    session.execute(LOAD, &json!({"source":"personal","documents":files})).unwrap();
    assert!(session.libraries().item(&key).is_err());
    files.insert(path.into(), model("local-demo", 'b'));
    session.execute(LOAD, &json!({"source":"personal","documents":files})).unwrap();
    assert!(session.libraries().conflicting(&key));
    assert!(session.libraries().search("sot-23", Some(Kind::Model)).is_empty());

    let mut next: Value = serde_json::from_str(&files[path]).unwrap();
    next["revision"] = json!(2);
    files.insert("models/sot-23.r2.json".into(), next.to_string());
    session.execute(LOAD, &json!({"source":"personal","documents":files})).unwrap();
    assert!(session.libraries().conflicting(&key));
    assert_eq!(session.libraries().search("sot-23", Some(Kind::Model))[0].1.key.revision, 2);

    session.execute(REMOVE, &json!({"source":"personal"})).unwrap();
    session.execute(LOAD, &json!({"source":"personal","documents":files})).unwrap();
    assert!(!session.libraries().conflicting(&key));
    assert_eq!(session.libraries().item(&key).unwrap().model().unwrap().geometry.sha256, "b".repeat(64));
}

/// At the history limit, a refused reload preserves the catalog and its last available snapshot.
#[test]
fn revision_history_limit_rejects_reload_atomically() {
    let mut files = documents();
    files.retain(|path, _| path == "library.json");
    let mut record: Value = serde_json::from_str(&model("local-demo", 'a')).unwrap();
    for revision in 1..MAX_FILES {
        record["revision"] = json!(revision);
        files.insert(format!("models/sot-23.r{revision}.json"), record.to_string());
    }
    let mut catalog = Catalog::default();
    catalog.install("personal", Arc::new(NativeSource::load(&files).unwrap())).unwrap();

    files.retain(|path, _| path == "library.json");
    record["revision"] = json!(MAX_FILES);
    let current_path = format!("models/sot-23.r{MAX_FILES}.json");
    files.insert(current_path.clone(), record.to_string());
    catalog.install("personal", Arc::new(NativeSource::load(&files).unwrap())).unwrap();
    let generation = catalog.generation();
    let snapshot = catalog.sources["personal"].clone();

    record["revision"] = json!(MAX_FILES + 1);
    files.insert(format!("models/sot-23.r{}.json", MAX_FILES + 1), record.to_string());
    let error = catalog.install("personal", Arc::new(NativeSource::load(&files).unwrap())).unwrap_err();
    assert!(matches!(error, CommandError::CapExceeded(message) if message.contains("distinct revisions")));
    assert_eq!(catalog.generation(), generation);
    assert!(Arc::ptr_eq(&catalog.sources["personal"], &snapshot));
    assert_eq!(catalog.search("sot-23", Some(Kind::Model))[0].1.file, current_path);
}

/// Merging retained Git history into a registration already at `MAX_FILES` enforces the cap even
/// for a manifest-only replacement: an identical retained key still fits, while a distinct key
/// fails without changing the prior registration or catalog generation.
#[test]
fn git_history_merge_enforces_revision_cap_on_manifest_only_snapshot() {
    let mut files = documents();
    files.retain(|path, _| path == "library.json");
    let mut record: Value = serde_json::from_str(&model("local-demo", 'a')).unwrap();
    for revision in 1..MAX_FILES {
        record["revision"] = json!(revision);
        files.insert(format!("models/sot-23.r{revision}.json"), record.to_string());
    }
    let mut catalog = Catalog::default();
    let initial = Arc::new(NativeSource::load(&files).unwrap());
    catalog.install("personal", initial.clone()).unwrap();
    let existing_key = initial.items()[0].key.clone();
    let existing_hex = initial.items()[0].digest().to_owned();

    files.retain(|path, _| path == "library.json");
    record["revision"] = json!(MAX_FILES);
    files.insert(format!("models/sot-23.r{MAX_FILES}.json"), record.to_string());
    catalog.install("personal", Arc::new(NativeSource::load(&files).unwrap())).unwrap();
    assert_eq!(catalog.observed["personal"].len(), MAX_FILES);

    // A manifest-only Git snapshot retaining an already-observed key fits within MAX_FILES.
    let manifest_only: Documents = Documents::from([("library.json".into(), files["library.json"].clone())]);
    let mut same_history = GitHistory::default();
    same_history.items.push((existing_key, existing_hex.clone()));
    let mut same_source = NativeSource::load(&manifest_only).unwrap();
    same_source.set_git_origin(GitOrigin {
        origin: "https://example.invalid/lib.git".into(),
        commit: "a".repeat(40),
        folder: String::new(),
        snapshot_sha256: "1".repeat(64),
    });
    same_source.extend_git_history(same_history).unwrap();
    catalog.install("personal", Arc::new(same_source)).unwrap();
    assert_eq!(catalog.observed["personal"].len(), MAX_FILES);

    // A manifest-only Git snapshot retaining an already-observed key with a conflicting
    // fingerprint is refused without changing the prior registration or catalog generation.
    let generation = catalog.generation();
    let snapshot = catalog.sources["personal"].clone();
    let existing_key = initial.items()[0].key.clone();
    let conflicting_hex = match existing_hex.strip_prefix('0') {
        Some(rest) => format!("1{rest}"),
        None => format!("0{}", &existing_hex[1..]),
    };
    let mut conflicting_history = GitHistory::default();
    conflicting_history.items.push((existing_key.clone(), conflicting_hex));
    let mut conflicting_source = NativeSource::load(&manifest_only).unwrap();
    conflicting_source.set_git_origin(GitOrigin {
        origin: "https://example.invalid/lib.git".into(),
        commit: "c".repeat(40),
        folder: String::new(),
        snapshot_sha256: "3".repeat(64),
    });
    conflicting_source.extend_git_history(conflicting_history).unwrap();
    let error = catalog.install("personal", Arc::new(conflicting_source)).unwrap_err();
    assert!(matches!(&error, CommandError::InvalidParams(message) if message.contains("Conflicting Git revision history")), "{error}");
    assert_eq!(catalog.generation(), generation);
    assert!(Arc::ptr_eq(&catalog.sources["personal"], &snapshot));
    assert_eq!(catalog.observed["personal"].len(), MAX_FILES);
    assert_eq!(catalog.observed["personal"].get(&existing_key), Some(&Some(*initial.items()[0].digest_bytes())));

    // A manifest-only Git snapshot introducing one distinct retained key exceeds MAX_FILES and
    // leaves the previous registration and generation unchanged.
    let generation = catalog.generation();
    let snapshot = catalog.sources["personal"].clone();
    let mut extra_history = GitHistory::default();
    extra_history
        .items
        .push((Key { library: "local-demo".into(), kind: Kind::Model, id: "sot-23".into(), revision: (MAX_FILES + 1) as u32 }, existing_hex));
    let mut over_cap = NativeSource::load(&manifest_only).unwrap();
    over_cap.set_git_origin(GitOrigin {
        origin: "https://example.invalid/lib.git".into(),
        commit: "b".repeat(40),
        folder: String::new(),
        snapshot_sha256: "2".repeat(64),
    });
    over_cap.extend_git_history(extra_history).unwrap();
    let error = catalog.install("personal", Arc::new(over_cap)).unwrap_err();
    assert!(matches!(error, CommandError::CapExceeded(message) if message.contains("distinct revisions")));
    assert_eq!(catalog.generation(), generation);
    assert!(Arc::ptr_eq(&catalog.sources["personal"], &snapshot));
    assert_eq!(catalog.observed["personal"].len(), MAX_FILES);
}

/// Offline restore never overwrites a live source already loaded under the same ID (for example
/// via `library.load_source` after startup deferred an older cached snapshot), and keeps the
/// deferred snapshot ready to restore offline if that temporary live occupant is later removed.
#[test]
fn offline_restore_does_not_overwrite_live_source_installed_under_same_id() {
    let mut consumer = resistor_documents();
    let symbol = consumer.remove("symbols/resistor.json").unwrap();
    let provider = Documents::from([("library.json".into(), consumer["library.json"].clone()), ("symbols/resistor.json".into(), symbol)]);
    let mut session = Session::default();
    let mut deferred = BTreeMap::from([("shared-id".into(), git(consumer))]);
    assert!(session.install_library_source("shared-id", deferred["shared-id"].clone()).is_err());

    // A live engine command installs a different source under the same ID and satisfies dependencies.
    let live_docs = documents();
    session.execute(LOAD, &json!({"source":"shared-id","documents":live_docs})).unwrap();
    session.execute(LOAD, &json!({"source":"provider","documents":provider})).unwrap();
    let live_generation = session.libraries().generation();
    let live_source = session.libraries().sources["shared-id"].clone();

    let errors = session.restore_git_sources(&mut deferred);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(deferred.contains_key("shared-id"), "occupied deferred entry must stay retained for later offline restore");
    assert_eq!(session.libraries().generation(), live_generation);
    assert!(Arc::ptr_eq(&session.libraries().sources["shared-id"], &live_source));

    // Removing the temporary live occupant lets the retained deferred Git snapshot restore offline.
    session.execute(REMOVE, &json!({"source":"shared-id"})).unwrap();
    let errors = session.restore_git_sources(&mut deferred);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(deferred.is_empty(), "deferred Git snapshot should install once live occupant is removed");
    assert!(session.libraries().sources["shared-id"].git.is_some());
}

/// The session has no source-count cap: forty distinct external libraries load and stay searchable.
#[test]
fn forty_native_sources_load_without_a_source_count_cap() {
    let mut session = Session::default();
    for index in 0..40 {
        let library = format!("many-{index}");
        let mut documents = documents();
        documents.insert(
            "library.json".into(),
            json!({"format":"pcbcraft-library/1","id":library,"name":format!("Many {index}"),"license":"MIT OR Apache-2.0"}).to_string(),
        );
        let mut footprint: Value = serde_json::from_str(&documents["footprints/resistor.json"]).unwrap();
        footprint["library"] = json!(library);
        documents.insert("footprints/resistor.json".into(), footprint.to_string());
        session.execute(LOAD, &json!({"source":format!("many-{index}"),"documents":documents})).unwrap();
    }
    let listed = session.execute(LIST, &json!({})).unwrap();
    let many: Vec<_> = listed.as_array().unwrap().iter().filter(|s| s["source"].as_str().is_some_and(|s| s.starts_with("many-"))).collect();
    assert_eq!(many.len(), 40);
    assert!(many.iter().all(|s| s["problems"].as_array().unwrap().is_empty()), "{many:?}");
    let found = session.execute(SEARCH, &json!({"kind":"symbol","query":"resistor"})).unwrap();
    for index in 0..40 {
        let source = format!("many-{index}");
        assert!(found.as_array().unwrap().iter().any(|item| item["source"] == source.as_str()), "{source} has no searchable symbol");
    }
}

/// One small distinct library, named `library`, with a resistor symbol and footprint.
fn small_library(library: &str, name: &str) -> Arc<NativeSource> {
    let mut documents = documents();
    documents
        .insert("library.json".into(), json!({"format":"pcbcraft-library/1","id":library,"name":name,"license":"MIT OR Apache-2.0"}).to_string());
    let mut footprint: Value = serde_json::from_str(&documents["footprints/resistor.json"]).unwrap();
    footprint["library"] = json!(library);
    documents.insert("footprints/resistor.json".into(), footprint.to_string());
    Arc::new(NativeSource::load(&documents).unwrap())
}

/// Whether `library`'s resistor symbol is still offered by search.
fn searchable(catalog: &Catalog, library: &str) -> bool {
    catalog.search("resistor", Some(Kind::Symbol)).iter().any(|(_, item)| item.key.library == library)
}

#[test]
fn the_catalog_budget_is_the_total_the_former_source_count_limit_allowed() {
    assert_eq!(MAX_CATALOG_BYTES, 32 * MAX_SOURCE_BYTES);
    assert_eq!(MAX_CATALOG_BYTES, 1 << 30);
}

#[test]
fn an_addition_over_the_catalog_budget_is_refused_and_a_retry_succeeds_after_a_removal() {
    let (a, b, c) = (small_library("lib-a", "A"), small_library("lib-b", "B"), small_library("lib-c", "C"));
    let mut catalog = Catalog { budget: Some(a.bytes() + b.bytes()), ..Catalog::default() };
    catalog.install("a", a).unwrap();
    catalog.install("b", b).unwrap();
    let generation = catalog.generation();
    let error = catalog.install("c", c.clone()).unwrap_err();
    assert!(matches!(&error, CommandError::CapExceeded(message) if message.contains("total library data")), "{error}");
    assert_eq!(catalog.generation(), generation);
    assert!(searchable(&catalog, "lib-a") && searchable(&catalog, "lib-b"));
    assert!(!searchable(&catalog, "lib-c"));
    catalog.remove("a").unwrap();
    catalog.install("c", c).unwrap();
    assert!(searchable(&catalog, "lib-b") && searchable(&catalog, "lib-c"));
}

#[test]
fn a_refresh_counts_the_replacement_in_place_of_the_old_source_and_an_over_budget_one_keeps_the_old() {
    let (a, b) = (small_library("lib-a", "A"), small_library("lib-b", "B"));
    let mut catalog = Catalog { budget: Some(a.bytes() + b.bytes()), ..Catalog::default() };
    catalog.install("a", a).unwrap();
    catalog.install("b", b).unwrap();
    // An unchanged refresh at a full budget: the old copy does not count twice.
    catalog.install("a", small_library("lib-a", "A")).unwrap();
    let error = catalog.install("a", small_library("lib-a", &"Bigger".repeat(5))).unwrap_err();
    assert!(matches!(&error, CommandError::CapExceeded(message) if message.contains("total library data")), "{error}");
    assert_eq!(catalog.inspect().as_array().unwrap().iter().find(|s| s["source"] == "a").unwrap()["name"], "A");
    assert!(searchable(&catalog, "lib-a") && searchable(&catalog, "lib-b"));
}

#[test]
fn git_history_tracks_noted_revisions_through_refresh_restore_and_note_conflict() {
    use crate::library::revision_change::{Change, Reason};

    let plain_docs = documents();
    let native_symbol = plain_docs["symbols/resistor.json"].clone();
    let plain_source = NativeSource::load(&plain_docs).unwrap();
    let plain_item = plain_source.items().iter().find(|item| item.key.kind == Kind::Symbol).unwrap();

    let change_a = Change { reason: Reason::ErrorFix, note: "Fix datasheet pin label".into() };
    let mut noted_docs = plain_docs.clone();
    noted_docs.remove("symbols/resistor.json");
    noted_docs.insert("symbols/resistor.pcrelease.json".into(), change_a.encode_record(&native_symbol).unwrap());

    let origin = |commit: &str| GitOrigin {
        origin: "[https://example.invalid/lib.git](https://example.invalid/lib.git)".into(),
        commit: commit.repeat(40),
        folder: String::new(),
        snapshot_sha256: commit.repeat(64),
    };

    // Initial noted Git install exercises extend_git_history before install, succeeds without
    // self-conflicting, and keeps the native-only item digest unchanged for project pins.
    let mut initial = NativeSource::load(&noted_docs).unwrap();
    initial.set_git_origin(origin("a"));
    let noted_item = initial.items().iter().find(|item| item.key.kind == Kind::Symbol).unwrap();
    let noted_source_digest = noted_item.source_digest_hex();
    assert_eq!(noted_item.digest(), plain_item.digest());
    assert_ne!(noted_source_digest, noted_item.digest());
    let key = noted_item.key.clone();
    let cached_history = initial.extend_git_history(GitHistory::default()).unwrap().clone();
    assert!(cached_history.items.iter().any(|(k, h)| k == &key && h == &noted_source_digest));

    let mut session = Session::default();
    session.install_library_source("team", Arc::new(initial)).unwrap();
    assert!(!session.libraries().conflicting(&key));

    // Unchanged refresh carries the cached history cleanly.
    let mut refresh = NativeSource::load(&noted_docs).unwrap();
    refresh.set_git_origin(origin("b"));
    assert_eq!(refresh.extend_git_history(cached_history.clone()).unwrap(), &cached_history);
    session.install_library_source("team", Arc::new(refresh)).unwrap();
    assert!(!session.libraries().conflicting(&key));

    // Offline cache restore on a fresh session validates extend_git_history and installs cleanly.
    let mut restored = NativeSource::load(&noted_docs).unwrap();
    restored.set_git_origin(origin("a"));
    assert_eq!(restored.extend_git_history(cached_history.clone()).unwrap(), &cached_history);
    let mut offline = Session::default();
    let mut deferred = BTreeMap::from([("team".into(), Arc::new(restored))]);
    let errors = offline.restore_git_sources(&mut deferred);
    assert!(errors.is_empty(), "{errors:?}");
    assert!(deferred.is_empty());
    assert!(!offline.libraries().conflicting(&key));

    // Note-only mutation at the same address is refused both when extending history and on install.
    let change_b = Change { reason: Reason::ErrorFix, note: "Different publisher note".into() };
    let mut mutated_docs = plain_docs.clone();
    mutated_docs.remove("symbols/resistor.json");
    mutated_docs.insert("symbols/resistor.pcrelease.json".into(), change_b.encode_record(&native_symbol).unwrap());

    let mut mutated = NativeSource::load(&mutated_docs).unwrap();
    mutated.set_git_origin(origin("c"));
    let err = mutated.extend_git_history(cached_history.clone()).unwrap_err();
    assert!(err.contains("Conflicting Git revision"), "{err}");

    let mut mutated_fresh = NativeSource::load(&mutated_docs).unwrap();
    mutated_fresh.set_git_origin(origin("c"));
    mutated_fresh.extend_git_history(GitHistory::default()).unwrap();
    assert!(session.libraries().sources["team"].git_dispute()(&mutated_fresh).is_some());
    let err = session.install_library_source("team", Arc::new(mutated_fresh)).unwrap_err();
    assert!(matches!(&err, CommandError::InvalidParams(message) if message.contains("Conflicting Git revision")), "{err}");

    // Dropping the note at the same address is also refused as a note-only mutation.
    let mut unnoted = NativeSource::load(&plain_docs).unwrap();
    unnoted.set_git_origin(origin("d"));
    let err = unnoted.extend_git_history(cached_history).unwrap_err();
    assert!(err.contains("Conflicting Git revision"), "{err}");
}
