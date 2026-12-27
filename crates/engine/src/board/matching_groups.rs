//! Length-matching groups: named sets of persistent nets, signal paths and differential pairs
//! with an optional reference member and a length tolerance. They belong to the project's board,
//! or to the schematic until the project has one; creating the board keeps every group.
//!
//! This is authored intent only. Net members are persistent net UUIDs from the project's net
//! registry, and pair members are the stable pair UUIDs stored beside those nets; names and
//! list positions are never identities. Authoring never measures routed copper; [`report`] evaluates the groups
//! against routed lengths, read-only.

use crate::{
    CommandError, Project, Session,
    board::{
        route_length::signal_path::PlacedFootprints,
        view::BoardTarget,
        work::{Progress, Source},
    },
    nets::{Pair, PairState, Registry, State},
};
use serde::{Deserialize, Serialize, de};
use serde_json::{Value, json};
use std::{fmt, marker::PhantomData, sync::Arc};
use uuid::Uuid;

pub(crate) mod findings;
pub mod report;

/// Create one matching group.
pub const CREATE: &str = "matching_groups.create";
/// Replace one matching group's name, members, reference and tolerance, keeping its UUID.
pub const UPDATE: &str = "matching_groups.update";
/// Remove one matching group.
pub const REMOVE: &str = "matching_groups.remove";
/// Read the matching groups without changing history.
pub const INSPECT: &str = "matching_groups.inspect";

/// Groups in one project.
pub const MAX_GROUPS: usize = 256;
/// A group compares lengths, so it needs at least two members.
pub const MIN_MEMBERS: usize = 2;
/// Members in one group.
pub const MAX_MEMBERS: usize = 128;
/// Group names use the same character bound as differential pair names.
pub const MAX_NAME_CHARS: usize = 200;
/// One metre, far above any board dimension.
pub const MAX_TOLERANCE_NM: i64 = 1_000_000_000;
/// The largest intra-pair skew limit, the same one-metre bound as the tolerance.
pub const MAX_PAIR_SKEW_NM: i64 = MAX_TOLERANCE_NM;

/// One length to compare: a whole net between its two pads, a signal path from one pad to
/// another through two-terminal series parts, or a differential pair measured as one line.
/// Members are ordered by kind (net, path, pair), then identity.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Member {
    /// A persistent net UUID in the board's net registry, including a retired or ambiguous
    /// identity already stored in the group.
    Net {
        /// The net's persistent identity.
        net: Uuid,
    },
    /// A signal path from the `from` pad to the `to` pad, crossing nets through two-pad series
    /// parts such as termination resistors. Pads are addressed by placed footprint ID and pad
    /// number, as `pcb.measure_signal_path` addresses them; reference designators and net
    /// names are never identities.
    Path {
        /// The pad the path starts at, usually the driver's.
        #[serde(deserialize_with = "named")]
        from: PadRef,
        /// The pad the path ends at, usually the receiver's.
        #[serde(deserialize_with = "named")]
        to: PadRef,
    },
    /// A differential pair in the board's net registry, by its stable pair UUID. The pair
    /// counts as one member whose length is the mean of its two sides; never resolved by name.
    Pair {
        /// The pair's identity, as `nets.create_pair` stores it.
        pair: Uuid,
    },
}

impl Member {
    /// The persistent net this member measures, or `None` for a signal path or a pair; a
    /// pair's nets are read from the registry through [`Member::pair`].
    fn net(self) -> Option<Uuid> {
        match self {
            Self::Net { net } => Some(net),
            Self::Path { .. } | Self::Pair { .. } => None,
        }
    }

    /// The differential pair this member measures, or `None` for a net or a path.
    fn pair(self) -> Option<Uuid> {
        match self {
            Self::Pair { pair } => Some(pair),
            Self::Net { .. } | Self::Path { .. } => None,
        }
    }
}

/// Whether any stored group on the board lists this pair UUID as a member, whether or not the
/// pair still exists. `nets.create_pair` refuses such a UUID so a group never starts measuring
/// a different pair under a removed pair's identity.
pub(crate) fn references_pair(groups: &[MatchingGroup], pair: Uuid) -> bool {
    groups.iter().any(|group| group.members.iter().any(|member| member.pair() == Some(pair)))
}

/// The stored pair with this UUID in the registry, if it still exists. Pairs are kept in
/// ascending UUID order.
pub(crate) fn find_pair(registry: &Registry, id: Uuid) -> Option<&Pair> {
    registry.pairs.binary_search_by_key(&id, |pair| pair.id).ok().map(|index| registry.pairs[index].as_ref())
}

/// A stable pad address within a placed footprint: `{"footprint":"footprint-N","pad":"1"}`.
/// The footprint ID is the placement's identity, kept through re-annotation and moves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "PadText", into = "PadText")]
pub struct PadRef {
    footprint: u64,
    pad: crate::schematic::PinNumber,
}

