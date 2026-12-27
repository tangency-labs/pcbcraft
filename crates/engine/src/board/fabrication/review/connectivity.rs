//! Compare the copper connectivity of a fabrication package with the board's expected nets.
//!
//! The expected side is the board's accepted netlist: each schematic net, reached through the
//! reviewed terminal-to-pad mapping of the accepted packages, names the pads that must share
//! copper. The found side is read from the package alone: the copper plots,
//! profile and drill files decide contact, and Gerber X2 `.P` attributes only say which marks
//! are which pad. Board DRC and `pcb.export_netlist` check the board model; this check describes
//! the supplied files.
//!
//! The verdict is `match`, `mismatch` (opens, shorts or pads absent from the copper) or
//! `incomplete` when the evidence cannot support a verdict: a required file is missing, the
//! schematic and board are out of sync, the package is a panel of several copies, or it uses
//! geometry or construction the check does not support. Missing or unreadable files, copper
//! layers the board lacks, a multi-copy panel and a board without a setup stop the comparison;
//! when only the schematic and board, or the package's references, are out of sync, opens and
//! shorts are still listed but the verdict stays incomplete.

mod contact;
mod extract;
#[cfg(test)]
mod tests;

use super::{LayerRole, Package};
use crate::{
    CommandError, Session,
    board::{fabrication::Output, view::BoardView},
};
use extract::Extracted;
use serde::Serialize;
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

/// Check a fabrication package's copper connectivity against the board's expected nets; edits nothing.
pub const CHECK_CONNECTIVITY: &str = "pcb.check_fabrication_connectivity";
/// The most member files the command accepts in `files`: the Manufacturing reader's ZIP entry
/// limit less the `manifest.json` entry packing adds.
pub const MAX_FILES: usize = super::MAX_FILES - 1;
/// The longest member filename the command accepts in `files`, in bytes. It leaves room for an
/// exported name built from the longest project or file stem and copper layer names.
pub const MAX_FILE_NAME: usize = 1024;
/// The largest package the command accepts, decoded, so a request fits the 16 MiB MCP frame.
pub const MAX_TRANSPORT_BYTES: usize = 8 << 20;
/// Longest padded base64 text of [`MAX_TRANSPORT_BYTES`].
pub const MAX_TRANSPORT_BASE64: usize = MAX_TRANSPORT_BYTES.div_ceil(3) * 4;

/// A pad as the copper plots name it: the component reference and the pin number.
pub(crate) type PadKey = (String, String);

/// Why the evidence cannot support a verdict.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GapKind {
    /// The ZIP is not a PCBcraft fabrication package the Manufacturing reader can open.
    UnreadablePackage,
    /// A copper layer, the board profile or a drill file the board needs is absent.
    MissingFile,
    /// The schematic and the board, or the board and the package, describe different designs.
    OutOfSync,
    /// The package uses geometry or construction this check cannot evaluate.
    UnsupportedGeometry,
    /// The package holds several copies of the board, whose pads share their names.
    UnsupportedPanel,
}

/// One reason the verdict is incomplete, with a message for people.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Gap {
    pub kind: GapKind,
    pub message: String,
}

/// The overall answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    /// Every expected net is one piece of copper and no two nets touch.
    Match,
    /// The files connect pads differently from the expected nets.
    Mismatch,
    /// The evidence cannot support a verdict; see `incomplete`.
    Incomplete,
}

/// A pad in a finding, as the files and the board both name it.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct PadRef {
    pub reference: String,
    pub pad: String,
}

/// An expected net's name and persistent ID. Both are null for an unconnected terminal, whose
/// pads must stay off every other net.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct NetRef {
    pub net: Option<String>,
    pub net_id: Option<Uuid>,
}

/// An expected net whose pads lie on separate pieces of copper.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Open {
    #[serde(flatten)]
    pub net: NetRef,
    /// The pads of each separate piece, each sorted, in order of their first pad.
    pub fragments: Vec<Vec<PadRef>>,
}

/// Pads of different expected nets on one piece of copper.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Short {
    /// Each net on the piece with its pads there, in expected net order.
    pub nets: Vec<ShortNet>,
}

/// One net's part of a short.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct ShortNet {
    #[serde(flatten)]
    pub net: NetRef,
    pub pads: Vec<PadRef>,
}

