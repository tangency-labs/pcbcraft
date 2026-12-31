//! The public command API: its compatibility version, the catalog revision and the committed
//! contract snapshot.
//!
//! Three things, kept apart. [`COMMAND_API_VERSION`] is one number for the whole command
//! contract; it rises only when a published change breaks existing callers. [`catalog_revision`]
//! fingerprints the described commands, so a client can drop cached discovery data; a new
//! revision alone does not mean callers are incompatible. Schemas and [`CAPABILITIES`] say what
//! the running build supports. None of them is the MCP protocol version, the build's version or a
//! native file-format number, and none is saved in projects.
//!
//! `docs/schemas/command-contracts.json` snapshots every command's contract. [`check_snapshot`]
//! compares the described commands with it and labels detected differences compatible or breaking
//! ([`compare`]). Against an unchanged snapshot, a detected breaking difference requires a higher
//! `COMMAND_API_VERSION`. A same-commit snapshot rewrite needs comparison with a retained prior
//! snapshot through [`compare_snapshots`]; neither check detects behavior absent from the schemas.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

/// The command API compatibility version. Raise it only by an explicit decision that a published
/// change breaks existing callers; backward-compatible catalog additions change
/// [`catalog_revision`] instead, and the version never falls.
/// Version 5 requires explicit confirmation above the board removal limit.
pub const COMMAND_API_VERSION: u32 = 5;

/// The optional protocol features this build offers, so a client can check before relying on
/// one. Features are only ever appended.
pub const CAPABILITIES: &[&str] = &["command_api", "error_codes", "version_check", "deprecation_warnings"];

/// Validate an optional API version for a known command before dispatch. A missing or null
/// version selects the current API on the raw live endpoint.
///
/// # Errors
/// Returns `InvalidParams` for a malformed version and `VersionMismatch` for a different version.
pub fn check_version(command: &str, stated: &Value, current: u32) -> Result<(), crate::CommandError> {
    if stated.is_null() {
        return Ok(());
    }
    let Some(stated) = stated.as_u64().filter(|version| *version > 0) else {
        return Err(crate::CommandError::InvalidParams("`version` must be a positive integer".into()));
    };
    if stated == u64::from(current) { Ok(()) } else { Err(crate::CommandError::VersionMismatch { command: command.to_owned(), stated, current }) }
}

/// A still-supported command or top-level parameter announced for removal in a later release.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Deprecation {
    /// The command id.
    pub command: &'static str,
    /// A parameter name, or `None` for the entire command.
    pub parameter: Option<&'static str>,
    /// The first release that marked it deprecated.
    pub since: &'static str,
    /// The command id or parameter name to use instead, if there is one.
    pub replacement: Option<&'static str>,
}

/// The one deprecation table used by discovery and execution on this build.
/// Announce a removal for at least one release before removing the old contract.
pub const DEPRECATIONS: &[Deprecation] = &[];

/// Add matching deprecation annotations without changing the accepted parameter schema.
pub fn mark_deprecations(described: &mut Value, deprecations: &[Deprecation]) {
    for entry in deprecations {
        if described["id"] != entry.command {
            continue;
        }
        let target = match entry.parameter {
            None => Some(&mut *described),
            Some(parameter) => {
                described.get_mut("params").and_then(|params| params.get_mut("properties")).and_then(|properties| properties.get_mut(parameter))
            }
        };
        if let Some(target) = target.and_then(Value::as_object_mut) {
            target.insert("deprecated".into(), Value::Bool(true));
            target.insert("x-deprecation".into(), serde_json::json!({"since": entry.since, "replacement": entry.replacement}));
        }
    }
}

/// Give one warning per deprecated command or explicitly supplied parameter, even if its
/// value is null. Callers include warnings only on success.
pub fn deprecation_warnings(command: &str, params: &Value, deprecations: &[Deprecation]) -> Vec<Value> {
    deprecations
        .iter()
        .filter(|entry| entry.command == command && entry.parameter.is_none_or(|name| params.get(name).is_some()))
        .map(|entry| {
            let what = entry.parameter.map_or_else(|| format!("`{command}`"), |name| format!("`{name}` of `{command}`"));
            let instead = entry.replacement.map(|name| format!("; use `{name}` instead")).unwrap_or_default();
            serde_json::json!({
                "code": "deprecated", "command": command, "parameter": entry.parameter,
                "since": entry.since, "replacement": entry.replacement,
                "message": format!("{what} is deprecated since {} and will be removed in a later release{instead}", entry.since),
            })
        })
        .collect()
}

/// A fingerprint of `described` commands as discovery returns them: hex SHA-256 of the list sorted
/// by id, every object's keys sorted, prose included. Any change a client could have cached
/// changes it: a command added or removed, a parameter changed, a title reworded. The live editor
/// and a headless session describe different commands, and builds differ, so each reports its own.
pub fn catalog_revision(described: &[Value]) -> String {
    let mut sorted: Vec<Value> = described.iter().map(sorted_keys).collect();
    sorted.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()).then_with(|| a.to_string().cmp(&b.to_string())));
    hex(&Value::Array(sorted).to_string())
}

