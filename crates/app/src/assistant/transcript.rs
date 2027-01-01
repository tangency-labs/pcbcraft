//! Presentation only. Keep the original agent events and local edit receipts in order.
use std::time::{Duration, SystemTime};

use super::chat::{Outcome, ToolTitle};
use super::{Item, MAX_TOOL_DETAIL, chrome, conversation_item};
use chrono::{DateTime, Local, NaiveDate, NaiveDateTime};
use craft_agents::acp::ToolStatus;
use egui::Ui;
use serde_json::Value;

/// Only successful calls and host-confirmed edits may share a collapsed row.
fn completed(item: &Item) -> bool {
    matches!(item, Item::Tool { status: Some(ToolStatus::Completed), .. } | Item::Edit(_))
}

/// Render consecutive successes together, keeping failures and unfinished calls visible.
pub(super) fn show(ui: &mut Ui, items: &[Item], agent: &str, turn_open: bool) {
    // Agents can stop without sending a final status. Only animate calls in the current turn.
    let current = if turn_open { items.iter().rposition(|item| matches!(item, Item::User(..))).unwrap_or(0) } else { items.len() };
    let mut offset = 0;
    let spacing = pcbcraft_chrome::Tokens::get().space_6;
    for run in items.chunk_by(|a, b| completed(a) && completed(b)) {
        let render = |ui: &mut Ui| {
            for item in run {
                conversation_item(ui, item, agent, offset >= current);
            }
        };
        if run.len() > 1
            && let Some((id, label)) = group_label(run)
        {
            chrome::tool_card(ui, ("assistant_group", id), &label, chrome::ToolState::Done, None, render);
        } else {
            render(ui);
        }
        offset += run.len();
        ui.add_space(spacing);
    }
}

/// A message's time on the local clock.
pub(super) fn clock(at: SystemTime) -> String {
    stamp(DateTime::<Local>::from(at).naive_local(), Local::now().date_naive())
}

/// Hours and minutes; a message from another day names its day too.
fn stamp(at: NaiveDateTime, today: NaiveDate) -> String {
    at.format(if at.date() == today { "%H:%M" } else { "%b %-d %H:%M" }).to_string()
}

/// What stays on a task once it ends: how it ended and how long it ran.
pub(super) fn task_label(outcome: Outcome, elapsed: Duration) -> String {
    let elapsed = chrome::elapsed_label(elapsed);
    match outcome {
        Outcome::Completed => format!("Completed in {elapsed}"),
        Outcome::Stopped => format!("Stopped after {elapsed}"),
        Outcome::Failed => format!("Failed after {elapsed}"),
    }
}

/// Only fold multiple calls. Count edits from the host independently of agent-reported success.
fn group_label(run: &[Item]) -> Option<(&str, String)> {
    let mut calls = run.iter().filter_map(|item| match item {
        Item::Tool { id, title, input, .. } => Some((id.as_str(), action(title, input.as_ref()))),
        _ => None,
    });
    let (id, first) = calls.next()?;
    let mut count = 1;
    let mut repeated = true;
    for (_, name) in calls {
        count += 1;
        repeated &= name == first;
    }
    if count == 1 {
        return None;
    }
    let mut label = if repeated { format!("{first} × {count}") } else { format!("{count} actions completed") };
    match run.len() - count {
        0 => {}
        1 => label.push_str(" · 1 edit"),
        n => label.push_str(&format!(" · {n} edits")),
    }
    Some((id, label))
}

/// Only shorten names identified as PCBcraft calls when the event arrived.
fn action<'a>(title: &'a ToolTitle, input: Option<&'a Value>) -> &'a str {
    let Some(name) = title.pcbcraft.as_deref() else {
        return &title.raw;
    };
    if name == "execute" || name.starts_with("execute: ") {
        let command = input.and_then(|args| args.get("command")).and_then(Value::as_str).or_else(|| name.strip_prefix("execute: "));
        return command.map_or("Run command", |id| pcbcraft_engine::command(id).map_or(id, |c| c.title));
    }
    match name {
        "skill_reference" => "Read PCBcraft skill",
        "list_commands" => "Find commands",
        "describe_command" | "describe_commands" => "Read command details",
        "inspect_project" => "Inspect project",
        "inspect_editor" => "Inspect editor",
        "cross_probe" => "Cross-probe",
        "resolve_counterparts" => "Find linked items",
        _ => &title.raw,
    }
}

/// Extract a short first line from a JSON error or plain text response.
fn failure_summary(output: &str) -> Option<String> {
    let parsed = serde_json::from_str::<Value>(output).ok();
    let text = parsed
        .as_ref()
        .and_then(|v| v.pointer("/error/message").or_else(|| v.get("message")).or_else(|| v.get("error")).and_then(Value::as_str))
        .unwrap_or(output);
    let line = text.lines().map(str::trim).find(|s| !s.is_empty())?;
    let mut chars = line.chars();
    let mut summary: String = chars.by_ref().take(140).collect();
    if chars.next().is_some() {
        summary.push('…');
    }
    Some(summary)
}