/// An expected pad that no copper plot names, or whose named marks have no copper left after
/// clipping to the profile and removing non-plated openings.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct MissingPad {
    #[serde(flatten)]
    pub net: NetRef,
    pub pad: PadRef,
}

/// What the check covered.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct Counts {
    /// Expected nets, unconnected terminals excluded.
    pub nets: usize,
    /// Expected pads, including those of unconnected terminals.
    pub pads: usize,
    /// Copper plots read, by X2 layer number.
    pub copper_layers: Vec<u8>,
    pub plated_holes: usize,
    pub non_plated_holes: usize,
}

/// The result of checking one package.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    pub verdict: Verdict,
    pub opens: Vec<Open>,
    pub shorts: Vec<Short>,
    pub missing_pads: Vec<MissingPad>,
    /// Every reason the evidence is incomplete; empty unless the verdict is `incomplete`.
    pub incomplete: Vec<Gap>,
    pub checked: Counts,
}

/// One expected group of pads: a schematic net, or the pads of one unconnected terminal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Group {
    pub net: NetRef,
    /// Whether this group is a net rather than a lone terminal.
    pub is_net: bool,
}

/// The expected connectivity: each pad's group, and the references the board places.
#[derive(Clone, Debug, Default)]
pub(crate) struct Expected {
    pub groups: Vec<Group>,
    pub pads: BTreeMap<PadKey, usize>,
    /// Every reference of a placed footprint with a schematic owner, for spotting foreign pads.
    pub references: BTreeSet<String>,
    /// Reasons the board's expected nets are themselves uncertain.
    pub gaps: Vec<Gap>,
}

/// The files the board needs for a connectivity verdict.
#[derive(Clone, Debug, Default)]
pub(crate) struct Required {
    pub copper_layers: usize,
    /// Whether the board has plated holes through every copper layer.
    pub plated_drill: bool,
    /// The 1-based first and last copper layers of each blind or buried via file the board needs.
    pub plated_spans: BTreeSet<[u8; 2]>,
    pub non_plated_drill: bool,
}

/// A connectivity check whose board side is captured: it owns everything it needs, so a host can
/// finish it away from the session with [`PreparedCheck::run`].
#[derive(Debug)]
pub struct PreparedCheck {
    expected: Expected,
    /// The report when the board side already stops the check before comparing copper.
    stopped: Option<Report>,
}

impl PreparedCheck {
    /// Extract the copper connectivity of `package`, the package passed to
    /// [`BoardView::prepare_fabrication_check`], and compare it with the captured nets. This is
    /// the costly part: a union of every copper layer's marks, clipped to the profile, and a
    /// contact search between islands, holes and pads. It cannot be interrupted, but its work is
    /// bounded: a package that needs more gives an incomplete report. It reads no session state
    /// and returns the same report as [`BoardView::check_fabrication_package`].
    pub fn run(self, package: &Package) -> Report {
        if let Some(report) = self.stopped {
            return report;
        }
        match extract::extract(package) {
            Ok(found) => compare(&self.expected, &found),
            Err(gap) => Report::incomplete(&self.expected, vec![gap], Counts::default()),
        }
    }
}

