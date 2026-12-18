//! The compact `list_commands` list (`detail: false`): three usage-ranked tiers within
//! [`COMPACT_LIST_BUDGET`] characters, with search reaching every folded command.

use std::{collections::BTreeMap, sync::Arc};

use pcbcraft_engine::{
    SessionScope,
    command_api::catalog_revision,
    command_rank::{SEEDED_USAGE_ORDER, usage_rank},
    command_search::search_descriptors,
};

use super::{Headless, Server, Value, body, call, json};
use crate::{Backend, COMPACT_LIST_BUDGET, Catalog, Failure, MAX_DESCRIBE_COMMANDS, compact_list_commands};

/// A compact reply read back by tier.
struct Tiers {
    /// Tier-1 IDs (opening summary sentence), most used first.
    first: Vec<String>,
    /// Tier-2 IDs (title), most used first.
    second: Vec<String>,
    /// Tier-3 lines: the namespace (`None` for the single fallback line) and how many it folds.
    folded: Vec<(Option<String>, usize)>,
}

impl Tiers {
    fn folded_count(&self) -> usize {
        self.folded.iter().map(|(_, more)| more).sum()
    }
}

/// Characters of both text parts of a tool result.
fn size(reply: &Value) -> usize {
    reply["content"].as_array().unwrap().iter().map(|part| part["text"].as_str().unwrap().chars().count()).sum()
}

/// Characters of both text parts as JSON strings, escaped as the JSON-RPC reply carries them.
fn escaped_size(reply: &Value) -> usize {
    reply["content"].as_array().unwrap().iter().map(|part| part["text"].to_string().chars().count()).sum()
}

fn namespace(id: &str) -> &str {
    id.split_once('.').map_or(id, |(namespace, _)| namespace)
}

