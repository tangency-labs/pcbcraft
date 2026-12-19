use super::*;
use pcbcraft_engine::{command_rank::SEEDED_USAGE_ORDER, command_search::search_descriptors};
use pcbcraft_mcp::{COMPACT_LIST_BUDGET, Catalog, MAX_DESCRIBE_COMMANDS, compact_list_commands};

/// Characters of both text parts of a tool result.
fn size(reply: &Value) -> usize {
    reply["content"].as_array().unwrap().iter().map(|part| part["text"].as_str().unwrap().chars().count()).sum()
}

/// Exact budget enforcement on the live editor's catalog, the largest one. Its
/// `list_commands(detail: false)` reply is the generator's at [`COMPACT_LIST_BUDGET`] and holds
/// at most that many characters across both text parts. At ever smaller budgets the generator
/// stays within each one exactly: commands follow in usage-rank order, tier 1 (opening summary
/// sentence) before tier 2 (title) before one folded line per namespace, the lines count every
/// command left out, and listing the next command by title would have broken the budget. Every
/// seeded command an editor runs is in its catalog, so no seeded rank is stale.
#[test]
fn live_compact_list_commands_holds_its_budget_exactly() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    let (port, token) = connect(&mut h);
    let connection = (port, token.as_str());

    let full = tool(&mut h, connection, "list_commands", json!({}));
    let mut metadata = full["structuredContent"].clone();
    let commands = metadata.as_object_mut().unwrap().remove("commands").unwrap();
    let ids: Vec<&str> = commands.as_array().unwrap().iter().map(|command| command["id"].as_str().unwrap()).collect();
    for seeded in SEEDED_USAGE_ORDER.iter().filter(|id| !pcbcraft_engine::headless_only(id)) {
        assert!(ids.contains(seeded), "seeded command {seeded} is not in the live catalog");
    }
    let catalog = Catalog::new(commands.clone(), metadata);
    assert_eq!(catalog.revision(), full["structuredContent"]["catalog_revision"]);

    let compact = tool(&mut h, connection, "list_commands", json!({"detail": false}));
    assert_eq!(compact, compact_list_commands(&catalog, None, false, COMPACT_LIST_BUDGET));
    assert!(size(&compact) <= COMPACT_LIST_BUDGET, "{} characters", size(&compact));

    let ranked: Vec<&Value> = catalog.by_rank().iter().map(|&position| &catalog.commands()[position]).collect();
    assert_eq!(ranked[0]["id"], SEEDED_USAGE_ORDER[0]);
    let mut page = compact;
    let mut seen = 0;
    loop {
        assert!(size(&page) <= COMPACT_LIST_BUDGET);
        let result = &page["structuredContent"];
        for entry in result["commands"].as_array().unwrap().iter().filter(|entry| entry["id"].is_string() && entry["summary"].is_string()) {
            assert_eq!(entry["id"], ranked[seen]["id"]);
            seen += 1;
        }
        let Some(cursor) = result.get("next_cursor") else { break };
        page = tool(&mut h, connection, "list_commands", json!({"detail": false, "cursor": cursor}));
        assert!(!page["structuredContent"]["commands"].as_array().unwrap().is_empty());
    }
    assert_eq!(seen, ranked.len());
    let mut folded_namespaces = false;
    for budget in [COMPACT_LIST_BUDGET, 30_000, 20_000, 10_000, 5_000, 2_500] {
        let reply = compact_list_commands(&catalog, None, false, budget);
        let total = size(&reply);
        assert!(total <= budget, "{total} characters over a budget of {budget}");
        let entries = payload(reply);
        let entries = entries.as_array().unwrap();
        let listed: Vec<&Value> = entries.iter().take_while(|entry| entry.get("more").is_none()).collect();
        let lines = &entries[listed.len()..];
        let tier_two = listed.iter().position(|entry| entry.get("summary").is_none()).unwrap_or(listed.len());
        assert!(tier_two > 0, "budget {budget}: tier 1 keeps the top commands");
        for (position, entry) in listed.iter().enumerate() {
            let command = ranked[position];
            assert_eq!(entry["id"], command["id"], "budget {budget}: out of rank order");
            assert!(entry.get("params").is_none());
            if position < tier_two {
                assert!(command["summary"].as_str().unwrap().starts_with(entry["summary"].as_str().unwrap()) && entry.get("title").is_none());
            } else {
                assert!(entry.get("summary").is_none() && entry["title"] == command["title"], "{entry}");
            }
        }
        let rest = &ranked[listed.len()..];
        let more: u64 = lines.iter().map(|line| line["more"].as_u64().unwrap()).sum();
        assert_eq!(usize::try_from(more).unwrap(), rest.len(), "budget {budget}: every command listed or folded");
        for line in lines {
            assert!(line.get("id").is_none());
            if let Some(namespace) = line["namespace"].as_str() {
                folded_namespaces = true;
                let members = rest.iter().filter(|command| command["id"].as_str().unwrap().split_once('.').is_some_and(|(n, _)| n == namespace));
                assert_eq!(line["more"].as_u64().unwrap(), u64::try_from(members.count()).unwrap(), "{line}");
                assert!(
                    line["summary"].as_str().unwrap().ends_with(&format!("more {namespace} commands: use search")) || line["more"] == 1,
                    "{line}"
                );
            }
        }
        if let Some(next) = rest.first() {
            let mut titled = (*next).clone();
            titled.as_object_mut().unwrap().remove("params");
            titled.as_object_mut().unwrap().remove("summary");
            assert!(total + titled.to_string().chars().count() + 1 > budget, "budget {budget}: room left for {next}");
        }
    }
    assert!(folded_namespaces, "small budgets fold the live catalog per namespace");
}

