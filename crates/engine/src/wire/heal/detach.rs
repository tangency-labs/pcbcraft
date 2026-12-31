//! Intentional symbol disconnection and explicit wire-end contacts at gesture completion.
use super::*;

impl Edit {
    /// Join only the requested degree-one ends, excluding their moving wires from targets.
    /// Resolve each contact against the current graph so two drops onto one route can split
    /// it successively. A named anchor declares one contact without replacing existing fixed
    /// endpoint identities; undeclared coincident identities and crossings remain ambiguous.
    pub(super) fn connect_wire_ends(&mut self, ends: &[u64]) -> Result<(), CommandError> {
        let mut excluded = BTreeSet::new();
        for &id in ends {
            let end = WireEndpoint::Junction(id);
            let wires: Vec<_> = self.project.wires.iter().filter(|wire| wire.endpoints.contains(&end)).collect();
            if wires.len() != 1 || !self.project.junctions.contains_key(&id) {
                return Err(CommandError::InvalidParams("connection must name a degree-one free end".into()));
            }
            excluded.insert(wires[0].ordinal);
        }
        for &id in ends {
            let source = WireEndpoint::Junction(id);
            let point = self.project.endpoint_position(source).ok_or_else(|| CommandError::InvalidParams("free end no longer exists".into()))?;
            let named = self.project.net_labels().iter().any(|label| label.style.contact() && label.at == point)
                || self.project.power_terminals().any(|(_, _, at)| at == point);
            let mut found = None;
            for wire in self.project.wires.iter().filter(|wire| !excluded.contains(&wire.ordinal)) {
                let path = self.project.wire_path(wire);
                if !path.windows(2).any(|pair| on_segment(point, pair[0], pair[1])) {
                    continue;
                }
                let target = if path.first() == Some(&point) {
                    Anchor::Existing(wire.endpoints[0])
                } else if path.last() == Some(&point) {
                    Anchor::Existing(wire.endpoints[1])
                } else {
                    Anchor::Split { wire: wire.ordinal, at: point }
                };
                if found.is_some_and(|old| old != target) {
                    if !named {
                        return Err(CommandError::InvalidParams("wire drop meets ambiguous wire contacts".into()));
                    }
                    if matches!(found, Some(Anchor::Split { .. })) && matches!(target, Anchor::Existing(_)) {
                        found = Some(target);
                    }
                    continue;
                }
                found = Some(target);
            }
            let mut joined = source;
            // An authored marker already bridges interior routes at this point. Attach to its
            // fixed contact rather than splitting a previously intact target wire unnecessarily.
            let target = match found {
                Some(Anchor::Split { .. }) if named => self.pin_contact(point, None)?.map(Anchor::Existing),
                target => target,
            };
            if let Some(target) = target {
                let target = self.resolve(target)?;
                joined = self.merge(source, target)?;
            }
            if let Some(pin) = self.pin_contact(point, found.map(|_| joined))? {
                self.merge(joined, pin)?;
            }
        }
        Ok(())
    }