impl PadRef {
    /// The `footprint-N:pad` geometry name the route-length measurements address pads by.
    pub(crate) fn geometry_name(self) -> String {
        format!("footprint-{}:{}", self.footprint, self.pad.as_str())
    }
}

/// The saved and command spelling of a [`PadRef`]: two strings and nothing else.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PadText {
    footprint: String,
    pad: String,
}

impl TryFrom<PadText> for PadRef {
    type Error = String;

    /// Accept only the canonical `footprint-N` ID (N nonzero, no leading zeros) and a valid
    /// pad number.
    fn try_from(text: PadText) -> Result<Self, String> {
        let pad = crate::board::Pad::parse(&text.footprint, &text.pad)
            .ok_or_else(|| format!("`{}` pad `{}` is not a footprint-N ID and pad number", text.footprint, text.pad))?;
        Ok(Self { footprint: pad.footprint, pad: pad.number })
    }
}

impl From<PadRef> for PadText {
    /// Write the canonical footprint ID and pad number.
    fn from(pad: PadRef) -> Self {
        Self { footprint: format!("footprint-{}", pad.footprint), pad: pad.pad.as_str().to_owned() }
    }
}

/// Whether any group lists a signal path, which needs its own native board format.
pub(crate) fn has_path_members(groups: &[MatchingGroup]) -> bool {
    groups.iter().flat_map(|group| &group.members).any(|member| matches!(member, Member::Path { .. }))
}

/// Whether any group lists a differential pair or limits pair skew, which needs its own native
/// board format.
pub(crate) fn has_pair_matching(groups: &[MatchingGroup]) -> bool {
    groups.iter().any(|group| group.max_pair_skew_nm.is_some() || group.members.iter().any(|member| matches!(member, Member::Pair { .. })))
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
    /// Optional largest intra-pair skew, positive side minus negative side in absolute value,
    /// that each pair member may have; omitted when unset, so groups without it save as before.
    /// Net and path members ignore it.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub max_pair_skew_nm: Option<i64>,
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
    /// A path member starts and ends at the same pad.
    SamePad,
    /// A path member added by the edit while the project has no board, and so no placed pads.
    PathNeedsBoard,
    /// A path member added by the edit names a pad that is not placed on the board.
    UnknownPad,
    /// A path member added by the edit names a pad on no net.
    PadWithoutNet,
    /// A pair member added by the edit is not a differential pair of this project.
    UnknownPair,
    /// A pair member added by the edit needs review, so its sides may not be its intent.
    PairNeedsReview,
    /// A pair and one of its own nets are both members, which would count that net twice.
    PairNetInGroup,
    /// The reference is not one of the members.
    ReferenceNotMember,
    /// A tolerance relative to the reference needs a reference.
    ReferenceRequired,
    /// The tolerance is zero or negative.
    NonPositiveTolerance,
    /// The tolerance exceeds [`MAX_TOLERANCE_NM`].
    ToleranceTooLarge,
    /// The pair skew limit is zero or negative.
    NonPositivePairSkew,
    /// The pair skew limit exceeds [`MAX_PAIR_SKEW_NM`].
    PairSkewTooLarge,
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
            Self::SamePad => "same_pad",
            Self::PathNeedsBoard => "path_needs_board",
            Self::UnknownPad => "unknown_pad",
            Self::PadWithoutNet => "pad_without_net",
            Self::UnknownPair => "unknown_pair",
            Self::PairNeedsReview => "pair_needs_review",
            Self::PairNetInGroup => "pair_net_in_group",
            Self::ReferenceNotMember => "reference_not_member",
            Self::ReferenceRequired => "reference_required",
            Self::NonPositiveTolerance => "non_positive_tolerance",
            Self::ToleranceTooLarge => "tolerance_too_large",
            Self::NonPositivePairSkew => "non_positive_pair_skew",
            Self::PairSkewTooLarge => "pair_skew_too_large",
        }
    }

    /// The message for people.
    pub const fn message(self) -> &'static str {
        match self {
            Self::InvalidName => "Matching group names must be trimmed, nonempty, control-free and at most 200 characters.",
            Self::TooFewMembers => "A matching group needs at least two members.",
            Self::TooManyMembers => "A matching group can have at most 128 members.",
            Self::DuplicateMember => "A matching group lists the same member twice.",
            Self::UnknownNet => "A matching group member is not a persistent net of this project.",
            Self::InactiveNet => "A net added to a matching group must be a current net, not a retired or ambiguous one.",
            Self::SamePad => "A path member must start and end at different pads.",
            Self::PathNeedsBoard => "A path member names placed pads, so it needs a board.",
            Self::UnknownPad => "A path member added to a matching group names a pad that is not placed on this board.",
            Self::PadWithoutNet => "A path member added to a matching group names a pad on no net.",
            Self::UnknownPair => "A pair member added to a matching group is not a differential pair of this project.",
            Self::PairNeedsReview => "A pair added to a matching group needs review; review it before matching it.",
            Self::PairNetInGroup => "A matching group cannot list a differential pair and one of the pair's own nets.",
            Self::ReferenceNotMember => "The matching group's reference must be one of its members.",
            Self::ReferenceRequired => "A tolerance relative to the reference needs a reference member.",
            Self::NonPositiveTolerance => "A matching tolerance must be greater than zero.",
            Self::ToleranceTooLarge => "A matching tolerance can be at most 1 m (1000000000 nm).",
            Self::NonPositivePairSkew => "A pair skew limit must be greater than zero.",
            Self::PairSkewTooLarge => "A pair skew limit can be at most 1 m (1000000000 nm).",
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

/// Decode a scalar field present only when set; an explicit null is refused.
fn present<'de, D: de::Deserializer<'de>, T: Deserialize<'de>>(de: D) -> Result<Option<T>, D::Error> {
    T::deserialize(de).map(Some)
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

/// Check one group's own rules against the registry: unique members, a reference among them, a
/// tolerance within range and, when set, a pair skew limit within range. Retired and ambiguous
/// members stay valid, as they do in differential pairs; [`check_added_members`] limits new
/// members to current nets, existing pairs and placed, chained pads.
/// The members must already be sorted, so duplicates are adjacent. Net membership is looked up
/// by binary search in the registry's canonical UUID order, so Save's validation of the largest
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
    if group.members.iter().any(|member| member.net().is_some_and(|net| !registry.has_canonical_record(net))) {
        return Err(Refusal::UnknownNet);
    }
    if group.members.iter().any(|member| matches!(member, Member::Path { from, to } if from == to)) {
        return Err(Refusal::SamePad);
    }
    if group.reference.is_some_and(|reference| !group.members.contains(&reference)) {
        return Err(Refusal::ReferenceNotMember);
    }
    if matches!(group.tolerance, Tolerance::RelativeToReference { .. }) && group.reference.is_none() {
        return Err(Refusal::ReferenceRequired);
    }
    match group.tolerance.length_nm() {
        length if length <= 0 => return Err(Refusal::NonPositiveTolerance),
        length if length > MAX_TOLERANCE_NM => return Err(Refusal::ToleranceTooLarge),
        _ => {}
    }
    match group.max_pair_skew_nm {
        Some(limit) if limit <= 0 => Err(Refusal::NonPositivePairSkew),
        Some(limit) if limit > MAX_PAIR_SKEW_NM => Err(Refusal::PairSkewTooLarge),
        _ => Ok(()),
    }
}

