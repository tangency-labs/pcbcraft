//! Parameters: named values kept on the project and on each sheet, and the `@scope.Name`
//! references that texts use to show them. `${name}` document variables share the same
//! bounded expansion path and retain their authored spelling when context is unavailable.
//!
//! A reference always names its scope (`@project`, `@sheet` or `@instance`) and never falls back
//! to another scope. A value may hold references itself; they are resolved a few levels deep, so
//! a loop ends as an unknown reference. `@@` writes a literal `@`, and an `@` that is not
//! followed by a scope and a dot stays plain text, so an e-mail address in a note stays as typed.
//!
//! Every sheet has the standard parameters of [`SHEET_DEFAULTS`] without storing them: `Title`
//! shows the sheet name and the others show the project's value of the same name, so a value is
//! set once for the project and each sheet may override it. The project's standard parameters
//! ([`PROJECT_STANDARD`]) default to empty. Only values that differ from those defaults are
//! stored, so a project that never sets one saves the same bytes as before.
//!
//! Ported from Coline (`crates/format/src/parameter.rs`, `crates/model/src/params.rs` and
//! `crates/engine/src/commands/parameters.rs`, MIT OR Apache-2.0); see `ATTRIBUTION.md`.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde_json::{Value, json};

use crate::{CommandError, Param, ParamKind, Project, Session, SheetTarget};

/// Set, rename or remove one project or sheet parameter as one undo step.
pub const SET: &str = "parameter.set";
/// List a project's or sheet's parameters with their effective values.
pub const LIST: &str = "parameter.list";
/// Replace the parameter references in a text as a sheet would show it.
pub const RESOLVE: &str = "parameter.resolve";

/// A list of parameters: name to value, sorted by name.
pub type Parameters = BTreeMap<String, String>;

/// The most parameters one list may hold.
pub const MAX_PARAMETERS: usize = 256;
/// The longest parameter name, in bytes.
pub const MAX_NAME_LEN: usize = 64;
/// The longest parameter value, in bytes.
pub const MAX_VALUE_LEN: usize = 1000;
/// The longest text `parameter.resolve` accepts, in bytes.
pub const MAX_TEXT_LEN: usize = 4096;
/// How deep references inside parameter values are followed.
const MAX_DEPTH: usize = 8;
/// How many references one resolution expands in total. Depth alone does not bound the work: a
/// value naming itself several times would branch at every level.
const MAX_EXPANSIONS: usize = 256;
/// The longest text one resolution produces, in bytes.
const MAX_RESOLVED_LEN: usize = 64 * 1024;

/// The standard project parameters. They exist on every project and are empty until set.
pub const PROJECT_STANDARD: [&str; 4] = ["Revision", "Date", "Company", "DrawnBy"];

/// The standard sheet parameter names, in [`SHEET_DEFAULTS`] order.
pub const SHEET_STANDARD: [&str; 5] = {
    let mut names = [""; 5];
    let mut i = 0;
    while i < 5 {
        names[i] = SHEET_DEFAULTS[i].0;
        i += 1;
    }
    names
};

/// The standard sheet parameters and the value each has until the sheet sets its own.
pub const SHEET_DEFAULTS: [(&str, &str); 5] = [
    ("Title", "@sheet.Name"),
    ("Revision", "@project.Revision"),
    ("Date", "@project.Date"),
    ("Company", "@project.Company"),
    ("DrawnBy", "@project.DrawnBy"),
];

pub(crate) const SCOPE: Param =
    Param { required: true, name: "scope", summary: "Where the parameter list lives: project or sheet", kind: ParamKind::ParameterScope };
pub(crate) const SHEET: Param = Param {
    required: false,
    name: "sheet",
    summary: "Sheet UUID from project inspection; required for the sheet scope, and for @sheet and @instance references",
    kind: ParamKind::SheetId,
};
pub(crate) const NAME: Param = Param {
    required: true,
    name: "name",
    summary: "Parameter name: an ASCII letter, then letters, digits and _ (at most 64 bytes)",
    kind: ParamKind::ParameterName,
};
pub(crate) const VALUE: Param = Param {
    required: false,
    name: "value",
    summary: "The new value, which may hold @scope.Name references; null removes the parameter (not with rename). Omit only when renaming",
    kind: ParamKind::ParameterValue,
};
pub(crate) const RENAME: Param =
    Param { required: false, name: "rename", summary: "A new name, keeping the value unless `value` is given", kind: ParamKind::ParameterName };
pub(crate) const TEXT: Param =
    Param { required: true, name: "text", summary: "Text containing @scope.Name or ${variable} references", kind: ParamKind::ParameterText };

/// Why a parameter list was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParameterError {
    /// The list is too long.
    TooMany,
    /// A name breaks the naming rule.
    Name(String),
    /// A value is too long.
    Value(String),
    /// A name differs from a standard or another stored name only in case.
    Spelling(String),
    /// A name matches one of the scope's read-only built-ins, ignoring case.
    Builtin(String),
}