impl BoardView<'_> {
    /// Check a fabrication ZIP against this board's expected nets. A ZIP the Manufacturing reader
    /// refuses gives an `incomplete` verdict naming the reader's reason. Edits nothing.
    pub fn check_fabrication_connectivity(self, zip: &[u8]) -> Report {
        match Package::read(zip) {
            Ok(package) => self.check_fabrication_package(&package),
            Err(error) => {
                let expected = self.expected_connectivity();
                let gap = Gap { kind: GapKind::UnreadablePackage, message: format!("The package could not be read: {error}") };
                Report::incomplete(&expected, vec![gap], Counts::default())
            }
        }
    }

    /// Check an already verified package, such as the one open in Manufacturing, against this
    /// board's expected nets. Missing files, extra copper layers, a board without a setup, a
    /// panel of several copies or unsupported geometry stop before comparing copper; otherwise
    /// opens, shorts and missing pads decide the verdict. Edits nothing.
    pub fn check_fabrication_package(self, package: &Package) -> Report {
        self.prepare_fabrication_check(package).run(package)
    }

    /// The board side of [`Self::check_fabrication_package`]: the expected nets and the files
    /// the board needs, read from this view so the copper comparison can run without it, for
    /// example on a worker thread. Reading the accepted netlist is the only work here; when a
    /// required file is missing, the board has no setup or the package is a panel of several
    /// copies, the prepared check already holds its `incomplete` report. Edits nothing.
    pub fn prepare_fabrication_check(self, package: &Package) -> PreparedCheck {
        let expected = self.expected_connectivity();
        let mut gaps = match self.required_files() {
            Err(message) => vec![Gap { kind: GapKind::OutOfSync, message }],
            Ok(required) => missing_files(package, required),
        };
        // Every copy writes the same references and pad numbers, so correct copies would look open.
        let copies = package.layers.iter().map(|layer| layer.panel_copies).max().unwrap_or_default();
        if copies > 1 {
            gaps.push(Gap {
                kind: GapKind::UnsupportedPanel,
                message: format!(
                    "The package is a panel of {copies} board copies whose pads share their names, so the check cannot tell the \
                     copies apart. A single-board export can be checked, but that does not verify this panel."
                ),
            });
        }
        let stopped = (!gaps.is_empty()).then(|| Report::incomplete(&expected, gaps, Counts::default()));
        PreparedCheck { stopped, expected }
    }

    /// The pads each accepted net must join, through the accepted terminal-to-pad mapping, keyed
    /// by the footprint reference and pad number the copper plots write.
    ///
    /// Each of these becomes an `out_of_sync` gap, so the verdict cannot pass: a reference that
    /// names more than one placed footprint, whose pads the plots cannot tell apart; a pending
    /// schematic change, removal or unknown accepted state; a part on a net without a placed
    /// footprint; a net terminal mapped to no pad; and a pad claimed by two expected groups.
    /// The first group to claim a pad keeps it. Without an accepted netlist the result has gaps
    /// but no groups or pads, and still lists the placed references.
    pub(crate) fn expected_connectivity(self) -> Expected {
        let mut expected = Expected::default();
        let out_of_sync = |message: String| Gap { kind: GapKind::OutOfSync, message };
        let mut references = BTreeMap::new();
        let mut placed = BTreeMap::<String, usize>::new();
        for footprint in self.footprints() {
            *placed.entry(footprint.reference.to_string()).or_default() += 1;
            if let Some(component) = self.placement(&footprint.id).and_then(crate::board::Footprint::schematic_owner) {
                references.insert(format!("component-{component}"), footprint.reference.clone().into_owned());
            }
        }
        for (reference, _) in placed.iter().filter(|(_, count)| **count > 1) {
            expected.gaps.push(out_of_sync(format!(
                "{reference} names more than one footprint on the board, so the copper plots cannot tell their pads apart."
            )));
        }
        // Known before the netlist, so a missing baseline does not make placed pads look foreign.
        expected.references = references.values().cloned().collect();
        let export = match self.netlist() {
            Ok(export) => export,
            Err(message) => {
                expected.gaps.push(out_of_sync(message));
                return expected;
            }
        };
        for finding in &export.findings {
            if matches!(finding["kind"].as_str(), Some("pending_update" | "update_unavailable" | "pending_net" | "pending_removal")) {
                expected.gaps.push(out_of_sync(finding["message"].as_str().unwrap_or("The schematic and board differ.").to_owned()));
            }
        }
        let netlist = &export.netlist;
        let mut reported = BTreeSet::new();
        // The pads of one terminal, keyed as the plots name them. A part on a net with no
        // footprint, or without a placed one, and a net terminal mapped to no pad, have no
        // copper to check: each is reported once. Power symbols have no copper of their own.
        let mut pads_of = |part: &str, terminal: &str, on_net: bool| -> Vec<PadKey> {
            let Some(component) = netlist.components.iter().find(|component| component.id == part) else { return Vec::new() };
            if component.kind == crate::netlist::ComponentKind::Power {
                return Vec::new();
            }
            let Some(reference) = references.get(part) else {
                if (component.package.is_some() || on_net) && reported.insert(part.to_owned()) {
                    let missing = if component.package.is_some() { "no placed footprint" } else { "no footprint on the board" };
                    expected.gaps.push(out_of_sync(format!("{} has {missing}, so its pads cannot be checked.", component.reference)));
                }
                return Vec::new();
            };
            let pads: Vec<PadKey> = component
                .terminals
                .iter()
                .find(|info| info.terminal == terminal)
                .and_then(|info| info.pads.as_ref())
                .into_iter()
                .flatten()
                .map(|pad| (reference.clone(), pad.clone()))
                .collect();
            if pads.is_empty() && on_net && reported.insert(format!("{part}:{terminal}")) {
                expected.gaps.push(out_of_sync(format!(
                    "Terminal {terminal} of {} is on a net but maps to no pad, so its connection cannot be checked.",
                    component.reference
                )));
            }
            pads
        };
        let mut groups = Vec::new();
        let mut members = Vec::new();
        for net in &netlist.nets {
            groups.push(Group { net: NetRef { net: Some(net.name.clone()), net_id: net.id }, is_net: true });
            for terminal in &net.terminals {
                members.extend(pads_of(&terminal.part, &terminal.terminal, true).into_iter().map(|key| (key, groups.len() - 1)));
            }
        }
        for terminal in &netlist.unconnected {
            groups.push(Group { net: NetRef { net: None, net_id: None }, is_net: false });
            members.extend(pads_of(&terminal.part, &terminal.terminal, false).into_iter().map(|key| (key, groups.len() - 1)));
        }
        let mut assigned = BTreeMap::new();
        let mut conflicts = BTreeSet::new();
        for (key, group) in members {
            match assigned.get(&key) {
                None => {
                    assigned.insert(key, group);
                }
                Some(&first) if first != group && conflicts.insert(key.clone()) => {
                    let (reference, pad) = &key;
                    expected.gaps.push(out_of_sync(format!("Pad {pad} of {reference} is expected on two different nets.")));
                }
                Some(_) => {}
            }
        }
        expected.groups = groups;
        expected.pads = assigned;
        expected
    }

    /// The copper layer count of the board setup, whether it has plated through or non-plated
    /// holes, and the layer pairs of its blind and buried via files. Fails without a board setup,
    /// when a drill size cannot be written, or when a via ends on a layer that is not copper.
    fn required_files(self) -> Result<Required, String> {
        let setup = self.setup().ok_or("The board has no setup, so its copper layers are unknown.")?;
        let (through, spans) = self.plated_drill_files(&super::super::copper_order(setup))?;
        let plated_spans = spans.into_keys().map(|span| span.map(|layer| u8::try_from(layer).unwrap_or(u8::MAX))).collect();
        let copper_layers = setup.layers().iter().filter(|layer| layer.purpose == crate::board::setup::LayerPurpose::Copper).count();
        Ok(Required { copper_layers, plated_drill: !through.is_empty(), plated_spans, non_plated_drill: !self.non_plated_drill_hits()?.is_empty() })
    }
}

