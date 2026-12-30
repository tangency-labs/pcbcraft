//! `ui.screenshot`: a PNG of the main editor window as presented, or of one visible view
//! cropped from it, for agents that need to look at the editor (#638).
//!
//! The request is queued and taken from a later accepted paint of the addressed window, once
//! the views have settled, so the picture and its reported geometry come from the same pass.
//! The frame is cropped, scaled to the requested bound and encoded off the editor thread.
//! The queue timing follows SolidCraft's `solidcraft-control-egui` screenshot queue.
use std::{
    sync::{
        Arc,
        mpsc::{Receiver, Sender, channel},
    },
    time::{Duration, Instant},
};

use base64::Engine as _;
use egui::{ColorImage, Pos2, Rect};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{SCHEMA, SCREENSHOT_DEFAULT_SIDE, SCREENSHOT_SIDES};
use crate::{PcbApp, ViewId, editor_layout::HostId, editor_windows::viewport};

/// A frame is taken no sooner than this after the request, and on the third paint at the earliest.
const SETTLE: Duration = Duration::from_millis(150);
const SETTLE_PAINTS: u32 = 3;
/// A view that is still navigating is taken as it is this long after [`SETTLE`].
const MOVING: Duration = Duration::from_millis(500);
/// A request whose window presents no frame in this time is answered with why. A connection
/// whose own reply time is shorter, such as the copied local connection's two seconds, is told
/// the same just before that time instead, by the live host.
const DEADLINE: Duration = Duration::from_secs(4);
/// Pictures in flight at once; more are refused rather than queued.
const MAX_IN_FLIGHT: usize = 4;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Query {
    window: u64,
    view: Option<u64>,
    max_side: Option<u32>,
}

/// The model-to-picture mapping of a captured view, in window-local logical points.
#[derive(Clone, Debug, PartialEq)]
struct ViewMapping {
    view: ViewId,
    /// Where model `(0, 0)` lies.
    origin: Pos2,
    /// Logical points per model nanometre.
    points_per_nm: f64,
    mirrored: bool,
}

/// What one picture shows, fixed from the window's snapshot of the pass it is taken from.
#[derive(Clone, Debug, PartialEq)]
struct Capture {
    window: u64,
    layout: u64,
    /// Physical pixels per logical point.
    scale: f32,
    /// The window-local logical rectangle to keep: the whole window or one view's canvas.
    rect: Rect,
    view: Option<ViewMapping>,
    max_side: u32,
}

/// A request waiting for its window to settle.
#[derive(Debug)]
struct Queued {
    token: u64,
    host: HostId,
    view: Option<ViewId>,
    max_side: u32,
    since: Instant,
    paints: u32,
}

/// A frame a window handed back for a request's token.
type Frame = (u64, Arc<ColorImage>);
/// A request's answer, by its token: the reply or why there is no picture.
pub(crate) type Answer = (u64, Result<Value, String>);

/// The window's screenshots in flight and finished, by token.
#[derive(Debug)]
pub(super) struct Shots {
    next: u64,
    queued: Vec<Queued>,
    /// Frames asked of the window, with what they show and when to stop waiting.
    taken: Vec<(u64, Capture, Instant)>,
    /// Frames the window handed back; the window's paint calls back.
    frames: (Sender<Frame>, Receiver<Frame>),
    /// Encoded results from the worker threads.
    encoded: (Sender<Answer>, Receiver<Answer>),
    /// Requests being cropped and encoded whose answer is still wanted.
    encoding: Vec<u64>,
    /// Encoder threads whose result has not been collected, including those of forgotten
    /// requests: each holds a crop buffer, so each keeps its admission slot until it is done.
    running: usize,
    /// Answers decided on the editor thread, such as a closed window or a missing view.
    done: Vec<Answer>,
}

impl Default for Shots {
    fn default() -> Self {
        Shots {
            next: 0,
            queued: Vec::new(),
            taken: Vec::new(),
            frames: channel(),
            encoded: channel(),
            encoding: Vec::new(),
            running: 0,
            done: Vec::new(),
        }
    }
}