/// Whether a net is current. Membership is resolved by binary search in the registry's
/// canonical UUID order, so classifying every member of the largest supported board costs
/// O(groups x members x log records) comparisons rather than a registry scan per member.
/// Unknown, retired and ambiguous identities are not current.
fn is_current(net: Uuid, registry: &Registry) -> bool {
    registry.canonical_record(net).is_some_and(|record| matches!(record.state, State::Active {}))
}

/// Check the members an edit adds: a net must be current, a pair must exist in the board's
/// registry with active intent, and a path's pads must be placed on the board, each on a net,
/// with one choosable chain of two-pad series parts between them, as `pcb.measure_signal_path`
/// chooses it. Copper is not read, so routing errors are left to the report. Members the group
/// already had may have retired, lost a pad or lost their pair since, and keep their stored
/// identity.
///
/// Without a board there are no placed pads, so `target` is `None` and a path is refused.
/// A path whose chain is missing or tied is refused as `no_series_chain`, with the selection's
/// reasons in the message.
fn check_added_members(
    group: &MatchingGroup,
    previous: Option<&MatchingGroup>,
    project: &Project,
    target: Option<BoardTarget>,
) -> Result<(), CommandError> {
    let registry = &project.net_registry;
    let added = group.members.iter().filter(|member| previous.is_none_or(|previous| !previous.members.contains(member)));
    // Read once, on the first added path, however many paths the edit adds.
    let mut footprints = None;
    for member in added {
        match *member {
            Member::Net { net } => {
                if !is_current(net, registry) {
                    return Err(Refusal::InactiveNet.into());
                }
            }
            Member::Pair { pair } => {
                let stored = find_pair(registry, pair).ok_or(Refusal::UnknownPair)?;
                if !matches!(stored.state, PairState::Active {}) {
                    return Err(Refusal::PairNeedsReview.into());
                }
            }
            Member::Path { from, to } => {
                let footprints = match &footprints {
                    Some(footprints) => footprints,
                    None => {
                        let target = target.ok_or(Refusal::PathNeedsBoard)?;
                        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("Board unavailable.".into()))?;
                        footprints.insert(PlacedFootprints::new(view))
                    }
                };
                check_path(footprints, from, to)?;
            }
        }
    }
    Ok(())
}

/// Refuse a group that lists a pair and either of that pair's nets, which would count the net
/// twice. Checked on every create and update, so a group a later pair edit made overlap must
/// drop one of them before its next change; a pair no longer stored overlaps nothing.
fn check_pair_nets(group: &MatchingGroup, registry: &Registry) -> Result<(), Refusal> {
    let overlaps = group
        .members
        .iter()
        .filter_map(|member| member.pair())
        .filter_map(|pair| find_pair(registry, pair))
        .any(|pair| [pair.positive, pair.negative].into_iter().any(|net| group.members.contains(&Member::Net { net })));
    if overlaps { Err(Refusal::PairNetInGroup) } else { Ok(()) }
}

