//! Versioned CSV representation of a board's rule set and active net-class memberships.
//!
//! Each CSV file starts with a fixed header row and a `meta` format row identifying
//! [`CSV_FORMAT`], the `source_board` UUID, and the rule set's display `name`. An optional `meta`
//! `sections` row declares which sections are present (including empty ones, so `--remove-missing`
//! works identically to JSON rule sets). All lengths use integer nanometres and the same field
//! names and validators as [`RuleSet`].

use super::{BoardRules, ClassRules, MAX_BYTES, RuleSet, ScopedRule};
use crate::{
    board::{
        assembly::guard as guard_csv_cell,
        rules::{
            CORE_LIMIT_FIELDS, Field, HOLE_FIELDS, HoleSpacing, MASK_FIELDS, PREFERENCE_FIELDS, ParallelLayers, ParallelRun, SolderMask, Values,
        },
        view::BoardView,
        zones::Connection,
    },
    design_rules::{Enabled, RULE_KINDS, Scope},
    net_classes::{self, Clearances, Property, Rules, Thermal},
    nets::{self, State},
};
use serde::Serialize;
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
};
use uuid::Uuid;

/// Versioned CSV format identifier for rules and class memberships.
pub const CSV_FORMAT: &str = "pcbcraft-rules-csv/1";

/// Fixed CSV column header.
pub const CSV_HEADER: [&str; 12] = [
    "record_type",
    "id",
    "name",
    "field",
    "value",
    "length_nm",
    "priority",
    "enabled_live",
    "enabled_full",
    "scope_boards",
    "scope_net_classes",
    "scope_nets",
];

/// Section names recognized in a `meta` `sections` row, in canonical export order.
const SECTION_NAMES: [&str; 4] = ["board", "net_classes", "scoped_rules", "class_memberships"];

/// One active net-to-class membership row.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct ClassMembership {
    /// Persistent active net UUID.
    pub net: Uuid,
    /// Net class UUID (in the file's class namespace, translated on import).
    pub class: Uuid,
}

/// A decoded versioned CSV document containing a portable rule set and optional class memberships.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RuleCsvDocument {
    /// Board rules, net classes and scoped design rules.
    pub rule_set: RuleSet,
    /// Active net-class memberships; `None` means the CSV omitted that section.
    pub class_memberships: Option<Vec<ClassMembership>>,
}

