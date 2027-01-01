//! Capture a named marker's actual contacts before dragging it away from their old position.
use super::*;

/// A naming terminal, its old point and the fixed contacts it keeps, when a pose moves it.
type Captured = Option<(WireEndpoint, Point, BTreeSet<WireEndpoint>)>;

impl Edit {
    /// Apply a validated pose while retaining exact contacts of an offset naming terminal.
    /// Capture against the old geometry, so fixed pins and unsplit interiors remain connected.
    /// Refresh marker attachment restrictions for the returned pose before subsequent cleanup.
    pub(super) fn pose_symbol(&mut self, index: usize, to: Point, rotation: u8, mirrored: bool) -> Result<(), CommandError> {
        let captured = self.capture_pose(index, to, rotation, mirrored, &BTreeSet::new(), &BTreeSet::new())?;
        self.place_pose(index, to, rotation, mirrored, captured)
    }

    /// Capture the exact contacts an offset naming terminal must keep when its symbol takes a
    /// pose, against the current geometry. Pins of the other `moving` symbols are not fixed:
    /// they take their own poses in the same rigid batch and stay in contact by geometry.
    fn capture_pose(
        &mut self,
        index: usize,
        to: Point,
        rotation: u8,
        mirrored: bool,
        moving: &BTreeSet<u64>,
        reflected_routes: &BTreeSet<u64>,
    ) -> Result<Captured, CommandError> {
        let symbol = self.project.symbols().get(index).ok_or_else(|| CommandError::NotFound("symbol does not exist".into()))?;
        let own = symbol.ordinal;
        let contact = self.project.power_terminals().find_map(|(end, _, from)| {
            let WireEndpoint::Terminal(pin) = end else { return None };
            if pin.symbol != symbol.ordinal {
                return None;
            }
            let index = symbol.unit_definition().pin_index(pin.number())?;
            let target = symbol.unit_definition().pin_positions(to, rotation, mirrored)[index];
            (target != from).then_some((end, from, target))
        });
        let Some((end, from, target)) = contact else { return Ok(None) };
        self.remove_returned_legs(end, target)?;
        let mut fixed = self.capture_named_contact_except(end, from, reflected_routes)?;
        fixed.retain(|other| !matches!(other, WireEndpoint::Terminal(pin) if pin.symbol != own && moving.contains(&pin.symbol)));
        Ok(Some((end, from, fixed)))
    }

    /// Set a pose captured by [`Self::capture_pose`] and connect its retained contacts.
    fn place_pose(&mut self, index: usize, to: Point, rotation: u8, mirrored: bool, captured: Captured) -> Result<(), CommandError> {
        let symbol = &mut Arc::make_mut(&mut self.project.sheet_mut().symbols)[index];
        symbol.position = to;
        symbol.rotation = rotation;
        symbol.mirrored = mirrored;
        if let Some((end, from, fixed)) = captured {
            let at = self.project.endpoint_position(end).ok_or_else(|| CommandError::InvalidParams("missing named terminal".into()))?;
            let generated = self.retain_fixed_contacts(end, from, at, fixed)?;
            if !generated.is_empty() {
                Arc::make_mut(&mut self.project.sheet_mut().generated_legs).extend(generated);
            }
        }
        self.project.named_graph = Arc::default();
        self.attachments = self.project.wire_attachment_policy();
        Ok(())
    }

