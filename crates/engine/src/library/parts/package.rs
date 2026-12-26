//! Physical package choices with logical-terminal maps when a symbol is present.
use super::{ModelBinding, Reference, codec::terminal_map, model::present};
use crate::{
    authoring::natural_cmp,
    board::definition::{FootprintDefinition, MAX_PADS},
    library::MAX_TERMINALS,
    schematic::SymbolDefinition,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Maximum findings returned in one [`PackageMapReview`]; additional findings are counted in `truncated_count`.
pub const MAX_MAP_REVIEW_FINDINGS: usize = 200;

/// Inventory entries one package-map review may build: the footprint pads, the symbol terminals
/// and the assigned pad entries (`mapping` lists plus `unconnected_pads`) of every selected
/// package together; a `mapping` row costs at least one entry even when its pad list is empty,
/// since review reports each row. One valid package at the footprint and symbol limits costs exactly this much,
/// so it always fits when it is named alone.
pub const MAX_MAP_REVIEW_INVENTORY_ENTRIES: usize = MAX_PADS + MAX_TERMINALS + MAX_PADS;

/// Longest terminal or pad ID, in bytes, that a catalog package-map review
/// (`Catalog::review_part_packages`, behind `library.review_package_map`) copies into its
/// inventories and findings. Valid pin numbers are 1 to 8 characters; a longer ID up to this size
/// is still reviewed and reported as a finding, and that review refuses a selected package holding
/// a longer one, so every inventory entry and finding it returns copies a bounded ID. The direct
/// [`Package::review`], [`Package::review_without_symbol`] and [`Package::review_definitions`]
/// calls do not apply this limit: their findings copy IDs of any length.
pub const MAX_MAP_REVIEW_ID_BYTES: usize = 64;

/// Category of one finding produced while reviewing a package's terminal-to-pad map.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageMapFindingKind {
    /// Package metadata, pin syntax, or capacity limit violation.
    InvalidPackage,
    /// Package footprint identity or revision does not match the resolved footprint.
    FootprintMismatch,
    /// Footprint pad is neither mapped to a terminal nor listed in `unconnected_pads`.
    UnmappedPad,
    /// Pad is claimed by more than one terminal, repeated, or both mapped and unconnected.
    PadMappedTwice,
    /// Symbol terminal has no mapped physical pad.
    TerminalWithoutPad,
    /// Pad referenced in `mapping` or `unconnected_pads` does not exist on the footprint.
    UnknownPad,
    /// Terminal key in `mapping` does not exist on the symbol.
    UnknownTerminal,
}

/// One diagnostic finding from reviewing a package's terminal-to-pad map.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageMapFinding {
    pub kind: PackageMapFindingKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pad: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub terminals: Vec<String>,
    pub message: String,
}

/// Bounded review of all findings in a package's terminal-to-pad map.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PackageMapReview {
    /// Findings in natural identifier order, capped at [`MAX_MAP_REVIEW_FINDINGS`].
    pub findings: Vec<PackageMapFinding>,
    /// Total findings discovered before applying [`Self::max_findings`].
    pub total_findings: usize,
    /// Findings omitted because `total_findings > max_findings`.
    pub truncated_count: usize,
    /// Cap applied to [`Self::findings`].
    pub max_findings: usize,
    /// Human-readable overflow suffix (`"and N more"`) when findings were capped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub truncated_notice: Option<String>,
}

impl PackageMapReview {
    /// Sort findings in natural identifier order and bound the returned list.
    pub(crate) fn from_findings(mut findings: Vec<PackageMapFinding>) -> Self {
        findings.sort_by(|a, b| {
            let key_a = a.pad.as_deref().or(a.terminal.as_deref()).unwrap_or("");
            let key_b = b.pad.as_deref().or(b.terminal.as_deref()).unwrap_or("");
            natural_cmp(key_a, key_b)
                .then_with(|| a.kind.cmp(&b.kind))
                .then_with(|| natural_cmp(a.terminal.as_deref().unwrap_or(""), b.terminal.as_deref().unwrap_or("")))
                .then_with(|| a.message.cmp(&b.message))
        });
        let total_findings = findings.len();
        findings.truncate(MAX_MAP_REVIEW_FINDINGS);
        let truncated_count = total_findings.saturating_sub(findings.len());
        let truncated_notice = (truncated_count > 0).then(|| format!("and {truncated_count} more"));
        Self { findings, total_findings, truncated_count, max_findings: MAX_MAP_REVIEW_FINDINGS, truncated_notice }
    }