impl std::fmt::Display for ParameterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::TooMany => write!(f, "more than {MAX_PARAMETERS} parameters"),
            Self::Name(name) => write!(f, "parameter name `{name}`: use 1 to {MAX_NAME_LEN} letters, digits and `_`, starting with a letter"),
            Self::Value(name) => write!(f, "parameter `{name}`: the value is longer than {MAX_VALUE_LEN} bytes"),
            Self::Spelling(name) => write!(f, "parameter name `{name}` differs from another parameter only in case"),
            Self::Builtin(name) => write!(f, "parameter name `{name}` is built in and read only"),
        }
    }
}

/// Whether `name` can name a parameter: an ASCII letter, then letters, digits and `_`, at most
/// [`MAX_NAME_LEN`] bytes. The rule keeps a reference unambiguous inside running text.
pub fn valid_name(name: &str) -> bool {
    let mut chars = name.chars();
    name.len() <= MAX_NAME_LEN && chars.next().is_some_and(|c| c.is_ascii_alphabetic()) && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Check every name and value of a stored list for `scope` (project or sheet), and its length.
/// Editing ignores case and never reaches a built-in, so a name matching one of the scope's
/// built-ins ignoring case, or matching a standard or another stored name only ignoring case, is
/// refused: an edit could never reach it. Decoding refuses a list that fails, so stored lists
/// always pass.
pub fn check(parameters: &Parameters, scope: Scope) -> Result<(), ParameterError> {
    let standard: &[&str] = match scope {
        Scope::Project => &PROJECT_STANDARD,
        Scope::Sheet => &SHEET_STANDARD,
        Scope::Instance => &[],
    };
    if parameters.len() > MAX_PARAMETERS {
        return Err(ParameterError::TooMany);
    }
    let mut seen = std::collections::BTreeSet::new();
    for (name, value) in parameters {
        if !valid_name(name) {
            return Err(ParameterError::Name(name.clone()));
        }
        if scope.is_builtin(name) {
            return Err(ParameterError::Builtin(name.clone()));
        }
        let twin = standard.iter().any(|standard| *standard != name && standard.eq_ignore_ascii_case(name));
        if twin || !seen.insert(name.to_ascii_lowercase()) {
            return Err(ParameterError::Spelling(name.clone()));
        }
        if value.len() > MAX_VALUE_LEN {
            return Err(ParameterError::Value(name.clone()));
        }
    }
    Ok(())
}

/// The levels a reference can name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scope {
    /// The whole project.
    Project,
    /// One sheet.
    Sheet,
    /// The instance of a sheet that is shown: its name and its page number.
    Instance,
}

impl Scope {
    /// Every scope, in the order completion lists them.
    pub const ALL: [Self; 3] = [Self::Project, Self::Sheet, Self::Instance];

    /// The word written after `@`.
    pub const fn keyword(self) -> &'static str {
        match self {
            Self::Project => "project",
            Self::Sheet => "sheet",
            Self::Instance => "instance",
        }
    }

    /// The scope a keyword names; `None` for any other word.
    pub fn from_keyword(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|scope| scope.keyword() == word)
    }

    /// The read-only parameters every item of this scope has, with what they say.
    pub const fn builtins(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Project => &[("Name", "The project name")],
            Self::Sheet => &[("Name", "The sheet name")],
            Self::Instance => {
                &[("Name", "The sheet name of this instance"), ("Page", "The page number, in Browser order"), ("Pages", "The number of pages")]
            }
        }
    }

    /// Whether `name` is one of this scope's read-only built-ins, ignoring case.
    fn is_builtin(self, name: &str) -> bool {
        self.builtins().iter().any(|(builtin, _)| builtin.eq_ignore_ascii_case(name))
    }
}

/// The sheet-scoped system names whose values may change when text moves between sheets.
pub(crate) fn variable_sheet_key(name: &str) -> Option<&'static str> {
    match name {
        "TITLE" => Some("Title"),
        "SHEETNAME" => Some("Name"),
        "REVISION" => Some("Revision"),
        "ISSUE_DATE" => Some("Date"),
        "COMPANY" => Some("Company"),
        _ => None,
    }
}

/// A part field in text-expression spelling; the metadata map retains its own stable IDs.
fn component_variable(part: &crate::schematic::PartInstance, name: &str) -> Option<String> {
    match name {
        "REFERENCE" => Some(part.reference().into()),
        "VALUE" => Some(part.display_value().into_owned()),
        _ => part.metadata.fields.values().find(|field| field.name == name).map(|field| field.value.clone()),
    }
}

/// One piece of a text: plain text or a reference.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Piece<'a> {
    /// Text drawn as it is.
    Text(&'a str),
    /// A reference, `@scope.Name`.
    Reference {
        /// The scope.
        scope: Scope,
        /// The parameter name.
        name: &'a str,
        /// The reference as typed, for messages and unknown references.
        raw: &'a str,
    },
    /// A document text variable such as `${Revision}` or `${U1:VALUE}`.
    Variable { name: &'a str, raw: &'a str },
}

