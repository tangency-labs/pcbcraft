//! Typed, report-only details for the existing board checks.
use super::{Kind, Violation};
use crate::{board::rules, net_classes::Property, schematic::Point};
use serde::Serialize;

/// Version of the common finding metadata vocabulary, not a saved project format.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum FindingSchema {
    #[serde(rename = "finding/1")]
    V1,
}

/// Native dimensional property or implicit checker constraint; these are not invented rule UUIDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RuleId {
    ClearanceNm,
    MinTrackWidthNm,
    MinViaDiameterNm,
    MaxViaDiameterNm,
    MinViaDrillNm,
    MaxViaDrillNm,
    MinAnnularRingNm,
    EdgeClearanceNm,
    NetClassConsistency,
    ViaNetResolution,
    NetClassCapture,
    LinearCopperSupport,
    IntendedNetIsolation,
    RoutedConnection,
    ClosedOutline,
    CopperInsideOutline,
    CourtyardSeparation,
    ZoneNetResolution,
    ZonePadConnectivity,
    ZoneFillCompletion,
    ZoneFabricationExport,
    OutlineNesting,
    SilkscreenPadClearance,
    SilkscreenClearanceSupport,
    RuleAreaRestriction,
}

impl RuleId {
    /// Dimensional identifiers use the resolver's released property vocabulary.
    pub(super) fn property(self) -> Option<Property> {
        Some(match self {
            Self::ClearanceNm => Property::ClearanceNm,
            Self::MinTrackWidthNm => Property::MinTrackWidthNm,
            Self::MinViaDiameterNm => Property::MinViaDiameterNm,
            Self::MaxViaDiameterNm => Property::MaxViaDiameterNm,
            Self::MinViaDrillNm => Property::MinViaDrillNm,
            Self::MaxViaDrillNm => Property::MaxViaDrillNm,
            Self::MinAnnularRingNm => Property::MinAnnularRingNm,
            Self::EdgeClearanceNm => Property::EdgeClearanceNm,
            _ => return None,
        })
    }
}

/// Provenance references the containing report, so pair findings do not copy entire policies.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct RuleSource {
    /// Baseline provenance for a dimensional property; absent for implicit checker constraints.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub baseline: Option<rules::Source>,
    /// Sorted, deduplicated indices in the containing report's `class_rules.policies`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub class_policies: Vec<usize>,
}

/// Unit of an existing board-check measurement; later check domains may extend this vocabulary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum Unit {
    #[serde(rename = "nm")]
    Nanometres,
}

/// How a checker can establish a violation without measuring a distance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BoundBasis {
    ZoneRegion,
}

/// A measured integer quantity; signed contour gaps retain penetration rather than clamping to zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Measured {
    pub value: i64,
    pub unit: Unit,
}

/// Inclusive threshold direction, independent of the finding's human-readable message.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Comparator {
    Min,
    Max,
}

/// The actual bound used for this finding, not a preferred routing size or a baseline guess.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Required {
    pub value: i64,
    pub unit: Unit,
    pub comparator: Comparator,
}

impl Violation {
    /// Construct a nonnumeric diagnostic without fabricating measurements or a persisted rule record.
    pub(super) fn new(kind: Kind, message: String, at: Point, items: Vec<String>) -> Self {
        let rule_id = match kind {
            Kind::NetClassConflict => RuleId::NetClassConsistency,
            Kind::ViaNetUnresolved => RuleId::ViaNetResolution,
            Kind::UnsupportedNetClasses => RuleId::NetClassCapture,
            Kind::UnsupportedGeometry => RuleId::LinearCopperSupport,
            Kind::Short => RuleId::IntendedNetIsolation,
            Kind::Clearance => RuleId::ClearanceNm,
            Kind::TrackWidth => RuleId::MinTrackWidthNm,
            Kind::ViaDiameter => RuleId::MinViaDiameterNm,
            Kind::ViaDrill => RuleId::MinViaDrillNm,
            Kind::AnnularRing => RuleId::MinAnnularRingNm,
            Kind::Unconnected => RuleId::RoutedConnection,
            Kind::NoOutline => RuleId::ClosedOutline,
            Kind::OutsideBoard => RuleId::CopperInsideOutline,
            Kind::EdgeClearance => RuleId::EdgeClearanceNm,
            Kind::CourtyardOverlap => RuleId::CourtyardSeparation,
            Kind::ZoneNetUnavailable => RuleId::ZoneNetResolution,
            Kind::ZoneDisconnected => RuleId::ZonePadConnectivity,
            Kind::ZoneFillUnavailable => RuleId::ZoneFillCompletion,
            Kind::ZoneFabrication => RuleId::ZoneFabricationExport,
            Kind::AmbiguousOutline => RuleId::OutlineNesting,
            Kind::SilkscreenClearance => RuleId::SilkscreenPadClearance,
            Kind::SilkscreenUnavailable => RuleId::SilkscreenClearanceSupport,
            Kind::RuleArea => RuleId::RuleAreaRestriction,
        };
        Self {
            kind,
            message,
            at,
            items,
            nets: Vec::new(),
            schema: FindingSchema::V1,
            rule_id,
            rule_source: RuleSource::default(),
            measured: None,
            required: None,
            bound_basis: None,
        }
    }

    /// Attach the checker operands in integer nanometres, preserving the violated lower or upper bound.
    pub(super) fn with_values(mut self, rule: RuleId, measured: i64, required: i64) -> Self {
        self.rule_id = rule;
        self.measured = Some(Measured { value: measured, unit: Unit::Nanometres });
        self.required = Some(Required {
            value: required,
            unit: Unit::Nanometres,
            comparator: if rule.property().is_some_and(Property::is_maximum) { Comparator::Max } else { Comparator::Min },
        });
        self
    }

    /// Attach intended net memberships to a short or unconnected finding.
    pub(super) fn with_nets(mut self, nets: Vec<super::ShortNet>) -> Self {
        self.nets = nets;
        self
    }

    /// Attach only the bound of an exact region test that has no measured distance; an unknown
    /// measurement stays absent rather than zero.
    pub(super) fn with_zone_bound(mut self, rule: RuleId, required: i64) -> Self {
        self.rule_id = rule;
        self.bound_basis = Some(BoundBasis::ZoneRegion);
        self.required = Some(Required { value: required, unit: Unit::Nanometres, comparator: Comparator::Min });
        self
    }
}

/// Report a lower integer-nanometre bound for the existing floating contour distance. This never
/// changes the checker predicate; a sub-nanometre shortfall remains below its integer requirement.
/// Supported board coordinates keep these finite distances within the signed integer range.
pub(super) fn gap_nm(distance: f64) -> i64 {
    distance.floor() as i64
}