    /// True when the package map has zero findings.
    pub fn is_clean(&self) -> bool {
        self.total_findings == 0
    }
}

/// One package option owns an exact footprint and its optional logical-terminal map.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Package {
    pub name: String,
    pub footprint: Reference,
    #[serde(deserialize_with = "terminal_map")]
    pub mapping: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unconnected_pads: Vec<String>,
    /// The package's 3D body, or `None` while it is unbound. Requires `pcbcraft-part/7`.
    #[serde(default, skip_serializing_if = "Option::is_none", deserialize_with = "present")]
    pub model: Option<ModelBinding>,
}
impl Package {
    /// Collect every local syntax, capacity, and duplicate-pad finding without stopping at the first error.
    fn collect_local_findings(&self, findings: &mut Vec<PackageMapFinding>) {
        if let Err(message) = crate::library::check_text("package name", &self.name, 64) {
            findings.push(PackageMapFinding {
                kind: PackageMapFindingKind::InvalidPackage,
                pad: None,
                terminal: None,
                terminals: Vec::new(),
                message,
            });
        }
        if let Err(message) = self.footprint.validate() {
            findings.push(PackageMapFinding {
                kind: PackageMapFindingKind::InvalidPackage,
                pad: None,
                terminal: None,
                terminals: Vec::new(),
                message,
            });
        }
        if self.mapping.len() > MAX_TERMINALS {
            findings.push(PackageMapFinding {
                kind: PackageMapFindingKind::InvalidPackage,
                pad: None,
                terminal: None,
                terminals: Vec::new(),
                message: format!("A package's `mapping` holds at most {MAX_TERMINALS} terminal entries, not {}.", self.mapping.len()),
            });
        }
        if self.unconnected_pads.len() > MAX_PADS {
            findings.push(PackageMapFinding {
                kind: PackageMapFindingKind::InvalidPackage,
                pad: None,
                terminal: None,
                terminals: Vec::new(),
                message: format!("A package's `unconnected_pads` holds at most {MAX_PADS} pads, not {}.", self.unconnected_pads.len()),
            });
        }
        let mut pad_claims: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let mut repeated_in_terminal: BTreeSet<(&str, &str)> = BTreeSet::new();
        let mut invalid_pads: BTreeSet<&str> = BTreeSet::new();
        let mut all_pads: BTreeSet<&str> = BTreeSet::new();
        for (terminal, numbers) in &self.mapping {
            if let Err(message) = crate::library::check_pin_number(terminal) {
                findings.push(PackageMapFinding {
                    kind: PackageMapFindingKind::InvalidPackage,
                    pad: None,
                    terminal: Some(terminal.clone()),
                    terminals: Vec::new(),
                    message,
                });
            }
            if numbers.is_empty() {
                findings.push(PackageMapFinding {
                    kind: PackageMapFindingKind::TerminalWithoutPad,
                    pad: None,
                    terminal: Some(terminal.clone()),
                    terminals: Vec::new(),
                    message: format!("Terminal {terminal} has no mapped pad."),
                });
            } else if numbers.len() > MAX_PADS {
                findings.push(PackageMapFinding {
                    kind: PackageMapFindingKind::InvalidPackage,
                    pad: None,
                    terminal: Some(terminal.clone()),
                    terminals: Vec::new(),
                    message: format!("A package's `mapping` for terminal {terminal} requires 1–{MAX_PADS} pads, not {}.", numbers.len()),
                });
            }
            let mut seen_in_terminal: BTreeSet<&str> = BTreeSet::new();
            for pad in numbers {
                if let Err(message) = crate::library::check_pin_number(pad)
                    && invalid_pads.insert(pad.as_str())
                {
                    findings.push(PackageMapFinding {
                        kind: PackageMapFindingKind::InvalidPackage,
                        pad: Some(pad.clone()),
                        terminal: Some(terminal.clone()),
                        terminals: Vec::new(),
                        message,
                    });
                }
                all_pads.insert(pad.as_str());
                if !seen_in_terminal.insert(pad.as_str()) {
                    repeated_in_terminal.insert((terminal.as_str(), pad.as_str()));
                }
                pad_claims.entry(pad.as_str()).or_default().push(terminal.as_str());
            }
        }
        let mut unconnected_counts: BTreeMap<&str, usize> = BTreeMap::new();
        for pad in &self.unconnected_pads {
            if let Err(message) = crate::library::check_pin_number(pad)
                && invalid_pads.insert(pad.as_str())
            {
                findings.push(PackageMapFinding {
                    kind: PackageMapFindingKind::InvalidPackage,
                    pad: Some(pad.clone()),
                    terminal: None,
                    terminals: Vec::new(),
                    message,
                });
            }
            all_pads.insert(pad.as_str());
            *unconnected_counts.entry(pad.as_str()).or_default() += 1;
        }
        for (pad, mut claiming) in pad_claims.iter().map(|(pad, terms)| (*pad, terms.clone())) {
            claiming.sort_by(|a, b| natural_cmp(a, b));
            claiming.dedup();
            if claiming.len() > 1 {
                let message = if claiming.len() == 2 {
                    format!("Pad {pad} is mapped to two terminals ({}).", claiming.join(", "))
                } else {
                    format!("Pad {pad} is mapped to {} terminals ({}).", claiming.len(), claiming.join(", "))
                };
                findings.push(PackageMapFinding {
                    kind: PackageMapFindingKind::PadMappedTwice,
                    pad: Some(pad.to_owned()),
                    terminal: None,
                    terminals: claiming.into_iter().map(str::to_owned).collect(),
                    message,
                });
            }
        }
        // A repeat inside one terminal is its own error, reported even when other terminals also
        // claim the pad: removing those claims would still leave the repeat.
        for (terminal, pad) in repeated_in_terminal {
            findings.push(PackageMapFinding {
                kind: PackageMapFindingKind::PadMappedTwice,
                pad: Some(pad.to_owned()),
                terminal: Some(terminal.to_owned()),
                terminals: vec![terminal.to_owned()],
                message: format!("Pad {pad} is mapped more than once on terminal {terminal}."),
            });
        }
        for (pad, count) in unconnected_counts {
            if let Some(claiming) = pad_claims.get(pad) {
                let mut sorted: Vec<&str> = claiming.clone();
                sorted.sort_by(|a, b| natural_cmp(a, b));
                sorted.dedup();
                findings.push(PackageMapFinding {
                    kind: PackageMapFindingKind::PadMappedTwice,
                    pad: Some(pad.to_owned()),
                    terminal: None,
                    terminals: sorted.into_iter().map(str::to_owned).collect(),
                    message: format!("Pad {pad} cannot be both mapped and unconnected."),
                });
            }
            // A repeat in `unconnected_pads` is its own error, reported even when the pad is also
            // mapped: removing the mapping claim would still leave the repeat.
            if count > 1 {
                findings.push(PackageMapFinding {
                    kind: PackageMapFindingKind::PadMappedTwice,
                    pad: Some(pad.to_owned()),
                    terminal: None,
                    terminals: Vec::new(),
                    message: format!("Pad {pad} is listed more than once in unconnected_pads."),
                });
            }
        }
        if all_pads.len() > MAX_PADS {
            findings.push(PackageMapFinding {
                kind: PackageMapFindingKind::InvalidPackage,
                pad: None,
                terminal: None,
                terminals: Vec::new(),
                message: format!("A package has at most {MAX_PADS} pads, not {}.", all_pads.len()),
            });
        }
    }