    /// Join each hierarchical label and sheet pin whose anchor moved from `before` to the wire
    /// it lands on, as a moved symbol pin joins one in [`Self::contacts`]: a wire end there takes
    /// the label's or pin's identity, and a wire passing through is split there first. Wires
    /// already ending on the moved endpoint follow it and are not candidates; wire ends on
    /// another symbol pin or named anchor stay apart, and so do the free ends in `held`.
    ///
    /// A sheet pin follows the pin rule: two different candidates at its point refuse the edit.
    /// A hierarchical label already joins every wire through its anchor by coincidence, so it
    /// never refuses: it takes every free wire end there, or splits the one wire passing
    /// through when no wire ends there; on a crossing it splits neither.
    /// Endpoints that only appear in one snapshot (new or removed) are left alone. The cost is
    /// one pass over the sheet's hierarchy endpoints plus one broad-phase lookup per moved one.
    ///
    /// # Errors
    /// An ambiguous sheet pin contact, and any refusal of the split or merge steps, such as a
    /// no-connect mark at the point.
    pub(super) fn connect_moved_hierarchy(&mut self, before: &Project) -> Result<(), CommandError> {
        let hierarchy = |end: &WireEndpoint| matches!(end, WireEndpoint::Label(_) | WireEndpoint::SheetPin(_));
        if before.labels.is_empty() && before.subsheets.is_empty() {
            return Ok(());
        }
        let old: HashMap<WireEndpoint, Point> = before.hierarchy_endpoints().filter(|(end, _)| hierarchy(end)).collect();
        if old.is_empty() {
            return Ok(());
        }
        let moved: Vec<(WireEndpoint, Point)> =
            self.project.hierarchy_endpoints().filter(|(end, at)| hierarchy(end) && old.get(end).is_some_and(|old| old != at)).collect();
        let mut query = WireQuery::new(moved.len() > DIRECT_TOUCHED_LIMIT);
        for (end, point) in moved {
            self.wires_meeting((point, point), &mut query);
            let mut ends = Vec::new();
            let mut splits = Vec::new();
            for &i in &query.hits {
                let wire = &self.project.wires[i];
                if wire.endpoints.contains(&end) {
                    continue;
                }
                let path = self.route(wire);
                if !path.windows(2).any(|pair| on_segment(point, pair[0], pair[1])) {
                    continue;
                }
                let anchor = if path.first() == Some(&point) {
                    Anchor::Existing(wire.endpoints[0])
                } else if path.last() == Some(&point) {
                    Anchor::Existing(wire.endpoints[1])
                } else {
                    Anchor::Split { wire: wire.ordinal, at: point }
                };
                match anchor {
                    // Only a free end can take a fixed identity; a pin or named anchor touching
                    // this one stays a separate endpoint.
                    Anchor::Existing(WireEndpoint::Junction(id)) if !self.held.contains(&id) => {
                        if !ends.contains(&anchor) {
                            ends.push(anchor);
                        }
                    }
                    Anchor::Split { .. } => splits.push(anchor),
                    _ => {}
                }
            }
            let targets = if matches!(end, WireEndpoint::SheetPin(_)) {
                if ends.len() + splits.len() > 1 {
                    return Err(CommandError::InvalidParams("sheet pin drop meets ambiguous wire connections".into()));
                }
                ends.into_iter().chain(splits).collect()
            } else if !ends.is_empty() {
                ends
            } else if splits.len() == 1 {
                splits
            } else {
                Vec::new()
            };
            for target in targets {
                let other = self.resolve(target)?;
                self.merge(other, end)?;
                query.invalidate();
            }
        }
        Ok(())
    }
}

