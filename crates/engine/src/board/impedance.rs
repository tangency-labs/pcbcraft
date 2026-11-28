//! Board-owned impedance targets, declared layer dimensions and reference mappings. No solver or verification.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use uuid::Uuid;

use super::setup::{BoardSetup, Stratum};
use crate::{CommandError, Project, Session, nets};

/// Replace the board's impedance profile catalog, optionally as a dry run.
pub const SET: &str = "pcb.set_impedance_profiles";
const MAX_PROFILES: usize = 64;
const MAX_LAYERS: usize = 64;
const MAX_NAME: usize = 80;
const MAX_DIMENSION_NM: u32 = 100_000_000;

/// Which electrical target the profile represents. Neither variant implies qualification.
#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    SingleEnded,
    Differential,
}

impl<'de> Deserialize<'de> for Mode {
    /// Accept only the documented string forms, not externally tagged objects.
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match String::deserialize(deserializer)?.as_str() {
            "single_ended" => Ok(Self::SingleEnded),
            "differential" => Ok(Self::Differential),
            value => Err(serde::de::Error::unknown_variant(value, &["single_ended", "differential"])),
        }
    }
}

/// Nominal target and symmetric tolerance in integer milliohms, independent of geometry.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Target {
    pub mode: Mode,
    pub nominal_milliohm: u32,
    pub tolerance_milliohm: u32,
}

/// Declared trace geometry in integer nanometers, not a calculated impedance result.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Dimensions {
    pub width_nm: u32,
    #[serde(default, deserialize_with = "crate::persistence::present", skip_serializing_if = "Option::is_none")]
    pub gap_nm: Option<u32>,
}

/// One signal copper layer and at most one declared reference copper layer on each side.
/// Each reference may also name the persistent net expected on it. The binding uses the
/// net's UUID, never its display name, so renaming that net does not change the mapping.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Layer {
    pub signal: Uuid,
    #[serde(default, deserialize_with = "crate::persistence::present", skip_serializing_if = "Option::is_none")]
    pub reference_above: Option<Uuid>,
    #[serde(default, deserialize_with = "crate::persistence::present", skip_serializing_if = "Option::is_none")]
    pub reference_above_net: Option<Uuid>,
    #[serde(default, deserialize_with = "crate::persistence::present", skip_serializing_if = "Option::is_none")]
    pub reference_below: Option<Uuid>,
    #[serde(default, deserialize_with = "crate::persistence::present", skip_serializing_if = "Option::is_none")]
    pub reference_below_net: Option<Uuid>,
    #[serde(default, deserialize_with = "crate::persistence::present", skip_serializing_if = "Option::is_none")]
    pub dimensions: Option<Dimensions>,
}

/// A versioned board record. The only supported status is target-only: no dimensions,
/// declared references or nominal target certify electrical behavior.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Profile {
    pub id: Uuid,
    pub name: String,
    pub target: Target,
    pub layers: Vec<Layer>,
}

/// Publish the shape and static bounds; cross-field and stack ordering checks use `validate`.
pub(crate) fn schema() -> Value {
    let uuid = json!({"type":"string","format":"uuid"});
    let dimension = json!({"type":"integer","minimum":1,"maximum":MAX_DIMENSION_NM});
    json!({"type":"array", "maxItems":MAX_PROFILES, "items":{
        "type":"object", "additionalProperties":false, "required":["id","name","target","layers"], "properties":{
            "id":uuid, "name":{"type":"string","minLength":1,"maxLength":MAX_NAME},
            "target":{"type":"object","additionalProperties":false,"required":["mode","nominal_milliohm","tolerance_milliohm"],"properties":{
                "mode":{"type":"string","enum":["single_ended","differential"]},
                "nominal_milliohm":{"type":"integer","minimum":1,"maximum":u32::MAX},
                "tolerance_milliohm":{"type":"integer","minimum":0,"maximum":u32::MAX}
            }},
            "layers":{"type":"array","maxItems":MAX_LAYERS,"items":{
                "type":"object","additionalProperties":false,"required":["signal"],"properties":{
                    "signal":uuid,"reference_above":uuid,"reference_above_net":uuid,"reference_below":uuid,"reference_below_net":uuid,
                    "dimensions":{"type":"object","additionalProperties":false,"required":["width_nm"],"properties":{"width_nm":dimension,"gap_nm":dimension}}
                }
            }}
        }
    }})
}