/// Hex SHA-256 of `text`.
fn hex(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `value` rebuilt with every object's keys sorted, whatever map order `serde_json` was built with.
fn sorted_keys(value: &Value) -> Value {
    match value {
        Value::Object(object) => {
            let sorted: BTreeMap<&String, Value> = object.iter().map(|(key, value)| (key, sorted_keys(value))).collect();
            Value::Object(sorted.into_iter().map(|(key, value)| (key.clone(), value)).collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(sorted_keys).collect()),
        other => other.clone(),
    }
}

/// A described command's contract as the snapshot stores it: the description without `id` and
/// without prose (`title`, `summary`, `description`) or deprecation annotations of the command
/// and its schemas, keys sorted. Data values (`const`, `default`, `enum`, `examples`) are kept whole, and parameter
/// names are kept even when a parameter is called `title`.
pub fn contract_of(description: &Value) -> Value {
    let mut contract = contract(description, Level::Schema);
    if let Some(object) = contract.as_object_mut() {
        object.remove("id");
    }
    contract
}

/// Schema keywords whose object keys are parameter or definition names, not keywords. Under
/// `dependentRequired`, `dependentSchemas` and `dependencies` every key names a parameter, so no
/// key there is prose.
const NAMED_MAPS: &[&str] = &["properties", "patternProperties", "$defs", "definitions", "dependentRequired", "dependentSchemas", "dependencies"];

/// Schema keywords whose values are data (allowed, default or sample values), not schemas.
const DATA_VALUES: &[&str] = &["const", "default", "enum", "examples"];

/// What a JSON value is within a described command.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Level {
    /// The command or a schema: its prose keys are dropped.
    Schema,
    /// A map from parameter or definition names to schemas: every key is kept.
    Names,
    /// A data value inside a schema: kept whole, even a key called `title`.
    Data,
}

/// Drop prose and deprecation annotations when rebuilding schema objects with sorted keys.
/// Keep parameter names and data values intact, including keys called `title` or `deprecated`.
fn contract(value: &Value, level: Level) -> Value {
    match value {
        Value::Object(object) => {
            let sorted: BTreeMap<&String, Value> = object
                .iter()
                .filter(|(key, _)| {
                    level != Level::Schema || !matches!(key.as_str(), "title" | "summary" | "description" | "deprecated" | "x-deprecation")
                })
                .map(|(key, value)| {
                    let inner = match level {
                        Level::Schema if NAMED_MAPS.contains(&key.as_str()) => Level::Names,
                        Level::Schema if DATA_VALUES.contains(&key.as_str()) => Level::Data,
                        Level::Schema | Level::Names => Level::Schema,
                        Level::Data => Level::Data,
                    };
                    (key, contract(value, inner))
                })
                .collect();
            Value::Object(sorted.into_iter().map(|(key, value)| (key.clone(), value)).collect::<Map<String, Value>>())
        }
        Value::Array(items) => {
            let inner = if level == Level::Data { Level::Data } else { Level::Schema };
            Value::Array(items.iter().map(|item| contract(item, inner)).collect())
        }
        other => other.clone(),
    }
}

/// One difference between a snapshot contract and the described one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    /// Whether a caller valid under the old contract may fail or get a different result.
    pub breaking: bool,
    /// The command, the path in its contract and what changed, for example
    /// ``"`edit.undo` params.required: now requires `note`"``.
    pub what: String,
}

impl std::fmt::Display for Change {
    /// Format the severity label and difference description, returning formatting errors.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", if self.breaking { "breaking" } else { "compatible" }, self.what)
    }
}

/// Lower bounds: a lower or dropped value accepts more.
const LOWER_BOUNDS: &[&str] = &["minimum", "exclusiveMinimum", "minLength", "minItems", "minProperties"];
/// Upper bounds: a higher or dropped value accepts more.
const UPPER_BOUNDS: &[&str] = &["maximum", "exclusiveMaximum", "maxLength", "maxItems", "maxProperties"];
/// Keywords compared only as a whole: any change under one is breaking, because whether it accepts
/// more or less depends on the schema around it (`not` inverts, `dependentRequired` and the other
/// dependency maps tie parameters together, `$ref` points elsewhere). Exceptions whose added
/// conditions cannot match any input the old schema accepted (`is_disjoint_if_then`,
/// `is_disjoint_all_of`, `is_disjoint_dependent_required`) are handled in [`schema`] and
/// documented on [`compare`].
const WHOLE: &[&str] = &["not", "allOf", "$ref", "if", "then", "else", "patternProperties", "dependentRequired", "dependentSchemas", "dependencies"];
/// Restrictions: dropping one accepts more; adding or changing one may refuse a valid call.
const RESTRICTIONS: &[&str] = &["pattern", "format", "const", "multipleOf"];

