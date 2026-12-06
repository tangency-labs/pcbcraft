//! Board-scoped length-matching groups: named sets of persistent nets with an optional
//! reference member and a length tolerance.
//!
//! This is authored intent only. Members are persistent net UUIDs from the board's net
//! registry, the identity differential pairs use; names and list positions are never
//! identities. Nothing here measures routed copper or reports a group as matched; the
//! routed-length evaluation is a later slice.

use crate::{CommandError, Project, Session, nets::Registry, nets::State};
use serde::{Deserialize, Serialize, de};
use serde_json::{Value, json};
use std::{fmt, marker::PhantomData, sync::Arc};
use uuid::Uuid;

/// Create one matching group on a board.
pub const CREATE: &str = "matching_groups.create";
/// Replace one matching group's name, members, reference and tolerance, keeping its UUID.
pub const UPDATE: &str = "matching_groups.update";
/// Remove one matching group.
pub const REMOVE: &str = "matching_groups.remove";
/// Read one board's matching groups without changing history.
pub const INSPECT: &str = "matching_groups.inspect";

/// Groups on one board.
pub const MAX_GROUPS: usize = 256;
/// A group compares lengths, so it needs at least two members.
pub const MIN_MEMBERS: usize = 2;
/// Members in one group.
pub const MAX_MEMBERS: usize = 128;
/// Group names use the same character bound as differential pair names.
pub const MAX_NAME_CHARS: usize = 200;
/// One metre, far above any board dimension.
pub const MAX_TOLERANCE_NM: i64 = 1_000_000_000;

/// One length to compare. Only whole nets exist today; a stored signal path through series
/// parts can become another `kind` without changing existing records.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Member {
    /// A persistent net UUID in the board's net registry, including a retired or ambiguous
    /// identity already stored in the group.
    Net {
        /// The net's persistent identity.
        net: Uuid,
    },
}

impl Member {
    /// The persistent net this member measures.
    fn net(self) -> Uuid {
        match self {
            Self::Net { net } => net,
        }
    }
}

/// How far member lengths may differ.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Tolerance {
    /// The longest and shortest members may differ by at most `length_nm`.
    Absolute {
        /// Positive length in nanometres.
        length_nm: i64,
    },
    /// Every member may differ from the reference member by at most `length_nm`; the group
    /// must name a reference.
    RelativeToReference {
        /// Positive length in nanometres.
        length_nm: i64,
    },
}

impl Tolerance {
    /// The authored bound, whichever basis it uses.
    fn length_nm(self) -> i64 {
        match self {
            Self::Absolute { length_nm } | Self::RelativeToReference { length_nm } => length_nm,
        }
    }
}

/// One authored matching group. Saved and command records are JSON objects with named fields;
/// positional arrays are refused.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MatchingGroup {
    /// Independent identity, stable through renames and member edits.
    pub id: Uuid,
    /// Display text, not an identity; two groups may share a name.
    pub name: String,
    /// Members in canonical order, without duplicates.
    #[serde(deserialize_with = "named_list")]
    pub members: Vec<Member>,
    /// Optional member the others are compared against; omitted when unset.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "named_present")]
    pub reference: Option<Member>,
    /// The allowed length difference.
    #[serde(deserialize_with = "named")]
    pub tolerance: Tolerance,
}

/// A validation failure with a stable name that clients can branch on. Commands report it as
/// `invalid_params` with `details.reason`; the reader reports its message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Refusal {
    /// The name is empty, padded, too long or contains control characters.
    InvalidName,
    /// Fewer than two members.
    TooFewMembers,
    /// More than [`MAX_MEMBERS`] members.
    TooManyMembers,
    /// The same member is listed twice.
    DuplicateMember,
    /// A member is not a net in the board's registry.
    UnknownNet,
    /// A newly added member is a retired or ambiguous net.
    InactiveNet,
    /// The reference is not one of the members.
    ReferenceNotMember,
    /// A tolerance relative to the reference needs a reference.
    ReferenceRequired,
    /// The tolerance is zero or negative.
    NonPositiveTolerance,
    /// The tolerance exceeds [`MAX_TOLERANCE_NM`].
    ToleranceTooLarge,
}