/// Keep the original call details available beneath the human-readable status.
pub(super) fn tool(ui: &mut Ui, id: &str, title: &ToolTitle, status: Option<ToolStatus>, input: Option<&Value>, output: Option<&str>, active: bool) {
    let name = action(title, input);
    let (state, label) = match status {
        Some(ToolStatus::Completed) => (chrome::ToolState::Done, name.to_owned()),
        Some(ToolStatus::Failed) => (chrome::ToolState::Failed, format!("Failed · {name}")),
        _ if !active => (chrome::ToolState::Pending, format!("No result · {name}")),
        Some(ToolStatus::InProgress) => (chrome::ToolState::Running, format!("Running · {name}")),
        Some(ToolStatus::Pending) | None => (chrome::ToolState::Pending, format!("Waiting · {name}")),
    };
    let summary = output.filter(|_| status == Some(ToolStatus::Failed)).and_then(failure_summary);
    chrome::tool_card(ui, ("assistant_tool", id), &label, state, summary.as_deref(), |ui| {
        ui.monospace(title.raw.chars().take(MAX_TOOL_DETAIL).collect::<String>());
        if let Some(input) = input {
            ui.monospace(input.to_string().chars().take(MAX_TOOL_DETAIL).collect::<String>());
        }
        if let Some(output) = output {
            ui.label(super::dim(output.chars().take(MAX_TOOL_DETAIL).collect::<String>()));
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};
    use serde_json::json;

    const EXECUTE: &str = "mcp__pcbcraft-app-6bf7bdfe757d__execute";

    fn title(raw: &str, pcbcraft: Option<&str>) -> ToolTitle {
        ToolTitle { raw: raw.to_owned(), pcbcraft: pcbcraft.map(str::to_owned) }
    }

    /// Check both verified PCBcraft titles and unrelated names that resemble them.
    #[test]
    fn titles_preserve_unrelated_tools_and_missing_arguments() {
        assert_eq!(action(&title(EXECUTE, Some("execute")), None), "Run command");
        let api = "execute: schematic.draw_wire";
        assert_eq!(action(&title(api, Some(api)), None), "Draw Wire");
        assert_eq!(action(&title("mcp__pcbcraft-app-6bf7bdfe757d__describe_commands", Some("describe_commands")), None), "Read command details");
        for other in ["mcp__elsewhere__execute", "execute", api, "list_commands", EXECUTE] {
            assert_eq!(action(&title(other, None), Some(&json!({"command":"schematic.draw_wire"}))), other);
        }
    }

    /// Today's messages show the time alone; older ones say which day.
    #[test]
    fn message_times_are_compact_and_name_another_day() -> Result<(), &'static str> {
        let day = |d| NaiveDate::from_ymd_opt(2026, 3, d).and_then(|date| date.and_hms_opt(9, 7, 30)).ok_or("not a date");
        let (at, later) = (day(5)?, day(6)?);
        assert_eq!(stamp(at, at.date()), "09:07");
        assert_eq!(stamp(at, later.date()), "Mar 5 09:07");
        assert_eq!(task_label(Outcome::Completed, Duration::from_secs(187)), "Completed in 3m 07s");
        assert_eq!(task_label(Outcome::Stopped, Duration::from_secs(4)), "Stopped after 4s");
        assert_eq!(task_label(Outcome::Failed, Duration::from_secs(3900)), "Failed after 1h 05m");
        Ok(())
    }

    #[test]
    fn successful_runs_expand_and_leave_failures_visible() {
        let tool = |id: &str, status| Item::Tool {
            id: id.to_owned(),
            title: title(EXECUTE, Some("execute")),
            input: Some(json!({"command":"schematic.draw_wire"})),
            status: Some(status),
            output: (status == ToolStatus::Failed).then(|| json!({"error":{"message":"No matching pin"}}).to_string()),
        };
        let items = [
            tool("old", ToolStatus::InProgress),
            Item::User("Wire the circuit".into(), SystemTime::now()),
            tool("a", ToolStatus::Completed),
            Item::Edit("First edit".into()),
            tool("b", ToolStatus::Completed),
            Item::Edit("Second edit".into()),
            tool("c", ToolStatus::Failed),
            tool("d", ToolStatus::InProgress),
        ];
        let mut h = Harness::builder().with_size(egui::vec2(320.0, 600.0)).build_ui(|ui| show(ui, &items, "Agent", true));
        h.run_steps(4);
        h.get_by_label("No result · Draw Wire");
        h.get_by_label("Failed · Draw Wire");
        h.get_by_label("No matching pin");
        h.get_by_label("Running · Draw Wire");
        assert!(h.query_by_label("First edit").is_none());
        h.get_by_label("Draw Wire × 2 · 2 edits").click();
        h.run_steps(4);
        h.get_by_label("First edit");
        h.get_by_label("Second edit");
        h.get_by_label("No matching pin");
    }
}