impl RuleCsvDocument {
    /// Decode and validate a [`CSV_FORMAT`] document.
    ///
    /// Refuses inputs over 1 MiB, invalid UTF-8, NUL bytes, malformed RFC 4180 syntax, wrong
    /// headers or column counts, unknown record types or fields, duplicate entries, invalid UUIDs
    /// or numbers, and any rule value rejected by [`RuleSet`].
    pub fn decode(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() > MAX_BYTES {
            return Err("Rules CSV exceeds 1 MiB.".into());
        }
        if bytes.contains(&0) {
            return Err("Rules CSV must not contain NUL bytes.".into());
        }
        let text = std::str::from_utf8(bytes).map_err(|_| "Rules CSV must be valid UTF-8.".to_owned())?;
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut parser = CsvParser::new(text);
        let Some(header) = parser.next_row()? else {
            return Err("Rules CSV is empty.".into());
        };
        if header.columns != CSV_HEADER.len() || header.fields.iter().zip(CSV_HEADER).any(|(actual, expected)| actual != expected) {
            return Err(format!("Line {}: expected CSV header \"{}\".", header.line, CSV_HEADER.join(",")));
        }

        let mut format_seen: Option<(Uuid, String)> = None;
        let mut declared_sections: Option<BTreeSet<&'static str>> = None;

        let mut board_values: BTreeMap<Field, i64> = BTreeMap::new();
        let mut hole_spacing = HoleSpacing::default();
        let mut seen_hole_fields: BTreeSet<&'static str> = BTreeSet::new();
        let mut solder_mask = SolderMask::default();
        let mut seen_mask_fields: BTreeSet<&'static str> = BTreeSet::new();
        let mut parallel_runs: Vec<ParallelRun> = Vec::new();
        let mut saw_board_row = false;

        let mut class_order: Vec<Uuid> = Vec::new();
        let mut classes: BTreeMap<Uuid, ClassRules> = BTreeMap::new();
        let mut pending_class_rules: Vec<(usize, Uuid, Property, i64)> = Vec::new();
        let mut pending_class_clearances: Vec<(usize, Uuid, Uuid, i64)> = Vec::new();
        let mut pending_class_thermals: Vec<(usize, Uuid, String, String)> = Vec::new();
        let mut saw_class_row = false;

        let mut scoped_rules: Vec<ScopedRule> = Vec::new();
        let mut saw_scoped_row = false;

        let mut memberships: Vec<ClassMembership> = Vec::new();
        let mut seen_memberships: BTreeSet<ClassMembership> = BTreeSet::new();
        let mut saw_membership_row = false;

        while let Some(parsed) = parser.next_row()? {
            let line = parsed.line;
            let [record_type, id, name, field, value, length_nm, priority, enabled_live, enabled_full, scope_boards, scope_net_classes, scope_nets] =
                parsed.as_columns()?;

            match record_type.as_str() {
                "meta" => {
                    require_empty(
                        line,
                        &[
                            ("length_nm", length_nm),
                            ("priority", priority),
                            ("enabled_live", enabled_live),
                            ("enabled_full", enabled_full),
                            ("scope_boards", scope_boards),
                            ("scope_net_classes", scope_net_classes),
                            ("scope_nets", scope_nets),
                        ],
                    )?;
                    match field.as_str() {
                        "format" => {
                            if format_seen.is_some() {
                                return Err(format!("Line {line}: duplicate meta format row."));
                            }
                            if value != CSV_FORMAT {
                                return Err(format!("Line {line}: unsupported rules CSV format \"{value}\"; expected {CSV_FORMAT}."));
                            }
                            let board_id = parse_uuid(line, "id", id)?;
                            format_seen = Some((board_id, unguard_csv_text(name)));
                        }
                        "sections" => {
                            if declared_sections.is_some() {
                                return Err(format!("Line {line}: duplicate meta sections row."));
                            }
                            require_empty(line, &[("id", id), ("name", name)])?;
                            let mut set = BTreeSet::new();
                            if !value.is_empty() {
                                for token in value.split(';') {
                                    let canonical = SECTION_NAMES
                                        .iter()
                                        .copied()
                                        .find(|&known| known == token)
                                        .ok_or_else(|| format!("Line {line}: unknown section \"{token}\" in meta sections."))?;
                                    if !set.insert(canonical) {
                                        return Err(format!("Line {line}: duplicate section \"{canonical}\" in meta sections."));
                                    }
                                }
                            }
                            declared_sections = Some(set);
                        }
                        other => return Err(format!("Line {line}: unknown meta field \"{other}\".")),
                    }
                }
                "board_value" => {
                    saw_board_row = true;
                    require_empty(
                        line,
                        &[
                            ("id", id),
                            ("name", name),
                            ("length_nm", length_nm),
                            ("priority", priority),
                            ("enabled_live", enabled_live),
                            ("enabled_full", enabled_full),
                            ("scope_boards", scope_boards),
                            ("scope_net_classes", scope_net_classes),
                            ("scope_nets", scope_nets),
                        ],
                    )?;
                    let board_field = parse_board_field(line, field)?;
                    let number = parse_i64(line, "value", value)?;
                    if board_values.insert(board_field, number).is_some() {
                        return Err(format!("Line {line}: duplicate board_value field \"{field}\"."));
                    }
                }
                "board_hole_spacing" => {
                    saw_board_row = true;
                    require_empty(
                        line,
                        &[
                            ("id", id),
                            ("name", name),
                            ("length_nm", length_nm),
                            ("priority", priority),
                            ("enabled_live", enabled_live),
                            ("enabled_full", enabled_full),
                            ("scope_boards", scope_boards),
                            ("scope_net_classes", scope_net_classes),
                            ("scope_nets", scope_nets),
                        ],
                    )?;
                    let known = HOLE_FIELDS
                        .iter()
                        .copied()
                        .find(|&candidate| candidate == field)
                        .ok_or_else(|| format!("Line {line}: unknown board_hole_spacing field \"{field}\"."))?;
                    if !seen_hole_fields.insert(known) {
                        return Err(format!("Line {line}: duplicate board_hole_spacing field \"{known}\"."));
                    }
                    let number = parse_i64(line, "value", value)?;
                    hole_spacing.set(known, Some(number));
                }
                "board_solder_mask" => {
                    saw_board_row = true;
                    require_empty(
                        line,
                        &[
                            ("id", id),
                            ("name", name),
                            ("length_nm", length_nm),
                            ("priority", priority),
                            ("enabled_live", enabled_live),
                            ("enabled_full", enabled_full),
                            ("scope_boards", scope_boards),
                            ("scope_net_classes", scope_net_classes),
                            ("scope_nets", scope_nets),
                        ],
                    )?;
                    let known = MASK_FIELDS
                        .iter()
                        .copied()
                        .find(|&candidate| candidate == field)
                        .ok_or_else(|| format!("Line {line}: unknown board_solder_mask field \"{field}\"."))?;
                    if !seen_mask_fields.insert(known) {
                        return Err(format!("Line {line}: duplicate board_solder_mask field \"{known}\"."));
                    }
                    let number = parse_i64(line, "value", value)?;
                    solder_mask.set(known, Some(number));
                }
                "board_parallel_run" => {
                    saw_board_row = true;
                    require_empty(
                        line,
                        &[
                            ("id", id),
                            ("name", name),
                            ("priority", priority),
                            ("enabled_live", enabled_live),
                            ("enabled_full", enabled_full),
                            ("scope_boards", scope_boards),
                            ("scope_nets", scope_nets),
                        ],
                    )?;
                    let layers = match field.as_str() {
                        "same" => ParallelLayers::Same,
                        "neighboring" => ParallelLayers::Neighboring,
                        other => return Err(format!("Line {line}: invalid parallel run layers \"{other}\"; expected same or neighboring.")),
                    };
                    let gap_nm = parse_i64(line, "value", value)?;
                    let run_length = parse_i64(line, "length_nm", length_nm)?;
                    let run_classes = parse_parallel_classes(line, scope_net_classes)?;
                    parallel_runs.push(ParallelRun { classes: run_classes, layers, gap_nm, length_nm: run_length });
                }
                "net_class" => {
                    saw_class_row = true;
                    require_empty(
                        line,
                        &[
                            ("field", field),
                            ("value", value),
                            ("length_nm", length_nm),
                            ("priority", priority),
                            ("enabled_live", enabled_live),
                            ("enabled_full", enabled_full),
                            ("scope_boards", scope_boards),
                            ("scope_net_classes", scope_net_classes),
                            ("scope_nets", scope_nets),
                        ],
                    )?;
                    let class_id = parse_uuid(line, "id", id)?;
                    if classes.contains_key(&class_id) {
                        return Err(format!("Line {line}: duplicate net_class ID {class_id}."));
                    }
                    class_order.push(class_id);
                    classes.insert(
                        class_id,
                        ClassRules {
                            id: class_id,
                            name: unguard_csv_text(name),
                            rules: Rules::new(),
                            clearance_to: Clearances::new(),
                            thermal: Thermal::default(),
                        },
                    );
                }
                "net_class_rule" => {
                    saw_class_row = true;
                    require_empty(
                        line,
                        &[
                            ("name", name),
                            ("length_nm", length_nm),
                            ("priority", priority),
                            ("enabled_live", enabled_live),
                            ("enabled_full", enabled_full),
                            ("scope_boards", scope_boards),
                            ("scope_net_classes", scope_net_classes),
                            ("scope_nets", scope_nets),
                        ],
                    )?;
                    let class_id = parse_uuid(line, "id", id)?;
                    let property = parse_class_property(line, field)?;
                    let number = parse_i64(line, "value", value)?;
                    pending_class_rules.push((line, class_id, property, number));
                }
                "net_class_clearance" => {
                    saw_class_row = true;
                    require_empty(
                        line,
                        &[
                            ("name", name),
                            ("length_nm", length_nm),
                            ("priority", priority),
                            ("enabled_live", enabled_live),
                            ("enabled_full", enabled_full),
                            ("scope_boards", scope_boards),
                            ("scope_net_classes", scope_net_classes),
                            ("scope_nets", scope_nets),
                        ],
                    )?;
                    let class_id = parse_uuid(line, "id", id)?;
                    let other_id = parse_uuid(line, "field", field)?;
                    let number = parse_i64(line, "value", value)?;
                    pending_class_clearances.push((line, class_id, other_id, number));
                }
                "net_class_thermal" => {
                    saw_class_row = true;
                    require_empty(
                        line,
                        &[
                            ("name", name),
                            ("length_nm", length_nm),
                            ("priority", priority),
                            ("enabled_live", enabled_live),
                            ("enabled_full", enabled_full),
                            ("scope_boards", scope_boards),
                            ("scope_net_classes", scope_net_classes),
                            ("scope_nets", scope_nets),
                        ],
                    )?;
                    let class_id = parse_uuid(line, "id", id)?;
                    pending_class_thermals.push((line, class_id, field.clone(), value.clone()));
                }
                "scoped_rule" => {
                    saw_scoped_row = true;
                    require_empty(line, &[("length_nm", length_nm)])?;
                    let rule_id = parse_uuid(line, "id", id)?;
                    let kind = parse_scoped_rule_kind(line, field)?;
                    let value_nm = parse_i64(line, "value", value)?;
                    let prio = parse_u32(line, "priority", priority)?;
                    let live = parse_bool(line, "enabled_live", enabled_live)?;
                    let full = parse_bool(line, "enabled_full", enabled_full)?;
                    let mut scope = Scope {
                        boards: parse_uuid_list(line, "scope_boards", scope_boards)?,
                        net_classes: parse_uuid_list(line, "scope_net_classes", scope_net_classes)?,
                        nets: parse_uuid_list(line, "scope_nets", scope_nets)?,
                        class_pair: None,
                    };
                    scope.normalize();
                    scoped_rules.push(ScopedRule {
                        id: rule_id,
                        name: unguard_csv_text(name),
                        kind,
                        scope,
                        value_nm,
                        priority: prio,
                        enabled: Enabled { live, full },
                    });
                }
                "class_membership" => {
                    saw_membership_row = true;
                    require_empty(
                        line,
                        &[
                            ("name", name),
                            ("field", field),
                            ("length_nm", length_nm),
                            ("priority", priority),
                            ("enabled_live", enabled_live),
                            ("enabled_full", enabled_full),
                            ("scope_boards", scope_boards),
                            ("scope_net_classes", scope_net_classes),
                            ("scope_nets", scope_nets),
                        ],
                    )?;
                    let net_id = parse_uuid(line, "id", id)?;
                    let class_id = parse_uuid(line, "value", value)?;
                    let entry = ClassMembership { net: net_id, class: class_id };
                    if !seen_memberships.insert(entry) {
                        return Err(format!("Line {line}: duplicate class_membership for net {net_id} and class {class_id}."));
                    }
                    memberships.push(entry);
                }
                other => return Err(format!("Line {line}: unknown record_type \"{other}\".")),
            }
        }

        let Some((source_board, name)) = format_seen else {
            return Err(format!("Rules CSV is missing the meta format row ({CSV_FORMAT})."));
        };

        let has_section = |section: &'static str, saw_row: bool| -> Result<bool, String> {
            match &declared_sections {
                Some(declared) => {
                    let listed = declared.contains(section);
                    if saw_row && !listed {
                        return Err(format!("Rules CSV contains {section} rows that are not listed in meta sections."));
                    }
                    Ok(listed)
                }
                None => Ok(saw_row),
            }
        };

