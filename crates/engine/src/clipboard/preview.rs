//! Stable transient identities and cached logical work for schematic clipboard motion.
use super::*;

/// A disposable schematic preview caches child-sheet creation, identity/reference/package mapping
/// and validation once. Cursor motion transforms only introduced root geometry; the host must
/// still submit the original portable text to the revision-checked paste command for publication.
#[derive(Clone, Debug)]
pub struct SchematicPastePreview {
    pub(super) project: Arc<Project>,
    anchor: Point,
    selected: Selection,
    junctions: BTreeSet<u64>,
    labels: BTreeSet<u64>,
    blocks: BTreeSet<u64>,
    /// The destination's no-connect marks, which pasted bus entries must not land on.
    existing_marks: crate::no_connect::WireAttachments,
}
/// Worker-computed cursor indexes, separate from the shared project snapshot.
#[cfg(any(target_arch = "wasm32", test))]
#[derive(Serialize, Deserialize)]
pub(super) struct CursorIndexes {
    selected: Value,
    junctions: BTreeSet<u64>,
    labels: BTreeSet<u64>,
    blocks: BTreeSet<u64>,
    existing_marks: crate::no_connect::WireAttachments,
}

#[cfg(any(target_arch = "wasm32", test))]
impl SchematicPastePreview {
    /// Keep both the attachment map and the identity comparisons on the worker.
    pub(super) fn indexes(self) -> CursorIndexes {
        CursorIndexes {
            selected: serde_json::json!(self.selected),
            junctions: self.junctions,
            labels: self.labels,
            blocks: self.blocks,
            existing_marks: self.existing_marks,
        }
    }

    /// Attach the prepared indexes without scanning the destination again.
    pub(super) fn from_indexes(project: Project, anchor: Point, indexes: CursorIndexes) -> Result<Self, String> {
        let CursorIndexes { selected, junctions, labels, blocks, existing_marks } = indexes;
        let selected = Selection::parse(&selected).ok_or("Invalid block cursor selection.")?;
        Ok(Self { project: Arc::new(project), anchor, selected, junctions, labels, blocks, existing_marks })
    }
}

impl Fragment {
    /// Prepare the complete logical candidate once with stable transient sheet and object IDs.
    /// Whole-group rotation is applied by the preview's at method, independently of preparation.
    pub fn preview(&self, destination: &Project, first_id: u64, options: &PasteOptions) -> Result<SchematicPastePreview, CommandError> {
        let mut policy = options.clone();
        policy.quarter_turns = 0;
        let (project, selected) = self.placed_unchecked(destination, self.anchor, first_id, &policy)?;
        Ok(SchematicPastePreview::new(destination, project, self.anchor, selected))
    }
}
impl SchematicPastePreview {
    /// The candidate is already placed on the addressed destination sheet. Select its
    /// appended objects and use the placement point as the cursor anchor.
    pub(super) fn block(destination: &Project, project: Project, anchor: Point) -> Self {
        let selected = Selection {
            symbols: project.symbols.iter().skip(destination.symbols.len()).map(|s| s.id()).collect(),
            wires: project.wires.iter().skip(destination.wires.len()).map(|w| w.id()).collect(),
            net_labels: project.net_labels.iter().skip(destination.net_labels.len()).map(|l| l.object_id()).collect(),
            texts: project.texts.iter().skip(destination.texts.len()).map(|t| t.object_id()).collect(),
            graphics: project.graphics.iter().skip(destination.graphics.len()).map(|g| g.object_id()).collect(),
            ..Default::default()
        };
        Self::new(destination, project, anchor, selected)
    }

    /// Collect introduced junctions, ports and sheet symbols by identity, retaining the
    /// destination's attachment policy for checking motion against existing marks.
    fn new(destination: &Project, project: Project, anchor: Point, selected: Selection) -> Self {
        let junctions = project.junctions.keys().filter(|id| !destination.junctions.contains_key(id)).copied().collect();
        let labels = project.labels.iter().filter(|l| !destination.labels.iter().any(|old| old.id == l.id)).map(|l| l.id).collect();
        let blocks = project.subsheets.iter().filter(|b| !destination.subsheets.iter().any(|old| old.id == b.id)).map(|b| b.id).collect();
        let existing_marks = destination.wire_attachment_policy();
        Self { project: Arc::new(project), anchor, selected, junctions, labels, blocks, existing_marks }
    }