/// Detected differences between the `old` and `new` contract of the command `id`, labelled.
///
/// A difference is compatible when every call valid under `old` stays valid with the same meaning
/// as far as the schema can tell; otherwise it is breaking. If either parameter schema contains
/// `$ref`, `$dynamicRef` or `$recursiveRef`, every difference in it is conservatively breaking:
/// an unchanged reference can target any location, including one used under `not`. Unequal
/// referenced schemas with no child diagnostic are reported as a whole (an empty map can be
/// a reference target too). The same conservative treatment applies if either schema contains
/// `unevaluatedProperties` or `unevaluatedItems`: a locally looser alternative can stop evaluating
/// a property or item, so an unchanged outer restriction can refuse a formerly valid call. These
/// scans include data values too, which can only cause extra breaking labels. Without references
/// or unevaluated keywords the rules below apply by keyword, at every depth:
/// - `properties`: an added parameter is compatible only when the old object refused unknown
///   names (`additionalProperties: false` and no `patternProperties`), since otherwise a call
///   could already pass that name with any value; whether it is required is `required`'s
///   business. A removed parameter is breaking; common ones are compared in turn.
/// - `$defs`, `definitions`: an added name is compatible; a removed or changed one is breaking,
///   since a definition may be used under `not` (or through `$ref` inside `not`, `if` or `else`),
///   where loosening it refuses calls that were valid.
/// - `default`: added, changed or dropped is breaking, since it may change what an omitted
///   parameter means (a new parameter's default is part of the parameter added). A schema that
///   carries a `default` anywhere inside is never replaced by "accept anything" compatibly.
/// - `required`: a newly required name is breaking; a name no longer required is compatible.
/// - `type`: compatible when every old type is still allowed (`integer` within `number`) or the
///   keyword is dropped; narrowed or added is breaking.
/// - `enum`: members added or the keyword dropped is compatible; a member removed or the keyword
///   added is breaking.
/// - lower and upper bounds (`minimum` .. `maxProperties`): loosened or dropped is compatible,
///   tightened or added is breaking.
/// - `uniqueItems`: dropped or set false is compatible, otherwise breaking.
/// - `pattern`, `format`, `const`, `multipleOf`: dropped is compatible; added or changed is
///   breaking.
/// - `items`, `additionalProperties`, `propertyNames`: a schema or `true`/`false`; loosened (from `false`, or to
///   accept anything) is compatible, tightened breaking, schemas compared in turn.
/// - `anyOf`: alternatives appended is compatible, removed breaking; common ones are compared.
/// - `oneOf`: any change is breaking, because a value that matched one alternative may then
///   match two, and `oneOf` refuses it; common alternatives are still compared for the path.
///   When a required `const` property tells every alternative apart, no value can match two, so
///   alternatives are compared as ordinary schemas (see `is_tagged_one_of`).
///   `null` or one other type cannot overlap, so there the alternatives are compared as ordinary
///   schemas (see `is_nullable`).
/// - `prefixItems`: compared item by item; a changed length is breaking.
/// - `examples`: an annotation, so compatible.
/// - `if`/`then`/`else`: adding `if` and `then` together with no `else` is compatible for an
///   object schema if the guard requires a name excluded by the old closed schema or restricts
///   an old required enum property to new values. Other changes are breaking.
/// - `allOf`: adding it, or appending entries to an existing `allOf` while keeping every earlier
///   entry unchanged, is compatible when every added entry is an `if`/`then` pair (no `else`)
///   whose guard is disjoint from the old schema by the same rule as a top-level `if`/`then`, so
///   an operation-specific condition can join a schema that already has one. Other changes are
///   breaking.
/// - a top-level `oneOf` added to a closed object whose alternatives are only `required` lists
///   is compatible when one alternative names only old required parameters and every other one
///   requires a parameter the old schema refused, so each old call matches exactly one (see
///   `is_exclusive_required_one_of`).
/// - an `anyOf` added where none was is compatible when one alternative is only a non-empty
///   `required` list naming parameters the old schema already required: every old call matches
///   that alternative (see `is_covering_required_any_of`).
/// - wrapping a typed schema without `default` in a pure `oneOf` that keeps the old schema verbatim
///   as one arm and adds only arms with disjoint JSON `type`s (`integer` overlapping `number`) is
///   compatible, because every old value matches that one arm and no other (see
///   `is_disjoint_type_one_of_widening`).
/// - `dependentRequired`: adding it, or adding new trigger entries while keeping every existing
///   entry unchanged, is compatible on a closed `object` schema (`additionalProperties: false` and
///   no `patternProperties`) when every newly added trigger name was absent from the old schema's
///   `properties` (no old input could contain that property) and maps to a list of parameter names
///   (see `is_disjoint_dependent_required`). Other changes are breaking.
/// - `not`, `$ref`, `patternProperties`, `dependentSchemas`, `dependencies`: compared as a whole;
///   any change is breaking.
/// - any other keyword: any change is breaking, because the classifier cannot tell.
///
/// Outside the parameter schema (for example `scope`), any change is breaking. A command only in
/// `new` is compatible; a command only in `old` is breaking (see [`check_snapshot`]).
pub fn compare(id: &str, old: &Value, new: &Value) -> Vec<Change> {
    let mut changes = Vec::new();
    let empty = Map::new();
    let (old_object, new_object) = (old.as_object().unwrap_or(&empty), new.as_object().unwrap_or(&empty));
    for key in old_object.keys().chain(new_object.keys()).collect::<BTreeSet<_>>() {
        let (before, after) = (old_object.get(key), new_object.get(key));
        if before == after {
            continue;
        }
        if key == "params" {
            let old = before.unwrap_or(&Value::Bool(true));
            let new = after.unwrap_or(&Value::Bool(true));
            let first = changes.len();
            schema(&mut Walk { id, out: &mut changes }, key, old, new);
            let context = if has_reference(old) || has_reference(new) {
                Some("schema contains a reference; target context is unknown")
            } else if has_unevaluated(old) || has_unevaluated(new) {
                Some("schema contains unevaluatedProperties or unevaluatedItems; evaluation context is unknown")
            } else {
                None
            };
            if let Some(context) = context {
                if changes.len() == first {
                    Walk { id, out: &mut changes }.push(true, key, format!("changed from {old} to {new} ({context})"));
                }
                for change in &mut changes[first..] {
                    if !change.breaking {
                        change.breaking = true;
                        change.what.push_str(&format!(" ({context})"));
                    }
                }
            }
        } else {
            Walk { id, out: &mut changes }.push(true, key, format!("changed from {} to {}", shown(before), shown(after)));
        }
    }
    changes
}

/// Where [`compare`] writes its findings for one command.
struct Walk<'a> {
    id: &'a str,
    out: &'a mut Vec<Change>,
}

impl Walk<'_> {
    fn push(&mut self, breaking: bool, path: &str, what: String) {
        self.out.push(Change { breaking, what: format!("`{}` {path}: {what}", self.id) });
    }
}

/// A JSON value for a message; a missing one reads `absent`.
fn shown(value: Option<&Value>) -> String {
    value.map_or_else(|| "absent".to_owned(), Value::to_string)
}

/// Whether a schema position accepts every value: absent, `true` or `{}`.
fn accepts_all(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Bool(true)) => true,
        Some(Value::Object(object)) => object.is_empty(),
        _ => false,
    }
}

/// Compare two schemas at `path`. Booleans and non-objects are compared as a whole. A change
/// from `false` is compatible, as is loosening to accept everything unless the old schema carries
/// a `default` (dropping it may change what an omitted value means). Other differences are breaking.
/// [`compare`] promotes these local labels when references or unevaluated keywords make context
/// unknown.
fn schema(walk: &mut Walk, path: &str, old: &Value, new: &Value) {
    if old == new {
        return;
    }
    let (Some(old_object), Some(new_object)) = (old.as_object(), new.as_object()) else {
        let loosened = old == &Value::Bool(false) || (accepts_all(Some(new)) && !has_default(old));
        walk.push(!loosened, path, format!("changed from {old} to {new}"));
        return;
    };
    if is_disjoint_type_one_of_widening(old, old_object, new_object) {
        walk.push(false, path, format!("changed from {old} to {new}"));
        return;
    }
    let closed = old_object.get("additionalProperties") == Some(&Value::Bool(false)) && !old_object.contains_key("patternProperties");
    let compatible_if_then = is_disjoint_if_then(old_object, new_object, closed);
    let compatible_all_of = is_disjoint_all_of(old_object, new_object, closed);
    let compatible_dependent_required = is_disjoint_dependent_required(old_object, new_object, closed);
    let compatible_one_of = is_exclusive_required_one_of(old_object, new_object, closed);
    let compatible_any_of = is_covering_required_any_of(old_object, new_object);
    for key in old_object.keys().chain(new_object.keys()).collect::<BTreeSet<_>>() {
        let (before, after) = (old_object.get(key), new_object.get(key));
        if before != after {
            if (compatible_if_then && matches!(key.as_str(), "if" | "then"))
                || (compatible_all_of && key == "allOf")
                || (compatible_dependent_required && key == "dependentRequired")
                || (compatible_one_of && key == "oneOf")
                || (compatible_any_of && key == "anyOf")
            {
                walk.push(false, &format!("{path}.{key}"), format!("changed from {} to {}", shown(before), shown(after)));
            } else {
                keyword(walk, &format!("{path}.{key}"), key, before, after, closed);
            }
        }
    }
}

