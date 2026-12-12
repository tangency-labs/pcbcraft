//! Required test points per net: an opt-in, request-local part of `pcb.check_design`.
//!
//! A request names the test purpose (assembly or fabrication), a default count and optional
//! per-net counts. Each net with at least one placed pad is listed when fewer of its pads and
//! vias are usable test points than it requires. A pad or via is usable when it carries a mark
//! for the requested purpose and at least one marked face is open in the solder mask, as the
//! fabrication package plots it. A marked object with no open marked face is covered. Without a
//! requirement nothing here runs and reports are unchanged.
use super::{BoardView, Findings, Kind, Point, ShortNet, Violation};
use crate::{
    CommandError,
    board::{
        fabrication::aperture_copper_faces,
        setup::Side,
        test_points::{Flags, Purpose, Sides},
        track::Land,
    },
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

/// Largest accepted count, default or per net.
pub const MAX_REQUIRED: u32 = 1000;

/// A validated request-local test-point requirement, echoed in the report that used it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Requirement {
    purpose: Purpose,
    default: u32,
    /// Counts by net display name; a name applies to every net shown with it.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    nets: BTreeMap<String, u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    purpose: Purpose,
    #[serde(default = "one")]
    default: u32,
    #[serde(default)]
    nets: BTreeMap<String, u32>,
}

/// The issue's per-net default once a requirement is given.
fn one() -> u32 {
    1
}

/// JSON schema of the `test_points` parameter of `pcb.check_design`.
pub(crate) fn schema() -> Value {
    let count = serde_json::json!({"type":"integer","minimum":0,"maximum":MAX_REQUIRED});
    serde_json::json!({
        "type":"object",
        "properties":{
            "purpose":{"type":"string","enum":["assembly","fabrication"]},
            "default":count,
            "nets":{"type":"object","additionalProperties":count}
        },
        "required":["purpose"],
        "additionalProperties":false
    })
}

impl Requirement {
    /// Parse the `test_points` parameter: an object with a `purpose`, an optional `default`
    /// (1 when omitted) and optional `nets` counts, each from 0 to [`MAX_REQUIRED`].
    ///
    /// # Errors
    /// `InvalidParams` for anything else, including null, arrays and unknown fields.
    pub(crate) fn parse(value: &Value) -> Result<Self, CommandError> {
        let invalid = |detail: String| CommandError::InvalidParams(format!("test_points {detail}"));
        if !value.is_object() {
            return Err(invalid("must be an object with a purpose".into()));
        }
        // Serde also reads a unit variant from a one-key object; the schema allows only strings.
        if value.get("purpose").is_some_and(|purpose| !purpose.is_string()) {
            return Err(invalid("purpose must be assembly or fabrication".into()));
        }
        let raw: Raw = serde_json::from_value(value.clone()).map_err(|error| invalid(error.to_string()))?;
        if raw.default > MAX_REQUIRED || raw.nets.values().any(|count| *count > MAX_REQUIRED) {
            return Err(invalid(format!("counts must be from 0 to {MAX_REQUIRED}")));
        }
        Ok(Self { purpose: raw.purpose, default: raw.default, nets: raw.nets })
    }

    /// Refuse a per-net count whose name matches no net shown on a placed pad of this board.
    ///
    /// # Errors
    /// `InvalidParams` naming the first unknown net.
    pub(crate) fn check_names(&self, view: BoardView<'_>) -> Result<(), CommandError> {
        if self.nets.is_empty() {
            return Ok(());
        }
        let known: BTreeSet<String> = view.footprints().flat_map(|footprint| footprint.pads).filter_map(|pad| pad.net).collect();
        match self.nets.keys().find(|name| !known.contains(*name)) {
            Some(name) => Err(CommandError::InvalidParams(format!("test_points names no net {name} on this board"))),
            None => Ok(()),
        }
    }

    /// This purpose's marked faces, if any.
    fn sides(&self, flags: Flags) -> Option<Sides> {
        match self.purpose {
            Purpose::Assembly => flags.assembly,
            Purpose::Fabrication => flags.fabrication,
        }
    }

    /// The purpose as the request spells it: `assembly` or `fabrication`.
    fn purpose_name(&self) -> &'static str {
        match self.purpose {
            Purpose::Assembly => "assembly",
            Purpose::Fabrication => "fabrication",
        }
    }
}