    /// Drop exact legs recorded by an earlier retained pose when the named terminal returns to
    /// a fixed contact's point. Authored routes and legs edited after creation are preserved.
    fn remove_returned_legs(&mut self, end: WireEndpoint, target: Point) -> Result<(), CommandError> {
        let legs = self.project.generated_legs.clone();
        let mut remove = Vec::new();
        let mut stale = Vec::new();
        for leg in legs.iter() {
            if leg.end != end {
                continue;
            }
            let Some(wire) = self.project.wires().iter().find(|wire| wire.ordinal() == leg.wire) else {
                stale.push(leg.wire);
                continue;
            };
            if !leg.matches(wire) {
                stale.push(leg.wire);
                continue;
            }
            if self.project.endpoint_position(leg.other) == Some(target) {
                remove.push(leg.wire);
            }
        }
        if remove.is_empty() && stale.is_empty() {
            return Ok(());
        }
        let sheet = self.project.sheet_mut();
        Arc::make_mut(&mut sheet.wires).retain(|wire| !remove.contains(&wire.ordinal()));
        Arc::make_mut(&mut sheet.generated_legs).retain(|leg| !remove.contains(&leg.wire) && !stale.contains(&leg.wire));
        self.touched.extend(remove);
        Ok(())
    }

    /// Retain all exact authored wire contacts of a globally naming terminal. Fixed pins stay
    /// put and receive a connecting leg; wire interiors split using the shared bounded allocator.
    pub(super) fn capture_named_contact(&mut self, end: WireEndpoint, from: Point) -> Result<BTreeSet<WireEndpoint>, CommandError> {
        self.capture_named_contact_except(end, from, &BTreeSet::new())
    }

    /// Capture stationary wire contacts. Routes reflecting together with the terminal keep
    /// their exact contact without a split or a generated leg.
    fn capture_named_contact_except(
        &mut self,
        end: WireEndpoint,
        from: Point,
        reflected_routes: &BTreeSet<u64>,
    ) -> Result<BTreeSet<WireEndpoint>, CommandError> {
        let mut fixed: BTreeSet<_> = self
            .project
            .symbols()
            .iter()
            .flat_map(|s| s.terminals().into_iter().map(WireEndpoint::Terminal).zip(s.pins()))
            .chain(self.project.hierarchy_endpoints())
            .filter_map(|(other, at)| (other != end && at == from).then_some(other))
            .collect();
        let wires: Vec<_> = self.project.wires().to_vec();
        for wire in wires {
            self.compare()?;
            if reflected_routes.contains(&wire.ordinal())
                || wire.endpoints().contains(&end)
                || !super::super::path_contains_point(&self.project.wire_path(&wire), from)
            {
                continue;
            }
            let contact = self.split(wire.ordinal(), from)?;
            match contact {
                WireEndpoint::Junction(_) => {
                    self.merge(contact, end)?;
                }
                other if other != end => {
                    fixed.insert(other);
                }
                _ => {}
            }
        }
        Ok(fixed)
    }
    /// Connect a moved contact back to fixed terminals without duplicate wire identities.
    /// Returns the exact legs it created so a later return can remove only those routes.
    pub(super) fn retain_fixed_contacts(
        &mut self,
        end: WireEndpoint,
        from: Point,
        to: Point,
        fixed: BTreeSet<WireEndpoint>,
    ) -> Result<Vec<crate::wire::GeneratedLeg>, CommandError> {
        let mut generated = Vec::new();
        for other in fixed {
            if !self.project.wires().iter().any(|wire| wire.endpoints().contains(&other) && wire.endpoints().contains(&end)) {
                let path = crate::schematic::orthogonal_path([from, to], true);
                self.draw([other, end], &path)?;
                let wire = self
                    .project
                    .wires()
                    .iter()
                    .find(|wire| wire.endpoints() == [other, end])
                    .ok_or_else(|| CommandError::Unavailable("generated contact leg is missing".into()))?;
                generated.push(crate::wire::GeneratedLeg { wire: wire.ordinal(), end, other, bends: wire.bends().map(|bends| bends.to_vec()) });
            }
        }
        self.touched.extend(self.project.wires().iter().filter(|w| w.endpoints().contains(&end)).map(|w| w.ordinal()));
        Ok(generated)
    }
}

