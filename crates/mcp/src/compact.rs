//! The compact `list_commands` list (`detail: false` without a filter), generated to a fixed
//! response budget by static usage rank (#636, #1083).
//!
//! Commands are taken most used first ([`Catalog::by_rank`]) and fall into three tiers:
//!
//! 1. the top commands, each with its ID and the opening sentence of its summary, as
//!    `list_commands` has always shortened them. Tier 1 is guaranteed half of the characters left
//!    for the list, so later tiers never crowd the top commands out;
//! 2. the next commands, each with its ID and title only;
//! 3. every other command, folded into one line per namespace, such as
//!    `{"namespace": "pcb", "more": 12, "summary": "12 more pcb commands: use search"}`. Should the
//!    namespace lines not fit, or crowd top commands out of tier 1, they fold into one
//!    `{"more": N, "summary": "N more commands: use search"}` line.
//!
//! Search (`list_commands` with a `filter`) reaches every command, folded ones included. When the
//! whole catalog fits in tier 1, every command is listed that way. The characters counted are
//! those of both text parts a client reads: the list and the metadata part beside it.

use std::collections::BTreeMap;

use pcbcraft_engine::{SessionScope, error_codes::ErrorCode};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    Catalog, Failure,
    tools::{about, brief, failure, listing, mark_refused},
};

/// The most characters the compact `list_commands` reply's text parts (the list and the metadata
/// part) hold together, so agents whose clients cannot open long tool results can read it.
///
/// Some clients move a tool result over 50,000 characters to a file the agent cannot open
/// (#636). The text parts are JSON, and a client that counts the result as it arrives counts it
/// JSON-escaped inside the JSON-RPC reply, where every quote gains a backslash: about a tenth
/// to a fifth more for compact entries of real command IDs, titles and summaries. 40,000
/// characters leaves that room under 50,000, however large the catalog grows; the tests check
/// the escaped reply of the live catalog and of a 5,000-command one.
pub const COMPACT_LIST_BUDGET: usize = 40_000;

/// The compact `list_commands` reply for `catalog`: the commands `scope` admits when
/// `allowed_only`, else all of them with refused ones marked `"allowed": false`, in three tiers
/// by usage rank, beside the usual metadata part. Its text parts hold at most `budget`
/// characters together whenever `budget` leaves room for the metadata part and one folded line;
/// a smaller budget gets an empty list.
pub fn compact_list_commands(catalog: &Catalog, scope: Option<SessionScope>, allowed_only: bool, budget: usize) -> Value {
    compact_list_admitted(catalog, scope, &|id| scope.is_none_or(|scope| scope.admits(id)), allowed_only, budget)
}

/// [`compact_list_commands`] with the backend's own admission check `admits`, which can admit
/// commands the backend adds beside the engine's (a headless 3D snapshot, say) under `scope`.
pub(crate) fn compact_list_admitted(
    catalog: &Catalog,
    scope: Option<SessionScope>,
    admits: &dyn Fn(&str) -> bool,
    allowed_only: bool,
    budget: usize,
) -> Value {
    let metadata = chars(&about(catalog, scope));
    let commands = ranked(catalog, admits, allowed_only);
    let listed = budgeted(&commands, admits, budget.saturating_sub(metadata));
    // Only tier 1 has delivered summaries. Title-only previews must still be expanded.
    let next = listed.iter().take_while(|entry| entry.get("id").is_some() && entry.get("summary").is_some()).count();
    page(listed, catalog, scope, allowed_only, (next < commands.len()).then(|| (next, order_digest(&commands))))
}

/// The catalog revision sorts by ID, but rank ties follow discovery order. Bind the
/// offset to the eligible IDs in walk order, with lengths to delimit adjacent IDs.
fn order_digest(commands: &[&Value]) -> String {
    let mut hash = Sha256::new();
    for command in commands {
        let id = command["id"].as_str().unwrap_or_default();
        hash.update((id.len() as u64).to_be_bytes());
        hash.update(id.as_bytes());
    }
    format!("{:x}", hash.finalize())
}

/// Keep the ranked overview's two text parts byte-for-byte intact. The continuation
/// token is transport metadata, not part of either budgeted text block.
fn page(entries: Vec<Value>, catalog: &Catalog, scope: Option<SessionScope>, allowed_only: bool, next: Option<(usize, String)>) -> Value {
    let mut reply = listing(Value::Array(entries), catalog, scope);
    if let Some((offset, order)) = next {
        let cursor = json!([catalog.revision(), scope.map(SessionScope::as_str), allowed_only, offset, order]);
        reply["structuredContent"]["next_cursor"] = Value::String(cursor.to_string());
    }
    reply
}

