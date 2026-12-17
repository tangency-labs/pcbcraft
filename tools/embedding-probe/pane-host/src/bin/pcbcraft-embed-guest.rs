use craft_embed::app::{AppEnv, EmbeddableApp};
use craft_embed::protocol::ToolSet;
use pcbcraft_app::PcbApp;

#[path = "../craftx_snapshot.rs"]
mod craftx_snapshot;

#[derive(Default)]
struct Editor {
    app: Option<PcbApp>,
    startup_error: Option<String>,
    diagnostic_connection: Option<std::path::PathBuf>,
    canvas_only: bool,
    exchange: Option<craftx_snapshot::Publisher>,
}

impl EmbeddableApp for Editor {
    fn name(&self) -> &'static str {
        "PCBcraft"
    }

    fn tool_sets(&self) -> Vec<ToolSet> {
        if !self.canvas_only {
            return Vec::new();
        }
        [
            ("board", "PCB Layout", "Edit the circuit board"),
            ("schematic", "Schematic", "Inspect the circuit schematic"),
            ("reference-dimension", "Dimension", "Add a reference dimension"),
            ("driving-dimension", "Driving Dimension", "Add a driving dimension"),
        ]
            .into_iter()
            .map(|(id, name, description)| ToolSet { id: id.into(), name: name.into(), description: description.into() })
            .collect()
    }

    fn embedded_default(&self) -> Vec<String> {
        Vec::new()
    }

    /// Initialize against the offscreen egui context on the first pass, then drive the real
    /// editor through its existing windowless frame entry point.
    fn ui(&mut self, ui: &mut egui::Ui, env: &mut AppEnv) {
        if self.app.is_none() && self.startup_error.is_none() {
            match PcbApp::embedded_example(ui.ctx()) {
                Ok(mut app) => {
                    if self.canvas_only {
                        app.use_embedded_canvas();
                    }
                    if let Some(path) = &self.diagnostic_connection {
                        app.set_startup_live_mcp(path.clone());
                    }
                    self.app = Some(app);
                }
                Err(error) => {
                    eprintln!("PCBcraft guest: {error}");
                    self.startup_error = Some(error);
                }
            }
        }
        if let Some(app) = self.app.as_mut() {
            if self.canvas_only {
                app.select_embedded_view(ui.ctx(), env.is_enabled("schematic"));
                for (tool, driving) in [("reference-dimension", false), ("driving-dimension", true)] {
                    if env.is_enabled(tool) {
                        app.start_embedded_dimension(driving);
                        env.set_enabled(tool, false);
                    }
                }
            }
            app.frame(ui);
            if let Some(exchange) = &mut self.exchange {
                exchange.poll(ui.ctx(), app.session());
            }
            if self.diagnostic_connection.is_some() {
                // OffscreenUi has no event-loop proxy for live control's cross-thread wakes.
                ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
            }
        } else if let Some(error) = &self.startup_error {
            ui.label(error);
        }
    }
}

/// Require a host-provided channel. The standalone PCBcraft launcher is unchanged.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    if !craft_embed::is_embedded() {
        return Err("Launch the PCBcraft guest from a prepared Craft Embed host.".into());
    }
    let diagnostic_connection = std::env::var_os("PCBCRAFT_EMBED_GUEST_CONNECTION").map(Into::into);
    let canvas_only = std::env::var_os("PCBCRAFT_EMBEDDED_CANVAS").is_some();
    let exchange = std::env::var_os("PCBCRAFT_CRAFTX_SNAPSHOT").map(craftx_snapshot::Publisher::new).transpose()?;
    craft_embed::app::run(Editor { diagnostic_connection, canvas_only, exchange, ..Editor::default() }, None)?;
    Ok(())
}