impl Shots {
    /// Admission slots in use: requests not yet answered in any stage, and encoders still
    /// running for requests that were forgotten.
    fn in_flight(&self) -> usize {
        self.queued.len() + self.taken.len() + self.running + self.done.len()
    }

    /// Start encoding each frame the window handed back for a request still waiting for it, on
    /// a worker thread that wakes the root pass when done. A frame nobody waits for is dropped.
    fn start_encoding(&mut self, ctx: &egui::Context) {
        while let Ok((token, image)) = self.frames.1.try_recv() {
            let Some(index) = self.taken.iter().position(|(taken, ..)| *taken == token) else { continue };
            let (_, capture, _) = self.taken.remove(index);
            let (encoded, repaint) = (self.encoded.0.clone(), ctx.clone());
            let spawned = std::thread::Builder::new().name("pcbcraft-screenshot".into()).spawn(move || {
                let _ = encoded.send((token, encode(&image, &capture)));
                repaint.request_repaint_of(egui::ViewportId::ROOT);
            });
            match spawned {
                Ok(_) => {
                    self.running += 1;
                    self.encoding.push(token);
                }
                Err(_) => self.done.push((token, Err("Could not start encoding the screenshot; retry".into()))),
            }
        }
    }

    /// Release the slot of each encoder that finished, and keep its result if its request
    /// still wants it.
    fn collect_encoded(&mut self) {
        while let Ok(answer) = self.encoded.1.try_recv() {
            self.finish_encoding(answer);
        }
    }

    /// One encoder finished with `answer`.
    fn finish_encoding(&mut self, (token, result): Answer) {
        self.running = self.running.saturating_sub(1);
        if let Some(index) = self.encoding.iter().position(|encoding| *encoding == token) {
            self.encoding.remove(index);
            self.done.push((token, result));
        }
    }
}

/// Seams for tests without a painter that presents frames.
#[cfg(test)]
impl Shots {
    /// Let every queued request's settle time pass, as if the views had stopped moving.
    pub(super) fn settle(&mut self) {
        self.age(SETTLE + MOVING);
    }

    /// Let every request's deadline pass, as if its window presented no frame.
    pub(super) fn expire(&mut self) {
        self.age(DEADLINE);
    }

    /// Move every request's start and deadline back by `by`.
    fn age(&mut self, by: Duration) {
        for queued in &mut self.queued {
            queued.since = queued.since.checked_sub(by).unwrap();
        }
        for (_, _, deadline) in &mut self.taken {
            *deadline = deadline.checked_sub(by).unwrap();
        }
    }

    /// The token of the latest accepted request.
    pub(super) fn last_token(&self) -> u64 {
        self.next
    }

    /// The tokens whose frame has been asked of their window.
    pub(super) fn taken(&self) -> Vec<u64> {
        self.taken.iter().map(|(token, ..)| *token).collect()
    }

    /// Hand back a frame for `token` as the window's paint does.
    pub(super) fn deliver(&self, token: u64, image: ColorImage) {
        self.frames.0.send((token, Arc::new(image))).unwrap();
    }

    /// Start encoding the frames handed back, without collecting any result.
    pub(super) fn begin_encoding(&mut self, ctx: &egui::Context) {
        self.start_encoding(ctx);
    }

    /// Wait for every running encoder to finish and collect its result.
    pub(super) fn wait_for_encoders(&mut self) {
        while self.running > 0 {
            let answer = self.encoded.1.recv_timeout(Duration::from_secs(10)).expect("an encoder finished");
            self.finish_encoding(answer);
        }
    }
}

