//! The read-only check of a board against a fabrication profile.
//!
//! A [`FabricationProfile`] holds a fabricator's limits, each of which can be left out. The check
//! measures the board's copper, holes, vias and layer count against those limits alone: the
//! board's own rules, net classes and pad clearances take no part in it, and nothing is saved or added to the
//! undo history. Distances come from the passes the design check uses, so both measure the same
//! geometry the same way.
use super::*;
use crate::board::{
    fabrication_profile::{FabricationProfile, OfferedStackup, ThroughViaCapability, ViaCapabilities, ViaLayerSpan},
    rules::HoleSpacing,
};

/// Check a board against a fabrication profile without editing anything.
pub const CHECK_CAPABILITY: &str = "pcb.check_capability";

/// One entry of a profile that a board is compared with, named by its path in the profile.
/// The profile's entries for microvias, and for stacked and staggered vias, have none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub enum Limit {
    #[serde(rename = "copper.min_trace_width_nm")]
    TraceWidth,
    #[serde(rename = "copper.min_copper_spacing_nm")]
    CopperSpacing,
    #[serde(rename = "copper.copper_to_edge_clearance_nm")]
    CopperToEdge,
    #[serde(rename = "holes.min_finished_plated_hole_nm")]
    PlatedHole,
    #[serde(rename = "holes.min_tool_drill_plated_nm")]
    PlatedTool,
    #[serde(rename = "holes.min_finished_unplated_hole_nm")]
    UnplatedHole,
    #[serde(rename = "holes.min_tool_drill_unplated_nm")]
    UnplatedTool,
    #[serde(rename = "holes.min_via_land_diameter_nm")]
    ViaLand,
    #[serde(rename = "holes.min_annular_ring_nm")]
    AnnularRing,
    #[serde(rename = "holes.min_hole_to_hole_clearance_nm")]
    HoleToHole,
    #[serde(rename = "via_capabilities.through.supported")]
    ThroughVias,
    #[serde(rename = "via_capabilities.through.min_drill_nm")]
    ThroughTool,
    #[serde(rename = "via_capabilities.through.min_finished_hole_nm")]
    ThroughHole,
    #[serde(rename = "via_capabilities.through.min_land_diameter_nm")]
    ThroughLand,
    #[serde(rename = "via_capabilities.through.min_annular_ring_nm")]
    ThroughRing,
    #[serde(rename = "via_capabilities.through.max_aspect_ratio")]
    ThroughAspect,
    #[serde(rename = "via_capabilities.blind_buried.supported")]
    BlindVias,
    /// The pairs of copper layers that a blind or buried via may run between.
    #[serde(rename = "via_capabilities.blind_buried.permitted_spans")]
    BlindSpans,
    #[serde(rename = "via_capabilities.blind_buried.min_drill_nm")]
    BlindTool,
    #[serde(rename = "via_capabilities.blind_buried.min_finished_hole_nm")]
    BlindHole,
    #[serde(rename = "via_capabilities.blind_buried.min_land_diameter_nm")]
    BlindLand,
    #[serde(rename = "via_capabilities.blind_buried.min_annular_ring_nm")]
    BlindRing,
    #[serde(rename = "via_capabilities.blind_buried.max_aspect_ratio")]
    BlindAspect,
    #[serde(rename = "silkscreen.min_text_height_nm")]
    SilkscreenText,
    #[serde(rename = "silkscreen.min_stroke_width_nm")]
    SilkscreenStroke,
    #[serde(rename = "silkscreen.min_pad_or_mask_clearance_nm")]
    SilkscreenClearance,
    /// The copper layer count and finished thickness of the stackups on offer.
    #[serde(rename = "offered_stackups")]
    Stackup,
}

/// What a profile states for one [`Limit`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum Wanted {
    /// A length in nanometres.
    Length(i64),
    /// An exact decimal ratio.
    Ratio(String),
    Supported(bool),
    /// How many stackups, or pairs of copper layers, are on offer.
    Count(usize),
}

