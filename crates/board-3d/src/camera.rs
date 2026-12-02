//! The orthographic camera of the 3D board view and its named views.
//!
//! Everything is in the shared board/1 frame (`docs/design/geometry-kernel.md`): +X along board X, +Y
//! along board −Y, +Z away from the top side, and nanometres. A camera is view state only; it
//! never belongs to the project, its history or a saved file.

use pcbcraft_geometry::BoundingBox;

/// Degrees the camera turns per pointer pixel while orbiting.
pub const ORBIT_DEGREES_PER_PIXEL: f64 = 0.5;
/// The closest zoom: one nanometre per pixel.
pub const MIN_NM_PER_PIXEL: f64 = 1.0;
/// The farthest interactive zoom when the fitted view is closer: ten millimetres per pixel.
pub const MAX_NM_PER_PIXEL: f64 = 10_000_000.0;
/// The share of the viewport a fitted board fills along its tighter axis.
const FIT_FILL: f64 = 0.9;

/// A fixed viewing direction, chosen by name or by its key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NamedView {
    /// Looking down on the top side, board X to the right.
    Top,
    /// Looking up at the bottom side, turned over about the board's Y axis, so board X runs to
    /// the left as it does in the 2D flipped view.
    Bottom,
    /// From the board's lower edge in the 2D view (−Y in board/1), top side up.
    Front,
    /// From the board's upper edge in the 2D view (+Y in board/1), top side up.
    Back,
    /// From the board's left edge (−X), top side up.
    Left,
    /// From the board's right edge (+X), top side up.
    Right,
    /// From the front, right and above, at equal angles to all three axes.
    Iso,
}

impl NamedView {
    /// Every named view, in key order.
    pub const ALL: [NamedView; 7] = [Self::Top, Self::Bottom, Self::Front, Self::Back, Self::Left, Self::Right, Self::Iso];

    /// The stable lower-case name used by commands, file names and the CLI.
    pub const fn name(self) -> &'static str {
        match self {
            Self::Top => "top",
            Self::Bottom => "bottom",
            Self::Front => "front",
            Self::Back => "back",
            Self::Left => "left",
            Self::Right => "right",
            Self::Iso => "iso",
        }
    }

    /// The view with this stable name, or `None` for any other text.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|view| view.name() == name)
    }

    /// The library's character identifier for this view: 1 to 6 for the six sides, 0 for iso.
    pub const fn key(self) -> char {
        match self {
            Self::Top => '1',
            Self::Bottom => '2',
            Self::Front => '3',
            Self::Back => '4',
            Self::Left => '5',
            Self::Right => '6',
            Self::Iso => '0',
        }
    }

    /// The view this key selects, or `None` for any other key.
    pub fn from_key(key: char) -> Option<Self> {
        Self::ALL.into_iter().find(|view| view.key() == key)
    }

    /// The screen-right and screen-up directions, exact so that named snapshots are repeatable.
    fn basis(self) -> ([f64; 3], [f64; 3]) {
        let s2 = std::f64::consts::FRAC_1_SQRT_2;
        let s6 = 1.0 / 6f64.sqrt();
        match self {
            Self::Top => ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
            Self::Bottom => ([-1.0, 0.0, 0.0], [0.0, 1.0, 0.0]),
            Self::Front => ([1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
            Self::Back => ([-1.0, 0.0, 0.0], [0.0, 0.0, 1.0]),
            Self::Left => ([0.0, -1.0, 0.0], [0.0, 0.0, 1.0]),
            Self::Right => ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0]),
            Self::Iso => ([s2, s2, 0.0], [-s6, s6, 2.0 * s6]),
        }
    }
}

/// An orthographic camera: a horizontal screen-right axis, a screen-up axis, the board point at
/// the viewport centre and the zoom. The right axis always stays horizontal, so orbiting turns
/// the board like a turntable and the top side never rolls.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    right: [f64; 3],
    up: [f64; 3],
    target_nm: [f64; 3],
    nm_per_px: f64,
}

impl Camera {
    /// A named view of `bounds`, fitted to a viewport of `size` pixels with a small margin.
    /// A zero-sized viewport is treated as one pixel wide and high.
    pub fn named(view: NamedView, bounds: &BoundingBox, size: [u32; 2]) -> Self {
        let (right, up) = view.basis();
        let mut camera = Self { right, up, target_nm: [0.0; 3], nm_per_px: 1.0 };
        camera.fit(bounds, size);
        camera
    }

    /// Keep the direction and frame `bounds`: centre it and choose the zoom at which its
    /// projected extent fills 90% of the viewport along the tighter axis, never closer than
    /// [`MIN_NM_PER_PIXEL`].
    pub fn fit(&mut self, bounds: &BoundingBox, size: [u32; 2]) {
        let (min, max) = (bounds.min_nm.map(|v| v as f64), bounds.max_nm.map(|v| v as f64));
        self.target_nm = [0, 1, 2].map(|i| (min[i] + max[i]) / 2.0);
        let (mut width, mut height) = (0f64, 0f64);
        for corner in 0..8 {
            let point = [0, 1, 2].map(|i| if corner & (1 << i) == 0 { min[i] } else { max[i] });
            let offset = sub(point, self.target_nm);
            width = width.max(2.0 * dot(offset, self.right).abs());
            height = height.max(2.0 * dot(offset, self.up).abs());
        }
        let [w, h] = size.map(|side| f64::from(side.max(1)) * FIT_FILL);
        let fitted = (width / w).max(height / h);
        self.nm_per_px = if fitted.is_finite() { fitted.max(MIN_NM_PER_PIXEL) } else { MIN_NM_PER_PIXEL };
    }

