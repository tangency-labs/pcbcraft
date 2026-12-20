//! The Import Artwork dialog, opened from PCB Layout › Draw › Import › Artwork and from Home ›
//! Import Artwork…. It reads one SVG or DXF file off the editor loop, previews the placement on
//! the chosen board layer through `pcb.import_artwork` with `dry_run`, and imports it with the
//! same command as one undo step. The engine decides what is valid; the dialog only parses its
//! fields and shows the engine's report or refusal.

use std::collections::BTreeSet;
use std::sync::mpsc::{self, Receiver, TryRecvError};

use crate::{Dialog, PcbApp, ViewId, Workspace};
use egui::{Pos2, Sense, Shape, Stroke, Ui, vec2};
use pcbcraft_chrome::{
    controls, properties, shell,
    units::{self, Unit},
};
use pcbcraft_engine::{
    board::{
        artwork_import::{self, Anchor, Fill, Format, IMPORT_ARTWORK, MAX_TEXT_BYTES},
        setup::{LayerPurpose, Side},
        view::BoardTarget,
    },
    schematic::{MAX_CENTER_NM, Point},
};
use serde_json::{Value, json};
use uuid::Uuid;

/// The stroke width offered for drawings on layers other than Board Outline (0.15 mm).
const DEFAULT_STROKE_NM: i64 = 150_000;
/// Height of the inline placement preview.
const PREVIEW_HEIGHT: f32 = 200.0;
/// The most skipped elements listed in the dialog; the rest are counted.
const LISTED: usize = 8;

/// What a file read produced: the file's name and text, nothing (cancelled), or why it failed.
pub(crate) type Picked = Result<Option<(String, String)>, String>;

/// The loaded file. `generation` changes with every load, so the preview refreshes without
/// comparing the text itself.
#[derive(Debug)]
struct Loaded {
    name: String,
    text: String,
    generation: u64,
}

/// One previewed drawing. A filled drawing carries its triangulation, computed once per preview
/// with the board canvas's triangulator; it is empty for strokes and for a polygon that
/// couldn't be triangulated, which the preview draws as an outline.
#[derive(Clone, Debug)]
struct PreviewDrawing {
    points: Vec<Point>,
    closed: bool,
    filled: bool,
    triangles: Vec<[u32; 3]>,
}

/// A successful dry-run report, kept for the inline preview and the summary lines.
#[derive(Clone, Debug)]
struct Preview {
    revision: u64,
    drawings: Vec<PreviewDrawing>,
    min: Point,
    max: Point,
    units: String,
    skipped: Vec<String>,
    notes: Vec<String>,
}

/// The inputs a preview was computed from: the project revision, the loaded file and the
/// command options. A change to any of them refreshes the preview.
#[derive(Clone, Debug, PartialEq)]
struct PreviewKey {
    revision: u64,
    generation: u64,
    options: Value,
}

/// The open Import Artwork dialog, bound to the view that opened it and that view's board.
#[derive(Debug)]
pub(super) struct Edit {
    pub(super) view: ViewId,
    board: BoardTarget,
    unit: Unit,
    /// The desktop path field; the browser only has the picker.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    path: String,
    file: Option<Loaded>,
    loads: u64,
    loading: Option<Receiver<Picked>>,
    format: Format,
    layer: Option<Uuid>,
    units: Option<artwork_import::Unit>,
    scale: String,
    x: String,
    y: String,
    anchor: Anchor,
    mirror: bool,
    fill: Fill,
    stroke: String,
    tolerance: String,
    replace_outline: bool,
    skip_unsupported: bool,
    source_layers: Vec<String>,
    /// The file generation and format `source_layers` was read for.
    layers_listed: Option<(u64, Format)>,
    excluded: BTreeSet<String>,
    preview_key: Option<PreviewKey>,
    preview: Result<Preview, String>,
    error: Option<String>,
}

/// The units choices: the file's own declaration, then each unit the command accepts.
const UNIT_CHOICES: [(Option<artwork_import::Unit>, &str, &str); 10] = [
    (None, "file", "From file"),
    (Some(artwork_import::Unit::Mm), "mm", "Millimetres"),
    (Some(artwork_import::Unit::Cm), "cm", "Centimetres"),
    (Some(artwork_import::Unit::M), "m", "Metres"),
    (Some(artwork_import::Unit::In), "in", "Inches"),
    (Some(artwork_import::Unit::Mil), "mil", "Mils"),
    (Some(artwork_import::Unit::Ft), "ft", "Feet"),
    (Some(artwork_import::Unit::Um), "um", "Micrometres"),
    (Some(artwork_import::Unit::Pt), "pt", "Points (1/72 in)"),
    (Some(artwork_import::Unit::Px), "px", "Pixels (1/96 in)"),
];

