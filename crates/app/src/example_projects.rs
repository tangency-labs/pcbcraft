//! Example projects bundled into the app for Home (#600). Each is an original demo archive from
//! `examples/`, compiled in so it opens offline on desktop and in the browser. Opening one decodes
//! a fresh copy: the bundled bytes are never written, and the copy has no saved location.

use std::sync::Arc;

use pcbcraft_engine::{
    Project,
    persistence::{decode_packed, prepare_opened},
};

use crate::project_thumbnail::Thumbnail;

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
}

/// The stable IDs of [`EXAMPLES`], in Home order, for the window command's parameter schema.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
pub(crate) const IDS: &[&str] = &["sensor-node", "dual-led", "stm32-led-controller"];

/// The bundled examples in the order Home shows them.
pub(crate) static EXAMPLES: [Example; 3] = [
    Example {
        id: "sensor-node",
        title: "Sensor node",
        description: "ATtiny402 and TMP102 sensor on a routed two-layer board",
        bytes: include_bytes!("../../../examples/sensor-node.pc"),
    },
    Example {
        id: "dual-led",
        title: "Dual LED flasher",
        description: "Two-transistor LED flasher on a routed two-layer board",
        bytes: include_bytes!("../../../examples/dual-led.pc"),
    },
    Example {
        id: "stm32-led-controller",
        title: "STM32 LED Controller",
        description: "Three LEDs on a routed board with embedded 3D models",
        bytes: include_bytes!("../../../examples/stm32-led-controller.pc"),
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

/// Schematic previews for the example cards, prepared once per session. Desktop builds them on
/// the shared preview workers; the browser has no threads and builds one per frame instead.
#[derive(Debug)]
pub(crate) struct ExamplePreviews {
    #[cfg(not(target_arch = "wasm32"))]
    cache: pcbcraft_chrome::preview::PreviewCache<&'static str, Thumbnail>,
    #[cfg(target_arch = "wasm32")]
    ready: Vec<(&'static str, Option<Thumbnail>)>,
}

impl Default for ExamplePreviews {
    /// Room for every bundled example; nothing is decoded until Home is first drawn.
    fn default() -> Self {
        Self {
            #[cfg(not(target_arch = "wasm32"))]
            cache: pcbcraft_chrome::preview::PreviewCache::new(EXAMPLES.len()),
            #[cfg(target_arch = "wasm32")]
            ready: Vec::new(),
        }
    }
}

impl ExamplePreviews {
    /// Start or advance preview preparation without touching the open project. A preview that
    /// fails to build stays unavailable for the session.
    pub(crate) fn prepare(&mut self, ctx: &egui::Context) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            for example in &EXAMPLES {
                if !self.cache.contains(&example.id) {
                    self.cache.enqueue(example.id, move || example.decode().ok().and_then(|project| Thumbnail::new(&project)));
                }
            }
            self.cache.poll(ctx);
        }
        #[cfg(target_arch = "wasm32")]
        if let Some(example) = EXAMPLES.iter().find(|example| !self.ready.iter().any(|(id, _)| *id == example.id)) {
            let preview = example.decode().ok().and_then(|project| Thumbnail::new(&project));
            self.ready.push((example.id, preview));
            ctx.request_repaint();
        }
    }

    /// Borrow a ready preview, a terminal unavailable result (`Some(None)`), or `None` while the
    /// preview is still being prepared.
    pub(crate) fn preview(&self, id: &'static str) -> Option<Option<&Thumbnail>> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            self.cache.get(&id)
        }
        #[cfg(target_arch = "wasm32")]
        {
            self.ready.iter().find(|(ready, _)| *ready == id).map(|(_, preview)| preview.as_ref())
        }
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

    /// All bundled archives decode into a project with a schematic preview, and each decode is
    /// an independent copy of the same content.
    #[test]
    fn bundled_example_archives_open_with_previews() {
        for example in &EXAMPLES {
            let first = example.decode().unwrap();
            let second = example.decode().unwrap();
            assert!(!Arc::ptr_eq(&first, &second));
            crate::tests::assert_same_content(&first, &second);
            assert!(!first.symbols().is_empty(), "{}", example.id);
            let preview = Thumbnail::new(&first).unwrap_or_else(|| panic!("{} has no preview", example.id));
            assert!(!preview.is_empty());
        }
        assert_eq!(find("sensor-node").unwrap().decode().unwrap().name, "Sensor node · MCU and I²C");
        assert_eq!(find("stm32-led-controller").unwrap().decode().unwrap().name, "STM32 LED Controller");
        assert_eq!(find("dual-led").unwrap().decode().unwrap().name, "Dual LED · transistor flasher");
    }
}