    /// Review local package syntax and pad ownership, returning all findings in one bounded list.
    pub fn review(&self) -> PackageMapReview {
        let mut findings = Vec::new();
        self.collect_local_findings(&mut findings);
        PackageMapReview::from_findings(findings)
    }

    /// Review a package on a part that has no symbol: any terminal map or unconnected-pad entry is
    /// reported alongside local package findings in one bounded list.
    pub fn review_without_symbol(&self) -> PackageMapReview {
        let mut findings = Vec::new();
        self.collect_local_findings(&mut findings);
        if !self.mapping.is_empty() || !self.unconnected_pads.is_empty() {
            findings.push(PackageMapFinding {
                kind: PackageMapFindingKind::InvalidPackage,
                pad: None,
                terminal: None,
                terminals: Vec::new(),
                message: "A part without a symbol has no terminal map; leave mappings and unconnected pads empty.".into(),
            });
        }
        PackageMapReview::from_findings(findings)
    }

    /// Review this package against its exact symbol and footprint, collecting every missing,
    /// duplicate, and unknown pad/terminal finding in natural order up to [`MAX_MAP_REVIEW_FINDINGS`].
    pub fn review_definitions(&self, symbol: &SymbolDefinition, footprint: &FootprintDefinition) -> PackageMapReview {
        let mut findings = Vec::new();
        self.collect_local_findings(&mut findings);
        if self.footprint != (Reference { library: footprint.library.clone(), id: footprint.id.clone(), revision: footprint.revision }) {
            findings.push(PackageMapFinding {
                kind: PackageMapFindingKind::FootprintMismatch,
                pad: None,
                terminal: None,
                terminals: Vec::new(),
                message: "Package footprint identity/revision does not match.".into(),
            });
        }
        let symbol_terminals: BTreeSet<&str> = symbol.pins.iter().map(|pin| pin.number.as_str()).collect();
        if symbol_terminals.is_empty() && self.mapping.is_empty() {
            // No per-terminal finding can name this; publication still requires a non-empty map.
            findings.push(PackageMapFinding {
                kind: PackageMapFindingKind::InvalidPackage,
                pad: None,
                terminal: None,
                terminals: Vec::new(),
                message: "A package with a symbol requires a terminal mapping.".into(),
            });
        }
        for terminal in &symbol_terminals {
            if !self.mapping.contains_key(*terminal) {
                findings.push(PackageMapFinding {
                    kind: PackageMapFindingKind::TerminalWithoutPad,
                    pad: None,
                    terminal: Some((*terminal).to_owned()),
                    terminals: Vec::new(),
                    message: format!("Terminal {terminal} has no mapped pad."),
                });
            }
        }
        for terminal in self.mapping.keys() {
            if !symbol_terminals.contains(terminal.as_str()) {
                findings.push(PackageMapFinding {
                    kind: PackageMapFindingKind::UnknownTerminal,
                    pad: None,
                    terminal: Some(terminal.clone()),
                    terminals: Vec::new(),
                    message: format!("Terminal {terminal} does not exist on symbol {}/{}.", symbol.library, symbol.id),
                });
            }
        }
        let footprint_pads: BTreeSet<&str> = footprint.pads.iter().map(|pad| pad.number.as_str()).collect();
        let assigned: BTreeSet<&str> = self.mapping.values().flatten().chain(&self.unconnected_pads).map(String::as_str).collect();
        for pad in &footprint_pads {
            if !assigned.contains(pad) {
                findings.push(PackageMapFinding {
                    kind: PackageMapFindingKind::UnmappedPad,
                    pad: Some((*pad).to_owned()),
                    terminal: None,
                    terminals: Vec::new(),
                    message: format!("Pad {pad} is unmapped and not listed as unconnected."),
                });
            }
        }
        for pad in &assigned {
            if !footprint_pads.contains(pad) {
                findings.push(PackageMapFinding {
                    kind: PackageMapFindingKind::UnknownPad,
                    pad: Some((*pad).to_owned()),
                    terminal: None,
                    terminals: Vec::new(),
                    message: format!("Pad {pad} does not exist on footprint {}/{}.", footprint.library, footprint.id),
                });
            }
        }
        PackageMapReview::from_findings(findings)
    }

