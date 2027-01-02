//! Reporting only: keep the comparison and the policy that supplied it distinct.
use super::{Kind, Land, Rules, Violation};
use crate::net_classes::Property;
use serde::{Serialize, Serializer, ser::SerializeStruct};

/// Rule provenance and navigation details not recoverable from kind and measurement alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Origin {
    #[default]
    Standard,
    Class,
    Pad(Option<uuid::Uuid>),
    /// A layer-specific land, distinct from the pad's default group even at equal measurements.
    Land {
        layer: uuid::Uuid,
        class: bool,
    },
    Parallel(usize),
    /// The board face whose solder-mask opening exposes the copper.
    MaskFace(crate::board::setup::Side),
    /// A length-matching group finding, carrying the group's persistent UUID and optional
    /// member identity (`None` for group-level unchecked findings).
    MatchingGroup {
        group: uuid::Uuid,
        member: Option<crate::board::matching_groups::Member>,
    },
    Project,
    Tie,
}

impl Origin {
    /// Group numbers may shift as overrides change. Only the layer UUID survives that edit.
    pub(super) fn land(land: Option<&Land>) -> Self {
        match land.map(|land| (land.group, land.layers.as_slice())) {
            Some((1.., [layer])) => Self::Land { layer: *layer, class: false },
            _ => Self::Standard,
        }
    }

    /// A clearance pair shares copper layers. If either member is an override, its single
    /// layer identifies the pair, including when both members are overrides on that layer.
    pub(super) fn pair(a: Option<&Land>, b: Option<&Land>, pad_limit: bool) -> Self {
        let origin = match Self::land(a) {
            Self::Standard => Self::land(b),
            other => other,
        };
        if pad_limit { Self::Pad(origin.layer()) } else { origin }
    }

    /// Keep navigation independent of which policy supplied the measured limit.
    fn layer(self) -> Option<uuid::Uuid> {
        match self {
            Self::Land { layer, .. } => Some(layer),
            Self::Pad(layer) => layer,
            _ => None,
        }
    }
}

impl Violation {
    /// Layer of a pad-stack override that produced this finding. Default groups and other
    /// objects return `None`. This navigation cue is not a waiver or wire measurement.
    pub fn land_layer(&self) -> Option<uuid::Uuid> {
        self.origin.layer()
    }

    /// Persistent matching-group UUID and member identity (`None` for group-level unchecked
    /// findings) that produced this finding. Non-matching-group findings return `None`.
    /// This navigation cue is not serialized on the wire or used in waiver comparisons.
    pub fn matching_group(&self) -> Option<(uuid::Uuid, Option<crate::board::matching_groups::Member>)> {
        match self.origin {
            Origin::MatchingGroup { group, member } => Some((group, member)),
            _ => None,
        }
    }

    /// Via and hole dimensions are integral. Compare with the endpoint actually
    /// missed, even when class bounds conflict.
    fn below_limit(&self) -> bool {
        self.measure.is_some_and(|m| m.value < m.limit)
    }

    fn property(&self) -> Option<Property> {
        use Property::*;
        let below = self.below_limit();
        Some(match self.kind {
            Kind::Clearance => ClearanceNm,
            Kind::EdgeClearance => EdgeClearanceNm,
            Kind::TrackWidth => MinTrackWidthNm,
            Kind::AnnularRing => MinAnnularRingNm,
            Kind::ViaDiameter if below => MinViaDiameterNm,
            Kind::ViaDiameter => MaxViaDiameterNm,
            Kind::ViaDrill if below => MinViaDrillNm,
            Kind::ViaDrill => MaxViaDrillNm,
            Kind::PlatedDrill if below => MinPlatedDrillNm,
            Kind::PlatedDrill => MaxPlatedDrillNm,
            Kind::PlatedSlotWidth if below => MinPlatedSlotWidthNm,
            Kind::PlatedSlotWidth => MaxPlatedSlotWidthNm,
            _ => return None,
        })
    }

    /// Resolve the source label only for retained findings. Equal board and class
    /// bounds still have a valid board source; all contributions remain in class_rules.
    pub(super) fn identify(&mut self, rules: Rules) {
        let (Some(property), Some(m)) = (self.property(), self.measure) else { return };
        let class_limit = m.limit != property.value(&rules);
        self.origin = match (class_limit, self.origin, self.land_layer()) {
            (true, pad @ Origin::Pad(_), _) => pad,
            (_, _, Some(layer)) => Origin::Land { layer, class: class_limit },
            (true, _, None) => Origin::Class,
            (false, _, None) => Origin::Standard,
        };
    }