/// Split a text into plain text and references. `@@` becomes a plain `@`; an `@` that is not
/// followed by a known scope, a dot and a name starting with a letter stays plain text.
pub fn pieces(text: &str) -> Vec<Piece<'_>> {
    let mut out = Vec::new();
    let mut plain_from = 0;
    let mut i = 0;
    while let Some(offset) = text.get(i..).and_then(|rest| rest.find(['@', '$'])) {
        let at = i + offset;
        if text.as_bytes()[at] == b'$' {
            if let Some((name, raw)) = pcbcraft_text::variable_at(&text[at..]) {
                push_text(&mut out, text.get(plain_from..at));
                out.push(Piece::Variable { name, raw });
                i = at + raw.len();
                plain_from = i;
            } else if text[at..].starts_with("${") {
                // A malformed variable stays atomic, including any nested-looking token.
                let mut depth = 1;
                i = text[at + 2..]
                    .char_indices()
                    .find_map(|(offset, ch)| {
                        match ch {
                            '{' => depth += 1,
                            '}' => depth -= 1,
                            _ => {}
                        }
                        (depth == 0).then_some(at + 2 + offset + ch.len_utf8())
                    })
                    .unwrap_or(text.len());
            } else {
                i = at + 1;
            }
            continue;
        }
        let after = text.get(at + 1..).unwrap_or("");
        if after.starts_with('@') {
            push_text(&mut out, text.get(plain_from..=at));
            i = at + 2;
            plain_from = i;
            continue;
        }
        match reference_at(after) {
            Some((scope, name, len)) => {
                push_text(&mut out, text.get(plain_from..at));
                out.push(Piece::Reference { scope, name, raw: text.get(at..at + 1 + len).unwrap_or("") });
                i = at + 1 + len;
                plain_from = i;
            }
            None => i = at + 1,
        }
    }
    push_text(&mut out, text.get(plain_from..));
    out
}

/// Append a nonempty plain-text piece.
fn push_text<'a>(out: &mut Vec<Piece<'a>>, text: Option<&'a str>) {
    if let Some(text) = text.filter(|t| !t.is_empty()) {
        out.push(Piece::Text(text));
    }
}

/// Read `scope.Name` at the start of `text`; returns the scope, the name and how many bytes the
/// reference takes. `None` when the scope is unknown or the name does not start with a letter.
fn reference_at(text: &str) -> Option<(Scope, &str, usize)> {
    let dot = text.find('.')?;
    let scope = Scope::from_keyword(text.get(..dot)?)?;
    let rest = text.get(dot + 1..)?;
    let len = rest.char_indices().find(|(_, c)| !(c.is_ascii_alphanumeric() || *c == '_')).map_or(rest.len(), |(i, _)| i);
    let name = rest.get(..len)?;
    name.chars().next().filter(char::is_ascii_alphabetic).map(|_| (scope, name, dot + 1 + len))
}

/// Whether a text holds at least one reference.
pub fn has_references(text: &str) -> bool {
    (text.contains('@') || text.contains("${")) && pieces(text).iter().any(|piece| matches!(piece, Piece::Reference { .. } | Piece::Variable { .. }))
}

/// Whether the expanded field fits the display budget and has no control characters.
pub(crate) fn fits_symbol_text(raw: &str, shown: &str) -> bool {
    shown.chars().count() <= raw.chars().count().max(2048) && !shown.chars().any(char::is_control)
}

/// Whether text needs substitution or contains a literal-at escape.
pub fn needs_resolution(text: &str) -> bool {
    text.contains("@@") || has_references(text)
}

/// A text with its references replaced.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Resolved {
    /// The text to show.
    pub text: String,
    /// The references that named nothing, nested too deeply or were reached after the expansion
    /// budget ran out, as typed, each once. They stay in the text as typed.
    pub unknown: Vec<String>,
    /// Where each unresolved reference sits in [`Resolved::text`], as byte ranges in text order,
    /// so drawings can mark them.
    pub unknown_spans: Vec<std::ops::Range<usize>>,
}

impl Resolved {
    /// Keep authored text literal and identify the tokens deliberately left unexpanded.
    fn unexpanded(text: &str) -> Self {
        let mut out = Self { text: text.into(), ..Default::default() };
        for piece in pieces(text) {
            let raw = match piece {
                Piece::Reference { raw, .. } | Piece::Variable { raw, .. } => raw,
                Piece::Text(_) => continue,
            };
            let start = raw.as_ptr() as usize - text.as_ptr() as usize;
            out.unknown_spans.push(start..start + raw.len());
            if !out.unknown.iter().any(|known| known == raw) {
                out.unknown.push(raw.into());
            }
        }
        out
    }
}

/// Where a parameter came from, for listings.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// Read-only and derived from the project, such as `Name`.
    BuiltIn,
    /// A standard parameter that the list has not set, showing its default.
    Default,
    /// Stored in this list.
    Own,
}

impl Source {
    /// The listing spelling.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BuiltIn => "built_in",
            Self::Default => "default",
            Self::Own => "own",
        }
    }
}