/// Refuse ambiguous or dangling records and invalid geometry against the current physical stack.
/// Empty catalogs are valid without setup. A profile may retain just its target; reference coverage
/// and whether the declared geometry reaches that target are intentionally not evaluated here.
pub(crate) fn validate(profiles: &[Profile], setup: Option<&BoardSetup>) -> Result<(), String> {
    if profiles.is_empty() {
        return Ok(());
    }
    if profiles.len() > MAX_PROFILES {
        return Err(format!("impedance profiles exceed the limit of {MAX_PROFILES}"));
    }
    let stack = &setup.ok_or("impedance profiles require board setup")?.stackup().strata;
    let copper: BTreeMap<_, _> = stack
        .iter()
        .enumerate()
        .filter_map(|(i, stratum)| match stratum {
            Stratum::Copper { layer, .. } => Some((*layer, i)),
            Stratum::Dielectric { .. } => None,
        })
        .collect();
    let mut ids = BTreeSet::new();
    let mut names = BTreeSet::new();
    for profile in profiles {
        if profile.id.is_nil() || !ids.insert(profile.id) {
            return Err("impedance profile IDs must be non-nil and unique".into());
        }
        let name = &profile.name;
        if name.is_empty()
            || name.trim() != name
            || name.chars().count() > MAX_NAME
            || name.chars().any(char::is_control)
            || !names.insert(name.to_lowercase())
        {
            return Err(format!("impedance profile names must be unique, with 1 to {MAX_NAME} characters and no padding or controls"));
        }
        let target = &profile.target;
        if target.tolerance_milliohm >= target.nominal_milliohm || target.nominal_milliohm.checked_add(target.tolerance_milliohm).is_none() {
            return Err(format!("impedance profile {name}: target and tolerance must give a positive, representable range"));
        }
        if profile.layers.len() > MAX_LAYERS {
            return Err(format!("impedance profile {name}: too many signal layers"));
        }
        let mut signals = BTreeSet::new();
        for row in &profile.layers {
            let index = copper.get(&row.signal).ok_or_else(|| format!("impedance profile {name}: signal layer must be copper on this board"))?;
            if !signals.insert(row.signal) {
                return Err(format!("impedance profile {name}: duplicate signal layer"));
            }
            if row.reference_above.is_some_and(|id| copper.get(&id).is_none_or(|position| position >= index))
                || row.reference_below.is_some_and(|id| copper.get(&id).is_none_or(|position| position <= index))
            {
                return Err(format!("impedance profile {name}: references must be copper above or below the signal layer as declared"));
            }
            if [(row.reference_above, row.reference_above_net), (row.reference_below, row.reference_below_net)]
                .into_iter()
                .any(|(layer, net)| net.is_some_and(|id| id.is_nil() || layer.is_none()))
            {
                return Err(format!("impedance profile {name}: a reference net needs a non-nil UUID and a reference layer on the same side"));
            }
            if let Some(dimensions) = &row.dimensions
                && (!(1..=MAX_DIMENSION_NM).contains(&dimensions.width_nm)
                    || match (target.mode, dimensions.gap_nm) {
                        (Mode::SingleEnded, None) => false,
                        (Mode::Differential, Some(gap)) => !(1..=MAX_DIMENSION_NM).contains(&gap),
                        _ => true,
                    })
            {
                return Err(format!("impedance profile {name}: dimensions need a bounded positive width and a gap only for a differential pair"));
            }
        }
    }
    Ok(())
}