/// The anchor choices, in the order the command lists them.
const ANCHOR_CHOICES: [(Anchor, &str, &str); 6] = [
    (Anchor::FileOrigin, "file_origin", "File origin"),
    (Anchor::Center, "center", "Centre"),
    (Anchor::TopLeft, "top_left", "Top left"),
    (Anchor::TopRight, "top_right", "Top right"),
    (Anchor::BottomLeft, "bottom_left", "Bottom left"),
    (Anchor::BottomRight, "bottom_right", "Bottom right"),
];

/// The format choices.
const FORMAT_CHOICES: [(Format, &str, &str); 2] = [(Format::Svg, "svg", "SVG"), (Format::Dxf, "dxf", "DXF")];

/// The fill choices; Solid is offered on silkscreen layers only.
const FILL_CHOICES: [(Fill, &str, &str); 2] = [(Fill::Outline, "outline", "Outline"), (Fill::Solid, "solid", "Solid")];

/// A non-copper layer of the board, as the dialog lists it.
struct LayerChoice {
    id: Uuid,
    name: String,
    purpose: LayerPurpose,
}

impl Edit {
    /// Stable automation target prefix `artwork_import:<view>`.
    fn scope(&self) -> String {
        format!("artwork_import:{}", self.view.0)
    }

    /// The dialog's Cancel target reported by `editor.inspect`.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.scope())
    }

    /// Keep a finished file read: a file replaces the loaded one and picks its format from the
    /// extension; a cancelled pick keeps the current file; a failure is shown in the dialog.
    fn take_loaded(&mut self, picked: Picked) {
        match picked {
            Ok(Some((name, text))) => {
                if let Some(format) = Format::from_file_name(&name) {
                    self.format = format;
                }
                self.loads += 1;
                self.file = Some(Loaded { name, text, generation: self.loads });
                self.source_layers.clear();
                self.excluded.clear();
                self.error = None;
            }
            Ok(None) => {}
            Err(error) => self.error = Some(error),
        }
    }

    /// Hand a file to the dialog as if it had been read. Tests use it in place of the picker.
    #[cfg(test)]
    pub(crate) fn load_text(&mut self, name: &str, text: &str) {
        self.take_loaded(Ok(Some((name.to_owned(), text.to_owned()))));
    }

    /// Put the dialog in the state of reading a file; the read ends when the sender reports.
    #[cfg(test)]
    pub(crate) fn begin_read(&mut self) -> mpsc::SyncSender<Picked> {
        let (send, receive) = mpsc::sync_channel(1);
        self.loading = Some(receive);
        send
    }

    /// Start reading a file off the editor loop; one read at a time, and a request while one
    /// runs is ignored. On the desktop a worker reads `path`, or the file chosen in the picker
    /// when `path` is `None`; the browser always opens its picker, within the click. The
    /// result is dropped if the dialog closes first.
    fn start(&mut self, ctx: &egui::Context, #[cfg_attr(target_arch = "wasm32", allow(unused_variables))] path: Option<String>) {
        if self.loading.is_some() {
            return;
        }
        let (send, receive) = mpsc::sync_channel(1);
        let ctx = ctx.clone();
        #[cfg(not(target_arch = "wasm32"))]
        {
            let picker = path.is_none().then(|| crate::native_picker::NativePicker::start(&ctx));
            let spawned = std::thread::Builder::new().name("artwork-import".into()).spawn(move || {
                let result = match path {
                    Some(path) => read(std::path::Path::new(&path)).map(Some),
                    None => pick_native(),
                };
                let _ = send.send(result);
                drop(picker);
                ctx.request_repaint();
            });
            if let Err(error) = spawned {
                self.error = Some(error.to_string());
                return;
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            let picker = pick_artwork_file(MAX_TEXT_BYTES as u32);
            wasm_bindgen_futures::spawn_local(async move {
                let _ = send.send(web(picker).await);
                ctx.request_repaint();
            });
        }
        self.loading = Some(receive);
    }

    /// Collect a finished read without waiting; a worker that stopped reports an error.
    fn poll(&mut self) {
        let Some(receive) = &self.loading else {
            return;
        };
        let result = match receive.try_recv() {
            Ok(result) => result,
            Err(TryRecvError::Empty) => return,
            Err(TryRecvError::Disconnected) => Err("The file read stopped before reporting its result.".into()),
        };
        self.loading = None;
        self.take_loaded(result);
    }

    /// The command options from the dialog's fields, without the file text, revision or
    /// `dry_run`, or the first field that doesn't parse. Fields that don't apply to the chosen
    /// layer are left out: fill and stroke width on Board Outline, replace elsewhere, and stroke
    /// width with solid fill, which draws filled areas without a stroke.
    fn options(&self, layers: &[LayerChoice]) -> Result<Value, String> {
        let layer = self.layer.and_then(|id| layers.iter().find(|layer| layer.id == id)).ok_or("Choose a layer.")?;
        let outline = layer.purpose == LayerPurpose::Outline;
        let scale: f64 = self.scale.trim().parse().map_err(|_| "Scale must be a number.".to_owned())?;
        if !(artwork_import::MIN_SCALE..=artwork_import::MAX_SCALE).contains(&scale) {
            return Err(format!("Scale must be from {} to {}.", artwork_import::MIN_SCALE, artwork_import::MAX_SCALE));
        }
        let x = coordinate(&self.x, self.unit, "X")?;
        let y = coordinate(&self.y, self.unit, "Y")?;
        let tolerance = units::parse_length(self.tolerance.trim(), self.unit).map_err(|error| format!("Curve tolerance: {error}"))?;
        if !(artwork_import::MIN_TOLERANCE_NM..=artwork_import::MAX_TOLERANCE_NM).contains(&tolerance) {
            return Err(format!(
                "Curve tolerance must be from {} to {}.",
                units::label(artwork_import::MIN_TOLERANCE_NM, self.unit),
                units::label(artwork_import::MAX_TOLERANCE_NM, self.unit)
            ));
        }
        let mut options = json!({
            "board": self.board.board,
            "format": self.format.key(),
            "layer": layer.id,
            "scale": scale,
            "anchor": self.anchor.key(),
            "origin": {"x_nm": x, "y_nm": y},
            "mirror": self.mirror,
            "tolerance_nm": tolerance,
            "skip_unsupported": self.skip_unsupported,
        });
        if let Some(unit) = self.units {
            options["units"] = json!(unit.key());
        }
        if outline {
            options["replace_outline"] = json!(self.replace_outline);
        } else {
            let fill = if layer.purpose == LayerPurpose::Silkscreen { self.fill } else { Fill::Outline };
            options["fill"] = json!(fill.key());
            if fill == Fill::Outline {
                let stroke = units::parse_length(self.stroke.trim(), self.unit).map_err(|error| format!("Line width: {error}"))?;
                options["stroke_nm"] = json!(stroke);
            }
        }
        if !self.excluded.is_empty() {
            let chosen: Vec<&String> = self.source_layers.iter().filter(|name| !self.excluded.contains(*name)).collect();
            if chosen.is_empty() {
                return Err("Choose at least one source layer.".into());
            }
            options["source_layers"] = json!(chosen);
        }
        Ok(options)
    }

    /// Whether Import may commit: a file is loaded, no other file is being read, and the preview
    /// for the current inputs succeeded.
    fn can_import(&self) -> bool {
        self.file.is_some() && self.loading.is_none() && self.preview.is_ok()
    }
}

