//! Read-only painting of a schematic sheet, in the editor's paint order. A layer takes a painter,
//! the project, a camera and the display settings, so it needs no session, input or widgets. The
//! editor passes its selection, highlights and active tool as an [`Overlay`] and draws its own
//! widgets between the layers.

use super::*;
use std::collections::BTreeSet;

/// What the editor adds to the saved sheet: selection and highlight colours, text hidden behind
/// an inline editor, and the active tool's pending object. Positions are sheet points unless
/// noted.
pub(super) struct Overlay<'a> {
    pub preview_field: Option<&'a fields::Drag>,
    pub tool: Option<&'a Tool>,
    /// A symbol drawn at another position while it is moved.
    pub moved: Option<&'a (SymbolPlacement, Point)>,
    /// Wires follow `moved` only when the painted project does not already contain the move.
    pub moves_wires: bool,
    pub preview_selection: bool,
    pub preview_hierarchy: &'a BTreeSet<(crate::hierarchy::Kind, u64)>,
    pub preview_wires: &'a BTreeSet<String>,
    pub preview_nc_symbols: &'a BTreeSet<String>,
    pub preview_nc_attachments: &'a BTreeSet<(pcbcraft_engine::no_connect::Attachment, i64, i64)>,
    pub selected: &'a Selection,
    pub highlighted: &'a Selection,
    /// Wires drawn as selected and highlighted, which a wire tool clears.
    pub selected_wires: &'a BTreeSet<String>,
    pub highlighted_wires: &'a BTreeSet<String>,
    pub selected_hierarchy: Option<(crate::hierarchy::Kind, u64)>,
    /// The contacts of the highlighted net.
    pub net: Option<&'a BTreeSet<WireEndpoint>>,
    pub editing: Option<&'a crate::inline_text::Target>,
    /// Values shown instead of the saved ones, by component.
    pub sources: &'a fields::SourceLabels,
    /// The previewed assembly variant, whose fitted choices the [`dnp`] marks follow. None is Base.
    pub build: Option<&'a pcbcraft_engine::board::assembly::variants::Variant>,
    pub graphic_at: Option<Point>,
    pub bus_at: Option<Point>,
    pub label_at: Option<crate::net_labels::Placement>,
    pub text_at: Option<Point>,
    /// The pointer in screen coordinates, for sheet symbol handles.
    pub pointer: Option<Pos2>,
}

impl Overlay<'_> {
    fn moving_selection(&self) -> bool {
        self.preview_selection || matches!(self.tool, Some(Tool::MoveItems { .. }))
    }
}

/// One sheet in one viewport. `rect` is the canvas in screen coordinates, and `appearances` are
/// the wires' own colours and widths.
pub(super) struct Sheet<'a> {
    pub painter: &'a Painter,
    pub project: &'a Project,
    pub camera: &'a Camera,
    pub rect: Rect,
    pub display: Display,
    pub appearances: &'a wires::Appearances,
}

