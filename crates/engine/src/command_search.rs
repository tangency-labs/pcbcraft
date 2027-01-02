//! Pure-Rust, `wasm32`-safe ranked keyword and EDA-synonym search over command descriptors.
//!
//! Shared by MCP `list_commands` and the desktop command palette (`Ctrl+K`) so people and agents
//! see identical ranking and terminology across Altium, KiCad and PCBCraft naming.

use serde_json::Value;

use crate::{Command, command_rank::usage_rank};

/// Maximum UTF-8 bytes read from a search query before truncation at a character boundary.
pub const MAX_QUERY_BYTES: usize = 256;

/// Maximum whitespace- or punctuation-delimited query tokens evaluated per search.
pub const MAX_QUERY_TOKENS: usize = 16;

/// Maximum number of top ranked search hits that MCP `list_commands` expands with full summary
/// and parameter schema so callers can invoke a discovered command in one round trip while
/// keeping broad searches bounded.
pub const TOP_SEARCH_DETAIL_LIMIT: usize = 5;

/// Fewest different words in a query before commands that match all of them but one are listed too.
const MIN_PARTIAL_WORDS: usize = 3;

/// Most commands listed after the full matches for matching all words of a query but one.
const MAX_PARTIAL_HITS: usize = 10;

/// Borrowed searchable fields of one command descriptor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchableCommand<'a> {
    /// Stable command identifier, e.g. `"pcb.add_tracks"`.
    pub id: &'a str,
    /// Human-facing command title, e.g. `"Route Track"`.
    pub title: &'a str,
    /// Command summary prose.
    pub summary: &'a str,
}

impl<'a> SearchableCommand<'a> {
    /// Borrow searchable fields from an engine [`Command`].
    #[must_use]
    pub const fn from_command(command: &'a Command) -> Self {
        Self { id: command.id, title: command.title, summary: command.summary }
    }

    /// Borrow searchable fields from a JSON command descriptor; returns `None` when `id` is absent.
    /// A missing `title` falls back to `id`, and a missing `summary` defaults to empty text.
    #[must_use]
    pub fn from_descriptor(descriptor: &'a Value) -> Option<Self> {
        let id = descriptor.get("id")?.as_str()?;
        let title = descriptor.get("title").and_then(Value::as_str).unwrap_or(id);
        let summary = descriptor.get("summary").and_then(Value::as_str).unwrap_or_default();
        Some(Self { id, title, summary })
    }
}

/// One ranked match returned by [`search_commands`] or [`search_descriptors`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SearchHit {
    /// Position of the matched command in the input slice.
    pub index: usize,
    /// Relevance score (`0` for an unfiltered empty query).
    ///
    /// Hits are ranked by match class first (direct title/ID match, then synonym or phrase
    /// expansion, then summary-only), and the score orders hits only within one match class: a
    /// hit with a lower score can rank before a hit with a higher score from a weaker class.
    /// Scores are not comparable across classes, so callers must preserve the order in which hits
    /// are returned instead of re-sorting them by score.
    pub score: u32,
}

/// Bidirectional single-word EDA synonym groups (all entries stored in lowercase singular form).
///
/// Every term in a group can find commands written with any other term in the same group, while
/// direct matches in title or ID always outrank synonym-only matches.
const SYNONYM_GROUPS: &[&[&str]] = &[
    // Copper routing and traces (Altium: track/trace, KiCad: track/route, Eagle: ripup)
    &["trace", "track", "route", "routing"],
    &["unroute", "ripup"],
    // Copper pours and zones (Altium: polygon pour, KiCad: zone/fill)
    &["pour", "zone", "polygon", "fill", "plane", "refill", "unfill"],
    // Schematic and sheets
    &["schematic", "sheet", "sch", "page", "capture"],
    // Parts, symbols, footprints, packages (Altium: component, KiCad: symbol/footprint/module, PADS: decal)
    &["part", "component", "symbol", "footprint", "package", "landpattern", "decal", "module", "device"],
    // Ratsnest and airwires (including the common "ratnest" spelling)
    &["ratsnest", "ratnest", "airwire", "flyline", "unrouted"],
    // Reference designators and annotation (Altium: designator, KiCad: reference/annotate)
    &["refdes", "designator", "reference", "annotate", "annotation", "renumber"],
    // Silkscreen and overlay (Altium: overlay, KiCad: silkscreen/silk, IPC: legend)
    &["silkscreen", "silk", "overlay", "legend"],
    // Fabrication outputs (Gerber, Excellon drill, CAM)
    &["gerber", "fabrication", "fab", "cam", "drill", "excellon", "odb", "manufacturing"],
    // Assembly outputs and BOM
    &["bom", "assembly", "cpl", "pnp", "centroid", "pickplace", "pos"],
    // Assembly variants and DNP/DNI population
    &["dnp", "dni", "dnf", "variant", "population", "fitted"],
    // Board and PCB layout
    &["pcb", "board", "layout"],
    // Layer stackup
    &["stackup", "stack", "layer"],
    // Design rules and constraints
    &["drc", "rule", "constraint", "clearance"],
    // Electrical rules check
    &["erc", "electrical"],
    // Teardrops and fillets
    &["teardrop", "fillet"],
    // Schematic wiring and net connectivity
    &["wire", "connection", "connect"],
    &["port", "label", "tag"],
    &["pin", "terminal", "pad"],
    // Transforms and editing verbs
    &["mirror", "flip", "reflect"],
    &["rotate", "orientation", "turn"],
    &["delete", "remove", "erase"],
    &["move", "translate", "drag", "slide"],
    &["place", "add", "insert"],
    &["export", "generate", "output"],
    // Differential pairs
    &["diff", "diffpair", "differential"],
    // Test points and no-connects
    &["testpoint", "probe"],
    &["noconnect", "nc", "unconnected"],
    // Camera and viewport navigation
    &["zoom", "fit", "frame", "center", "focus"],
];