        let include_board = has_section("board", saw_board_row)?;
        let include_classes = has_section("net_classes", saw_class_row)?;
        let include_scoped = has_section("scoped_rules", saw_scoped_row)?;
        let include_memberships = has_section("class_memberships", saw_membership_row)?;

        let board = if include_board {
            let mut values = Values::default();
            for field in Field::ALL {
                let name = field.as_str();
                if (CORE_LIMIT_FIELDS.contains(&name) || PREFERENCE_FIELDS.contains(&name)) && !board_values.contains_key(&field) {
                    return Err(format!("Board rules are missing required field \"{name}\"."));
                }
            }
            for (field, number) in board_values {
                field.set_value(&mut values, number);
            }
            Some(BoardRules {
                values,
                hole_spacing: (!hole_spacing.is_empty()).then_some(hole_spacing),
                solder_mask: (!solder_mask.is_empty()).then_some(solder_mask),
                parallel_runs,
            })
        } else {
            None
        };

        for (line, class_id, property, number) in pending_class_rules {
            let class = classes.get_mut(&class_id).ok_or_else(|| format!("Line {line}: net_class_rule names undeclared net class {class_id}."))?;
            if class.rules.insert(property, number).is_some() {
                return Err(format!("Line {line}: duplicate net_class_rule property \"{}\" for class {class_id}.", property.as_str()));
            }
        }
        for (line, class_id, other_id, number) in pending_class_clearances {
            let class =
                classes.get_mut(&class_id).ok_or_else(|| format!("Line {line}: net_class_clearance names undeclared net class {class_id}."))?;
            if class.clearance_to.insert(other_id, number).is_some() {
                return Err(format!("Line {line}: duplicate net_class_clearance from {class_id} to {other_id}."));
            }
        }
        for (line, class_id, field, value) in pending_class_thermals {
            let class = classes.get_mut(&class_id).ok_or_else(|| format!("Line {line}: net_class_thermal names undeclared net class {class_id}."))?;
            match field.as_str() {
                "connection" => {
                    if class.thermal.connection.is_some() {
                        return Err(format!("Line {line}: duplicate net_class_thermal connection for class {class_id}."));
                    }
                    class.thermal.connection = Some(match value.as_str() {
                        "thermal" => Connection::Thermal,
                        "solid" => Connection::Solid,
                        "none" => Connection::None,
                        other => return Err(format!("Line {line}: invalid thermal connection \"{other}\"; expected thermal, solid or none.")),
                    });
                }
                "thermal_gap_nm" => {
                    if class.thermal.thermal_gap_nm.is_some() {
                        return Err(format!("Line {line}: duplicate net_class_thermal thermal_gap_nm for class {class_id}."));
                    }
                    class.thermal.thermal_gap_nm = Some(parse_i64(line, "value", &value)?);
                }
                "spoke_width_nm" => {
                    if class.thermal.spoke_width_nm.is_some() {
                        return Err(format!("Line {line}: duplicate net_class_thermal spoke_width_nm for class {class_id}."));
                    }
                    class.thermal.spoke_width_nm = Some(parse_i64(line, "value", &value)?);
                }
                other => return Err(format!("Line {line}: unknown net_class_thermal field \"{other}\".")),
            }
        }