/// Compare JSON values under JSON Schema equality, including numerically equal values nested
/// within arrays and objects.
fn json_schema_equal(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Number(_), Value::Number(_)) => number_order(a, b) == Some(std::cmp::Ordering::Equal),
        (Value::Array(left), Value::Array(right)) => left.len() == right.len() && left.iter().zip(right).all(|(a, b)| json_schema_equal(a, b)),
        (Value::Object(left), Value::Object(right)) => {
            left.len() == right.len() && left.iter().all(|(key, value)| right.get(key).is_some_and(|other| json_schema_equal(value, other)))
        }
        _ => a == b,
    }
}

/// A new `if`/`then` without `else` is compatible when its object guard cannot
/// match any old input, including a required property the old schema disallows.
fn is_disjoint_if_then(old: &Map<String, Value>, new: &Map<String, Value>, closed: bool) -> bool {
    if old.contains_key("if") || old.contains_key("then") || old.contains_key("else") || new.contains_key("else") {
        return false;
    }
    let (Some(Value::Object(if_obj)), Some(_)) = (new.get("if"), new.get("then")) else {
        return false;
    };
    is_disjoint_guard(old, if_obj, closed)
}

/// Adding or extending `allOf` is compatible when every existing entry is kept unchanged as a
/// prefix and every added entry is an `if`/`then` pair without `else` whose guard
/// [`is_disjoint_guard`] cannot match any old input.
fn is_disjoint_all_of(old: &Map<String, Value>, new: &Map<String, Value>, closed: bool) -> bool {
    let old_entries = match old.get("allOf") {
        None => &[][..],
        Some(Value::Array(entries)) => entries.as_slice(),
        Some(_) => return false,
    };
    let Some(new_entries) = new.get("allOf").and_then(Value::as_array) else {
        return false;
    };
    let Some(added) = new_entries.strip_prefix(old_entries).filter(|added| !added.is_empty()) else {
        return false;
    };
    added.iter().all(|entry| {
        let Some(entry) = entry.as_object() else { return false };
        let Some(if_obj) = entry.get("if").and_then(Value::as_object) else { return false };
        entry.len() == 2 && entry.contains_key("then") && is_disjoint_guard(old, if_obj, closed)
    })
}

/// Adding or extending `dependentRequired` on a closed `object` schema is compatible when every
/// existing entry is kept unchanged and every newly added trigger property was disallowed by the
/// old schema (absent from `old.properties`), so no old input can trigger any added requirement.
fn is_disjoint_dependent_required(old: &Map<String, Value>, new: &Map<String, Value>, closed: bool) -> bool {
    if !closed || old.get("type").and_then(Value::as_str) != Some("object") {
        return false;
    }
    let empty = Map::new();
    let old_deps = match old.get("dependentRequired") {
        None => &empty,
        Some(Value::Object(entries)) => entries,
        Some(_) => return false,
    };
    let Some(new_deps) = new.get("dependentRequired").and_then(Value::as_object) else {
        return false;
    };
    if new_deps.len() <= old_deps.len() {
        return false;
    }
    if !old_deps.iter().all(|(key, value)| new_deps.get(key) == Some(value)) {
        return false;
    }
    let old_props = old.get("properties").and_then(Value::as_object).unwrap_or(&empty);
    new_deps
        .iter()
        .filter(|(key, _)| !old_deps.contains_key(*key))
        .all(|(key, value)| !old_props.contains_key(key) && value.as_array().is_some_and(|names| names.iter().all(Value::is_string)))
}

/// An `anyOf` added where the old schema had none accepts every old call when one of its
/// alternatives is only a non-empty `required` list of names the old schema already required:
/// every value the old schema accepted has those names (or is not an object, which `required`
/// does not constrain), so it matches that alternative. Returns `false` otherwise, leaving the
/// change to the general `anyOf` rule.
fn is_covering_required_any_of(old: &Map<String, Value>, new: &Map<String, Value>) -> bool {
    if old.contains_key("anyOf") {
        return false;
    }
    let Some(alternatives) = new.get("anyOf").and_then(Value::as_array) else { return false };
    let old_required: Vec<&str> =
        old.get("required").and_then(Value::as_array).map_or_else(Vec::new, |names| names.iter().filter_map(Value::as_str).collect());
    alternatives.iter().any(|alternative| {
        let Some(alternative) = alternative.as_object().filter(|alternative| alternative.len() == 1) else { return false };
        alternative
            .get("required")
            .and_then(Value::as_array)
            .is_some_and(|names| !names.is_empty() && names.iter().all(|name| name.as_str().is_some_and(|name| old_required.contains(&name))))
    })
}

/// A new top-level `oneOf` of exclusive parameter forms is compatible when every call the old
/// closed object schema accepted matches exactly one alternative. The old schema must be a closed
/// `object` without `oneOf`, and each alternative must be only a non-empty `required` list. Exactly
/// one alternative may name only parameters the old schema already required (every old call
/// matches it); every other alternative must require a name the old schema refused (no old call
/// matches it). Anything else returns `false`, leaving the change to the general `oneOf` rule.
fn is_exclusive_required_one_of(old: &Map<String, Value>, new: &Map<String, Value>, closed: bool) -> bool {
    /// The strings of a list of names, or `None` when it is absent or holds a non-string.
    fn names(value: Option<&Value>) -> Option<Vec<&str>> {
        value?.as_array()?.iter().map(Value::as_str).collect()
    }
    if !closed || old.contains_key("oneOf") || old.get("type").and_then(Value::as_str) != Some("object") {
        return false;
    }
    let Some(entries) = new.get("oneOf").and_then(Value::as_array).filter(|entries| !entries.is_empty()) else {
        return false;
    };
    let old_required = names(old.get("required")).unwrap_or_default();
    let empty = Map::new();
    let old_props = old.get("properties").and_then(Value::as_object).unwrap_or(&empty);
    let mut always = 0;
    for entry in entries {
        let Some(entry) = entry.as_object().filter(|entry| entry.len() == 1) else { return false };
        let Some(required) = names(entry.get("required")).filter(|required| !required.is_empty()) else { return false };
        if required.iter().all(|name| old_required.contains(name)) {
            always += 1;
        } else if required.iter().all(|name| old_props.contains_key(*name)) {
            return false;
        }
    }
    always == 1
}

