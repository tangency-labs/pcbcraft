//! Shared editor operations and a revision-bound array form; every authored change uses Action.
use super::*;
use pcbcraft_engine::{
    authoring::{
        Primitive,
        circular_array::{Circle, Turn},
    },
    library_graphics::Transform,
    schematic::Point,
};

#[derive(Clone)]
struct Clipboard {
    kind: Kind,
    primitives: Vec<Primitive>,
}
impl Document {
    /// Rotate/mirror the selection about its first stable anchor; the whole batch validates atomically.
    pub(super) fn transform_selection(&mut self, turns: i16, mirror_x: bool, mirror_y: bool) {
        let item = self.session.snapshot();
        let Some(pivot) = self.selection.first().and_then(|id| item.objects.get(id)).map(Primitive::anchor) else { return };
        let result = self.execute(
            self.session.revision(),
            Action::Transform {
                objects: self.selection.iter().copied().collect(),
                transform: Transform { pivot, offset: Point { x_nm: 0, y_nm: 0 }, quarter_turns: turns, mirror_x, mirror_y },
            },
        );
        if let Err(error) = result {
            self.error = Some(error);
        }
    }
    /// Rebase the entire definition at the selected anchor, retaining pin/pad numbers and undo.
    pub(super) fn set_origin(&mut self) {
        let item = self.session.snapshot();
        let Some(anchor) = self.selected.and_then(|id| item.objects.get(&id)).map(Primitive::anchor) else { return };
        if let Err(error) = self.execute(self.session.revision(), Action::SetOrigin { at: anchor }) {
            self.error = Some(error);
        }
    }
    /// Copy immutable primitives between library documents; the OS clipboard is not required.
    pub(super) fn copy(&self, ctx: &Context) {
        let item = self.session.snapshot();
        let primitives = self.selection.iter().filter_map(|id| item.objects.get(id).cloned()).collect::<Vec<_>>();
        if !primitives.is_empty() {
            ctx.data_mut(|data| data.insert_temp(egui::Id::unique("library_clipboard"), Clipboard { kind: item.kind, primitives }));
        }
    }
    /// Enter a cancellable paste preview. Fresh IDs and unused electrical numbers allocate only on commit.
    pub(super) fn paste(&mut self, ctx: &Context) {
        if self.pending() {
            self.error = Some("Apply or reset the property fields before pasting.".into());
            return;
        }
        let Some(clipboard) = ctx.data(|data| data.get_temp::<Clipboard>(egui::Id::unique("library_clipboard"))) else { return };
        if clipboard.kind != self.session.snapshot().kind {
            self.error = Some("Paste into a definition of the same kind.".into());
            return;
        }
        self.start_copy(clipboard.primitives);
    }
    /// Duplicate uses the same placement/transaction path as clipboard paste.
    pub(super) fn duplicate(&mut self) {
        if self.pending() {
            self.error = Some("Apply or reset the property fields before duplicating.".into());
            return;
        }
        let item = self.session.snapshot();
        self.start_copy(self.selection.iter().filter_map(|id| item.objects.get(id).cloned()).collect());
    }
    /// Capture an immutable batch and its first anchor without allocating document identities.
    fn start_copy(&mut self, primitives: Vec<Primitive>) {
        if let Some(anchor) = primitives.first().map(Primitive::anchor) {
            self.tool = canvas::Tool::Paste { primitives, anchor, revision: self.session.revision() };
        }
    }
}
/// Inputs that decide the summary: the document revision and the array, while it is valid.
type PreviewKey = (u64, Option<Action>);

/// How an array places its copies. Only pads can go around a circle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum Arrangement {
    #[default]
    Grid,
    Circle,
}

/// The typed values of a circular array.
#[derive(Debug)]
struct CircleDraft {
    center: [String; 2],
    radius: String,
    count: String,
    start: String,
    direction: Turn,
    rotate: bool,
}

impl CircleDraft {
    /// A circle around the origin through the first selected pad, so that pad stays where it is
    /// when its angle is a whole degree. `pitch_mm` is the radius for a pad at the origin.
    fn through(at: Point, pitch_mm: f64) -> Self {
        let (x, y) = (at.x_nm as f64, at.y_nm as f64);
        let radius = x.hypot(y).round() / 1_000_000.;
        Self {
            center: ["0".into(), "0".into()],
            radius: if radius > 0. { radius } else { pitch_mm }.to_string(),
            count: "8".into(),
            start: ((-y).atan2(x).to_degrees().round() as i64).rem_euclid(360).to_string(),
            direction: Turn::Counterclockwise,
            rotate: true,
        }
    }