impl Edit {
    /// Join each pin that left a label's point since `before` to that label by a wire, as a
    /// moved label is joined to the pins it leaves. Labels that can travel with the part have
    /// done so by then ([`Project::carried_labels`]). Covers net labels that make contact and
    /// hierarchical labels, when the label stayed put and nothing else connects the two now.
    /// The wire takes the shortest route clear of other nets and is marked touched. Such a wire
    /// goes away again when its pin comes back to the label.
    ///
    /// # Errors
    /// Fails when no clear route exists, another pin of the same part now sits on the label and
    /// the wire would short the two, a no-connect mark forbids the wire, or a wire or ID limit is
    /// reached.
    pub(super) fn keep_label_contacts(&mut self, before: &Project, auto_heal: bool) -> Result<(), CommandError> {
        self.drop_returned_label_wires(before, auto_heal);
        let contacts = self.project.left_labels(before);
        if contacts.is_empty() {
            return Ok(());
        }
        self.project.check_left_labels(before, &contacts)?;
        self.attachments = self.project.wire_attachment_policy();
        for [label, pin] in contacts {
            self.project.sheet_mut().connectivity = Arc::default();
            self.project.named_graph = Arc::default();
            let nets = self.project.connectivity();
            if nets.net_index_for_endpoint(label).is_some_and(|net| nets.net_index_for_endpoint(pin) == Some(net)) {
                continue;
            }
            let [Some(from), Some(to)] = [label, pin].map(|end| self.project.endpoint_position(end)) else { continue };
            let bends = self.project.end_route([label, pin])?;
            let path = super::super::wire_path(&Wire { ordinal: 0, endpoints: [label, pin], bends, locked: false }, from, to);
            self.draw([label, pin], &path)?;
        }
        self.project.sheet_mut().connectivity = Arc::default();
        self.project.named_graph = Arc::default();
        Ok(())
    }

    /// Remove each unlocked wire that directly joins a label and a part pin which this edit
    /// brought to one point, when nothing of a drawn route is lost: the wire now has no length,
    /// or it still has the route that [`Self::keep_label_contacts`] would give it. The contact at
    /// that point already connects the two. A wire with any other route was drawn or edited by
    /// hand and stays, unless `auto_heal` follows, which would take its loop away and leave a wire
    /// without length. A wire that another label or power pin touched along its earlier route
    /// always stays.
    fn drop_returned_label_wires(&mut self, before: &Project, auto_heal: bool) {
        let project = &self.project;
        let returned = |wire: &&Wire| {
            let (label, pin) = match wire.endpoints() {
                [label @ (WireEndpoint::Label(_) | WireEndpoint::NetLabel(_)), pin @ WireEndpoint::Terminal(_)]
                | [pin @ WireEndpoint::Terminal(_), label @ (WireEndpoint::Label(_) | WireEndpoint::NetLabel(_))] => (label, pin),
                _ => return false,
            };
            let at = project.endpoint_position(pin);
            // Label positions are looked up one by one, so only for pins that moved.
            if wire.locked || at.is_none() || before.endpoint_position(pin) == at || project.endpoint_position(label) != at {
                return false;
            }
            let Some(old) = before.wires().iter().find(|old| old.ordinal() == wire.ordinal()) else { return false };
            let path = before.wire_path(old);
            let collapsed = project.wire_path(wire).iter().all(|point| Some(*point) == at);
            if !auto_heal && !collapsed && !before.has_automatic_route(old.endpoints(), &path) {
                return false;
            }
            !before.wire_markers().any(|(end, _, at, _)| end != label && end != pin && super::super::path_contains_point(&path, at))
        };
        let drop: BTreeSet<u64> = project.wires().iter().filter(returned).map(|wire| wire.ordinal()).collect();
        if !drop.is_empty() {
            Arc::make_mut(&mut self.project.sheet_mut().wires).retain(|wire| !drop.contains(&wire.ordinal()));
            self.touched.extend(drop);
        }
    }
}

