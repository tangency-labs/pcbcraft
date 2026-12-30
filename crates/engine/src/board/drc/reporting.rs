//! Reporting only: keep the comparison and the policy that supplied it distinct.
use super::{Kind, Rules, Violation};
use crate::net_classes::Property;
use serde::{Serialize, Serializer, ser::SerializeStruct};

/// Extra authority that cannot be recovered from kind and measurement alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Origin {
    #[default]
    Standard,
    Class,
    Pad,
    Parallel(usize),
    Project,
    Tie,
}

impl Violation {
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
        if m.limit == property.value(&rules) {
            self.origin = Origin::Standard;
        } else if self.origin != Origin::Pad {
            self.origin = Origin::Class;
        }
    }

    /// The rule this finding was checked against, as `(rule_id, rule_source)`. An authored
    /// limit names its field and where its value came from, such as `sources`, `class_rules`,
    /// `pad`, `net_classes` (a class maximum via count), `parallel_runs`, `tie` or `project`.
    /// A built-in predicate with no authored value, such as a via count that could not be
    /// measured, is `implicit`. `None` only when a dimension kind has no rule property.
    fn rule(&self) -> Option<(&'static str, &'static str)> {
        use crate::board::rules::Field;
        use Kind::*;
        let implicit = |id| (id, "implicit");
        Some(match self.kind {
            Clearance | EdgeClearance | TrackWidth | AnnularRing | ViaDiameter | ViaDrill | PlatedDrill | PlatedSlotWidth => {
                let source = match self.origin {
                    Origin::Pad => "pad",
                    Origin::Class => "class_rules",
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
            ViaCount => ("max_via_count", "net_classes"),
            ViaCountUnavailable => implicit("via_count_availability"),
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