pub(crate) fn continuation(catalog: &Catalog, scope: Option<SessionScope>, admits: &dyn Fn(&str) -> bool, args: &Value) -> Value {
    let invalid = || failure(&Failure::new(ErrorCode::InvalidParams, "Invalid compact list cursor or incompatible arguments"));
    let Some(token) = args["cursor"].as_str().filter(|token| token.len() <= 192) else {
        return invalid();
    };
    type Cursor = (String, Option<String>, bool, usize, String);
    let Ok((revision, saved_scope, allowed_only, offset, order)) = serde_json::from_str::<Cursor>(token) else {
        return invalid();
    };
    let valid_digest = |s: &str| s.len() == 64 && s.bytes().all(|byte| byte.is_ascii_hexdigit() && !byte.is_ascii_uppercase());
    if !valid_digest(&revision)
        || !valid_digest(&order)
        || !matches!(saved_scope.as_deref(), None | Some("read_only" | "edit"))
        || args["detail"] == true
        || args["filter"].as_str().is_some_and(|filter| !filter.trim().is_empty())
        || args["allowed_only"].as_bool().is_some_and(|requested| requested != allowed_only)
    {
        return invalid();
    }
    let commands = ranked(catalog, admits, allowed_only);
    if revision != catalog.revision() || saved_scope.as_deref() != scope.map(SessionScope::as_str) || order != order_digest(&commands) {
        let changed = json!({"catalog_changed": true, "catalog_revision": catalog.revision(), "message": "Catalog, command order or scope changed; omit both `cursor` and `if_none_match` to restart from the first page."});
        return json!({"content": [{"type": "text", "text": changed.to_string()}], "structuredContent": changed});
    }
    if offset >= commands.len() {
        return invalid();
    }
    let budget = COMPACT_LIST_BUDGET.saturating_sub(chars(&about(catalog, scope)));
    let mut entries = Vec::new();
    let mut used = 0;
    for command in &commands[offset..] {
        let mut entry = brief(command);
        mark_refused(&mut entry, admits);
        let size = chars(&entry);
        if array_chars(used + size, entries.len() + 1) > budget {
            break;
        }
        used += size;
        entries.push(entry);
    }
    if entries.is_empty() {
        return failure(&Failure::new(ErrorCode::Unavailable, "Command summary exceeds the compact list budget"));
    }
    let next = offset + entries.len();
    page(entries, catalog, scope, allowed_only, (next < commands.len()).then_some((next, order)))
}

/// Characters of `value` as compact JSON text.
fn chars(value: &Value) -> usize {
    value.to_string().chars().count()
}

/// Characters of a JSON array whose `count` entries hold `entries` characters together.
const fn array_chars(entries: usize, count: usize) -> usize {
    2 + entries + count.saturating_sub(1)
}

/// A command's namespace: its ID up to the first dot.
fn namespace(command: &Value) -> &str {
    let id = command["id"].as_str().unwrap_or_default();
    id.split_once('.').map_or(id, |(namespace, _)| namespace)
}

/// A tier-2 entry: the descriptor without its parameters and summary, keeping its ID, title and
/// any window scope or deprecation mark.
fn titled(command: &Value) -> Value {
    let mut command = command.clone();
    if let Some(fields) = command.as_object_mut() {
        fields.remove("params");
        fields.remove("summary");
    }
    command
}

/// How tier 3 folds commands: one line per namespace, or one line for all of them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Fold {
    Namespaces,
    Whole,
}

/// The tier-3 line for `more` folded commands of `namespace` (of every namespace under
/// [`Fold::Whole`]).
fn folded_line(fold: Fold, namespace: &str, more: usize) -> Value {
    let noun = if more == 1 { "command" } else { "commands" };
    match fold {
        Fold::Namespaces => json!({"namespace": namespace, "more": more, "summary": format!("{more} more {namespace} {noun}: use search")}),
        Fold::Whole => json!({"more": more, "summary": format!("{more} more {noun}: use search")}),
    }
}

/// The tier-3 lines, with their characters, as commands leave them for tiers 1 and 2.
struct Folded<'a> {
    fold: Fold,
    counts: BTreeMap<&'a str, usize>,
    chars: usize,
}