    /// The named view this camera looks along exactly, if any. Orbiting usually leaves none.
    pub fn named_view(&self) -> Option<NamedView> {
        NamedView::ALL.into_iter().find(|view| view.basis() == (self.right, self.up))
    }

    /// The unit direction from the board towards the viewer.
    pub fn toward_viewer(&self) -> [f64; 3] {
        cross(self.right, self.up)
    }

    /// The unit screen-right direction in board/1.
    pub fn right(&self) -> [f64; 3] {
        self.right
    }

    /// The unit screen-up direction in board/1.
    pub fn up(&self) -> [f64; 3] {
        self.up
    }

    /// The board/1 point at the viewport centre, in nanometres.
    pub fn target_nm(&self) -> [f64; 3] {
        self.target_nm
    }

    /// Nanometres per viewport pixel.
    pub fn nm_per_px(&self) -> f64 {
        self.nm_per_px
    }

    /// The pixel position of a board/1 point (x right, y down, from the viewport's top-left
    /// corner) and its depth in nanometres towards the viewer from the target plane.
    pub fn project(&self, point_nm: [f64; 3], size: [u32; 2]) -> [f64; 3] {
        let offset = sub(point_nm, self.target_nm);
        let [w, h] = size.map(f64::from);
        [w / 2.0 + dot(offset, self.right) / self.nm_per_px, h / 2.0 - dot(offset, self.up) / self.nm_per_px, dot(offset, self.toward_viewer())]
    }

    /// Turn about the target by a pointer drag of `delta` pixels: horizontal drags turn about
    /// board Z, vertical drags tilt between looking straight down and straight up. A stationary
    /// pointer or a non-finite component leaves the camera unchanged.
    pub fn orbit(&mut self, delta: [f64; 2]) {
        if delta == [0.0, 0.0] || !delta[0].is_finite() || !delta[1].is_finite() {
            return;
        }
        let toward = self.toward_viewer();
        let horizontal = toward[0].hypot(toward[1]);
        let elevation = toward[2].atan2(horizontal);
        let yaw = -delta[0] * ORBIT_DEGREES_PER_PIXEL.to_radians();
        let (sin, cos) = yaw.sin_cos();
        let right = [self.right[0] * cos - self.right[1] * sin, self.right[0] * sin + self.right[1] * cos, 0.0];
        let right = normalize(right).unwrap_or(self.right);
        let half_turn = std::f64::consts::FRAC_PI_2;
        let elevation = (elevation + delta[1] * ORBIT_DEGREES_PER_PIXEL.to_radians()).clamp(-half_turn, half_turn);
        // The viewer lies in the vertical plane through the target that is normal to `right`.
        let level = cross(right, [0.0, 0.0, 1.0]);
        let toward = add(scale(level, elevation.cos()), scale([0.0, 0.0, 1.0], elevation.sin()));
        self.right = right;
        self.up = normalize(cross(toward, right)).unwrap_or(self.up);
    }

    /// Move the view so that the board follows a pointer drag of `delta` pixels. A drag with a
    /// non-finite component does nothing.
    pub fn pan(&mut self, delta: [f64; 2]) {
        if !(delta[0].is_finite() && delta[1].is_finite()) {
            return;
        }
        let shift = add(scale(self.right, -delta[0] * self.nm_per_px), scale(self.up, delta[1] * self.nm_per_px));
        let target = add(self.target_nm, shift);
        if target.iter().all(|v| v.is_finite()) {
            self.target_nm = target;
        }
    }

    /// Zoom by `factor` (above 1 zooms in) keeping the board point under the pixel `about`
    /// fixed, between [`MIN_NM_PER_PIXEL`] and at least [`MAX_NM_PER_PIXEL`] (never snapping
    /// inward when already fitted farther out). A factor that is not positive and finite, or a
    /// non-finite `about` pixel, does nothing.
    pub fn zoom(&mut self, factor: f64, about: [f64; 2], size: [u32; 2]) {
        if !(factor.is_finite() && factor > 0.0 && about[0].is_finite() && about[1].is_finite()) {
            return;
        }
        let max_scale = MAX_NM_PER_PIXEL.max(self.nm_per_px);
        let next = (self.nm_per_px / factor).clamp(MIN_NM_PER_PIXEL, max_scale);
        let [w, h] = size.map(f64::from);
        let offset = add(scale(self.right, (about[0] - w / 2.0) * self.nm_per_px), scale(self.up, -(about[1] - h / 2.0) * self.nm_per_px));
        let target = add(self.target_nm, scale(offset, 1.0 - next / self.nm_per_px));
        if target.iter().all(|v| v.is_finite()) {
            self.target_nm = target;
            self.nm_per_px = next;
        }
    }
}

pub(crate) fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

pub(crate) fn add(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] + b[0], a[1] + b[1], a[2] + b[2]]
}

pub(crate) fn scale(a: [f64; 3], s: f64) -> [f64; 3] {
    a.map(|v| v * s)
}

pub(crate) fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(crate) fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

/// The unit vector along `a`, or `None` for a zero or non-finite vector.
pub(crate) fn normalize(a: [f64; 3]) -> Option<[f64; 3]> {
    let length = dot(a, a).sqrt();
    (length.is_finite() && length > 0.0).then(|| scale(a, 1.0 / length))
}
