//! Sheet ownership, immutable schematic projections and atomic sheet transactions.

use super::*;
use crate::selection::Selection;
use std::collections::BTreeSet;
use std::ops::Deref;

pub mod page;
pub mod template;

/// Bound metadata and navigation as well as per-sheet geometry.
pub const MAX_SHEETS: usize = 64;
/// Create a named empty flat sheet as one project undo step.
pub const CREATE_SHEET: &str = "sheet.create";
/// Rename an existing sheet without changing its identity or file path.
pub const RENAME_SHEET: &str = "sheet.rename";
/// Remove a sheet and its owned placements, retaining at least one sheet.
pub const DELETE_SHEET: &str = "sheet.delete";
pub(super) const SHEET: Param = Param { required: true, name: "sheet", summary: "Sheet UUID from project inspection", kind: ParamKind::SheetId };
pub(super) const SHEET_NAME: Param =
    Param { required: true, name: "name", summary: "Sheet name, unique without case within the project", kind: ParamKind::Name };

impl SheetTarget {
    /// UUID used by sheet-scoped commands. The containing project remains part of this address.
    pub fn id(self) -> uuid::Uuid {
        self.sheet
    }
}

/// Authored geometry and hierarchy interfaces of one schematic sheet. Logical components and board placements remain project-owned.
#[derive(Clone, Debug)]
pub struct SchematicSheet {
    pub(crate) sheet_id: uuid::Uuid,
    pub(crate) sheet_name: String,
    /// Occurrence identity in the adopted single-use format; legacy IDs are derived on inspection.
    pub(crate) occurrence_id: Option<uuid::Uuid>,
    pub(crate) symbols: Arc<Vec<SymbolPlacement>>,
    pub(crate) wires: Arc<Vec<Wire>>,
    pub(crate) junctions: Arc<BTreeMap<u64, Point>>,
    pub(crate) labels: Arc<Vec<crate::hierarchy::Label>>,
    pub(crate) net_labels: Arc<Vec<crate::net_labels::Label>>,
    pub(crate) subsheets: Arc<Vec<crate::hierarchy::SheetSymbol>>,
    pub(crate) connectivity: Arc<OnceLock<Connectivity>>,
    /// Provenance for legs drawn by retained named-contact poses; live records persist in the owning sheet.
    pub(crate) generated_legs: Arc<Vec<crate::wire::GeneratedLeg>>,
    /// Explicit no-connect intent on project-unique wire-end junction identities.
    pub(crate) no_connect_ends: Arc<BTreeSet<u64>>,
    /// The sheet's paper. Raw decoding leaves this `None` when paper is absent, until
    /// [`page::adopt`] places paper around the drawing on open.
    pub(crate) page: Option<page::Page>,
    /// The sheet's own parameter values, `@sheet.Name`; stored with its paper.
    pub(crate) parameters: Arc<crate::parameters::Parameters>,
    /// Free text notes in ascending identity order; they carry no electrical meaning.
    pub(crate) texts: Arc<Vec<crate::sheet_text::Text>>,
    /// Standalone lines and rectangles in ascending identity order; they carry no electrical meaning.
    pub(crate) graphics: Arc<Vec<crate::sheet_graphics::SheetGraphic>>,
    /// Bus polylines in ascending identity order; they join no net.
    pub(crate) buses: Arc<Vec<crate::buses::Bus>>,
    /// Bus entries in ascending identity order; they join no net.
    pub(crate) bus_entries: Arc<Vec<crate::buses::BusEntry>>,
}

impl SchematicSheet {
    /// Create an empty sheet without paper after identity/name validation by the owning command
    /// or codec. Occurrence and paper adoption are separate; new authored sheets use
    /// `Project::new_sheet_record`, which gives them paper.
    pub(crate) fn empty(sheet_id: uuid::Uuid, sheet_name: String) -> Self {
        Self {
            sheet_id,
            sheet_name,
            occurrence_id: None,
            labels: Arc::default(),
            net_labels: Arc::default(),
            subsheets: Arc::default(),
            symbols: Arc::default(),
            wires: Arc::default(),
            junctions: Arc::default(),
            connectivity: Arc::default(),
            generated_legs: Arc::default(),
            no_connect_ends: Arc::default(),
            page: None,
            parameters: Arc::default(),
            texts: Arc::default(),
            graphics: Arc::default(),
            buses: Arc::default(),
            bus_entries: Arc::default(),
        }
    }

    /// Whether a recorded generated leg still exactly describes a wire on this sheet.
    pub(crate) fn has_live_generated_legs(&self) -> bool {
        self.generated_legs.iter().any(|leg| self.wires.iter().any(|wire| leg.matches(wire)))
    }
}

