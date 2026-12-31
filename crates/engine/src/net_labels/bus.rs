//! Vector and group bus labels name ordered lists of individual member nets.
//!
//! A group such as `USB{DP DM}` qualifies names (`USB.DP`, `USB.DM`). A group
//! without a prefix, such as `{CLK D[0..7]}`, preserves existing member names.
//! An indexed range uses `PREFIX[FIRST..LAST]`, for example `D[0..7]`.
//! - `PREFIX` has at least one character, contains no brackets, whitespace or control
//!   characters, and does not end in a decimal digit (so `A1[0..3]` cannot be confused with
//!   `A[10..13]`);
//! - `FIRST` and `LAST` are whole numbers from 0 to 9999, written in decimal without a sign or
//!   leading zeros;
//! - the range runs in written order, ascending (`D[0..7]`) or descending (`D[7..0]`), and
//!   holds from 2 to [`MAX_WIDTH`] members;
//! - nothing follows the closing bracket.
//!
//! Member `i` is named `PREFIX` followed by `i` in decimal, so `D[0..7]` stands for D0 to D7.
//! The meaning comes from the label's `bus` style, never from its spelling: a local or global
//! label named `D[0..7]` still names one net with that literal name.
use super::*;

mod declaration;
pub(crate) use declaration::Declaration;

/// Read the members and their current nets for one bus label.
pub const INSPECT: &str = "schematic.inspect_bus_members";

/// Most members one bus label may carry.
pub const MAX_WIDTH: usize = 64;
/// Largest range index; four decimal digits keep member names short.
const MAX_INDEX: u32 = 9999;

/// Expand a bus name into its member names in written order, or explain why it is not a bus.
pub fn members(name: &str) -> Result<Vec<String>, String> {
    Declaration::parse(name).map(|d| d.members)
}

/// Expand one indexed range, preserving the written order and previous grammar.
fn vector(name: &str) -> Result<Vec<String>, String> {
    let (prefix, rest) = name.split_once('[').ok_or("a bus name has the form PREFIX[FIRST..LAST], for example D[0..7]")?;
    let range = rest.strip_suffix(']').ok_or("a bus name ends with its closing bracket, as in D[0..7]")?;
    if prefix.is_empty() {
        return Err("a bus name needs a prefix before the bracket, as in D[0..7]".into());
    }
    if prefix.chars().any(|c| c == ']' || c.is_whitespace() || c.is_control()) {
        return Err("a bus prefix cannot contain brackets, whitespace or control characters".into());
    }
    if prefix.ends_with(|c: char| c.is_ascii_digit()) {
        return Err("a bus prefix cannot end in a digit, because its member names would be ambiguous".into());
    }
    let (first, last) = range.split_once("..").ok_or("a bus range is written FIRST..LAST, as in [0..7]")?;
    let (first, last) = (index(first)?, index(last)?);
    let span = first.abs_diff(last);
    if span < 1 {
        return Err("a bus needs at least two members".into());
    }
    if span as usize >= MAX_WIDTH {
        return Err(format!("a bus carries at most {MAX_WIDTH} members"));
    }
    Ok((0..=span).map(|step| if first <= last { first + step } else { first - step }).map(|i| format!("{prefix}{i}")).collect())
}

/// Parse one range bound: 1–4 decimal digits, no sign and no leading zero.
fn index(text: &str) -> Result<u32, String> {
    let error = || format!("a bus index is a whole number from 0 to {MAX_INDEX} without leading zeros");
    if text.is_empty() || text.len() > 4 || !text.bytes().all(|b| b.is_ascii_digit()) || (text.len() > 1 && text.starts_with('0')) {
        return Err(error());
    }
    text.parse().map_err(|_| error())
}

