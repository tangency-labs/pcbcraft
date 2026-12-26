//! Exchange two placed units of one component that its symbol declares equivalent.
//!
//! Both drawings and their wires stay where they are. The unit behind each drawing changes, so
//! every wire ends on the other unit's corresponding pin. The board keeps its accepted pad nets
//! until the next reviewed Update PCB.
use super::{GateMember, PartInstance, SymbolPlacement, Terminal, WireEndpoint};
use crate::{CommandError, Project, Session, package_completion::rebind_units};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

/// Swap two declared equivalent units of one component in one undo step.
pub const SWAP_UNITS: &str = "schematic.swap_units";

const WOULD_LOSE: &str = "Swapping these units would lose board relation references. \
    Delete the relations listed in the details, swap the units, then add them again.";
const REMAP_REQUIRED: &str = "Swapping these units changes references that board relations pin. \
    Delete the relations listed in the details, swap the units, then add them again.";

/// One drawing and the unit it shows before and after the swap.
#[derive(Clone, Debug, Serialize)]
struct UnitChange {
    symbol: String,
    sheet: Uuid,
    from_unit: String,
    to_unit: String,
}

/// One drawn pin whose physical pin changes, with the package pads behind both. The pad lists
/// are empty while the component has no footprint.
#[derive(Clone, Debug, Serialize)]
struct PinChange {
    symbol: String,
    from: String,
    to: String,
    from_pads: Vec<String>,
    to_pads: Vec<String>,
    /// The net drawn at this pin, which moves from the `from` pin to the `to` pin.
    #[serde(skip_serializing_if = "Option::is_none")]
    net: Option<String>,
}

/// What a swap changes, as the command replies under `unit_swap`.
#[derive(Clone, Debug, Serialize)]
struct Report {
    component: String,
    reference: String,
    units: [UnitChange; 2],
    pins: Vec<PinChange>,
    /// Pins both units share, such as a common supply. They keep their physical pin.
    shared_pins: Vec<String>,
}

/// A checked swap: its report, each drawing's new unit slot, and every renumbered terminal.
struct Plan {
    report: Report,
    slots: BTreeMap<u64, (u64, usize)>,
    terminals: BTreeMap<Terminal, Terminal>,
    /// The same exchange by pin number, for records that name the component's pins.
    pins: BTreeMap<String, String>,
    component: u64,
}

/// Why a swap that the symbol allows cannot run on this component, naming the pin concerned.
fn refusal(project: &Project, part: &PartInstance, moved: &[&str]) -> Option<String> {
    let reference = part.reference();
    if part.designator_locked() {
        return Some(format!("{reference} has a locked designator. Unlock it before swapping its units."));
    }
    if let Some(pin) = moved.iter().find(|pin| part.no_connects.contains_key(**pin)) {
        return Some(format!("Pin {pin} of {reference} has a no-connect mark. Remove the mark before swapping its unit."));
    }
    moved.iter().find_map(|pin| {
        let function = project.pin_function(part, pin)?;
        Some(format!("Pin {pin} of {reference} uses the alternate function {function}. Select its primary function before swapping its unit."))
    })
}

/// Whether both units draw the same body and have each pair of corresponding pins at the same
/// place, so the drawing can stay and its wires still end on pins.
fn same_drawing(a: &SymbolPlacement, b: &SymbolPlacement, rows: (&GateMember, &GateMember)) -> bool {
    let (first, second) = (a.unit_definition(), b.unit_definition());
    let pin = |unit: &'_ super::SymbolUnit, id: &str| unit.pins().iter().find(|pin| pin.number == id).map(|pin| (pin.offset, pin.appearance.clone()));
    first.drawing == second.drawing && rows.0.terminals.iter().zip(&rows.1.terminals).all(|(from, to)| pin(first, from) == pin(second, to))
}

impl Project {
    /// The placed units on any sheet that the symbol declares equivalent to the unit drawn by
    /// `symbol`, as symbol ID and displayed reference in unit order. Empty for an unknown symbol
    /// or one without a gate swap group. A listed unit can still be refused for a lock or mark.
    pub fn swappable_units(&self, symbol: &str) -> Vec<(String, String)> {
        let Some((placed, part)) = self.all_symbols().find(|placed| placed.id() == symbol).and_then(|placed| Some((placed, self.component(placed)?)))
        else {
            return Vec::new();
        };
        if placed.definition.swap_groups().gates.is_empty() {
            return Vec::new();
        }
        let mut units: Vec<_> = self
            .all_symbols()
            .filter(|other| other.component == placed.component && placed.definition.gate_swap_pair(&placed.unit, &other.unit).is_ok())
            .collect();
        units.sort_by_key(|other| other.unit_index);
        units.into_iter().map(|other| (other.id(), other.display_reference(part.reference()))).collect()
    }

