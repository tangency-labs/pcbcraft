//! Read-only Power Tree dialog displaying the deterministic engine power tree and JSON.
//!
//! Reads directly from the immutable project snapshot via [`Project::power_tree`] without
//! editing authored state, revision or undo history.

use crate::{Dialog, PcbApp};
use egui::Ui;
use pcbcraft_chrome::{controls, shell};
use pcbcraft_engine::{
    Project,
    erc::power_tree::{
        ConverterBranch, NodeComponent, PowerTree, PowerTreeNode, ReferenceReason, SupplyRangeInfo, TerminalPin, VoltageInfo, VoltageRefInfo,
        VoltageStatus,
    },
};
use std::sync::Arc;

/// Cached power tree and deterministic JSON for one immutable project snapshot and revision.
struct CachedTree {
    project: Arc<Project>,
    revision: u64,
    result: Result<BuiltTree, String>,
}

struct BuiltTree {
    tree: PowerTree,
    json: String,
}

impl std::fmt::Debug for CachedTree {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CachedTree").field("revision", &self.revision).finish()
    }
}

/// Session-local dialog state for the read-only Power Tree view.
#[derive(Debug, Default)]
pub(super) struct View {
    cached: Option<CachedTree>,
    copied: bool,
    #[cfg(test)]
    pub(super) builds: usize,
}

impl View {
    /// Return the cached deterministic JSON if the tree built cleanly.
    #[cfg(test)]
    pub(super) fn cached_json(&self) -> Option<&str> {
        self.cached.as_ref()?.result.as_ref().ok().map(|built| built.json.as_str())
    }
}

impl PcbApp {
    /// Open the read-only Power Tree dialog for the current project without modifying state.
    pub(super) fn open_power_tree(&mut self) {
        if self.session.project().is_none() {
            return;
        }
        self.dialog = Dialog::PowerTree(Box::default());
    }

    /// Render the read-only Power Tree dialog in shared modal chrome.
    pub(super) fn power_tree_dialog(&mut self, ctx: &egui::Context, mut view: Box<View>) {
        let snapshot = self.session.snapshot();
        let revision = self.session.revision();
        match snapshot {
            Some(project) => {
                let hit = view.cached.as_ref().is_some_and(|cached| Arc::ptr_eq(&cached.project, &project) && cached.revision == revision);
                if !hit {
                    let result = project.power_tree(revision).and_then(|tree| {
                        let json = serde_json::to_string_pretty(&tree).map_err(|error| error.to_string())?;
                        Ok(BuiltTree { tree, json })
                    });
                    view.cached = Some(CachedTree { project, revision, result });
                    view.copied = false;
                    #[cfg(test)]
                    {
                        view.builds += 1;
                    }
                }
            }
            None => {
                view.cached = None;
                view.copied = false;
            }
        }

        let (mut close, mut copy_json) = (false, None::<String>);
        let closing = shell::dialog_width(ctx, "power_tree", "Power Tree", 580., |ui| match view.cached.as_ref().map(|cached| &cached.result) {
            Some(Ok(built)) => {
                let tree = &built.tree;
                let s = &tree.summary;
                ui.label(shell::dim(format!("Revision {}", tree.revision)));
                ui.label(format!(
                    "Rails: {} · Converters: {} · Loads: {} · Sources: {} · Reference nets: {} · Unresolved: {}",
                    s.rails, s.converters, s.loads, s.sources, s.reference_nets, s.unresolved
                ));
                egui::ScrollArea::vertical().max_height(360.).show(ui, |ui| {
                    if tree.roots.is_empty() && tree.reference_nets.is_empty() && tree.unresolved.is_empty() {
                        ui.label(shell::dim("No declared power rails, reference nets or power pins in this schematic."));
                    } else {
                        if !tree.roots.is_empty() {
                            ui.add_space(4.);
                            ui.label(egui::RichText::new("Rails & hierarchy").strong());
                            for root in &tree.roots {
                                render_rail_node(ui, root, 0);
                            }
                        }
                        for converter in tree.converters.iter().filter(|c| c.input_rails.is_empty()) {
                            ui.label(format!("Converter {} ({}) — no connected input", converter.reference, converter.value));
                        }
                        if !tree.reference_nets.is_empty() {
                            ui.add_space(6.);
                            ui.label(egui::RichText::new("Reference nets").strong());
                            for reference in &tree.reference_nets {
                                let reason = match reference.reason {
                                    ReferenceReason::ZeroVoltageRule => "0 V DC vs earth rule",
                                    ReferenceReason::VoltageReferenceTarget => "voltage reference target",
                                    ReferenceReason::Both => "0 V DC vs earth rule & reference target",
                                };
                                ui.label(format!("{} — {reason}", reference.name));
                            }
                        }
                        if !tree.unresolved.is_empty() {
                            ui.add_space(6.);
                            ui.label(egui::RichText::new("Missing or unresolved evidence").strong());
                            for item in &tree.unresolved {
                                ui.label(&item.detail);
                            }
                        }
                    }
                });
                if view.copied {
                    ui.label(shell::dim("Copied deterministic JSON."));
                }
                ui.horizontal(|ui| {
                    if controls::named_button(ui, true, "Copy JSON", crate::dialog_target!("power_tree", "copy_json")).clicked() {
                        copy_json = Some(built.json.clone());
                    }
                    close = controls::named_button(ui, true, "Close", crate::dialog_target!("power_tree", "close")).clicked();
                });
            }
            Some(Err(error)) => {
                ui.label(format!("Power tree unavailable: {error}"));
                ui.horizontal(|ui| {
                    close = controls::named_button(ui, true, "Close", crate::dialog_target!("power_tree", "close")).clicked();
                });
            }
            None => {
                ui.label(shell::dim("No project open."));
                ui.horizontal(|ui| {
                    close = controls::named_button(ui, true, "Close", crate::dialog_target!("power_tree", "close")).clicked();
                });
            }
        });

        if let Some(json) = copy_json {
            ctx.copy_text(json);
            view.copied = true;
            ctx.request_repaint();
        }
        if !close && !closing {
            self.dialog = Dialog::PowerTree(view);
        }
    }
}