/// Check a compact reply for `catalog` against `budget` and read its tiers back: both text parts
/// hold at most `budget` characters; the metadata part carries the revision of the whole catalog;
/// tier 1, tier 2 and the folded lines follow one another; listed commands appear once each, most
/// used first, with exactly the fields of their tier and the scope's `allowed` marks; the folded
/// lines count exactly the commands left out, per namespace; and the list is tight: whenever a
/// command is folded, listing the next one by title would have broken the budget. While anything
/// is folded, tier 1 stays within its guaranteed half of the list's characters.
fn check(catalog: &Catalog, reply: &Value, scope: Option<SessionScope>, allowed_only: bool, budget: usize) -> Tiers {
    let parts = reply["content"].as_array().unwrap();
    assert_eq!(parts.len(), 2, "{reply}");
    let total = size(reply);
    assert!(total <= budget, "compact list of {total} characters over its budget of {budget}");
    let listed: Value = serde_json::from_str(parts[0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(reply["structuredContent"]["commands"], listed);
    let about: Value = serde_json::from_str(parts[1]["text"].as_str().unwrap()).unwrap();
    assert_eq!(about["catalog_revision"], json!(catalog_revision(catalog.commands())));
    assert_eq!(about.get("scope"), scope.map(|scope| json!(scope.as_str())).as_ref());
    let metadata = parts[1]["text"].as_str().unwrap().chars().count();

    let refused = |id: &str| scope.is_some_and(|scope| !scope.admits(id));
    let expected: Vec<&Value> = catalog
        .by_rank()
        .iter()
        .map(|&position| &catalog.commands()[position])
        .filter(|command| !allowed_only || !refused(command["id"].as_str().unwrap()))
        .collect();
    let mut tiers = Tiers { first: Vec::new(), second: Vec::new(), folded: Vec::new() };
    let mut first_chars = 0;
    for entry in listed.as_array().unwrap() {
        if entry.get("more").is_some() {
            let more = usize::try_from(entry["more"].as_u64().unwrap()).unwrap();
            let noun = if more == 1 { "command" } else { "commands" };
            match entry["namespace"].as_str() {
                Some(namespace) => {
                    assert_eq!(
                        entry,
                        &json!({"namespace": namespace, "more": more, "summary": format!("{more} more {namespace} {noun}: use search")})
                    );
                    tiers.folded.push((Some(namespace.to_owned()), more));
                }
                None => {
                    assert_eq!(entry, &json!({"more": more, "summary": format!("{more} more {noun}: use search")}));
                    tiers.folded.push((None, more));
                }
            }
            continue;
        }
        assert!(tiers.folded.is_empty(), "a command after a folded line: {entry}");
        let command = expected[tiers.first.len() + tiers.second.len()];
        let id = command["id"].as_str().unwrap();
        assert_eq!(entry["id"], id, "listed out of rank order");
        assert!(entry.get("params").is_none(), "{entry}");
        assert_eq!(entry.get("allowed"), refused(id).then_some(&json!(false)), "{entry}");
        assert_eq!(entry.get("scope"), command.get("scope"), "{entry}");
        if let Some(summary) = entry.get("summary") {
            assert!(tiers.second.is_empty(), "a tier-1 entry after tier 2: {entry}");
            let summary = summary.as_str().unwrap();
            assert!(command["summary"].as_str().unwrap().starts_with(summary) && !summary.contains(". "), "{entry}");
            assert!(entry.get("title").is_none(), "{entry}");
            first_chars += entry.to_string().chars().count();
            tiers.first.push(id.to_owned());
        } else {
            assert_eq!(entry.get("title"), command.get("title"), "{entry}");
            tiers.second.push(id.to_owned());
        }
    }

    let rest = &expected[tiers.first.len() + tiers.second.len()..];
    let mut per_namespace: BTreeMap<String, usize> = BTreeMap::new();
    for command in rest {
        *per_namespace.entry(namespace(command["id"].as_str().unwrap()).to_owned()).or_default() += 1;
    }
    match tiers.folded.first() {
        Some((None, _)) => assert_eq!(tiers.folded, [(None, rest.len())]),
        _ => assert_eq!(tiers.folded, per_namespace.into_iter().map(|(namespace, more)| (Some(namespace), more)).collect::<Vec<_>>()),
    }
    assert_eq!(tiers.first.len() + tiers.second.len() + tiers.folded_count(), expected.len(), "every command accounted for once");
    if let Some(next) = rest.first().filter(|_| !tiers.folded.is_empty()) {
        let mut titled = (*next).clone();
        titled.as_object_mut().unwrap().remove("params");
        titled.as_object_mut().unwrap().remove("summary");
        if refused(next["id"].as_str().unwrap()) {
            titled["allowed"] = json!(false);
        }
        let next_chars = titled.to_string().chars().count();
        assert!(total + next_chars + 1 > budget, "{total} characters leave room for {next} within {budget}");
        let share = budget.saturating_sub(metadata) / 2;
        assert!(first_chars + tiers.first.len().saturating_sub(1) <= share, "tier 1 beyond its share");
    }
    tiers
}

/// A headless session's discovered catalog.
fn headless(scope: SessionScope) -> Arc<Catalog> {
    Headless::with_scope(scope, None).catalog().unwrap()
}

/// Static usage ranks are attached beside the catalog's descriptors: seeded commands come first
/// in seed order, the rest in discovery order, and neither the descriptors, their contracts nor
/// the catalog revision carry a rank.
#[test]
fn catalog_entries_carry_static_usage_ranks_beside_their_descriptors() {
    let catalog = headless(SessionScope::Edit);
    let commands = catalog.commands();
    assert!(commands.iter().all(|command| command.get("rank").is_none()));
    let ranked: Vec<u32> = catalog.by_rank().iter().map_while(|&position| catalog.rank(position)).collect();
    assert!(ranked.windows(2).all(|pair| pair[0] < pair[1]), "{ranked:?}");
    assert_eq!(catalog.rank(catalog.by_rank()[0]), Some(1));
    assert_eq!(commands[catalog.by_rank()[0]]["id"], SEEDED_USAGE_ORDER[0]);
    let unranked: Vec<usize> = catalog.by_rank()[ranked.len()..].to_vec();
    assert!(unranked.windows(2).all(|pair| pair[0] < pair[1]) && unranked.iter().all(|&position| catalog.rank(position).is_none()));
    assert_eq!(ranked.len() + unranked.len(), commands.len());
    for (position, command) in commands.iter().enumerate() {
        assert_eq!(catalog.rank(position), usage_rank(command["id"].as_str().unwrap()), "{command}");
    }
    assert_eq!(catalog.rank(commands.len()), None);
    let engine = crate::backend::describe_engine_commands(pcbcraft_engine::command_api::DEPRECATIONS);
    assert_eq!(commands, engine.as_slice(), "descriptors are unchanged");
    assert_eq!(catalog.revision(), catalog_revision(&engine));
}

/// Budget enforcement on the headless catalogs, through the generator and through MCP: at the
/// real budget and at ever smaller ones, which move commands to tier 2 and then fold them per
/// namespace, the list stays within the budget, tight, with every command once, and with
/// `allowed_only` and the `allowed` marks honored. The `list_commands` reply is the generator's at
/// [`COMPACT_LIST_BUDGET`], whatever `if_none_match` names except the current revision.
#[test]
fn compact_list_commands_keeps_the_headless_catalog_within_its_budget() {
    for scope in [SessionScope::ReadOnly, SessionScope::Edit] {
        let catalog = headless(scope);
        let mut s = Server::new(Box::new(Headless::with_scope(scope, None)));
        for allowed_only in [false, true] {
            let args = json!({"detail": false, "allowed_only": allowed_only});
            let reply = call(&mut s, "list_commands", args);
            assert_eq!(reply, compact_list_commands(&catalog, Some(scope), allowed_only, COMPACT_LIST_BUDGET));
            assert_eq!(call(&mut s, "list_commands", json!({"detail": false, "allowed_only": allowed_only, "if_none_match": "stale"})), reply);
            let full = check(&catalog, &reply, Some(scope), allowed_only, COMPACT_LIST_BUDGET);
            assert!(!full.first.is_empty(), "tier 1 keeps the top commands");
            assert!(escaped_size(&reply) < 50_000, "{} escaped characters", escaped_size(&reply));

            let mut summaries = full.first;
            let mut page = reply;
            while let Some(cursor) = page["structuredContent"].get("next_cursor") {
                page = call(&mut s, "list_commands", json!({"cursor": cursor, "detail": false}));
                assert!(size(&page) <= COMPACT_LIST_BUDGET);
                let entries = body(&page);
                assert!(!entries.as_array().unwrap().is_empty());
                for entry in entries.as_array().unwrap() {
                    let id = entry["id"].as_str().unwrap();
                    assert!(entry["summary"].is_string());
                    assert_eq!(entry.get("allowed"), (!scope.admits(id)).then_some(&json!(false)));
                    summaries.push(id.to_owned());
                }
                assert!(summaries.len() <= catalog.commands().len());
            }
            let expected: Vec<_> = catalog
                .by_rank()
                .iter()
                .map(|&i| catalog.commands()[i]["id"].as_str().unwrap())
                .filter(|id| !allowed_only || scope.admits(id))
                .collect();
            assert_eq!(summaries, expected);

            let mut saw = (false, false);
            for budget in [30_000, 20_000, 12_000, 8_000, 5_000, 3_000, 1_500, 800] {
                let reply = compact_list_commands(&catalog, Some(scope), allowed_only, budget);
                let tiers = check(&catalog, &reply, Some(scope), allowed_only, budget);
                assert!(!tiers.first.is_empty(), "budget {budget}: tier 1 keeps its share");
                saw.0 |= !tiers.second.is_empty();
                saw.1 |= tiers.folded.iter().any(|(namespace, _)| namespace.is_some());
            }
            assert_eq!(saw, (true, true), "smaller budgets reach tiers 2 and 3");
        }
        let revision = catalog.revision().to_owned();
        let unchanged = call(&mut s, "list_commands", json!({"detail": false, "if_none_match": revision}));
        assert_eq!(unchanged["structuredContent"], json!({"unchanged": true, "catalog_revision": revision, "scope": scope.as_str()}));
    }
}

/// A backend serving a fixed catalog, as a live editor's would be served.
struct Fixed(Vec<Value>);

impl Backend for Fixed {
    fn call(&mut self, method: &str, _params: Value) -> Result<Value, Failure> {
        assert_eq!(method, "engine.commands");
        Ok(Value::Array(self.0.clone()))
    }
    fn describe(&self) -> String {
        "a fixed catalog".to_owned()
    }
}

/// `count` synthetic commands spread over `namespaces` namespaces, each with a title and a
/// two-sentence summary, followed by the first three seeded commands.
fn synthetic(count: usize, namespaces: usize) -> Vec<Value> {
    let mut commands: Vec<Value> = (0..count)
        .map(|index| {
            let namespace = format!("ns{:03}", index % namespaces);
            json!({
                "id": format!("{namespace}.command_{index:04}"),
                "title": format!("Synthetic command {index} of {namespace}"),
                "summary": format!("Run synthetic step {index} in namespace {namespace}. A second sentence that the compact list leaves out."),
                "params": {"type": "object", "properties": {"value": {"type": "integer", "description": "Any value."}}, "required": [], "additionalProperties": false},
            })
        })
        .collect();
    commands.extend(SEEDED_USAGE_ORDER[..3].iter().map(|id| json!({"id": id, "title": format!("Seeded {id}"), "summary": "A seeded command."})));
    commands
}

#[test]
fn compact_pages_deliver_each_ranked_summary_once() {
    for count in [0, 5_000] {
        let commands = synthetic(count, 40);
        let catalog = Fixed(commands.clone()).catalog().unwrap();
        let mut server = Server::new(Box::new(Fixed(commands)));
        let mut page = call(&mut server, "list_commands", json!({"detail": false}));
        let explicit = call(&mut server, "list_commands", json!({"detail": false, "allowed_only": false, "filter": ""}));
        assert_eq!(page.to_string(), explicit.to_string());
        assert_eq!(page["structuredContent"].get("next_cursor").is_some(), count > 0);
        let mut seen = 0;
        loop {
            assert!(size(&page) <= COMPACT_LIST_BUDGET);
            let entries = body(&page);
            assert_eq!(entries, page["structuredContent"]["commands"]);
            let before = seen;
            for entry in entries.as_array().unwrap() {
                if before == 0 && (entry.get("more").is_some() || entry.get("title").is_some()) {
                    continue;
                }
                let command = &catalog.commands()[catalog.by_rank()[seen]];
                assert_eq!(entry["id"], command["id"]);
                let summary = command["summary"].as_str().unwrap();
                assert_eq!(entry["summary"], summary.split_inclusive(". ").next().unwrap().trim_end());
                seen += 1;
            }
            assert!(seen > before);
            let Some(cursor) = page["structuredContent"].get("next_cursor") else { break };
            page = call(&mut server, "list_commands", json!({"cursor": cursor, "if_none_match": catalog.revision()}));
        }
        assert_eq!(seen, catalog.commands().len());
    }
}

#[test]
fn compact_cursor_rejects_a_rank_tie_reordered_across_the_page_boundary() {
    let mut commands = synthetic(5_000, 40);
    let catalog = Fixed(commands.clone()).catalog().unwrap();
    let mut server = Server::new(Box::new(Fixed(commands.clone())));
    let first = call(&mut server, "list_commands", json!({"detail": false}));
    let cutoff = check(&catalog, &first, None, false, COMPACT_LIST_BUDGET).first.len();
    let last = catalog.by_rank()[cutoff - 1];
    let pending = catalog.by_rank()[cutoff];
    assert_eq!(catalog.rank(last), None);
    assert_eq!(catalog.rank(pending), None);
    commands.swap(last, pending);

    let mut reordered = Server::new(Box::new(Fixed(commands)));
    let cursor = &first["structuredContent"]["next_cursor"];
    let reply = call(&mut reordered, "list_commands", json!({"cursor": cursor}));
    let result = &reply["structuredContent"];
    assert_eq!(result["catalog_revision"], catalog.revision());
    assert_eq!(result["catalog_changed"], true);
    let message = result["message"].as_str().unwrap();
    assert!(message.contains("first page"));
    assert!(message.contains("cursor"));
    assert!(message.contains("if_none_match"));
    assert!(result.get("commands").is_none());
    assert!(size(&reply) <= COMPACT_LIST_BUDGET);
}

#[test]
fn compact_cursor_rejects_catalog_and_scope_changes_and_invalid_input() {
    let commands = synthetic(600, 4);
    let mut server = Server::new(Box::new(Fixed(commands.clone())));
    let first = call(&mut server, "list_commands", json!({"detail": false}));
    let cursor = first["structuredContent"]["next_cursor"].as_str().unwrap();
    let mut changed = Server::new(Box::new(Fixed(synthetic(601, 4))));
    let stale = call(&mut changed, "list_commands", json!({"cursor": cursor}));
    let catalog = Fixed(commands).catalog().unwrap();
    let scoped = compact_list_commands(&catalog, Some(SessionScope::Edit), false, COMPACT_LIST_BUDGET);
    let other_scope = call(&mut server, "list_commands", json!({"cursor": scoped["structuredContent"]["next_cursor"]}));
    for reply in [stale, other_scope] {
        assert_eq!(reply["structuredContent"]["catalog_changed"], true);
        assert!(reply["structuredContent"]["message"].as_str().unwrap().contains("first page"));
        assert!(size(&reply) <= COMPACT_LIST_BUDGET);
    }
    let mut fields: Value = serde_json::from_str(cursor).unwrap();
    fields[3] = json!(9999);
    let out_of_range = fields.to_string();
    fields[3] = json!(1);
    fields[4] = json!("broken");
    let bad_order = fields.to_string();
    for bad in ["", "broken", "[]", &out_of_range, &bad_order] {
        let reply = call(&mut server, "list_commands", json!({"cursor": bad}));
        assert_eq!(reply["structuredContent"]["error"]["code"], "invalid_params");
        assert!(size(&reply) <= COMPACT_LIST_BUDGET);
    }
}

/// A 5,000-command catalog stays within 40,000 characters in `list_commands(detail: false)`
/// (under 50,000 even JSON-escaped): ranked commands lead tier 1, every namespace's overflow folds
/// into one line, every command is listed or counted once, and the tools reach every command:
/// each folded line's namespace search returns exactly the namespace's commands (folded ones
/// included), an exact-ID search ranks the command first, and `describe_commands` describes
/// every folded command.
#[test]
fn a_five_thousand_command_catalog_stays_within_the_budget_and_search_reaches_every_command() {
    let commands = synthetic(5_000, 40);
    let catalog = Fixed(commands.clone()).catalog().unwrap();
    let mut s = Server::new(Box::new(Fixed(commands.clone())));
    let reply = call(&mut s, "list_commands", json!({"detail": false}));
    assert!(size(&reply) <= 40_000, "{} characters", size(&reply));
    assert!(escaped_size(&reply) < 50_000, "{} escaped characters", escaped_size(&reply));
    assert_eq!(reply, compact_list_commands(&catalog, None, false, COMPACT_LIST_BUDGET));
    let tiers = check(&catalog, &reply, None, false, COMPACT_LIST_BUDGET);
    assert_eq!(tiers.first[..3], SEEDED_USAGE_ORDER[..3].iter().map(|id| (*id).to_owned()).collect::<Vec<_>>());
    assert!(!tiers.second.is_empty());
    assert_eq!(tiers.folded.len(), 40, "one line per namespace");
    assert_eq!(tiers.first.len() + tiers.second.len() + tiers.folded_count(), commands.len());

    let mut reached: Vec<String> = tiers.first.iter().chain(&tiers.second).cloned().collect();
    let folded: Vec<&Value> = commands.iter().filter(|command| !reached.iter().any(|id| command["id"] == id.as_str())).collect();
    assert_eq!(folded.len(), tiers.folded_count());
    for batch in folded.chunks(MAX_DESCRIBE_COMMANDS) {
        let ids: Vec<&Value> = batch.iter().map(|command| &command["id"]).collect();
        let described = body(&call(&mut s, "describe_commands", json!({"commands": ids})));
        assert_eq!(described.as_array().unwrap(), &batch.iter().map(|command| (*command).clone()).collect::<Vec<_>>());
    }
    for (namespace, more) in &tiers.folded {
        let namespace = namespace.as_deref().unwrap();
        let found = body(&call(&mut s, "list_commands", json!({"filter": format!("{namespace}.")})));
        let found: Vec<String> = found.as_array().unwrap().iter().map(|command| command["id"].as_str().unwrap().to_owned()).collect();
        let members: Vec<&Value> = commands.iter().filter(|command| command["id"].as_str().unwrap().starts_with(&format!("{namespace}."))).collect();
        assert_eq!(found.len(), members.len(), "{namespace}");
        assert!(members.iter().all(|command| found.iter().any(|id| command["id"] == id.as_str())), "{namespace}");
        let listed = members.iter().filter(|command| reached.iter().any(|id| command["id"] == id.as_str())).count();
        assert_eq!(members.len() - listed, *more, "{namespace}");
        reached.extend(found);
    }
    reached.sort();
    reached.dedup();
    assert_eq!(reached.len(), commands.len(), "search reaches every command");
    for command in commands.iter().step_by(97) {
        let hits = search_descriptors(&commands, command["id"].as_str().unwrap());
        assert_eq!(commands[hits[0].index]["id"], command["id"]);
    }
}

/// When even one line per namespace overflows the budget, the folded commands share one line.
#[test]
fn namespace_lines_fold_into_one_when_they_overflow_the_budget() {
    let commands = synthetic(3_000, 3_000);
    let catalog = Catalog::new(Value::Array(commands.clone()), json!({"command_api_version": 1}));
    let reply = compact_list_commands(&catalog, None, false, COMPACT_LIST_BUDGET);
    let tiers = check(&catalog, &reply, None, false, COMPACT_LIST_BUDGET);
    assert_eq!(tiers.folded.len(), 1);
    assert!(tiers.folded[0].0.is_none());
    assert!(!tiers.first.is_empty() && !tiers.second.is_empty());

    let tiny = compact_list_commands(&catalog, None, false, 10);
    assert_eq!(body(&tiny), json!([]), "a budget without room for one line lists nothing");
}

/// A scoped backend that admits one command its engine scope does not know, as the CLI's
/// headless session admits its added 3D snapshot command.
struct Admitting(Vec<Value>);

impl Backend for Admitting {
    fn call(&mut self, method: &str, _params: Value) -> Result<Value, Failure> {
        assert_eq!(method, "engine.commands");
        Ok(Value::Array(self.0.clone()))
    }
    fn scope(&self) -> Option<SessionScope> {
        Some(SessionScope::ReadOnly)
    }
    fn admits_command(&self, id: &str) -> bool {
        id == "pcb.extra_snapshot" || SessionScope::ReadOnly.admits(id)
    }
    fn describe(&self) -> String {
        "a scoped catalog with an added command".to_owned()
    }
}

/// The compact and detailed lists both use the backend's own admission check: an added command
/// the backend admits is listed with `allowed_only` and never marked `"allowed": false`.
#[test]
fn lists_use_the_backend_admission_for_added_commands() {
    assert!(!SessionScope::ReadOnly.admits("pcb.extra_snapshot"));
    let extra = json!({"id": "pcb.extra_snapshot", "title": "Extra snapshot", "summary": "Render an extra snapshot. Read-only."});
    let mut s = Server::new(Box::new(Admitting(vec![extra])));
    for detail in [false, true] {
        for allowed_only in [false, true] {
            let listed = body(&call(&mut s, "list_commands", json!({"detail": detail, "allowed_only": allowed_only})));
            let entry = listed.as_array().unwrap().iter().find(|entry| entry["id"] == "pcb.extra_snapshot");
            assert!(entry.is_some_and(|entry| entry.get("allowed").is_none()), "detail {detail}, allowed_only {allowed_only}: {listed}");
        }
    }
}