impl Project {
    /// Whether `path` between `ends` is the route a new automatic wire between them takes here.
    /// False when an end is missing or no clear route exists.
    fn has_automatic_route(&self, ends: [WireEndpoint; 2], path: &[Point]) -> bool {
        let [Some(from), Some(to)] = ends.map(|end| self.endpoint_position(end)) else { return false };
        // Generated wires start at their label, and the derived route depends on the direction.
        let Ok(bends) = self.end_route(ends) else { return false };
        super::super::wire_path(&Wire { ordinal: 0, endpoints: ends, bends, locked: false }, from, to) == path
    }

    /// Pairs of a label that stayed where `before` has it and a part pin that was at its point
    /// there and is elsewhere now, in symbol and pin order.
    fn left_labels(&self, before: &Project) -> Vec<[WireEndpoint; 2]> {
        let stayed: BTreeSet<_> = self.wire_markers().map(|(end, _, at, _)| (end, at.x_nm, at.y_nm)).collect();
        let mut labels: BTreeMap<(i64, i64), Vec<WireEndpoint>> = BTreeMap::new();
        for (end, _, at, _) in before.wire_markers() {
            if !matches!(end, WireEndpoint::Terminal(_)) && stayed.contains(&(end, at.x_nm, at.y_nm)) {
                labels.entry((at.x_nm, at.y_nm)).or_default().push(end);
            }
        }
        if labels.is_empty() {
            return Vec::new();
        }
        let mut left = Vec::new();
        for symbol in before.symbols() {
            for (pin, at) in symbol.terminals().into_iter().zip(symbol.pins()) {
                if let Some(here) = labels.get(&(at.x_nm, at.y_nm))
                    && self.terminal_position(pin).is_some_and(|now| now != at)
                {
                    left.extend(here.iter().map(|label| [*label, WireEndpoint::Terminal(pin)]));
                }
            }
        }
        left
    }

    /// Refuse a wire back to a left label (`contacts`, see [`Self::left_labels`]) that another pin
    /// of the same part now sits on, as a half turn can put it: the label would join both pins.
    /// A pin that was on the label's net in `before` changes nothing and is allowed.
    fn check_left_labels(&self, before: &Project, contacts: &[[WireEndpoint; 2]]) -> Result<(), CommandError> {
        let nets = before.connectivity();
        for &[label, pin] in contacts {
            let (WireEndpoint::Terminal(pin), Some(at)) = (pin, self.endpoint_position(label)) else { continue };
            let Some(symbol) = self.terminal_symbol(pin) else { continue };
            let net = nets.net_index_for_endpoint(label);
            let landed = symbol.terminals().into_iter().zip(symbol.pins()).find(|&(other, position)| {
                position == at && before.terminal_position(other) != Some(at) && (net.is_none() || nets.net_index_for(other) != net)
            });
            if let Some((other, _)) = landed {
                let text = self.net_labels().iter().find(|text| WireEndpoint::NetLabel(text.id) == label).map(|text| ("Label", &text.name));
                let port = || self.hierarchical_labels().iter().find(|port| WireEndpoint::Label(port.id) == label);
                let (kind, name) = text.or_else(|| port().map(|port| ("Hierarchical label", &port.name))).unzip();
                return Err(CommandError::InvalidParams(format!(
                    "{} {} would land on pin {} of {} and join two nets. Move the label first.",
                    kind.unwrap_or("Label"),
                    name.map_or("", |name| name.as_str()),
                    other.number(),
                    self.reference(symbol)
                )));
            }
        }
        Ok(())
    }

