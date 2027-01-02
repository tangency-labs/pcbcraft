//! Shared revision-checked transactions pin native parts, package choices and optional manufacturer metadata.
use super::Selection;
use crate::{
    Command, CommandError, Param, ParamKind, Session,
    board::assignment::Assignment,
    library::{
        parts::{
            Reference, Requirement,
            tolerance::{self, TOLERANCE},
        },
        sources::{Kind, manufacturer_digest, part_digest, symbol_digest},
    },
    schematic::{self, Point},
};
use serde_json::{Value, json};
use std::sync::Arc;
/// Place one reusable part with its exact native dependency closure.
pub const PLACE_PART: &str = "schematic.place_part";
/// Update a part's package, requirements or manufacturer selection without changing its identity.
pub const SET_PART: &str = "part.set_selection";
const PACKAGE: Param =
    Param { name: "package", required: false, summary: "Package variant ID; null leaves a schematic-only part", kind: ParamKind::OptionalNativeId };
const MANUFACTURER: Param = Param {
    name: "manufacturer",
    required: false,
    summary: "Exact native manufacturer-part reference; null clears it",
    kind: ParamKind::NativeReference,
};
const MANUFACTURER_DIGEST: Param = Param {
    name: "manufacturer_digest",
    required: false,
    summary: "Digest of the selected manufacturer record from library.search",
    kind: ParamKind::LibraryDigest,
};
const REQUIREMENTS: Param = Param {
    name: "requirements",
    required: false,
    summary: "Typed design requirements keyed by category field ID",
    kind: ParamKind::PartRequirements,
};
/// Commands are discoverable by GUI and MCP through the ordinary engine catalog.
pub(crate) const COMMANDS: [Command; 2] = [
    Command {
        id: PLACE_PART,
        title: "Place Part",
        summary: "Pin an exact native part, its dependencies, package and optional manufacturer selection in one undo step.",
        params: &[
            Param { name: "library", required: true, summary: "Native part library", kind: ParamKind::LibrarySource },
            Param { name: "definition", required: true, summary: "Reusable part ID", kind: ParamKind::LibrarySource },
            Param { name: "definition_revision", required: true, summary: "Exact part revision", kind: ParamKind::DefinitionRevision },
            Param {
                name: "definition_digest",
                required: true,
                summary: "Dependency digest from library.resolve_part or library.search",
                kind: ParamKind::LibraryDigest,
            },
            PACKAGE,
            MANUFACTURER,
            MANUFACTURER_DIGEST,
            REQUIREMENTS,
            Param {
                name: "unit",
                required: false,
                summary: "Schematic unit ID; defaults to the definition's initial unit",
                kind: ParamKind::LibrarySource,
            },
            Param {
                name: "units",
                required: false,
                summary: "\"all\" or a list of unit IDs to place together, instead of unit",
                kind: ParamKind::PartUnits,
            },
            Param { name: "columns", required: false, summary: "Units per row with units; default 1, a column", kind: ParamKind::UnitColumns },
            Param {
                name: "spacing_nm",
                required: false,
                summary: "Clear gap between units with units; default 4 grid steps",
                kind: ParamKind::UnitSpacing,
            },
            Param {
                name: "value",
                required: false,
                summary: "Initial Value; normalized when the part declares a primary quantity",
                kind: ParamKind::Text,
            },
            Param { name: "rotation", required: false, summary: "Counterclockwise degrees", kind: ParamKind::Rotation },
            crate::PLACE_X,
            crate::PLACE_Y,
            crate::EXPECTED_REVISION,
            crate::AUTO_HEAL,
            crate::CONNECT_TOUCHING_PINS,
            crate::JOIN_NETS,
        ],
    },
    Command {
        id: SET_PART,
        title: "Edit Part Selection",
        summary: "Edit package, typed requirements or MPN in one transaction. Later requirement/package changes retain an incompatible MPN with explicit review findings.",
        params: &[
            Param { name: "component", required: true, summary: "Existing part instance ID", kind: ParamKind::Text },
            PACKAGE,
            MANUFACTURER,
            MANUFACTURER_DIGEST,
            REQUIREMENTS,
            crate::EXPECTED_REVISION,
        ],
    },
];
/// Resolve an optional manufacturer reference and verify that its source dependencies agree with the pinned part.
/// Missing, null and malformed records retain their distinct edit meanings.
fn manufacturer(session: &Session, params: &Value, selection: &mut Selection) -> Result<bool, CommandError> {
    let Some(value) = params.get("manufacturer") else {
        return Ok(false);
    };
    if value.is_null() {
        selection.manufacturer = None;
        return Ok(false);
    }
    let reference: Reference = serde_json::from_value(value.clone()).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
    let record = session.libraries.manufacturer_part(&reference).map_err(CommandError::InvalidParams)?;
    if params["manufacturer_digest"].as_str() != Some(manufacturer_digest(&record).as_str()) {
        return Err(CommandError::InvalidParams("Manufacturer record changed; inspect the native catalog again.".into()));
    }
    if record.part != selection.resolved.definition.reference() {
        return Err(CommandError::InvalidParams("Manufacturer part belongs to another reusable part.".into()));
    }
    let source = session.libraries.resolve_part(&record.part).map_err(CommandError::InvalidParams)?;
    let pinned = &selection.resolved;
    if source.definition != pinned.definition
        || source.category != pinned.category
        || source.footprints != pinned.footprints
        || !crate::library::sources::matches_pinned(
            pinned.schematic_symbol().map_err(CommandError::InvalidParams)?,
            source.schematic_symbol().map_err(CommandError::InvalidParams)?,
        )
    {
        return Err(CommandError::InvalidParams("Manufacturer dependencies conflict with the project's pinned part revision.".into()));
    }
    if params.get("package").is_none() {
        selection.package = Some(record.package.clone());
    }
    if selection.manufacturer.as_ref().is_some_and(|current| current.reference() == reference && current.as_ref() != record.as_ref()) {
        return Err(CommandError::InvalidParams("Manufacturer content conflicts with the pinned record at the same revision.".into()));
    }
    selection.manufacturer = Some(record);
    selection.manufacturer_primary_default();
    Ok(true)
}
/// Apply only supplied selection fields; omission preserves existing package, MPN and requirements.
/// When the category declares `pcbcraft:tolerance` as a ratio, a new or changed requirement on it
/// must lie above 0% and at most 100%; an unchanged one is kept as saved, so older projects stay
/// editable.
fn edited(session: &Session, params: &Value, mut selection: Selection) -> Result<Selection, CommandError> {
    if let Some(value) = params.get("package") {
        selection.package = value.as_str().map(str::to_owned);
    }
    if let Some(value) = params.get("requirements") {
        let requirements: std::collections::BTreeMap<String, Requirement> =
            serde_json::from_value(value.clone()).map_err(|e| CommandError::InvalidParams(e.to_string()))?;
        let ratio = selection.resolved.category.as_ref().and_then(|category| category.fields.get(TOLERANCE)).is_some_and(tolerance::is_ratio);
        if let Some(requirement) =
            requirements.get(TOLERANCE).filter(|requirement| ratio && selection.requirements.get(TOLERANCE) != Some(*requirement))
        {
            tolerance::check_requirement(requirement)
                .map_err(|error| CommandError::InvalidParams(format!("Invalid requirement {TOLERANCE}: {error}")))?;
        }
        selection.requirements = requirements;
    }
    let choosing_manufacturer = manufacturer(session, params, &mut selection)?;
    selection.validate().map_err(CommandError::InvalidParams)?;
    if choosing_manufacturer && selection.compatibility()["status"] != "meets_requirements" {
        return Err(CommandError::InvalidParams(format!(
            "Manufacturer specifications do not meet the selected package and requirements: {}",
            selection.compatibility()["findings"]
        )));
    }
    Ok(selection)
}
/// Resolve a variant's substitute as a placement would: the exact part revision and its digest,
/// then the package and optional manufacturer record through [`edited`], so a manufacturer
/// alternative must belong to that part and meet its requirements. A manufacturer alternative of
/// the Base part keeps Base's package and requirements unless the request names others.
pub(crate) fn substitute(session: &Session, params: &Value, base: Option<&Selection>) -> Result<Selection, CommandError> {
    let reference = Reference {
        library: params["library"].as_str().unwrap_or_default().into(),
        id: params["definition"].as_str().unwrap_or_default().into(),
        revision: params["definition_revision"].as_u64().and_then(|v| u32::try_from(v).ok()).unwrap_or(0),
    };
    if params.get("manufacturer").is_some_and(|record| !record.is_null()) && params.get("manufacturer_digest").is_none_or(Value::is_null) {
        return Err(CommandError::InvalidParams("A manufacturer record needs its manufacturer_digest; inspect the native catalog for it.".into()));
    }
    let resolved = session.libraries.resolve_part(&reference).map_err(CommandError::InvalidParams)?.clone();
    if params["definition_digest"].as_str() != Some(part_digest(&resolved).as_str()) {
        return Err(CommandError::InvalidParams("Part or one of its dependencies changed; inspect the catalog again.".into()));
    }
    let same = base.filter(|base| base.resolved.definition.reference() == reference);
    let package = match same {
        Some(base) => base.package.clone(),
        None => (resolved.definition.packages.len() == 1).then(|| resolved.definition.packages.keys().next().cloned()).flatten(),
    };
    let requirements = same.map(|base| base.requirements.clone()).unwrap_or_default();
    edited(session, params, Selection { resolved: Arc::new(resolved), package, manufacturer: None, requirements })
}
/// The units a placement adds and where each goes. Without `units` this is the single requested
/// unit at `x_nm`/`y_nm`; with it, the listed units laid out from that point by `columns` and
/// `spacing_nm` (see [`super::units::layout`]). Bad unit lists and off-bounds layouts are refused.
fn requested_layout(symbol: &crate::schematic::SymbolDefinition, params: &Value) -> Result<(Vec<String>, Vec<Point>), CommandError> {
    let units = super::units::requested(symbol, params)?;
    let anchor = Point { x_nm: params["x_nm"].as_i64().unwrap_or_default(), y_nm: params["y_nm"].as_i64().unwrap_or_default() };
    if params.get("units").is_none() {
        return Ok((units, vec![anchor]));
    }
    let turns = (params["rotation"].as_u64().unwrap_or_default() / 90) as u8;
    let columns = params["columns"].as_u64().and_then(|n| usize::try_from(n).ok()).unwrap_or(1);
    let spacing = params["spacing_nm"].as_i64().unwrap_or(super::units::DEFAULT_UNIT_SPACING_NM);
    let positions = super::units::layout(symbol, &units, anchor, turns, columns, spacing)?;
    Ok((units, positions))
}
impl Session {
    /// Why [`crate::PLACE_SYMBOL`] found no symbol at an address. A part there is placed by another
    /// command, which the message names.
    pub(crate) fn unknown_symbol(&self, library: &str, id: &str, revision: Option<u32>) -> String {
        let part = revision
            .map(|revision| Reference { library: library.into(), id: id.into(), revision })
            .is_some_and(|reference| self.libraries.only_as(&reference, Kind::Symbol, Kind::Part));
        if part { format!("{library}/{id} is a part, not a symbol; place it with {PLACE_PART}") } else { "unknown symbol definition".into() }
    }