    /// Check a swap of the units drawn by `symbol` and `with`. Refuses unknown symbols, two
    /// components, units outside one declared gate group, units drawn differently, a locked
    /// designator, and a no-connect mark or selected alternate function on a pin that would
    /// change. Pins shared by both units keep their number, so marks on them do not matter.
    fn unit_swap_plan(&self, symbol: &str, with: &str) -> Result<Plan, CommandError> {
        let find = |id: &str| {
            self.sheets
                .iter()
                .find_map(|sheet| Some((sheet.sheet_id, sheet.symbols.iter().find(|placed| placed.id() == id)?)))
                .ok_or_else(|| CommandError::NotFound(format!("Unknown symbol `{id}`.")))
        };
        let (a, b) = (find(symbol)?, find(with)?);
        let invalid = CommandError::InvalidParams;
        if a.1.ordinal == b.1.ordinal {
            return Err(invalid("Choose two different units to swap.".into()));
        }
        if a.1.component != b.1.component {
            return Err(invalid("These units belong to different components. Only units of one component can be swapped.".into()));
        }
        let part = self.component(a.1).ok_or_else(|| CommandError::NotFound("This symbol has no component.".into()))?;
        let rows = part
            .definition
            .gate_swap_pair(&a.1.unit, &b.1.unit)
            .map_err(|_| invalid(format!("The symbol of {} does not declare units {} and {} equivalent.", part.reference(), a.1.unit, b.1.unit)))?;
        if !same_drawing(a.1, b.1, rows) {
            return Err(invalid(format!(
                "Units {} and {} of {} are drawn differently, so their wires could not stay in place.",
                a.1.unit,
                b.1.unit,
                part.reference()
            )));
        }
        let moves: BTreeMap<_, _> = rows
            .0
            .terminals
            .iter()
            .zip(&rows.1.terminals)
            .filter(|(from, to)| from != to)
            .flat_map(|(from, to)| [(from.clone(), to.clone()), (to.clone(), from.clone())])
            .collect();
        let (shared, changed): (Vec<_>, Vec<_>) = rows.0.terminals.iter().zip(&rows.1.terminals).partition(|(from, to)| from == to);
        let moved: Vec<_> = changed.iter().flat_map(|(from, to)| [from.as_str(), to.as_str()]).collect();
        if let Some(reason) = refusal(self, part, &moved) {
            return Err(invalid(reason));
        }
        let packages = self.effective_package_assignments();
        let mapping = packages.get(&a.1.component).map(|package| &package.mapping);
        let pads = |pin: &str| mapping.and_then(|mapping| mapping.get(pin)).map(|pads| pads.pads().to_vec()).unwrap_or_default();
        let graph = self.named_connectivity(true);
        let mut terminals = BTreeMap::new();
        let mut pins = Vec::new();
        let back = changed.iter().map(|(from, to)| (*to, *from));
        for (placed, target, from, to) in changed.iter().map(|(from, to)| (a.1, b.1, *from, *to)).chain(back.map(|(from, to)| (b.1, a.1, from, to))) {
            let ends = Terminal::from_number(placed.ordinal, placed.unit_definition(), from).zip(Terminal::from_number(
                placed.ordinal,
                target.unit_definition(),
                to,
            ));
            let Some((old, new)) = ends else {
                return Err(invalid(format!("Pins {from} and {to} of {} cannot be exchanged.", part.reference())));
            };
            terminals.insert(old, new);
            let net = graph.net_index_for_endpoint(WireEndpoint::Terminal(old)).and_then(|index| graph.borrowed_net_name(index)).map(str::to_owned);
            pins.push(PinChange { symbol: placed.id(), from: from.clone(), to: to.clone(), from_pads: pads(from), to_pads: pads(to), net });
        }
        let unit = |(sheet, from): (Uuid, &SymbolPlacement), to: &SymbolPlacement| UnitChange {
            symbol: from.id(),
            sheet,
            from_unit: from.unit.clone(),
            to_unit: to.unit.clone(),
        };
        Ok(Plan {
            report: Report {
                component: part.id(),
                reference: part.reference().to_owned(),
                units: [unit(a, b.1), unit(b, a.1)],
                pins,
                shared_pins: shared.into_iter().map(|(pin, _)| pin.clone()).collect(),
            },
            slots: BTreeMap::from([(a.1.ordinal, (a.1.component, b.1.unit_index)), (b.1.ordinal, (a.1.component, a.1.unit_index))]),
            terminals,
            pins: moves,
            component: a.1.component,
        })
    }
}

impl Session {
    /// Swap two units as one undo step, or with `dry_run` report the same change without
    /// editing. The whole candidate is prepared either way, so a preview meets every refusal the
    /// edit would. Each net keeps its name, identity and class with its wires, and
    /// comments, probes, accepted open pins and decoupling ties follow the drawn pin.
    pub(crate) fn swap_units(&mut self, params: &Value) -> Result<Value, CommandError> {
        self.authorize_command(SWAP_UNITS)?;
        self.refuse_stale(SWAP_UNITS, params)?;
        self.validate_project_command(SWAP_UNITS, params)?;
        self.check_revision(params)?;
        let before = self.snapshot().ok_or_else(|| CommandError::Unavailable("no project is open".into()))?;
        let symbol = |name: &str| params[name].as_str().unwrap_or_default();
        let plan = before.unit_swap_plan(symbol("symbol"), symbol("with"))?;
        let mut next = (*before).clone();
        rebind_units(&mut next, &plan.slots, &plan.terminals);
        // Records by component pin follow the drawing too, as its wires do.
        crate::no_connect::follow_open_pins(&mut next.erc_waivers, &plan.report.component, &plan.pins);
        crate::decoupling::follow_pins(&mut next.decoupling, plan.component, &plan.pins);
        next.validate_simulation_setups().map_err(CommandError::InvalidParams)?;
        let prepared = self.prepare_with_reconcile(next, &crate::board::relations::RelationInput::default(), |candidate, _| {
            candidate.rekey_nets(&before, &plan.terminals, "Swapping these units")
        })?;
        prepared.disclosure.refuse_decisions(WOULD_LOSE, REMAP_REQUIRED)?;
        let dry_run = params["dry_run"].as_bool() == Some(true);
        if !dry_run {
            self.publish(prepared);
            self.report_committed(SWAP_UNITS, params);
        }
        let mut reply = json!({"revision": self.revision, "unit_swap": plan.report});
        if dry_run {
            reply["dry_run"] = json!(true);
        }
        Ok(reply)
    }
}