impl Limit {
    /// Every limit, in the order reports list them.
    pub const ALL: [Self; 27] = [
        Self::TraceWidth,
        Self::CopperSpacing,
        Self::CopperToEdge,
        Self::PlatedHole,
        Self::PlatedTool,
        Self::UnplatedHole,
        Self::UnplatedTool,
        Self::ViaLand,
        Self::AnnularRing,
        Self::HoleToHole,
        Self::ThroughVias,
        Self::ThroughTool,
        Self::ThroughHole,
        Self::ThroughLand,
        Self::ThroughRing,
        Self::ThroughAspect,
        Self::BlindVias,
        Self::BlindSpans,
        Self::BlindTool,
        Self::BlindHole,
        Self::BlindLand,
        Self::BlindRing,
        Self::BlindAspect,
        Self::SilkscreenText,
        Self::SilkscreenStroke,
        Self::SilkscreenClearance,
        Self::Stackup,
    ];

    /// The limit's name in lists and messages.
    pub fn label(self) -> &'static str {
        match self {
            Self::TraceWidth => "Minimum track width",
            Self::CopperSpacing => "Copper clearance",
            Self::CopperToEdge => "Copper to board edge",
            Self::PlatedHole => "Minimum plated hole",
            Self::PlatedTool => "Minimum drill for plated holes",
            Self::UnplatedHole => "Minimum non-plated hole",
            Self::UnplatedTool => "Minimum drill for non-plated holes",
            Self::ViaLand => "Minimum via diameter",
            Self::AnnularRing => "Minimum annular ring",
            Self::HoleToHole => "Hole to hole",
            Self::ThroughVias => "Through vias",
            Self::ThroughTool => "Minimum drill for through vias",
            Self::ThroughHole => "Minimum through via hole",
            Self::ThroughLand => "Minimum through via diameter",
            Self::ThroughRing => "Minimum through via annular ring",
            Self::ThroughAspect => "Maximum through via aspect ratio",
            Self::BlindVias => "Blind and buried vias",
            Self::BlindSpans => "Blind and buried via layers",
            Self::BlindTool => "Minimum drill for blind and buried vias",
            Self::BlindHole => "Minimum blind and buried via hole",
            Self::BlindLand => "Minimum blind and buried via diameter",
            Self::BlindRing => "Minimum blind and buried via annular ring",
            Self::BlindAspect => "Maximum blind and buried via aspect ratio",
            Self::SilkscreenText => "Minimum silkscreen text height",
            Self::SilkscreenStroke => "Minimum silkscreen line width",
            Self::SilkscreenClearance => "Silkscreen to mask opening",
            Self::Stackup => "Offered stackups",
        }
    }

    /// What `profile` states for this limit, or nothing when it leaves it out.
    pub fn of(self, profile: &FabricationProfile) -> Option<Wanted> {
        let constraints = &profile.constraints;
        let (copper, holes, silk) = (constraints.copper, constraints.holes, constraints.silkscreen);
        let through = constraints.via_capabilities.as_ref().and_then(|vias| vias.through.as_ref());
        let blind = constraints.via_capabilities.as_ref().and_then(|vias| vias.blind_buried.as_ref());
        let length = match self {
            Self::TraceWidth => copper?.min_trace_width_nm,
            Self::CopperSpacing => copper?.min_copper_spacing_nm,
            Self::CopperToEdge => copper?.copper_to_edge_clearance_nm,
            Self::PlatedHole => holes?.min_finished_plated_hole_nm,
            Self::PlatedTool => holes?.min_tool_drill_plated_nm,
            Self::UnplatedHole => holes?.min_finished_unplated_hole_nm,
            Self::UnplatedTool => holes?.min_tool_drill_unplated_nm,
            Self::ViaLand => holes?.min_via_land_diameter_nm,
            Self::AnnularRing => holes?.min_annular_ring_nm,
            Self::HoleToHole => holes?.min_hole_to_hole_clearance_nm,
            Self::ThroughVias => return Some(Wanted::Supported(through?.supported)),
            Self::ThroughTool => through?.min_drill_nm,
            Self::ThroughHole => through?.min_finished_hole_nm,
            Self::ThroughLand => through?.min_land_diameter_nm,
            Self::ThroughRing => through?.min_annular_ring_nm,
            Self::ThroughAspect => return through?.max_aspect_ratio.clone().map(Wanted::Ratio),
            Self::BlindVias => return Some(Wanted::Supported(blind?.supported)),
            Self::BlindSpans => return Some(blind?.permitted_spans.len()).filter(|count| *count > 0).map(Wanted::Count),
            Self::BlindTool => blind?.min_drill_nm,
            Self::BlindHole => blind?.min_finished_hole_nm,
            Self::BlindLand => blind?.min_land_diameter_nm,
            Self::BlindRing => blind?.min_annular_ring_nm,
            Self::BlindAspect => return blind?.max_aspect_ratio.clone().map(Wanted::Ratio),
            Self::SilkscreenText => silk?.min_text_height_nm,
            Self::SilkscreenStroke => silk?.min_stroke_width_nm,
            Self::SilkscreenClearance => silk?.min_pad_or_mask_clearance_nm,
            Self::Stackup => return Some(profile.offered_stackups.len()).filter(|count| *count > 0).map(Wanted::Count),
        };
        length.map(Wanted::Length)
    }

    /// The limit a design-check finding is about, if a profile can set one for it.
    fn found_by(kind: Kind) -> Option<Self> {
        Some(match kind {
            Kind::TrackWidth => Self::TraceWidth,
            Kind::Clearance => Self::CopperSpacing,
            Kind::EdgeClearance | Kind::OutsideBoard => Self::CopperToEdge,
            Kind::AnnularRing => Self::AnnularRing,
            Kind::HoleToHole => Self::HoleToHole,
            Kind::SilkscreenClearance => Self::SilkscreenClearance,
            _ => return None,
        })
    }

    /// The limits that stay unproven when the checks report this finding.
    fn left_open_by(kind: Kind) -> &'static [Self] {
        match kind {
            Kind::NoOutline | Kind::AmbiguousOutline => &[Self::CopperToEdge],
            Kind::ZoneFillUnavailable => &[Self::CopperSpacing, Self::CopperToEdge],
            Kind::SilkscreenUnavailable => &[Self::SilkscreenClearance],
            _ => &[],
        }
    }
}