    /// Read the typed values. The engine checks their limits.
    fn circle(&self) -> Result<Circle, String> {
        let length = |text: &str| pcbcraft_chrome::units::parse_length(text, pcbcraft_chrome::units::Unit::Mm).map_err(|e| e.to_string());
        Ok(Circle {
            center: Point { x_nm: length(&self.center[0])?, y_nm: length(&self.center[1])? },
            radius_nm: length(&self.radius)?,
            count: self.count.trim().parse().map_err(|_| "Copies must be a positive whole number.")?,
            start_degrees: self.start.trim().parse().map_err(|_| "The start angle must be 0 to 359 whole degrees.")?,
            direction: self.direction,
            rotate: self.rotate,
        })
    }

    fn show(&mut self, ui: &mut Ui) {
        properties::named_text(ui, "Center X (mm)", &mut self.center[0], crate::dialog_target!("library_array", "center_x"));
        properties::named_text(ui, "Center Y (mm)", &mut self.center[1], crate::dialog_target!("library_array", "center_y"));
        properties::named_text(ui, "Radius (mm)", &mut self.radius, crate::dialog_target!("library_array", "radius"));
        properties::named_text(ui, "Copies", &mut self.count, crate::dialog_target!("library_array", "count"));
        properties::named_text(ui, "Start angle (°)", &mut self.start, crate::dialog_target!("library_array", "start"));
        properties::field(ui, "Direction", |ui| {
            pcbcraft_chrome::menu::named_choice(
                ui,
                "Direction",
                &mut self.direction,
                &[(Turn::Counterclockwise, "counterclockwise", "Counterclockwise"), (Turn::Clockwise, "clockwise", "Clockwise")],
                crate::dialog_target!("library_array", "direction"),
            )
        });
        pcbcraft_chrome::controls::named_checkbox(
            ui,
            &mut self.rotate,
            "Turn each copy with the circle",
            crate::dialog_target!("library_array", "rotate"),
        );
    }
}
/// Array parameters remain independent of the document until one validated Apply.
#[derive(Debug)]
pub(crate) struct ArrayDraft {
    document: u64,
    view: crate::ViewId,
    revision: u64,
    footprint: bool,
    arrangement: Arrangement,
    circle: CircleDraft,
    objects: Vec<u64>,
    columns: String,
    rows: String,
    column_pitch: String,
    row_pitch: String,
    ball_grid: bool,
    skip_jedec: bool,
    error: Option<String>,
    /// Last dry-run summary and the inputs it was computed from.
    preview: Option<(PreviewKey, Option<String>)>,
}
impl ArrayDraft {
    /// Capture selection and revision so later host/focus changes cannot redirect the operation.
    pub(super) fn new(document: u64, view: crate::ViewId, doc: &Document) -> Self {
        let pitch = doc.camera.snap_nm() as f64 * 2. / 1_000_000.;
        let item = doc.session.snapshot();
        let first = doc.selection.first().and_then(|id| item.objects.get(id)).map_or(Point { x_nm: 0, y_nm: 0 }, Primitive::anchor);
        Self {
            arrangement: Arrangement::Grid,
            circle: CircleDraft::through(first, pitch),
            document,
            view,
            revision: doc.session.revision(),
            footprint: doc.session.snapshot().kind == Kind::Footprint,
            objects: doc.selection.iter().copied().collect(),
            columns: "4".into(),
            rows: "1".into(),
            column_pitch: pitch.to_string(),
            row_pitch: pitch.to_string(),
            ball_grid: false,
            skip_jedec: true,
            error: None,
            preview: None,
        }
    }
    /// The summary is shown only for circles and for footprints with ball-grid naming on; then a dry
    /// run is needed only when an input changed since the last one, so the dialog does not plan the
    /// array every frame.
    fn preview_summary(&mut self, document_revision: u64, run: impl FnOnce(&Self) -> Option<String>) -> Option<String> {
        if !(self.footprint && (self.ball_grid || self.arrangement == Arrangement::Circle)) {
            return None;
        }
        let key = (document_revision, self.action().ok());
        if self.preview.as_ref().is_none_or(|(cached, _)| *cached != key) {
            let summary = run(self);
            self.preview = Some((key, summary));
        }
        self.preview.as_ref().and_then(|(_, summary)| summary.clone())
    }
    /// Resolve typed units before submitting a bounded array transaction.
    fn action(&self) -> Result<Action, String> {
        if self.arrangement == Arrangement::Circle {
            return Ok(Action::CircularArray { objects: self.objects.clone(), circle: self.circle.circle()? });
        }
        let columns = self.columns.trim().parse::<u16>().map_err(|_| "Columns must be a positive whole number.")?;
        let rows = self.rows.trim().parse::<u16>().map_err(|_| "Rows must be a positive whole number.")?;
        let x = pcbcraft_chrome::units::parse_length(&self.column_pitch, pcbcraft_chrome::units::Unit::Mm).map_err(|e| e.to_string())?;
        let y = pcbcraft_chrome::units::parse_length(&self.row_pitch, pcbcraft_chrome::units::Unit::Mm).map_err(|e| e.to_string())?;
        if columns == 0 || rows == 0 || usize::from(columns) * usize::from(rows) < 2 {
            return Err("An array must contain at least two cells, including the original.".into());
        }
        Ok(Action::Array {
            objects: self.objects.clone(),
            columns,
            rows,
            column_step: Point { x_nm: x, y_nm: 0 },
            row_step: Point { x_nm: 0, y_nm: y },
            numbering: (self.footprint && self.ball_grid)
                .then_some(pcbcraft_engine::authoring::ArrayNumbering::BallGrid { skip_jedec: self.skip_jedec }),
        })
    }
}
impl PcbApp {
    /// Arrays apply to their captured definition/view/revision; cancellation changes no geometry or history.
    pub(crate) fn library_array_dialog(&mut self, ctx: &Context, mut draft: Box<ArrayDraft>) {
        let mut apply = false;
        let mut cancel = false;
        let preview_summary = self.library_editors.documents.get(&draft.document).and_then(|doc| {
            draft.preview_summary(doc.session.revision(), |draft| {
                draft.action().ok().and_then(|action| doc.session.preview(draft.revision, action).ok()).map(|record| record.summary)
            })
        });
        let dismissed = shell::dialog(ctx, "library_array", "Create Array", |ui| {
            properties::label_column(ui, ui.available_width() / 2., |ui| {
                if draft.footprint {
                    properties::field(ui, "Arrangement", |ui| {
                        pcbcraft_chrome::menu::named_choice(
                            ui,
                            "Arrangement",
                            &mut draft.arrangement,
                            &[(Arrangement::Grid, "grid", "Rows and columns"), (Arrangement::Circle, "circle", "Circle")],
                            crate::dialog_target!("library_array", "arrangement"),
                        )
                    });
                }
                if draft.arrangement == Arrangement::Circle {
                    draft.circle.show(ui);
                } else {
                    properties::text(ui, "Columns", &mut draft.columns);
                    properties::text(ui, "Rows", &mut draft.rows);
                    properties::text(ui, "Column pitch (mm)", &mut draft.column_pitch);
                    properties::text(ui, "Row pitch (mm)", &mut draft.row_pitch);
                    if draft.footprint {
                        pcbcraft_chrome::controls::checkbox(ui, &mut draft.ball_grid, "Ball-grid pad names (A1, A2, …)");
                        if draft.ball_grid {
                            pcbcraft_chrome::controls::checkbox(ui, &mut draft.skip_jedec, "Skip JEDEC letters (I, O, Q, S, X, Z)");
                        }
                    }
                }
            });
            if let Some(summary) = &preview_summary {
                ui.label(egui::RichText::new(summary).small());
            }
            if let Some(error) = &draft.error {
                ui.label(shell::error(error));
            }
            ui.horizontal(|ui| {
                apply = pcbcraft_chrome::controls::named_button(ui, true, "Create", crate::dialog_target!("library_array", "create")).clicked();
                cancel = pcbcraft_chrome::controls::named_button(ui, true, "Cancel", crate::dialog_target!("library_array", "cancel")).clicked();
            });
        });
        if apply {
            let result = draft.action().and_then(|action| self.apply_library_pane_edit(draft.view, draft.document, draft.revision, action));
            if let Err(error) = result {
                draft.error = Some(error);
                self.dialog = Dialog::LibraryArray(draft);
            } else {
                self.repaint_editors(ctx);
            }
        } else if !(cancel || dismissed) {
            self.dialog = Dialog::LibraryArray(draft);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The dry run is skipped while ball-grid naming is hidden or off, and runs again only when
    /// an input or the document revision changes.
    #[test]
    fn array_preview_runs_only_for_shown_ball_grid_names_and_changed_inputs() {
        for kind in [Kind::Symbol, Kind::Footprint] {
            let mut app = PcbApp::default();
            app.new_library_item(kind);
            let id = app.library_editors.active.unwrap();
            let mut draft = ArrayDraft::new(id, app.views.active.id(), &app.library_editors.documents[&id]);
            let runs = std::cell::Cell::new(0);
            let summary = |draft: &mut ArrayDraft, revision| {
                draft.preview_summary(revision, |_| {
                    runs.set(runs.get() + 1);
                    Some(format!("run {}", runs.get()))
                })
            };
            assert_eq!(summary(&mut draft, 0), None);
            draft.ball_grid = true;
            if kind == Kind::Symbol {
                assert_eq!(summary(&mut draft, 0), None);
                assert_eq!(runs.get(), 0);
                continue;
            }
            assert_eq!(summary(&mut draft, 0).as_deref(), Some("run 1"));
            assert_eq!(summary(&mut draft, 0).as_deref(), Some("run 1"));
            draft.columns = "26".into();
            assert_eq!(summary(&mut draft, 0).as_deref(), Some("run 2"));
            draft.skip_jedec = false;
            assert_eq!(summary(&mut draft, 0).as_deref(), Some("run 3"));
            assert_eq!(summary(&mut draft, 1).as_deref(), Some("run 4"));
            draft.rows = "26".into();
            assert_eq!(summary(&mut draft, 1).as_deref(), Some("run 5"));
            assert_ne!(draft.column_pitch, "0.65");
            draft.column_pitch = "0.65".into();
            assert_eq!(summary(&mut draft, 1).as_deref(), Some("run 6"));
            assert_ne!(draft.row_pitch, "0.55");
            draft.row_pitch = "0.55".into();
            assert_eq!(summary(&mut draft, 1).as_deref(), Some("run 7"));
            assert_eq!(summary(&mut draft, 1).as_deref(), Some("run 7"));
            draft.ball_grid = false;
            assert_eq!(summary(&mut draft, 1), None);
            assert_eq!(runs.get(), 7);
        }
    }

    /// The dialog starts with a circle through the selected pad, shows what it will add, and
    /// creates the copies in one undo step. A refusal keeps the dialog and the typed values.
    #[test]
    fn the_dialog_places_pads_around_a_circle() {
        use egui_kittest::{Harness, kittest::Queryable};
        let mut app = PcbApp::default();
        app.new_library_item(Kind::Footprint);
        let id = app.library_editors.active.unwrap();
        let doc = app.library_editors.documents.get_mut(&id).unwrap();
        let Primitive::Pad { mut pad } = doc.session.snapshot().objects[&1].clone() else { panic!("the first object is a pad") };
        pad.center = Point { x_nm: 0, y_nm: -4_000_000 };
        doc.execute(0, Action::Replace { object: 1, primitive: Primitive::Pad { pad } }).unwrap();
        doc.execute(1, Action::Delete { objects: vec![2, 3] }).unwrap();
        doc.selection = [1].into_iter().collect();
        let mut draft = ArrayDraft::new(id, app.views.active.id(), &app.library_editors.documents[&id]);
        assert_eq!((draft.circle.radius.as_str(), draft.circle.start.as_str()), ("4", "90"));
        draft.arrangement = Arrangement::Circle;
        draft.circle.count = "1".into();
        app.dialog = Dialog::LibraryArray(Box::new(draft));
        let mut h = Harness::builder().with_size(egui::vec2(1400., 900.)).build_ui_state(|ui, app: &mut PcbApp| app.frame(ui), app);
        h.run();
        crate::tests::click(&mut h, "Create");
        let Dialog::LibraryArray(draft) = &mut h.state_mut().dialog else { panic!("a refusal keeps the dialog") };
        assert!(draft.error.as_ref().is_some_and(|error| error.contains("two copies")));
        draft.circle.count = "8".into();
        h.run();
        h.get_by_label("Circular array: 7 pads added (2..8).");
        crate::tests::click(&mut h, "Create");
        assert!(matches!(h.state().dialog, Dialog::None));
        let session = &h.state().library_editors.documents[&id].session;
        assert_eq!((session.snapshot().objects.len(), session.revision()), (8, 3));
        assert_eq!(session.snapshot().objects[&1].anchor(), Point { x_nm: 0, y_nm: -4_000_000 });
    }
}