/// Whether any layer row binds a reference net; only such catalogs need the reference-net board header.
pub(crate) fn has_reference_nets(profiles: &[Profile]) -> bool {
    profiles.iter().flat_map(|profile| &profile.layers).any(|row| row.reference_above_net.is_some() || row.reference_below_net.is_some())
}

/// Each bound reference net, with its profile name and the identity of its layer row and side.
fn reference_nets(profiles: &[Profile]) -> impl Iterator<Item = (&str, (Uuid, Uuid, bool), Uuid)> {
    profiles.iter().flat_map(|profile| {
        profile.layers.iter().flat_map(move |row| {
            [(true, row.reference_above_net), (false, row.reference_below_net)]
                .into_iter()
                .filter_map(move |(above, net)| net.map(|net| (profile.name.as_str(), (profile.id, row.signal, above), net)))
        })
    })
}

/// Require every bound reference net to be an identity in the project's net registry. Retired
/// identities stay valid here, so deleting the plane's last label never makes a saved board
/// unreadable; whether the net is still present on copper is not evaluated.
pub(crate) fn validate_nets(profiles: &[Profile], registry: &nets::Registry) -> Result<(), String> {
    for (name, _, net) in reference_nets(profiles) {
        if registry.records.binary_search_by_key(&net, |record| record.id).is_err() {
            return Err(format!("impedance profile {name}: reference nets must be persistent nets in this project"));
        }
    }
    Ok(())
}

/// Validate once, then put profiles and layer rows in stable identity order for no-op comparisons and saves.
pub(crate) fn canonicalize(profiles: &mut [Profile], setup: Option<&BoardSetup>) -> Result<(), String> {
    validate(profiles, setup)?;
    for profile in profiles.iter_mut() {
        profile.layers.sort_by_key(|layer| layer.signal);
    }
    profiles.sort_by_key(|profile| profile.id);
    Ok(())
}

impl Session {
    /// Build the same revision-checked and size-checked candidate for dry run and apply.
    /// No-op replacement does not advance revision or clear redo.
    pub(crate) fn impedance_profile_candidate(&self, params: &Value) -> Result<Option<(Project, u64)>, CommandError> {
        self.check_revision(params)?;
        let project = self.open_project()?;
        let value = &params["profiles"];
        if value.as_array().is_none_or(|rows| rows.len() > MAX_PROFILES) {
            return Err(CommandError::InvalidParams(format!("profiles must be an array with no more than {MAX_PROFILES} entries")));
        }
        let mut profiles = Vec::<Profile>::deserialize(value).map_err(|error| CommandError::InvalidParams(error.to_string()))?;
        canonicalize(&mut profiles, project.board.setup.as_ref()).map_err(CommandError::InvalidParams)?;
        if profiles == project.board.impedance_profiles {
            return Ok(None);
        }
        validate_nets(&profiles, &project.net_registry).map_err(CommandError::InvalidParams)?;
        // A binding kept from the current catalog may name a retired net; a new one must name a current net.
        let kept: BTreeSet<_> = reference_nets(&project.board.impedance_profiles).map(|(_, side, net)| (side, net)).collect();
        for (name, side, net) in reference_nets(&profiles) {
            if !kept.contains(&(side, net)) && project.net_registry.record(net).is_none_or(|record| !matches!(record.state, nets::State::Active {})) {
                return Err(CommandError::InvalidParams(format!("impedance profile {name}: a new reference net binding must name a current net")));
            }
        }
        let mut project = project.clone();
        std::sync::Arc::make_mut(&mut project.board).impedance_profiles = profiles;
        self.prepare_change(project).map(Some)
    }

    /// Publish one atomic profile catalog edit. A dry run validates without changing the session.
    pub(crate) fn set_impedance_profiles(&mut self, params: &Value) -> Result<(), CommandError> {
        if let Some((project, highest)) = self.impedance_profile_candidate(params)?
            && params["dry_run"].as_bool() != Some(true)
        {
            self.publish_prepared_change(project, highest);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
