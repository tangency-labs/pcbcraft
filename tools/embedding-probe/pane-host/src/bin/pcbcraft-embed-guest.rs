use craft_embed::app::{AppEnv, EmbeddableApp};
use craft_embed::protocol::ToolSet;
use pcbcraft_app::PcbApp;

#[derive(Default)]
struct Editor {
    app: Option<PcbApp>,
    startup_error: Option<String>,
    diagnostic_connection: Option<std::path::PathBuf>,
}

impl EmbeddableApp for Editor {
    fn name(&self) -> &'static str {
        "PCBcraft"
    }

    fn tool_sets(&self) -> Vec<ToolSet> {
        Vec::new()
    }

    fn embedded_default(&self) -> Vec<String> {
        Vec::new()
    }

    /// Initialize against the offscreen egui context on the first pass, then drive the real
    /// editor through its existing windowless frame entry point.
    fn ui(&mut self, ui: &mut egui::Ui, _env: &mut AppEnv) {
        if self.app.is_none() && self.startup_error.is_none() {
            match PcbApp::embedded_example(ui.ctx()) {
                Ok(mut app) => {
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
            app.frame(ui);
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
        return Err("Launch the PCBcraft guest from the prepared MockCAD host.".into());
    }
    let diagnostic_connection = std::env::var_os("PCBCRAFT_EMBED_GUEST_CONNECTION").map(Into::into);
    craft_embed::app::run(Editor { diagnostic_connection, ..Editor::default() }, None)?;
    Ok(())
}