impl PcbApp {
    /// Validate a `ui.screenshot` request and queue it for a later paint of its window. A view
    /// that is closed or never existed is refused as the `view.*` commands refuse it, before
    /// the replies for a view without a model canvas and for a view that is not shown. The
    /// reply is a `pending` token; the live host holds the request and answers it with the
    /// picture through [`Self::automation_screenshots`].
    pub(super) fn automation_screenshot(&mut self, ctx: &egui::Context, params: &Value) -> Result<Value, String> {
        let query: Query = serde_json::from_value(params.clone()).map_err(|e| e.to_string())?;
        let (min, max) = SCREENSHOT_SIDES;
        let max_side = query.max_side.unwrap_or(SCREENSHOT_DEFAULT_SIDE);
        if !(min..=max).contains(&max_side) {
            return Err(format!("max_side must be from {min} to {max} pixels"));
        }
        let host = HostId(query.window);
        if !self.views.hosts.contains_key(&host) {
            return Err("Unknown editor window".into());
        }
        // eframe paints detached editors as immediate viewports, which never run a Screenshot
        // command; where they are embedded, window 0 already shows them.
        if host != HostId::ROOT {
            return Err("Detached editor windows cannot be captured yet; capture window 0, or move the view into it".into());
        }
        let snapshot = self.automation.snapshots.get(&host).ok_or("UI geometry is not ready; wait for a paint and retry")?;
        if snapshot.window.minimized() {
            return Err("The window is minimized and presents no frame; restore it before taking a screenshot".into());
        }
        let view = query.view.map(ViewId);
        if let Some(view) = view {
            self.view_window(view)?;
            self.automation_camera(view).ok_or("The addressed view has no model canvas; capture the whole window instead")?;
            if !self.automation_view_shown(host, view) {
                return Err("The addressed view is not visible in this window".into());
            }
        }
        if self.automation.shots.in_flight() >= MAX_IN_FLIGHT {
            return Err(format!("{MAX_IN_FLIGHT} screenshots are already in progress; retry after one is answered"));
        }
        let shots = &mut self.automation.shots;
        shots.next += 1;
        let token = shots.next;
        shots.queued.push(Queued { token, host, view, max_side, since: Instant::now(), paints: 0 });
        ctx.request_repaint_of(viewport(host));
        Ok(json!({"schema":SCHEMA,"screenshot":token,"state":"pending"}))
    }

    /// After this window's accepted paint: ask it for the frame of requests that have settled,
    /// with the geometry this pass recorded. A requested view that is still visible but left out
    /// of this paint's canvases, because it is still navigating or has not painted, keeps its
    /// request waiting until it is back or the deadline passes. A view that is no longer shown
    /// when its request is due, including one Home now covers, is answered with why rather
    /// than cropped.
    pub(super) fn automation_issue_screenshots(&mut self, ctx: &egui::Context, host: HostId) {
        if self.automation.shots.queued.iter().all(|queued| queued.host != host) {
            return;
        }
        let Some(snapshot) = self.automation.snapshots.get(&host) else { return };
        let current = self.automation_current(host, snapshot);
        let unsettled: Vec<ViewId> = self
            .automation
            .shots
            .queued
            .iter()
            .filter_map(|queued| queued.view.filter(|_| queued.host == host))
            .filter(|view| !snapshot.canvases.iter().any(|canvas| canvas.view == *view) && self.automation_view_shown(host, *view))
            .collect();
        let mut due = Vec::new();
        self.automation.shots.queued.retain_mut(|queued| {
            if queued.host != host {
                return true;
            }
            queued.paints += 1;
            if queued.view.is_some_and(|view| unsettled.contains(&view)) {
                return true;
            }
            let elapsed = queued.since.elapsed();
            let ready = elapsed >= SETTLE && queued.paints >= SETTLE_PAINTS && (current || elapsed >= SETTLE + MOVING);
            if ready {
                due.push((queued.token, queued.view, queued.max_side));
            }
            !ready
        });
        for (token, view, max_side) in due {
            let rect = match view {
                None => Ok((snapshot.rect, None)),
                // Home or a layout change can cover the view after admission; its canvas
                // rectangle would then crop whatever covers it.
                Some(view) if !self.automation_view_shown(host, view) => Err("The addressed view is no longer visible in this window".to_string()),
                Some(view) => snapshot.canvases.iter().find(|canvas| canvas.view == view).map_or_else(
                    || Err("The addressed view is no longer visible in this window".to_string()),
                    |canvas| {
                        let points_per_nm = f64::from(canvas.unit) / pcbcraft_engine::schematic::GRID_NM as f64;
                        Ok((canvas.rect, Some(ViewMapping { view, origin: canvas.origin, points_per_nm, mirrored: canvas.mirrored })))
                    },
                ),
            };
            let (rect, view) = match rect {
                Ok(found) => found,
                Err(error) => {
                    self.automation.shots.done.push((token, Err(error)));
                    continue;
                }
            };
            let capture = Capture { window: host.0, layout: snapshot.layout, scale: snapshot.scale, rect, view, max_side };
            self.automation.shots.taken.push((token, capture, Instant::now() + DEADLINE));
            let (frames, repaint) = (self.automation.shots.frames.0.clone(), ctx.clone());
            let callback = egui::ScreenshotCallback::new(move |image| {
                let _ = frames.send((token, image));
                repaint.request_repaint_of(egui::ViewportId::ROOT);
            });
            ctx.send_viewport_cmd_to(viewport(host), egui::ViewportCommand::Screenshot(callback));
        }
        if !self.automation.shots.queued.is_empty() {
            ctx.request_repaint_of(viewport(host));
        }
    }