    /// Refuse the nets that labels carried since `before` ([`Self::carried_labels`]) join where
    /// they land, unless `landing` accepts joined nets. The check on landing pins compares pins
    /// and wires only, so it misses a label carried onto another label. Labels in `selected`
    /// (object IDs of net labels and hierarchical labels) were moved on purpose and are not reviewed.
    ///
    /// # Errors
    /// [`CommandError::JoinsNets`], as for a landing pin.
    pub(crate) fn review_carried_labels(&self, before: &Project, selected: &BTreeSet<String>, landing: Landing) -> Result<(), CommandError> {
        if landing.join_nets {
            return Ok(());
        }
        let key = |at: Point| (at.x_nm, at.y_nm);
        let texts = before.net_labels().iter().map(|label| (label.object_id(), WireEndpoint::NetLabel(label.id)));
        let ports = before.hierarchical_labels().iter().map(|label| (format!("label-{}", label.id), WireEndpoint::Label(label.id)));
        let selected: BTreeSet<_> = texts.chain(ports).filter(|(id, _)| selected.contains(id)).map(|(_, end)| end).collect();
        let old: BTreeMap<_, _> = before.hierarchy_endpoints().collect();
        // Where each carried label went. Sheet pins move only with their sheet, which has its own review.
        let mut carried: BTreeMap<(i64, i64), Point> = BTreeMap::new();
        let mut fixed: BTreeSet<(i64, i64)> = BTreeSet::new();
        for (end, at) in self.hierarchy_endpoints() {
            match old.get(&end) {
                Some(&from) if from == at => drop(fixed.insert(key(at))),
                Some(&from) if !matches!(end, WireEndpoint::SheetPin(_)) && !selected.contains(&end) => drop(carried.insert(key(at), from)),
                _ => {}
            }
        }
        if carried.is_empty() {
            return Ok(());
        }
        let mut pins = Vec::new();
        for (pin, at) in self.symbols().iter().flat_map(|symbol| symbol.terminals().into_iter().zip(symbol.pins())) {
            match before.terminal_position(pin) {
                Some(from) if from == at => drop(fixed.insert(key(at))),
                Some(from) if carried.get(&key(at)) == Some(&from) => pins.push((WireEndpoint::Terminal(pin), at)),
                _ => {}
            }
        }
        // Most labels land on empty paper, where they can join nothing.
        pins.retain(|(_, at)| fixed.contains(&key(*at)));
        if pins.is_empty() { Ok(()) } else { self.review_landed(before, pins, landing) }
    }