impl Refusal {
    /// The stable reason name reported in `details.reason`.
    pub const fn reason(self) -> &'static str {
        match self {
            Self::InvalidName => "invalid_name",
            Self::TooFewMembers => "too_few_members",
            Self::TooManyMembers => "too_many_members",
            Self::DuplicateMember => "duplicate_member",
            Self::UnknownNet => "unknown_net",
            Self::InactiveNet => "inactive_net",
            Self::ReferenceNotMember => "reference_not_member",
            Self::ReferenceRequired => "reference_required",
            Self::NonPositiveTolerance => "non_positive_tolerance",
            Self::ToleranceTooLarge => "tolerance_too_large",
        }
    }

    /// The message for people.
    pub const fn message(self) -> &'static str {
        match self {
            Self::InvalidName => "Matching group names must be trimmed, nonempty, control-free and at most 200 characters.",
            Self::TooFewMembers => "A matching group needs at least two members.",
            Self::TooManyMembers => "A matching group can have at most 128 members.",
            Self::DuplicateMember => "A matching group lists the same member twice.",
            Self::UnknownNet => "A matching group member is not a persistent net of this board.",
            Self::InactiveNet => "A net added to a matching group must be a current net, not a retired or ambiguous one.",
            Self::ReferenceNotMember => "The matching group's reference must be one of its members.",
            Self::ReferenceRequired => "A tolerance relative to the reference needs a reference member.",
            Self::NonPositiveTolerance => "A matching tolerance must be greater than zero.",
            Self::ToleranceTooLarge => "A matching tolerance can be at most 1 m (1000000000 nm).",
        }
    }
}

impl From<Refusal> for CommandError {
    /// Keep the code `invalid_params` and name the reason in the details.
    fn from(refusal: Refusal) -> Self {
        CommandError::InvalidValue { reason: refusal.reason(), message: refusal.message().to_owned() }
    }
}

/// Admit only a map, then apply the type's own field rules.
struct NamedFields<T>(PhantomData<T>);

impl<'de, T: Deserialize<'de>> de::Visitor<'de> for NamedFields<T> {
    type Value = T;

    /// Describe the only accepted shape.
    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("an object with named fields")
    }

    /// Decode the closed record from its map entries.
    fn visit_map<A: de::MapAccess<'de>>(self, map: A) -> Result<T, A::Error> {
        T::deserialize(de::value::MapAccessDeserializer::new(map))
    }
}

/// Decode a record from an object only, refusing a positional array (which serde would
/// otherwise read in field order, or with its first element as an enum tag).
fn named<'de, D: de::Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<T, D::Error> {
    de.deserialize_map(NamedFields(PhantomData))
}

/// A record decoded through [`named`], for use inside containers.
struct Named<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Named<T> {
    /// Require the object form for each element.
    fn deserialize<D: de::Deserializer<'de>>(de: D) -> Result<Self, D::Error> {
        named(de).map(Named)
    }
}

/// Decode a list whose elements are all objects with named fields.
fn named_list<'de, D: de::Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<Vec<T>, D::Error> {
    Vec::<Named<T>>::deserialize(de).map(|items| items.into_iter().map(|Named(item)| item).collect())
}

/// Decode a field present only when set; an explicit null is refused.
fn named_present<'de, D: de::Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<Option<T>, D::Error> {
    named(de).map(Some)
}

/// Decode a saved group list: present only when nonempty, each group an object.
pub(crate) fn stored_groups<'de, D: de::Deserializer<'de>>(de: D) -> Result<Option<Vec<MatchingGroup>>, D::Error> {
    let groups: Vec<MatchingGroup> = named_list(de)?;
    if groups.is_empty() || groups.len() > MAX_GROUPS {
        return Err(de::Error::custom("matching_groups must be omitted or hold 1 to 256 groups"));
    }
    Ok(Some(groups))
}

/// Names are bounded display text, never identity keys.
fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.trim() == name && name.chars().count() <= MAX_NAME_CHARS && !name.chars().any(char::is_control)
}

/// Check one group's own rules against the registry. Retired and ambiguous members stay valid,
/// as they do in differential pairs; [`check_added_members`] limits new members to current nets.
/// The members must already be sorted, so duplicates are adjacent. Membership is looked up by
/// binary search in the registry's canonical UUID order, so Save's validation of the largest
/// supported board stays cheap in one step; historical identities count as registered.
fn check_group(group: &MatchingGroup, registry: &Registry) -> Result<(), Refusal> {
    if !valid_name(&group.name) {
        return Err(Refusal::InvalidName);
    }
    if group.members.len() < MIN_MEMBERS {
        return Err(Refusal::TooFewMembers);
    }
    if group.members.len() > MAX_MEMBERS {
        return Err(Refusal::TooManyMembers);
    }
    if group.members.windows(2).any(|pair| pair[0] == pair[1]) {
        return Err(Refusal::DuplicateMember);
    }
    if group.members.iter().any(|member| !registry.has_canonical_record(member.net())) {
        return Err(Refusal::UnknownNet);
    }
    if group.reference.is_some_and(|reference| !group.members.contains(&reference)) {
        return Err(Refusal::ReferenceNotMember);
    }
    if matches!(group.tolerance, Tolerance::RelativeToReference { .. }) && group.reference.is_none() {
        return Err(Refusal::ReferenceRequired);
    }
    match group.tolerance.length_nm() {
        length if length <= 0 => Err(Refusal::NonPositiveTolerance),
        length if length > MAX_TOLERANCE_NM => Err(Refusal::ToleranceTooLarge),
        _ => Ok(()),
    }
}

