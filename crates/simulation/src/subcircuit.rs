//! Preview a native symbol from the public ports of a SPICE subcircuit.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use dune_netlist::{IncludeLoader, Severity, deck::read_with_loader};
use pcbcraft_engine::library::{SYMBOL_FORMAT_V9, parse_symbol};
use pcbcraft_engine::schematic::{GRID_NM, PinAppearance, PinOrientation};
use serde_json::{Value, json};

/// A public SPICE declaration and its ordered mapping into native symbol terminals.
pub struct Subcircuit {
    pub name: String,
    /// Entries remain in declaration order when the display symbol is edited.
    pub ports: Vec<Port>,
}

/// A named SPICE port with an ordinal native ID that survives graphic rearrangement.
pub struct Port {
    pub name: String,
    pub terminal: String,
}

struct ModelTextOnly;

impl IncludeLoader for ModelTextOnly {
    fn load(&mut self, path: &Path, _limit: u64) -> Result<String, String> {
        Err(format!("Resolve the model dependency {} before previewing this symbol.", path.display()))
    }
}

/// Read public declarations before Dune elaborates the simulation netlist.
/// The supplied text can begin directly with a model declaration.
pub fn inspect_model(text: &str) -> Result<Vec<Subcircuit>, String> {
    let deck = read_with_loader(Path::new("model.cir"), format!("PCBcraft model preview\n{text}"), &mut ModelTextOnly);
    if let Some(diagnostic) = deck.diags.iter().find(|diagnostic| diagnostic.severity == Severity::Error) {
        return Err(diagnostic.message.clone());
    }
    let mut names = BTreeSet::new();
    let mut subcircuits = Vec::new();
    let mut depth = 0usize;
    let mut conditional_depth = 0usize;
    let mut in_control = false;
    for card in &deck.cards {
        let mut tokens =
            card.text.split(|c: char| c.is_ascii_whitespace() || matches!(c, '(' | ')' | ',')).filter(|word| !word.is_empty()).peekable();
        let Some(directive) = tokens.next() else { continue };
        let directive = directive.to_ascii_lowercase();
        if directive == ".control" {
            in_control = true;
        }
        if in_control {
            in_control = directive != ".endc";
            continue;
        }
        match directive.as_str() {
            ".if" => conditional_depth += 1,
            ".endif" => conditional_depth = conditional_depth.saturating_sub(1),
            ".end" => break,
            ".ends" => depth = depth.checked_sub(1).ok_or("A model has .ENDS without a corresponding .SUBCKT.")?,
            ".subckt" => {
                depth += 1;
                if depth != 1 {
                    continue;
                }
                if conditional_depth > 0 {
                    return Err("Select the model variant before previewing a conditional .SUBCKT declaration.".into());
                }
                let name = tokens.next().ok_or("A .SUBCKT declaration needs a name.")?;
                if !names.insert(name.to_ascii_lowercase()) {
                    return Err(format!("The model declares {name} more than once."));
                }
                let mut port_names = BTreeSet::new();
                let mut ports = Vec::new();
                while let Some(port) = tokens.next() {
                    if port.eq_ignore_ascii_case("params:") || port.contains('=') || tokens.peek().is_some_and(|next| next.starts_with('=')) {
                        break;
                    }
                    if !port_names.insert(port.to_ascii_lowercase()) {
                        return Err(format!("{name} declares port {port} more than once."));
                    }
                    ports.push(Port { name: port.to_owned(), terminal: (ports.len() + 1).to_string() });
                }
                subcircuits.push(Subcircuit { name: name.to_owned(), ports });
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Err("The model ends before its .SUBCKT declaration is closed.".into());
    }
    Ok(subcircuits)
}

impl Subcircuit {
    /// Create a validated native symbol document. Terminal IDs are ordinal
    /// bindings to the source declaration and are independent of pin names.
    pub fn symbol_document(&self, id: &str) -> Result<Value, String> {
        if self.ports.is_empty() {
            return Err(format!("{} declares no symbol ports.", self.name));
        }
        let left_count = self.ports.len().div_ceil(2);
        let right_count = self.ports.len() - left_count;
        let rows = i64::try_from(left_count).map_err(|_| "Too many subcircuit ports.")?;
        let pitch = GRID_NM;
        let half_height = (rows / 2 + 1) * pitch;
        let half_width = 6 * GRID_NM;
        let lead = PinAppearance::default();
        let terminals: Vec<_> =
            self.ports.iter().map(|port| json!({"id": port.terminal, "name": port.name, "electrical_type": "unspecified"})).collect();
        let pins = self
            .ports
            .iter()
            .enumerate()
            .map(|(index, port)| {
                let left = index < left_count;
                let (row, count) = if left { (index, left_count) } else { (index - left_count, right_count) };
                let row = i64::try_from(row).map_err(|_| "Too many subcircuit ports.")?;
                let count = i64::try_from(count).map_err(|_| "Too many subcircuit ports.")?;
                let orientation = if left { PinOrientation::Right } else { PinOrientation::Left };
                let x = if left { -half_width - lead.length_nm } else { half_width + lead.length_nm };
                Ok::<_, String>(json!({
                    "terminal": port.terminal,
                    "at_nm": [x, (row - count / 2) * pitch],
                    "appearance": PinAppearance { orientation, ..lead }
                }))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let document = json!({
            "format": SYMBOL_FORMAT_V9,
            "id": id,
            "revision": 1,
            "name": self.name,
            "reference_prefix": "U",
            "default_value": self.name,
            "terminals": terminals,
            "units": [{"id": "main", "pins": pins, "drawing": [
                {"type": "rect", "min_nm": [-half_width, -half_height], "max_nm": [half_width, half_height]}
            ]}]
        });
        parse_symbol(&document.to_string())?;
        Ok(document)
    }
}

impl Subcircuit {
    /// Resolve the nodes for an X instance in the source declaration's order.
    pub fn ordered_nodes<'a>(&self, by_terminal: &'a BTreeMap<String, String>) -> Result<Vec<&'a str>, String> {
        self.ports
            .iter()
            .map(|port| {
                by_terminal
                    .get(&port.terminal)
                    .map(String::as_str)
                    .ok_or_else(|| format!("{} port {} has no connection at terminal {}.", self.name, port.name, port.terminal))
            })
            .collect()
    }
}