    /// Why [`crate::PLACE_SYMBOL`] refused the `digest` of a symbol: it belongs to the part with the
    /// same address, which another command places, or the symbol has changed since the search.
    pub(crate) fn changed_symbol(&self, library: &str, id: &str, revision: Option<u32>, digest: Option<&str>) -> String {
        let part = revision.and_then(|revision| self.libraries.resolve_part(&Reference { library: library.into(), id: id.into(), revision }).ok());
        if part.is_some_and(|part| digest == Some(part_digest(part).as_str())) {
            format!("the digest is that of the part {library}/{id}, not of the symbol; place the part with {PLACE_PART}")
        } else {
            "symbol content changed; search the library again".into()
        }
    }

    /// The reverse of [`Self::unknown_symbol`]: `reason` why there is no part, unless a symbol has
    /// that address.
    fn unknown_part(&self, reference: &Reference, reason: String) -> String {
        if self.libraries.only_as(reference, Kind::Part, Kind::Symbol) {
            format!("{}/{} is a symbol, not a part; place it with {}", reference.library, reference.id, crate::PLACE_SYMBOL)
        } else {
            reason
        }
    }

    /// The reverse of [`Self::changed_symbol`]: why `digest` does not fit the part at an address.
    fn changed_part(&self, reference: &Reference, digest: Option<&str>) -> String {
        let symbol = self.libraries.symbol(&reference.library, &reference.id, reference.revision);
        if digest.is_some() && symbol.and_then(|symbol| symbol_digest(&symbol).ok()).as_deref() == digest {
            format!(
                "the digest is that of the symbol {}/{}, not of the part; place the symbol with {}",
                reference.library,
                reference.id,
                crate::PLACE_SYMBOL
            )
        } else {
            "Part or one of its dependencies changed; inspect the catalog again.".into()
        }
    }