/// A coordinate field in board display units, within the board coordinate range.
fn coordinate(text: &str, unit: Unit, axis: &str) -> Result<i64, String> {
    let value = units::parse_length(text.trim(), unit).map_err(|error| format!("{axis}: {error}"))?;
    if value.abs() > MAX_CENTER_NM {
        return Err(format!("{axis} must be within ±{}.", units::label(MAX_CENTER_NM, unit)));
    }
    Ok(value)
}

/// The non-copper layers of `board`: Board Outline, then silkscreen, then the other purposes,
/// each front before back and otherwise in the board's layer order.
fn layer_choices(app: &PcbApp, board: BoardTarget) -> Vec<LayerChoice> {
    let Some(view) = app.session.project().and_then(|project| project.board_view(board)) else {
        return Vec::new();
    };
    let mut layers: Vec<((u8, bool), LayerChoice)> = view
        .layers()
        .into_iter()
        .filter(|layer| layer.purpose != LayerPurpose::Copper)
        .map(|layer| {
            let purpose = match layer.purpose {
                LayerPurpose::Outline => 0,
                LayerPurpose::Silkscreen => 1,
                other => 2 + other as u8,
            };
            let choice = LayerChoice { id: layer.id, name: layer.name.clone(), purpose: layer.purpose };
            ((purpose, layer.side != Some(Side::Front)), choice)
        })
        .collect();
    layers.sort_by_key(|(order, _)| *order);
    layers.into_iter().map(|(_, choice)| choice).collect()
}

/// Read the report's preview drawings and summary; fields the dialog doesn't show are ignored.
/// Filled drawings are triangulated here, so painting a frame only projects vertices.
fn preview_from(reply: &Value, revision: u64) -> Preview {
    let report = &reply["artwork_import"];
    let drawings = report["drawings"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| {
            let points = serde_json::from_value::<Vec<Point>>(item["points"].clone()).unwrap_or_default();
            let filled = item["filled"].as_bool().unwrap_or(false);
            let triangles = if filled { fill_triangles(&points) } else { Vec::new() };
            PreviewDrawing { points, closed: item["closed"].as_bool().unwrap_or(false), filled, triangles }
        })
        .collect();
    let point = |value: &Value| serde_json::from_value::<Point>(value.clone()).unwrap_or(Point { x_nm: 0, y_nm: 0 });
    let units = match report["mm_per_unit"].as_f64() {
        Some(mm) => {
            let source = report["units_source"].as_str().filter(|source| *source != "parameter").unwrap_or("chosen under Units");
            format!("{} mm ({source})", (mm * 1e6).round() / 1e6)
        }
        None => String::new(),
    };
    let skipped = report["skipped"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| format!("{} at {}", item["what"].as_str().unwrap_or(""), item["where"].as_str().unwrap_or("")))
        .collect();
    let notes = report["notes"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|item| format!("{} ({})", item["what"].as_str().unwrap_or(""), item["count"].as_u64().unwrap_or(0)))
        .collect();
    Preview { revision, drawings, min: point(&report["bounds"]["min"]), max: point(&report["bounds"]["max"]), units, skipped, notes }
}

