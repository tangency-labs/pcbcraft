//! "Copy Layout to Matching Blocks…" places and routes the copies of the selected block like the
//! block itself. The engine finds the copies, plans and checks; this form chooses among them and
//! shows what the dry run reports.

use crate::{Dialog, PcbApp, ViewId, Workspace};
use egui::Ui;
use pcbcraft_chrome::{automation, controls, shell};
use pcbcraft_engine::{
    COPY_BLOCK_LAYOUT,
    board::{
        clipboard::BoardSelection,
        replication::{MATCH_BLOCK_TARGETS, MAX_TARGETS},
        view::BoardTarget,
    },
};
use serde_json::{Value, json};

/// Shown in place of the result once the view shows another board.
const GONE: &str = "The view no longer shows this board. Cancel and select the block again.";
/// References named in one row before the rest are counted.
const NAMED: usize = 8;
/// Height of the list of copies before it scrolls.
const LIST_HEIGHT: f32 = 260.0;

/// A pair that the engine suggests from the schematic drawing, as connectivity does not tell.
#[derive(Debug)]
struct Suggestion {
    chosen: bool,
    pair: Value,
    /// What the checkbox says.
    label: String,
}

/// One copy of the block that the engine found.
#[derive(Debug)]
struct Block {
    chosen: bool,
    /// The decided part pairs as [`COPY_BLOCK_LAYOUT`] takes them.
    parts: Vec<Value>,
    suggestions: Vec<Suggestion>,
    /// References of the copy's parts, in the order of the pairs.
    names: String,
    /// References of the block's parts without a decided or suggested counterpart in this copy.
    left: String,
}

#[derive(Debug)]
pub(super) struct Edit {
    pub(super) view: ViewId,
    board: BoardTarget,
    items: BoardSelection,
    /// Whether zones or drawings were selected, which are not copied.
    partial: bool,
    blocks: Vec<Block>,
    replace_routing: bool,
    /// The revision and request the result is for.
    key: Option<(u64, Value)>,
    /// What the dry run reports, or why it cannot be done.
    result: Result<Vec<String>, String>,
}

impl Edit {
    /// The live target prefix `copy_layout:<view>` of this form's controls.
    fn scope(&self) -> String {
        format!("copy_layout:{}", self.view.0)
    }

    /// The form's Cancel target, which `editor.inspect` reports as the dialog's dismiss.
    pub(crate) fn dismiss_target(&self) -> String {
        format!("{}:cancel", self.scope())
    }

    /// The command parameters for the chosen copies, without revision; `None` when none is chosen.
    fn request(&self) -> Option<Value> {
        let target = |block: &Block| {
            let suggested = block.suggestions.iter().filter(|suggestion| suggestion.chosen).map(|suggestion| &suggestion.pair);
            json!({"parts":block.parts.iter().chain(suggested).collect::<Vec<_>>()})
        };
        let targets: Vec<Value> = self.blocks.iter().filter(|block| block.chosen).map(target).collect();
        let mut items = json!(self.items);
        // The command takes no drawings, not even an empty list.
        if let Some(lists) = items.as_object_mut() {
            lists.remove("drawings");
        }
        (!targets.is_empty()).then(|| json!({"board":self.board.board,"items":items,"targets":targets,"replace_routing":self.replace_routing}))
    }
}

/// The first [`NAMED`] references, and how many more there are.
fn names<'a>(references: impl IntoIterator<Item = &'a str>) -> String {
    let all: Vec<&str> = references.into_iter().map(|name| if name.is_empty() { "?" } else { name }).collect();
    let shown = all.iter().take(NAMED).copied().collect::<Vec<_>>().join(", ");
    if all.len() > NAMED { format!("{shown} and {} more", all.len() - NAMED) } else { shown }
}

