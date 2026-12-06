//! Read-only desktop projection of the shared stable-ID object report.

use std::{
    fs::File,
    io,
    path::Path,
    sync::{Arc, mpsc},
    time::Duration,
};

use egui::{Color32, Painter, Pos2, Rect, Sense, Stroke, Ui, Vec2, vec2};
use pcbcraft_chrome::{board, controls, shell};
use pcbcraft_engine::{
    Project,
    board::{
        diff::{self, BoardDiff, Change, ObjectKind},
        drawing::Drawing,
        setup::LayerPurpose,
        view::BoardView,
    },
    persistence::{Encoding, decode_packed, read_bytes},
    schematic::Point,
};
use uuid::Uuid;

mod design;
#[cfg(test)]
mod tests;

const BACKGROUND: Color32 = Color32::from_rgb(23, 28, 36);
const OUTLINE: Color32 = Color32::from_rgb(120, 130, 148);
const ADDED: Color32 = Color32::from_rgb(73, 218, 169);
const REMOVED: Color32 = Color32::from_rgb(255, 118, 150);
const CHANGED: Color32 = Color32::from_rgb(255, 208, 94);
const PREVIOUS: Color32 = Color32::from_rgb(175, 126, 52);

/// Keep at most one comparison in flight, even if its dialog closes and reopens.
#[derive(Debug, Default)]
pub(super) struct State {
    before: String,
    after: String,
    pending: Option<mpsc::Receiver<Result<Report, String>>>,
    result: Option<Result<Report, String>>,
    view: View,
}

#[derive(Debug)]
enum Report {
    Board(Preview),
    Design(design::Preview),
}

#[derive(Clone, Copy)]
enum Mode {
    Board,
    Design,
}

impl State {
    /// Start the existing board overlay comparison.
    fn start(&mut self, ctx: &egui::Context) {
        self.start_mode(ctx, Mode::Board);
    }

    /// Start a bounded preview read on a worker, never on the editor thread.
    fn start_mode(&mut self, ctx: &egui::Context, mode: Mode) {
        let (before, after) = (self.before.trim().to_owned(), self.after.trim().to_owned());
        let (send, receive) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        self.result = None;
        self.view = View::default();
        match std::thread::Builder::new().name("pcbcraft-board-compare".into()).spawn(move || {
            let (before, after) = (Path::new(&before), Path::new(&after));
            let result = match mode {
                Mode::Board => Preview::read(before, after).map(Report::Board),
                Mode::Design => design::Preview::read(before, after).map(Report::Design),
            };
            let _ = send.send(result);
            ctx.request_repaint();
        }) {
            Ok(_) => self.pending = Some(receive),
            Err(error) => self.result = Some(Err(format!("Could not start the comparison: {error}"))),
        }
    }

    /// Consume only this dialog's result; a worker can never publish into the project session.
    fn poll(&mut self, ctx: &egui::Context) {
        let Some(pending) = &self.pending else { return };
        self.result = Some(match pending.try_recv() {
            Ok(result) => result,
            Err(mpsc::TryRecvError::Empty) => {
                ctx.request_repaint_after(Duration::from_millis(100));
                return;
            }
            Err(mpsc::TryRecvError::Disconnected) => Err("The comparison stopped before returning a result.".into()),
        });
        self.pending = None;
    }