/// Stable document identity and presentation metadata in project order.
#[derive(Clone, Copy, Debug)]
pub struct SheetInfo<'a> {
    pub target: SheetTarget,
    pub name: &'a str,
}

impl Deref for Project {
    type Target = SchematicSheet;
    /// Geometry helpers operate on this explicitly scoped immutable projection.
    fn deref(&self) -> &Self::Target {
        &self.sheets[self.sheet_index]
    }
}

impl Project {
    /// Highest live or retired numeric identity reserved by this saved lineage.
    pub(crate) fn allocation_high_water(&self) -> u64 {
        self.highest_id().max(self.numeric_id_high_water.unwrap_or(0))
    }

    /// Overlay monotonic metadata on historical content without mutating a shared snapshot.
    /// Keep the original pointer when neither adoption nor a larger watermark is needed.
    pub(crate) fn with_allocation_watermark(project: Arc<Self>, previous: Option<u64>) -> Arc<Self> {
        let watermark = match (project.numeric_id_high_water, previous) {
            (None, None) => None,
            (current, previous) => Some(current.unwrap_or(0).max(previous.unwrap_or(0)).max(project.highest_id())),
        };
        if watermark == project.numeric_id_high_water {
            project
        } else {
            Arc::new(Self { numeric_id_high_water: watermark, ..Self::clone(&project) })
        }
    }

    /// Internal commands clone only the addressed sheet's metadata and touched geometry.
    pub(crate) fn sheet_mut(&mut self) -> &mut SchematicSheet {
        // Labels can contact geometry and join other sheets, including in pure previews.
        if self.requires_project_graph() {
            self.named_graph = Arc::default();
            for sheet in Arc::make_mut(&mut self.sheets) {
                sheet.connectivity = Arc::default();
            }
        }
        &mut Arc::make_mut(&mut self.sheets)[self.sheet_index]
    }

