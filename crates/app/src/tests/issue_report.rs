//! #324: every reporting entry point opens one local report draft instead of a blank GitHub form.

use super::*;
use crate::issue_report::{COPIED, OPENED, TOO_LONG};
use egui::accesskit::Role;
use pcbcraft_chrome::workspace::Placement;

/// Browser tabs the last frame asked to open.
fn opened(h: &Harness<'_, PcbApp>) -> Vec<String> {
    h.output()
        .platform_output
        .commands
        .iter()
        .filter_map(|command| match command {
            egui::OutputCommand::OpenUrl(url) => Some(url.url.clone()),
            _ => None,
        })
        .collect()
}

/// Text the last frame put on the clipboard.
fn copied(h: &Harness<'_, PcbApp>) -> Vec<String> {
    h.output()
        .platform_output
        .commands
        .iter()
        .filter_map(|command| match command {
            egui::OutputCommand::CopyText(text) => Some(text.clone()),
            _ => None,
        })
        .collect()
}

/// Click `label` and collect the browser tabs and clipboard text of the next few frames.
fn click_and_collect(h: &mut Harness<'_, PcbApp>, label: &str) -> (Vec<String>, Vec<String>) {
    h.get_by_label(label).scroll_to_me();
    h.run();
    h.get_by_label(label).click();
    let (mut urls, mut texts) = (Vec::new(), Vec::new());
    for _ in 0..4 {
        h.step();
        urls.extend(opened(h));
        texts.extend(copied(h));
    }
    h.run();
    (urls, texts)
}

/// The complete formatted report the form offers for manual copying, if shown.
fn full_report(h: &Harness<'_, PcbApp>) -> Option<String> {
    h.query_by_role_and_label(Role::MultilineTextInput, "Full report").map(|node| node.value().unwrap_or_default())
}

/// Type into the labelled multiline answer.
fn answer(h: &mut Harness<'_, PcbApp>, label: &str, text: &str) {
    h.get_by_role_and_label(Role::MultilineTextInput, label).focus();
    h.run();
    h.get_by_role_and_label(Role::MultilineTextInput, label).type_text(text);
    h.run();
}

/// The draft's editable technical details, which only the report form has.
fn details(h: &Harness<'_, PcbApp>) -> String {
    h.get_by_role_and_label(Role::MultilineTextInput, "Technical details").value().unwrap_or_default()
}

/// Help → Report an Issue, the app bar's Report a bug and About's report action open the same
/// local draft with reviewable technical details. None of them opens a browser tab by itself.
#[test]
fn every_report_entry_point_opens_the_local_draft() {
    let mut h = harness();
    click(&mut h, "Help");
    assert_eq!(click_and_collect(&mut h, "Report an Issue…").0, Vec::<String>::new());
    assert!(details(&h).contains(&format!("PCBCraft {}", display_version())), "{}", details(&h));
    assert!(details(&h).contains("Screen: Schematic"), "{}", details(&h));
    click(&mut h, "Close");
    assert!(h.query_by_label("Continue on GitHub").is_none());

    new_project(&mut h);
    // Status messages can name files, projects, nets or parts; none of them reaches the details.
    h.state_mut().message = Some("Could not open /home/demo-user/demo-secret-board: permission denied".into());
    assert_eq!(click_and_collect(&mut h, "Report a bug").0, Vec::<String>::new());
    assert!(details(&h).contains("Project: open"), "{}", details(&h));
    assert!(!details(&h).contains("demo-secret-board") && !details(&h).contains("/home/"), "{}", details(&h));
    click(&mut h, "Close");

    choose(&mut h, "Help", "About PCBCraft");
    assert_eq!(click_and_collect(&mut h, "Report an Issue…").0, Vec::<String>::new());
    h.get_by_label("Continue on GitHub");
}