impl Session {
    /// Resolve one bus on the addressed sheet and return its members without creating net identities.
    pub(crate) fn inspect_bus_members(&self, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        let target = project.resolve_sheet(params["sheet"].as_str())?;
        let sheet = project.for_sheet(target).ok_or_else(|| CommandError::NotFound("unknown schematic sheet".into()))?;
        let id = params["id"].as_str().and_then(|id| schematic::wiring::parse_id(id, "net-label-"));
        let label = sheet
            .net_labels()
            .iter()
            .find(|label| Some(label.id) == id)
            .ok_or_else(|| CommandError::NotFound("unknown net label on this sheet".into()))?;
        if label.style != Style::Bus {
            return Err(CommandError::InvalidParams("the requested net label is not a bus".into()));
        }

        let graph = sheet.borrowed_electrical_connectivity();
        let declaration = sheet.bus_declaration(&label.name).map_err(CommandError::InvalidParams)?;
        let resolved: Vec<_> = declaration
            .members
            .iter()
            .map(|name| {
                let net = sheet.member_contact(name).and_then(|end| graph.overview_net_index(end)).map(|index| graph.net_name(index));
                json!({"name":name,"net":net})
            })
            .collect();
        let mut result = json!({"revision": self.revision(), "sheet": target.id(), "id": label.object_id(), "name": label.name, "members": resolved});
        declaration.inspect_subgroups(&mut result);
        Ok(result)
    }
}

impl Project {
    /// Expand the authored grammar before resolving each scalar member. A
    /// variable value is a net name, never a second declaration to parse.
    pub(crate) fn bus_declaration(&self, name: &str) -> Result<Declaration, String> {
        let mut declaration = Declaration::parse(name)?;
        for member in &mut declaration.members {
            if let std::borrow::Cow::Owned(resolved) = self.resolved_net_name(member) {
                *member = resolved;
            }
        }
        Ok(declaration)
    }

    /// A projected port keeps the child sheet's variable bindings on both
    /// sides of the interface, including sheet-specific title and page fields.
    pub(crate) fn port_declaration(&self, label: &crate::hierarchy::Label) -> Result<Declaration, String> {
        if label.name.contains("${")
            && let Some(block) = self.sheet_symbols().iter().find(|block| self.sheet_pins(block).any(|pin| pin.label.id == label.id))
            && let Some(child) = self.child_sheet(block.id).and_then(|target| self.for_sheet(target))
        {
            return child.bus_declaration(&label.name);
        }
        self.bus_declaration(&label.name)
    }

    /// The first same-sheet anchor that gives a member name its net: an ordinary label, a
    /// hierarchical label, a power symbol, or a pin of a sheet symbol placed on this sheet.
    /// Every label or power anchor of one name on a sheet is already joined, so any of them
    /// identifies the same net. A sheet pin carries the name of its child-side hierarchical
    /// label, resolved in the child sheet. Sheet pins are not joined by name, so they are
    /// consulted only when no label or power anchor has the name, and the first matching pin
    /// in sheet-symbol order is used. Returns `None` when nothing on the sheet has the name.
    pub(crate) fn member_contact(&self, name: &str) -> Option<WireEndpoint> {
        self.member_contacts().find_map(|(candidate, end)| (candidate == name).then_some(end))
    }

    /// Enumerate scalar anchors in lookup order so the graph can index the first
    /// match for each member once per sheet, using the same priority as inspection.
    pub(crate) fn member_contacts(&self) -> impl Iterator<Item = (std::borrow::Cow<'_, str>, WireEndpoint)> {
        self.net_labels()
            .iter()
            .filter(|label| label.style.contact())
            .map(|label| (self.resolved_net_name(&label.name), WireEndpoint::NetLabel(label.id)))
            .chain(
                self.hierarchical_labels()
                    .iter()
                    .filter(|label| !label.bus)
                    .map(|label| (self.resolved_net_name(&label.name), WireEndpoint::Label(label.id))),
            )
            .chain(self.power_terminals().map(|(end, value, _)| (self.resolved_net_name(value), end)))
            .chain(self.sheet_symbols().iter().flat_map(move |block| {
                self.sheet_pins(block)
                    .filter(|pin| !pin.label.bus)
                    .map(move |pin| (self.resolved_sheet_pin_name(block, &pin.label.name), WireEndpoint::SheetPin(pin.label.id)))
            }))
    }
}