/// Each required file the package lacks, and any copper plot or via drill file beyond the
/// board's layer count.
/// An open or empty profile is unsupported construction.
fn missing_files(package: &Package, required: Required) -> Vec<Gap> {
    let mut gaps = Vec::new();
    let missing = |message: String| Gap { kind: GapKind::MissingFile, message };
    let plotted: BTreeSet<u8> = package.layers.iter().filter_map(|layer| layer.copper).collect();
    for number in 1..=required.copper_layers {
        if u8::try_from(number).ok().is_none_or(|number| !plotted.contains(&number)) {
            gaps.push(missing(format!("The package has no copper plot for layer L{number}.")));
        }
    }
    if let Some(extra) = plotted.iter().find(|&&number| usize::from(number) > required.copper_layers) {
        gaps.push(Gap {
            kind: GapKind::OutOfSync,
            message: format!("The package plots copper layer L{extra}, but the board has {} copper layers.", required.copper_layers),
        });
    }
    if let Some([first, last]) = package.layers.iter().filter_map(|layer| layer.drilled).find(|[_, last]| usize::from(*last) > required.copper_layers)
    {
        gaps.push(Gap {
            kind: GapKind::OutOfSync,
            message: format!("The package drills vias from L{first} to L{last}, but the board has {} copper layers.", required.copper_layers),
        });
    }
    let has = |role: LayerRole| package.layers.iter().any(|layer| layer.role == role);
    if !has(LayerRole::Profile) {
        gaps.push(missing("The package has no board profile, so the board's extent is unknown.".into()));
    }
    if required.plated_drill && !package.layers.iter().any(|layer| layer.role == LayerRole::PlatedDrill && layer.drilled.is_none()) {
        gaps.push(missing("The board has plated holes, but the package has no plated drill file.".into()));
    }
    for &[first, last] in &required.plated_spans {
        if !package.layers.iter().any(|layer| layer.role == LayerRole::PlatedDrill && layer.drilled == Some([first, last])) {
            gaps.push(missing(format!("The board has vias from L{first} to L{last}, but the package has no plated drill file for them.")));
        }
    }
    if required.non_plated_drill && !has(LayerRole::NonPlatedDrill) {
        gaps.push(missing("The board has non-plated holes, but the package has no non-plated drill file.".into()));
    }
    for finding in &package.findings {
        if matches!(finding, super::Finding::OpenOutline { .. } | super::Finding::EmptyOutline) {
            gaps.push(Gap {
                kind: GapKind::UnsupportedGeometry,
                message: "The board profile is not closed, so the board's extent is unknown.".into(),
            });
        }
    }
    gaps
}