    /// Build an isolated ordinary symbol/assignment transaction, then publish its complete result once.
    pub(crate) fn place_library_part(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let reference = Reference {
            library: params["library"].as_str().unwrap_or_default().into(),
            id: params["definition"].as_str().unwrap_or_default().into(),
            revision: params["definition_revision"].as_u64().and_then(|v| u32::try_from(v).ok()).unwrap_or(0),
        };
        let resolved =
            self.libraries.resolve_part(&reference).map_err(|reason| CommandError::InvalidParams(self.unknown_part(&reference, reason)))?.clone();
        if params["definition_digest"].as_str() != Some(part_digest(&resolved).as_str()) {
            return Err(CommandError::InvalidParams(self.changed_part(&reference, params["definition_digest"].as_str())));
        }
        let package = (resolved.definition.packages.len() == 1).then(|| resolved.definition.packages.keys().next().cloned()).flatten();
        let mut selection =
            edited(self, params, Selection { resolved: Arc::new(resolved), package, manufacturer: None, requirements: Default::default() })?;
        if let Some(value) = params.get("value").and_then(Value::as_str) {
            selection = selection.with_primary_value(value).map_err(CommandError::InvalidParams)?;
        }
        selection.manufacturer_primary_default();
        if selection.manufacturer.is_some() && selection.compatibility()["status"] != "meets_requirements" {
            return Err(CommandError::InvalidParams("Manufacturer specifications do not meet the initial requirements.".into()));
        }
        let (units, positions) = requested_layout(selection.resolved.schematic_symbol().map_err(CommandError::InvalidParams)?, params)?;
        // Catalog and pinned project snapshots remain immutable; failed work never reaches the live session.
        let mut transaction = Self {
            project: self.project.clone(),
            libraries: self.libraries.clone(),
            revision: self.revision,
            history_root_revision: self.history_root_revision,
            relation_stage: crate::board::relations::RelationStage::Raw,
            ..Self::default()
        };
        let mut symbol_params = params.clone();
        symbol_params["unit"] = json!(units[0]);
        if let Some(value) = selection.primary_value() {
            symbol_params["value"] = json!(value);
        }
        transaction.place_symbol(selection.resolved.schematic_symbol().map_err(CommandError::InvalidParams)?.clone(), &symbol_params)?;
        let mut candidate = transaction.open_project()?.clone();
        let id = candidate.symbols().last().ok_or_else(|| CommandError::InvalidParams("Part placement produced no unit.".into()))?.component;
        // Reuse the project's accepted attribution for an otherwise identical legacy pinned symbol.
        let symbol =
            candidate.components.get(&id).ok_or_else(|| CommandError::InvalidParams("Part instance disappeared.".into()))?.definition.clone();
        for footprint in selection.resolved.footprints.values() {
            self.libraries.pin_reference_images(&mut candidate, footprint).map_err(CommandError::InvalidParams)?;
        }
        Arc::make_mut(&mut selection.resolved).symbol = Some(symbol);
        let part = Arc::make_mut(&mut candidate.components).get_mut(&id).ok_or_else(|| CommandError::InvalidParams("Unknown new part.".into()))?;
        super::library_fields::fill(&mut part.metadata, None, Some(&selection)).map_err(CommandError::Unavailable)?;
        part.part = Some(selection);
        // Native selections require the persisted allocation watermark even when no physical package is chosen.
        candidate.numeric_id_high_water = Some(candidate.allocation_high_water());
        transaction.project = Some(Arc::new(candidate));
        transaction.assign_selected_package(id)?;
        transaction.place_more_units(id, &units[1..], &positions[1..], params)?;
        let mut candidate = transaction.open_project()?.clone();
        if units.len() > 1 {
            candidate.numeric_id_high_water = Some(candidate.allocation_high_water());
        }
        super::storage::validate_project(&candidate).map_err(CommandError::InvalidParams)?;
        crate::persistence::encode_documents(Arc::new(candidate.clone())).map_err(CommandError::InvalidParams)?;
        self.change_from_catalog(candidate)?;
        Ok(())
    }
    /// Inside a placement transaction, add the remaining `units` of the new part `id` at their
    /// `positions` through the ordinary unit placement, with the request's rotation and wire
    /// healing. Each unit shares the part's reference, value and package. The first refusal
    /// stops the transaction, so the live session never sees a partial part.
    fn place_more_units(&mut self, id: u64, units: &[String], positions: &[Point], params: &Value) -> Result<(), CommandError> {
        if units.is_empty() {
            return Ok(());
        }
        let definition = self
            .open_project()?
            .components
            .get(&id)
            .ok_or_else(|| CommandError::InvalidParams("Part instance disappeared.".into()))?
            .definition
            .clone();
        for (unit, at) in units.iter().zip(positions) {
            let mut unit_params =
                json!({"component":format!("component-{id}"),"unit":unit,"x_nm":at.x_nm,"y_nm":at.y_nm,"expected_revision":self.revision});
            for key in ["rotation", "auto_heal", "connect_pins", "join_nets"] {
                if let Some(value) = params.get(key) {
                    unit_params[key] = value.clone();
                }
            }
            self.place_symbol(definition.clone(), &unit_params)?;
        }
        Ok(())
    }
    /// Pin and assign a selected package through the ordinary assignment validator, without creating geometry.
    fn assign_selected_package(&mut self, id: u64) -> Result<(), CommandError> {
        let project = self.open_project()?;
        let selection = project
            .components
            .get(&id)
            .and_then(|part| part.part.clone())
            .ok_or_else(|| CommandError::InvalidParams("No reusable part selection.".into()))?;
        let Some(package_id) = &selection.package else {
            let mut candidate = project.clone();
            if candidate.board.footprints().iter().any(|footprint| footprint.component == id) {
                return Err(CommandError::InvalidParams("Remove the physical footprint before clearing its package choice.".into()));
            }
            if candidate.board_target().is_some() {
                Arc::make_mut(&mut candidate.board).assignments.remove(&id);
            } else {
                Arc::make_mut(&mut candidate.schematic_packages).assignments.remove(&id);
            }
            self.project = Some(Arc::new(candidate));
            return Ok(());
        };
        let package =
            selection.resolved.definition.packages.get(package_id).ok_or_else(|| CommandError::NotFound("Unknown package variant.".into()))?;
        let footprint = selection
            .resolved
            .footprints
            .get(package_id)
            .ok_or_else(|| CommandError::InvalidParams("Missing pinned package footprint.".into()))?
            .clone();
        self.assign_native_footprint(
            Assignment {
                component: id,
                library: package.footprint.library.clone(),
                definition: package.footprint.id.clone(),
                definition_revision: package.footprint.revision,
                mapping: package.mapping.iter().map(|(terminal, pads)| (terminal.clone(), pads.clone().into())).collect(),
                unconnected_pads: package.unconnected_pads.clone(),
            },
            footprint,
        )
    }
    /// Retain stable part identity while editing selection data. Invalid edits leave project and history intact.
    pub(crate) fn edit_library_part(&mut self, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let id = params["component"]
            .as_str()
            .and_then(|id| schematic::wiring::parse_id(id, "component-"))
            .ok_or_else(|| CommandError::InvalidParams("Invalid part instance ID.".into()))?;
        let project = self.open_project()?;
        let part = project.components.get(&id).ok_or_else(|| CommandError::NotFound("Unknown part instance.".into()))?;
        let previous = part.part.clone().ok_or_else(|| CommandError::InvalidParams("This instance has no reusable part definition.".into()))?;
        let selection = edited(self, params, previous.clone())?;
        if selection == previous {
            return Ok(());
        }
        let mut candidate = project.clone();
        let part = Arc::make_mut(&mut candidate.components).get_mut(&id).ok_or_else(|| CommandError::NotFound("Unknown part instance.".into()))?;
        if let Some(value) = selection.primary_value() {
            part.value = value;
        }
        // Only a manufacturer change moves library data into fields, so a package or requirement
        // edit never brings back a field the user removed.
        let removed = if previous.manufacturer == selection.manufacturer {
            Vec::new()
        } else {
            super::library_fields::fill(&mut part.metadata, Some(&previous), Some(&selection)).map_err(CommandError::Unavailable)?
        };
        part.part = Some(selection);
        super::fields::remove_field_layouts(&mut candidate, &[(id, removed.iter().map(String::as_str).collect())].into());
        let mut transaction = Self {
            project: Some(Arc::new(candidate)),
            libraries: self.libraries.clone(),
            revision: self.revision,
            history_root_revision: self.history_root_revision,
            relation_stage: crate::board::relations::RelationStage::Raw,
            ..Self::default()
        };
        transaction.assign_selected_package(id)?;
        let candidate = transaction.open_project()?.clone();
        super::storage::validate_project(&candidate).map_err(CommandError::InvalidParams)?;
        crate::persistence::encode_documents(Arc::new(candidate.clone())).map_err(CommandError::InvalidParams)?;
        self.change_from_catalog(candidate)?;
        Ok(())
    }
}