/// Multi-word and acronym EDA phrase expansions: `(normalized_query_or_token, target_phrases)`.
///
/// Target phrases are matched against lowercased command titles, space-normalized IDs and
/// summaries so acronyms like `drc`, `eco`, `bom` or `dnp` rank the canonical command first even
/// when the acronym itself only appears incidentally in another command's prose.
const PHRASE_SYNONYMS: &[(&str, &[&str])] = &[
    ("drc", &["design rules", "check design"]),
    ("design rule check", &["check design", "design rules"]),
    ("erc", &["run erc", "erc report", "electrical rule"]),
    ("electrical rule check", &["run erc", "erc report"]),
    ("bom", &["bill of materials", "export bom", "bom and placement", "project bom"]),
    ("bom difference", &["compare bom"]),
    ("missing part number", &["check bom"]),
    ("bill of materials", &["bom", "export bom", "bom and placement"]),
    ("pick and place", &["placement files", "export assembly"]),
    ("pnp", &["placement files", "export assembly"]),
    ("cpl", &["placement files", "export assembly"]),
    ("centroid", &["placement files", "export assembly"]),
    ("dnp", &["variant population", "assembly variant", "fitted"]),
    ("dni", &["variant population", "assembly variant", "fitted"]),
    ("dnf", &["variant population", "assembly variant", "fitted"]),
    ("do not populate", &["variant population", "assembly variant"]),
    ("eco", &["board update", "update pcb"]),
    ("forward annotate", &["board update", "update pcb"]),
    ("diff pair", &["differential pair"]),
    ("diffpair", &["differential pair"]),
    ("copper pour", &["pour copper", "copper zone", "zone fill", "refill zones", "add zone"]),
    ("polygon pour", &["pour copper", "copper zone", "zone fill", "refill zones", "add zone"]),
    ("layer stack", &["board setup", "stackup", "layer groups"]),
    ("stackup", &["board setup", "layer groups", "stackup"]),
    ("no connect", &["no connect", "no_connect"]),
    ("noconnect", &["no connect", "no_connect"]),
    ("nc", &["no connect", "no_connect"]),
    ("test point", &["test point", "test_point"]),
    ("testpoint", &["test point", "test_point"]),
    ("net list", &["netlist"]),
    ("air wire", &["airwire", "ratsnest"]),
    ("airwire", &["ratsnest", "airwire"]),
    ("rat nest", &["ratsnest", "airwire"]),
    ("ratnest", &["ratsnest", "airwire"]),
    ("ratsnest", &["ratsnest", "airwire"]),
    ("flyline", &["ratsnest", "airwire"]),
    ("net port", &["hierarchical label", "net label"]),
    ("power port", &["net label", "place symbol"]),
    ("trace width", &["track width", "route rules"]),
    ("track width", &["track width", "route rules"]),
    ("via tenting", &["via protection"]),
    ("tented via", &["via protection"]),
    ("rip up", &["unroute", "delete tracks"]),
    ("ripup", &["unroute", "delete tracks"]),
    ("refdes", &["annotation", "annotate", "footprint reference", "silkscreen reference"]),
    ("designator", &["annotation", "annotate", "footprint reference", "silkscreen reference"]),
];

/// How a command matched a query, compared before relevance scores so a direct title or ID hit
/// always ranks above a synonym- or phrase-only hit, which in turn ranks above a summary-only hit.
/// A command that misses a word of the query comes last.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum MatchClass {
    /// One of several query words did not reach the command at all.
    Partial,
    /// Some query term reached the command only through its summary.
    Summary,
    /// Every query term reached the title or ID, at least one only through a synonym, phrase
    /// expansion or substring; or a whole-query phrase expansion matched the title or ID.
    Expanded,
    /// Every query term matched a title or ID word directly (exactly, by plural stem or as a prefix).
    Direct,
}

/// Classified query token: dotted namespace/ID fragment or plain alphanumeric word.
#[derive(Clone, Debug, PartialEq, Eq)]
enum QueryToken {
    /// A dotted command-ID fragment such as `"edit."`, `"library."`, or `"project.new"`.
    /// Matched strictly against command IDs so prose punctuation like `"edit."` never pollutes it.
    Id(String),
    /// A plain lowercased alphanumeric search term.
    Word(String),
}

/// Pre-normalized command text fields for scoring one candidate descriptor.
struct IndexedCommand {
    id_lower: String,
    id_spaced: String,
    title_lower: String,
    summary_lower: String,
    id_tokens: Vec<String>,
    title_tokens: Vec<String>,
    summary_tokens: Vec<String>,
}