/// Check one added path member; see [`check_added_members`].
fn check_path(footprints: &PlacedFootprints<'_>, from: PadRef, to: PadRef) -> Result<(), CommandError> {
    let (from, to) = (from.geometry_name(), to.geometry_name());
    for pad in [&from, &to] {
        if !footprints.has_net(pad).ok_or(Refusal::UnknownPad)? {
            return Err(Refusal::PadWithoutNet.into());
        }
    }
    let reasons = footprints.chain_refusal(&from, &to)?;
    if reasons.is_empty() {
        return Ok(());
    }
    Err(CommandError::InvalidValue {
        reason: "no_series_chain",
        message: format!("A path member needs one chain of two-pad series parts between its pads: {}", reasons.join("; ")),
    })
}

/// Validate the saved groups of the board, or of the schematic without one: each group's rules, canonical member order, and unique
/// non-nil group UUIDs in ascending order. A net may belong to several groups.
pub(crate) fn validate(project: &Project) -> Result<(), String> {
    let groups = &project.board.matching_groups;
    if groups.is_empty() {
        return Ok(());
    }
    if project.board_target().is_none() && has_path_members(groups) {
        return Err("a matching group's path member needs a board".into());
    }
    if groups.len() > MAX_GROUPS {
        return Err("a project can have at most 256 matching groups".into());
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

/// Report one group as stored, plus the members whose nets are no longer current (retired,
/// ambiguous or absent from the registry) and the pair members whose pair has been removed, in
/// stored member order.
fn inspect(group: &MatchingGroup, registry: &Registry) -> Value {
    let historical: Vec<Member> = group
        .members
        .iter()
        .copied()
        .filter(|member| match *member {
            Member::Net { net } => !is_current(net, registry),
            Member::Pair { pair } => find_pair(registry, pair).is_none(),
            Member::Path { .. } => false,
        })
        .collect();
    let mut value = json!(group);
    value["historical_members"] = json!(historical);
    value
}

impl Project {
    /// The groups saved in the project file: those of a project without a board. A board saves
    /// its groups in its own document, so this is empty once there is one.
    pub(crate) fn schematic_matching_groups(&self) -> &[MatchingGroup] {
        if self.board_target().is_some() { &[] } else { &self.board.matching_groups }
    }

    /// The project's matching groups in UUID order, on its board or without one.
    pub fn matching_groups(&self) -> &[MatchingGroup] {
        &self.board.matching_groups
    }

    /// Authored matching groups in UUID order, each with its `historical_members`.
    pub(crate) fn inspect_matching_groups(&self) -> Vec<Value> {
        self.board.matching_groups.iter().map(|group| inspect(group, &self.net_registry)).collect()
    }
}

impl crate::board::view::BoardView<'_> {
    /// Authored matching groups in UUID order, each with its `historical_members`.
    pub fn inspect_matching_groups(self) -> Vec<Value> {
        self.project().inspect_matching_groups()
    }
}

/// Decode a command parameter with named fields, reporting a shape error as `invalid_params`.
fn param<T: serde::de::DeserializeOwned>(params: &Value, field: &str) -> Result<T, CommandError> {
    named(params[field].clone()).map_err(|error: serde_json::Error| CommandError::InvalidParams(format!("`{field}`: {error}")))
}

/// Build the complete authored group from command parameters, with members sorted. An omitted
/// or null reference means none, and so does an omitted or null `max_pair_skew_nm`; a skew
/// limit that is not an integer is `invalid_params`, and its sign and bound are
/// [`check_group`]'s.
fn parse_group(id: Uuid, params: &Value) -> Result<MatchingGroup, CommandError> {
    let name = params["name"].as_str().ok_or_else(|| CommandError::InvalidParams("Missing matching group name.".into()))?.to_owned();
    let mut members: Vec<Member> =
        named_list(params["members"].clone()).map_err(|error| CommandError::InvalidParams(format!("`members`: {error}")))?;
    members.sort();
    let reference = match params.get("reference") {
        None | Some(Value::Null) => None,
        Some(_) => Some(param(params, "reference")?),
    };
    let max_pair_skew_nm = match params.get("max_pair_skew_nm") {
        None | Some(Value::Null) => None,
        Some(value) => {
            Some(value.as_i64().ok_or_else(|| CommandError::InvalidParams("`max_pair_skew_nm` must be an integer number of nanometres.".into()))?)
        }
    };
    Ok(MatchingGroup { id, name, members, reference, tolerance: param(params, "tolerance")?, max_pair_skew_nm })
}

/// Validate the member list shape for catalog checks; counts and references are the command's.
pub(crate) fn validate_members_param(value: &Value) -> Result<(), &'static str> {
    named_list::<_, Member>(value.clone()).map(|_| ()).map_err(
        |_| "must be a list of member objects such as {\"kind\":\"net\",\"net\":\"<uuid>\"} or {\"kind\":\"path\",\"from\":<pad>,\"to\":<pad>} or {\"kind\":\"pair\",\"pair\":\"<uuid>\"}",
    )
}