/// Copy works for an incomplete draft. Continue on GitHub waits for a description, then opens
/// the prefilled form with the reviewed answers. Neither changes the open project or its revision.
#[test]
fn the_draft_copies_and_hands_off_without_touching_the_project() {
    let mut h = harness();
    new_project(&mut h);
    let revision = h.state().session().revision();
    let encode = |h: &Harness<'_, PcbApp>| pcbcraft_engine::persistence::encode_documents(h.state().session().snapshot().unwrap()).unwrap();
    let saved = encode(&h);
    choose(&mut h, "Help", "Report an Issue…");

    let (urls, text) = click_and_collect(&mut h, "Copy report");
    assert!(urls.is_empty(), "{urls:?}");
    assert_eq!(text.len(), 1, "{text:?}");
    assert!(text[0].starts_with("Bug report\n\n## What happened\n"), "{}", text[0]);
    assert!(text[0].contains(&format!("PCBCraft {}", display_version())), "{}", text[0]);
    assert!(h.get_by_label("Continue on GitHub").accesskit_node().is_disabled());

    answer(&mut h, "What happened", "Ω wire & label");
    let (urls, text) = click_and_collect(&mut h, "Continue on GitHub");
    assert_eq!(urls.len(), 1, "{urls:?}");
    assert!(urls[0].starts_with("https://github.com/tangency-labs/pcbcraft/issues/new?title=%CE%A9%20wire%20%26%20label&body="), "{}", urls[0]);
    assert!(urls[0].contains("%23%23%20What%20happened%0A%0A%CE%A9%20wire%20%26%20label"), "{}", urls[0]);
    assert!(text.is_empty(), "a report that fits the link is not copied again");
    h.get_by_label(OPENED);

    click(&mut h, "Close");
    assert_eq!(h.state().session().revision(), revision);
    assert_eq!(encode(&h), saved);
}

/// The app cannot see whether the host opened the tab or wrote the clipboard, so the notices say
/// only what was asked. After either action the complete report stays in the form for manual
/// copying, and the draft stays open for a retry, including when a long report only fits the
/// clipboard.
#[test]
fn the_handoff_claims_only_what_it_asked_and_keeps_the_full_report() {
    let mut h = harness();
    choose(&mut h, "Help", "Report an Issue…");
    assert_eq!(full_report(&h), None, "the full report appears once the user hands the draft off");
    answer(&mut h, "What happened", "Wire ends jump");
    let (_, text) = click_and_collect(&mut h, "Copy report");
    h.get_by_label(COPIED);
    assert_eq!(full_report(&h).as_deref(), Some(text[0].as_str()));

    let (urls, _) = click_and_collect(&mut h, "Continue on GitHub");
    assert_eq!(urls.len(), 1, "{urls:?}");
    h.get_by_label(OPENED);
    assert_eq!(full_report(&h).as_deref(), Some(text[0].as_str()));
    h.get_by_label("Continue on GitHub");

    answer(&mut h, "Steps to reproduce (optional)", &"é".repeat(3000));
    let (urls, copied) = click_and_collect(&mut h, "Continue on GitHub");
    assert_eq!(urls, vec!["https://github.com/tangency-labs/pcbcraft/issues/new?title=Wire%20ends%20jump".to_owned()]);
    assert_eq!(copied.len(), 1);
    h.get_by_label(TOO_LONG);
    assert_eq!(full_report(&h).as_deref(), Some(copied[0].as_str()));
    for notice in [COPIED, OPENED, TOO_LONG] {
        assert!(!notice.contains("opened in your browser") && !notice.contains(" was copied"), "{notice}");
    }
}

/// On a short viewport the action row stays inside the dialog even while the fields scroll.
#[test]
fn issue_report_actions_stay_visible_on_a_short_viewport() {
    let mut h = harness();
    h.set_size(egui::vec2(360.0, 460.0));
    h.state_mut().open_report();
    h.run();
    let save_before = h.get_by_label("Save report").rect();
    let viewport = h.ctx.content_rect();
    for label in ["Copy report", "Save report", "Continue on GitHub", "Close"] {
        assert!(viewport.contains_rect(h.get_by_label(label).rect()), "{label} escaped the viewport");
    }

    h.get_by_role_and_label(Role::MultilineTextInput, "Technical details").scroll_to_me();
    h.run();
    assert_eq!(h.get_by_label("Save report").rect(), save_before);
    h.get_by_label("Copy report").click();
    h.run();
    assert!(viewport.contains_rect(h.get_by_label(COPIED).rect()));
    assert!(viewport.contains_rect(h.get_by_label("Save report").rect()));
}

/// Saving preserves the complete formatted draft without opening GitHub or copying to the clipboard.
#[test]
fn the_issue_report_can_be_saved_without_clipboard_or_github() {
    let mut h = harness();
    h.state_mut().open_report();
    h.run();
    answer(&mut h, "What happened", &"Long report with Unicode \u{00e9}. ".repeat(120));
    let Dialog::Report(draft) = &h.state().dialog else { panic!("report not open") };
    let expected = draft.text();
    let (urls, clipboard) = click_and_collect(&mut h, "Save report");
    assert!(urls.is_empty() && clipboard.is_empty());
    let Dialog::Report(draft) = &h.state().dialog else { panic!("save closed the report") };
    assert_eq!(draft.saved_text.as_deref(), Some(expected.as_str()));
    assert_eq!(draft.text(), expected);
}