/// Search `commands` for `query` and return matching indices ranked best-first.
///
/// An empty or whitespace-only query returns every command in deterministic case-insensitive
/// title-then-id order. Non-empty queries combine exact/prefix ID and title ranking, multi-token
/// AND matching across ID/title/summary, and curated EDA synonyms. For a query of
/// [`MIN_PARTIAL_WORDS`] or more different words, up to [`MAX_PARTIAL_HITS`] commands that miss only
/// one of them follow the full matches. Commands that match equally
/// well follow [`usage_rank`], then title and ID. Inputs longer than
/// [`MAX_QUERY_BYTES`] are bounded at a UTF-8 boundary and queries are capped at
/// [`MAX_QUERY_TOKENS`] tokens.
#[must_use]
pub fn search_commands(commands: &[SearchableCommand<'_>], query: &str) -> Vec<SearchHit> {
    let trimmed = truncate_utf8(query.trim(), MAX_QUERY_BYTES);
    if trimmed.is_empty() {
        let mut all: Vec<(String, String, usize)> =
            commands.iter().enumerate().map(|(index, cmd)| (cmd.title.to_ascii_lowercase(), cmd.id.to_ascii_lowercase(), index)).collect();
        all.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)).then_with(|| a.2.cmp(&b.2)));
        return all.into_iter().map(|(_, _, index)| SearchHit { index, score: 0 }).collect();
    }

    let mut query_lower = trimmed.to_ascii_lowercase();
    let (tokens, admitted_end) = parse_query_tokens(&query_lower);
    if tokens.is_empty() {
        return Vec::new();
    }
    // Tokens beyond the cap are discarded, so whole-query bonuses and phrase matching read the
    // text only through the last admitted token; a query within the cap keeps its whole text.
    if let Some(end) = admitted_end {
        query_lower.truncate(end);
    }
    let query_norm = normalize_spaces(&query_lower);

    let mut scored: Vec<(MatchClass, u32, String, String, usize)> = commands
        .iter()
        .enumerate()
        .filter_map(|(index, cmd)| {
            let indexed = index_command(*cmd);
            let (class, score) = score_command(&indexed, &query_lower, &query_norm, &tokens)
                .or_else(|| Some((MatchClass::Partial, partial_score(&indexed, &tokens)?)))?;
            Some((class, score, indexed.title_lower, indexed.id_lower, index))
        })
        .collect();

    // Match class first (direct > expanded > summary-only), then relevance score. Equal hits put
    // the more commonly used command first, then follow title, id and index.
    let usage = |index: usize| commands.get(index).and_then(|cmd| usage_rank(cmd.id)).unwrap_or(u32::MAX);
    scored.sort_by(|a, b| {
        b.0.cmp(&a.0)
            .then_with(|| b.1.cmp(&a.1))
            .then_with(|| usage(a.4).cmp(&usage(b.4)))
            .then_with(|| a.2.cmp(&b.2))
            .then_with(|| a.3.cmp(&b.3))
            .then_with(|| a.4.cmp(&b.4))
    });
    let full = scored.iter().take_while(|hit| hit.0 != MatchClass::Partial).count();
    scored.truncate(full + MAX_PARTIAL_HITS);
    scored.into_iter().map(|(_, score, _, _, index)| SearchHit { index, score }).collect()
}

/// Score a command that matches every different word of the query except one. `None` when it misses
/// more, when the query has fewer than [`MIN_PARTIAL_WORDS`] different words, or when it names a
/// command ID, which must match.
fn partial_score(cmd: &IndexedCommand, tokens: &[QueryToken]) -> Option<u32> {
    let mut stems = Vec::new();
    let (mut total, mut missed) = (0u32, 0);
    for token in tokens {
        let QueryToken::Word(word) = token else { return None };
        let stem = stem_token(word);
        if stems.contains(&stem) {
            continue;
        }
        stems.push(stem);
        match score_word_token(cmd, word) {
            Some((score, _)) => total = total.saturating_add(score),
            None => missed += 1,
        }
    }
    (stems.len() >= MIN_PARTIAL_WORDS && missed == 1).then_some(total)
}

/// Convenience wrapper around [`search_commands`] for JSON command descriptors such as MCP
/// `list_commands` or `engine.commands` arrays. Entries lacking a string `"id"` are skipped while
/// preserving each hit's original index in `descriptors`.
#[must_use]
pub fn search_descriptors(descriptors: &[Value], query: &str) -> Vec<SearchHit> {
    let mut mapped_indices = Vec::with_capacity(descriptors.len());
    let mut searchable = Vec::with_capacity(descriptors.len());
    for (original_index, value) in descriptors.iter().enumerate() {
        if let Some(cmd) = SearchableCommand::from_descriptor(value) {
            mapped_indices.push(original_index);
            searchable.push(cmd);
        }
    }
    search_commands(&searchable, query)
        .into_iter()
        .filter_map(|hit| mapped_indices.get(hit.index).copied().map(|index| SearchHit { index, score: hit.score }))
        .collect()
}

/// Convenience wrapper around [`search_commands`] for the static engine [`Command`] catalog.
#[must_use]
pub fn search_catalog(commands: &[Command], query: &str) -> Vec<SearchHit> {
    let searchable: Vec<SearchableCommand<'_>> = commands.iter().map(SearchableCommand::from_command).collect();
    search_commands(&searchable, query)
}