        let net_classes = include_classes.then(|| class_order.into_iter().filter_map(|class_id| classes.remove(&class_id)).collect::<Vec<_>>());
        let scoped_rules = include_scoped.then_some(scoped_rules);
        let class_memberships = include_memberships.then_some(memberships);

        let mut rule_set = RuleSet { format: String::new(), name, source_board, board, net_classes, scoped_rules };
        rule_set.format = rule_set.required_format().into();

        let doc = Self { rule_set, class_memberships };
        doc.validate()?;
        Ok(doc)
    }

    /// Validate both the rule set and class membership entries without encoding.
    fn validate_fields(&self) -> Result<(), String> {
        self.rule_set.validate_fields()?;
        if let Some(memberships) = &self.class_memberships {
            let mut per_net: BTreeMap<Uuid, BTreeSet<Uuid>> = BTreeMap::new();
            for entry in memberships {
                if entry.net.is_nil() || entry.class.is_nil() {
                    return Err("Class membership entries require non-nil net and class UUIDs.".into());
                }
                let set = per_net.entry(entry.net).or_default();
                if !set.insert(entry.class) {
                    return Err(format!("Duplicate class membership for net {} and class {}.", entry.net, entry.class));
                }
                if set.len() > net_classes::MAX_CLASSES {
                    return Err(format!("Net {} lists more than {} net classes.", entry.net, net_classes::MAX_CLASSES));
                }
            }
            if per_net.len() > nets::MAX_RECORDS {
                return Err(format!("Class memberships name more than {} distinct nets.", nets::MAX_RECORDS));
            }
        }
        Ok(())
    }

    /// Validate both the rule set and class membership entries and verify the canonical CSV stays
    /// within [`MAX_BYTES`].
    pub fn validate(&self) -> Result<(), String> {
        self.encode().map(|_| ())
    }

    /// Encode this document as canonical RFC 4180 CSV with CRLF line endings and CWE-1236 formula
    /// guards. Equal documents produce byte-for-byte identical CSV.
    pub fn encode(&self) -> Result<String, String> {
        self.validate_fields()?;
        let mut out = String::new();
        push_row(&mut out, &CSV_HEADER)?;
        let board_id = self.rule_set.source_board.to_string();
        push_row(&mut out, &["meta", &board_id, &self.rule_set.name, "format", CSV_FORMAT, "", "", "", "", "", "", ""])?;

        let mut sections = Vec::with_capacity(4);
        if self.rule_set.board.is_some() {
            sections.push("board");
        }
        if self.rule_set.net_classes.is_some() {
            sections.push("net_classes");
        }
        if self.rule_set.scoped_rules.is_some() {
            sections.push("scoped_rules");
        }
        if self.class_memberships.is_some() {
            sections.push("class_memberships");
        }
        let sections_str = sections.join(";");
        push_row(&mut out, &["meta", "", "", "sections", &sections_str, "", "", "", "", "", "", ""])?;

        if let Some(board) = &self.rule_set.board {
            let defaults = Values::default();
            for field in Field::ALL {
                let value = field.value(&board.values);
                let required = CORE_LIMIT_FIELDS.contains(&field.as_str()) || PREFERENCE_FIELDS.contains(&field.as_str());
                if required || value != field.value(&defaults) {
                    let text = value.to_string();
                    push_row(&mut out, &["board_value", "", "", field.as_str(), &text, "", "", "", "", "", "", ""])?;
                }
            }
            if let Some(spacing) = &board.hole_spacing {
                for field in HOLE_FIELDS {
                    if let Some(value) = spacing.get(field) {
                        let text = value.to_string();
                        push_row(&mut out, &["board_hole_spacing", "", "", field, &text, "", "", "", "", "", "", ""])?;
                    }
                }
            }
            if let Some(mask) = &board.solder_mask {
                for field in MASK_FIELDS {
                    if let Some(value) = mask.get(field) {
                        let text = value.to_string();
                        push_row(&mut out, &["board_solder_mask", "", "", field, &text, "", "", "", "", "", "", ""])?;
                    }
                }
            }
            for run in &board.parallel_runs {
                let layers = match run.layers {
                    ParallelLayers::Same => "same",
                    ParallelLayers::Neighboring => "neighboring",
                };
                let gap = run.gap_nm.to_string();
                let length = run.length_nm.to_string();
                let slot = |class: Option<Uuid>| class.map_or_else(|| "*".to_owned(), |id| id.to_string());
                let pair = format!("{};{}", slot(run.classes[0]), slot(run.classes[1]));
                push_row(&mut out, &["board_parallel_run", "", "", layers, &gap, &length, "", "", "", "", &pair, ""])?;
            }
        }

        if let Some(classes) = &self.rule_set.net_classes {
            let mut sorted: Vec<&ClassRules> = classes.iter().collect();
            sorted.sort_by_key(|class| class.id);
            for class in sorted {
                let id = class.id.to_string();
                push_row(&mut out, &["net_class", &id, &class.name, "", "", "", "", "", "", "", "", ""])?;
                for (&property, &value) in &class.rules {
                    let text = value.to_string();
                    push_row(&mut out, &["net_class_rule", &id, "", property.as_str(), &text, "", "", "", "", "", "", ""])?;
                }
                for (&other, &value) in &class.clearance_to {
                    let other_id = other.to_string();
                    let text = value.to_string();
                    push_row(&mut out, &["net_class_clearance", &id, "", &other_id, &text, "", "", "", "", "", "", ""])?;
                }
                if let Some(connection) = class.thermal.connection {
                    let conn = match connection {
                        Connection::Thermal => "thermal",
                        Connection::Solid => "solid",
                        Connection::None => "none",
                    };
                    push_row(&mut out, &["net_class_thermal", &id, "", "connection", conn, "", "", "", "", "", "", ""])?;
                }
                if let Some(gap) = class.thermal.thermal_gap_nm {
                    let text = gap.to_string();
                    push_row(&mut out, &["net_class_thermal", &id, "", "thermal_gap_nm", &text, "", "", "", "", "", "", ""])?;
                }
                if let Some(spoke) = class.thermal.spoke_width_nm {
                    let text = spoke.to_string();
                    push_row(&mut out, &["net_class_thermal", &id, "", "spoke_width_nm", &text, "", "", "", "", "", "", ""])?;
                }
            }
        }

        if let Some(rules) = &self.rule_set.scoped_rules {
            let mut sorted: Vec<&ScopedRule> = rules.iter().collect();
            sorted.sort_by_key(|rule| rule.id);
            for rule in sorted {
                let id = rule.id.to_string();
                let value = rule.value_nm.to_string();
                let priority = rule.priority.to_string();
                let live = if rule.enabled.live { "true" } else { "false" };
                let full = if rule.enabled.full { "true" } else { "false" };
                let join_ids = |ids: &Option<Vec<Uuid>>| -> String {
                    let Some(ids) = ids else { return String::new() };
                    let mut sorted = ids.clone();
                    sorted.sort();
                    sorted.iter().map(Uuid::to_string).collect::<Vec<_>>().join(";")
                };
                let boards = join_ids(&rule.scope.boards);
                let classes = join_ids(&rule.scope.net_classes);
                let nets = join_ids(&rule.scope.nets);
                push_row(
                    &mut out,
                    &["scoped_rule", &id, &rule.name, rule.kind.as_str(), &value, "", &priority, live, full, &boards, &classes, &nets],
                )?;
            }
        }

        if let Some(memberships) = &self.class_memberships {
            let mut sorted: Vec<ClassMembership> = memberships.clone();
            sorted.sort();
            for entry in sorted {
                let net_id = entry.net.to_string();
                let class_id = entry.class.to_string();
                push_row(&mut out, &["class_membership", &net_id, "", "", &class_id, "", "", "", "", "", "", ""])?;
            }
        }

        Ok(out)
    }
}