impl<'a> Folded<'a> {
    /// Every command, given by its namespace, folded.
    fn new(fold: Fold, namespaces: &[&'a str]) -> Self {
        let mut folded = Self { fold, counts: BTreeMap::new(), chars: 0 };
        for &namespace in namespaces {
            let key = folded.key(namespace);
            *folded.counts.entry(key).or_insert(0) += 1;
        }
        folded.chars = folded.counts.iter().map(|(namespace, more)| chars(&folded_line(fold, namespace, *more))).sum();
        folded
    }

    /// The line a command of `namespace` is folded into.
    fn key(&self, namespace: &'a str) -> &'a str {
        if self.fold == Fold::Whole { "" } else { namespace }
    }

    /// The lines' characters and count once one more command of `namespace` leaves them.
    fn without(&self, namespace: &'a str) -> (usize, usize) {
        let key = self.key(namespace);
        let more = self.counts.get(key).copied().unwrap_or_default();
        if more == 0 {
            return (self.chars, self.counts.len());
        }
        let before = chars(&folded_line(self.fold, key, more));
        if more == 1 {
            (self.chars - before, self.counts.len() - 1)
        } else {
            (self.chars - before + chars(&folded_line(self.fold, key, more - 1)), self.counts.len())
        }
    }

    /// Take one command of `namespace` out of the lines.
    fn take(&mut self, namespace: &'a str) {
        self.chars = self.without(namespace).0;
        let key = self.key(namespace);
        if let Some(more) = self.counts.get_mut(key) {
            *more -= 1;
            if *more == 0 {
                self.counts.remove(key);
            }
        }
    }

    /// The lines, by namespace.
    fn lines(&self) -> Vec<Value> {
        self.counts.iter().map(|(namespace, more)| folded_line(self.fold, namespace, *more)).collect()
    }
}

/// How the listed commands, most used first, split into the tiers.
struct Plan<'a> {
    /// Commands in tier 1.
    first: usize,
    /// Commands in tier 2, after those in tier 1.
    second: usize,
    /// Every later command.
    folded: Folded<'a>,
    /// Characters of the whole list.
    chars: usize,
}

fn ranked<'a>(catalog: &'a Catalog, admits: &dyn Fn(&str) -> bool, allowed_only: bool) -> Vec<&'a Value> {
    let commands = catalog.commands();
    let refused = |command: &Value| command["id"].as_str().is_some_and(|id| !admits(id));
    catalog.by_rank().iter().map(|&position| &commands[position]).filter(|command| !allowed_only || !refused(command)).collect()
}

/// The listed entries of every admitted command, most used first, within `budget` characters
/// of JSON array text.
fn budgeted(listed: &[&Value], admits: &dyn Fn(&str) -> bool, budget: usize) -> Vec<Value> {
    let marked = |mut entry: Value| {
        mark_refused(&mut entry, admits);
        entry
    };
    let first: Vec<Value> = listed.iter().map(|&command| marked(brief(command))).collect();
    let first_chars: Vec<usize> = first.iter().map(chars).collect();
    if array_chars(first_chars.iter().sum(), first.len()) <= budget {
        return first;
    }
    let second: Vec<Value> = listed.iter().map(|&command| marked(titled(command))).collect();
    let second_chars: Vec<usize> = second.iter().map(chars).collect();
    let namespaces: Vec<&str> = listed.iter().map(|&command| namespace(command)).collect();

    // Namespace lines are kept only while they fit and leave tier 1 its share: when they would
    // crowd top commands out of tier 1, everything folded shares one line instead.
    let mut plan = split_tiers(Folded::new(Fold::Namespaces, &namespaces), &namespaces, &first_chars, &second_chars, budget);
    let whole = split_tiers(Folded::new(Fold::Whole, &namespaces), &namespaces, &first_chars, &second_chars, budget);
    if plan.chars > budget || (whole.chars <= budget && whole.first > plan.first) {
        plan = whole;
    }
    if plan.chars > budget {
        return Vec::new();
    }
    let mut entries: Vec<Value> = first.into_iter().take(plan.first).collect();
    entries.extend(second.into_iter().skip(plan.first).take(plan.second));
    entries.extend(plan.folded.lines());
    debug_assert_eq!(chars(&Value::Array(entries.clone())), plan.chars, "compact list size bookkeeping");
    entries
}

/// Split the commands, given by namespace and tier-1 and tier-2 entry characters, most used first,
/// into the tiers for a list of `budget` characters. Tier 1 takes the top commands within half of
/// `budget`, tier 2 the next ones while the whole list fits, and when nothing is left folded, the
/// rest of the budget promotes tier-2 commands to tier 1, most used first. The plan's list is
/// over `budget` only if the folded lines alone are.
fn split_tiers<'a>(mut folded: Folded<'a>, namespaces: &[&'a str], first: &[usize], second: &[usize], budget: usize) -> Plan<'a> {
    let total = namespaces.len();
    let share = budget / 2;
    let size = |entries: usize, listed: usize, (lines, count): (usize, usize)| array_chars(entries + lines, listed + count);
    let (mut one, mut two, mut one_chars, mut two_chars) = (0, 0, 0, 0);
    while one < total {
        let lines = folded.without(namespaces[one]);
        if one_chars + first[one] + one > share || size(one_chars + first[one], one + 1, lines) > budget {
            break;
        }
        folded.take(namespaces[one]);
        one_chars += first[one];
        one += 1;
    }
    while one + two < total {
        let next = one + two;
        let lines = folded.without(namespaces[next]);
        if size(one_chars + two_chars + second[next], next + 1, lines) > budget {
            break;
        }
        folded.take(namespaces[next]);
        two_chars += second[next];
        two += 1;
    }
    if one + two == total {
        while two > 0 && size(one_chars + first[one] + two_chars - second[one], total, (0, 0)) <= budget {
            one_chars += first[one];
            two_chars -= second[one];
            one += 1;
            two -= 1;
        }
    }
    let chars = size(one_chars + two_chars, one + two, (folded.chars, folded.counts.len()));
    Plan { first: one, second: two, folded, chars }
}