    /// Show saved input paths or the result. Closing never discards an engineering edit.
    pub(super) fn show(&mut self, ctx: &egui::Context) -> bool {
        self.poll(ctx);
        let mut close = false;
        let dismissed = shell::dialog_width(ctx, "compare_saved_boards", "Compare Boards", 720.0, |ui| {
            if let Some(Ok(report)) = &self.result {
                match report {
                    Report::Board(preview) => preview.show(ui, &mut self.view),
                    Report::Design(preview) => preview.show(ui),
                }
                ui.horizontal_wrapped(|ui| {
                    if controls::button(ui, "Compare another pair").clicked() {
                        self.result = None;
                    }
                    close = controls::named_button(ui, true, "Close comparison", crate::dialog_target!("compare_boards", "close")).clicked();
                });
            } else {
                ui.label("Enter two saved packed project paths (.pc). Neither project will be opened for editing.");
                #[cfg(windows)]
                ui.label("Use a drive-letter path on Windows.");
                ui.add_enabled_ui(self.pending.is_none(), |ui| {
                    let before = ui.label("Before revision path");
                    ui.add(egui::TextEdit::singleline(&mut self.before).desired_width(f32::INFINITY)).labelled_by(before.id);
                    let after = ui.label("After revision path");
                    ui.add(egui::TextEdit::singleline(&mut self.after).desired_width(f32::INFINITY)).labelled_by(after.id);
                    let ready = !self.before.trim().is_empty() && !self.after.trim().is_empty();
                    ui.add_enabled_ui(ready, |ui| {
                        ui.horizontal_wrapped(|ui| {
                            if controls::button(ui, "Compare saved boards").clicked() {
                                self.start(ctx);
                            }
                            if controls::button(ui, "Compare board with schematic and library").clicked() {
                                self.start_mode(ctx, Mode::Design);
                            }
                        });
                    });
                    ui.label("For the design comparison, use the first path for the board and the second for the schematic and its saved library.");
                });
                if self.pending.is_some() {
                    ui.label("Reading saved revisions…");
                }
                if let Some(Err(error)) = &self.result {
                    ui.label(shell::error(error.as_str()));
                }
                close = controls::named_button(ui, true, "Close comparison", crate::dialog_target!("compare_boards", "close")).clicked();
            }
        });
        dismissed || close
    }
}

#[derive(Debug, PartialEq)]
enum Geometry {
    Track { ends: [Point; 2], width_nm: i64 },
    Via { at: Point, diameter_nm: i64, drill_nm: i64 },
    Path { points: Vec<Point>, closed: bool, width_nm: Option<i64> },
    Text { paths: Vec<Vec<Point>>, width_nm: i64 },
    Zone { points: Vec<Point>, holes: Vec<Vec<Point>> },
}

impl Geometry {
    /// Keep only the authored drawing's spatial properties, expanding board text into glyph strokes.
    fn drawing(drawing: &Drawing) -> Self {
        if let Some(width_nm) = drawing.stroke_nm.filter(|_| drawing.text.is_some()) {
            return Self::Text { paths: drawing.text_paths(), width_nm };
        }
        Self::Path { points: drawing.points.clone(), closed: drawing.closed, width_nm: drawing.stroke_nm }
    }

    /// Resolve an exact kind and UUID in the relevant revision, never approximate by location.
    fn find(view: BoardView<'_>, drawings: &[Drawing], kind: ObjectKind, id: Uuid) -> Option<Self> {
        Some(match kind {
            ObjectKind::Track => {
                let tracks = view.tracks();
                let t = tracks.get(tracks.binary_search_by_key(&id, |t| t.id).ok()?)?;
                Self::Track { ends: [t.start, t.end], width_nm: t.width_nm }
            }
            ObjectKind::Via => {
                let vias = view.vias();
                let v = vias.get(vias.binary_search_by_key(&id, |v| v.id).ok()?)?;
                Self::Via { at: v.at, diameter_nm: v.diameter_nm, drill_nm: v.drill_nm }
            }
            ObjectKind::Drawing => Self::drawing(drawings.get(drawings.binary_search_by_key(&id, |d| d.id).ok()?)?),
            ObjectKind::Zone => {
                let zones = view.zones();
                let z = zones.get(zones.binary_search_by_key(&id, |z| z.id).ok()?)?;
                Self::Zone { points: z.points.clone(), holes: z.holes.clone() }
            }
        })
    }