/// A member the edit adds must be a current net; members the group already had may have
/// retired since, and keep their exact UUID.
fn check_added_members(group: &MatchingGroup, previous: Option<&MatchingGroup>, registry: &Registry) -> Result<(), Refusal> {
    let added = group.members.iter().filter(|member| previous.is_none_or(|previous| !previous.members.contains(member)));
    for member in added {
        if !registry.record(member.net()).is_some_and(|record| matches!(record.state, State::Active {})) {
            return Err(Refusal::InactiveNet);
        }
    }
    Ok(())
}

/// Validate a board's saved groups: each group's rules, canonical member order, and unique
/// non-nil group UUIDs in ascending order. A net may belong to several groups.
pub(crate) fn validate(project: &Project) -> Result<(), String> {
    let groups = &project.board.matching_groups;
    if groups.is_empty() {
        return Ok(());
    }
    if project.board_target().is_none() {
        return Err("matching groups need a board".into());
    }
    if groups.len() > MAX_GROUPS {
        return Err("a board can have at most 256 matching groups".into());
    }
    let mut previous: Option<Uuid> = None;
    for group in groups.iter() {
        if group.id.is_nil() || previous.is_some_and(|id| id >= group.id) {
            return Err("matching groups need unique non-nil UUIDs in ascending order".into());
        }
        let mut sorted = group.members.clone();
        sorted.sort();
        check_group(&MatchingGroup { members: sorted, ..group.clone() }, &project.net_registry).map_err(Refusal::message)?;
        if group.members.windows(2).any(|pair| pair[0] >= pair[1]) {
            return Err("matching group members must be stored in canonical order".into());
        }
        previous = Some(group.id);
    }
    Ok(())
}

/// Report one group as stored, plus the members whose nets are no longer current.
fn inspect(group: &MatchingGroup, registry: &Registry) -> Value {
    let historical: Vec<Member> = group
        .members
        .iter()
        .copied()
        .filter(|member| !registry.record(member.net()).is_some_and(|record| matches!(record.state, State::Active {})))
        .collect();
    let mut value = json!(group);
    value["historical_members"] = json!(historical);
    value
}

impl crate::board::view::BoardView<'_> {
    /// Authored matching groups in UUID order, each with its `historical_members`.
    pub fn inspect_matching_groups(self) -> Vec<Value> {
        let project = self.project();
        project.board.matching_groups.iter().map(|group| inspect(group, &project.net_registry)).collect()
    }
}

/// Decode a command parameter with named fields, reporting a shape error as `invalid_params`.
fn param<T: serde::de::DeserializeOwned>(params: &Value, field: &str) -> Result<T, CommandError> {
    named(params[field].clone()).map_err(|error: serde_json::Error| CommandError::InvalidParams(format!("`{field}`: {error}")))
}

/// Build the complete authored group from command parameters, with members sorted. An omitted
/// or null reference means none.
fn parse_group(id: Uuid, params: &Value) -> Result<MatchingGroup, CommandError> {
    let name = params["name"].as_str().ok_or_else(|| CommandError::InvalidParams("Missing matching group name.".into()))?.to_owned();
    let mut members: Vec<Member> =
        named_list(params["members"].clone()).map_err(|error| CommandError::InvalidParams(format!("`members`: {error}")))?;
    members.sort();
    let reference = match params.get("reference") {
        None | Some(Value::Null) => None,
        Some(_) => Some(param(params, "reference")?),
    };
    Ok(MatchingGroup { id, name, members, reference, tolerance: param(params, "tolerance")? })
}

/// Validate the member list shape for catalog checks; counts and references are the command's.
pub(crate) fn validate_members_param(value: &Value) -> Result<(), &'static str> {
    named_list::<_, Member>(value.clone()).map(|_| ()).map_err(|_| "must be a list of member objects such as {\"kind\":\"net\",\"net\":\"<uuid>\"}")
}

/// Validate an optional reference's shape for catalog checks.
pub(crate) fn validate_reference_param(value: &Value) -> Result<(), &'static str> {
    if value.is_null() {
        return Ok(());
    }
    named::<_, Member>(value.clone()).map(|_| ()).map_err(|_| "must be null or a member object such as {\"kind\":\"net\",\"net\":\"<uuid>\"}")
}

/// Validate the tolerance's shape for catalog checks; its sign and bound are the command's.
pub(crate) fn validate_tolerance_param(value: &Value) -> Result<(), &'static str> {
    named::<_, Tolerance>(value.clone()).map(|_| ()).map_err(|_| "must be {\"kind\":\"absolute\"|\"relative_to_reference\",\"length_nm\":<integer>}")
}