/// Only individual paths and nets can be tuned without introducing pair skew.
pub(crate) fn validate_member_param(value: &Value) -> Result<(), &'static str> {
    match named::<_, Member>(value.clone()) {
        Ok(Member::Net { .. } | Member::Path { .. }) => Ok(()),
        Ok(Member::Pair { .. }) => {
            Err("cannot tune one side of a differential pair because it would add skew; tune both tracks with pcb.tune_pair_length")
        }
        Err(_) => Err("must be a net or path member object"),
    }
}

/// Only a pair member can be tuned with both of its tracks together.
pub(crate) fn validate_pair_member_param(value: &Value) -> Result<(), &'static str> {
    match named::<_, Member>(value.clone()) {
        Ok(Member::Pair { .. }) => Ok(()),
        _ => Err("must be a pair member object {\"kind\":\"pair\",\"pair\":\"<uuid>\"}"),
    }
}

/// Validate an optional reference's shape for catalog checks.
pub(crate) fn validate_reference_param(value: &Value) -> Result<(), &'static str> {
    if value.is_null() {
        return Ok(());
    }
    named::<_, Member>(value.clone()).map(|_| ()).map_err(
        |_| "must be null or a member object such as {\"kind\":\"net\",\"net\":\"<uuid>\"} or {\"kind\":\"path\",\"from\":<pad>,\"to\":<pad>} or {\"kind\":\"pair\",\"pair\":\"<uuid>\"}",
    )
}

/// Validate the tolerance's shape for catalog checks; its sign and bound are the command's.
pub(crate) fn validate_tolerance_param(value: &Value) -> Result<(), &'static str> {
    named::<_, Tolerance>(value.clone()).map(|_| ()).map_err(|_| "must be {\"kind\":\"absolute\"|\"relative_to_reference\",\"length_nm\":<integer>}")
}

/// Only these variants are valid for single-track length tuning.
fn tunable_variants() -> Vec<Value> {
    let pad = crate::board::track::pad_address_schema();
    vec![
        json!({"type":"object","additionalProperties":false,"required":["kind","net"],"properties":{
            "kind":{"const":"net"},"net":{"type":"string","format":"uuid"}}}),
        json!({"type":"object","additionalProperties":false,"required":["kind","from","to"],"properties":{
            "kind":{"const":"path"},"from":pad,"to":pad}}),
    ]
}

fn member_variants() -> Vec<Value> {
    let mut variants = tunable_variants();
    variants.push(json!({"type":"object","additionalProperties":false,"required":["kind","pair"],"properties":{
            "kind":{"const":"pair"},"pair":{"type":"string","format":"uuid"}}}));
    variants
}

/// A single member for the length tuner.
pub(crate) fn member_schema() -> Value {
    json!({"oneOf": tunable_variants()})
}

/// A single pair member, for the pair length tuner.
pub(crate) fn pair_member_schema() -> Value {
    json!({"oneOf": member_variants().split_off(tunable_variants().len())})
}

/// Schema of the `members` parameter.
pub(crate) fn members_schema() -> Value {
    json!({"type":"array","minItems":MIN_MEMBERS,"maxItems":MAX_MEMBERS,"uniqueItems":true,"items":{"oneOf":member_variants()}})
}

/// Schema of the optional `reference` parameter.
pub(crate) fn reference_schema() -> Value {
    let mut variants = member_variants();
    variants.push(json!({"type":"null"}));
    json!({"oneOf": variants})
}

/// Schema of the `tolerance` parameter.
pub(crate) fn tolerance_schema() -> Value {
    let length = json!({"type":"integer","minimum":1,"maximum":MAX_TOLERANCE_NM});
    json!({"oneOf":[
        {"type":"object","additionalProperties":false,"required":["kind","length_nm"],"properties":{"kind":{"const":"absolute"},"length_nm":length}},
        {"type":"object","additionalProperties":false,"required":["kind","length_nm"],"properties":{"kind":{"const":"relative_to_reference"},"length_nm":length}},
    ]})
}

/// Schema of the optional `max_pair_skew_nm` parameter.
pub(crate) fn pair_skew_schema() -> Value {
    json!({"oneOf":[{"type":"integer","minimum":1,"maximum":MAX_PAIR_SKEW_NM},{"type":"null"}]})
}

/// Validate the optional skew limit's shape for catalog checks: null or an integer; its sign and
/// bound are the command's, so they are refused with a stable reason.
pub(crate) fn validate_pair_skew_param(value: &Value) -> Result<(), &'static str> {
    if value.is_null() || value.as_i64().is_some() { Ok(()) } else { Err("must be null or an integer number of nanometres") }
}