    /// Take each label that `before` has on a part pin along when that part has only shifted since,
    /// so a drag leaves labels where they were drawn on the part. A label stays when something
    /// else holds it: a pin, sheet pin or other anchor there that did not move, or a wire through
    /// its point that did not shift with the part as a whole, such as one that only follows the
    /// pin. A label on a power pin stays too; that pin
    /// keeps its contacts by wires. Labels that already moved with the edit are left alone.
    ///
    /// # Errors
    /// Fails when a label would leave the range that labels are stored in. A pin can reach past
    /// it, as only the part's own position is limited.
    pub(crate) fn carried_labels(&self, before: &Project) -> Result<Self, CommandError> {
        let key = |at: Point| (at.x_nm, at.y_nm);
        let power: BTreeSet<_> = before.power_terminals().map(|(end, ..)| end).collect();
        // Old point to new point, for every point that holds a label to carry.
        let mut shifts: BTreeMap<(i64, i64), Point> = BTreeMap::new();
        let mut labels: BTreeSet<WireEndpoint> = BTreeSet::new();
        for [label, pin] in self.left_labels(before) {
            let WireEndpoint::Terminal(terminal) = pin else { continue };
            let shifted = before.terminal_symbol(terminal).zip(self.terminal_symbol(terminal));
            if power.contains(&pin) || shifted.is_none_or(|(old, new)| (old.rotation, old.mirrored) != (new.rotation, new.mirrored)) {
                continue;
            }
            if let (Some(from), Some(to)) = (before.terminal_position(terminal), self.terminal_position(terminal)) {
                shifts.insert(key(from), to);
                labels.insert(label);
            }
        }
        if shifts.is_empty() {
            return Ok(self.clone());
        }
        let [old_anchors, new_anchors] = [before, self].map(|project| project.hierarchy_endpoints().collect::<BTreeMap<_, _>>());
        // Another pin of the shifted part may land on an old point; only what never moved holds.
        let pins = before.symbols().iter().flat_map(|symbol| symbol.terminals().into_iter().zip(symbol.pins()));
        let pins = pins.filter(|(pin, at)| shifts.contains_key(&key(*at)) && self.terminal_position(*pin) == Some(*at)).map(|(_, at)| at);
        let pins: Vec<_> = pins.collect();
        let others = old_anchors.iter().filter(|(end, at)| !labels.contains(end) && new_anchors.get(end) == Some(at)).map(|(_, at)| *at);
        for held in pins.into_iter().chain(others) {
            shifts.remove(&key(held));
        }
        let position = |project: &Project, anchors: &BTreeMap<WireEndpoint, Point>, end: WireEndpoint| match end {
            WireEndpoint::Terminal(_) | WireEndpoint::Junction(_) => project.endpoint_position(end),
            _ => anchors.get(&end).copied(),
        };
        // A label that stays can hold a wire that others travel with, so repeat until none drops out.
        // Then the order of the wires does not matter.
        loop {
            let mut settled = true;
            for wire in before.wires() {
                let [Some(from), Some(to)] = wire.endpoints().map(|end| position(before, &old_anchors, end)) else { continue };
                let (low, high) = super::super::route_bounds(wire, from, to);
                let near: Vec<_> = shifts
                    .range((low.x_nm, i64::MIN)..=(high.x_nm, i64::MAX))
                    .filter(|((_, y), _)| (low.y_nm..=high.y_nm).contains(y))
                    .map(|(&(x_nm, y_nm), &to)| (Point { x_nm, y_nm }, to))
                    .collect();
                if near.is_empty() {
                    continue;
                }
                let path = super::super::wire_path(wire, from, to);
                let now = self.wires().binary_search_by_key(&wire.ordinal(), |wire| wire.ordinal()).ok().map(|index| &self.wires()[index]);
                // An end on the label itself goes wherever the label does.
                let end_at = |end: WireEndpoint| match position(self, &new_anchors, end) {
                    Some(at) if labels.contains(&end) => Some(shifts.get(&key(at)).copied().unwrap_or(at)),
                    at => at,
                };
                let now = now.and_then(|wire| {
                    let [Some(from), Some(to)] = wire.endpoints().map(end_at) else { return None };
                    Some(([from, to], super::super::wire_path(wire, from, to)))
                });
                let offset = |a: Point, b: Point| (b.x_nm - a.x_nm, b.y_nm - a.y_nm);
                for (old, new) in near {
                    let shifted = now.as_ref().is_some_and(|(ends, now)| {
                        [offset(from, ends[0]), offset(to, ends[1])] == [offset(old, new); 2] && super::super::path_contains_point(now, new)
                    });
                    if super::super::path_contains_point(&path, old) && !shifted {
                        settled = shifts.remove(&key(old)).is_none() && settled;
                    }
                }
            }
            if settled {
                break;
            }
        }
        if shifts.is_empty() {
            return Ok(self.clone());
        }
        if !shifts.values().all(super::super::valid_point) {
            return Err(CommandError::InvalidParams("a label on the moved part would leave the schematic bounds".into()));
        }
        let mut next = self.clone();
        let sheet = next.sheet_mut();
        for label in Arc::make_mut(&mut sheet.net_labels).iter_mut().filter(|label| labels.contains(&WireEndpoint::NetLabel(label.id))) {
            if let Some(to) = shifts.get(&key(label.at)) {
                label.at = *to;
            }
        }
        for label in Arc::make_mut(&mut sheet.labels).iter_mut().filter(|label| labels.contains(&WireEndpoint::Label(label.id))) {
            if let Some(to) = shifts.get(&key(label.at)) {
                label.at = *to;
            }
        }
        sheet.connectivity = Arc::default();
        next.named_graph = Arc::default();
        Ok(next)
    }