impl BoardView<'_> {
    /// Export the board's rules and active net-class memberships as a versioned CSV document.
    pub fn rule_csv(self, name: &str) -> Result<RuleCsvDocument, String> {
        let rule_set = self.build_rule_set(name)?;
        let mut memberships = BTreeSet::new();
        for record in self.project().net_registry.records.iter() {
            if matches!(record.state, State::Active {}) {
                for binding in &record.class_bindings {
                    memberships.insert(ClassMembership { net: record.id, class: binding.class });
                }
            }
        }
        let doc = RuleCsvDocument { rule_set, class_memberships: Some(memberships.into_iter().collect()) };
        doc.validate()?;
        Ok(doc)
    }
}

/// Append one RFC 4180 CSV row with CWE-1236 formula guarding and CRLF, enforcing [`MAX_BYTES`].
fn push_row(out: &mut String, cells: &[&str; 12]) -> Result<(), String> {
    for (index, raw) in cells.iter().enumerate() {
        if index > 0 {
            out.push(',');
        }
        let cell = format_csv_cell(raw);
        out.push_str(&cell);
    }
    out.push_str("\r\n");
    if out.len() > MAX_BYTES {
        return Err("Rules CSV exceeds 1 MiB.".into());
    }
    Ok(())
}

/// RFC 4180 escaping with reversible CWE-1236 formula guarding (matching assembly CSV exports).
fn format_csv_cell(text: &str) -> Cow<'_, str> {
    let guarded = guard_csv_cell(text);
    if guarded.contains([',', '"', '\r', '\n']) { format!("\"{}\"", guarded.replace('"', "\"\"")).into() } else { guarded }
}

