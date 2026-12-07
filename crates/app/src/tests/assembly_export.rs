//! Base BOM and placement export from the Analyze > Reports group of both design workspaces.
use super::{board_views::board_harness, *};
use pcbcraft_engine::{
    EXPORT_ASSEMBLY,
    board::fabrication::{Archive, Output},
    persistence::encode_documents,
};

/// Run an engine or UI command through the live editor dispatcher, as the MCP endpoint does.
fn command(h: &mut Harness<'_, PcbApp>, id: &str, params: Value) -> Result<Value, String> {
    let ctx = h.ctx.clone();
    let answer = pcbcraft_mcp::live::call_editor(
        &mut crate::live_control::LiveEditor { app: h.state_mut(), ctx: &ctx },
        &json!({"method":"engine.execute","params":{"command":id,"params":params}}),
    );
    let live = h.state().live_control.as_ref().unwrap();
    let owner = live.automation_owner(false, live.current());
    h.state_mut().automation.authorize(owner);
    answer.map_err(|error| error.to_string())
}

/// Click a named control through live UI automation and wait until the input retires.
fn live_click(h: &mut Harness<'_, PcbApp>, handle: &str) {
    command(h, "ui.click", json!({"window":0,"target":{"handle":handle}})).unwrap();
    let ctx = h.ctx.clone();
    for _ in 0..32 {
        let mut raw = std::mem::take(h.input_mut());
        h.state_mut().automation_input(&ctx, &mut raw);
        *h.input_mut() = raw;
        h.step();
        let status = command(h, "ui.inspect", Value::Null).unwrap();
        if status["operation"]["state"] != "pending" {
            assert_eq!(status["operation"]["state"], "completed", "{status}");
            h.run();
            return;
        }
    }
    panic!("Input did not retire: {handle}");
}

/// The captured ZIP and its suggested name.
fn captured(h: &Harness<'_, PcbApp>) -> (String, Archive) {
    h.state().fabrication_exports.captured.clone().expect("an archive was handed to the save worker")
}

/// The live MCP export's files, packed the way the engine packs every output ZIP.
fn mcp_archive(h: &mut Harness<'_, PcbApp>) -> Archive {
    let result = command(h, EXPORT_ASSEMBLY, json!({})).unwrap();
    let files: Vec<Output> = result["assembly"]["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|file| Output { name: file["name"].as_str().unwrap().into(), contents: file["contents"].as_str().unwrap().into() })
        .collect();
    assert_eq!(files.len(), 3);
    Archive::new(&files).unwrap()
}

/// The PCB fixture with live control running, as an MCP client sees it.
fn live_harness<'a>() -> Harness<'a, PcbApp> {
    let mut h = board_harness();
    let ctx = h.ctx.clone();
    h.state_mut().live_control = Some(crate::live_control::LiveControl::start(&ctx).unwrap());
    h.state_mut().automation.observing = true;
    h.run();
    h
}

/// BOM in Analyze > Reports saves one ZIP of the Base BOM and placement files from both the
/// schematic and the PCB workspace. It holds the same files live MCP returns, edits nothing, and
/// leaves the last fabrication export alone.
#[test]
fn bom_exports_the_same_files_from_both_workspaces_and_mcp() {
    let mut h = live_harness();
    let before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let revision = h.state().session.revision();
    let expected = mcp_archive(&mut h);

    click_tab(&mut h, "Analyze");
    let handles = command(&mut h, "ui.handles", json!({"window":0,"prefix":"toolbar:Reports:"})).unwrap();
    assert!(handles["handles"].as_array().unwrap().iter().any(|item| item["name"] == "toolbar:Reports:BOM" && item["enabled"] == true), "{handles}");
    live_click(&mut h, "toolbar:Reports:BOM");
    assert_eq!(h.state().message, None);
    let (name, archive) = captured(&h);
    assert!(name.ends_with("-assembly.zip"), "{name}");
    assert_eq!(archive, expected);
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Saved(name.clone().into()))).unwrap();
    h.run();
    assert!(!h.state().fabrication_exports.busy());
    assert!(h.query_by_label("Saved BOM and placement ZIP").is_some());
    assert_eq!(h.state().fabrication_exports.latest(&h.state().session), None, "only fabrication saves feed Manufacturing");

    click(&mut h, "Choose workspace");
    click(&mut h, "PCB Layout");
    click_tab(&mut h, "Analyze");
    live_click(&mut h, "toolbar:Reports:BOM");
    assert_eq!(captured(&h).1, expected);
    h.state_mut().fabrication_exports.complete_captured(Ok(crate::board_outputs::Outcome::Cancelled)).unwrap();
    h.run();
    assert!(h.state().file_notice.is_none() && h.state().message.is_none(), "cancellation is quiet");
    assert_eq!(h.state().session.revision(), revision);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), before, "exporting edits nothing");
}

/// Run an authored command at the current revision and require it to succeed.
fn edit(h: &mut Harness<'_, PcbApp>, command: &str, mut params: Value) {
    params["expected_revision"] = json!(h.state().session.revision());
    h.state_mut().run(command, &params);
    assert!(h.state().message.is_none(), "{:?}", h.state().message);
    h.run();
}

/// A board that does not match the schematic shows the engine's refusal and starts no save.
#[test]
fn bom_refusal_is_shown_without_a_save() {
    let mut h = board_harness();
    edit(&mut h, pcbcraft_engine::INITIALIZE_UPDATE_BASELINE, json!({}));
    let component = h.state().session.project().unwrap().symbols()[0].component_id();
    let package = h.state().session.project().unwrap().footprint_catalog().into_iter().find(|definition| definition.id == "resistor-0402").unwrap();
    edit(
        &mut h,
        pcbcraft_engine::ASSIGN_FOOTPRINT,
        json!({"component":component,"library":package.library,"definition":package.id,"definition_revision":package.revision,"mapping":{"1":"1","2":"2"}}),
    );
    click_tab(&mut h, "Analyze");
    click(&mut h, crate::assembly_export::BOM_DESCRIPTION);
    assert!(h.state().fabrication_exports.captured.is_none());
    assert!(h.state().message.as_deref().is_some_and(|message| message.contains("Update PCB")), "{:?}", h.state().message);
}