/// One row of a scope's parameters: its name, its unresolved value and where it came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Row {
    /// The parameter name.
    pub name: String,
    /// The value as stored or defaulted, before references are resolved.
    pub value: String,
    /// Where the value came from.
    pub source: Source,
}

#[cfg(test)]
thread_local! {
    pub(crate) static PAGE_BUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    pub(crate) static REFERENCE_SCANS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Which list a `parameter.set` or `parameter.list` addresses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Target {
    /// The project's own list.
    Project,
    /// One sheet's own list.
    Sheet(SheetTarget),
}

impl Target {
    /// The scope whose references read this list.
    pub const fn scope(self) -> Scope {
        match self {
            Self::Project => Scope::Project,
            Self::Sheet(_) => Scope::Sheet,
        }
    }

    /// Read `scope` and `sheet` command parameters. The sheet scope needs a sheet of this
    /// project, named by UUID or implied when the project has one sheet.
    fn parse(project: &Project, params: &Value) -> Result<Self, CommandError> {
        match params["scope"].as_str() {
            Some("project") => Ok(Self::Project),
            Some("sheet") => Ok(Self::Sheet(project.resolve_sheet(params["sheet"].as_str())?)),
            _ => Err(CommandError::InvalidParams("scope must be project or sheet".into())),
        }
    }
}

impl Project {
    /// The project's own stored parameters, without built-ins or defaults.
    pub fn parameters(&self) -> &Parameters {
        &self.parameters
    }

    /// One sheet's own stored parameters, without built-ins or defaults. `None` for a sheet that
    /// is not in this project.
    pub fn sheet_parameters(&self, sheet: SheetTarget) -> Option<&Parameters> {
        (sheet.project == self.id).then_some(())?;
        self.sheets.iter().find(|s| s.sheet_id == sheet.sheet).map(|s| &*s.parameters)
    }

    /// Sheets in Browser order: each root sheet in project order, followed depth first by the
    /// sheets placed on it. Page numbers count in this order.
    pub fn page_order(&self) -> Vec<SheetTarget> {
        #[cfg(test)]
        PAGE_BUILDS.set(PAGE_BUILDS.get() + 1);
        let mut order = Vec::with_capacity(self.sheets.len());
        let visit = |root: SheetTarget, order: &mut Vec<SheetTarget>| {
            let mut stack = vec![root];
            while let Some(target) = stack.pop() {
                if order.contains(&target) {
                    continue;
                }
                order.push(target);
                let children: Vec<_> = self.sheets().filter(|s| self.parent_sheet(s.target) == Some(target)).map(|s| s.target).collect();
                stack.extend(children.into_iter().rev());
            }
        };
        for root in self.sheets().filter(|s| self.parent_sheet(s.target).is_none()).map(|s| s.target).collect::<Vec<_>>() {
            visit(root, &mut order);
        }
        // A sheet reachable from no root (a malformed cycle) still gets a page at the end.
        for info in self.sheets().map(|s| s.target).collect::<Vec<_>>() {
            visit(info, &mut order);
        }
        order
    }

    /// Every parameter `scope` offers on `sheet`, in listing order: built-ins, then standard
    /// parameters (own value or default), then the other own parameters by name. The project
    /// scope ignores `sheet`; the sheet and instance scopes offer nothing without one.
    pub fn parameter_rows(&self, scope: Scope, sheet: Option<SheetTarget>) -> Vec<Row> {
        let mut rows = Vec::new();
        let sheet = sheet.and_then(|target| self.sheets.iter().find(|s| target.project == self.id && s.sheet_id == target.sheet));
        let builtin = |name: &str, value: String| Row { name: name.to_owned(), value, source: Source::BuiltIn };
        let list = |own: &Parameters, standard: &[(&str, &str)], rows: &mut Vec<Row>| {
            for (name, default) in standard {
                rows.push(match own.get(*name) {
                    Some(value) => Row { name: (*name).to_owned(), value: value.clone(), source: Source::Own },
                    None => Row { name: (*name).to_owned(), value: (*default).to_owned(), source: Source::Default },
                });
            }
            for (name, value) in own.iter().filter(|(name, _)| !standard.iter().any(|(s, _)| s == name)) {
                rows.push(Row { name: name.clone(), value: value.clone(), source: Source::Own });
            }
        };
        match scope {
            Scope::Project => {
                rows.push(builtin("Name", self.name.clone()));
                list(&self.parameters, &PROJECT_STANDARD.map(|name| (name, "")), &mut rows);
            }
            Scope::Sheet => {
                if let Some(sheet) = sheet {
                    rows.push(builtin("Name", sheet.sheet_name.clone()));
                    list(&sheet.parameters, &SHEET_DEFAULTS, &mut rows);
                }
            }
            Scope::Instance => {
                if let Some(sheet) = sheet {
                    let order = self.page_order();
                    let page = order.iter().position(|t| t.sheet == sheet.sheet_id).map_or(0, |n| n + 1);
                    rows.push(builtin("Name", sheet.sheet_name.clone()));
                    rows.push(builtin("Page", page.to_string()));
                    rows.push(builtin("Pages", order.len().to_string()));
                }
            }
        }
        rows
    }

    /// The unresolved value of one parameter as `scope` offers it on `sheet`; `None` when it does
    /// not exist there. Names match exactly first, then ignoring case.
    pub fn parameter_value(&self, scope: Scope, sheet: Option<SheetTarget>, name: &str) -> Option<String> {
        self.find_value(scope, sheet, |row| row == name).or_else(|| self.find_value(scope, sheet, |row| row.eq_ignore_ascii_case(name)))
    }

    /// The first value, in [`Project::parameter_rows`] order, whose name `matches`, read from the
    /// same built-in, standard and stored sources without building the rows.
    fn find_value(&self, scope: Scope, sheet: Option<SheetTarget>, matches: impl Fn(&str) -> bool) -> Option<String> {
        let sheet = sheet.and_then(|target| self.sheets.iter().find(|s| target.project == self.id && s.sheet_id == target.sheet));
        let list = |own: &Parameters, standard: &[(&str, &str)]| {
            standard
                .iter()
                .find(|(name, _)| matches(name))
                .map(|(name, default)| own.get(*name).cloned().unwrap_or_else(|| (*default).to_owned()))
                .or_else(|| own.iter().find(|(name, _)| matches(name)).map(|(_, value)| value.clone()))
        };
        match scope {
            Scope::Project => {
                if matches("Name") {
                    return Some(self.name.clone());
                }
                list(&self.parameters, &PROJECT_STANDARD.map(|name| (name, "")))
            }
            Scope::Sheet => {
                let sheet = sheet?;
                if matches("Name") {
                    return Some(sheet.sheet_name.clone());
                }
                list(&sheet.parameters, &SHEET_DEFAULTS)
            }
            Scope::Instance => {
                let sheet = sheet?;
                if matches("Name") {
                    return Some(sheet.sheet_name.clone());
                }
                let order = || self.page_order();
                if matches("Page") {
                    return Some(order().iter().position(|t| t.sheet == sheet.sheet_id).map_or(0, |n| n + 1).to_string());
                }
                matches("Pages").then(|| order().len().to_string())
            }
        }
    }

    /// Resolve text with an optional sheet context. Without one, `${TITLE}`, `${REVISION}`,
    /// `${ISSUE_DATE}` and `${COMPANY}` use matching project parameters when present.
    /// Project references and unique component cross-references still work. `${SHEETNAME}`,
    /// `${#}`, `${##}` and the explicit sheet and instance scopes require a sheet.
    /// Unknown or over-budget references stay as typed and are listed in [`Resolved::unknown`].
    /// Output is bounded by [`MAX_RESOLVED_LEN`] or the original byte length, whichever is larger,
    /// and the resolver makes at most [`MAX_EXPANSIONS`] lookups.
    pub fn resolve_text(&self, sheet: Option<SheetTarget>, text: &str) -> Resolved {
        self.resolve_component_text(sheet, None, text)
    }

    /// Resolve text belonging to a placed symbol on this explicitly addressed sheet. Output
    /// outside the native field's printable-text budget retains its authored references.
    /// Power annotations share the scalar net-name namespace used for electrical matching.
    pub fn resolve_symbol_text(&self, symbol: &crate::schematic::SymbolPlacement, text: &str) -> Resolved {
        // A power marker's annotation shares the electrical scalar-name namespace. It must
        // not display a component-local substitution that its net name cannot interpret.
        if symbol.definition.power_terminal().is_some() {
            return match self.resolved_net_name(text) {
                std::borrow::Cow::Borrowed(_) if text.contains("${") => Resolved::unexpanded(text),
                shown => Resolved { text: shown.into_owned(), ..Default::default() },
            };
        }
        let resolved = self.resolve_component_text(Some(self.sheet_target()), Some(symbol.component), text);
        if !fits_symbol_text(text, &resolved.text) {
            return Resolved::unexpanded(text);
        }
        resolved
    }

    /// Resolve document variables in an optional component context without editing authored
    /// text or component identities. Unavailable fields retain their original expression.
    pub(crate) fn resolve_component_text(&self, sheet: Option<SheetTarget>, component: Option<u64>, text: &str) -> Resolved {
        Self::resolve_text_with(text, &|scope, name| match scope {
            Some(scope) => self.parameter_value(scope, sheet, name),
            None => self.variable_value(sheet, component, name),
        })
    }

    /// Resolve one variable against explicit context, project parameters and stable part data.
    /// Cross-references require a unique matching designator; no first-match guess is made.
    fn variable_value(&self, sheet: Option<SheetTarget>, component: Option<u64>, name: &str) -> Option<String> {
        if let Some((reference, field)) = name.split_once(':') {
            let mut parts = self.components.values().filter(|part| {
                #[cfg(test)]
                REFERENCE_SCANS.set(REFERENCE_SCANS.get() + 1);
                part.reference() == reference
            });
            let part = parts.next()?;
            return parts.next().is_none().then(|| component_variable(part, field)).flatten();
        }
        if let Some(part) = component.and_then(|id| self.components.get(&id))
            && let Some(value) = component_variable(part, name)
        {
            return Some(value);
        }
        match name {
            "SHEETNAME" if sheet.is_none() => None,
            "PROJECTNAME" => self.parameter_value(Scope::Project, sheet, "Name"),
            "#" => self.parameter_value(Scope::Instance, sheet, "Page"),
            "##" => self.parameter_value(Scope::Instance, sheet, "Pages"),
            _ => {
                if let Some(key) = variable_sheet_key(name) {
                    return self.parameter_value(if sheet.is_some() { Scope::Sheet } else { Scope::Project }, sheet, key);
                }
                self.parameters.get(name).cloned()
            }
        }
    }

    /// Resolve frame text for an output occurrence, using its one-based page number and the
    /// output page count instead of the editor's Browser order.
    pub(crate) fn resolve_text_for_output_page(&self, sheet: SheetTarget, text: &str, page: usize, pages: usize) -> Resolved {
        self.resolve_page_text(sheet, text, page, pages, |name| self.variable_value(Some(sheet), None, name))
    }

    /// Use the same recursive resolver and page overrides with an indexed component lookup.
    pub(crate) fn resolve_indexed_text(
        &self,
        sheet: SheetTarget,
        text: &str,
        page: usize,
        references: &BTreeMap<&str, Option<&crate::schematic::PartInstance>>,
    ) -> Resolved {
        self.resolve_page_text(sheet, text, page, self.sheets.len(), |name| {
            if let Some((reference, field)) = name.split_once(':') {
                return component_variable(references.get(reference).copied().flatten()?, field);
            }
            self.variable_value(Some(sheet), None, name)
        })
    }

    fn resolve_page_text(&self, sheet: SheetTarget, text: &str, page: usize, pages: usize, variable: impl Fn(&str) -> Option<String>) -> Resolved {
        Self::resolve_text_with(text, &|scope, name| match scope {
            Some(Scope::Instance) if name.eq_ignore_ascii_case("Page") => Some(page.to_string()),
            Some(Scope::Instance) if name.eq_ignore_ascii_case("Pages") => Some(pages.to_string()),
            None if name == "#" => Some(page.to_string()),
            None if name == "##" => Some(pages.to_string()),
            Some(scope) => self.parameter_value(scope, Some(sheet), name),
            None => variable(name),
        })
    }

    /// The sheet parameters that make `text` show differently if it moved from sheet `from` onto
    /// sheet `to`, as `(name, shown on from, shown on to)` in name order; empty when the whole
    /// text shows the same on both. The whole text is resolved on each side through every scope
    /// except `@instance` (which always describes the page that shows the text, and is kept as
    /// typed here), following nested references, so a `@sheet` reference reached through a
    /// `@project` value or another sheet parameter counts as well as one typed in the text. The
    /// names given are the `@sheet` names either resolution looked up whose value shows
    /// differently on the two sheets.
    pub(crate) fn changed_sheet_references(&self, from: SheetTarget, to: SheetTarget, text: &str) -> Vec<(String, String, String)> {
        let reached = RefCell::new(BTreeSet::new());
        let resolve = |sheet: SheetTarget, text: &str| {
            Self::resolve_text_with(text, &|scope, name| match scope {
                Some(Scope::Instance) => None,
                Some(Scope::Sheet) => {
                    reached.borrow_mut().insert(name.to_owned());
                    self.parameter_value(Scope::Sheet, Some(sheet), name)
                }
                Some(Scope::Project) => self.parameter_value(Scope::Project, Some(sheet), name),
                None if matches!(name, "#" | "##") => None,
                None => {
                    if let Some(key) = variable_sheet_key(name) {
                        reached.borrow_mut().insert(key.into());
                    }
                    self.variable_value(Some(sheet), None, name)
                }
            })
            .text
        };
        if resolve(from, text) == resolve(to, text) {
            return Vec::new();
        }
        let names = reached.take();
        // A value's display depends only on the value and the sheet, so each distinct value is
        // resolved once per side; names looked up from here on are not collected.
        let mut memo: BTreeMap<(bool, String), String> = BTreeMap::new();
        let mut shown = |on_from: bool, name: &str| {
            let sheet = if on_from { from } else { to };
            match self.parameter_value(Scope::Sheet, Some(sheet), name) {
                Some(value) => memo.entry((on_from, value)).or_insert_with_key(|(_, value)| resolve(sheet, value.as_str())).clone(),
                None => format!("@sheet.{name}"),
            }
        };
        let mut changed = Vec::new();
        let mut raw_changed = Vec::new();
        for name in &names {
            let (before, after) = (shown(true, name), shown(false, name));
            if before != after {
                changed.push((name.clone(), before, after));
            } else if self.parameter_value(Scope::Sheet, Some(from), name) != self.parameter_value(Scope::Sheet, Some(to), name) {
                raw_changed.push((name.clone(), before, after));
            }
        }
        // Equal displays can still differ in how much of the shared expansion budget they spend;
        // the differing stored values are then the cause.
        if changed.is_empty() {
            return raw_changed;
        }
        changed
    }

    /// Resolve all references, including nested ones, through the same lookup for this text.
    fn resolve_text_with(text: &str, lookup: &dyn Fn(Option<Scope>, &str) -> Option<String>) -> Resolved {
        let mut out = Resolved::default();
        Self::resolve_into(lookup, text, 0, 0, &mut { MAX_EXPANSIONS }, &mut out);
        out
    }

    /// Append `text` to `out` with its references resolved `depth` levels deep, spending one of
    /// the shared `budget` per expansion. `pending` is how many bytes of enclosing texts still
    /// follow `text`; an expansion happens only when the output so far, the value, the rest of
    /// `text` and `pending` all fit in [`MAX_RESOLVED_LEN`], so appending a reference as typed
    /// instead always keeps the result inside it. Depth and budget are checked before any lookup.
    fn resolve_into(
        lookup: &dyn Fn(Option<Scope>, &str) -> Option<String>,
        text: &str,
        pending: usize,
        depth: usize,
        budget: &mut usize,
        out: &mut Resolved,
    ) {
        for piece in pieces(text) {
            let (scope, name, raw) = match piece {
                Piece::Text(text) => {
                    out.text.push_str(text);
                    continue;
                }
                Piece::Reference { scope, name, raw } => (Some(scope), name, raw),
                Piece::Variable { name, raw } => (None, name, raw),
            };
            let after = text.len() - (raw.as_ptr() as usize - text.as_ptr() as usize) - raw.len();
            let value = (depth < MAX_DEPTH && *budget > 0)
                .then(|| {
                    *budget -= 1;
                    lookup(scope, name)
                })
                .flatten()
                .filter(|value| out.text.len() + value.len() + after + pending <= MAX_RESOLVED_LEN);
            if let Some(value) = value {
                Self::resolve_into(lookup, &value, after + pending, depth + 1, budget, out);
            } else {
                let start = out.text.len();
                out.text.push_str(raw);
                out.unknown_spans.push(start..out.text.len());
                if !out.unknown.iter().any(|u| u == raw) {
                    out.unknown.push(raw.to_owned());
                }
            }
        }
    }

    /// The stored list `target` names, for editing.
    fn parameters_mut(&mut self, target: Target) -> Result<&mut Parameters, CommandError> {
        match target {
            Target::Project => Ok(Arc::make_mut(&mut self.parameters)),
            Target::Sheet(sheet) => {
                let index = self.sheets().position(|s| s.target == sheet).ok_or_else(|| CommandError::NotFound("unknown sheet ID".into()))?;
                Ok(Arc::make_mut(&mut Arc::make_mut(&mut self.sheets)[index].parameters))
            }
        }
    }
}

/// The spelling a name takes in `target`'s list: a standard or already stored name that matches
/// ignoring case keeps its spelling, so `revision` edits `Revision` instead of adding a twin.
fn canonical(project: &Project, target: Target, name: &str) -> Result<String, CommandError> {
    if !valid_name(name) {
        return Err(CommandError::InvalidParams(format!(
            "`{name}` is not a parameter name: use 1 to {MAX_NAME_LEN} letters, digits and _, starting with a letter"
        )));
    }
    if target.scope().is_builtin(name) {
        return Err(CommandError::InvalidParams(format!("`{name}` is built in and read only")));
    }
    let standard: Vec<&str> = match target {
        Target::Project => PROJECT_STANDARD.to_vec(),
        Target::Sheet(_) => SHEET_DEFAULTS.map(|(name, _)| name).to_vec(),
    };
    let stored = match target {
        Target::Project => Some(project.parameters()),
        Target::Sheet(sheet) => project.sheet_parameters(sheet),
    };
    Ok(standard
        .into_iter()
        .map(str::to_owned)
        .chain(stored.into_iter().flat_map(|list| list.keys().cloned()))
        .find(|known| known.eq_ignore_ascii_case(name))
        .unwrap_or_else(|| name.to_owned()))
}

/// The default of `name` when it is one of `target`'s standard parameters: empty for the project,
/// the inherited reference for a sheet. `None` for custom parameters, whose empty value is a real
/// value (New adds one).
fn standard_default(target: Target, name: &str) -> Option<&'static str> {
    match target {
        Target::Project => PROJECT_STANDARD.contains(&name).then_some(""),
        Target::Sheet(_) => SHEET_DEFAULTS.iter().find(|(standard, _)| *standard == name).map(|(_, default)| *default),
    }
}