impl Sheet<'_> {
    /// Paint the paper and grid, then the drawings, wires and buses beneath the symbols.
    pub(super) fn wiring(&self, overlay: &Overlay<'_>) {
        let Self { painter, project, camera, rect, display, appearances } = *self;
        painter.extend(backdrop(painter, project, camera, rect, rect, Rect::EVERYTHING, display));
        // Drawings go beneath the electrical objects, which stay readable over them.
        crate::sheet_graphics::paint(
            painter,
            rect,
            camera,
            project,
            overlay.tool,
            overlay.graphic_at,
            overlay.selected,
            display.hatch_unconfirmed_previews,
            overlay.moving_selection(),
        );
        let moved = overlay.moved.filter(|_| overlay.moves_wires).cloned();
        wires::paint(
            painter,
            rect,
            project,
            camera,
            moved,
            overlay.selected_wires,
            overlay.highlighted_wires,
            overlay.net,
            appearances,
            display.appearance,
            display.hatch_unconfirmed_previews,
            overlay.preview_wires,
        );
        crate::bus::paint(
            painter,
            rect,
            camera,
            project,
            overlay.tool,
            overlay.bus_at,
            overlay.selected,
            display.appearance,
            display.hatch_unconfirmed_previews,
            overlay.moving_selection(),
        );
    }

    /// Paint the symbols, the selected ones on top, then their reference, value and other text.
    /// A part that the shown build does not populate is drawn in dimmed ink with a thin cross over its body in the full
    /// ink (see [`dnp`]). `text` receives the bounds of each painted text.
    pub(super) fn symbols(&self, overlay: &Overlay<'_>, text: impl FnMut(Rect)) {
        let Self { painter, project, camera, rect, display, .. } = *self;
        let (tokens, unit_step, selected) = (Tokens::drawing(), camera.unit_step(), overlay.selected);
        let visible = rect.expand((unit_step * 5.0).max(theme::SCHEMATIC_FIT_MARGIN));
        for symbol in project
            .symbols()
            .iter()
            .filter(|s| !selected.symbols.contains(&s.id()))
            .chain(project.symbols().iter().filter(|s| selected.symbols.contains(&s.id())))
        {
            let position = overlay.moved.filter(|(moving, _)| moving.id() == symbol.id()).map_or(symbol.position, |(_, point)| *point);
            let center = camera.screen(position, rect);
            if let Some(graphics) = visible_symbol_graphics(painter.ctx(), project, symbol, center, visible, unit_step) {
                let (color, emphasised) = if selected.symbols.contains(&symbol.id()) {
                    (tokens.accent, true)
                } else if overlay.highlighted.symbols.contains(&symbol.id()) {
                    (tokens.schematic_highlight, true)
                } else {
                    (tokens.text, false)
                };
                let unfitted = dnp::marked(project, symbol, overlay.build);
                let preview = overlay.moved.is_some_and(|(moving, _)| moving.id() == symbol.id())
                    || (overlay.moving_selection() && selected.symbols.contains(&symbol.id()));
                paint_symbol_with_state(
                    painter,
                    graphics,
                    center,
                    unit_step,
                    symbol.turns(),
                    symbol.is_mirrored(),
                    Stroke::new(theme::SCHEMATIC_SYMBOL_STROKE, dnp::ink(color, unfitted, emphasised)),
                    surface_at(project, symbol.position, display.appearance),
                    pcbcraft_chrome::preview_style::PreviewState::commit(display.hatch_unconfirmed_previews && preview),
                );
                if unfitted {
                    dnp::paint_cross(painter, symbol, center, unit_step, color);
                }
            }
        }
        fields::paint(
            painter,
            project,
            camera,
            rect,
            selected,
            overlay.highlighted,
            overlay.editing,
            overlay.sources,
            overlay.build,
            overlay.preview_field,
            text,
        );
    }

    /// Paint what lies over the symbols: no-connect marks, net labels, notes, sheet symbols and
    /// hierarchical labels. `mark` receives each painted no-connect mark.
    pub(super) fn annotations(&self, overlay: &Overlay<'_>, mark: impl FnMut(crate::no_connect::Mark<'_>)) {
        let Self { painter, project, camera, rect, .. } = *self;
        let (tool, selected) = (overlay.tool, overlay.selected);
        let hatch = self.display.hatch_unconfirmed_previews;
        crate::no_connect::paint(
            painter,
            project,
            camera,
            rect,
            selected,
            overlay.highlighted,
            hatch,
            overlay.preview_nc_symbols,
            overlay.preview_nc_attachments,
            mark,
        );
        crate::net_labels::paint(
            painter,
            rect,
            camera,
            project,
            tool,
            overlay.label_at,
            selected,
            overlay.net,
            overlay.editing,
            hatch,
            overlay.moving_selection(),
        );
        crate::sheet_text::paint(painter, rect, camera, project, tool, overlay.text_at, selected, hatch, overlay.moving_selection());
        crate::hierarchy::paint(
            painter,
            rect,
            camera,
            project,
            tool,
            overlay.pointer,
            overlay.selected_hierarchy,
            &overlay.selected.sheets,
            overlay.moving_selection(),
            hatch,
            overlay.preview_selection,
            overlay.preview_hierarchy,
        );
    }

    /// Paint the saved sheet alone, as the editor shows it with nothing selected and no tool.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn saved(&self) {
        let (selection, wires) = (Selection::default(), BTreeSet::new());
        let sources = crate::circuit_flow::source_labels(self.project, None);
        let overlay = Overlay {
            preview_field: None,
            tool: None,
            moved: None,
            moves_wires: false,
            preview_selection: false,
            preview_hierarchy: &BTreeSet::new(),
            preview_wires: &wires,
            preview_nc_symbols: &wires,
            preview_nc_attachments: &BTreeSet::new(),
            selected: &selection,
            highlighted: &selection,
            selected_wires: &wires,
            highlighted_wires: &wires,
            selected_hierarchy: None,
            net: None,
            editing: None,
            sources: &sources,
            build: None,
            graphic_at: None,
            bus_at: None,
            label_at: None,
            text_at: None,
            pointer: None,
        };
        self.wiring(&overlay);
        self.symbols(&overlay, |_| ());
        self.annotations(&overlay, |_| ());
    }
}
