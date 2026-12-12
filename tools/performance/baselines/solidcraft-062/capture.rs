//! Temporary release-migration visual check, retained with its captures outside the checkout.
use egui_kittest::{Harness, kittest::Queryable};
use pcbcraft_chrome::{
    self as chrome,
    workspace::{self, RibbonTool, ToolIcon, Workspaces},
};

/// Render File and overflow control specimens in each built-in theme.
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let output = std::path::PathBuf::from(std::env::args().nth(1).ok_or("capture directory required")?);
    std::fs::create_dir_all(&output)?;
    for (dark, name) in [(true, "dark"), (false, "light")] {
        let mut installed = false;
        let mut tab = 0;
        let mut h = Harness::builder().with_size(egui::vec2(720., 520.)).build_ui(|ui| {
            if !installed {
                chrome::install(ui.ctx());
                chrome::theme::apply(ui.ctx(), dark);
                installed = true;
            }
            chrome::automation::begin(ui.ctx(), true);
            egui::Panel::top("file").show(ui, |ui| {
                chrome::menu::file(ui, |ui| {
                    chrome::MenuItem::new("Open Project").shortcut("Ctrl+O").show(ui);
                    chrome::MenuItem::new("Save").shortcut("Ctrl+S").show(ui);
                    chrome::menu::separator(ui);
                    chrome::MenuItem::new("Close Project").show(ui);
                });
            });
            egui::Panel::top("ribbon").exact_size(180.0).show(ui, |ui| {
                workspace::ribbon(
                    ui,
                    "PCB Layout",
                    &["Layout"],
                    &mut tab,
                    Workspaces { entries: &[], footer: "", native_windows: false, search: None },
                    &[],
                    |ui, _| {
                        for title in ["Place", "Route", "Board", "Modify", "Clipboard", "Display", "Analysis", "Outputs"] {
                            workspace::ribbon_group(
                                ui,
                                title,
                                &[
                                    RibbonTool {
                                        icon: ToolIcon::Line,
                                        label: "Track",
                                        description: "Place track",
                                        shortcut: "X",
                                        enabled: true,
                                        active: false,
                                        menu_check: None,
                                    },
                                    RibbonTool {
                                        icon: ToolIcon::Settings,
                                        label: "Settings",
                                        description: "Settings",
                                        shortcut: "",
                                        enabled: false,
                                        active: false,
                                        menu_check: None,
                                    },
                                ],
                            );
                        }
                    },
                );
            });
            egui::CentralPanel::default().show(ui, |ui| {
                ui.label("Release migration menu check");
            });
        });
        h.run_steps(4);
        h.get_by_label("File").click();
        h.run_steps(3);
        h.render()?.save(output.join(format!("file-{name}.png")))?;
        h.key_press(egui::Key::Escape);
        h.run_steps(3);
        let at = h.get_by_label("»").rect().center();
        click(&mut h, at);
        h.run_steps(3);
        h.render()?.save(output.join(format!("more-{name}.png")))?;
        let at = h.get_by_label("Outputs").rect().center();
        click(&mut h, at);
        h.run_steps(3);
        h.render()?.save(output.join(format!("overflow-{name}.png")))?;
    }
    Ok(())
}

/// Drive a physical press and release through separate frames for the diagnostic.
fn click(h: &mut Harness<'_>, at: egui::Pos2) {
    h.event(egui::Event::PointerMoved(at));
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: true, modifiers: egui::Modifiers::NONE });
    h.run_steps(1);
    h.event(egui::Event::PointerButton { pos: at, button: egui::PointerButton::Primary, pressed: false, modifiers: egui::Modifiers::NONE });
    h.run_steps(1);
}