    /// Introduced flat objects on the addressed destination root, excluding child-sheet contents.
    pub fn selection(&self) -> &Selection {
        &self.selected
    }
    /// A new root sheet symbol can be highlighted without using display names as identities.
    pub fn sheet_symbol(&self) -> Option<u64> {
        self.blocks.first().copied()
    }
    /// Translate/rotate introduced root geometry only, retaining cached child sheets, IDs and
    /// package/reference choices. Sheet symbols retain their model-supported orientation.
    /// Refuses a position where a pasted bus entry's wire end lands on a no-connect mark already
    /// in the destination, as the paste command would.
    pub fn at(&self, at: Point, turns: u8) -> Result<Arc<Project>, CommandError> {
        if (!self.blocks.is_empty() || !self.labels.is_empty()) && !turns.is_multiple_of(4) {
            return Err(invalid("hierarchical sheet symbols and interfaces retain their orientation"));
        }
        let mut next = (*self.project).clone();
        let sheet = next.sheet_mut();
        for symbol in Arc::make_mut(&mut sheet.symbols) {
            if self.selected.symbols.contains(&symbol.id()) {
                symbol.position = transformed(symbol.position, self.anchor, at, turns)?;
                if symbol.position.x_nm.abs() > crate::schematic::MAX_CENTER_NM || symbol.position.y_nm.abs() > crate::schematic::MAX_CENTER_NM {
                    return Err(invalid("pasted symbol exceeds sheet bounds"));
                }
                symbol.rotation = (symbol.rotation + turns % 4) % 4;
            }
        }
        for (id, point) in Arc::make_mut(&mut sheet.junctions) {
            if self.junctions.contains(id) {
                *point = transformed(*point, self.anchor, at, turns)?;
            }
        }
        for label in Arc::make_mut(&mut sheet.net_labels) {
            if self.selected.net_labels.contains(&label.object_id()) {
                label.at = transformed(label.at, self.anchor, at, turns)?;
                label.rotation = (label.rotation + u16::from(turns % 4) * 90) % 360;
            }
        }
        for label in Arc::make_mut(&mut sheet.labels) {
            if self.labels.contains(&label.id) {
                label.at = transformed(label.at, self.anchor, at, turns)?;
            }
        }
        for block in Arc::make_mut(&mut sheet.subsheets) {
            if self.blocks.contains(&block.id) {
                block.at = transformed(block.at, self.anchor, at, 0)?;
            }
        }
        for text in Arc::make_mut(&mut sheet.texts) {
            if self.selected.texts.contains(&text.object_id()) {
                transform_text(text, self.anchor, at, turns)?;
            }
        }
        for graphic in Arc::make_mut(&mut sheet.graphics) {
            if self.selected.graphics.contains(&graphic.object_id()) {
                transform_graphic(graphic, self.anchor, at, turns)?;
            }
        }
        for bus in Arc::make_mut(&mut sheet.buses) {
            if self.selected.buses.contains(&bus.object_id()) {
                transform_bus(bus, self.anchor, at, turns)?;
            }
        }
        for entry in Arc::make_mut(&mut sheet.bus_entries) {
            if self.selected.bus_entries.contains(&entry.object_id()) {
                transform_bus_entry(entry, self.anchor, at, turns)?;
            }
        }
        for wire in Arc::make_mut(&mut sheet.wires) {
            if self.selected.wires.contains(&wire.id()) {
                wire.bends =
                    wire.bends.as_ref().map(|points| points.iter().map(|p| transformed(*p, self.anchor, at, turns)).collect()).transpose()?;
            }
        }
        sheet.connectivity = Arc::default();
        next.named_graph = Arc::default();
        check_pasted_entries(&self.existing_marks, &next, &self.selected)?;
        next.validate_hierarchy().map_err(invalid)?;
        Ok(Arc::new(next))
    }
}