/// `count` of a thing, in the singular or plural.
fn counted(count: u64, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// The suggested counterpart in an `undecided` row of a [`MATCH_BLOCK_TARGETS`] reply, if any.
fn suggestion(row: &Value) -> Option<Suggestion> {
    let pair = json!({"source":row["source"],"target":row.get("suggested")?});
    let label = format!("{} takes the place of {}", row["suggested_reference"].as_str()?, row["reference"].as_str()?);
    Some(Suggestion { chosen: true, pair, label })
}

/// The copies in a [`MATCH_BLOCK_TARGETS`] reply, with their suggested pairs. As many as one copy
/// takes are chosen.
fn blocks(reply: &Value) -> Vec<Block> {
    let rows = |value: &Value| value.as_array().cloned().unwrap_or_default();
    rows(&reply["block"]["targets"])
        .iter()
        .enumerate()
        .map(|(index, target)| {
            let (parts, undecided) = (rows(&target["parts"]), rows(&target["undecided"]));
            Block {
                chosen: index < MAX_TARGETS,
                parts: parts.iter().map(|pair| json!({"source":pair["source"],"target":pair["target"]})).collect(),
                suggestions: undecided.iter().filter_map(suggestion).collect(),
                names: names(parts.iter().filter_map(|pair| pair["target_reference"].as_str())),
                left: names(undecided.iter().filter(|part| part["suggested"].is_null()).filter_map(|part| part["reference"].as_str())),
            }
        })
        .collect()
}

/// What a dry run's reply says about the copy: what changes, including parts that dimensions
/// move outside the chosen blocks, what is left out, and what needs a look afterwards. Blocks that already match are called done only when nothing was left out.
fn summary(reply: &Value) -> Vec<String> {
    let layout = &reply["block_layout"];
    let count = |value: &Value| value.as_u64().unwrap_or_default();
    let added = &layout["added"];
    let copper = count(&added["tracks"]) + count(&added["arcs"]) + count(&added["vias"]);
    let mut lines = Vec::new();
    if layout["changed"] == true {
        lines.push(format!(
            "Moves {} and adds {}.",
            counted(count(&layout["moved"]["count"]), "part", "parts"),
            counted(copper, "track or via", "tracks and vias")
        ));
    }
    let mut note = |value: &Value, text: &dyn Fn(u64) -> String| {
        let count = count(value);
        if count > 0 {
            lines.push(text(count));
        }
    };
    // Parts outside the chosen blocks can move too, so they are named before the copy.
    let followed = layout["followed"]["footprints"].as_array().map(Vec::as_slice).unwrap_or_default();
    let followed = names(followed.iter().filter_map(|part| part["reference"].as_str()));
    note(&layout["followed"]["count"], &|n| format!("Dimensions also move {}: {followed}", counted(n, "part", "parts")));
    note(&layout["removed"]["count"], &|n| format!("Deletes {}.", counted(n, "track or via", "tracks and vias")));
    note(&layout["skipped_copper"]["count"], &|n| {
        format!("Leaves out {} on nets the blocks do not match.", counted(n, "track or via", "tracks and vias"))
    });
    note(&layout["conflicting_vias"]["count"], &|n| format!("Vias kept where the copy has another size, protection or chosen net: {n}"));
    note(&layout["detached_copper"]["count"], &|n| format!("Old tracks that no longer reach a pad: {n}"));
    note(&layout["clearance"]["count"], &|n| format!("Clearance errors: {n}"));
    note(&reply["courtyard_overlaps"]["count"], &|n| format!("Overlapping courtyards: {n}"));
    if lines.is_empty() {
        lines.push("These blocks already have this layout.".into());
    }
    lines
}

impl PcbApp {
    /// Look for copies of the active board view's selected parts and open the form with
    /// them chosen, up to as many as one copy takes. Without a match, or when the board has no
    /// accepted nets yet, the status bar says so and no form opens. Does nothing without selected parts or with another dialog open.
    pub(super) fn begin_copy_layout(&mut self) {
        let view = &self.views.active;
        if !matches!(self.dialog, Dialog::None) || view.workspace != Workspace::Board {
            return;
        }
        let (Some(board), Some(project)) = (view.board.target, self.session.project()) else { return };
        let mut items = crate::board_clipboard::selection(&view.board, project);
        if items.footprints.is_empty() {
            return;
        }
        let partial = !items.zones.is_empty() || !items.drawings.is_empty();
        (items.zones, items.drawings) = Default::default();
        let view = view.id();
        let blocks = match self.session.execute(MATCH_BLOCK_TARGETS, &json!({"board":board.board,"footprints":items.footprints})) {
            Ok(reply) => blocks(&reply),
            Err(error) => {
                self.message = Some(error.to_string());
                return;
            }
        };
        if blocks.is_empty() {
            self.message = Some("No other parts on this board match the selected block.".into());
            return;
        }
        self.message = None;
        self.dialog =
            Dialog::CopyLayout(Box::new(Edit { view, board, items, partial, blocks, replace_routing: false, key: None, result: Err(String::new()) }));
    }

    /// Dry-run the request again when a choice or the project changed, and return whether it was.
    /// Never changes the project or its history.
    fn refresh_copy_layout(&mut self, edit: &mut Edit) -> bool {
        let revision = self.session.revision();
        let refusal = match edit.blocks.iter().filter(|block| block.chosen).count() {
            0 => Some("Choose at least one block.".to_owned()),
            chosen if chosen > MAX_TARGETS => Some(format!("Choose at most {MAX_TARGETS} blocks at a time.")),
            _ => None,
        };
        let request = match (edit.request(), refusal) {
            (Some(request), None) => request,
            (_, refusal) => {
                edit.result = Err(refusal.unwrap_or_default());
                return edit.key.take().is_some();
            }
        };
        if edit.key.as_ref().is_some_and(|key| *key == (revision, request.clone())) {
            return false;
        }
        let mut params = request.clone();
        params["dry_run"] = json!(true);
        params["expected_revision"] = json!(revision);
        edit.result = self.session.execute(COPY_BLOCK_LAYOUT, &params).map(|reply| summary(&reply)).map_err(|error| error.to_string());
        edit.key = Some((revision, request));
        true
    }

    /// Render the form and copy through the shared engine command at the checked revision. A Copy
    /// click in the frame that changed a choice is ignored, so only a result that was shown is
    /// applied. Cancel and closing change nothing.
    pub(super) fn copy_layout_dialog(&mut self, ctx: &egui::Context, mut edit: Box<Edit>) {
        let current = self.views.view(edit.view).is_some_and(|view| view.workspace == Workspace::Board && view.board.target == Some(edit.board));
        let scope = edit.scope();
        let (mut submit, mut cancel) = (false, false);
        let body = |ui: &mut Ui, edit: &mut Box<Edit>| {
            choices(ui, edit, &scope);
            ui.add_space(6.0);
            match &edit.result {
                _ if !current => {
                    ui.label(shell::error(GONE));
                }
                Err(error) if !error.is_empty() => {
                    ui.label(shell::error(error.as_str()));
                }
                Ok(lines) => lines.iter().for_each(|line| {
                    ui.label(line);
                }),
                Err(_) => {}
            }
        };
        let closing = shell::form_dialog_width(ctx, "copy_layout_dialog", "Copy Layout to Matching Blocks", 440.0, &mut edit, body, |ui, edit| {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let copy = ui.add_enabled(current && edit.result.is_ok(), controls::action("Copy Layout", true));
                let dismiss = ui.add(controls::action("Cancel", false));
                automation::publish(ui, &copy, format!("{scope}:ok"));
                automation::publish(ui, &dismiss, edit.dismiss_target());
                submit = copy.clicked();
                cancel = dismiss.clicked();
            });
        });
        if closing || cancel {
            return;
        }
        if current && self.refresh_copy_layout(&mut edit) {
            ctx.request_repaint();
            submit = false;
        }
        if submit
            && current
            && edit.result.is_ok()
            && let Some((revision, mut params)) = edit.key.clone()
        {
            params["expected_revision"] = json!(revision);
            match self.run_project_command(COPY_BLOCK_LAYOUT, &params, None) {
                None => return,
                Some(error) => {
                    self.message = None;
                    edit.result = Err(error.to_string());
                }
            }
        }
        self.dialog = Dialog::CopyLayout(edit);
    }
}