/// Triangles covering a filled polygon, as the board canvas fills drawings; empty when the
/// polygon is degenerate or can't be triangulated.
fn fill_triangles(points: &[Point]) -> Vec<[u32; 3]> {
    use pcbcraft_geometry::substrate::{BoardPoint, polygon_triangles};
    if points.len() < 3 {
        return Vec::new();
    }
    let points: Vec<BoardPoint> = points.iter().map(|point| BoardPoint([point.x_nm, point.y_nm])).collect();
    polygon_triangles(&points).unwrap_or_default()
}

/// Paint the previewed drawings fitted into the dialog, in the accent colour with board Y
/// pointing down as on the canvas. Filled drawings are painted as solid areas without an
/// outline, so the adjoining pieces of an area with holes show no seams; strokes are lines.
fn paint_preview(ui: &mut Ui, preview: Option<&Preview>) {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), PREVIEW_HEIGHT), Sense::hover());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, "Artwork preview"));
    let tokens = pcbcraft_chrome::Tokens::get();
    let painter = ui.painter_at(rect);
    painter.rect(rect, 4.0, tokens.canvas, Stroke::new(1.0, tokens.border), egui::StrokeKind::Inside);
    let Some(preview) = preview else {
        return;
    };
    let inner = rect.shrink(16.0);
    let span_x = ((preview.max.x_nm - preview.min.x_nm) as f64).max(1.0);
    let span_y = ((preview.max.y_nm - preview.min.y_nm) as f64).max(1.0);
    let scale = (f64::from(inner.width()) / span_x).min(f64::from(inner.height()) / span_y);
    let origin =
        Pos2::new(inner.left() + (inner.width() - (span_x * scale) as f32) * 0.5, inner.top() + (inner.height() - (span_y * scale) as f32) * 0.5);
    let to_screen = |point: &Point| {
        Pos2::new(
            origin.x + ((point.x_nm - preview.min.x_nm) as f64 * scale) as f32,
            origin.y + ((point.y_nm - preview.min.y_nm) as f64 * scale) as f32,
        )
    };
    for drawing in &preview.drawings {
        let mut screen: Vec<Pos2> = drawing.points.iter().map(to_screen).collect();
        if drawing.filled && !drawing.triangles.is_empty() {
            let mut mesh = egui::Mesh::default();
            for &point in &screen {
                mesh.colored_vertex(point, tokens.accent);
            }
            mesh.indices.extend(drawing.triangles.iter().flatten().copied());
            painter.add(Shape::mesh(mesh));
            continue;
        }
        if drawing.filled && screen.len() >= 3 {
            // A filled polygon that couldn't be triangulated still shows where it is.
            painter.add(Shape::closed_line(screen, Stroke::new(1.0, tokens.accent)));
            continue;
        }
        if drawing.closed
            && let Some(&first) = screen.first()
        {
            screen.push(first);
        }
        painter.add(Shape::line(screen, Stroke::new(1.5, tokens.accent)));
    }
}

/// Text of at most [`MAX_TEXT_BYTES`] from a regular file, with the file's name. Anything else,
/// such as a folder or a pipe nothing writes to, is refused without waiting on it.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read(path: &std::path::Path) -> Result<(String, String), String> {
    use std::io::Read;
    let mut options = std::fs::File::options();
    options.read(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::custom_flags(&mut options, rustix::fs::OFlags::NONBLOCK.bits() as i32);
    let file = options.open(path).map_err(|error| format!("{}: {error}", path.display()))?;
    if !file.metadata().map_err(|error| error.to_string())?.is_file() {
        return Err("Choose an SVG or DXF file.".into());
    }
    let mut bytes = Vec::new();
    file.take(MAX_TEXT_BYTES as u64 + 1).read_to_end(&mut bytes).map_err(|error| error.to_string())?;
    let name = path.file_name().map_or_else(|| path.display().to_string(), |name| name.to_string_lossy().into_owned());
    Ok((name, text(bytes)?))
}