impl Project {
    /// Partition electrical contacts at a validated selection boundary without moving geometry.
    /// Pins of selected sheet symbols, selected sheet pins and selected hierarchical labels
    /// belong to the moving side, as symbol pins do. The sheet pins in `resting`, by child label
    /// ID, are selected but do not move, so every wire on them stays attached.
    /// Each cut creates one free junction shared by the wires on its detached side. A cut
    /// zero-length contact between touching pins is removed unless other wires meet there. Moving
    /// junctions keep their IDs (and attached intent); stationary routes retain their exact paths.
    /// The ordinary edit allocator bounds new IDs, and failure discards the entire candidate.
    pub(crate) fn detached_selection(
        &self,
        items: &crate::selection::Selection,
        resting: &BTreeSet<u64>,
        revision: u64,
    ) -> Result<Project, CommandError> {
        let mut incident = BTreeMap::<WireEndpoint, (bool, bool)>::new();
        for wire in self.wires.iter() {
            let moving = items.wires.contains(&wire.id());
            for end in wire.endpoints {
                let sides = incident.entry(end).or_default();
                if moving {
                    sides.0 = true;
                } else {
                    sides.1 = true;
                }
            }
        }
        let mut edit = Edit::new(self, revision);
        let mut cuts = BTreeMap::new();
        let sheet_pins = items.moving_sheet_pins(self);
        let labels = items.hierarchical_label_ids();
        for (end, (moving_wires, fixed_wires)) in incident {
            if matches!(end, WireEndpoint::SheetPin(id) if resting.contains(&id)) {
                continue;
            }
            let moving_owner = match end {
                WireEndpoint::Terminal(pin) => items.symbols.contains(&format!("symbol-{}", pin.symbol)),
                WireEndpoint::NetLabel(id) => items.net_labels.contains(&format!("net-label-{id}")),
                WireEndpoint::Junction(_) => moving_wires,
                // A pin of a selected sheet symbol moves with it, as does a selected pin.
                WireEndpoint::SheetPin(id) => sheet_pins.contains(&id),
                WireEndpoint::Label(id) => labels.contains(&id),
            };
            if (moving_owner && fixed_wires) || (!moving_owner && moving_wires) {
                let at = self.endpoint_position(end).ok_or_else(|| CommandError::InvalidParams("selection contact no longer exists".into()))?;
                cuts.insert(end, (!moving_owner, edit.free(at)?));
            }
        }
        let mut contacts = Vec::new();
        for (index, wire) in self.wires.iter().enumerate() {
            let moving = items.wires.contains(&wire.id());
            let endpoints =
                wire.endpoints.map(|end| cuts.get(&end).filter(|(cut_moving, _)| *cut_moving == moving).map_or(end, |(_, replacement)| *replacement));
            if endpoints != wire.endpoints {
                let path = self.wire_path(wire);
                if path.len() < 2 {
                    contacts.push((wire.ordinal, endpoints));
                    continue;
                }
                let next = &mut Arc::make_mut(&mut edit.project.sheet_mut().wires)[index];
                next.bends = Some(super::super::interior(&path)?);
                next.endpoints = endpoints;
            }
        }
        // A zero-length contact between touching pins goes with the pin that leaves it. When
        // other wires also met there, it stays as their link to the pin that remains. Every
        // replacement endpoint is installed before deciding, so two contacts left at one
        // point keep the pins that stay joined to each other.
        let wires = Arc::make_mut(&mut edit.project.sheet_mut().wires);
        for (ordinal, endpoints) in &contacts {
            if let Some(wire) = wires.iter_mut().find(|wire| wire.ordinal == *ordinal) {
                wire.endpoints = *endpoints;
            }
        }
        let stubs: BTreeSet<u64> = contacts
            .iter()
            .filter(|(ordinal, endpoints)| {
                !endpoints
                    .iter()
                    .filter(|end| cuts.values().any(|(_, cut)| cut == *end))
                    .any(|end| wires.iter().any(|other| other.ordinal != *ordinal && other.endpoints.contains(end)))
            })
            .map(|(ordinal, _)| *ordinal)
            .collect();
        wires.retain(|wire| !stubs.contains(&wire.ordinal));
        if !contacts.is_empty() {
            edit.project.prune_junctions();
        }
        edit.project.sheet_mut().connectivity = Arc::default();
        Ok(edit.project)
    }

    /// Move a symbol while leaving its old routes and pin branches in place. Every vacated
    /// connected pin becomes one junction shared by its old wires. Preview and commit use
    /// the same bounded allocator; invalid geometry fails without changing the snapshot.
    /// Moving to the same position is a no-op. Exact contacts at the destination still join.
    pub fn moved_symbol_disconnected(&self, symbol: &str, to: Point, revision: u64, auto_heal: bool) -> Result<Project, CommandError> {
        self.transformed_symbol(symbol, to, None, None, true, revision, auto_heal)
    }

    /// Detach the validated symbol's old pin contacts before applying its new pose, so
    /// preview and commit leave the original wire paths fixed even when only rotating or mirroring.
    pub(super) fn transformed_symbol_disconnected(
        &self,
        index: usize,
        to: Point,
        rotation: u8,
        mirrored: bool,
        revision: u64,
        healing: Healing,
    ) -> Result<Project, CommandError> {
        let items = crate::selection::Selection::one_symbol(self.symbols[index].id());
        let detached = self.detached_selection(&items, &BTreeSet::new(), revision)?;
        let mut moved = detached.clone();
        let symbol = &mut Arc::make_mut(&mut moved.sheet_mut().symbols)[index];
        symbol.position = to;
        symbol.rotation = rotation;
        symbol.mirrored = mirrored;
        moved.healed(&detached, revision, healing)
    }
}