/// Reverse [`guard_csv_cell`] losslessly when a text cell carries a formula guard prefix.
fn unguard_csv_text(text: &str) -> String {
    if let Some(stripped) = text.strip_prefix('\'')
        && guard_csv_cell(stripped) == text
    {
        return stripped.to_owned();
    }
    text.to_owned()
}

/// One parsed CSV row with its 1-based starting line number and exact column count.
///
/// At most `CSV_HEADER.len()` cells are retained in `fields` so malformed rows with many extra
/// commas still report the exact column count without unbounded per-column allocations.
struct ParsedRow<'a> {
    line: usize,
    columns: usize,
    fields: &'a [String],
}

impl<'a> ParsedRow<'a> {
    /// Require exactly `CSV_HEADER.len()` columns and return them as a fixed-size array reference.
    fn as_columns(&self) -> Result<&'a [String; CSV_HEADER.len()], String> {
        if self.columns != CSV_HEADER.len() {
            return Err(format!("Line {}: expected {} columns, found {}.", self.line, CSV_HEADER.len(), self.columns));
        }
        self.fields.try_into().map_err(|_| format!("Line {}: expected {} columns, found {}.", self.line, CSV_HEADER.len(), self.columns))
    }
}

/// Streaming strict RFC 4180 CSV parser accepting both CRLF and LF line endings.
struct CsvParser<'a> {
    text: &'a str,
    pos: usize,
    line: usize,
    fields: Vec<String>,
}