/// Every command of the live editor's catalog stays reachable, whichever tier its rank puts it
/// in: the tier-3 commands of the real compact reply, and those of a tight budget that folds
/// nearly the whole catalog, are each found by `list_commands` search for their ID (the live
/// tool for some, the same search core for all) and described by `describe_commands`, exactly
/// as the detailed list describes them.
#[test]
fn live_tier_three_commands_are_found_by_search_and_described() {
    let mut h = harness();
    resistor_at_origin(&mut h);
    let (port, token) = connect(&mut h);
    let connection = (port, token.as_str());

    let full = tool(&mut h, connection, "list_commands", json!({}));
    let mut metadata = full["structuredContent"].clone();
    let commands = metadata.as_object_mut().unwrap().remove("commands").unwrap();
    let catalog = Catalog::new(commands.clone(), metadata);
    let commands = commands.as_array().unwrap();

    let ranked: Vec<&Value> = catalog.by_rank().iter().map(|&position| &catalog.commands()[position]).collect();
    // How many commands a compact reply lists; the rest, in rank order, are in tier 3.
    let listed = |reply: Value| {
        let entries = payload(reply);
        let listed = entries.as_array().unwrap().iter().filter(|entry| entry.get("id").is_some()).count();
        let folded: u64 = entries.as_array().unwrap().iter().filter_map(|line| line["more"].as_u64()).sum();
        assert_eq!(listed + usize::try_from(folded).unwrap(), ranked.len());
        listed
    };
    let real = &ranked[listed(tool(&mut h, connection, "list_commands", json!({"detail": false})))..];
    let tight = &ranked[listed(compact_list_commands(&catalog, None, false, 2_500))..];
    assert!(tight.len() > commands.len() / 2, "a tight budget folds most of the catalog");
    assert!(real.iter().all(|command| tight.contains(command)));

    for (position, command) in tight.iter().enumerate() {
        let id = command["id"].as_str().unwrap();
        let hits = search_descriptors(commands, id);
        assert!(hits.iter().any(|hit| commands[hit.index]["id"] == id), "search for {id} misses it");
        if position % 25 == 0 || real.contains(command) {
            let found = payload(tool(&mut h, connection, "list_commands", json!({"filter": id, "detail": false})));
            assert!(found.as_array().unwrap().iter().any(|hit| hit["id"] == id), "list_commands search for {id} misses it");
        }
    }
    for batch in tight.chunks(MAX_DESCRIBE_COMMANDS) {
        let ids: Vec<&Value> = batch.iter().map(|command| &command["id"]).collect();
        let described = payload(tool(&mut h, connection, "describe_commands", json!({"commands": ids})));
        assert_eq!(described.as_array().unwrap(), &batch.iter().map(|command| (*command).clone()).collect::<Vec<_>>());
    }
}