    /// Check syntax and exclusive pad ownership even before its symbol/footprint is available.
    /// The terminal and pad limits are those of symbols and footprints; size errors name the field, limit and observed count.
    /// A model binding is checked for its canonical form only; the bound record is not resolved.
    pub fn validate(&self) -> Result<(), String> {
        crate::library::check_text("package name", &self.name, 64)?;
        self.footprint.validate()?;
        if self.mapping.len() > MAX_TERMINALS {
            return Err(format!("A package's `mapping` holds at most {MAX_TERMINALS} terminal entries, not {}.", self.mapping.len()));
        }
        if self.unconnected_pads.len() > MAX_PADS {
            return Err(format!("A package's `unconnected_pads` holds at most {MAX_PADS} pads, not {}.", self.unconnected_pads.len()));
        }
        let mut pads = BTreeSet::new();
        for (terminal, numbers) in &self.mapping {
            crate::library::check_pin_number(terminal)?;
            if numbers.is_empty() || numbers.len() > MAX_PADS {
                return Err(format!("A package's `mapping` for terminal {terminal} requires 1–{MAX_PADS} pads, not {}.", numbers.len()));
            }
            for pad in numbers {
                crate::library::check_pin_number(pad)?;
                if !pads.insert(pad) {
                    return Err(format!("Pad {pad} is mapped more than once."));
                }
            }
        }
        for pad in &self.unconnected_pads {
            crate::library::check_pin_number(pad)?;
            if !pads.insert(pad) {
                return Err(format!("Pad {pad} cannot be both mapped and unconnected, or repeated."));
            }
        }
        if pads.len() > MAX_PADS {
            return Err(format!("A package has at most {MAX_PADS} pads, not {}.", pads.len()));
        }
        self.model.as_ref().map_or(Ok(()), ModelBinding::validate)
    }
    /// Require the exact footprint, every logical terminal and every physical pad, without inference.
    /// A terminal or pad mismatch names the missing and unknown IDs, so callers can correct the map.
    pub fn validate_definitions(&self, symbol: &SymbolDefinition, footprint: &FootprintDefinition) -> Result<(), String> {
        let terminals: BTreeSet<&str> = symbol.pins.iter().map(|pin| pin.number.as_str()).collect();
        self.validate_with_terminals(&terminals, footprint)
    }