impl<'a> CsvParser<'a> {
    /// Start reading rows from `text` at line 1.
    fn new(text: &'a str) -> Self {
        Self { text, pos: 0, line: 1, fields: Vec::with_capacity(CSV_HEADER.len()) }
    }

    /// Parse the next CSV row into the reusable field buffer.
    fn next_row(&mut self) -> Result<Option<ParsedRow<'_>>, String> {
        let bytes = self.text.as_bytes();
        if self.pos >= bytes.len() {
            return Ok(None);
        }
        self.fields.clear();
        let row_line = self.line;
        let mut columns = 0usize;

        loop {
            let keep = columns < CSV_HEADER.len();
            if self.pos < bytes.len() && bytes[self.pos] == b'"' {
                self.pos += 1;
                let mut value = String::new();
                let mut closed = false;
                while self.pos < bytes.len() {
                    match bytes[self.pos] {
                        b'"' => {
                            if self.pos + 1 < bytes.len() && bytes[self.pos + 1] == b'"' {
                                if keep {
                                    value.push('"');
                                }
                                self.pos += 2;
                            } else {
                                self.pos += 1;
                                closed = true;
                                break;
                            }
                        }
                        b'\r' => {
                            if self.pos + 1 < bytes.len() && bytes[self.pos + 1] == b'\n' {
                                if keep {
                                    value.push_str("\r\n");
                                }
                                self.pos += 2;
                            } else {
                                if keep {
                                    value.push('\r');
                                }
                                self.pos += 1;
                            }
                            self.line += 1;
                        }
                        b'\n' => {
                            if keep {
                                value.push('\n');
                            }
                            self.pos += 1;
                            self.line += 1;
                        }
                        _ => {
                            let ch = self.text[self.pos..].chars().next().ok_or_else(|| format!("Line {}: invalid UTF-8 sequence.", self.line))?;
                            if keep {
                                value.push(ch);
                            }
                            self.pos += ch.len_utf8();
                        }
                    }
                }
                if !closed {
                    return Err(format!("Line {row_line}: unterminated quoted CSV field."));
                }
                if keep {
                    self.fields.push(value);
                }
                columns += 1;
                if self.pos >= bytes.len() {
                    break;
                }
                match bytes[self.pos] {
                    b',' => {
                        self.pos += 1;
                        if self.pos >= bytes.len() {
                            if columns < CSV_HEADER.len() {
                                self.fields.push(String::new());
                            }
                            columns += 1;
                            break;
                        }
                    }
                    b'\r' => {
                        if self.pos + 1 < bytes.len() && bytes[self.pos + 1] == b'\n' {
                            self.pos += 2;
                            self.line += 1;
                            break;
                        }
                        return Err(format!("Line {}: unexpected bare carriage return.", self.line));
                    }
                    b'\n' => {
                        self.pos += 1;
                        self.line += 1;
                        break;
                    }
                    _ => return Err(format!("Line {}: unexpected character after closing quote.", self.line)),
                }
            } else {
                let start = self.pos;
                while self.pos < bytes.len() && !matches!(bytes[self.pos], b',' | b'\r' | b'\n' | b'"') {
                    self.pos += 1;
                }
                if self.pos < bytes.len() && bytes[self.pos] == b'"' {
                    return Err(format!("Line {}: unexpected quote in unquoted CSV field.", self.line));
                }
                if keep {
                    self.fields.push(self.text[start..self.pos].to_owned());
                }
                columns += 1;
                if self.pos >= bytes.len() {
                    break;
                }
                match bytes[self.pos] {
                    b',' => {
                        self.pos += 1;
                        if self.pos >= bytes.len() {
                            if columns < CSV_HEADER.len() {
                                self.fields.push(String::new());
                            }
                            columns += 1;
                            break;
                        }
                    }
                    b'\r' => {
                        if self.pos + 1 < bytes.len() && bytes[self.pos + 1] == b'\n' {
                            self.pos += 2;
                            self.line += 1;
                            break;
                        }
                        return Err(format!("Line {}: unexpected bare carriage return.", self.line));
                    }
                    b'\n' => {
                        self.pos += 1;
                        self.line += 1;
                        break;
                    }
                    _ => return Err(format!("Line {}: unexpected character after unquoted CSV field.", self.line)),
                }
            }
        }
        Ok(Some(ParsedRow { line: row_line, columns, fields: &self.fields }))
    }
}