    /// Keep pins that moved since `before` joined to the unselected labels at their old points;
    /// see [`Edit::keep_label_contacts`]. `auto_heal` says whether the
    /// caller heals the result. Returns the candidate unchanged when no pin left one.
    pub(crate) fn kept_label_contacts(&self, before: &Project, revision: u64, auto_heal: bool) -> Result<Self, CommandError> {
        let mut edit = Edit::new(self, revision);
        edit.keep_label_contacts(before, auto_heal)?;
        if edit.touched.is_empty() { Ok(self.clone()) } else { edit.finish(false) }
    }

    /// Set a current-sheet pose while preserving naming-terminal contacts. Existing explicit
    /// routes keep their endpoints and authored bends; no automatic route cleanup is performed.
    /// A following wire that passed a fixed label or power pin keeps its old route to it, as in a
    /// move, so turning or mirroring in place does not take the label off its net.
    /// A pin that lands on another symbol's pin is treated as `landing` says.
    /// Invalid indices, coordinates, orientations or bounded contact allocations fail atomically,
    /// as does a pose that would leave another net's label on a pin or a following wire, or lay a
    /// following wire along another net's wire or over its pin.
    pub(crate) fn retained_symbol_pose(
        &self,
        index: usize,
        to: Point,
        rotation: u8,
        mirrored: bool,
        revision: u64,
        landing: Landing,
    ) -> Result<Self, CommandError> {
        let posed = self.symbols().get(index).map(|symbol| symbol.ordinal).into_iter().collect();
        let next = self
            .retained_symbol_poses(&[(index, to, rotation, mirrored)], revision, &BTreeSet::new())?
            .kept_anchor_routes(self)?
            .kept_label_contacts(self, revision, false)?
            .led_around_own_pins(self, &BTreeSet::new())?
            .linked_where_moved(self, &posed, revision, landing)?;
        let unchanged = BTreeSet::new();
        next.check_label_contacts(self, &[index], &unchanged, landing)?;
        next.check_followed_wires(self, &unchanged, landing)?;
        next.check_followed_crossings(self, &unchanged)?;
        Ok(next)
    }

    /// Refuse a turn or mirror that leaves a net label or hierarchical label on a pin of a posed
    /// symbol it did not touch before. Labels do not follow a symbol that turns or mirrors in
    /// place, and both kinds connect a pin at their anchor, so a label left on one pin's old
    /// position can land on another pin of the same part and join two nets without warning.
    /// Net labels and hierarchical labels whose object IDs are in `moved` move with the edit and
    /// are not checked. A label that already names the pin's net in `before`
    /// changes nothing and is allowed. So is a label on another symbol's pin, where `landing`
    /// connects touching pins: that pair was reviewed as a pin contact. `posed` lists symbol
    /// indices shared by both snapshots.
    pub(crate) fn check_label_contacts(
        &self,
        before: &Project,
        posed: &[usize],
        moved: &BTreeSet<String>,
        landing: Landing,
    ) -> Result<(), CommandError> {
        let nets = before.connectivity();
        // The pins that stayed, which a posed pin can have connected to at their exact point.
        let stationary: BTreeSet<_> = if landing.connect_pins {
            let others = self.symbols().iter().enumerate().filter(|(index, _)| !posed.contains(index));
            others.flat_map(|(_, symbol)| symbol.pins()).map(|at| (at.x_nm, at.y_nm)).collect()
        } else {
            BTreeSet::new()
        };
        for &index in posed {
            let (Some(symbol), Some(old)) = (self.symbols().get(index), before.symbols().get(index)) else { continue };
            for ((terminal, at), from) in symbol.terminals().into_iter().zip(symbol.pins()).zip(old.pins()) {
                let net = nets.net_index_for_endpoint(WireEndpoint::Terminal(terminal));
                if at == from || stationary.contains(&(at.x_nm, at.y_nm)) {
                    continue;
                }
                // Contact net labels that stay put, then hierarchical labels that do.
                let texts = self
                    .net_labels()
                    .iter()
                    .filter(|label| label.style.contact() && !moved.contains(&label.object_id()))
                    .map(|label| ("Label", label.name.as_str(), label.at, WireEndpoint::NetLabel(label.id)));
                let ports = self
                    .hierarchical_labels()
                    .iter()
                    .filter(|label| !moved.contains(&format!("label-{}", label.id)))
                    .map(|label| ("Hierarchical label", label.name.as_str(), label.at, WireEndpoint::Label(label.id)));
                let landed = texts
                    .chain(ports)
                    .find(|&(_, _, anchor, end)| anchor == at && nets.net_index_for_endpoint(end).is_none_or(|label| Some(label) != net));
                if let Some((kind, name, ..)) = landed {
                    return Err(CommandError::InvalidParams(format!(
                        "{kind} {name} would land on pin {} of {} and join two nets. Move the label first.",
                        terminal.number(),
                        self.reference(symbol)
                    )));
                }
            }
        }
        Ok(())
    }