/// Bytes of a picked file as text, refusing an oversized or non-UTF-8 file before parsing.
fn text(bytes: Vec<u8>) -> Result<String, String> {
    if bytes.len() > MAX_TEXT_BYTES {
        return Err(format!("An artwork file is at most {} MiB.", MAX_TEXT_BYTES >> 20));
    }
    String::from_utf8(bytes).map_err(|_| "The file isn't UTF-8 text. Binary DXF isn't supported; save it as ASCII DXF.".into())
}

/// The desktop file picker for SVG and DXF files.
#[cfg(not(target_arch = "wasm32"))]
fn pick_native() -> Picked {
    let Some(path) = rfd::FileDialog::new().set_title("Import artwork").add_filter("SVG or DXF", &["svg", "dxf"]).pick_file() else {
        return Ok(None);
    };
    read(&path).map(Some)
}

#[cfg(target_arch = "wasm32")]
use wasm_bindgen::prelude::*;
#[cfg(target_arch = "wasm32")]
#[wasm_bindgen(inline_js = "
export function pickArtworkFile(limit){return new Promise((resolve,reject)=>{const input=document.createElement('input');input.type='file';input.accept='.svg,.dxf,image/svg+xml';input.oncancel=()=>resolve(null);input.onchange=async()=>{try{const file=input.files[0];if(!file)return resolve(null);if(file.size>limit)throw new Error('An artwork file is at most '+(limit>>20)+' MiB.');resolve([file.name,await file.arrayBuffer()]);}catch(error){reject(error);}};input.click();});}
")]
extern "C" {
    #[wasm_bindgen(js_name = pickArtworkFile)]
    fn pick_artwork_file(limit: u32) -> js_sys::Promise;
}

/// Await the browser picker and return the file's name and text.
#[cfg(target_arch = "wasm32")]
async fn web(picker: js_sys::Promise) -> Picked {
    let data = wasm_bindgen_futures::JsFuture::from(picker).await.map_err(|error| format!("Artwork import failed: {error:?}"))?;
    if data.is_null() {
        return Ok(None);
    }
    let pair = js_sys::Array::from(&data);
    let name = pair.get(0).as_string().unwrap_or_default();
    Ok(Some((name, text(js_sys::Uint8Array::new(&pair.get(1)).to_vec())?)))
}

impl PcbApp {
    /// Open the Import Artwork dialog for the board shown in `view`. Nothing happens while
    /// another dialog is open or when the view shows no board of the open project. Board Outline
    /// is the first layer
    /// offered; fields use the board display units.
    pub(super) fn begin_artwork_import(&mut self, view: ViewId) {
        if !matches!(self.dialog, Dialog::None) {
            return;
        }
        let Some(board) = self.views.view(view).filter(|shown| shown.workspace == Workspace::Board).and_then(|shown| shown.board.target) else {
            return;
        };
        let Some(layer) = layer_choices(self, board).first().map(|layer| layer.id) else {
            return;
        };
        let unit = self.preferences.units;
        self.dialog = Dialog::ArtworkImport(Box::new(Edit {
            view,
            board,
            unit,
            path: String::new(),
            file: None,
            loads: 0,
            loading: None,
            format: Format::Svg,
            layer: Some(layer),
            units: None,
            scale: "1".into(),
            x: units::edit_label(0, unit),
            y: units::edit_label(0, unit),
            anchor: Anchor::FileOrigin,
            mirror: false,
            fill: Fill::Outline,
            stroke: units::edit_label(DEFAULT_STROKE_NM, unit),
            tolerance: units::edit_label(artwork_import::DEFAULT_TOLERANCE_NM, unit),
            replace_outline: false,
            skip_unsupported: false,
            source_layers: Vec::new(),
            layers_listed: None,
            excluded: BTreeSet::new(),
            preview_key: None,
            preview: Err(String::new()),
            error: None,
        }));
    }

    /// Whether Import Artwork… can open: no other dialog is open, the project has a board, and
    /// the active view doesn't show a board that is gone.
    pub(super) fn can_import_artwork(&self) -> bool {
        let Some(project) = self.session.project().filter(|project| project.board_target().is_some()) else {
            return false;
        };
        let shown = &self.views.active;
        let gone = shown.workspace == Workspace::Board && shown.board.target.is_some_and(|board| project.board_view(board).is_none());
        matches!(self.dialog, Dialog::None) && !gone
    }

    /// Home › Import Artwork…: leave Home, show PCB Layout in the active view and open the
    /// dialog for its board.
    pub(super) fn open_artwork_import(&mut self) {
        if !self.can_import_artwork() {
            return;
        }
        self.home = false;
        let view = self.views.active.id();
        // Also on the board already: this closes a library or definition editor shown over it.
        self.views.switch_workspace(view, Workspace::Board, &self.session);
        self.begin_artwork_import(view);
    }