    /// Include physical stroke extents so fit never clips a thick track or via.
    fn extend_bounds(&self, bounds: &mut Bounds) {
        let mut extend = |points: &[Point], width: i64| {
            let radius = width as f64 / 2.0;
            for point in points {
                let xy = [point.x_nm as f64, point.y_nm as f64];
                for ((min, max), position) in bounds.min.iter_mut().zip(bounds.max.iter_mut()).zip(xy) {
                    *min = min.min(position - radius);
                    *max = max.max(position + radius);
                }
            }
        };
        match self {
            Self::Track { ends, width_nm } => extend(ends, *width_nm),
            Self::Via { at, diameter_nm, .. } => extend(std::slice::from_ref(at), *diameter_nm),
            Self::Path { points, width_nm, .. } => extend(points, width_nm.unwrap_or(0)),
            Self::Text { paths, width_nm } => {
                for path in paths {
                    extend(path, *width_nm);
                }
            }
            Self::Zone { points, holes } => {
                extend(points, 0);
                for hole in holes {
                    extend(hole, 0);
                }
            }
        }
    }

    /// Draw an opaque highlight in a dedicated clipped canvas, using shared board strokes.
    fn paint(&self, painter: &Painter, projection: Projection, color: Color32) {
        let screen = |point| projection.screen(point);
        let width = |nm: i64| (nm as f64 * projection.scale) as f32;
        match self {
            Self::Track { ends, width_nm } => board::track(painter, ends.map(screen), width(*width_nm).max(2.0), color, false, false),
            Self::Via { at, diameter_nm, drill_nm } => {
                let radius = (width(*diameter_nm) / 2.0).max(3.0);
                let drill = (width(*drill_nm) / 2.0).min(radius - 1.0);
                painter.circle_stroke(screen(*at), (radius + drill) / 2.0, Stroke::new(radius - drill, color));
            }
            Self::Path { points, closed, width_nm } => {
                board::drawing(painter, points.iter().copied().map(screen).collect(), *closed, width_nm.map(width), false, false, color);
            }
            Self::Text { paths, width_nm } => {
                let stroke = width(*width_nm);
                for path in paths {
                    let mut screen = path.iter().copied().map(screen);
                    if let Some(mut previous) = screen.next() {
                        let mut segments = screen.peekable();
                        if segments.peek().is_none() {
                            board::track(painter, [previous; 2], stroke, color, false, false);
                        }
                        for next in segments {
                            board::track(painter, [previous, next], stroke, color, false, false);
                            previous = next;
                        }
                    }
                }
            }
            Self::Zone { points, holes } => {
                board::drawing(painter, points.iter().copied().map(screen).collect(), true, None, false, false, color);
                for hole in holes {
                    board::drawing(painter, hole.iter().copied().map(screen).collect(), true, None, false, false, color);
                }
            }
        }
    }
}

#[derive(Debug)]
struct Bounds {
    min: [f64; 2],
    max: [f64; 2],
}

#[derive(Clone, Copy)]
struct Projection {
    center: [f64; 2],
    origin: Pos2,
    scale: f64,
}

impl Projection {
    /// Subtract the fitted origin before rounding to screen precision.
    fn screen(self, point: Point) -> Pos2 {
        let [x, y] = self.center;
        self.origin + vec2(((point.x_nm as f64 - x) * self.scale) as f32, ((point.y_nm as f64 - y) * self.scale) as f32)
    }
}

#[derive(Debug)]
struct View {
    zoom: f64,
    pan: Vec2,
    added: bool,
    removed: bool,
    changed: bool,
}

impl Default for View {
    fn default() -> Self {
        Self { zoom: 1.0, pan: Vec2::ZERO, added: true, removed: true, changed: true }
    }
}

#[derive(Debug)]
struct Preview {
    // Keep full counts and whether the stable prefix omitted rows; geometry never adds matches.
    diff: BoardDiff,
    bounds: Bounds,
    marks: Vec<(Color32, Geometry)>,
}

impl Preview {
    /// Decode both archives and compare them using the same stable IDs and limit as CLI/MCP.
    fn read(before: &Path, after: &Path) -> Result<Self, String> {
        let before = read_archive(before).map_err(|error| format!("Could not read the before revision: {error}"))?;
        let after = read_archive(after).map_err(|error| format!("Could not read the after revision: {error}"))?;
        let target = before.resolve_board(None).map_err(|error| format!("Before revision: {error}"))?;
        let report = diff::compare(&before, &after, target, diff::MAX_REPORTED_CHANGES).map_err(|error| error.to_string())?;
        let before = before.board_view(target).ok_or("The before board is absent.")?;
        let after = after.board_view(target).ok_or("The after board is absent.")?;
        Self::project(before, after, report)
    }