    /// Enumerate stable sheet addresses and names without making a view's active sheet global.
    pub fn sheets(&self) -> impl ExactSizeIterator<Item = SheetInfo<'_>> {
        self.sheets.iter().map(|sheet| SheetInfo { target: SheetTarget { project: self.id, sheet: sheet.sheet_id }, name: &sheet.sheet_name })
    }

    /// Project this immutable snapshot onto exactly one sheet. Every other document and shared
    /// component remains available; encoding a projection still writes the complete project.
    pub fn for_sheet(&self, target: SheetTarget) -> Option<Self> {
        let sheet_index = self.sheets().position(|sheet| sheet.target == target)?;
        Some(Self { sheet_index, ..self.clone() })
    }

    /// Find the first sheet in project order containing a selected symbol. The bounded sheet
    /// list and each sheet's sorted placement IDs avoid scanning unrelated units or projecting
    /// candidate sheets. Non-symbol selection members and stale IDs do not match.
    pub fn first_sheet_for_symbols(&self, selection: &Selection) -> Option<SheetTarget> {
        self.first_sheet_for_symbols_by(selection, |unit| unit.ordinal)
    }

    /// Use the same ordinal comparison path for production and the lookup work-bound test.
    fn first_sheet_for_symbols_by(&self, selection: &Selection, mut ordinal: impl FnMut(&SymbolPlacement) -> u64) -> Option<SheetTarget> {
        let ids: Vec<_> = selection.symbols.iter().filter_map(|id| schematic::wiring::parse_id(id, "symbol-")).collect();
        if ids.is_empty() {
            return None;
        }
        let sheet = self.sheets.iter().find(|sheet| ids.iter().any(|id| sheet.symbols.binary_search_by_key(id, &mut ordinal).is_ok()))?;
        Some(SheetTarget { project: self.id, sheet: sheet.sheet_id })
    }

    /// Resolve explicit UUIDs by value, so every spelling the parameter check accepts (any case,
    /// braced, URN or simple) finds the same sheet. Omission is accepted only for legacy
    /// single-sheet callers.
    pub fn resolve_sheet(&self, id: Option<&str>) -> Result<SheetTarget, CommandError> {
        match id {
            Some(id) => uuid::Uuid::parse_str(id)
                .ok()
                .and_then(|id| self.sheets().find(|sheet| sheet.target.sheet == id))
                .map(|sheet| sheet.target)
                .ok_or_else(|| CommandError::NotFound("unknown sheet ID".into())),
            None if self.sheets.len() == 1 => Ok(self.sheet_target()),
            None => Err(CommandError::InvalidParams("sheet is required when a project has multiple sheets".into())),
        }
    }

    /// Find the one sheet holding the symbols of the terminals named by `names` in `params`,
    /// for a command that addresses symbol terminals without a sheet. Symbol IDs are unique
    /// across the project and a sheet document has at most one use, so the sheet is the
    /// terminals' only possible target. Only the symbol part of each terminal is checked here;
    /// the command still validates the terminal itself on the chosen sheet.
    ///
    /// # Errors
    /// `InvalidParams` when a terminal is malformed, its symbol is on no sheet, the terminals'
    /// symbols are on different sheets, or a symbol is found on more than one sheet (reported
    /// as the ambiguous omission it is: `sheet` is then required).
    pub(crate) fn sheet_for_terminals(&self, params: &Value, names: [&str; 2]) -> Result<SheetTarget, CommandError> {
        let [first, second] = names;
        let (first_symbol, sheet) = self.terminal_sheet(params, first)?;
        let (second_symbol, other) = self.terminal_sheet(params, second)?;
        if sheet.sheet_id != other.sheet_id {
            return Err(CommandError::InvalidParams(format!(
                "`{first}` symbol symbol-{first_symbol} is on sheet \"{}\" and `{second}` symbol symbol-{second_symbol} is on sheet \"{}\"; a wire joins terminals on one sheet",
                sheet.sheet_name, other.sheet_name
            )));
        }
        Ok(SheetTarget { project: self.id, sheet: sheet.sheet_id })
    }

    /// Return the symbol ID of the terminal named `name` in `params` and the one sheet holding
    /// that symbol, using each sheet's sorted placement IDs.
    ///
    /// # Errors
    /// `InvalidParams` when the terminal is malformed, its symbol is on no sheet, or the symbol
    /// is on more than one sheet, which leaves the omitted `sheet` ambiguous.
    fn terminal_sheet(&self, params: &Value, name: &str) -> Result<(u64, &SchematicSheet), CommandError> {
        let terminal = Terminal::parse(&params[name])
            .ok_or_else(|| CommandError::InvalidParams(format!("`{name}` must reference an existing symbol terminal")))?;
        let mut holders = self.sheets.iter().filter(|sheet| sheet.symbols.binary_search_by_key(&terminal.symbol, |unit| unit.ordinal).is_ok());
        let sheet = holders
            .next()
            .ok_or_else(|| CommandError::InvalidParams(format!("`{name}` symbol symbol-{} is not on any sheet of the project", terminal.symbol)))?;
        if holders.next().is_some() {
            return Err(CommandError::InvalidParams("sheet is required when a project has multiple sheets".into()));
        }
        Ok((terminal.symbol, sheet))
    }

    /// All units in project order, used for project-wide physical correspondence and validation.
    pub fn all_symbols(&self) -> impl Iterator<Item = &SymbolPlacement> {
        self.sheets.iter().flat_map(|sheet| sheet.symbols.iter())
    }

    /// The current sheet's display name, independent of identity and file path.
    pub fn sheet_name(&self) -> &str {
        &self.sheet_name
    }

    /// Reserve IDs across every document, including inactive sheets and board placements.
    pub(super) fn highest_id(&self) -> u64 {
        self.sheets
            .iter()
            .map(|sheet| {
                sheet
                    .labels
                    .iter()
                    .map(|l| l.id)
                    .chain(sheet.net_labels.iter().map(|l| l.id))
                    .chain(sheet.subsheets.iter().map(|s| s.id))
                    .chain(sheet.texts.last().map(|t| t.id))
                    .chain(sheet.graphics.last().map(|g| g.id))
                    .chain(sheet.buses.last().map(|b| b.id))
                    .chain(sheet.bus_entries.last().map(|e| e.id))
                    .max()
                    .unwrap_or(0)
                    .max(
                        sheet
                            .symbols
                            .last()
                            .map_or(0, |s| s.ordinal)
                            .max(sheet.wires.last().map_or(0, |w| w.ordinal))
                            .max(sheet.junctions.last_key_value().map_or(0, |(&id, _)| id)),
                    )
            })
            .max()
            .unwrap_or_default()
            .max(self.components.last_key_value().map_or(0, |(&id, _)| id))
            .max(self.net_registry.highest_object_id())
            .max(self.board.baseline.as_ref().and_then(|baseline| baseline.components.keys().next_back().copied()).unwrap_or(0))
            .max(self.board.footprints().last().map_or(0, |f| f.id))
            // A stale variant choice, override or substitution keeps its component ID reserved.
            .max(self.assembly_variants.iter().map(crate::board::assembly::variants::Variant::highest_component).max().unwrap_or(0))
    }
}