/// One checkbox per copy, with the parts it has no counterpart for, and the routing option.
fn choices(ui: &mut Ui, edit: &mut Edit, scope: &str) {
    ui.label("Lay out these blocks like the selected one. In each block, the part with the most pads stays in place.");
    egui::ScrollArea::vertical().id_salt("copy_layout_blocks").max_height(LIST_HEIGHT).auto_shrink([false, true]).show(ui, |ui| {
        for (index, block) in edit.blocks.iter_mut().enumerate() {
            controls::named_checkbox(ui, &mut block.chosen, &block.names, format!("{scope}:block:{index}"));
            if block.suggestions.is_empty() && block.left.is_empty() {
                continue;
            }
            ui.indent(("copy_layout_extra", index), |ui| {
                ui.add_enabled_ui(block.chosen, |ui| {
                    for (row, suggestion) in block.suggestions.iter_mut().enumerate() {
                        let handle = format!("{scope}:block:{index}:suggested:{row}");
                        controls::named_checkbox(ui, &mut suggestion.chosen, &suggestion.label, handle);
                    }
                });
                if !block.left.is_empty() {
                    ui.weak(format!("No match for {}", block.left));
                }
            });
        }
    });
    if edit.blocks.len() > MAX_TARGETS {
        ui.weak(format!("{} blocks match. One copy takes at most {MAX_TARGETS}.", edit.blocks.len()));
    }
    if edit.partial {
        ui.weak("Selected zones and drawings are not copied.");
    }
    ui.add_space(6.0);
    controls::named_checkbox(ui, &mut edit.replace_routing, "Delete the old routing inside these blocks", format!("{scope}:replace_routing"));
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Long blocks are shortened, and a part without a reference still counts.
    #[test]
    fn references_are_named_up_to_a_limit() {
        assert_eq!(names(["R1", "", "C3"]), "R1, ?, C3");
        assert_eq!(names(["R1"; 10]), format!("{} and 2 more", ["R1"; NAMED].join(", ")));
    }

    /// One copy takes a limited number of blocks, so no more are chosen at first.
    #[test]
    fn only_as_many_blocks_as_one_copy_takes_start_chosen() {
        let target = json!({"parts":[{"source":"a","target":"b","target_reference":"U2"}]});
        let found = blocks(&json!({"block":{"targets":vec![target; MAX_TARGETS + 2]}}));
        assert_eq!(found.len(), MAX_TARGETS + 2);
        assert!(found[..MAX_TARGETS].iter().all(|block| block.chosen) && !found[MAX_TARGETS..].iter().any(|block| block.chosen));
    }

    /// A suggested pair is part of the request until it is unchecked; a part without one is named.
    #[test]
    fn suggested_pairs_can_be_left_out() {
        let pair = |source: &str, target: &str| json!({"source":source,"target":target});
        let reply = json!({"block":{"targets":[{"parts":[{"source":"a","target":"b","source_reference":"U1","target_reference":"U2"}],
            "undecided":[{"source":"c","reference":"C1","suggested":"d","suggested_reference":"C2"},{"source":"e","reference":"C3"}]}]}});
        let mut found = blocks(&reply);
        assert_eq!((found[0].names.as_str(), found[0].left.as_str()), ("U2", "C3"));
        assert_eq!(found[0].suggestions[0].label, "C2 takes the place of C1");
        let target = uuid::Uuid::from_u128(1);
        let mut edit = Edit {
            view: ViewId(1),
            board: BoardTarget { project: target, board: target },
            items: BoardSelection::default(),
            partial: false,
            blocks: std::mem::take(&mut found),
            replace_routing: false,
            key: None,
            result: Err(String::new()),
        };
        assert_eq!(edit.request().unwrap()["targets"], json!([{"parts":[pair("a", "b"), pair("c", "d")]}]));
        edit.blocks[0].suggestions[0].chosen = false;
        assert_eq!(edit.request().unwrap()["targets"], json!([{"parts":[pair("a", "b")]}]));
        edit.blocks[0].chosen = false;
        assert!(edit.request().is_none());
    }

    /// The result names only what happens.
    #[test]
    fn the_summary_leaves_out_what_does_not_happen() {
        let reply = json!({"block_layout":{"changed":true,"moved":{"count":1},"added":{"tracks":2,"arcs":0,"vias":1},
            "removed":{"count":0},"skipped_copper":{"count":0},"detached_copper":{"count":0},"clearance":{"count":2}},
            "courtyard_overlaps":{"count":0}});
        assert_eq!(summary(&reply), ["Moves 1 part and adds 3 tracks and vias.", "Clearance errors: 2"]);
        assert_eq!(summary(&json!({"block_layout":{"changed":false}})), ["These blocks already have this layout."]);
        for (changed, lines) in [(false, 1), (true, 2)] {
            let lines_shown = summary(&json!({"block_layout":{"changed":changed,"conflicting_vias":{"count":2}}}));
            assert_eq!(lines_shown.len(), lines);
            assert_eq!(lines_shown[lines - 1], "Vias kept where the copy has another size, protection or chosen net: 2");
        }
        let followed = json!({"block_layout":{"changed":true,"moved":{"count":2},"added":{"tracks":0,"arcs":0,"vias":0},
            "followed":{"count":1,"footprints":[{"footprint":"footprint-9","reference":"R7"}]}}});
        assert_eq!(summary(&followed)[1], "Dimensions also move 1 part: R7");
        let left_out = json!({"block_layout":{"changed":false,"skipped_copper":{"count":1}}});
        assert_eq!(summary(&left_out), ["Leaves out 1 track or via on nets the blocks do not match."]);
    }
}