/// A click on the dimmed backdrop keeps a filled draft open with its answers. Escape, like the
/// Close button, is the explicit dismissal that discards it.
#[test]
fn a_backdrop_click_keeps_a_filled_draft() {
    let mut h = harness();
    choose(&mut h, "Help", "Report an Issue…");
    answer(&mut h, "What happened", "Wire ends jump");
    // Two clicks over the editor outside the form: the first may only move focus off the field.
    let outside = h.get_by_label("Home").rect().center();
    h.event(egui::Event::PointerMoved(outside));
    for pressed in [true, false, true, false] {
        h.event(egui::Event::PointerButton { pos: outside, button: egui::PointerButton::Primary, pressed, modifiers: egui::Modifiers::NONE });
        h.run();
    }
    let kept = h.query_by_role_and_label(Role::MultilineTextInput, "What happened").map(|node| node.value().unwrap_or_default());
    assert_eq!(kept.as_deref(), Some("Wire ends jump"));
    h.key_press(egui::Key::Escape);
    h.run();
    assert!(h.query_by_label("Continue on GitHub").is_none());
}

/// A project open that completes while the report form is open keeps the typed draft. Its
/// generated technical details move to the opened project, and text the user added stays.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_project_open_that_completes_keeps_the_draft_and_refreshes_its_details() {
    let (_copy, project_json) = dual_led_copy();
    let mut h = harness();
    h.state_mut().open_report();
    let Dialog::Report(draft) = &mut h.state_mut().dialog else { panic!("the report form is open") };
    assert!(draft.details.contains("Project: none"), "{}", draft.details);
    draft.description = "Wire ends jump".into();
    draft.details.push_str("\nSeen on a demo board");
    // An open already running when the form opened, adopted by the next frame's poll.
    let (ctx, revision) = (h.ctx.clone(), h.state().session.revision());
    h.state_mut().files.open_startup_path(project_json, revision, &ctx).unwrap();
    super::recent_projects::finish_file(&mut h);
    assert_eq!(h.state().session.project().unwrap().name, "Dual LED · transistor flasher");
    let Dialog::Report(draft) = &h.state().dialog else { panic!("the completed open dropped the report draft") };
    assert_eq!(draft.description, "Wire ends jump");
    assert!(draft.details.contains("Screen: Schematic\n") && draft.details.contains("Project: open"), "{}", draft.details);
    assert!(draft.details.ends_with("\nSeen on a demo board"), "{}", draft.details);
}

/// An action held until a file operation ends (here Open, after a Don't Save answer) also waits for
/// an open report draft: it runs once the form is closed, never in place of it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_held_project_action_waits_for_the_report_draft() {
    let mut h = harness();
    new_project(&mut h);
    h.state_mut().open_report();
    let Dialog::Report(draft) = &mut h.state_mut().dialog else { panic!("the report form is open") };
    draft.description = "Wire ends jump".into();
    h.state_mut().waiting = Some(crate::unsaved::Waiting::Discarding(crate::unsaved::Then::Open));
    h.run();
    let Dialog::Report(draft) = &h.state().dialog else { panic!("the held Open replaced the report draft") };
    assert_eq!(draft.description, "Wire ends jump");
    click(&mut h, "Close");
    super::recent_projects::finish_file(&mut h);
    let last = &h.state().files.inspect(h.state().session())["last"];
    assert_eq!(last["operation"], "open", "the held Open runs once the form is closed");
    assert_eq!(last["status"], "cancelled");
}

/// The Screen line names the workspace on screen, not the schematic or board behind it.
#[test]
fn the_screen_line_names_the_displayed_workspace() {
    let mut h = harness();
    new_project(&mut h);
    #[allow(unused_mut)]
    let mut screens = vec![
        ("library", "Parts Library"),
        ("symbol_editor", "Symbol Editor"),
        ("footprint_editor", "Footprint Editor"),
        ("manufacturing", "Manufacturing"),
    ];
    #[cfg(not(target_arch = "wasm32"))]
    screens.push(("render", "3D render"));
    for (key, title) in screens {
        let ctx = h.ctx.clone();
        h.state_mut().enter_workspace(&ctx, key, Placement::Here).unwrap();
        h.run();
        h.state_mut().open_report();
        h.run();
        assert!(details(&h).contains(&format!("Screen: {title}\n")), "{key}: {}", details(&h));
        click(&mut h, "Close");
    }
}