/// Authored schematic geometry takes a sheet target; portable text preparation is independent
/// of any project/sheet. Logical no-connect intent, ERC, the symbol overlap check, text replacement, unit swaps, sheet lifecycle
/// and board setup remain project operations; none depends on the current sheet projection.
pub fn scoped_command(id: &str) -> bool {
    (id.starts_with("schematic.")
        && !matches!(
            id,
            crate::clipboard_text::LABELS
                | crate::directives::SET
                | crate::no_connect::SET
                | crate::no_connect::CHECK
                | crate::erc::RUN
                | crate::erc::REPORT
                | crate::erc::power_tree::POWER_TREE
                | crate::erc::voltage_rating::SET
                | crate::erc::voltage_rating::INSPECT
                | crate::erc::waivers::WAIVE
                | crate::erc::waivers::REMOVE
                | crate::schematic::overlaps::CHECK
                | crate::schematic::replace_text::REPLACE_TEXT
                | crate::schematic::swap_units::SWAP_UNITS
        ))
        || id == PLACE_FOOTPRINT
}

impl Session {
    /// Execute against an immutable sheet projection in an isolated transaction. A failure or
    /// no-op preserves the exact canonical snapshot and history; success commits once project-wide
    /// and carries back, for its reply, a drawn wire's lineage and the object a creating command
    /// made. A dry run of a net-reporting schematic move (see [`crate::schematic::net_changes::is_dry_run`]) prepares the candidate
    /// as the commit would, refusing what it would refuse, and publishes nothing.
    /// `schematic.connect_pins` and `schematic.route_wire` without `sheet` in a multi-sheet project
    /// target the sheet holding both terminals' symbols; every other command keeps [`Project::resolve_sheet`].
    pub(super) fn apply_to_sheet(&mut self, id: &str, params: &Value) -> Result<u64, CommandError> {
        if crate::schematic::net_changes::is_dry_run(id, params) {
            self.planned_sheet_edit(id, params)?;
            return Ok(self.revision);
        }
        let Some((project, mut transaction)) = self.sheet_transaction(id, params)? else {
            return Ok(self.revision);
        };
        crate::phase_timing::timed("adopt", || self.change_with_relocated_anchors(project, transaction.relocated_net_anchors))?;
        self.wire_lineage = transaction.wire_lineage.take();
        self.created = transaction.created.take();
        Ok(self.revision)
    }

    /// Run `id` in an isolated transaction on the addressed sheet's projection, as
    /// [`Self::apply_to_sheet`] describes, and return the whole-project candidate (addressed
    /// from the root sheet) with the transaction session, or `None` when the command changes
    /// nothing. The session itself is not changed. Refuses invalid parameters, an unknown
    /// sheet, a refused edit and a candidate over the symbol or wire limit.
    fn sheet_transaction(&self, id: &str, params: &Value) -> Result<Option<(Project, Self)>, CommandError> {
        let mut transaction = crate::phase_timing::timed("sheet_projection", || {
            let command = command(id).ok_or_else(|| CommandError::Unknown(id.into()))?;
            check_params(command, params)?;
            self.sheet_projection(id, params)
        })?;
        crate::phase_timing::timed("transaction", || transaction.apply_inner(id, params))?;
        if transaction.revision == self.revision {
            return Ok(None);
        }
        let mut project = transaction.open_project()?.clone();
        crate::limits::check("part_instances", MAX_SYMBOLS, project.components.len()).map_err(CommandError::CapExceeded)?;
        crate::limits::check("wires", MAX_WIRES, project.sheets.iter().map(|s| s.wires.len()).sum()).map_err(CommandError::CapExceeded)?;
        project.sheet_index = 0;
        Ok(Some((project, transaction)))
    }

    /// Plan a sheet-scoped edit without publishing it: run its transaction (see
    /// [`Self::sheet_transaction`]) and prepare the candidate through the same validation and
    /// net reconciliation as a commit. Returns the prepared project, or `None` when the command
    /// would change nothing. The project, revision, Undo/Redo and the edit observer are left
    /// untouched; a refusal is the one the commit would meet.
    pub(crate) fn planned_sheet_edit(&self, id: &str, params: &Value) -> Result<Option<Arc<Project>>, CommandError> {
        let Some((project, transaction)) = self.sheet_transaction(id, params)? else { return Ok(None) };
        Ok(Some(self.prepare_change_with_relocated_anchors(project, &transaction.relocated_net_anchors)?.snapshot))
    }