/// What the check says about one limit.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "result")]
pub enum Verdict {
    Passed,
    /// The board goes past the limit in `count` places.
    Failed {
        count: usize,
    },
    /// The board could not be measured completely, so the limit is neither passed nor, with no
    /// finding, failed.
    Incomplete {
        count: usize,
        reason: String,
    },
    /// The profile leaves the limit out.
    NotChecked,
}

/// One limit of the report.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Row {
    pub limit: Limit,
    /// What the profile states, when it does.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub value: Option<Wanted>,
    #[serde(flatten)]
    pub verdict: Verdict,
}

/// One place where the board goes past a limit. Items are named as in the design check.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Finding {
    pub limit: Limit,
    /// The limit and the value found.
    pub message: String,
    /// Where, for a finding that has a place.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<Point>,
    pub items: Vec<String>,
}

/// The result of one check. `rows` has every limit, set or not, in the order of [`Limit::ALL`].
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CapabilityReport {
    pub profile: String,
    /// `true` when every limit the profile states passed; `None` when one could not be measured completely and
    /// none failed.
    pub passed: Option<bool>,
    pub rows: Vec<Row>,
    /// At most [`MAX_LISTED`] findings, by limit and then by place; the rows count all of them.
    pub findings: Vec<Finding>,
    pub total: usize,
}

/// Findings and gaps gathered while checking.
#[derive(Default)]
struct Outcome {
    findings: Vec<Finding>,
    counts: BTreeMap<Limit, usize>,
    /// Why a limit could not be measured completely; the first reason is kept.
    open: BTreeMap<Limit, String>,
}