    /// Refresh the dry-run preview when the revision, the file or an option changed, and
    /// return whether anything was recomputed. A changed input also clears an earlier commit
    /// error. Never changes the project or its history.
    fn refresh_artwork_preview(&mut self, edit: &mut Edit, layers: &[LayerChoice]) -> bool {
        let Some(file) = &edit.file else {
            edit.preview_key = None;
            edit.preview = Err(String::new());
            return false;
        };
        // Listed from the file itself, so a layer that blocks the preview can be left out.
        let listed = (file.generation, edit.format);
        if edit.layers_listed != Some(listed) {
            edit.source_layers = artwork_import::source_layers(edit.format, &file.text).unwrap_or_default();
            edit.excluded.retain(|name| edit.source_layers.contains(name));
            edit.layers_listed = Some(listed);
        }
        let revision = self.session.revision();
        let options = match edit.options(layers) {
            Ok(options) => options,
            Err(error) => {
                let changed = edit.preview.as_ref().err() != Some(&error);
                edit.preview_key = None;
                edit.preview = Err(error);
                return changed;
            }
        };
        let key = PreviewKey { revision, generation: file.generation, options };
        if edit.preview_key.as_ref() == Some(&key) {
            return false;
        }
        edit.error = None;
        let mut params = key.options.clone();
        params["text"] = json!(file.text);
        params["expected_revision"] = json!(revision);
        params["dry_run"] = json!(true);
        edit.preview = match self.session.execute(IMPORT_ARTWORK, &params) {
            Ok(reply) => Ok(preview_from(&reply, revision)),
            Err(error) => Err(error.to_string()),
        };
        edit.preview_key = Some(key);
        true
    }

    /// Render the Import Artwork dialog, keep its preview current, and import through the
    /// shared engine command at the previewed revision. An Import click in the frame that
    /// changed an input is ignored, so only a preview the user has seen is committed.
    pub(super) fn artwork_import_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        edit.poll();
        let current = self.views.view(edit.view).is_some_and(|view| view.workspace == Workspace::Board && view.board.target == Some(edit.board));
        let layers = layer_choices(self, edit.board);
        let scope = edit.scope();
        let chosen = edit.layer.and_then(|id| layers.iter().find(|layer| layer.id == id)).map(|layer| layer.purpose);
        let (mut submit, mut cancel) = (false, false);
        // The fields scroll in the shared form body; Import and Cancel stay in its fixed footer.
        let body = |ui: &mut Ui, edit: &mut Box<Edit>| {
            properties::label_column(ui, ui.available_width() * 0.4, |ui| artwork_fields(ui, edit, &layers, chosen, &scope));
        };
        let closing = shell::form_dialog_width(ctx, "artwork_import_dialog", "Import Artwork", 520.0, &mut edit, body, |ui, edit| {
            if !current {
                ui.label(shell::error("The view no longer shows this board. Cancel and open Import Artwork again."));
            } else if let Some(error) = &edit.error {
                ui.label(shell::error(error.as_str()));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let import = ui.add_enabled(current && edit.can_import(), controls::action("Import", true));
                let dismiss = ui.add(controls::action("Cancel", false));
                pcbcraft_chrome::automation::publish(ui, &import, format!("{scope}:ok"));
                pcbcraft_chrome::automation::publish(ui, &dismiss, edit.dismiss_target());
                submit = import.clicked();
                cancel = dismiss.clicked();
            });
        });

        // Refresh after the fields were drawn, so an Import in this frame commits exactly the
        // previewed inputs; a change is shown in the next frame.
        if current && !cancel && !closing && self.refresh_artwork_preview(&mut edit, &layers) {
            ctx.request_repaint();
            submit = false;
        }
        if !cancel && !closing && submit && current && edit.can_import() {
            let committed = match (&edit.preview, &edit.preview_key, &edit.file) {
                (Ok(preview), Some(key), Some(file)) => {
                    let mut params = key.options.clone();
                    params["text"] = json!(file.text);
                    params["expected_revision"] = json!(preview.revision);
                    params["dry_run"] = json!(false);
                    #[cfg(not(target_arch = "wasm32"))]
                    let started = std::time::Instant::now();
                    let result = self.session.execute(IMPORT_ARTWORK, &params);
                    // A long edit asks for a recovery snapshot at once, as other commands do.
                    #[cfg(not(target_arch = "wasm32"))]
                    if result.is_ok() {
                        self.autosave.command_took(started.elapsed());
                    }
                    Some(result)
                }
                _ => None,
            };
            match committed {
                Some(Ok(_)) => {
                    self.views.sync(&self.session);
                    self.message = None;
                    self.file_notice = None;
                    self.repaint_editors(ctx);
                }
                Some(Err(error)) => {
                    edit.error = Some(error.to_string());
                    self.dialog = Dialog::ArtworkImport(edit);
                }
                None => self.dialog = Dialog::ArtworkImport(edit),
            }
        } else if !(closing || cancel) {
            if edit.loading.is_some() {
                ctx.request_repaint_after(std::time::Duration::from_millis(100));
            }
            self.dialog = Dialog::ArtworkImport(edit);
        }
    }
}