    fn rule(&self) -> Option<(&'static str, &'static str)> {
        use crate::board::rules::Field;
        use Kind::*;
        let implicit = |id| (id, "implicit");
        Some(match self.kind {
            Clearance | EdgeClearance | TrackWidth | AnnularRing | ViaDiameter | ViaDrill | PlatedDrill | PlatedSlotWidth => {
                let source = match self.origin {
                    Origin::Pad(_) => "pad",
                    Origin::Class | Origin::Land { class: true, .. } => "class_rules",
                    _ if self.measure.is_none() => "zone_region",
                    _ => "sources",
                };
                (self.property()?.as_str(), source)
            }
            NonPlatedDrill if self.below_limit() => (Field::MinNonPlatedDrillNm.as_str(), "sources"),
            NonPlatedDrill => (Field::MaxNonPlatedDrillNm.as_str(), "sources"),
            NonPlatedSlotWidth if self.below_limit() => (Field::MinNonPlatedSlotWidthNm.as_str(), "sources"),
            NonPlatedSlotWidth => (Field::MaxNonPlatedSlotWidthNm.as_str(), "sources"),
            HoleToHole => ("hole_to_hole_nm", "sources"),
            HoleToCopper => ("hole_to_copper_nm", "sources"),
            MaskSliver => ("min_mask_sliver_nm", "sources"),
            SilkscreenClearance => ("pad_clearance_nm", "silkscreen"),
            ParallelRun => ("length_nm", "parallel_runs"),
            ParallelRunUnavailable => ("parallel_class_resolution", "parallel_runs"),
            DecouplingDistance => ("max_distance_nm", if self.origin == Origin::Project { "project" } else { "tie" }),
            MatchingGroupLength => ("tolerance", "matching_groups"),
            MatchingGroupPairSkew => ("max_pair_skew_nm", "matching_groups"),
            ThermalSpokes => implicit("min_thermal_spokes"),
            ZoneNetUnavailable => implicit("zone_net_resolution"),
            ZoneDisconnected => implicit("zone_pad_connectivity"),
            ZoneFillUnavailable => implicit("zone_fill_completion"),
            ZoneFabrication => implicit("zone_fabrication"),
            NetClassConflict => implicit("class_consistency"),
            ViaNetUnresolved => implicit("via_net_resolution"),
            UnsupportedNetClasses => implicit("class_resolution"),
            UnsupportedGeometry => implicit("geometry_support"),
            Short => implicit("island_net_consistency"),
            Unconnected => implicit("net_connectivity"),
            UnconnectedUnavailable => implicit("connectivity_availability"),
            NoOutline => implicit("outline_presence"),
            AmbiguousOutline => implicit("outline_nesting"),
            OutsideBoard => implicit("board_containment"),
            CourtyardOverlap => implicit("courtyard_separation"),
            SilkscreenUnavailable => implicit("silkscreen_availability"),
            SolderMaskBridge => implicit("mask_net_separation"),
            MaskSliverUnavailable => implicit("sliver_availability"),
            DecouplingUnavailable => implicit("decoupling_availability"),
            MatchingGroupUnchecked => implicit("matching_group_measurement"),
            RuleArea => implicit("rule_area_restriction"),
            JumperNets => implicit("jumper_net_consistency"),
        })
    }

    /// Preserve the pre-metadata fingerprint input byte for byte. No rule lookup,
    /// allocation or policy traversal for discarded findings.
    pub(super) fn serialize_fields<S: Serializer>(&self, serializer: S, reporting: bool) -> Result<S::Ok, S::Error> {
        let metadata = if reporting { 2 + usize::from(matches!(self.origin, Origin::Parallel(_))) } else { 0 };
        let len = 4 + usize::from(!self.nets.is_empty()) + usize::from(self.measure.is_some()) + metadata;
        let mut row = serializer.serialize_struct("Violation", len)?;
        row.serialize_field("kind", &self.kind)?;
        row.serialize_field("message", &self.message)?;
        row.serialize_field("at", &self.at)?;
        row.serialize_field("items", &self.items)?;
        if !self.nets.is_empty() {
            row.serialize_field("nets", &self.nets)?;
        }
        if let Some(measure) = self.measure {
            row.serialize_field("measure", &measure)?;
        }
        if reporting {
            let (id, source) = self.rule().ok_or_else(|| <S::Error as serde::ser::Error>::custom("missing DRC rule property"))?;
            row.serialize_field("rule_id", id)?;
            row.serialize_field("rule_source", source)?;
            if let Origin::Parallel(index) = self.origin {
                row.serialize_field("rule_index", &index)?;
            }
        }
        row.end()
    }
}

impl Serialize for Violation {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.serialize_fields(serializer, true)
    }
}