impl Outcome {
    /// Count one finding. Detail is kept up to [`MAX_LISTED`] findings for each limit.
    fn push(&mut self, limit: Limit, message: String, at: Option<Point>, items: Vec<String>) {
        let count = self.counts.entry(limit).or_default();
        *count += 1;
        if *count <= MAX_LISTED {
            self.findings.push(Finding { limit, message, at, items });
        }
    }

    /// Note that `limit` could not be measured completely.
    fn leave_open(&mut self, limit: Limit, reason: &str) {
        self.open.entry(limit).or_insert_with(|| reason.to_owned());
    }
}

impl BoardView<'_> {
    /// Check this board against what `profile` states, and only that. Reads the board and edits
    /// nothing. What cannot be measured leaves its limits incomplete with the reason, never
    /// passed.
    pub fn check_capability(self, profile: &FabricationProfile) -> CapabilityReport {
        let mut outcome = Outcome::default();
        let get = |limit: Limit| match limit.of(profile) {
            Some(Wanted::Length(value)) => Some(value),
            _ => None,
        };
        self.check_copper_limits(get, &mut outcome);
        self.check_hole_limits(get, &mut outcome);
        if let Some(through) = profile.constraints.via_capabilities.as_ref().and_then(|vias| vias.through.as_ref()) {
            self.check_through_vias(through, &mut outcome);
        }
        self.check_spanned_vias(profile.constraints.via_capabilities.as_ref(), &mut outcome);
        self.check_offered_stackups(&profile.offered_stackups, &mut outcome);
        for limit in [Limit::SilkscreenText, Limit::SilkscreenStroke] {
            outcome.leave_open(limit, "The size of silkscreen text and lines is not measured.");
        }

        let rows: Vec<_> = Limit::ALL
            .into_iter()
            .map(|limit| {
                let value = limit.of(profile);
                let count = outcome.counts.get(&limit).copied().unwrap_or(0);
                let verdict = match (&value, outcome.open.get(&limit)) {
                    // The board has such vias and the profile says nothing about them.
                    (None, Some(reason)) if limit == Limit::BlindVias => Verdict::Incomplete { count, reason: reason.clone() },
                    (None, _) => Verdict::NotChecked,
                    (Some(_), Some(reason)) => Verdict::Incomplete { count, reason: reason.clone() },
                    (Some(_), None) if count > 0 => Verdict::Failed { count },
                    (Some(_), None) => Verdict::Passed,
                };
                Row { limit, value, verdict }
            })
            .collect();
        let total = outcome.counts.values().sum();
        let mut findings = outcome.findings;
        findings.sort_by(|a, b| {
            let key = |finding: &Finding| (finding.limit, finding.at.map(|at| (at.x_nm, at.y_nm)));
            key(a).cmp(&key(b)).then_with(|| a.items.cmp(&b.items))
        });
        findings.truncate(MAX_LISTED);
        let complete = rows.iter().all(|row| !matches!(row.verdict, Verdict::Incomplete { .. }));
        CapabilityReport { profile: profile.name.clone(), passed: (total > 0 || complete).then_some(total == 0), rows, findings, total }
    }

    /// Run the design check's own passes for the limits it knows, with every limit the profile
    /// leaves out switched off and without net classes.
    fn check_copper_limits(self, get: impl Fn(Limit) -> Option<i64>, outcome: &mut Outcome) {
        const PASSES: [Limit; 6] =
            [Limit::TraceWidth, Limit::CopperSpacing, Limit::CopperToEdge, Limit::AnnularRing, Limit::HoleToHole, Limit::SilkscreenClearance];
        if PASSES.iter().all(|&limit| get(limit).is_none()) {
            return;
        }
        let built =
            self.require_post_machining_support().and_then(|()| self.require_pad_group_drc_support()).and_then(|()| self.require_no_teardrops());
        let mut geometry = match built.and_then(|()| BoardGeometry::try_with_arcs(self)) {
            Ok(geometry) => geometry,
            Err(reason) => {
                for limit in PASSES {
                    outcome.leave_open(limit, &reason);
                }
                return;
            }
        };
        // A clearance set on a pad is the designer's wish, not the fabricator's limit.
        for item in &mut geometry.items {
            item.local_clearance_nm = 0;
        }
        let rules = Rules {
            clearance_nm: get(Limit::CopperSpacing).unwrap_or(0),
            min_track_width_nm: get(Limit::TraceWidth).unwrap_or(0),
            edge_clearance_nm: get(Limit::CopperToEdge).unwrap_or(0),
            min_annular_ring_nm: get(Limit::AnnularRing).unwrap_or(0),
            // Via and hole sizes are measured with the other holes, by `check_hole_limits`.
            min_via_diameter_nm: 0,
            max_via_diameter_nm: i64::MAX,
            min_via_drill_nm: 0,
            max_via_drill_nm: i64::MAX,
            min_plated_drill_nm: 0,
            max_plated_drill_nm: i64::MAX,
            min_plated_slot_width_nm: 0,
            max_plated_slot_width_nm: i64::MAX,
            min_non_plated_drill_nm: 0,
            max_non_plated_drill_nm: i64::MAX,
            min_non_plated_slot_width_nm: 0,
            max_non_plated_slot_width_nm: i64::MAX,
            ..Rules::default()
        };
        let mut found = Findings::new(Page::default());
        self.check_dimensions(rules, None, &mut found);
        if rules.min_annular_ring_nm > 0 {
            self.check_plated_rings(&geometry.lands, rules, None, &mut found);
        }
        if get(Limit::AnnularRing).is_some() {
            // A limit of zero still needs a ring to compare with.
            self.find_unmeasured_rings(outcome);
        }
        if rules.clearance_nm > 0 {
            for decision in geometry.clearance_pairs(rules.clearance_nm, None) {
                if let Some(finding) = clearance_finding(&geometry, decision) {
                    found.push(finding);
                }
            }
        }
        let edge = get(Limit::CopperToEdge).is_some();
        if rules.clearance_nm > 0 || edge {
            Self::add_zone_problems(super::super::fill::diagnostics_with_fill(self, &geometry, rules).1, &mut found);
        }
        if edge {
            Self::check_outline(&self.outline_edges(), &geometry, 0..geometry.items.len(), rules, None, &mut found);
        }
        if let Some(clearance) = get(Limit::SilkscreenClearance) {
            let mut silk = silkscreen::Capture::new(self);
            for footprint in self.footprints() {
                silk.footprint(self, &footprint);
            }
            let mut silk = silk.finish(self, clearance, &mut found);
            while !silk.step(4096, &mut found) {}
        }
        let spacing = HoleSpacing { hole_to_hole_nm: get(Limit::HoleToHole), hole_to_copper_nm: None };
        if !spacing.is_empty() {
            let mut drills = holes::HoleCheck::new(self, &geometry, holes::board_holes(self), &spacing);
            while !drills.step(&geometry, 4096, &mut found) {}
        }
        let wanted = |kind: Kind| Limit::found_by(kind).filter(|limit| get(*limit).is_some());
        for (key, violation) in found.listed {
            if let Some(limit) = wanted(key.0) {
                outcome.push(limit, violation.message, Some(violation.at), violation.items);
            } else {
                for &limit in Limit::left_open_by(key.0) {
                    outcome.leave_open(limit, &violation.message);
                }
            }
        }
        // The findings above are capped together; the counts are not.
        let mut counted = BTreeMap::<Limit, usize>::new();
        for (&kind, &count) in &found.counts {
            if let Some(limit) = wanted(kind) {
                *counted.entry(limit).or_default() += count;
            }
            for &limit in Limit::left_open_by(kind) {
                outcome.leave_open(limit, "The board could not be measured completely. Run the design check for the details.");
            }
        }
        outcome.counts.extend(counted);
    }

    /// Leave the ring limit open for a plated hole without copper on any layer, which the ring pass
    /// cannot measure.
    fn find_unmeasured_rings(self, outcome: &mut Outcome) {
        for footprint in self.footprints() {
            let id = footprint.id;
            for pad in footprint.pads.into_iter().filter(|pad| pad.drill_nm.is_some() || pad.plated_slot.is_some()) {
                let item = format!("{id}:{}", pad.number);
                // A layer whose copper is left out still has a land for its barrel, without a ring.
                let measured = |land: crate::board::track::Land| land.plated_slot.is_some() || land.circular_ring_nm().is_some();
                if !crate::board::track::split_lands(&id, pad).any(measured) {
                    outcome.leave_open(Limit::AnnularRing, &format!("The copper around the hole of {item} is not known."));
                }
            }
        }
    }

    /// Every via, round hole and slot: what it is, its finished size, whether it is plated, and
    /// its place and name.
    fn finished_holes(self) -> Vec<Hole> {
        let mut holes: Vec<_> =
            self.vias().iter().map(|via| Hole { what: "Via hole", size: via.drill_nm, plated: true, at: via.at, item: via.id.to_string() }).collect();
        for footprint in self.footprints() {
            let id = &footprint.id;
            for pad in &footprint.pads {
                let item = format!("{id}:{}", pad.number);
                if let Some(slot) = pad.plated_slot {
                    holes.push(Hole { what: "Plated slot", size: slot.width_nm(), plated: true, at: pad.center, item });
                } else if let Some(size) = pad.drill_nm.filter(|drill| *drill > 0) {
                    holes.push(Hole { what: "Plated hole", size, plated: true, at: pad.center, item });
                }
            }
            for (index, hole) in footprint.non_plated_holes.iter().enumerate() {
                let item = format!("{id}:npth:{}", index + 1);
                holes.push(Hole { what: "Non-plated hole", size: hole.diameter_nm, plated: false, at: hole.center, item });
            }
            for (index, slot) in footprint.mechanical_slots.iter().enumerate() {
                let [a, b] = slot.cap_centres();
                let item = format!("{id}:np_slot:{}", index + 1);
                holes.push(Hole { what: "Non-plated slot", size: slot.width_nm(), plated: false, at: midpoint(a, b), item });
            }
        }
        holes
    }

    /// Compare every hole and slot, and every via's land, with the profile's hole limits. The
    /// board stores finished sizes. A tool is never smaller than its finished hole, and equals it
    /// without plating, so only a plated hole below the tool limit is left for the fabricator.
    fn check_hole_limits(self, get: impl Fn(Limit) -> Option<i64>, outcome: &mut Outcome) {
        let holes = self.finished_holes();
        for (limit, plated) in [(Limit::PlatedHole, true), (Limit::UnplatedHole, false), (Limit::UnplatedTool, false)] {
            let Some(least) = get(limit) else { continue };
            for hole in holes.iter().filter(|hole| hole.plated == plated && hole.size < least) {
                outcome.push(limit, below(hole.what, hole.size, least), Some(hole.at), vec![hole.item.clone()]);
            }
        }
        if let Some(least) = get(Limit::PlatedTool) {
            leave_tools_open(Limit::PlatedTool, least, holes.iter().filter(|hole| hole.plated).map(|hole| hole.size), outcome);
        }
        if let Some(least) = get(Limit::ViaLand) {
            for via in self.vias().iter().filter(|via| via.diameter_nm < least) {
                outcome.push(Limit::ViaLand, below("Via diameter", via.diameter_nm, least), Some(via.at), vec![via.id.to_string()]);
            }
        }
    }

    /// Compare the vias that go through the whole board with the profile's through via limits. The
    /// aspect ratio uses the finished hole, which is never larger than the drill.
    fn check_through_vias(self, through: &ThroughViaCapability, outcome: &mut Outcome) {
        let vias = || self.vias().iter().filter(|via| via.span.is_none());
        if !through.supported {
            for via in vias() {
                let message = "Through vias are not supported by this profile".to_owned();
                outcome.push(Limit::ThroughVias, message, Some(via.at), vec![via.id.to_string()]);
            }
            return;
        }
        if let Some(least) = through.min_drill_nm {
            leave_tools_open(Limit::ThroughTool, least, vias().map(|via| via.drill_nm), outcome);
        }
        let thickness = self.setup().and_then(|setup| setup.stackup().finished_thickness_nm);
        let ratio = through.max_aspect_ratio.as_deref().and_then(|ratio| ratio.parse::<f64>().ok());
        if ratio.is_some() && thickness.is_none() && vias().next().is_some() {
            outcome.leave_open(Limit::ThroughAspect, "Board Setup has no finished board thickness.");
        }
        for via in vias() {
            let mut push = |limit, message| outcome.push(limit, message, Some(via.at), vec![via.id.to_string()]);
            for (limit, what, size, least) in [
                (Limit::ThroughHole, "Via hole", via.drill_nm, through.min_finished_hole_nm),
                (Limit::ThroughLand, "Via diameter", via.diameter_nm, through.min_land_diameter_nm),
                (Limit::ThroughRing, "Via annular ring", (via.diameter_nm - via.drill_nm) / 2, through.min_annular_ring_nm),
            ] {
                if let Some(least) = least.filter(|least| size < *least) {
                    push(limit, below(what, size, least));
                }
            }
            if let (Some(most), Some(thickness)) = (ratio, thickness) {
                let found = thickness as f64 / via.drill_nm as f64;
                // A ratio that equals the limit passes whatever its last binary digit.
                if found > most * (1. + 1e-12) {
                    push(Limit::ThroughAspect, format!("Via aspect ratio is {found:.2}:1, above the {most}:1 maximum"));
                }
            }
        }
    }

    /// Compare the blind and buried vias with the profile's limits for them. A span that the profile
    /// offers for microvias only stays open, since a via does not say how its hole is made. So does a
    /// board with such vias when the profile does not mention them.
    fn check_spanned_vias(self, capabilities: Option<&ViaCapabilities>, outcome: &mut Outcome) {
        let vias = || self.vias().iter().filter_map(|via| Some((via, via.span.as_ref()?)));
        if vias().next().is_none() {
            return;
        }
        let Some(blind) = capabilities.and_then(|vias| vias.blind_buried.as_ref()) else {
            outcome.leave_open(Limit::BlindVias, "The board has blind or buried vias, and the profile does not say whether they are supported.");
            return;
        };
        let stack: Vec<Uuid> = self.setup().map(|setup| setup.copper_stack().map(|copper| copper.layer).collect()).unwrap_or_default();
        let index = |layer: Uuid| stack.iter().position(|other| *other == layer).map(|index| index + 1);
        let micro = capabilities.and_then(|vias| vias.microvia.as_ref()).map_or(&[][..], |microvia| &microvia.permitted_spans);
        for (via, span) in vias() {
            let ends = (index(span.start()), index(span.end()));
            let offers = |spans: &[ViaLayerSpan]| {
                spans.iter().any(|span| (Some(usize::from(span.start_copper_index)), Some(usize::from(span.end_copper_index))) == ends)
            };
            if !offers(&blind.permitted_spans) && offers(micro) {
                for limit in [Limit::BlindVias, Limit::BlindSpans, Limit::BlindHole, Limit::BlindLand, Limit::BlindRing] {
                    outcome.leave_open(limit, "Vias between layers the profile offers for microvias only are not compared.");
                }
                continue;
            }
            let mut push = |limit, message| outcome.push(limit, message, Some(via.at), vec![via.id.to_string()]);
            if !blind.supported {
                push(Limit::BlindVias, "Blind and buried vias are not supported by this profile".to_owned());
                continue;
            }
            if let ((Some(start), Some(end)), false) = (ends, offers(&blind.permitted_spans)) {
                push(Limit::BlindSpans, format!("Vias between copper layers {start} and {end} are not offered by this profile"));
            }
            for (limit, what, size, least) in [
                (Limit::BlindHole, "Via hole", via.drill_nm, blind.min_finished_hole_nm),
                (Limit::BlindLand, "Via diameter", via.diameter_nm, blind.min_land_diameter_nm),
                (Limit::BlindRing, "Via annular ring", (via.diameter_nm - via.drill_nm) / 2, blind.min_annular_ring_nm),
            ] {
                if let Some(least) = least.filter(|least| size < *least) {
                    push(limit, below(what, size, least));
                }
            }
        }
        if let Some(least) = blind.min_drill_nm {
            leave_tools_open(Limit::BlindTool, least, vias().map(|(via, _)| via.drill_nm), outcome);
        }
        outcome.leave_open(Limit::BlindAspect, "The depth of blind and buried vias is not measured.");
    }

    /// Compare the copper layer count and finished thickness with the stackups on offer. Their
    /// materials and layer thicknesses are not compared.
    fn check_offered_stackups(self, offered: &[OfferedStackup], outcome: &mut Outcome) {
        if offered.is_empty() {
            return;
        }
        let Some(setup) = self.setup() else {
            outcome.leave_open(Limit::Stackup, "The board has no board setup.");
            return;
        };
        let layers = setup.copper_stack().count();
        let alike: Vec<_> = offered.iter().filter(|offer| offer.setup.copper_stack().count() == layers).collect();
        if alike.is_empty() {
            outcome.push(Limit::Stackup, format!("No offered stackup has {layers} copper layers"), None, Vec::new());
            return;
        }
        let bounds = |offer: &&OfferedStackup| (offer.min_finished_thickness_nm, offer.max_finished_thickness_nm);
        if alike.iter().any(|offer| bounds(offer) == (None, None)) {
            return;
        }
        let Some(thickness) = setup.stackup().finished_thickness_nm else {
            outcome.leave_open(Limit::Stackup, "Board Setup has no finished board thickness.");
            return;
        };
        let fits =
            |(least, most): (Option<i64>, Option<i64>)| least.is_none_or(|least| thickness >= least) && most.is_none_or(|most| thickness <= most);
        if !alike.iter().map(bounds).any(fits) {
            let message = format!("No offered stackup with {layers} copper layers can be {} thick", mm(thickness as f64));
            outcome.push(Limit::Stackup, message, None, Vec::new());
        }
    }
}