    /// Validate against a caller-shared terminal set so multi-package parts do not rebuild it per package.
    pub(crate) fn validate_with_terminals(&self, terminals: &BTreeSet<&str>, footprint: &FootprintDefinition) -> Result<(), String> {
        use std::{
            future::Future,
            task::{Context, Poll, Waker},
        };
        let meter = crate::library::sources::WorkMeter::unlimited();
        let mut future = std::pin::pin!(self.validate_definitions_cooperative(terminals, footprint, &meter));
        match future.as_mut().poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(result) => result,
            Poll::Pending => Err("Synchronous package validation did not complete.".into()),
        }
    }

    /// Meter local checks even before resolving the footprint. Return pad claims for the exact comparison.
    pub(super) async fn validate_local_cooperative(&self, meter: &crate::library::sources::WorkMeter) -> Result<BTreeSet<&str>, String> {
        crate::library::check_text("package name", &self.name, 64)?;
        self.footprint.validate()?;
        if self.mapping.len() > MAX_TERMINALS {
            return Err(format!("A package's `mapping` holds at most {MAX_TERMINALS} terminal entries, not {}.", self.mapping.len()));
        }
        if self.unconnected_pads.len() > MAX_PADS {
            return Err(format!("A package's `unconnected_pads` holds at most {MAX_PADS} pads, not {}.", self.unconnected_pads.len()));
        }
        let mut pads = BTreeSet::new();
        let mut pending = 0usize;
        for (terminal, numbers) in &self.mapping {
            crate::library::check_pin_number(terminal)?;
            if numbers.is_empty() || numbers.len() > MAX_PADS {
                return Err(format!("A package's `mapping` for terminal {terminal} requires 1–{MAX_PADS} pads, not {}.", numbers.len()));
            }
            pending += 1;
            if pending >= 32 {
                meter.charge(pending).await;
                pending = 0;
            }
            for pad in numbers {
                crate::library::check_pin_number(pad)?;
                if !pads.insert(pad.as_str()) {
                    return Err(format!("Pad {pad} is mapped more than once."));
                }
                pending += 1;
                if pending >= 32 {
                    meter.charge(pending).await;
                    pending = 0;
                }
            }
        }
        for pad in &self.unconnected_pads {
            crate::library::check_pin_number(pad)?;
            if !pads.insert(pad.as_str()) {
                return Err(format!("Pad {pad} cannot be both mapped and unconnected, or repeated."));
            }
            pending += 1;
            if pending >= 32 {
                meter.charge(pending).await;
                pending = 0;
            }
        }
        if pending > 0 {
            meter.charge(pending).await;
        }
        if pads.len() > MAX_PADS {
            return Err(format!("A package has at most {MAX_PADS} pads, not {}.", pads.len()));
        }
        self.model.as_ref().map_or(Ok(()), ModelBinding::validate)?;
        Ok(pads)
    }

    /// Work-metered package validation: checks the exact same invariants as [`Self::validate_definitions`]
    /// while yielding between bounded chunks of terminals and pads.
    pub(crate) async fn validate_definitions_cooperative(
        &self,
        terminals: &BTreeSet<&str>,
        footprint: &FootprintDefinition,
        meter: &crate::library::sources::WorkMeter,
    ) -> Result<(), String> {
        let pads = self.validate_local_cooperative(meter).await?;
        if self.footprint != (Reference { library: footprint.library.clone(), id: footprint.id.clone(), revision: footprint.revision }) {
            return Err("Package footprint identity/revision does not match.".into());
        }
        let mut mapped = BTreeSet::new();
        let mut pending = 0usize;
        for terminal in self.mapping.keys() {
            mapped.insert(terminal.as_str());
            pending += 1;
            if pending >= 32 {
                meter.charge(pending).await;
                pending = 0;
            }
        }
        if pending > 0 {
            meter.charge(pending).await;
            pending = 0;
        }
        if mapped != *terminals {
            return Err(format!("Package must map every symbol terminal exactly once{}.", mismatch("terminal", terminals, &mapped)));
        }
        let mut footprint_pads = BTreeSet::new();
        for pad in &footprint.pads {
            footprint_pads.insert(pad.number.as_str());
            pending += 1;
            if pending >= 32 {
                meter.charge(pending).await;
                pending = 0;
            }
        }
        if pending > 0 {
            meter.charge(pending).await;
        }
        if pads != footprint_pads {
            return Err(format!(
                "Package must account for every footprint pad, mapped or explicitly unconnected{}.",
                mismatch("pad", &footprint_pads, &pads)
            ));
        }
        Ok(())
    }
}

/// Most IDs named in one mismatch message; the rest are summarized by count.
const MAX_NAMED_IDS: usize = 8;

/// Describe how `given` differs from `expected` as "; missing <kind> …; unknown <kind> …",
/// naming at most [`MAX_NAMED_IDS`] IDs per list in natural order. Equal sets give "".
fn mismatch(kind: &str, expected: &BTreeSet<&str>, given: &BTreeSet<&str>) -> String {
    let mut text = String::new();
    for (label, ids) in [("missing", expected.difference(given)), ("unknown", given.difference(expected))] {
        let mut ids: Vec<&str> = ids.copied().collect();
        if ids.is_empty() {
            continue;
        }
        ids.sort_by(|a, b| crate::authoring::natural_cmp(a, b));
        let more = ids.len().saturating_sub(MAX_NAMED_IDS);
        ids.truncate(MAX_NAMED_IDS);
        let plural = if ids.len() + more == 1 { "" } else { "s" };
        text.push_str(&format!("; {label} {kind}{plural} {}", ids.join(", ")));
        if more > 0 {
            text.push_str(&format!(" and {more} more"));
        }
    }
    text
}