/// Refuse non-empty values in columns that a record type does not use.
fn require_empty(line: usize, columns: &[(&str, &str)]) -> Result<(), String> {
    for &(name, value) in columns {
        if !value.is_empty() {
            return Err(format!("Line {line}: unexpected value in unused column \"{name}\"."));
        }
    }
    Ok(())
}

/// Parse a canonical lowercase hyphenated non-nil UUID.
fn parse_uuid(line: usize, column: &str, text: &str) -> Result<Uuid, String> {
    let id = Uuid::parse_str(text).map_err(|_| format!("Line {line}: invalid UUID \"{text}\" in column \"{column}\"."))?;
    if id.is_nil() || id.to_string() != text {
        return Err(format!("Line {line}: column \"{column}\" requires a canonical lowercase non-nil UUID, found \"{text}\"."));
    }
    Ok(id)
}

/// Parse an optional semicolon-separated list of canonical non-nil UUIDs.
fn parse_uuid_list(line: usize, column: &str, text: &str) -> Result<Option<Vec<Uuid>>, String> {
    if text.is_empty() {
        return Ok(None);
    }
    let mut ids = Vec::new();
    for item in text.split(';') {
        if item.is_empty() {
            return Err(format!("Line {line}: empty UUID entry in column \"{column}\"."));
        }
        ids.push(parse_uuid(line, column, item)?);
    }
    Ok(Some(ids))
}

/// Parse a parallel-run class pair `<class_a>;<class_b>` where `*` means any net.
fn parse_parallel_classes(line: usize, text: &str) -> Result<[Option<Uuid>; 2], String> {
    let Some((first, second)) = text.split_once(';') else {
        return Err(format!("Line {line}: board_parallel_run requires \"<class_a>;<class_b>\" (or *) in scope_net_classes."));
    };
    if second.contains(';') {
        return Err(format!("Line {line}: board_parallel_run accepts exactly two class slots in scope_net_classes."));
    }
    let slot =
        |raw: &str| -> Result<Option<Uuid>, String> { if raw == "*" { Ok(None) } else { parse_uuid(line, "scope_net_classes", raw).map(Some) } };
    Ok([slot(first)?, slot(second)?])
}

/// Parse a canonical base-10 signed 64-bit integer.
fn parse_i64(line: usize, column: &str, text: &str) -> Result<i64, String> {
    let value = text.parse::<i64>().map_err(|_| format!("Line {line}: invalid integer \"{text}\" in column \"{column}\"."))?;
    if value.to_string() != text {
        return Err(format!("Line {line}: non-canonical integer \"{text}\" in column \"{column}\"."));
    }
    Ok(value)
}

/// Parse a canonical base-10 unsigned 32-bit integer.
fn parse_u32(line: usize, column: &str, text: &str) -> Result<u32, String> {
    let value = text.parse::<u32>().map_err(|_| format!("Line {line}: invalid non-negative integer \"{text}\" in column \"{column}\"."))?;
    if value.to_string() != text {
        return Err(format!("Line {line}: non-canonical integer \"{text}\" in column \"{column}\"."));
    }
    Ok(value)
}

/// Parse a strict `true` or `false` boolean cell.
fn parse_bool(line: usize, column: &str, text: &str) -> Result<bool, String> {
    match text {
        "true" => Ok(true),
        "false" => Ok(false),
        other => Err(format!("Line {line}: invalid boolean \"{other}\" in column \"{column}\"; expected true or false.")),
    }
}

/// Look up a board rule field by its exact schema name.
fn parse_board_field(line: usize, name: &str) -> Result<Field, String> {
    Field::ALL.iter().copied().find(|field| field.as_str() == name).ok_or_else(|| format!("Line {line}: unknown board_value field \"{name}\"."))
}

/// Look up a net-class property by its exact schema name.
fn parse_class_property(line: usize, name: &str) -> Result<Property, String> {
    Property::ALL.iter().copied().find(|property| property.as_str() == name).ok_or_else(|| format!("Line {line}: unknown rule property \"{name}\"."))
}

/// Look up a scoped design rule kind by its exact schema name.
fn parse_scoped_rule_kind(line: usize, name: &str) -> Result<Property, String> {
    RULE_KINDS.iter().copied().find(|property| property.as_str() == name).ok_or_else(|| format!("Line {line}: unknown design rule kind \"{name}\"."))
}