/// Change one list: set `name` to `value`, remove it (`value` `None` without a rename) or rename
/// it, keeping its value unless a new one is given. Refuses renaming a missing parameter or onto
/// another one, and growing past [`MAX_PARAMETERS`].
fn apply(list: &mut Parameters, name: &str, value: Option<String>, rename: Option<String>) -> Result<(), CommandError> {
    match rename {
        Some(new) => {
            let old = list.remove(name).ok_or_else(|| CommandError::InvalidParams(format!("there is no parameter `{name}` to rename")))?;
            if new != name && list.contains_key(&new) {
                return Err(CommandError::InvalidParams(format!("there already is a parameter `{new}`")));
            }
            list.insert(new, value.unwrap_or(old));
        }
        None => match value {
            Some(value) => {
                if !list.contains_key(name) && list.len() >= MAX_PARAMETERS {
                    return Err(CommandError::CapExceeded(format!("a list holds at most {MAX_PARAMETERS} parameters")));
                }
                list.insert(name.to_owned(), value);
            }
            None => {
                list.remove(name);
            }
        },
    }
    Ok(())
}

/// The listing shape shared by `parameter.list` and inspection.
fn rows_json(rows: &[Row]) -> Value {
    json!(rows.iter().map(|row| json!({"name":row.name,"value":row.value,"source":row.source.as_str()})).collect::<Vec<_>>())
}