/// One finished hole or slot of the board; a slot's size is its width.
struct Hole {
    what: &'static str,
    size: i64,
    plated: bool,
    at: Point,
    item: String,
}

/// The message of a size under its minimum.
fn below(what: &str, size: i64, least: i64) -> String {
    format!("{what} is {}, below the {} minimum", mm(size as f64), mm(least as f64))
}

/// Leave a tool limit for the fabricator when a finished plated hole is below it: the drill is
/// larger than the hole by an allowance the board does not know.
fn leave_tools_open(limit: Limit, least: i64, sizes: impl Iterator<Item = i64>, outcome: &mut Outcome) {
    let smaller = sizes.filter(|size| *size < least).count();
    if smaller > 0 {
        let holes = if smaller == 1 { "1 plated hole has".to_owned() } else { format!("{smaller} plated holes have") };
        outcome.leave_open(limit, &format!("{holes} a finished size below this. The drill size depends on the fabricator's plating allowance."));
    }
}

/// Read a profile a command client gives. Refuses what [`FabricationProfile::decode`] refuses.
pub(crate) fn profile(value: &Value) -> Result<FabricationProfile, String> {
    FabricationProfile::decode(&serde_json::to_vec(value).map_err(|error| error.to_string())?)
}

/// Describe the profile for command clients; the decoder checks the rest of the document.
pub(crate) fn profile_schema() -> Value {
    json!({"type":"object","required":["format","id","revision","name","version_date","provenance","units","constraints"],
        "description":format!("A complete {} document", crate::board::fabrication_profile::CURRENT_FORMAT)})
}

impl Session {
    /// Answer [`CHECK_CAPABILITY`] for the addressed board and the given `profile`. Edits nothing.
    ///
    /// # Errors
    ///
    /// Fails when no project is open, the board is unknown or the profile is not valid.
    pub(crate) fn capability_report(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let profile = profile(&params["profile"]).map_err(|error| CommandError::InvalidParams(format!("profile: {error}")))?;
        Ok(json!({"revision":self.revision(),"capability_check":view.check_capability(&profile)}))
    }
}

#[cfg(test)]
mod tests;