    /// An isolated session on the projection of the sheet that command `id` addresses with
    /// `params`, at this session's revision. Edits in it reach this session only through
    /// [`Self::apply_to_sheet`]; read-only previews use it to see exactly what an edit would.
    pub(super) fn sheet_projection(&self, id: &str, params: &Value) -> Result<Self, CommandError> {
        let project = self.open_project()?;
        let target = match params.get("sheet").and_then(Value::as_str) {
            None if matches!(id, CONNECT_PINS | crate::wire::route::ROUTE_WIRE) && project.sheets.len() > 1 => {
                project.sheet_for_terminals(params, ["from", "to"])?
            }
            sheet => project.resolve_sheet(sheet)?,
        };
        let projected = project.for_sheet(target).ok_or_else(|| CommandError::NotFound("unknown sheet ID".into()))?;
        Ok(Self {
            libraries: self.libraries.clone(),
            project: Some(Arc::new(projected)),
            revision: self.revision,
            history_root_revision: self.history_root_revision,
            defer_net_reconciliation: true,
            relation_stage: crate::board::relations::RelationStage::Raw,
            ..Self::default()
        })
    }

    /// Create, rename or delete a sheet in one project undo step. Names are unique without case;
    /// deleting a populated sheet removes its live components and retains accepted
    /// footprints when reviewed baseline mode is enabled, otherwise removing them.
    pub(super) fn edit_sheet(&mut self, id: &str, params: &Value) -> Result<(), CommandError> {
        self.check_revision(params)?;
        let mut project = self.open_project()?.clone();
        let name = if id == DELETE_SHEET { None } else { Some(name_param(params)?) };
        let index = if id == CREATE_SHEET {
            None
        } else {
            let target = project.resolve_sheet(params["sheet"].as_str())?;
            project.sheets().position(|sheet| sheet.target == target)
        };
        if let Some(name) = &name
            && project.sheets().enumerate().any(|(i, sheet)| Some(i) != index && sheet.name.to_lowercase() == name.to_lowercase())
        {
            return Err(CommandError::InvalidParams("a sheet with that name already exists".into()));
        }
        match (id, index) {
            (CREATE_SHEET, _) => {
                if project.sheets.len() >= MAX_SHEETS {
                    return Err(CommandError::CapExceeded(format!("project already has {MAX_SHEETS} sheets")));
                }
                let name = name.ok_or_else(|| CommandError::InvalidParams("missing sheet name".into()))?;
                let sheet = project.new_sheet_record(fresh_id()?, name)?;
                Arc::make_mut(&mut project.sheets).push(sheet);
            }
            (RENAME_SHEET, Some(index)) => {
                let name = name.ok_or_else(|| CommandError::InvalidParams("missing sheet name".into()))?;
                if project.sheets[index].sheet_name == name {
                    return Ok(());
                }
                Arc::make_mut(&mut project.sheets)[index].sheet_name = name;
            }
            (DELETE_SHEET, Some(index)) => {
                if project.sheets.len() == 1 {
                    return Err(CommandError::Unavailable("a project must retain at least one sheet".into()));
                }
                let deleting = project.sheets[index].sheet_id;
                let pins: std::collections::BTreeSet<_> = project.sheets[index].labels.iter().map(|l| WireEndpoint::SheetPin(l.id)).collect();
                for sheet in Arc::make_mut(&mut project.sheets) {
                    Arc::make_mut(&mut sheet.subsheets).retain(|block| block.child != deleting);
                    Arc::make_mut(&mut sheet.wires).retain(|wire| !wire.endpoints.iter().any(|end| pins.contains(end)));
                    let used: std::collections::BTreeSet<_> = sheet
                        .wires
                        .iter()
                        .flat_map(|w| w.endpoints)
                        .filter_map(|end| if let WireEndpoint::Junction(id) = end { Some(id) } else { None })
                        .collect();
                    Arc::make_mut(&mut sheet.junctions).retain(|id, _| used.contains(id));
                    sheet.connectivity = Arc::default();
                }
                let removed = Arc::make_mut(&mut project.sheets).remove(index);
                Arc::make_mut(&mut project.simulation_setups).remove(&removed.sheet_id);
                let retired: std::collections::BTreeSet<_> = removed
                    .symbols
                    .iter()
                    .map(|symbol| symbol.component)
                    .filter(|&component| !project.all_symbols().any(|other| other.component == component))
                    .collect();
                project.retire_components(retired)?;
                for symbol in removed.symbols.iter() {
                    Arc::make_mut(&mut project.units).remove(&(symbol.component, symbol.unit.clone()));
                }
            }
            _ => return Err(CommandError::InvalidParams("unknown sheet operation or target".into())),
        }
        project.sheet_index = 0;
        self.change(project)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests;