/// Whether `new_object` widens `old` into a pure `oneOf` keeping `old` verbatim as one arm and
/// adding only arms that are disjoint from `old` — either by JSON `type` (`integer` overlaps
/// `number`) or by a numeric `const` outside `old`'s numeric bounds. Every value `old` accepted
/// then matches that one arm and no other. A `default` on `old` disqualifies the widening so
/// default-value semantics are not moved.
fn is_disjoint_type_one_of_widening(old: &Value, old_object: &Map<String, Value>, new_object: &Map<String, Value>) -> bool {
    if has_default(old) || new_object.len() != 1 {
        return false;
    }
    let Some(old_types) = types(old_object.get("type")).filter(|set| !set.is_empty()) else {
        return false;
    };
    let Some(arms) = new_object.get("oneOf").and_then(Value::as_array).filter(|arms| arms.len() >= 2) else {
        return false;
    };
    let mut matched_old = 0usize;
    for arm in arms {
        if arm == old {
            matched_old += 1;
            continue;
        }
        let Some(arm_object) = arm.as_object() else {
            return false;
        };
        let Some(arm_types) = types(arm_object.get("type")).filter(|set| !set.is_empty()) else {
            return false;
        };
        if types_overlap(&old_types, &arm_types) && !is_disjoint_numeric_const(old_object, arm_object) {
            return false;
        }
    }
    matched_old == 1
}

/// Whether `arm` fixes a numeric `const` that falls strictly outside `old`'s numeric bounds, so
/// no value accepted by `old` can also match `arm`.
fn is_disjoint_numeric_const(old: &Map<String, Value>, arm: &Map<String, Value>) -> bool {
    use std::cmp::Ordering;
    let Some(value) = arm.get("const").filter(|value| value.is_number()) else {
        return false;
    };
    old.get("minimum").is_some_and(|bound| number_order(value, bound) == Some(Ordering::Less))
        || old.get("exclusiveMinimum").is_some_and(|bound| matches!(number_order(value, bound), Some(Ordering::Less | Ordering::Equal)))
        || old.get("maximum").is_some_and(|bound| number_order(value, bound) == Some(Ordering::Greater))
        || old.get("exclusiveMaximum").is_some_and(|bound| matches!(number_order(value, bound), Some(Ordering::Greater | Ordering::Equal)))
}

/// Whether two JSON Schema `type` sets can match a common JSON value (`integer` is a subset of `number`).
fn types_overlap(left: &BTreeSet<&str>, right: &BTreeSet<&str>) -> bool {
    left.iter().any(|&a| right.iter().any(|&b| a == b || (a == "integer" && b == "number") || (a == "number" && b == "integer")))
}

/// Whether the object guard `if_obj` cannot match any input the old object schema accepted:
/// it requires a name the old closed schema refused, or restricts an old required enum property
/// to values outside that enum.
fn is_disjoint_guard(old: &Map<String, Value>, if_obj: &Map<String, Value>, closed: bool) -> bool {
    if old.get("type").and_then(Value::as_str) != Some("object") {
        return false;
    }
    let Some(old_props) = old.get("properties").and_then(Value::as_object) else {
        return false;
    };
    if closed
        && if_obj
            .get("required")
            .and_then(Value::as_array)
            .is_some_and(|names| names.iter().filter_map(Value::as_str).any(|name| !old_props.contains_key(name)))
    {
        return true;
    }
    let Some(old_required) = old.get("required").and_then(Value::as_array) else {
        return false;
    };
    let Some(if_props) = if_obj.get("properties").and_then(Value::as_object) else {
        return false;
    };
    if_props.iter().any(|(prop, cond)| {
        if !old_required.iter().any(|name| name.as_str() == Some(prop.as_str())) {
            return false;
        }
        let Some(old_enum) = old_props.get(prop).and_then(|s| s.get("enum")).and_then(Value::as_array) else {
            return false;
        };
        let Some(cond_obj) = cond.as_object() else {
            return false;
        };
        if let Some(const_val) = cond_obj.get("const") {
            return !old_enum.iter().any(|member| json_schema_equal(member, const_val));
        }
        if let Some(cond_enum) = cond_obj.get("enum").and_then(Value::as_array) {
            return cond_enum.iter().all(|v| !old_enum.iter().any(|member| json_schema_equal(member, v)));
        }
        false
    })
}

/// Classify one keyword that differs between two schemas; see [`compare`] for the rules.
/// `closed` says whether the old schema refused names it does not list.
fn keyword(walk: &mut Walk, path: &str, key: &str, before: Option<&Value>, after: Option<&Value>, closed: bool) {
    let change = format!("changed from {} to {}", shown(before), shown(after));
    match key {
        "properties" => named(walk, path, before, after, closed),
        "$defs" | "definitions" => definitions(walk, path, before, after),
        "required" => required(walk, path, before, after),
        "type" => {
            let compatible = match (types(before), types(after)) {
                (Some(old), Some(new)) => old.iter().all(|t| new.contains(t) || (*t == "integer" && new.contains("number"))),
                (Some(_), None) => after.is_none(),
                _ => false,
            };
            walk.push(!compatible, path, change);
        }
        "enum" => {
            let compatible = match (before.and_then(Value::as_array), after.and_then(Value::as_array)) {
                (Some(old), Some(new)) => old.iter().all(|member| new.contains(member)),
                _ => before.is_some() && after.is_none(),
            };
            walk.push(!compatible, path, change);
        }
        bound if LOWER_BOUNDS.contains(&bound) || UPPER_BOUNDS.contains(&bound) => {
            let compatible = match (before, after) {
                (Some(old), Some(new)) => match number_order(new, old) {
                    Some(order) if LOWER_BOUNDS.contains(&bound) => order.is_le(),
                    Some(order) => order.is_ge(),
                    None => false,
                },
                (Some(old), None) => old.is_number(),
                _ => false,
            };
            walk.push(!compatible, path, change);
        }
        "uniqueItems" => walk.push(!matches!(after, None | Some(Value::Bool(false))), path, change),
        restriction if RESTRICTIONS.contains(&restriction) => walk.push(after.is_some(), path, change),
        "default" => walk.push(true, path, change),
        "examples" => walk.push(false, path, change),
        "items" | "additionalProperties" | "propertyNames" => match (before, after) {
            (Some(old @ Value::Object(_)), Some(new @ Value::Object(_))) => schema(walk, path, old, new),
            _ => {
                let loosened = before == Some(&Value::Bool(false)) || (accepts_all(after) && !before.is_some_and(has_default));
                walk.push(!loosened, path, change);
            }
        },
        "anyOf" | "oneOf" | "prefixItems" => alternatives(walk, path, key, before, after),
        whole if WHOLE.contains(&whole) => walk.push(true, path, change),
        _ => walk.push(true, path, change),
    }
}

