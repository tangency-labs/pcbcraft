//! Example projects bundled into the app for Home (#600). Each is an original demo archive from
//! `examples/`, compiled in so it opens offline on desktop and in the browser. Opening one decodes
//! a fresh copy: the bundled bytes are never written, and the copy has no saved location.

use std::sync::Arc;

use pcbcraft_engine::{
    Project,
    persistence::{decode_packed, prepare_opened},
};

/// One bundled example: a stable ID for commands and named targets, what Home shows, and the
/// packed project archive.
#[derive(Debug)]
pub(crate) struct Example {
    /// Stable identifier used by `file.open_example` and the `home:example:<id>` target. Never a
    /// display name or list position.
    pub(crate) id: &'static str,
    pub(crate) title: &'static str,
    /// One line saying what the example demonstrates.
    pub(crate) description: &'static str,
    bytes: &'static [u8],
    preview: &'static [u8],
}

/// Fixed header and rail geometry for the desktop docking experiment. Independent of Home's examples.
#[cfg(all(feature = "experimental-host-pane", not(target_arch = "wasm32")))]
pub(crate) static DOCK_SAMPLE: Example = Example {
    id: "dock-sensor-node",
    title: "Sensor node",
    description: "Header placement and routing preview",
    bytes: include_bytes!("../../../tools/embedding-probe/dock-preview/sensor-node.pc"),
    preview: &[],
};

/// The stable IDs of [`EXAMPLES`], in Home order, for the window command's parameter schema.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) const IDS: &[&str] = &["sensor-node", "dual-led", "stm32-led-controller"];

/// The bundled examples in the order Home shows them.
pub(crate) static EXAMPLES: [Example; 3] = [
    Example {
        id: "sensor-node",
        title: "Sensor node",
        description: "USB-C, STM32G0 and a BME280 environmental sensor",
        bytes: include_bytes!("../../../examples/sensor-node.pc"),
        preview: include_bytes!("../../../examples/previews/sensor-node.png"),
    },
    Example {
        id: "dual-led",
        title: "Dual LED flasher",
        description: "Two-transistor LED flasher on a routed two-layer board",
        bytes: include_bytes!("../../../examples/dual-led.pc"),
        preview: include_bytes!("../../../examples/previews/dual-led.png"),
    },
    Example {
        id: "stm32-led-controller",
        title: "STM32 LED Controller",
        description: "Three LEDs on a routed board with embedded 3D models",
        bytes: include_bytes!("../../../examples/stm32-led-controller.pc"),
        preview: include_bytes!("../../../examples/previews/stm32-led-controller.png"),
    },
];

/// Offer an optional user copy after opening a clean bundled example.
/// Save (desktop) or Download (browser) keeps the copy separately.
pub(crate) fn notice() -> &'static str {
    if crate::IN_BROWSER { "Example opened · Download to keep a copy" } else { "Example opened · Save to keep a copy" }
}

/// Find a bundled example by its stable ID.
pub(crate) fn find(id: &str) -> Option<&'static Example> {
    EXAMPLES.iter().find(|example| example.id == id)
}

impl Example {
    /// The name of the automation target for this example's Home card.
    pub(crate) fn target(&self) -> String {
        format!("home:example:{}", self.id)
    }

    /// Decode a fresh, validated copy of the bundled archive, prepared for editing as an opened
    /// file is (bundled library addresses migrated, paper added to sheets without it). Each call
    /// returns an independent project, so edits to an earlier copy never reach a later one.
    ///
    /// # Errors
    ///
    /// The archive decoder's or migration's message, which would mean the bundled file is broken.
    pub(crate) fn decode(&self) -> Result<Arc<Project>, String> {
        let packed = decode_packed(self.bytes).map_err(|error| format!("Could not open the {} example: {error}", self.title))?;
        prepare_opened(packed.project).map_err(|error| format!("Could not open the {} example: {error}", self.title))
    }
}

/// Only decode the small, pre-rendered PNGs on Home. Opening a project is the first
/// time the browser or desktop needs to unpack its embedded models.
#[derive(Default)]
pub(crate) struct ExamplePreviews(Vec<Option<egui::TextureHandle>>);

impl std::fmt::Debug for ExamplePreviews {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("ExamplePreviews").field(&self.0.len()).finish()
    }
}

impl ExamplePreviews {
    /// Upload the bundled images once, leaving a missing card image unavailable.
    pub(crate) fn prepare(&mut self, ctx: &egui::Context) {
        if self.0.is_empty() {
            self.0.extend(EXAMPLES.iter().map(|example| {
                let pixels = example.preview_image()?;
                Some(ctx.load_texture(example.id, pixels, egui::TextureOptions::LINEAR))
            }));
        }
    }

    pub(crate) fn preview(&self, index: usize) -> Option<&egui::TextureHandle> {
        self.0.get(index)?.as_ref()
    }
}

impl Example {
    /// Decode the bundled render independently of the editable project archive.
    fn preview_image(&self) -> Option<egui::ColorImage> {
        let image = image::load_from_memory_with_format(self.preview, image::ImageFormat::Png).ok()?.into_rgba8();
        Some(egui::ColorImage::from_rgba_unmultiplied([image.width() as usize, image.height() as usize], &image))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Home and the window command agree on the IDs, which are unique, stable and not titles.
    #[test]
    fn bundled_examples_have_stable_unique_ids() {
        let ids: Vec<_> = EXAMPLES.iter().map(|example| example.id).collect();
        assert_eq!(ids, IDS);
        assert_eq!(IDS, ["sensor-node", "dual-led", "stm32-led-controller"]);
        for example in &EXAMPLES {
            assert_eq!(find(example.id).map(|found| found.title), Some(example.title));
            assert_ne!(example.id, example.title);
            assert!(!example.description.is_empty() && !example.description.contains('\n'));
            assert_eq!(example.target(), format!("home:example:{}", example.id));
        }
        assert!(find("Sensor node").is_none());
        assert!(find("0").is_none());
    }

    /// All bundled archives decode into a project with a Home preview, and each decode is
    /// an independent copy of the same content.
    #[test]
    fn bundled_example_archives_open_with_previews() {
        for example in &EXAMPLES {
            let first = example.decode().unwrap();
            let second = example.decode().unwrap();
            assert!(!Arc::ptr_eq(&first, &second));
            crate::tests::assert_same_content(&first, &second);
            assert!(!first.symbols().is_empty(), "{}", example.id);
            assert_eq!(example.preview_image().unwrap().size, [384, 216]);
            assert!(decode_packed(example.bytes).unwrap().deflated);
            let preview = crate::project_thumbnail::Thumbnail::new(&first).unwrap_or_else(|| panic!("{} has no preview", example.id));
            assert!(!preview.is_empty());
        }
        assert_eq!(find("sensor-node").unwrap().decode().unwrap().name, "Sensor node · MCU and I²C");
        assert_eq!(find("stm32-led-controller").unwrap().decode().unwrap().name, "STM32 LED Controller");
        assert_eq!(find("dual-led").unwrap().decode().unwrap().name, "Dual LED · transistor flasher");
    }
}