/// The faces a mark selects.
fn faces(sides: Sides) -> &'static [Side] {
    match sides {
        Sides::Top => &[Side::Front],
        Sides::Bottom => &[Side::Back],
        Sides::Both => &[Side::Front, Side::Back],
    }
}

/// One net's first pad and the marked objects found on it.
struct Net {
    name: String,
    at: Point,
    /// The pad at `at`, listed when the net has no marked object so locate still finds it.
    first: String,
    /// Marked pads and vias only, so the finding and its paging key stay small on large nets.
    items: BTreeSet<String>,
    usable: usize,
    covered: usize,
}

impl Net {
    /// Count one marked object, usable when `open`, otherwise covered.
    fn mark(&mut self, item: String, open: bool) {
        if open {
            self.usable += 1;
        } else {
            self.covered += 1;
        }
        self.items.insert(item);
    }
}

impl BoardView<'_> {
    /// List every net with placed pads that has fewer usable test points than `requirement`
    /// asks for. Pad nets are their accepted memberships; a marked via joins the net of a pad
    /// in its copper island (`members` over `lands`, tracks then vias) and is otherwise
    /// ignored. Each finding names the net and lists its marked pads and vias, or its first
    /// pad when none is marked. Does nothing without a requirement.
    pub(super) fn check_test_points(self, lands: &[Land], members: &[Vec<usize>], requirement: Option<&Requirement>, found: &mut Findings) {
        let Some(requirement) = requirement else { return };
        let copper = self.setup().map_or([None; 2], aperture_copper_faces);
        let mut nets: BTreeMap<usize, Net> = BTreeMap::new();
        for footprint in self.footprints() {
            let marks = self.placement(&footprint.id).map(|placement| &placement.test_points);
            let mut seen = BTreeSet::new();
            for pad in &footprint.pads {
                let (Some(membership), Some(name)) = (pad.net_membership, pad.net.as_ref()) else { continue };
                let item = format!("{}:{}", footprint.id, pad.number);
                let net = nets.entry(membership).or_insert_with(|| Net {
                    name: name.clone(),
                    at: pad.center,
                    first: item.clone(),
                    items: BTreeSet::new(),
                    usable: 0,
                    covered: 0,
                });
                let sides = marks.and_then(|marks| marks.get(pad.number.as_str()).copied()).and_then(|flags| requirement.sides(flags));
                if let Some(sides) = sides
                    && seen.insert(pad.number.clone())
                {
                    let open = faces(sides).iter().any(|side| pad.solder_mask_opening(*side, copper[usize::from(*side == Side::Back)]).is_some());
                    net.mark(item, open);
                }
            }
        }
        let first_via = lands.len() + self.tracks().len();
        let marked_vias: Vec<(usize, Sides)> =
            self.vias().iter().enumerate().filter_map(|(index, via)| Some((index, requirement.sides(via.test_points)?))).collect();
        if !marked_vias.is_empty() {
            let mut island_net: BTreeMap<usize, usize> = BTreeMap::new();
            for island in members {
                let Some(net) = island.iter().find_map(|node| lands.get(*node).and_then(|land| land.role_membership)) else { continue };
                for node in island.iter().filter(|node| **node >= first_via) {
                    island_net.insert(*node - first_via, net);
                }
            }
            for (index, sides) in marked_vias {
                let (Some(via), Some(net)) = (self.vias().get(index), island_net.get(&index).and_then(|net| nets.get_mut(net))) else { continue };
                let open =
                    faces(sides).iter().any(|side| self.via_protection(via).is_some_and(|protection| protection.opens_mask(*side == Side::Back)));
                net.mark(via.id.to_string(), open);
            }
        }
        let purpose = requirement.purpose_name();
        for (membership, net) in nets {
            let required = requirement.nets.get(&net.name).copied().unwrap_or(requirement.default) as usize;
            if net.usable >= required {
                continue;
            }
            let reason = if net.covered > 0 {
                "some marked pads or vias are covered by solder mask on every marked face".to_owned()
            } else if net.usable == 0 {
                format!("no pad or via is marked for {purpose} test")
            } else {
                format!("mark more pads or vias for {purpose} test")
            };
            found.push(Violation {
                kind: Kind::TestPointCoverage,
                message: format!("Net {} has {} of {required} required {purpose} test points: {reason}.", net.name, net.usable),
                at: net.at,
                items: if net.items.is_empty() { vec![net.first] } else { net.items.into_iter().collect() },
                nets: vec![ShortNet { net: membership, name: net.name, terminals: Vec::new() }],
            });
        }
    }
}