    /// Apply several current-sheet poses as one rigid batch with the same contact retention as
    /// [`Self::retained_symbol_pose`], cleaning up once after the last. Every contact is captured
    /// from the geometry before the first pose, so an earlier pose cannot move a pin into a later
    /// terminal's old contact point. Any invalid pose rejects all.
    pub(crate) fn retained_symbol_poses(
        &self,
        poses: &[(usize, Point, u8, bool)],
        revision: u64,
        reflected_routes: &BTreeSet<u64>,
    ) -> Result<Self, CommandError> {
        let mut edit = Edit::new(self, revision);
        let moving: BTreeSet<_> = poses.iter().filter_map(|&(index, ..)| self.symbols().get(index).map(|symbol| symbol.ordinal)).collect();
        let mut captured = Vec::with_capacity(poses.len());
        for &(index, to, rotation, mirrored) in poses {
            if !valid_point(&to) || rotation > 3 {
                return Err(CommandError::InvalidParams("invalid symbol pose".into()));
            }
            captured.push(edit.capture_pose(index, to, rotation, mirrored, &moving, reflected_routes)?);
        }
        for (&(index, to, rotation, mirrored), captured) in poses.iter().zip(captured) {
            edit.place_pose(index, to, rotation, mirrored, captured)?;
        }
        if edit.touched.is_empty() { Ok(edit.project) } else { edit.finish(false) }
    }

    /// Move an existing named marker with its touching wires, independent of placement order.
    /// Free-end/branch contacts become explicit marker endpoints; interior routes split at
    /// the old anchor. Part instance pins and other named anchors stay fixed and gain a connecting
    /// leg. Preview and commit allocate at the same revision. Invalid geometry, exhausted IDs
    /// or wire limits reject the entire candidate; rotation alone never rewrites contacts.
    pub fn dragged_net_label(&self, id: u64, to: Point, rotation: u16, revision: u64, auto_heal: bool) -> Result<Self, CommandError> {
        let preview = self.preview_net_label(id, to, rotation)?;
        if self.net_labels().iter().any(|label| label.id == id && !label.style.contact()) {
            return Ok(preview);
        }
        let end = WireEndpoint::NetLabel(id);
        let from = self.endpoint_position(end).ok_or_else(|| CommandError::NotFound("unknown net label on this sheet".into()))?;
        if from == to {
            return Ok(preview);
        }
        let mut edit = Edit::new(self, revision);
        let fixed = edit.capture_named_contact(end, from)?;
        edit.project = edit.project.preview_net_label(id, to, rotation)?;
        let _ = edit.retain_fixed_contacts(end, from, to, fixed)?;
        if edit.touched.is_empty() { Ok(edit.project) } else { edit.finish(auto_heal) }
    }
}