fn render_rail_node(ui: &mut Ui, node: &PowerTreeNode, depth: usize) {
    let indent = (depth as f32) * 16.0;
    ui.horizontal(|ui| {
        if indent > 0.0 {
            ui.add_space(indent);
        }
        ui.label(format_rail_line(node));
    });

    let child_indent = ((depth + 1) as f32) * 16.0;
    for source in &node.sources {
        ui.horizontal(|ui| {
            ui.add_space(child_indent);
            ui.label(format_component_line("Source", source));
        });
    }
    for sym in &node.power_symbols {
        ui.horizontal(|ui| {
            ui.add_space(child_indent);
            ui.label(format!("Power symbol {} ({}) [pin {}]", sym.reference, sym.value, sym.terminal));
        });
    }
    for load in &node.loads {
        ui.horizontal(|ui| {
            ui.add_space(child_indent);
            ui.label(format_component_line("Load", load));
        });
    }
    for converter in &node.converters {
        ui.horizontal(|ui| {
            ui.add_space(child_indent);
            ui.label(format_converter_line(converter));
        });
        for output in &converter.outputs {
            render_rail_node(ui, output, depth + 2);
        }
    }
}

fn format_rail_line(node: &PowerTreeNode) -> String {
    let voltage = match (&node.voltage, node.voltage_status) {
        (Some(info), _) => format_voltage(info),
        (None, VoltageStatus::ConflictingClasses) => "unresolved voltage declarations".into(),
        (None, _) => "voltage missing".into(),
    };
    let mut tags = Vec::new();
    if !node.driven {
        tags.push("undriven");
    }
    if node.cycle {
        tags.push("cycle");
    }
    if node.shared_reference {
        tags.push("shared");
    }
    if tags.is_empty() { format!("Rail {} ({voltage})", node.name) } else { format!("Rail {} ({voltage}) [{}]", node.name, tags.join(", ")) }
}

fn format_voltage(info: &VoltageInfo) -> String {
    let basis = if info.basis == "dc" { "DC" } else { "peak AC" };
    let reference = match &info.reference {
        VoltageRefInfo::Earth => "earth".to_owned(),
        VoltageRefInfo::Net { name: Some(name), .. } => name.clone(),
        VoltageRefInfo::Net { net, name: None } => net.to_string(),
    };
    let review = if info.review == "current" { "" } else { ", needs review" };
    format!("{} {} {basis} vs {reference}{review}", info.magnitude.value, info.magnitude.unit)
}

fn format_component_line(role: &str, component: &NodeComponent) -> String {
    let pins = format_pins(&component.terminals);
    let dnp = if component.do_not_populate { " [DNP]" } else { "" };
    format!("{role} {} ({}){dnp}{pins}", component.reference, component.value)
}

fn format_converter_line(converter: &ConverterBranch) -> String {
    let pins = format_pins(&converter.input_terminals);
    let dnp = if converter.do_not_populate { " [DNP]" } else { "" };
    let mut tags = Vec::new();
    if converter.cycle {
        tags.push("cycle");
    }
    if converter.shared_reference {
        tags.push("shared converter");
    }
    let link = if tags.is_empty() { String::new() } else { format!(" [{}]", tags.join(", ")) };
    format!("Converter {} ({}){dnp}{pins}{link}", converter.reference, converter.value)
}

fn format_pins(pins: &[TerminalPin]) -> String {
    let mut parts = Vec::new();
    for pin in pins {
        if let Some(range) = &pin.supply_range {
            parts.push(format!("pin {}: {}", pin.terminal, format_supply_range(range)));
        } else {
            parts.push(format!("pin {}", pin.terminal));
        }
    }
    if parts.is_empty() { String::new() } else { format!(" — {}", parts.join(", ")) }
}

fn format_supply_range(range: &SupplyRangeInfo) -> String {
    match (&range.supply_min, &range.supply_max) {
        (Some(min), Some(max)) => format!("{} {}..{} {}", min.value, min.unit, max.value, max.unit),
        (Some(min), None) => format!(">= {} {}", min.value, min.unit),
        (None, Some(max)) => format!("<= {} {}", max.value, max.unit),
        (None, None) => String::new(),
    }
}