/// The order of two JSON numbers, exact: integers as integers (also beyond 2^53, where `f64`
/// rounds), an integer against a fraction by its whole part first, two fractions as `f64` (which
/// is how JSON fractions are read); `None` when either is not a number.
fn number_order(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    let integer = |value: &Value| value.as_i64().map(i128::from).or_else(|| value.as_u64().map(i128::from));
    match (integer(a), integer(b)) {
        (Some(a), Some(b)) => Some(a.cmp(&b)),
        (Some(a), None) => integer_against_fraction(a, b.as_f64()?),
        (None, Some(b)) => integer_against_fraction(b, a.as_f64()?).map(std::cmp::Ordering::reverse),
        (None, None) => a.as_f64()?.partial_cmp(&b.as_f64()?),
    }
}

/// The exact order of an integer and a fraction read from JSON. Every `f64` beyond 2^53 is a
/// whole number, so the fraction's whole part fits `i128` whenever it can equal the integer.
fn integer_against_fraction(integer: i128, fraction: f64) -> Option<std::cmp::Ordering> {
    use std::cmp::Ordering;
    if !fraction.is_finite() {
        return None;
    }
    let whole = fraction.floor();
    if whole >= 2f64.powi(100) {
        return Some(Ordering::Less);
    }
    if whole < -(2f64.powi(100)) {
        return Some(Ordering::Greater);
    }
    #[allow(clippy::cast_possible_truncation)] // whole is a whole number within +-2^100
    let whole_part = whole as i128;
    Some(match integer.cmp(&whole_part) {
        Ordering::Equal if fraction > whole => Ordering::Less,
        order => order,
    })
}

/// Whether a schema contains a reference at any depth. Reference strings alone do not reveal
/// their targets' polarity; even a target in `properties` can be reached through `not` elsewhere.
/// Looking inside data values too can only cause conservative breaking labels.
fn has_reference(value: &Value) -> bool {
    match value {
        Value::Object(object) => {
            object.keys().any(|key| matches!(key.as_str(), "$ref" | "$dynamicRef" | "$recursiveRef")) || object.values().any(has_reference)
        }
        Value::Array(items) => items.iter().any(has_reference),
        _ => false,
    }
}

/// Whether unevaluated properties or items can depend on annotations from another schema.
/// The recursive scan also includes data values, conservatively rejecting extra changes.
fn has_unevaluated(value: &Value) -> bool {
    match value {
        Value::Object(object) => {
            object.keys().any(|key| matches!(key.as_str(), "unevaluatedProperties" | "unevaluatedItems")) || object.values().any(has_unevaluated)
        }
        Value::Array(items) => items.iter().any(has_unevaluated),
        _ => false,
    }
}

/// Whether a schema carries a `default` keyword anywhere inside it.
fn has_default(value: &Value) -> bool {
    match value {
        Value::Object(object) => object.contains_key("default") || object.values().any(has_default),
        Value::Array(items) => items.iter().any(has_default),
        _ => false,
    }
}

/// Compare two `$defs` or `definitions` maps: a name added is compatible; a name removed or a
/// definition changed in any way is breaking, since a definition may be used under `not` (or
/// through `$ref` inside `not`, `if` or `else`), where a loosening refuses calls that were valid.
fn definitions(walk: &mut Walk, path: &str, before: Option<&Value>, after: Option<&Value>) {
    let empty = Map::new();
    let old = before.and_then(Value::as_object).unwrap_or(&empty);
    let new = after.and_then(Value::as_object).unwrap_or(&empty);
    for name in old.keys().chain(new.keys()).collect::<BTreeSet<_>>() {
        let inner = format!("{path}.{name}");
        match (old.get(name), new.get(name)) {
            (Some(a), Some(b)) if a != b => walk.push(true, &inner, format!("changed from {a} to {b}")),
            (None, Some(_)) => walk.push(false, &inner, "added".to_owned()),
            (Some(_), None) => walk.push(true, &inner, "removed".to_owned()),
            _ => {}
        }
    }
}

/// The types a `type` keyword allows, or `None` when it is not a string or a list of strings.
fn types(value: Option<&Value>) -> Option<BTreeSet<&str>> {
    match value? {
        Value::String(name) => Some(BTreeSet::from([name.as_str()])),
        Value::Array(names) => names.iter().map(Value::as_str).collect(),
        _ => None,
    }
}

/// Compare two `properties` maps: a name added is
/// compatible when `added_is_compatible` (else the old schema already accepted that name with any
/// value, so it is breaking), a name removed breaking, common names compared as schemas.
fn named(walk: &mut Walk, path: &str, before: Option<&Value>, after: Option<&Value>, added_is_compatible: bool) {
    let empty = Map::new();
    let old = before.and_then(Value::as_object).unwrap_or(&empty);
    let new = after.and_then(Value::as_object).unwrap_or(&empty);
    for name in old.keys().chain(new.keys()).collect::<BTreeSet<_>>() {
        let inner = format!("{path}.{name}");
        match (old.get(name), new.get(name)) {
            (Some(a), Some(b)) => schema(walk, &inner, a, b),
            (None, Some(_)) if added_is_compatible => walk.push(false, &inner, "added".to_owned()),
            (None, Some(_)) => walk.push(true, &inner, "added where the old schema accepted any name".to_owned()),
            (Some(_), None) => walk.push(true, &inner, "removed".to_owned()),
            (None, None) => {}
        }
    }
}

/// Compare two `required` lists: each name newly required is breaking, each name no longer
/// required compatible (unless the parameter itself was removed, which `properties` reports).
fn required(walk: &mut Walk, path: &str, before: Option<&Value>, after: Option<&Value>) {
    let names = |value: Option<&Value>| -> BTreeSet<String> {
        value.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
    };
    let (old, new) = (names(before), names(after));
    for name in new.difference(&old) {
        walk.push(true, path, format!("now requires `{name}`"));
    }
    for name in old.difference(&new) {
        walk.push(false, path, format!("no longer requires `{name}`"));
    }
}