impl Report {
    /// A report that stops before comparing copper, with the expected net and pad counts.
    fn incomplete(expected: &Expected, mut gaps: Vec<Gap>, mut checked: Counts) -> Self {
        let mut incomplete = expected.gaps.clone();
        incomplete.append(&mut gaps);
        checked.nets = expected.groups.iter().filter(|group| group.is_net).count();
        checked.pads = expected.pads.len();
        Self { verdict: Verdict::Incomplete, opens: Vec::new(), shorts: Vec::new(), missing_pads: Vec::new(), incomplete, checked }
    }
}

/// Compare the found copper groups with the expected nets.
///
/// An expected net whose found pads lie in more than one group is an open; a found group holding
/// pads of more than one expected group is a short; an expected pad no plot names, or whose
/// marks all lie outside the profile or in non-plated openings, is missing.
/// Every mark the plots give one pad name must reach its net: a name whose marks lie in several
/// groups, such as a split pad or two footprints plotted with one reference, lists the pad in
/// each of the open's fragments.
/// Pads the plots name with a reference the board does not place mean the package and board
/// differ, which is a gap. Pads of a placed reference that no terminal uses, and pads plotted
/// without a pin number, are not compared. The verdict is `incomplete` whenever the expected side
/// has gaps, otherwise `mismatch` when any finding exists and `match` when none does.
fn compare(expected: &Expected, found: &Extracted) -> Report {
    let pad_ref = |(reference, pad): &PadKey| PadRef { reference: reference.clone(), pad: pad.clone() };
    let mut gaps = expected.gaps.clone();
    let foreign: BTreeSet<&str> =
        found.pads.keys().map(|(reference, _)| reference.as_str()).filter(|reference| !expected.references.contains(*reference)).collect();
    if !foreign.is_empty() {
        let list = foreign.into_iter().collect::<Vec<_>>().join(", ");
        gaps.push(Gap { kind: GapKind::OutOfSync, message: format!("The package names pads of {list}, which the board does not place.") });
    }

    // Found groups of each expected group, and expected groups of each found group.
    let mut by_expected = BTreeMap::<usize, BTreeMap<usize, Vec<PadRef>>>::new();
    let mut by_found = BTreeMap::<usize, BTreeMap<usize, Vec<PadRef>>>::new();
    let mut missing_pads = Vec::new();
    for (key, &group) in &expected.pads {
        match found.pads.get(key) {
            Some(roots) if !roots.is_empty() => {
                for &copper in roots {
                    by_expected.entry(group).or_default().entry(copper).or_default().push(pad_ref(key));
                    by_found.entry(copper).or_default().entry(group).or_default().push(pad_ref(key));
                }
            }
            _ => missing_pads.push(MissingPad { net: expected.groups[group].net.clone(), pad: pad_ref(key) }),
        }
    }
    missing_pads.sort_by(|a, b| a.pad.cmp(&b.pad));

    let mut opens = Vec::new();
    for (group, pieces) in by_expected.into_iter().filter(|(_, pieces)| pieces.len() > 1) {
        let mut fragments: Vec<Vec<PadRef>> = pieces.into_values().collect();
        for fragment in &mut fragments {
            fragment.sort();
        }
        fragments.sort();
        opens.push(Open { net: expected.groups[group].net.clone(), fragments });
    }
    let mut shorts: Vec<Short> = by_found
        .into_values()
        .filter(|groups| groups.len() > 1)
        .map(|groups| Short {
            nets: groups
                .into_iter()
                .map(|(group, mut pads)| {
                    pads.sort();
                    ShortNet { net: expected.groups[group].net.clone(), pads }
                })
                .collect(),
        })
        .collect();
    shorts.sort_by(|a, b| a.nets.first().map(|net| &net.pads).cmp(&b.nets.first().map(|net| &net.pads)));

    let verdict = if !gaps.is_empty() {
        Verdict::Incomplete
    } else if opens.is_empty() && shorts.is_empty() && missing_pads.is_empty() {
        Verdict::Match
    } else {
        Verdict::Mismatch
    };
    let checked = Counts {
        nets: expected.groups.iter().filter(|group| group.is_net).count(),
        pads: expected.pads.len(),
        copper_layers: found.copper_layers.clone(),
        plated_holes: found.plated_holes,
        non_plated_holes: found.non_plated_holes,
    };
    Report { verdict, opens, shorts, missing_pads, incomplete: gaps, checked }
}