/// The dialog's scrolling body: the file row, the placement fields, the source layers and the
/// preview with its summary. `chosen` is the purpose of the selected layer, which decides the
/// fields shown; every control publishes a live target under `scope`.
fn artwork_fields(ui: &mut Ui, edit: &mut Edit, layers: &[LayerChoice], chosen: Option<LayerPurpose>, scope: &str) {
    ui.label(shell::dim("Add SVG or DXF artwork to a board layer, or import a board outline from closed contours."));
    ui.add_space(6.0);

    ui.horizontal(|ui| {
        let name = edit.file.as_ref().map_or("No file chosen", |file| file.name.as_str());
        ui.label(name);
        let busy = edit.loading.is_some();
        if controls::named_button(ui, !busy, "Choose File…", format!("{scope}:browse")).clicked() {
            edit.start(ui.ctx(), None);
        }
    });
    #[cfg(not(target_arch = "wasm32"))]
    {
        let response = properties::named_text(ui, "Path", &mut edit.path, format!("{scope}:path"));
        let can_load = edit.loading.is_none() && !edit.path.trim().is_empty();
        let enter = response.lost_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter));
        let load = controls::named_button(ui, can_load, "Load", format!("{scope}:load")).clicked();
        if can_load && (load || enter) {
            let path = edit.path.trim().to_owned();
            edit.start(ui.ctx(), Some(path));
        }
    }
    if edit.loading.is_some() {
        ui.label(shell::dim("Reading the file…"));
    }

    ui.add_space(6.0);
    let layer_keys: Vec<(Uuid, String, String)> = layers.iter().map(|layer| (layer.id, layer.id.to_string(), layer.name.clone())).collect();
    let layer_options: Vec<(Uuid, &str, &str)> = layer_keys.iter().map(|(id, key, name)| (*id, key.as_str(), name.as_str())).collect();
    pick(ui, "Format", &mut edit.format, &FORMAT_CHOICES, &format!("{scope}:format"));
    let mut layer = edit.layer.unwrap_or_default();
    if pick(ui, "Layer", &mut layer, &layer_options, &format!("{scope}:layer")) {
        edit.layer = Some(layer);
    }
    pick(ui, "Units", &mut edit.units, &UNIT_CHOICES, &format!("{scope}:units"));
    properties::named_text(ui, "Scale", &mut edit.scale, format!("{scope}:scale"));
    pick(ui, "Anchor", &mut edit.anchor, &ANCHOR_CHOICES, &format!("{scope}:anchor"));
    let symbol = edit.unit.symbol();
    properties::named_text(ui, &format!("X ({symbol})"), &mut edit.x, format!("{scope}:x"));
    properties::named_text(ui, &format!("Y ({symbol})"), &mut edit.y, format!("{scope}:y"));
    if chosen == Some(LayerPurpose::Silkscreen) {
        pick(ui, "Fill", &mut edit.fill, &FILL_CHOICES, &format!("{scope}:fill"));
    }
    // Solid fill draws exact filled areas without a stroke, so it has no line width.
    let solid = chosen == Some(LayerPurpose::Silkscreen) && edit.fill == Fill::Solid;
    if chosen.is_some_and(|purpose| purpose != LayerPurpose::Outline) && !solid {
        properties::named_text(ui, &format!("Width ({symbol})"), &mut edit.stroke, format!("{scope}:stroke"));
    }
    properties::named_text(ui, &format!("Tolerance ({symbol})"), &mut edit.tolerance, format!("{scope}:tolerance"));
    ui.add_space(4.0);
    controls::named_checkbox(ui, &mut edit.mirror, "Mirror horizontally", format!("{scope}:mirror"));
    if chosen == Some(LayerPurpose::Outline) {
        controls::named_checkbox(ui, &mut edit.replace_outline, "Replace the existing board outline", format!("{scope}:replace_outline"));
    }
    controls::named_checkbox(ui, &mut edit.skip_unsupported, "Skip elements that can't be imported", format!("{scope}:skip_unsupported"));

    if !edit.source_layers.is_empty() {
        ui.add_space(4.0);
        ui.label("Source layers");
        egui::ScrollArea::vertical().id_salt(("artwork_import_layers", edit.view.0)).max_height(96.0).show(ui, |ui| {
            for (index, name) in edit.source_layers.clone().into_iter().enumerate() {
                let mut included = !edit.excluded.contains(&name);
                if controls::named_checkbox(ui, &mut included, artwork_import::source_layer_label(&name), format!("{scope}:source_layer:{index}"))
                    .changed()
                {
                    if included {
                        edit.excluded.remove(&name);
                    } else {
                        edit.excluded.insert(name);
                    }
                }
            }
        });
    }

    ui.add_space(8.0);
    paint_preview(ui, edit.preview.as_ref().ok());
    match &edit.preview {
        Ok(preview) => {
            let count = preview.drawings.len();
            let width = units::label(preview.max.x_nm - preview.min.x_nm, edit.unit);
            let height = units::label(preview.max.y_nm - preview.min.y_nm, edit.unit);
            let word = if count == 1 { "drawing" } else { "drawings" };
            ui.label(shell::dim(format!("Preview: {count} {word}, {width} × {height}. One file unit is {}.", preview.units)));
            for line in preview.notes.iter() {
                ui.label(shell::dim(format!("Note: {line}")));
            }
            if !preview.skipped.is_empty() {
                ui.label(shell::dim(format!("Left out {}:", preview.skipped.len())));
                for line in preview.skipped.iter().take(LISTED) {
                    ui.label(shell::dim(format!("- {line}")));
                }
                if preview.skipped.len() > LISTED {
                    ui.label(shell::dim(format!("- and {} more", preview.skipped.len() - LISTED)));
                }
            }
        }
        Err(reason) if !reason.is_empty() => {
            ui.label(shell::error(reason.as_str()));
        }
        Err(_) => {}
    }
}