/// The board that `params` address, or `None` when the project has no board and they name none.
fn addressed_board(project: &Project, params: &Value) -> Result<Option<BoardTarget>, CommandError> {
    let id = params.get("board").and_then(Value::as_str);
    if project.board_target().is_none() && id.is_none() { Ok(None) } else { project.resolve_board(id).map(Some) }
}

/// Parse the addressed group UUID.
pub(crate) fn group_id(params: &Value) -> Result<Uuid, CommandError> {
    serde_json::from_value(params["group"].clone()).map_err(|_| CommandError::InvalidParams("`group` must be a matching group UUID.".into()))
}

/// Parse the `member` parameter: one member object with named fields, net, path or pair.
pub(crate) fn member_param(params: &Value) -> Result<Member, CommandError> {
    named::<_, Member>(params["member"].clone())
        .map_err(|error| CommandError::InvalidParams(format!("`member` must be a matching-group member object: {error}")))
}

/// Whether a command edits matching groups through [`MatchingGroupEditJob`]. Live hosts run
/// these on their captured-snapshot worker, including dry runs, so the native board size check
/// never walks the board on the editor thread.
pub fn is_edit(command: &str) -> bool {
    matches!(command, CREATE | UPDATE | REMOVE)
}

/// The validated outcome of one group edit against a captured project, before the board size
/// check. `candidate` is `None` for an update equal to the stored group, which publishes nothing
/// and needs no size check.
struct Planned {
    candidate: Option<Project>,
    report: Value,
}

/// Validate one create, update or remove against `project` and its addressed board `target`,
/// `None` while the project has no board, and build the candidate. This is pure: it reads only the captured project and the parameters, and allocates a fresh UUID
/// for a create. Every refusal of the synchronous command happens here, in its order. A create
/// checks the group cap, then the parameter shape, group rules, added-member state and pair-net
/// overlap. An update first resolves `group` (an unknown one is `not_found`), then checks the
/// parameter shape and group rules, returns an equal group unchanged, and checks added members
/// and pair-net overlap. A remove only
/// resolves `group`. Every changed candidate then passes the saved group-list validation.
fn plan(project: &Project, target: Option<BoardTarget>, command: &str, params: &Value) -> Result<Planned, CommandError> {
    let registry = &project.net_registry;
    let mut groups = (*project.board.matching_groups).clone();
    let changed = match command {
        CREATE => {
            if groups.len() >= MAX_GROUPS {
                return Err(CommandError::CapExceeded("A project can have at most 256 matching groups.".into()));
            }
            let group = parse_group(crate::fresh_id()?, params)?;
            check_group(&group, registry)?;
            check_added_members(&group, None, project, target)?;
            check_pair_nets(&group, registry)?;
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
                return Ok(Planned { candidate: None, report: inspect(&group, registry) });
            }
            check_added_members(&group, Some(&groups[index]), project, target)?;
            check_pair_nets(&group, registry)?;
            groups[index] = group.clone();
            group
        }
        REMOVE => {
            let id = group_id(params)?;
            let index = groups.iter().position(|group| group.id == id).ok_or_else(|| CommandError::NotFound("Unknown matching group.".into()))?;
            groups.remove(index)
        }
        _ => return Err(CommandError::InvalidParams("Command does not edit a matching group.".into())),
    };
    let report = inspect(&changed, registry);
    let mut candidate = project.clone();
    Arc::make_mut(&mut candidate.board).matching_groups = Arc::new(groups);
    validate(&candidate).map_err(CommandError::InvalidParams)?;
    Ok(Planned { candidate: Some(candidate), report })
}

/// A candidate waiting for the exact native board size check.
struct PendingSize {
    candidate: Arc<Project>,
    report: Value,
    check: Box<crate::persistence::BoardSizeCheck>,
}

/// One matching-group edit prepared against an immutable captured snapshot. The first step
/// validates the edit and builds the candidate; later steps run the exact native board size
/// check in bounded batches (the Save writer's own steps, at most one board record per unit).
/// It never reads or changes the session, so a host may run it on a worker. Dropping it at any
/// point cancels it without changing the project, revision or history.
pub struct MatchingGroupEditJob {
    source: Source,
    command: &'static str,
    params: Value,
    pending: Option<PendingSize>,
    result: Option<Result<PreparedMatchingGroupEdit, CommandError>>,
    done: bool,
}

/// A validated edit whose candidate fits the native board document. Only
/// [`Session::commit_matching_group_edit`] can publish it, after rechecking its source.
pub struct PreparedMatchingGroupEdit {
    source: Source,
    command: &'static str,
    params: Value,
    candidate: Option<Arc<Project>>,
    report: Value,
    dry_run: bool,
}

impl PreparedMatchingGroupEdit {
    /// Whether committing publishes a change and so needs the live request's commit grant. Dry
    /// runs and updates equal to the stored group publish nothing.
    pub fn is_effectful(&self) -> bool {
        !self.dry_run && self.candidate.is_some()
    }