    /// Whether `view` has a model canvas and is laid out visibly in `host`, with Home not
    /// covering it, whether or not its latest paint published the canvas.
    fn automation_view_shown(&self, host: HostId, view: ViewId) -> bool {
        self.automation_camera(view).is_some()
            && self.views.hosts.get(&host).is_some_and(|h| h.layout.visible_views().contains(&view))
            && !(self.home && host == self.views.main)
    }

    /// Each frame on the root pass: start encoding the frames that came, and return every
    /// request answered since the last call. Requests whose window closed, or that waited past
    /// the deadline, are answered with why.
    pub(crate) fn automation_screenshots(&mut self, ctx: &egui::Context) -> Vec<Answer> {
        let hosts = &self.views.hosts;
        let shots = &mut self.automation.shots;
        shots.start_encoding(ctx);
        shots.collect_encoded();
        let now = Instant::now();
        let mut answered = std::mem::take(&mut shots.done);
        shots.queued.retain(|queued| {
            let closed = !hosts.contains_key(&queued.host);
            if closed || now >= queued.since + DEADLINE {
                let why = if closed {
                    "The window closed before its screenshot was taken"
                } else {
                    "The window presented no frame in time; it may be hidden"
                };
                answered.push((queued.token, Err(why.into())));
                return false;
            }
            true
        });
        shots.taken.retain(|(token, capture, deadline)| {
            let closed = !hosts.contains_key(&HostId(capture.window));
            if closed || now >= *deadline {
                let why = if closed {
                    "The window closed before its screenshot was taken"
                } else {
                    "The window presented no frame in time; it may be hidden"
                };
                answered.push((*token, Err(why.into())));
                return false;
            }
            true
        });
        if shots.in_flight() > 0 {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
        answered
    }

    /// Whether `token` still waits for its window's frame, rather than being encoded or answered.
    pub(crate) fn automation_screenshot_awaits_frame(&self, token: u64) -> bool {
        let shots = &self.automation.shots;
        shots.queued.iter().any(|queued| queued.token == token) || shots.taken.iter().any(|(taken, ..)| *taken == token)
    }

    /// Drop a request whose caller is gone, at any stage; a late frame or encoding is discarded.
    /// A running encoder keeps its admission slot until it finishes.
    pub(crate) fn automation_forget_screenshot(&mut self, token: u64) {
        let shots = &mut self.automation.shots;
        shots.queued.retain(|queued| queued.token != token);
        shots.taken.retain(|(taken, ..)| *taken != token);
        shots.encoding.retain(|encoding| *encoding != token);
        shots.done.retain(|(done, _)| *done != token);
    }
}

/// Crop `image` to the capture's rectangle, scale it so its longest side fits `max_side`, and
/// encode it as a base64 PNG with what it shows. A view's mapping is given in picture pixels:
/// model `(x_nm, y_nm)` lies at `origin + (±x_nm / nm_per_pixel.x, y_nm / nm_per_pixel.y)`,
/// with `−` when the view is mirrored.
fn encode(image: &ColorImage, capture: &Capture) -> Result<Value, String> {
    let [width, height] = image.size;
    let scale = capture.scale;
    // The crop in physical pixels, within the frame the window presented.
    let clamp = |value: f32, limit: usize| (value.round().max(0.0) as usize).min(limit);
    let (x0, y0) = (clamp(capture.rect.min.x * scale, width), clamp(capture.rect.min.y * scale, height));
    let (x1, y1) = (clamp(capture.rect.max.x * scale, width), clamp(capture.rect.max.y * scale, height));
    if x1 <= x0 || y1 <= y0 {
        return Err("The captured area is empty".into());
    }
    let (crop_w, crop_h) = (x1 - x0, y1 - y0);
    let mut rgba = Vec::with_capacity(crop_w * crop_h * 4);
    for row in y0..y1 {
        for pixel in &image.pixels[row * width + x0..row * width + x1] {
            rgba.extend_from_slice(&pixel.to_srgba_unmultiplied());
        }
    }
    let cropped = image::RgbaImage::from_raw(crop_w as u32, crop_h as u32, rgba).ok_or("The captured frame has an unexpected size")?;
    let longest = crop_w.max(crop_h) as u32;
    let picture = if longest > capture.max_side {
        let fit = |side: usize| ((side as u64 * u64::from(capture.max_side)).div_ceil(u64::from(longest)) as u32).clamp(1, capture.max_side);
        image::imageops::resize(&cropped, fit(crop_w), fit(crop_h), image::imageops::FilterType::Triangle)
    } else {
        cropped
    };
    let (out_w, out_h) = picture.dimensions();
    // Picture pixels per physical pixel of the crop, on each axis.
    let (fx, fy) = (f64::from(out_w) / crop_w as f64, f64::from(out_h) / crop_h as f64);
    let mut png = std::io::Cursor::new(Vec::new());
    picture.write_to(&mut png, image::ImageFormat::Png).map_err(|e| format!("Could not encode the screenshot: {e}"))?;
    let view = capture.view.as_ref().map(|view| {
        let pixels_per_nm = view.points_per_nm * f64::from(scale);
        json!({"id":view.view.0,
            "origin":{"x":(f64::from(view.origin.x * scale) - x0 as f64) * fx,"y":(f64::from(view.origin.y * scale) - y0 as f64) * fy},
            "nm_per_pixel":{"x":1.0 / (pixels_per_nm * fx),"y":1.0 / (pixels_per_nm * fy)},
            "mirrored":view.mirrored})
    });
    let rect = capture.rect;
    let reply = json!({"schema":SCHEMA,"window":capture.window,"layout":capture.layout,"scale":scale,
        "rect":[rect.min.x,rect.min.y,rect.width(),rect.height()],"width":out_w,"height":out_h,"view":view,
        "mime_type":"image/png","png_base64":base64::engine::general_purpose::STANDARD.encode(png.into_inner())});
    pcbcraft_mcp::live::check_reply_size(&reply)
        .map_err(|_| format!("The {out_w}×{out_h} screenshot exceeds the live reply limit; ask for a smaller max_side"))?;
    Ok(reply)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 4×3 frame at scale 1, its pixels numbered by position so a crop can be checked.
    fn frame() -> ColorImage {
        let pixels = (0..12u8).map(|i| egui::Color32::from_rgb(i, 0, 0)).collect();
        ColorImage::new([4, 3], pixels)
    }

    fn capture(rect: Rect, view: Option<ViewMapping>, max_side: u32) -> Capture {
        Capture { window: 0, layout: 7, scale: 1.0, rect, view, max_side }
    }

    fn decode(reply: &Value) -> image::RgbaImage {
        let bytes = base64::engine::general_purpose::STANDARD.decode(reply["png_base64"].as_str().unwrap()).unwrap();
        assert!(bytes.starts_with(b"\x89PNG"));
        image::load_from_memory_with_format(&bytes, image::ImageFormat::Png).unwrap().to_rgba8()
    }

    /// The whole window is kept as presented, and the reply names its window and layout.
    #[test]
    fn a_window_picture_keeps_every_pixel() {
        let reply = encode(&frame(), &capture(Rect::from_min_size(Pos2::ZERO, egui::vec2(4.0, 3.0)), None, 64)).unwrap();
        assert_eq!((reply["width"].as_u64(), reply["height"].as_u64(), reply["layout"].as_u64()), (Some(4), Some(3), Some(7)));
        assert!(reply["view"].is_null());
        let picture = decode(&reply);
        assert_eq!(picture.get_pixel(3, 2).0, [11, 0, 0, 255]);
    }

    /// A view is cropped from the frame, and its mapping is given in picture pixels.
    #[test]
    fn a_view_picture_is_cropped_with_its_mapping() {
        let mapping = ViewMapping { view: ViewId(5), origin: egui::pos2(2.0, 1.0), points_per_nm: 0.001, mirrored: true };
        let rect = Rect::from_min_max(egui::pos2(1.0, 1.0), egui::pos2(3.0, 3.0));
        let reply = encode(&frame(), &capture(rect, Some(mapping), 64)).unwrap();
        assert_eq!((reply["width"].as_u64(), reply["height"].as_u64()), (Some(2), Some(2)));
        assert_eq!(decode(&reply).get_pixel(0, 0).0, [5, 0, 0, 255], "row 1, column 1 of the frame");
        assert_eq!(reply["view"], json!({"id":5,"origin":{"x":1.0,"y":0.0},"nm_per_pixel":{"x":1000.0,"y":1000.0},"mirrored":true}));
    }

    /// A picture larger than `max_side` is scaled to fit, and the mapping follows the scaling.
    #[test]
    fn a_large_picture_is_scaled_to_its_bound() {
        let image = ColorImage::new([400, 200], vec![egui::Color32::WHITE; 80_000]);
        let mapping = ViewMapping { view: ViewId(1), origin: egui::pos2(200.0, 100.0), points_per_nm: 0.001, mirrored: false };
        let rect = Rect::from_min_size(Pos2::ZERO, egui::vec2(400.0, 200.0));
        let reply = encode(&image, &capture(rect, Some(mapping), 100)).unwrap();
        assert_eq!((reply["width"].as_u64(), reply["height"].as_u64()), (Some(100), Some(50)));
        assert_eq!(reply["view"]["origin"], json!({"x":50.0,"y":25.0}));
        assert_eq!(reply["view"]["nm_per_pixel"], json!({"x":4000.0,"y":4000.0}));
    }

    /// A display scale above one crops in physical pixels.
    #[test]
    fn a_scaled_display_crops_physical_pixels() {
        let image = ColorImage::new([8, 6], vec![egui::Color32::BLACK; 48]);
        let mut shot = capture(Rect::from_min_max(egui::pos2(1.0, 1.0), egui::pos2(3.0, 2.0)), None, 64);
        shot.scale = 2.0;
        let reply = encode(&image, &shot).unwrap();
        assert_eq!((reply["width"].as_u64(), reply["height"].as_u64()), (Some(4), Some(2)));
    }

    /// An area outside the frame is refused rather than encoded empty.
    #[test]
    fn an_empty_area_is_refused() {
        let rect = Rect::from_min_size(egui::pos2(10.0, 10.0), egui::vec2(4.0, 4.0));
        assert_eq!(encode(&frame(), &capture(rect, None, 64)).unwrap_err(), "The captured area is empty");
    }
}