/// A labelled dropdown over typed `choices` (value, stable key, label), published as `handle`
/// with each option as `{handle}:{key}`. Returns true when the user picked another value.
pub(super) fn pick<T: Copy + PartialEq>(ui: &mut Ui, label: &str, value: &mut T, choices: &[(T, &str, &str)], handle: &str) -> bool {
    let options: Vec<(&str, String)> = choices.iter().map(|(_, key, text)| (*key, (*text).to_owned())).collect();
    let mut key = choices.iter().find(|(option, _, _)| *option == *value).map_or_else(String::new, |(_, key, _)| (*key).to_owned());
    properties::named_choice(ui, label, handle, &mut key, &options, handle);
    match choices.iter().find(|(option, choice, _)| *choice == key && *option != *value) {
        Some((option, _, _)) => {
            *value = *option;
            true
        }
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Oversized and non-UTF-8 files are refused before they reach the parser.
    #[test]
    fn oversized_or_binary_files_are_refused_before_parsing() {
        assert_eq!(text(b"<svg/>".to_vec()), Ok("<svg/>".into()));
        assert!(text(vec![b' '; MAX_TEXT_BYTES + 1]).is_err());
        assert!(text(vec![0xff, 0xfe]).is_err());
    }

    /// Twice the area of a triangle given by indices into `points`.
    fn doubled_area(points: &[Point], [a, b, c]: [u32; 3]) -> i128 {
        let (a, b, c) = (points[a as usize], points[b as usize], points[c as usize]);
        (i128::from(b.x_nm - a.x_nm) * i128::from(c.y_nm - a.y_nm) - i128::from(c.x_nm - a.x_nm) * i128::from(b.y_nm - a.y_nm)).abs()
    }

    /// A filled drawing in the dry-run report previews as triangles covering exactly its area,
    /// concave pieces included, so the dialog paints solid areas rather than outlines; strokes
    /// and degenerate fills keep no triangles.
    #[test]
    fn filled_preview_drawings_are_triangulated_to_their_area() {
        let mm = 1_000_000;
        // An L-shaped (concave) 3 mm² piece and an open stroke.
        let l_shape = json!([
            {"x_nm": 0, "y_nm": 0}, {"x_nm": 2 * mm, "y_nm": 0}, {"x_nm": 2 * mm, "y_nm": mm},
            {"x_nm": mm, "y_nm": mm}, {"x_nm": mm, "y_nm": 2 * mm}, {"x_nm": 0, "y_nm": 2 * mm}
        ]);
        let reply = json!({"artwork_import": {
            "drawings": [
                {"points": l_shape, "closed": true, "filled": true},
                {"points": [{"x_nm": 0, "y_nm": 0}, {"x_nm": mm, "y_nm": 0}], "closed": false, "filled": false},
                {"points": [{"x_nm": 0, "y_nm": 0}, {"x_nm": mm, "y_nm": 0}], "closed": true, "filled": true}
            ],
            "bounds": {"min": {"x_nm": 0, "y_nm": 0}, "max": {"x_nm": 2 * mm, "y_nm": 2 * mm}}
        }});
        let preview = preview_from(&reply, 7);
        let filled = &preview.drawings[0];
        assert!(filled.filled && !filled.triangles.is_empty());
        let area: i128 = filled.triangles.iter().map(|&triangle| doubled_area(&filled.points, triangle)).sum();
        assert_eq!(area, 2 * 3 * i128::from(mm) * i128::from(mm), "the triangles cover the L shape exactly");
        assert!(preview.drawings[1].triangles.is_empty(), "strokes aren't filled");
        assert!(preview.drawings[2].triangles.is_empty(), "a degenerate fill falls back to its outline");
    }
}