    /// The command reply at `revision`: the board, whether this was a dry run, and the created,
    /// updated or removed group with its `historical_members`.
    fn reply(&self, revision: u64) -> Value {
        json!({"revision":revision,"board":self.source.target().board,"dry_run":self.dry_run,"matching_group":self.report})
    }
}

impl MatchingGroupEditJob {
    /// Snapshot authority the host checks while the job is pending and before committing.
    pub fn source(&self) -> &Source {
        &self.source
    }

    /// Completed phases (validation, then the size check), not an estimated time.
    pub fn progress(&self) -> Progress {
        Progress {
            stage: if self.done {
                "Prepared matching group edit"
            } else if self.pending.is_some() {
                "Checking the board document size"
            } else {
                "Preparing matching group edit"
            },
            completed: if self.done { 2 } else { usize::from(self.pending.is_some()) },
            total: 2,
        }
    }

    /// Advance by at most `budget` size-check units; the first call only validates and builds the
    /// candidate. Returns true once a prepared edit or a refusal is ready. A zero budget does no
    /// work. A refusal from the size check is `invalid_params` with the writer's message, as in
    /// the synchronous command.
    pub fn step(&mut self, budget: usize) -> bool {
        if self.done || budget == 0 {
            return self.done;
        }
        match self.advance(budget) {
            Ok(None) => return false,
            Ok(Some(edit)) => self.result = Some(Ok(edit)),
            Err(error) => self.result = Some(Err(error)),
        }
        self.pending = None;
        self.done = true;
        true
    }

    /// Take the prepared edit or refusal once; a pending job yields `Ok(None)`.
    ///
    /// # Errors
    /// Any refusal of the edit, including a candidate over the native board size limit.
    pub fn take_result(&mut self) -> Result<Option<PreparedMatchingGroupEdit>, CommandError> {
        self.result.take().transpose()
    }

    /// Plan on the first call and return without stepping, so validation and the size check never
    /// share one batch; afterwards step the size check and return the edit once the closing bytes fit.
    fn advance(&mut self, budget: usize) -> Result<Option<PreparedMatchingGroupEdit>, CommandError> {
        if let Some(pending) = &mut self.pending {
            if !pending.check.step(&pending.candidate, budget).map_err(CommandError::InvalidParams)? {
                return Ok(None);
            }
            let pending = self.pending.take().ok_or_else(|| CommandError::Unavailable("The matching group candidate is unavailable.".into()))?;
            return Ok(Some(self.prepared(Some(pending.candidate), pending.report)));
        }
        let planned = plan(&self.source.snapshot, Some(self.source.target()), self.command, &self.params)?;
        match planned.candidate {
            None => Ok(Some(self.prepared(None, planned.report))),
            Some(candidate) => {
                let check = Box::new(crate::persistence::BoardSizeCheck::new(true));
                self.pending = Some(PendingSize { candidate: Arc::new(candidate), report: planned.report, check });
                Ok(None)
            }
        }
    }

    /// Package the outcome with the captured source for the commit-time currency check.
    fn prepared(&mut self, candidate: Option<Arc<Project>>, report: Value) -> PreparedMatchingGroupEdit {
        let dry_run = self.params["dry_run"].as_bool().unwrap_or(false);
        PreparedMatchingGroupEdit {
            source: self.source.clone(),
            command: self.command,
            params: std::mem::take(&mut self.params),
            candidate,
            report,
            dry_run,
        }
    }
}

impl Session {
    /// Check session scope, a stale `expected_revision` and the command parameters, then capture
    /// the open snapshot and addressed board for a [`MatchingGroupEditJob`]. Nothing is validated
    /// against the board or serialized here, so a live host can call this on its editor thread.
    ///
    /// # Errors
    /// A read-only scope, stale revision, malformed parameters, missing project or unknown board,
    /// and a project without a board, whose groups [`Session::execute`] edits directly.
    pub fn prepare_matching_group_edit(&self, command: &str, params: &Value) -> Result<MatchingGroupEditJob, CommandError> {
        self.authorize_command(command)?;
        self.refuse_stale(command, params)?;
        if !is_edit(command) {
            return Err(CommandError::InvalidParams("Command does not edit a matching group.".into()));
        }
        self.validate_project_command(command, params)?;
        self.matching_group_job(command, params)
    }

    /// Capture the snapshot, revision, opening and board for one edit without visiting groups.
    fn matching_group_job(&self, command: &str, params: &Value) -> Result<MatchingGroupEditJob, CommandError> {
        self.check_revision(params)?;
        let snapshot = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let target = snapshot.resolve_board(params.get("board").and_then(Value::as_str))?;
        let effective =
            snapshot.board_view(target).ok_or_else(|| CommandError::Unavailable("The resolved board is unavailable.".into()))?.effective_rules();
        let command = crate::command(command).ok_or_else(|| CommandError::Unknown(command.into()))?.id;
        let source = Source {
            fill_authority: snapshot.fill_authority(),
            fill_slot_stamp: None,
            snapshot,
            session: self.clearance_identity.clone(),
            opening: self.history_root_revision(),
            revision: self.revision(),
            target,
            effective,
        };
        Ok(MatchingGroupEditJob { source, command, params: params.clone(), pending: None, result: None, done: false })
    }

