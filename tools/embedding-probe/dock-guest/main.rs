//! PCBcraft Electronics canvas hosted through the desktop craft-dock protocol.
use craft_dock::{commands, eframe_guest, protocol::ToolSet, session::AppInfo};
use pcbcraft_app::PcbApp;
use serde_json::json;

#[path = "../pane-host/src/craftx_snapshot.rs"]
mod craftx_snapshot;

struct Editor {
    app: PcbApp,
    schematic: bool,
    diagnostics: bool,
    exchange: Option<craftx_snapshot::Publisher>,
}

const DIMENSIONS: [(&str, &str); 2] = [("pcb.dimension.reference", "Dimension"), ("pcb.dimension.driving", "Driving Dimension")];

impl Editor {
    /// Offer layout gestures only while the layout view owns the canvas.
    fn commands(&mut self, ctx: &egui::Context) {
        let enabled = if self.schematic { commands::Enabled::no("Select PCB Layout") } else { commands::Enabled::YES };
        let catalogue = DIMENSIONS
            .iter()
            .map(|&(name, title)| commands::CommandSpec {
                name: name.into(),
                title: title.into(),
                description: format!("Start the {title} tool"),
                params: json!({"type":"object","additionalProperties":false}),
                result: json!({"type":"null"}),
                effect: commands::Effect::Work,
                long: false,
                enabled: enabled.clone(),
            })
            .collect();
        commands::publish(ctx, catalogue);
        for run in commands::take_runs(ctx) {
            let result = if !DIMENSIONS.iter().any(|&(name, _)| run.command == name) {
                Err(commands::unknown(&run.command))
            } else if !commands::admit_run(ctx, &run, &enabled) {
                continue;
            } else if run.params != json!({}) {
                Err(commands::failed("Dimension tools take no arguments"))
            } else {
                self.app.start_embedded_dimension(run.command == DIMENSIONS[1].0);
                Ok(serde_json::Value::Null)
            };
            commands::answer(ctx, run.req, result);
        }
    }
}

impl eframe::App for Editor {
    /// Keep PCBcraft's session and the exchange publisher alive across tool-set changes.
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        if let Some(sets) = craft_dock::tool_sets::take_requested(ui.ctx()) {
            self.schematic = sets.iter().any(|id| id == "schematic");
        }
        self.app.select_embedded_view(ui.ctx(), self.schematic);
        self.commands(ui.ctx());
        self.app.frame(ui);
        if let Some(exchange) = &mut self.exchange {
            exchange.poll(ui.ctx(), self.app.session());
        }
        if self.diagnostics {
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
        }
    }
}

/// Only a host can start this isolated sample. The desktop executable stays independent.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    if !craft_dock::is_docked() {
        return Err("Launch PCBcraft through the SolidCraft docking preview.".into());
    }
    let tools = [("board", "PCB Layout"), ("schematic", "Schematic")]
        .into_iter()
        .map(|(id, name)| ToolSet { id: id.into(), name: name.into(), description: format!("Show {name}") })
        .collect();
    let options = eframe_guest::Options { commands: true, undock: true, ..Default::default() };
    eframe_guest::run(
        &AppInfo::new("PCBcraft", env!("CARGO_PKG_VERSION")),
        tools,
        options,
        Box::new(|cc| {
            let mut app = PcbApp::embedded_example(&cc.egui_ctx)?;
            app.use_embedded_canvas();
            let connection = std::env::var_os("PCBCRAFT_EMBED_GUEST_CONNECTION");
            let diagnostics = connection.is_some();
            if let Some(path) = connection {
                app.set_startup_live_mcp(path.into());
            }
            let exchange = std::env::var_os("PCBCRAFT_CRAFTX_SNAPSHOT").map(craftx_snapshot::Publisher::new).transpose()?;
            Ok(Box::new(Editor { app, schematic: false, diagnostics, exchange }))
        }),
    )?;
    Ok(())
}
