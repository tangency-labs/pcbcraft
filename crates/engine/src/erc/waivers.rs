//! ERC findings a designer has reviewed and accepted, saved with the project.
//!
//! A waiver names one finding by its key and keeps a fingerprint of the circuit behind it: the pins
//! on its net, a pin's type, the names of a net, or the voltages that were compared. While the fingerprint matches, the
//! finding is listed as waived and does not count. When the circuit changes, the finding counts
//! again and the waiver is reported as stale. Rules apply waivers before they cut their lists, so
//! a waiver also works for a finding beyond the detailed list.

use crate::{CommandError, Project, Session, buses, no_connect, schematic::Connectivity};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use uuid::Uuid;

/// Accept one finding of the electrical rules check with a reason.
pub const WAIVE: &str = "schematic.waive_erc_finding";
/// Remove one waiver, so its finding counts again.
pub const REMOVE: &str = "schematic.remove_erc_waiver";

/// Most waivers one project can hold.
pub const MAX_WAIVERS: usize = 1_000;
/// Longest reason, in characters.
pub const MAX_REASON: usize = 500;
/// Longest finding key, in bytes.
pub(super) const MAX_KEY_LEN: usize = 256;
/// Hexadecimal digits of a fingerprint.
const FINGERPRINT_LEN: usize = 32;

/// The identity of one finding. Bus findings are only unique on their sheet, so they name it too.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FindingId {
    /// The finding's `key`, as reports list it.
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sheet: Option<Uuid>,
}

impl FindingId {
    fn names(&self, key: &str, sheet: Option<Uuid>) -> bool {
        self.key == key && self.sheet == sheet
    }

    /// Whether the fields are in range. The finding itself may be gone.
    fn valid(&self) -> bool {
        !self.key.is_empty() && self.key.len() <= MAX_KEY_LEN && !self.key.chars().any(char::is_control) && self.sheet.is_none_or(|id| !id.is_nil())
    }
}

/// One accepted finding and why it was accepted.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Waiver {
    pub finding: FindingId,
    /// Fingerprint of the circuit behind the finding when it was accepted.
    pub circuit: String,
    pub reason: String,
}

/// Why a waiver does not apply to the current project.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stale {
    /// The circuit behind the finding changed, so the finding counts again.
    Changed,
    /// The check no longer has this finding.
    NotFound,
}

/// A waiver that does not apply, and why.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct StaleWaiver {
    pub status: Stale,
    pub waiver: Waiver,
}

/// A finding of any rule, in the shape of that rule's own list.
#[derive(Clone, Debug, Serialize)]
#[serde(untagged)]
pub enum Finding {
    Pin(no_connect::Finding),
    WireEnd(no_connect::WireFinding),
    Bus(buses::Finding),
    HierarchyPairing(super::hierarchy_pairing::Finding),
    UndrivenInput(super::undriven_input::Finding),
    MultiplyDriven(super::multiply_driven::Finding),
    PinConflict(super::pin_conflict::Finding),
    VoltageRating(super::voltage_rating::Finding),
    /// A reversed polarized capacitor finding.
    CapacitorPolarity(super::capacitor_polarity::Finding),
    MultipleNetNames(super::multiple_net_names::Finding),
    /// A net with open-collector or open-emitter pins that lacks a pull resistor or other drive.
    MissingPull(super::missing_pull::Finding),
    /// A single-pin net (`single_pin_net`) or strict-only passive-only net (`passive_only_net`) finding.
    NetPopulation(super::net_population::Finding),
    /// A case-only or local/global label conflict.
    LabelNames(super::label_names::Finding),
    /// A power rail current budget finding (`power_budget`).
    PowerBudget(super::power_budget::Finding),
    /// A consumer supply input-voltage range or UVLO finding (`supply_range`).
    SupplyRange(super::supply_range::Finding),
}

impl From<super::undriven_input::Finding> for Finding {
    fn from(finding: super::undriven_input::Finding) -> Self {
        Self::UndrivenInput(finding)
    }
}

impl From<super::multiply_driven::Finding> for Finding {
    fn from(finding: super::multiply_driven::Finding) -> Self {
        Self::MultiplyDriven(finding)
    }
}

impl From<super::missing_pull::Finding> for Finding {
    fn from(finding: super::missing_pull::Finding) -> Self {
        Self::MissingPull(finding)
    }
}

impl From<super::net_population::Finding> for Finding {
    fn from(finding: super::net_population::Finding) -> Self {
        Self::NetPopulation(finding)
    }
}

/// A finding that does not count, with the reason.
#[derive(Clone, Debug, Serialize)]
pub struct Waived {
    /// The address that removes the waiver again.
    pub id: FindingId,
    pub reason: String,
    pub finding: Finding,
}