    /// Publish a prepared edit as one Undo step, or return a dry run's report, after confirming
    /// that the session, opening, revision and exact snapshot it was prepared from are still
    /// current. Notifies the edit observer only when the revision changes. A live host must also
    /// recheck its request lease and obtain the commit grant before calling this for an
    /// effectful edit. Returns the new revision and the command reply.
    ///
    /// # Errors
    /// A read-only scope returns `out_of_scope`; an edit prepared from another session or an
    /// obsolete snapshot returns `stale_revision`, for dry runs too, and changes nothing.
    pub fn commit_matching_group_edit(&mut self, prepared: PreparedMatchingGroupEdit) -> Result<(u64, Option<Value>), CommandError> {
        self.authorize_command(prepared.command)?;
        let (command, params) = (prepared.command, prepared.params.clone());
        let before = self.revision();
        let reply = self.install_matching_group_edit(prepared)?;
        if self.revision() != before {
            self.report_committed(command, &params);
        }
        Ok((self.revision(), Some(reply)))
    }

    /// Recheck the captured source and publish an effectful candidate; the caller reports it.
    fn install_matching_group_edit(&mut self, prepared: PreparedMatchingGroupEdit) -> Result<Value, CommandError> {
        if !prepared.source.is_current(self) {
            return Err(CommandError::StaleRevision { current: self.revision() });
        }
        if prepared.is_effectful()
            && let Some(candidate) = prepared.candidate.clone()
        {
            self.adopt_change(candidate, 0);
        }
        Ok(prepared.reply(self.revision()))
    }

    /// Create, replace or remove one group as a single revision-checked transaction with one
    /// Undo step. With a board this drains the same [`MatchingGroupEditJob`] a live host runs on
    /// its worker, including the native board size check; without one it validates and publishes
    /// the edit here, and checks the size of the saved project instead. A dry run validates the
    /// same candidate, including that size check, and reports it without publishing; a dry-run create reports a provisional UUID that a later create does
    /// not reuse. An update equal to the stored group publishes nothing. Refusals leave the
    /// snapshot, revision and history unchanged. Returns the revision, board, `dry_run` and the
    /// created, updated or removed group. The caller reports the committed edit.
    pub(crate) fn edit_matching_group(&mut self, command: &str, params: &Value) -> Result<Value, CommandError> {
        if self.open_project()?.board_target().is_none() {
            return self.edit_schematic_matching_group(command, params);
        }
        let mut job = self.matching_group_job(command, params)?;
        while !job.step(256) {}
        let prepared = job.take_result()?.ok_or_else(|| CommandError::Unavailable("Matching group preparation ended without a result.".into()))?;
        self.install_matching_group_edit(prepared)
    }

    /// [`Self::edit_matching_group`] for a project without a board: the groups are saved with the
    /// project, so a create or update is measured with the folder writer's exact limits, for dry
    /// runs too, before it is published. The reply's `board` is null.
    ///
    /// # Errors
    /// Every refusal of [`plan`], a stale revision, a `board` ID, which names no board here, and
    /// a candidate whose saved project would exceed the native limits.
    fn edit_schematic_matching_group(&mut self, command: &str, params: &Value) -> Result<Value, CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        addressed_board(project, params)?;
        let Planned { candidate, report } = plan(project, None, command, params)?;
        let dry_run = params["dry_run"].as_bool().unwrap_or(false);
        if let Some(candidate) = candidate.map(Arc::new) {
            if command != REMOVE {
                crate::persistence::check_documents_size(candidate.clone()).map_err(CommandError::InvalidParams)?;
            }
            if !dry_run {
                self.adopt_change(candidate, 0);
            }
        }
        Ok(json!({"revision":self.revision(),"board":null,"dry_run":dry_run,"matching_group":report}))
    }

    /// Read every group of the addressed board, or of a project without one, or one `group`, with
    /// the current revision. Without a board the reply's `board` is null.
    pub(crate) fn inspect_matching_groups(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let board = addressed_board(project, params)?.map(|target| target.board);
        let registry = &project.net_registry;
        if params.get("group").is_some_and(|group| !group.is_null()) {
            let id = group_id(params)?;
            let group = project
                .board
                .matching_groups
                .iter()
                .find(|group| group.id == id)
                .ok_or_else(|| CommandError::NotFound("Unknown matching group.".into()))?;
            return Ok(json!({"revision":self.revision(),"board":board,"matching_group":inspect(group, registry)}));
        }
        let groups: Vec<Value> = project.board.matching_groups.iter().map(|group| inspect(group, registry)).collect();
        Ok(json!({"revision":self.revision(),"board":board,"matching_groups":groups}))
    }
}

#[cfg(test)]
pub(super) mod tests;