/// Compare two lists of schemas under `anyOf`, `oneOf` or `prefixItems`. Common positions are
/// compared as schemas. Under `anyOf` appended alternatives are compatible; under `oneOf` every
/// difference is breaking, also a compatible one inside an alternative, since a value may then
/// match two alternatives. Nullable, tagged or explicitly excluded forms can prove disjointness,
/// and so does a tagged list beside one `null` arm in both, compared without that arm.
/// Under `prefixItems` a changed length is breaking. A list added or dropped is breaking.
fn alternatives(walk: &mut Walk, path: &str, key: &str, before: Option<&Value>, after: Option<&Value>) {
    let (Some(old), Some(new)) = (before.and_then(Value::as_array), after.and_then(Value::as_array)) else {
        walk.push(true, path, format!("changed from {} to {}", shown(before), shown(after)));
        return;
    };
    if key == "oneOf"
        && let (Some(old_tagged), Some(new_tagged)) = (without_null(old), without_null(new))
        && is_tagged_one_of(&old_tagged, &new_tagged)
    {
        // A value is null or an object, never both, so the null arm cannot overlap a tagged arm;
        // the tagged arms compare by position once it is set aside, wherever it stood.
        let (old_tagged, new_tagged) = (Value::Array(old_tagged), Value::Array(new_tagged));
        alternatives(walk, &format!("{path}(without null)"), key, Some(&old_tagged), Some(&new_tagged));
        return;
    }
    let disjoint_one_of = key == "oneOf" && ((is_nullable(old) && is_nullable(new)) || is_tagged_one_of(old, new) || excludes_old_forms(old, new));
    let mut inner = Vec::new();
    let mut nested = Walk { id: walk.id, out: &mut inner };
    for (index, (a, b)) in old.iter().zip(new).enumerate() {
        schema(&mut nested, &format!("{path}[{index}]"), a, b);
    }
    if new.len() > old.len() {
        nested.push(key != "anyOf" && !disjoint_one_of, path, format!("{} alternative(s) appended", new.len() - old.len()));
    } else if new.len() < old.len() {
        nested.push(true, path, format!("{} alternative(s) removed", old.len() - new.len()));
    }
    for mut change in inner {
        if key == "oneOf" && !disjoint_one_of && !change.breaking {
            change.breaking = true;
            change.what.push_str(" (inside oneOf, a value may now match two alternatives)");
        }
        walk.out.push(change);
    }
}

/// An appended form guarded by `not: {anyOf: [all original required forms]}` cannot
/// match a previously accepted call. Keep the old arms verbatim and limit the proof to
/// plain required lists, whose meaning does not depend on schema location.
fn excludes_old_forms(old: &[Value], new: &[Value]) -> bool {
    let Some([extra]) = new.strip_prefix(old) else { return false };
    let Some(guard) = extra.get("not").and_then(Value::as_object) else { return false };
    guard.len() == 1
        && guard.get("anyOf").and_then(Value::as_array).is_some_and(|arms| arms.as_slice() == old)
        && old.iter().all(|arm| arm.as_object().is_some_and(|fields| fields.len() == 1 && fields.contains_key("required")))
}

/// Whether one property tells every alternative of both `oneOf` lists apart: each alternative is
/// an object schema that requires the property and fixes it to a text `const`, no two alternatives
/// of a list share a text, and common positions keep theirs. A value then matches at most the
/// alternative that names its text, so a change inside one alternative cannot make another match.
fn is_tagged_one_of(old: &[Value], new: &[Value]) -> bool {
    /// The text each alternative fixes `name` to, or `None` when one does not or two share it.
    fn tags<'a>(list: &'a [Value], name: &str) -> Option<Vec<&'a str>> {
        let tags = list
            .iter()
            .map(|arm| {
                let required = arm.get("required")?.as_array()?.iter().any(|entry| entry.as_str() == Some(name));
                let object = arm.get("type")?.as_str() == Some("object");
                (required && object).then(|| arm.get("properties")?.get(name)?.get("const")?.as_str()).flatten()
            })
            .collect::<Option<Vec<_>>>()?;
        (tags.iter().collect::<BTreeSet<_>>().len() == tags.len()).then_some(tags)
    }
    let Some(names) = old.first().and_then(|arm| arm.get("properties")).and_then(Value::as_object) else { return false };
    names.keys().any(|name| match (tags(old, name), tags(new, name)) {
        (Some(old), Some(new)) => old.iter().zip(&new).all(|(a, b)| a == b),
        _ => false,
    })
}

/// The alternatives other than a single `{"type": "null"}` arm, or `None` unless exactly one arm
/// is that bare `null` schema.
fn without_null(list: &[Value]) -> Option<Vec<Value>> {
    let is_null = |arm: &Value| arm.as_object().is_some_and(|arm| arm.len() == 1 && arm.get("type").and_then(Value::as_str) == Some("null"));
    (list.iter().filter(|arm| is_null(arm)).count() == 1).then(|| list.iter().filter(|arm| !is_null(arm)).cloned().collect())
}

/// Whether the alternatives are `null` and one schema of a single other type, in this order. No
/// value has both types, so a change inside the second cannot make a value match two.
fn is_nullable(list: &[Value]) -> bool {
    let [null, other] = list else { return false };
    null.as_object().is_some_and(|arm| arm.len() == 1 && arm.get("type").and_then(Value::as_str) == Some("null"))
        && other.get("type").and_then(Value::as_str).is_some_and(|kind| kind != "null")
}

/// Why described commands do not match the committed snapshot.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SnapshotMismatch {
    /// A breaking difference without a raised API version, a code API version below the snapshot's,
    /// or a malformed stored snapshot version. Unannounced breaks require preserving the old
    /// contract or raising the code's API version; malformed stored versions require snapshot repair.
    Breaking(Vec<String>),
    /// Nothing breaks unannounced, but the snapshot is out of date; `section` is what the section
    /// should read and `api_version` what `command_api_version` should read.
    Stale { changes: Vec<String>, section: String, api_version: u32 },
}