impl Session {
    /// The `pcb.check_fabrication_connectivity` reply: the addressed board's check of the package
    /// given as `package` (a base64 ZIP) or `files` (generated members, packed with a fresh
    /// manifest). Exactly one is required. Fails when no project or board is open, or when the
    /// input cannot be decoded or packed; an unreadable package is an `incomplete` verdict.
    pub(crate) fn fabrication_connectivity_report(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        let view = project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        let zip = package_bytes(params)?;
        serde_json::to_value(view.check_fabrication_connectivity(&zip)).map_err(|error| CommandError::Unavailable(error.to_string()))
    }

    /// Refuse the errors [`Self::fabrication_connectivity_report`] would, a missing project or
    /// board and a `package` or `files` that cannot be decoded or packed, without reading the
    /// package or checking copper, so the shared command path validates cheaply.
    pub(crate) fn validate_fabrication_connectivity(&self, params: &Value) -> Result<(), CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_board(params.get("board").and_then(Value::as_str))?;
        project.board_view(target).ok_or_else(|| CommandError::Unavailable("board unavailable".into()))?;
        package_bytes(params).map(drop)
    }
}

/// Decode `package` or pack `files` into ZIP bytes. Exactly one must be present.
fn package_bytes(params: &Value) -> Result<Vec<u8>, CommandError> {
    use base64::Engine as _;
    let invalid = |message: &str| CommandError::InvalidParams(message.into());
    match (params.get("package").filter(|value| !value.is_null()), params.get("files").filter(|value| !value.is_null())) {
        (Some(package), None) => {
            let text = package.as_str().ok_or_else(|| invalid("`package` must be base64 text"))?;
            let bytes =
                base64::engine::general_purpose::STANDARD.decode(text).map_err(|_| invalid("`package` must be the base64 of a fabrication ZIP"))?;
            if bytes.len() > MAX_TRANSPORT_BYTES {
                return Err(invalid("`package` must decode to at most 8 MiB"));
            }
            Ok(bytes)
        }
        (None, Some(files)) => {
            let files: Vec<Output> =
                serde_json::from_value(files.clone()).map_err(|_| invalid("`files` must list objects with `name` and `contents`"))?;
            if files.is_empty() || files.len() > MAX_FILES {
                return Err(CommandError::InvalidParams(format!("`files` must list 1 to {MAX_FILES} files")));
            }
            if files.iter().map(|file| file.contents.len()).sum::<usize>() > MAX_TRANSPORT_BYTES {
                return Err(invalid("`files` contents must total at most 8 MiB"));
            }
            super::super::zip(&files).map_err(|error| CommandError::InvalidParams(format!("`files` cannot be packed: {error}")))
        }
        _ => Err(invalid("Give exactly one of `package` or `files`")),
    }
}