/// Applies the project's waivers while the rules produce their findings.
#[derive(Default)]
pub(crate) struct Screen<'a> {
    /// Waivers without their finding so far, and whether it was seen with another circuit.
    open: Vec<(&'a Waiver, bool)>,
    waived: Vec<Waived>,
    /// Record the circuit of this finding.
    probe: Option<&'a FindingId>,
    circuit: Option<String>,
}

impl<'a> Screen<'a> {
    pub(crate) fn new(waivers: impl IntoIterator<Item = &'a Waiver>) -> Self {
        Self { open: waivers.into_iter().map(|waiver| (waiver, false)).collect(), ..Self::default() }
    }

    /// Whether a waiver without its finding so far, or a finding to record, is left to look for.
    /// Otherwise [`Self::covers`] is false for every finding, and a rule can skip working out keys.
    pub(crate) fn watches(&self) -> bool {
        self.probe.is_some() || !self.open.is_empty()
    }

    /// Whether a waiver covers this finding, so it must not be counted. `circuit` describes what
    /// the finding depends on. It and `finding` are only worked out for a finding that a waiver
    /// names.
    pub(crate) fn covers(
        &mut self,
        key: &str,
        sheet: Option<Uuid>,
        circuit: impl FnOnce() -> Vec<String>,
        finding: impl FnOnce() -> Finding,
    ) -> bool {
        let probed = self.probe.is_some_and(|id| id.names(key, sheet));
        let named = self.open.iter().position(|(waiver, _)| waiver.finding.names(key, sheet));
        if !probed && named.is_none() {
            return false;
        }
        let circuit = fingerprint(&circuit());
        let mut covered = false;
        if let Some(index) = named {
            if self.open[index].0.circuit == circuit {
                let (waiver, _) = self.open.remove(index);
                self.waived.push(Waived { id: waiver.finding.clone(), reason: waiver.reason.clone(), finding: finding() });
                covered = true;
            } else {
                self.open[index].1 = true;
            }
        }
        if probed {
            self.circuit = Some(circuit);
        }
        covered
    }

    /// Leave out a waiver whose finding this run's options do not report, while its circuit is
    /// unchanged. The waiver stays saved and is neither used nor stale.
    pub(crate) fn set_aside(&mut self, key: &str, circuit: impl FnOnce() -> Vec<String>) {
        if let Some(index) = self.open.iter().position(|(waiver, _)| waiver.finding.names(key, None))
            && self.open[index].0.circuit == fingerprint(&circuit())
        {
            self.open.remove(index);
        }
    }

    /// The covered findings in rule order, and the waivers left without one.
    pub(crate) fn finish(self) -> (Vec<Waived>, Vec<StaleWaiver>) {
        let stale = self
            .open
            .into_iter()
            .map(|(waiver, changed)| StaleWaiver { status: if changed { Stale::Changed } else { Stale::NotFound }, waiver: waiver.clone() });
        (self.waived, stale.collect())
    }
}

/// Join two lists of a circuit description, the first preceded by its length, so that moving an
/// item from one list to the other gives another circuit even when the joined lists are the same.
pub(crate) fn counted(first: &[String], second: Vec<String>) -> Vec<String> {
    std::iter::once(first.len().to_string()).chain(first.iter().cloned()).chain(second).collect()
}

/// Condense the parts of a circuit description. Each part counts with its length, so moving text
/// from one part to the next gives another fingerprint.
pub(crate) fn fingerprint(circuit: &[String]) -> String {
    let mut hash = Sha256::new();
    for part in circuit {
        hash.update((part.len() as u64).to_le_bytes());
        hash.update(part.as_bytes());
    }
    let mut text = format!("{:x}", hash.finalize());
    text.truncate(FINGERPRINT_LEN);
    text
}

/// Every placed pin on one net, as `component-N/PIN` in a fixed order. Part references are left
/// out, so renumbering parts does not change a circuit.
pub(crate) fn pins_on_net(project: &Project, graph: &Connectivity, net: usize) -> Vec<String> {
    let mut pins: Vec<String> = project
        .components()
        .flat_map(|part| part.definition.pins().iter().map(move |pin| (part, pin)))
        .filter(|(part, pin)| project.component_terminals(part.ordinal, &pin.number).any(|terminal| graph.net_index_for(terminal) == Some(net)))
        .map(|(part, pin)| format!("{}/{}", part.id(), pin.number))
        .collect();
    pins.sort();
    pins
}