    /// Copy bounded drawing context and resolve at most two poses per reported change. Drop
    /// both snapshots after preparing the preview; painting never scans a project's objects.
    fn project(before: BoardView<'_>, after: BoardView<'_>, diff: BoardDiff) -> Result<Self, String> {
        let old_drawings = before.drawings();
        let new_drawings = after.drawings();
        let layers = after.layers();
        let mut marks: Vec<_> = new_drawings
            .iter()
            .filter(|drawing| layers.iter().any(|layer| layer.id == drawing.layer && layer.purpose == LayerPurpose::Outline))
            .map(|drawing| (OUTLINE, Geometry::drawing(drawing)))
            .collect();
        let mut current = Vec::new();
        for row in &diff.changes {
            let old = || Geometry::find(before, &old_drawings, row.kind, row.id).ok_or_else(|| format!("Missing before geometry for {}", row.id));
            let new = || Geometry::find(after, &new_drawings, row.kind, row.id).ok_or_else(|| format!("Missing after geometry for {}", row.id));
            match &row.change {
                Change::Added { .. } => current.push((ADDED, new()?)),
                Change::Removed { .. } => marks.push((REMOVED, old()?)),
                Change::Changed { .. } => {
                    let (old, new) = (old()?, new()?);
                    if old != new {
                        marks.push((PREVIOUS, old));
                    }
                    current.push((CHANGED, new));
                }
            }
        }
        marks.extend(current);
        let mut bounds = Bounds { min: [f64::INFINITY; 2], max: [f64::NEG_INFINITY; 2] };
        for (_, geometry) in &marks {
            geometry.extend_bounds(&mut bounds);
        }
        if !bounds.min[0].is_finite() || !bounds.max[0].is_finite() {
            bounds = Bounds { min: [0.0; 2], max: [0.0; 2] };
        }
        Ok(Self { diff, bounds, marks })
    }

    /// Render only cached geometry under a fit-relative camera.
    fn paint(&self, painter: &Painter, rect: Rect, view: &View) {
        painter.rect_filled(rect, 0.0, BACKGROUND);
        let Bounds { min: [x0, y0], max: [x1, y1] } = self.bounds;
        let inner = rect.shrink(16.0).size().max(Vec2::splat(1.0));
        let scale = (inner.x as f64 / (x1 - x0).max(1_000_000.0)).min(inner.y as f64 / (y1 - y0).max(1_000_000.0));
        let projection = Projection { center: [(x0 + x1) / 2.0, (y0 + y1) / 2.0], origin: rect.center() + view.pan, scale: scale * view.zoom };
        for (color, geometry) in &self.marks {
            let visible = match *color {
                ADDED => view.added,
                REMOVED => view.removed,
                CHANGED | PREVIOUS => view.changed,
                _ => true,
            };
            if visible {
                geometry.paint(painter, projection, *color);
            }
        }
    }

    /// Show complete totals, explicitly identify truncated detail and keep navigation view-only.
    fn show(&self, ui: &mut Ui, view: &mut View) {
        let totals = &self.diff.counts;
        ui.horizontal_wrapped(|ui| {
            legend(ui, ADDED, &format!("Added: {}", totals.added), Some(&mut view.added));
            legend(ui, REMOVED, &format!("Removed: {}", totals.removed), Some(&mut view.removed));
            legend(ui, CHANGED, &format!("Changed: {}", totals.changed), Some(&mut view.changed));
            if self.marks.iter().any(|(color, _)| *color == PREVIOUS) {
                legend(ui, PREVIOUS, "Previous geometry", None);
            }
        });
        if self.diff.truncated {
            ui.label(format!("Showing the first {} changes by object ID; totals include all changes.", self.diff.changes.len()));
        } else if self.diff.changes.is_empty() {
            ui.label("No changes to compared objects.");
        }
        ui.horizontal_wrapped(|ui| {
            if controls::button(ui, "Zoom in").clicked() {
                view.zoom = (view.zoom * 2.0).min(32.0);
            }
            if controls::button(ui, "Zoom out").clicked() {
                view.zoom = (view.zoom / 2.0).max(1.0);
                if view.zoom == 1.0 {
                    view.pan = Vec2::ZERO;
                }
            }
            if controls::button(ui, "Fit comparison").clicked() {
                view.zoom = 1.0;
                view.pan = Vec2::ZERO;
            }
        });
        let size = vec2(ui.available_width(), (ui.ctx().content_rect().height() * 0.5).clamp(100.0, 420.0));
        let (response, painter) = ui.allocate_painter(size, Sense::drag());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Pane, true, "Board comparison overlay"));
        if view.zoom > 1.0 {
            view.pan += response.drag_delta();
        }
        self.paint(&painter, response.rect, view);
    }
}