/// Compare `described` commands (as discovery returns them) with the `section` of a committed
/// `snapshot`, given the API version in code. The snapshot is not changed.
///
/// # Errors
///
/// [`SnapshotMismatch::Breaking`] when the snapshot's `command_api_version` is not a whole number
/// of at least 1, when `api_version` is below it, or when [`compare`] finds a breaking difference
/// (a command removed included) and `api_version` equals it; the list names every breaking
/// difference. Otherwise [`SnapshotMismatch::Stale`] when any difference remains (compatible ones,
/// or breaking ones after a raised `api_version`), with the section text to commit.
pub fn check_snapshot(snapshot: &Value, section: &str, described: &[Value], api_version: u32) -> Result<(), SnapshotMismatch> {
    let Some(locked_api) = snapshot["command_api_version"].as_u64().filter(|version| *version >= 1) else {
        let found = shown(snapshot.get("command_api_version"));
        return Err(SnapshotMismatch::Breaking(vec![format!("the snapshot's command_api_version is {found}, not a whole number of at least 1")]));
    };
    if u64::from(api_version) < locked_api {
        return Err(SnapshotMismatch::Breaking(vec![format!(
            "COMMAND_API_VERSION is {api_version}, below the snapshot's {locked_api}; it never falls"
        )]));
    }
    let empty = Map::new();
    let locked = snapshot[section].as_object().unwrap_or(&empty);
    let mut changes = Vec::new();
    for command in described {
        let id = command["id"].as_str().unwrap_or_default();
        match locked.get(id) {
            Some(old) => changes.extend(compare(id, old, &contract_of(command))),
            None => changes.push(Change { breaking: false, what: format!("`{id}`: added") }),
        }
    }
    for id in locked.keys().filter(|id| !described.iter().any(|command| command["id"] == id.as_str())) {
        changes.push(Change { breaking: true, what: format!("`{id}`: removed") });
    }
    let raised = u64::from(api_version) > locked_api;
    if !raised && changes.iter().any(|change| change.breaking) {
        let mut problems: Vec<String> = changes.iter().filter(|change| change.breaking).map(ToString::to_string).collect();
        problems.push(format!("raise COMMAND_API_VERSION above {locked_api} if this break is intended, or keep the old contract"));
        return Err(SnapshotMismatch::Breaking(problems));
    }
    if changes.is_empty() && !raised {
        return Ok(());
    }
    let mut changes: Vec<String> = changes.iter().map(ToString::to_string).collect();
    if raised {
        changes.push(format!("the snapshot's command_api_version is {locked_api}, not {api_version}"));
    }
    Err(SnapshotMismatch::Stale { changes, section: snapshot_section(described), api_version })
}

/// The sections of a contract snapshot that list commands.
pub const SNAPSHOT_SECTIONS: &[&str] = &["commands", "window_commands"];

/// Compare two committed contract snapshots against a retained `base`, so rewriting `head` does
/// not erase differences that [`compare`] detects against that base. On success, returns the
/// detected compatible and breaking differences; on failure, returns comparison problems. Only
/// recorded contracts are compared, not behavior absent from their schemas.
///
/// # Errors
///
/// The list of problems when `head`'s `command_api_version` is not a whole number of at least 1,
/// when it is below `base`'s, or when any section has a breaking difference (a command removed
/// included) while it equals `base`'s. Both snapshots must have a version in `1..=u32::MAX`,
/// both command sections as objects, and each contract as an object with a parameter schema.
pub fn compare_snapshots(base: &Value, head: &Value) -> Result<Vec<String>, Vec<String>> {
    let base_api = validate_snapshot(base, "base").map_err(|problem| vec![problem])?;
    let head_api = validate_snapshot(head, "new").map_err(|problem| vec![problem])?;
    if head_api < base_api {
        return Err(vec![format!("command_api_version fell from {base_api} to {head_api}; it never falls")]);
    }
    let empty = Map::new();
    let mut changes = Vec::new();
    for section in SNAPSHOT_SECTIONS {
        let old = base[*section].as_object().unwrap_or(&empty);
        let new = head[*section].as_object().unwrap_or(&empty);
        for id in old.keys().chain(new.keys()).collect::<BTreeSet<_>>() {
            match (old.get(id), new.get(id)) {
                (Some(before), Some(after)) => changes.extend(compare(id, before, after)),
                (None, Some(_)) => changes.push(Change { breaking: false, what: format!("`{id}`: added") }),
                (Some(_), None) => changes.push(Change { breaking: true, what: format!("`{id}`: removed") }),
                (None, None) => {}
            }
        }
    }
    if head_api == base_api && changes.iter().any(|change| change.breaking) {
        let mut problems: Vec<String> = changes.iter().filter(|change| change.breaking).map(ToString::to_string).collect();
        problems.push(format!("raise COMMAND_API_VERSION above {base_api} if this break is intended, or keep the old contract"));
        return Err(problems);
    }
    Ok(changes.iter().map(ToString::to_string).collect())
}

/// Validate the version and section shapes before comparing snapshots, so malformed input cannot
/// silently look like an empty catalog. Returns the version, or the label and offending field.
fn validate_snapshot(snapshot: &Value, label: &str) -> Result<u32, String> {
    let version =
        snapshot["command_api_version"].as_u64().and_then(|value| u32::try_from(value).ok()).filter(|value| *value >= 1).ok_or_else(|| {
            format!(
                "the {label} snapshot's command_api_version is {}, not a whole number in 1..=u32::MAX",
                shown(snapshot.get("command_api_version"))
            )
        })?;
    for section in SNAPSHOT_SECTIONS {
        let commands = snapshot[*section].as_object().ok_or_else(|| format!("the {label} snapshot's {section} must be an object"))?;
        for (id, contract) in commands {
            if !contract.is_object() || !matches!(contract.get("params"), Some(Value::Object(_) | Value::Bool(_))) {
                return Err(format!("the {label} snapshot's {section}.{id} must be a contract object with a parameter schema"));
            }
        }
    }
    Ok(version)
}

/// Format the sorted command contracts for pasting into the snapshot. Indent nested fields
/// separately so changes to different parameters can merge within the same command.
pub fn snapshot_section(described: &[Value]) -> String {
    let entries: BTreeMap<&str, Value> = described.iter().map(|command| (command["id"].as_str().unwrap_or_default(), contract_of(command))).collect();
    let snapshot = Value::Object(entries.into_iter().map(|(id, contract)| (id.to_owned(), contract)).collect());
    format!("{snapshot:#}").replace('\n', "\n  ")
}

#[cfg(test)]
mod tests;