/// Truncate `text` to at most `max_bytes` UTF-8 bytes without splitting a character.
fn truncate_utf8(text: &str, max_bytes: usize) -> &str {
    if text.len() <= max_bytes {
        return text;
    }
    let mut end = max_bytes;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Collapse runs of ASCII whitespace and separators (`_`, `-`) into single spaces for phrase lookup.
fn normalize_spaces(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut prev_space = true;
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_space = false;
        } else if !prev_space {
            out.push(' ');
            prev_space = true;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Whether `raw` looks like a dotted command-ID pattern (e.g. `"edit."`, `"library."`,
/// `"project.new"`), as opposed to a decimal number or prose word.
fn is_id_token(raw: &str) -> bool {
    let Some((prefix, _)) = raw.split_once('.') else {
        return false;
    };
    !prefix.is_empty()
        && prefix.chars().any(|ch| ch.is_ascii_alphabetic())
        && raw.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '_' || ch == '.')
}

/// Byte offset and text of each non-empty run of `text` between characters where `is_separator`
/// holds.
fn spans(text: &str, is_separator: impl Fn(char) -> bool) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut start = None;
    for (offset, ch) in text.char_indices() {
        if is_separator(ch) {
            if let Some(begin) = start.take() {
                out.push((begin, &text[begin..offset]));
            }
        } else if start.is_none() {
            start = Some(offset);
        }
    }
    if let Some(begin) = start {
        out.push((begin, &text[begin..]));
    }
    out
}

/// Parse lowercased query text into up to [`MAX_QUERY_TOKENS`] typed tokens.
///
/// Also returns `Some(end)`, the byte offset just past the last admitted token, when the cap
/// discarded a later token, or `None` when every token was admitted.
fn parse_query_tokens(query_lower: &str) -> (Vec<QueryToken>, Option<usize>) {
    let mut tokens = Vec::new();
    let mut admitted_end = 0;
    for (raw_start, raw) in spans(query_lower, char::is_whitespace) {
        if is_id_token(raw) {
            if tokens.len() >= MAX_QUERY_TOKENS {
                return (tokens, Some(admitted_end));
            }
            tokens.push(QueryToken::Id(raw.to_owned()));
            admitted_end = raw_start + raw.len();
            continue;
        }
        for (piece_start, piece) in spans(raw, |ch| !ch.is_ascii_alphanumeric()) {
            if tokens.len() >= MAX_QUERY_TOKENS {
                return (tokens, Some(admitted_end));
            }
            tokens.push(QueryToken::Word(piece.to_owned()));
            admitted_end = raw_start + piece_start + piece.len();
        }
    }
    (tokens, None)
}

/// Split lowercased text into alphanumeric word tokens.
fn split_words(text: &str) -> Vec<String> {
    text.split(|ch: char| !ch.is_ascii_alphanumeric()).filter(|part| !part.is_empty()).map(str::to_owned).collect()
}

/// Normalize simple English plurals to a singular stem so `"tracks"` matches `"track"` and
/// `"libraries"` matches `"library"`.
fn stem_token(token: &str) -> String {
    if token == "buses" {
        return "bus".to_owned();
    }
    if token.len() > 4
        && let Some(stem) = token.strip_suffix("ies")
    {
        return format!("{stem}y");
    }
    if token.len() > 4
        && (token.ends_with("ches") || token.ends_with("shes") || token.ends_with("sses") || token.ends_with("xes") || token.ends_with("zes"))
        && let Some(stem) = token.strip_suffix("es")
    {
        return stem.to_owned();
    }
    if token.len() > 3
        && !token.ends_with("ss")
        && !token.ends_with("us")
        && !token.ends_with("is")
        && let Some(stem) = token.strip_suffix('s')
    {
        return stem.to_owned();
    }
    token.to_owned()
}

/// Pre-compute lowercased strings and word tokens for one command.
fn index_command(cmd: SearchableCommand<'_>) -> IndexedCommand {
    let id_lower = cmd.id.to_ascii_lowercase();
    let id_spaced = normalize_spaces(&id_lower);
    let title_lower = cmd.title.to_ascii_lowercase();
    let summary_lower = cmd.summary.to_ascii_lowercase();
    let id_tokens = split_words(&id_lower);
    let title_tokens = split_words(&title_lower);
    let summary_tokens = split_words(&summary_lower);
    IndexedCommand { id_lower, id_spaced, title_lower, summary_lower, id_tokens, title_tokens, summary_tokens }
}

/// Compute a command's match class and relevance score for `query`, or `None` when the command
/// does not match.
fn score_command(cmd: &IndexedCommand, query_lower: &str, query_norm: &str, tokens: &[QueryToken]) -> Option<(MatchClass, u32)> {
    let mut bonus = 0u32;

    // Whole-query exact and prefix bonuses.
    if cmd.id_lower == query_lower {
        bonus = bonus.saturating_add(10_000);
    } else if cmd.id_lower.starts_with(query_lower) {
        bonus = bonus.saturating_add(4_000);
    } else if query_lower.len() >= 2 && cmd.id_lower.contains(query_lower) {
        bonus = bonus.saturating_add(1_500);
    }

    if cmd.title_lower == query_lower {
        bonus = bonus.saturating_add(9_000);
    } else if cmd.title_lower.starts_with(query_lower) {
        bonus = bonus.saturating_add(3_500);
    } else if tokens.len() == 1
        && matches!(tokens.first(), Some(QueryToken::Word(_)))
        && cmd.title_tokens.iter().any(|word| word.starts_with(query_lower))
    {
        bonus = bonus.saturating_add(2_200);
    } else if query_lower.len() >= 2 && cmd.title_lower.contains(query_lower) {
        bonus = bonus.saturating_add(1_200);
    }

    // Whole-query phrase synonym expansion (e.g. "drc", "copper pour", "bill of materials", "eco").
    let whole_phrase_score = match_phrase_synonyms(cmd, query_norm, 2_800, 2_400, 700);
    // A whole-query phrase expansion that reaches the title or ID (weights 2_800 / 2_400) ranks
    // above summary-only matches; a summary-only phrase hit (700) does not.
    let phrase_class = if whole_phrase_score >= 2_400 { MatchClass::Expanded } else { MatchClass::Summary };
    let has_id_token = tokens.iter().any(|tok| matches!(tok, QueryToken::Id(_)));

    // Evaluate every query token under AND semantics (unless a whole-query phrase synonym matched
    // a plain-word query such as "bill of materials" -> "BOM").
    let mut token_total = 0u32;
    let mut token_class = MatchClass::Direct;
    let mut all_tokens_matched = true;
    for token in tokens {
        match score_token(cmd, token) {
            Some((score, class)) => {
                token_total = token_total.saturating_add(score);
                token_class = token_class.min(class);
            }
            None => {
                all_tokens_matched = false;
                break;
            }
        }
    }

    if all_tokens_matched {
        Some((token_class.max(phrase_class), bonus.saturating_add(whole_phrase_score).saturating_add(token_total)))
    } else if !has_id_token && whole_phrase_score > 0 {
        // Multi-word phrase synonym matched even though stop-words like "of"/"and" are absent.
        Some((phrase_class, bonus.saturating_add(whole_phrase_score)))
    } else {
        None
    }
}

/// Score a single parsed query token against `cmd` with its match class, returning `None` if it
/// does not match. A dotted ID token only ever matches the command ID, so it is a direct match.
fn score_token(cmd: &IndexedCommand, token: &QueryToken) -> Option<(u32, MatchClass)> {
    match token {
        QueryToken::Id(id_pat) => {
            let score = if cmd.id_lower == *id_pat {
                2_000
            } else if cmd.id_lower.starts_with(id_pat.as_str()) {
                1_200
            } else if cmd.id_lower.contains(id_pat.as_str()) {
                800
            } else {
                return None;
            };
            Some((score, MatchClass::Direct))
        }
        QueryToken::Word(word) => score_word_token(cmd, word),
    }
}

/// Score one alphanumeric word token directly and via curated EDA synonyms, with its match class.
fn score_word_token(cmd: &IndexedCommand, word: &str) -> Option<(u32, MatchClass)> {
    let stem = stem_token(word);
    let direct = direct_word_score(cmd, word, &stem);
    let synonym = synonym_word_score(cmd, word, &stem);
    // A direct hit that is also reinforced by a title-level EDA synonym (for example "Route Track"
    // matching "track" directly and "route" by synonym) ranks slightly above a plain direct hit.
    // The bonus applies only to a direct title or ID hit (>= 450), and never yields less than the
    // synonym score, so a summary-only direct hit cannot lower a stronger title-synonym score.
    let best = if direct >= 450 && synonym >= 600 { direct.saturating_add(80).max(synonym) } else { direct.max(synonym) };
    // Direct: exact, stem or prefix word hit in title or ID (`direct_word_score` >= 650).
    // Expanded: a title/ID substring hit (>= 450) or a title/ID synonym or phrase hit (>= 550).
    // Summary: anything weaker reaches the command only through its summary.
    let class = if direct >= 650 {
        MatchClass::Direct
    } else if direct >= 450 || synonym >= 550 {
        MatchClass::Expanded
    } else {
        MatchClass::Summary
    };
    (best > 0).then_some((best, class))
}

/// Direct match score for `word` / `stem` across title, ID and summary tokens.
fn direct_word_score(cmd: &IndexedCommand, word: &str, stem: &str) -> u32 {
    let matches_literal = |tokens: &[String]| tokens.iter().any(|tok| tok == word);
    let matches_exact = |tokens: &[String]| tokens.iter().any(|tok| tok == word || stem_token(tok) == stem);
    let matches_prefix = |tokens: &[String]| tokens.iter().any(|tok| tok.starts_with(word));

    let in_title_literal = matches_literal(&cmd.title_tokens);
    let in_title_exact = in_title_literal || matches_exact(&cmd.title_tokens);
    let in_id_exact = matches_exact(&cmd.id_tokens);

    let base = if in_title_literal {
        1_020
    } else if in_title_exact {
        1_000
    } else if in_id_exact {
        900
    } else if matches_prefix(&cmd.title_tokens) {
        750
    } else if matches_prefix(&cmd.id_tokens) {
        650
    } else if word.len() >= 2 && cmd.title_lower.contains(word) {
        // Infix title/ID hits (two characters or more, e.g. `do` in "Undo") stay in the Expanded
        // class (< 650) so they never outrank direct word matches.
        500
    } else if word.len() >= 2 && cmd.id_lower.contains(word) {
        450
    } else if matches_exact(&cmd.summary_tokens) {
        350
    } else if word.len() >= 3 && matches_prefix(&cmd.summary_tokens) {
        200
    } else if word.len() >= 3 && cmd.summary_lower.contains(word) {
        120
    } else {
        0
    };

    // Prefer commands that match the term in both title and ID over those matching only one.
    if in_title_exact && in_id_exact { base + 50 } else { base }
}

/// Synonym match score for `word` / `stem` using [`SYNONYM_GROUPS`] and [`PHRASE_SYNONYMS`].
fn synonym_word_score(cmd: &IndexedCommand, word: &str, stem: &str) -> u32 {
    let mut best = match_phrase_synonyms(cmd, word, 800, 700, 250);
    if stem != word {
        best = best.max(match_phrase_synonyms(cmd, stem, 800, 700, 250));
    }

    let mut title_syn_hits = 0u32;
    let mut id_only_syn_hits = 0u32;
    let mut id_syn_hit = false;
    for group in SYNONYM_GROUPS {
        if !group.iter().any(|&entry| entry == word || entry == stem) {
            continue;
        }
        for &syn in *group {
            if syn == word || syn == stem {
                continue;
            }
            let in_title = cmd.title_tokens.iter().any(|tok| tok == syn || stem_token(tok) == syn);
            if in_title {
                title_syn_hits = title_syn_hits.saturating_add(1);
                best = best.max(600);
            }
            if cmd.id_tokens.iter().any(|tok| tok == syn || stem_token(tok) == syn) {
                id_syn_hit = true;
                if !in_title {
                    id_only_syn_hits = id_only_syn_hits.saturating_add(1);
                }
                best = best.max(550);
            }
            if cmd.summary_tokens.iter().any(|tok| tok == syn || stem_token(tok) == syn) {
                best = best.max(220);
            }
        }
    }

    // Small tie-break bonus when multiple terms from the synonym group reinforce the match
    // (for example "Route Track" matching both "route" and "track" for query "trace"). Three or
    // more distinct terms across a matching title and its ID rank highest, so "Pour Copper"
    // (`pcb.refill_zones`) for query "polygon" stays above titles that only repeat two terms, such
    // as "Preview Plane Zone". A title synonym hit with this bonus (690) stays below an ID phrase
    // hit (700).
    if title_syn_hits >= 1 && title_syn_hits.saturating_add(id_only_syn_hits) >= 3 {
        best = best.saturating_add(90);
    } else if title_syn_hits >= 2 {
        best = best.saturating_add(60);
    } else if title_syn_hits >= 1 && id_syn_hit {
        best = best.saturating_add(30);
    }
    best
}

/// Match `key` against [`PHRASE_SYNONYMS`] and score the strongest phrase hit in title, ID or summary.
fn match_phrase_synonyms(cmd: &IndexedCommand, key: &str, title_weight: u32, id_weight: u32, summary_weight: u32) -> u32 {
    let mut best = 0u32;
    for &(trigger, phrases) in PHRASE_SYNONYMS {
        if trigger != key {
            continue;
        }
        for &phrase in phrases {
            if cmd.title_lower.contains(phrase) {
                best = best.max(title_weight);
            }
            if cmd.id_spaced.contains(phrase) || cmd.id_lower.contains(phrase) {
                best = best.max(id_weight);
            }
            if cmd.summary_lower.contains(phrase) {
                best = best.max(summary_weight);
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::catalog;

    fn catalog_ids(query: &str) -> Vec<&'static str> {
        let cmds = catalog();
        search_catalog(cmds, query).into_iter().map(|hit| cmds[hit.index].id).collect()
    }

    #[test]
    fn empty_query_returns_all_commands_in_deterministic_title_then_id_order() {
        let sample = [
            SearchableCommand { id: "b.cmd", title: "Zeta", summary: "Last" },
            SearchableCommand { id: "a.cmd", title: "Alpha", summary: "First" },
            SearchableCommand { id: "c.cmd", title: "alpha", summary: "Case tie" },
        ];
        let hits = search_commands(&sample, "   ");
        let ids: Vec<&str> = hits.into_iter().map(|hit| sample[hit.index].id).collect();
        assert_eq!(ids, vec!["a.cmd", "c.cmd", "b.cmd"]);
    }

    #[test]
    fn dotted_id_prefix_matches_ids_only_not_summary_punctuation() {
        let ids = catalog_ids("edit.");
        assert_eq!(ids, vec!["edit.undo", "edit.redo"], "an equal match puts the more used command first");

        let exact = catalog_ids("EDIT.UNDO");
        assert_eq!(exact, vec!["edit.undo"]);

        let library = catalog_ids("library.");
        assert!(!library.is_empty());
        assert!(library.iter().all(|id| id.starts_with("library.")));
    }

    #[test]
    fn ranking_prefers_exact_and_direct_matches_over_synonym_and_summary_matches() {
        let undo = catalog_ids("undo");
        assert_eq!(undo.first().copied(), Some("edit.undo"));

        let track = catalog_ids("track");
        let top5 = &track[..5.min(track.len())];
        assert!(top5.contains(&"pcb.add_tracks"), "expected pcb.add_tracks in top 5: {top5:?}");
        assert!(top5.contains(&"pcb.set_track_width"), "expected pcb.set_track_width in top 5: {top5:?}");
        // Direct "track" title/ID matches outrank synonym-only "plan_route".
        let add_pos = track.iter().position(|&id| id == "pcb.add_tracks").unwrap();
        let plan_pos = track.iter().position(|&id| id == "pcb.plan_route").unwrap();
        assert!(add_pos < plan_pos, "direct track match ({add_pos}) must beat synonym route match ({plan_pos})");
    }

    #[test]
    fn direct_title_match_outranks_phrase_expansion_with_higher_raw_score() {
        let sample = [
            SearchableCommand { id: "pcb.check_design", title: "Check Design Rules", summary: "" },
            SearchableCommand { id: "tools.inspect", title: "Show DRC", summary: "" },
        ];
        let hits = search_commands(&sample, "drc");
        let ids: Vec<&str> = hits.iter().map(|hit| sample[hit.index].id).collect();
        assert_eq!(ids, vec!["tools.inspect", "pcb.check_design"]);
        // The phrase-only hit keeps its higher raw relevance score; the match class decides.
        assert!(hits[1].score > hits[0].score, "scores: {hits:?}");
    }

    #[test]
    fn phrase_expansion_outranks_summary_only_match() {
        let sample = [
            SearchableCommand { id: "pcb.set_arc_tracks", title: "Store Circular Tracks", summary: "Clearance queries and DRC account for arcs." },
            SearchableCommand { id: "pcb.check_design", title: "Check Design Rules", summary: "" },
        ];
        let ids: Vec<&str> = search_commands(&sample, "drc").into_iter().map(|hit| sample[hit.index].id).collect();
        assert_eq!(ids, vec!["pcb.check_design", "pcb.set_arc_tracks"]);
    }

    #[test]
    fn altium_and_kicad_synonyms_find_canonical_catalog_commands() {
        // trace -> track/route
        let trace = catalog_ids("trace");
        assert_eq!(trace.first().copied(), Some("pcb.add_tracks"), "trace top hits: {:?}", &trace[..5.min(trace.len())]);
        assert!(trace.contains(&"pcb.set_track_width"));

        // pour / polygon / copper pour -> zone commands
        let pour = catalog_ids("pour");
        assert_eq!(pour.first().copied(), Some("pcb.refill_zones"), "pour top hits: {:?}", &pour[..5.min(pour.len())]);
        assert!(pour.contains(&"pcb.add_zone"));
        assert!(pour.contains(&"pcb.unfill_zones"));

        let copper_pour = catalog_ids("copper pour");
        assert_eq!(copper_pour.first().copied(), Some("pcb.refill_zones"), "copper pour top hits: {:?}", &copper_pour[..5.min(copper_pour.len())]);
        assert!(copper_pour.contains(&"pcb.add_zone"));

        let polygon = catalog_ids("polygon");
        assert!(polygon.iter().take(6).any(|&id| id == "pcb.add_zone"), "polygon top hits: {:?}", &polygon[..6.min(polygon.len())]);
        assert!(polygon.iter().take(6).any(|&id| id == "pcb.refill_zones"));

        // schematic <-> sheet
        let schematic = catalog_ids("schematic");
        assert!(schematic.contains(&"sheet.create"));
        let sheet = catalog_ids("sheet");
        assert!(sheet.iter().take(10).any(|&id| id == "sheet.create"));
        assert!(sheet.contains(&"schematic.place_symbol"));

        // part / component / symbol / footprint / landpattern / decal
        for term in ["component", "landpattern", "decal"] {
            let hits = catalog_ids(term);
            assert!(hits.contains(&"pcb.place_footprint"), "{term} should find pcb.place_footprint");
            assert!(hits.contains(&"schematic.place_symbol"), "{term} should find schematic.place_symbol");
        }

        // ratnest / ratsnest / airwire / flyline
        for term in ["ratnest", "ratsnest", "airwire", "flyline"] {
            let hits = catalog_ids(term);
            assert_eq!(hits.first().copied(), Some("pcb.placement_report"), "{term} top hits: {:?}", &hits[..5.min(hits.len())]);
        }

        // DRC ranks pcb.check_design #1 despite "DRC" appearing in pcb.set_arc_tracks's summary
        let drc = catalog_ids("drc");
        assert_eq!(drc.first().copied(), Some("pcb.check_design"), "drc top hits: {:?}", &drc[..5.min(drc.len())]);

        // ERC
        let erc = catalog_ids("erc");
        assert!(erc.iter().take(3).any(|&id| id == "schematic.run_erc"), "erc top hits: {:?}", &erc[..3.min(erc.len())]);
        assert!(erc.iter().take(3).any(|&id| id == "schematic.erc_report"));

        // Output queries rank export first, while the connectivity query finds the checker.
        for (term, expected) in [
            ("gerber export", "pcb.export_fabrication"),
            ("excellon export", "pcb.export_fabrication"),
            ("cam export", "pcb.export_fabrication"),
            ("gerber connectivity", "pcb.check_fabrication_connectivity"),
        ] {
            let hits = catalog_ids(term);
            assert_eq!(hits.first().copied(), Some(expected), "{term} top hits: {:?}", &hits[..5.min(hits.len())]);
        }

        // Altium overlay -> silkscreen
        let overlay = catalog_ids("overlay");
        assert!(overlay.iter().take(3).any(|&id| id == "pcb.set_silkscreen"), "overlay top hits: {:?}", &overlay[..3.min(overlay.len())]);

        // Altium designator / refdes -> annotation & reference
        for term in ["designator", "refdes"] {
            let hits = catalog_ids(term);
            assert!(hits.iter().take(5).any(|&id| id == "annotate.preview"), "{term} top hits: {:?}", &hits[..5.min(hits.len())]);
        }

        // ECO -> board update
        let eco = catalog_ids("eco");
        assert!(eco.iter().take(5).any(|&id| id == "pcb.preview_update"), "eco top hits: {:?}", &eco[..5.min(eco.len())]);
        assert!(eco.iter().take(5).any(|&id| id == "pcb.apply_update"));

        // DNP -> assembly variant population
        let dnp = catalog_ids("dnp");
        assert!(dnp.iter().take(5).any(|&id| id == "project.set_variant_population"), "dnp top hits: {:?}", &dnp[..5.min(dnp.len())]);

        // Diff pair -> differential pair
        let diff_pair = catalog_ids("diff pair");
        assert!(diff_pair.iter().take(3).any(|&id| id == "nets.create_pair"), "diff pair top hits: {:?}", &diff_pair[..3.min(diff_pair.len())]);

        // Stackup / layer stack -> board setup
        let stackup = catalog_ids("layer stack");
        assert!(stackup.iter().take(5).any(|&id| id == "pcb.set_board_setup"), "layer stack top hits: {:?}", &stackup[..5.min(stackup.len())]);

        // Pick and place / CPL -> BOM and placement files
        for term in ["pick and place", "cpl", "bill of materials"] {
            let hits = catalog_ids(term);
            assert!(
                hits.iter().take(5).any(|&id| id == "pcb.export_assembly" || id == "project.export_bom" || id == "project.bom"),
                "{term} top hits: {:?}",
                &hits[..5.min(hits.len())]
            );
        }

        // Ripup -> unroute
        let ripup = catalog_ids("ripup");
        assert_eq!(ripup.first().copied(), Some("pcb.unroute_connection"), "ripup top hits: {:?}", &ripup[..5.min(ripup.len())]);
    }

    #[test]
    fn add_finds_the_commands_that_place() {
        for query in ["add part", "add component", "place part", "insert part"] {
            let ids = catalog_ids(query);
            assert_eq!(ids.first().copied(), Some("schematic.place_part"), "{query}: {:?}", &ids[..5.min(ids.len())]);
        }
        let ids = catalog_ids("add symbol");
        assert!(ids.iter().take(3).any(|&id| id == "schematic.place_symbol"), "{:?}", &ids[..5.min(ids.len())]);
        // The word itself still comes before its synonyms.
        assert_eq!(catalog_ids("add via").first().copied(), Some("pcb.add_via"));
    }

    #[test]
    fn a_word_that_matches_nothing_does_not_hide_a_command() {
        let sample = [
            SearchableCommand { id: "a.place_part", title: "Place Part", summary: "Put a component on the sheet." },
            SearchableCommand { id: "b.assign", title: "Assign Part", summary: "Place the assigned component." },
            SearchableCommand { id: "c.part", title: "Part", summary: "" },
        ];
        let found = |query: &str| search_commands(&sample, query).into_iter().map(|hit| sample[hit.index].id).collect::<Vec<_>>();
        // Every word matches the second command only; the first misses "assign", the third two words.
        assert_eq!(found("place part assign part component"), ["b.assign", "a.place_part"]);
        // Two different words must both match, also when one is repeated, and so must a command ID.
        assert!(found("place nonsense").is_empty());
        assert!(found("place nonsense places").is_empty());
        assert!(found("a.place_part place nonsense").is_empty());

        let ids: Vec<String> = (0..30).map(|n| format!("x.place_part_{n}")).collect();
        let many: Vec<_> = ids.iter().map(|id| SearchableCommand { id, title: "Place Part", summary: "" }).collect();
        assert_eq!(search_commands(&many, "place part nonsense").len(), MAX_PARTIAL_HITS);

        let ids = catalog_ids("place part assign part component");
        assert!(ids.contains(&"schematic.place_part"), "{ids:?}");
    }

    #[test]
    fn tokens_discarded_by_the_cap_do_not_change_ranking() {
        let go16 = vec!["go"; MAX_QUERY_TOKENS].join(" ");
        let short_title = go16.clone();
        let long_title = format!("{go16} now");
        let sample = [
            SearchableCommand { id: "tools.short", title: &short_title, summary: "" },
            SearchableCommand { id: "tools.long", title: &long_title, summary: "" },
        ];
        let within_cap = search_commands(&sample, &go16);
        assert_eq!(within_cap.first().map(|hit| sample[hit.index].id), Some("tools.short"));
        // A 17th token is discarded, so it must not change the order or the scores.
        assert_eq!(search_commands(&sample, &format!("{go16} now")), within_cap);

        // Within the cap the whole text is kept, punctuation included.
        let (tokens, end) = parse_query_tokens("pcb.add_tracks route");
        assert_eq!(tokens.len(), 2);
        assert_eq!(end, None);
        let (tokens, end) = parse_query_tokens(&format!("{go16}  now"));
        assert_eq!(tokens.len(), MAX_QUERY_TOKENS);
        assert_eq!(end, Some(go16.len()));
    }

    #[test]
    fn summary_match_never_lowers_a_title_synonym_score() {
        let bare = [SearchableCommand { id: "tools.a", title: "Route", summary: "" }];
        let with_summary = [SearchableCommand { id: "tools.a", title: "Route", summary: "Trace." }];
        let bare_hits = search_commands(&bare, "trace");
        let summary_hits = search_commands(&with_summary, "trace");
        assert_eq!(bare_hits.len(), 1);
        assert_eq!(summary_hits.len(), 1);
        assert!(summary_hits[0].score >= bare_hits[0].score, "bare {bare_hits:?} vs summary {summary_hits:?}");

        // Still in the Expanded class: a direct title hit outranks it.
        let sample = [
            SearchableCommand { id: "tools.a", title: "Route", summary: "Trace." },
            SearchableCommand { id: "tools.b", title: "Trace Width", summary: "" },
        ];
        let ids: Vec<&str> = search_commands(&sample, "trace").into_iter().map(|hit| sample[hit.index].id).collect();
        assert_eq!(ids, vec!["tools.b", "tools.a"]);
    }

    #[test]
    fn two_character_fragments_find_titles_and_ids_below_direct_hits() {
        let ids = catalog_ids("do");
        assert!(ids.contains(&"edit.undo"), "`do` should find Undo: {ids:?}");

        let sample = [
            SearchableCommand { id: "edit.undo", title: "Undo", summary: "" },
            SearchableCommand { id: "tools.do_it", title: "Do It", summary: "" },
            SearchableCommand { id: "tools.other", title: "Other", summary: "Undo history." },
        ];
        let ranked: Vec<&str> = search_commands(&sample, "do").into_iter().map(|hit| sample[hit.index].id).collect();
        // Direct word hit first, infix title/ID hit next; summary infix stays unmatched under 3 bytes.
        assert_eq!(ranked, vec!["tools.do_it", "edit.undo"]);
    }

    #[test]
    fn search_descriptors_skips_malformed_entries_and_preserves_original_indices() {
        let descriptors = vec![
            json!({"title": "Missing id"}),
            json!({"id": "view.set_ratsnest_visibility", "title": "Ratsnest Visibility", "summary": "Show or hide accepted logical connections."}),
            json!({"id": "pcb.add_tracks", "title": "Route Track", "summary": "Add copper track segments."}),
        ];
        let hits = search_descriptors(&descriptors, "airwire");
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].index, 1);

        let trace_hits = search_descriptors(&descriptors, "trace");
        assert_eq!(trace_hits.len(), 1);
        assert_eq!(trace_hits[0].index, 2);
    }

    #[test]
    fn bounded_query_truncation_handles_oversized_and_multibyte_inputs_safely() {
        let oversized = "trace ".repeat(200);
        let hits = catalog_ids(&oversized);
        assert_eq!(hits.first().copied(), Some("pcb.add_tracks"));

        let multibyte = format!("{}ééé", "a".repeat(MAX_QUERY_BYTES - 1));
        assert!(truncate_utf8(&multibyte, MAX_QUERY_BYTES).len() <= MAX_QUERY_BYTES);

        assert!(catalog_ids("...---...").is_empty());
    }
}