/// The member object published in command schemas.
fn member_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["kind","net"],"properties":{
        "kind":{"const":"net"},"net":{"type":"string","format":"uuid"}}})
}

/// Schema of the `members` parameter.
pub(crate) fn members_schema() -> Value {
    json!({"type":"array","minItems":MIN_MEMBERS,"maxItems":MAX_MEMBERS,"uniqueItems":true,"items":member_schema()})
}

/// Schema of the optional `reference` parameter.
pub(crate) fn reference_schema() -> Value {
    json!({"oneOf":[member_schema(),{"type":"null"}]})
}

/// Schema of the `tolerance` parameter.
pub(crate) fn tolerance_schema() -> Value {
    let length = json!({"type":"integer","minimum":1,"maximum":MAX_TOLERANCE_NM});
    json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["kind","length_nm"],"properties":{"kind":{"const":"absolute"},"length_nm":length}},
        {"type":"object","additionalProperties":false,"required":["kind","length_nm"],"properties":{"kind":{"const":"relative_to_reference"},"length_nm":length}},
    ]})
}

/// Parse the addressed group UUID.
fn group_id(params: &Value) -> Result<Uuid, CommandError> {
    serde_json::from_value(params["group"].clone()).map_err(|_| CommandError::InvalidParams("`group` must be a matching group UUID.".into()))
}

impl Session {
    /// Create, replace or remove one group as a single revision-checked transaction with one
    /// Undo step. A dry run validates the same candidate and reports it without publishing; a
    /// dry-run create reports a provisional UUID that a later create does not reuse. An update
    /// equal to the stored group publishes nothing. A candidate whose board document would exceed
    /// the native size limit is refused, dry run or not. Refusals leave the snapshot, revision
    /// and history unchanged. Returns the revision, board, `dry_run` and the created, updated or
    /// removed group.
    pub(crate) fn edit_matching_group(&mut self, command: &str, params: &Value) -> Result<Value, CommandError> {
        self.check_revision(params)?;
        let dry_run = params["dry_run"].as_bool().unwrap_or(false);
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let registry = &project.net_registry;
        let mut groups = (*project.board.matching_groups).clone();
        let changed = match command {
            CREATE => {
                if groups.len() >= MAX_GROUPS {
                    return Err(CommandError::CapExceeded("A board can have at most 256 matching groups.".into()));
                }
                let group = parse_group(crate::fresh_id()?, params)?;
                check_group(&group, registry)?;
                check_added_members(&group, None, registry)?;
                let index = groups.partition_point(|existing| existing.id < group.id);
                groups.insert(index, group.clone());
                group
            }
            UPDATE => {
                let id = group_id(params)?;
                let index = groups.iter().position(|group| group.id == id).ok_or_else(|| CommandError::NotFound("Unknown matching group.".into()))?;
                let group = parse_group(id, params)?;
                check_group(&group, registry)?;
                if group == groups[index] {
                    return Ok(json!({"revision":self.revision(),"board":target.board,"dry_run":dry_run,"matching_group":inspect(&group, registry)}));
                }
                check_added_members(&group, Some(&groups[index]), registry)?;
                groups[index] = group.clone();
                group
            }
            _ => {
                let id = group_id(params)?;
                let index = groups.iter().position(|group| group.id == id).ok_or_else(|| CommandError::NotFound("Unknown matching group.".into()))?;
                groups.remove(index)
            }
        };
        let report = inspect(&changed, registry);
        let mut candidate = project.clone();
        Arc::make_mut(&mut candidate.board).matching_groups = Arc::new(groups);
        validate(&candidate).map_err(CommandError::InvalidParams)?;
        // Groups add to board.json, so refuse a candidate the native board document cannot
        // hold, as other board edits do; a dry run refuses the same candidate.
        crate::persistence::check_board_document_size(&candidate).map_err(CommandError::InvalidParams)?;
        if !dry_run {
            self.publish_prepared_change(candidate, 0);
        }
        Ok(json!({"revision":self.revision(),"board":target.board,"dry_run":dry_run,"matching_group":report}))
    }

    /// Read every group on the addressed board, or one `group`, with the current revision.
    pub(crate) fn inspect_matching_groups(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let registry = &project.net_registry;
        if params.get("group").is_some_and(|group| !group.is_null()) {
            let id = group_id(params)?;
            let group = project
                .board
                .matching_groups
                .iter()
                .find(|group| group.id == id)
                .ok_or_else(|| CommandError::NotFound("Unknown matching group.".into()))?;
            return Ok(json!({"revision":self.revision(),"board":target.board,"matching_group":inspect(group, registry)}));
        }
        let groups: Vec<Value> = project.board.matching_groups.iter().map(|group| inspect(group, registry)).collect();
        Ok(json!({"revision":self.revision(),"board":target.board,"matching_groups":groups}))
    }
}

#[cfg(test)]
mod tests;