/// Read one bounded native archive without editor upgrades, locks, writes or journal replay.
/// A split folder cannot supply an atomic revision while a concurrent save publishes documents.
fn read_archive(path: &Path) -> Result<Arc<Project>, String> {
    const PACKED_REQUIRED: &str = "Use a saved packed .pc project, not a split project folder or entry point.";
    let file = open_archive(path).map_err(|error| error.to_string())?;
    let metadata = file.metadata().map_err(|error| error.to_string())?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        if metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0 {
            return Err("The project path is a reparse point, not a regular file.".into());
        }
    }
    if metadata.is_dir() {
        return Err(PACKED_REQUIRED.into());
    }
    if !metadata.is_file() {
        return Err("The project path is not a regular file.".into());
    }
    let bytes = read_bytes(file).map_err(|error| error.to_string())?;
    if Encoding::detect(&bytes) != Encoding::Zip {
        return Err(PACKED_REQUIRED.into());
    }
    decode_packed(&bytes).map(|packed| packed.project)
}

/// Open read-only without following a final symlink or waiting for a non-regular input.
/// The caller checks the type of this handle before reading from it.
#[cfg(unix)]
fn open_archive(path: &Path) -> io::Result<File> {
    use rustix::fs::{Mode, OFlags};
    let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    rustix::fs::open(path, flags, Mode::empty()).map(File::from).map_err(io::Error::from)
}

/// Use an ordinary disk path, open the leaf itself rather than following a reparse point,
/// and continue to share delete access so packed saves can replace the file atomically.
#[cfg(windows)]
fn open_archive(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    std::fs::OpenOptions::new().read(true).custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).open(windows_disk_path(path)?)
}

/// Bypass DOS device aliases, and refuse device/pipe and network namespaces before opening.
/// Relative paths are resolved against the process working directory without opening a file.
#[cfg(windows)]
fn windows_disk_path(path: &Path) -> io::Result<std::path::PathBuf> {
    use std::{ffi::OsString, path::Prefix};
    let drive_required = || io::Error::new(io::ErrorKind::InvalidInput, "Use a drive-letter project path on Windows.");
    if let Some(std::path::Component::Prefix(prefix)) = path.components().next()
        && !matches!(prefix.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_))
    {
        return Err(drive_required());
    }
    let absolute = std::path::absolute(path)?;
    let Some(std::path::Component::Prefix(prefix)) = absolute.components().next() else { return Err(drive_required()) };
    match prefix.kind() {
        Prefix::Disk(_) if absolute.is_absolute() => {
            let mut path = OsString::from(r"\\?\");
            path.push(absolute);
            Ok(path.into())
        }
        Prefix::VerbatimDisk(_) if absolute.is_absolute() => Ok(absolute),
        _ => Err(drive_required()),
    }
}

/// Do not guess how to open special files on an unqualified host.
#[cfg(not(any(unix, windows)))]
fn open_archive(_path: &Path) -> io::Result<File> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "Saved board comparison is unavailable on this host."))
}

/// Add a color key, with an optional visibility toggle to reveal overlapping changes.
fn legend(ui: &mut Ui, color: Color32, label: &str, visible: Option<&mut bool>) {
    ui.horizontal(|ui| {
        board::layer_swatch(ui, color);
        if let Some(visible) = visible {
            controls::checkbox(ui, visible, label);
        } else {
            ui.label(label);
        }
    });
}