impl Session {
    /// Set, rename or remove one parameter of the project or a sheet as one undo step. Setting a
    /// value equal to the current one changes nothing and records no step; setting a standard
    /// parameter to its default removes its own value. Project parameters
    /// adopt the current storage layout first, like net classes, because parameter-capable
    /// project formats require that layout.
    pub(crate) fn set_parameter(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let original = self.open_project()?;
        let target = Target::parse(original, params)?;
        let name = canonical(original, target, params["name"].as_str().unwrap_or_default())?;
        let rename = params.get("rename").and_then(Value::as_str).map(|new| canonical(original, target, new)).transpose()?;
        let value = match params.get("value") {
            None if rename.is_none() => {
                return Err(CommandError::InvalidParams("give a value, null to remove the parameter, or a new name".into()));
            }
            None => None,
            Some(Value::Null) if rename.is_some() => {
                return Err(CommandError::InvalidParams(
                    "null removes a parameter and can't be combined with a new name; omit value to keep it".into(),
                ));
            }
            Some(Value::Null) => None,
            Some(value) => Some(value.as_str().ok_or_else(|| CommandError::InvalidParams("value must be a string or null".into()))?.to_owned()),
        };
        if value.as_ref().is_some_and(|value| value.len() > MAX_VALUE_LEN) {
            return Err(CommandError::InvalidParams(format!("a parameter value is at most {MAX_VALUE_LEN} bytes")));
        }
        // A standard parameter set to its default stores nothing, so it keeps following the
        // default and an empty project Revision does not adopt the newer storage layout.
        let value = value.filter(|value| rename.is_some() || standard_default(target, &name) != Some(value.as_str()));
        if let Target::Sheet(sheet) = target
            && original.for_sheet(sheet).is_some_and(|project| project.page().is_none())
        {
            // Only sheets with paper can store parameters; a value here could not be saved.
            return Err(CommandError::InvalidParams("this sheet needs paper before it can hold parameters; choose a paper size first".into()));
        }
        let mut candidate = original.clone();
        let list = candidate.parameters_mut(target)?;
        let before = list.clone();
        apply(list, &name, value, rename.clone())?;
        // A rename onto a standard name follows the same rule: its default is not stored.
        if let Some(new) = &rename
            && list.get(new).map(String::as_str) == standard_default(target, new)
        {
            list.remove(new);
        }
        if *list == before {
            return Ok(());
        }
        if target == Target::Project && !candidate.parameters.is_empty() {
            if candidate.layout.is_none() {
                candidate = candidate.with_board_folders(".").map_err(CommandError::InvalidParams)?;
            }
            if !candidate.has_sheet_occurrences() {
                candidate = candidate.with_sheet_occurrences().map_err(CommandError::InvalidParams)?;
            }
        }
        candidate.sheet_index = 0;
        self.change(candidate)
    }

    /// Answer `parameter.list` and `parameter.resolve` without changing the session.
    pub(crate) fn parameter_query(&self, command: &str, params: &Value) -> Result<Value, CommandError> {
        let project = self.open_project()?;
        if command == LIST {
            let target = Target::parse(project, params)?;
            let (own, sheet) = match target {
                Target::Project => (project.parameters(), None),
                Target::Sheet(sheet) => {
                    (project.sheet_parameters(sheet).ok_or_else(|| CommandError::NotFound("unknown sheet ID".into()))?, Some(sheet))
                }
            };
            let rows = project.parameter_rows(target.scope(), sheet);
            return Ok(json!({"revision":self.revision(),"parameters":own,"effective":rows_json(&rows)}));
        }
        let sheet = params.get("sheet").map(|sheet| project.resolve_sheet(sheet.as_str())).transpose()?;
        let text = params["text"].as_str().unwrap_or_default();
        let resolved = project.resolve_text(sheet, text);
        Ok(json!({"revision":self.revision(),"text":resolved.text,"unknown":resolved.unknown}))
    }
}

#[cfg(test)]
mod tests;