/// Validate the saved list: one waiver per finding in order, within the limit.
pub(crate) fn validate(waivers: &[Waiver]) -> Result<(), String> {
    if waivers.len() > MAX_WAIVERS {
        return Err(format!("a project can hold at most {MAX_WAIVERS} ERC waivers"));
    }
    if !waivers.is_sorted_by(|a, b| a.finding < b.finding) {
        return Err("ERC waivers must be in finding order, one per finding".into());
    }
    for Waiver { finding, circuit, reason } in waivers {
        if !finding.valid() {
            return Err("an ERC waiver names an invalid finding".into());
        }
        if circuit.len() != FINGERPRINT_LEN || !circuit.bytes().all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f')) {
            return Err(format!("the ERC waiver of {} has an invalid circuit fingerprint", finding.key));
        }
        if reason.trim() != reason || reason.is_empty() || reason.chars().count() > MAX_REASON || reason.chars().any(char::is_control) {
            return Err(format!("an ERC waiver needs a reason of 1 to {MAX_REASON} characters on one line"));
        }
    }
    Ok(())
}

/// The command schema of a finding's identity.
pub(crate) fn finding_schema() -> Value {
    json!({"type":"object","additionalProperties":false,"required":["key"],"properties":{
        "key":{"type":"string","minLength":1,"maxLength":MAX_KEY_LEN},
        "sheet":{"type":"string","format":"uuid"}
    }})
}

/// Whether a value has the shape [`finding_schema`] describes.
pub(crate) fn valid_finding(value: &Value) -> bool {
    FindingId::deserialize(value).is_ok_and(|finding| finding.valid())
}

/// Read a validated `finding` parameter.
fn finding_param(params: &Value) -> Result<FindingId, CommandError> {
    FindingId::deserialize(&params["finding"]).map_err(|error| CommandError::InvalidParams(format!("finding: {error}")))
}

impl Project {
    /// The accepted ERC findings, in finding order.
    pub fn erc_waivers(&self) -> &[Waiver] {
        &self.erc_waivers
    }
}

impl Session {
    /// Accept one finding in one undo step. The check runs on the current project to find it, so
    /// the waiver always records the circuit as it is now. Waiving a finding again replaces its
    /// reason and circuit. Power budgets are looked up at the warning margin of the latest run, so
    /// a finding listed at any margin can be waived; without a run the default margin applies.
    ///
    /// # Errors
    /// Refuses a stale revision, a finding the check does not have, an empty or too long reason, a
    /// full list and a project in storage too old for waivers.
    pub(crate) fn waive_erc_finding(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let finding = finding_param(params)?;
        let project = self.open_project()?;
        if !project.supports_pin_function_storage() {
            return Err(CommandError::InvalidParams(
                "ERC waivers require current project storage. Save the project to adopt it, then try again. A browser download does not change the open project, so open the downloaded copy before trying again.".into(),
            ));
        }
        let margin = self.erc_report().map_or(super::power_budget::DEFAULT_MARGIN_PERCENT, |(report, _)| report.power_budget_margin_percent());
        let mut screen = Screen { probe: Some(&finding), ..Screen::default() };
        let severities = super::Severities { lone_global_label: super::Severity::Warning };
        for rule in super::rules() {
            rule.screened_with_margin(project, self.revision(), true, &severities, margin, &mut screen);
        }
        let Some(circuit) = screen.circuit else {
            let hint = if finding.sheet.is_none() && finding.key.starts_with("bus_") { " A bus finding also needs its sheet." } else { "" };
            return Err(CommandError::NotFound(format!("The electrical rules check has no finding {}.{hint}", finding.key)));
        };
        let reason = params["reason"].as_str().unwrap_or_default().trim().to_owned();
        let mut waivers = project.erc_waivers.as_ref().clone();
        let waiver = Waiver { finding, circuit, reason };
        match waivers.binary_search_by(|known| known.finding.cmp(&waiver.finding)) {
            Ok(index) => waivers[index] = waiver,
            Err(index) => waivers.insert(index, waiver),
        }
        validate(&waivers).map_err(CommandError::InvalidParams)?;
        self.replace_erc_waivers(waivers)
    }

    /// Remove one waiver in one undo step.
    ///
    /// # Errors
    /// Refuses a stale revision and a finding without a waiver.
    pub(crate) fn remove_erc_waiver(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let finding = finding_param(params)?;
        let mut waivers = self.open_project()?.erc_waivers.as_ref().clone();
        let index = waivers
            .binary_search_by(|known| known.finding.cmp(&finding))
            .map_err(|_| CommandError::NotFound(format!("No ERC waiver names {}.", finding.key)))?;
        waivers.remove(index);
        self.replace_erc_waivers(waivers)
    }

    /// Publish a changed list as one undo step; an unchanged list adds no history.
    fn replace_erc_waivers(&mut self, waivers: Vec<Waiver>) -> Result<(), CommandError> {
        let project = self.open_project()?;
        if *project.erc_waivers == waivers {
            return Ok(());
        }
        let mut next = project.clone();
        next.erc_waivers = Arc::new(waivers);
        let next = Arc::new(next);
        crate::persistence::encode_documents(next.clone()).map_err(CommandError::InvalidParams)?;
        self.publish_change(next, self.revision);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
