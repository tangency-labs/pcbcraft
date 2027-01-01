//! Tests for read-only disconnected copper island review in the Pour Inspector and the optional
//! supplemental Pour island warnings section in the DRC card.
use super::*;
use crate::{
    PcbApp,
    board_panels::pour_inspector::{Cache, FillState, OverviewCache, State},
};
use egui::{Event, Key, Modifiers, PointerButton, Vec2};
use egui_kittest::{Harness, kittest::Queryable};
use pcbcraft_engine::{
    ADD_DRAWING, ADD_TRACKS, ADD_VIA, CONNECT_PINS, DELETE_ITEMS, INITIALIZE_BOARD_SETUP, PLACE_SYMBOL, UNFILL_ZONES,
    board::{
        fill::{IslandStatus, REFILL_ZONES},
        setup::{LayerPurpose, Side},
        zones::{ADD_ZONE, Connection, Options, SET_ZONE},
    },
    persistence::encode_documents,
    schematic::Point,
    selection::Selection,
};
use serde_json::json;

fn rect_mm(left: i64, right: i64, top: i64, bottom: i64) -> [Point; 4] {
    [[left, top], [right, top], [right, bottom], [left, bottom]].map(|[x, y]| Point { x_nm: x * 1_000_000, y_nm: y * 1_000_000 })
}

/// Build a real 2-layer board with:
/// - Top pour split into Connected (left pad), Floating (middle orphan), and Split (right pad)
/// - Bottom pour on the same net with a floating copper island
///
/// Returns `(harness, top_layer, bottom_layer, primary_zone)`.
fn mixed_multilayer_board() -> (Harness<'static, PcbApp>, Uuid, Uuid, Uuid) {
    let mut h = crate::tests::board_fill::board();
    h.set_size(egui::vec2(1280.0, 820.0));
    h.run();
    let (front, back, zone_id, target_net) = {
        let p = h.state().session.project().unwrap();
        let b = p.board_target().unwrap();
        let v = p.board_view(b).unwrap();
        let front = v.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)).unwrap().id;
        let back = v.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Back)).unwrap().id;
        let z = v.zones()[0].clone();
        (front, back, z.id, z.net)
    };
    // Split the Top pour into three patches (connected left pad, floating middle, split right pad)
    // and add a second disconnected pour on Bottom.
    let rev = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            SET_ZONE,
            &json!({
                "zone": zone_id,
                "points": rect_mm(-6, 16, -7, 9),
                "holes": [rect_mm(2, 3, -6, 8), rect_mm(6, 7, -6, 8)],
                "options": Options { connection: Connection::Solid, priority: 2, ..Options::default() },
                "expected_revision": rev
            }),
        )
        .unwrap();
    let rev = h.state().session.revision();
    let net_target = {
        let p = h.state().session.project().unwrap();
        let v = p.board_view(p.board_target().unwrap()).unwrap();
        let line = v.ratsnest().unwrap().lines[0].clone();
        v.net_class_target_for_copper(&format!("{}:{}", line.from.footprint, line.from.pad.inspect()["pad"].as_str().unwrap())).unwrap().unwrap()
    };
    let _ = target_net;
    h.state_mut()
        .session
        .apply(
            ADD_ZONE,
            &json!({
                "target": net_target,
                "layer": back,
                "points": rect_mm(3, 6, -3, 5),
                "options": Options { connection: Connection::Solid, priority: 1, ..Options::default() },
                "expected_revision": rev
            }),
        )
        .unwrap();
    let target = h.state().session.project().unwrap().board_target().unwrap();
    h.state_mut().session.execute(REFILL_ZONES, &json!({"board": target.board})).unwrap();
    h.run();
    (h, front, back, zone_id)
}

/// Run DRC synchronously inside the app harness until complete.
fn run_drc_to_completion(h: &mut Harness<'_, PcbApp>) {
    h.state_mut().run_drc();
    for _ in 0..1000 {
        h.step();
        if !h.state().views.active.board.drc.pending() {
            h.step();
            h.run();
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    panic!("DRC checker did not complete");
}

/// 1. Mixed statuses on one pour, multiple layers, indirect-vs-isolated distinction, exact
///    fill-connectivity parity, deterministic ordering, and complete metadata.
#[test]
fn mixed_statuses_multiple_layers_indirect_distinction_and_deterministic_order() {
    let (mut h, front, back, top_zone) = mixed_multilayer_board();
    // Split Top pour into 4 patches:
    // - [-4..2]: Connected (left pad, reference group)
    // - [3..6]: Floating (isolated, 0 pads, 0 vias)
    // - [7..11]: Split (right pad, direct_pad == true)
    // - [12..14]: Split + indirect_only (bridged to [7..11] via track, 0 direct pads/vias)
    let rev = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            SET_ZONE,
            &json!({
                "zone": top_zone,
                "points": rect_mm(-6, 16, -7, 9),
                "holes": [rect_mm(2, 3, -6, 8), rect_mm(6, 7, -6, 8), rect_mm(11, 12, -6, 8)],
                "options": Options { connection: Connection::Solid, priority: 2, ..Options::default() },
                "expected_revision": rev
            }),
        )
        .unwrap();
    // Place a same-net via first, then route a Top track from that via across the hole into
    // [12..14] so [12..14] reaches the right split group indirectly (no direct pad or via),
    // while Bottom [7..11] directly contacts the via.
    let net_target = {
        let p = h.state().session.project().unwrap();
        let v = p.board_view(p.board_target().unwrap()).unwrap();
        let line = v.ratsnest().unwrap().lines[0].clone();
        v.net_class_target_for_copper(&format!("{}:{}", line.from.footprint, line.from.pad.inspect()["pad"].as_str().unwrap())).unwrap().unwrap()
    };
    let rev = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            ADD_ZONE,
            &json!({
                "target": net_target,
                "layer": back,
                "points": rect_mm(7, 11, 2, 5),
                "options": Options { connection: Connection::Solid, priority: 1, ..Options::default() },
                "expected_revision": rev
            }),
        )
        .unwrap();
    let rev = h.state().session.revision();
    h.state_mut()
        .session
        .apply(ADD_VIA, &json!({"at": {"x_nm": 9_000_000, "y_nm": 4_000_000}, "target": net_target, "expected_revision": rev}))
        .unwrap();
    let rev = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            ADD_TRACKS,
            &json!({
                "layer": front.to_string(),
                "width_nm": 250_000,
                "points": [Point { x_nm: 9_000_000, y_nm: 4_000_000 }, Point { x_nm: 13_000_000, y_nm: 4_000_000 }],
                "expected_revision": rev
            }),
        )
        .unwrap();

    let target = h.state().session.project().unwrap().board_target().unwrap();
    h.state_mut().session.execute(REFILL_ZONES, &json!({"board": target.board})).unwrap();
    h.state_mut().views.active.board.pour_inspector.set_open(true);
    h.state_mut().views.active.board.pour_inspector.islands_expanded = true;
    h.run();

    let project = h.state().session.project().unwrap();
    let board = project.board_view(target).unwrap();
    let (_, fill) = board.completed_zone_fill_identity().expect("ready fill");
    let entries = h.state().views.active.board.pour_inspector.island_entries().to_vec();
    let counts = h.state().views.active.board.pour_inspector.island_counts();

    assert!(counts.floating >= 2, "expected floating islands across Top and Bottom, got {counts:?}");
    assert!(counts.split >= 2, "expected split islands (direct + indirect), got {counts:?}");
    assert_eq!(entries.len(), counts.flagged());

    // Every entry must match the exact fill classification and carry a verified point on retained copper.
    let mut saw_isolated_floating = false;
    let mut saw_indirect_split = false;
    let mut saw_via_contact = false;
    for entry in &entries {
        let fill_conn = fill.island_connectivity(entry.target.zone_index, entry.target.island_index).unwrap();
        assert_eq!(entry.connectivity, fill_conn, "review entry must use exact fill connectivity");
        let island = &fill.zones[entry.target.zone_index].islands[entry.target.island_index];
        let location = entry.location.expect("retained patch must carry a verified copper point");
        assert_eq!(island.region.contains([location.x_nm, location.y_nm]).unwrap(), Some(true), "location must lie strictly on retained copper");
        assert!(entry.area_nm2 > 0.0);
        assert!(!entry.net.is_empty());
        assert!(!entry.layer.is_empty());
        assert!(!entry.pour_label.is_empty());
        assert!(!entry.reason().is_empty());
        if entry.connectivity.status == IslandStatus::Floating {
            saw_isolated_floating = true;
            assert!(entry.contacts_summary().contains("isolated"));
        }
        if entry.connectivity.direct_via {
            saw_via_contact = true;
            assert!(entry.contacts_summary().contains("via"));
        }
        if entry.connectivity.status == IslandStatus::Split && entry.connectivity.indirect_only() {
            saw_indirect_split = true;
            assert!(entry.contacts_summary().contains("indirect"));
            assert!(entry.reason().contains("Indirectly"));
        }
    }
    assert!(saw_isolated_floating, "must report isolated floating patches");
    assert!(saw_via_contact, "must surface direct via contact metadata");
    assert!(saw_indirect_split, "must distinguish indirectly connected split patch from isolated copper");

    // Deterministic board layer (Top before Bottom), pour (priority desc, uuid), island order.
    for pair in entries.windows(2) {
        let a = &pair[0];
        let b = &pair[1];
        let ka = (
            a.stack_index,
            Reverse(a.priority),
            a.target.key.zone,
            bounds_sort_key(a.bounds_nm),
            a.location.map(|p| (0u8, p.y_nm, p.x_nm)).unwrap_or((1, i64::MAX, i64::MAX)),
            a.target.island_index,
        );
        let kb = (
            b.stack_index,
            Reverse(b.priority),
            b.target.key.zone,
            bounds_sort_key(b.bounds_nm),
            b.location.map(|p| (0u8, p.y_nm, p.x_nm)).unwrap_or((1, i64::MAX, i64::MAX)),
            b.target.island_index,
        );
        assert!(ka <= kb, "island order must be deterministic: {ka:?} vs {kb:?}");
    }
    let last_front = entries.iter().rposition(|e| e.target.key.layer == front).expect("front entries");
    let first_back = entries.iter().position(|e| e.target.key.layer == back).expect("back entries");
    assert!(last_front < first_back, "Top copper islands must precede Bottom copper islands in physical stack order");
}

/// 2. Empty list, long virtualized list, and stepping once through every affected patch in both
///    directions before wrapping.
#[test]
fn empty_and_long_lists_virtualize_and_step_every_patch_once_both_directions() {
    // Stepping math: visits every element once in both directions before wrapping.
    assert_eq!(step_index(None, 0, true), None);
    assert_eq!(step_index(None, 0, false), None);

    let n = 7;
    let mut cur = None;
    let mut forward = Vec::new();
    for _ in 0..n {
        cur = step_index(cur, n, true);
        forward.push(cur.unwrap());
    }
    assert_eq!(forward, vec![0, 1, 2, 3, 4, 5, 6]);
    assert_eq!(step_index(cur, n, true), Some(0), "wraps after visiting every patch once forward");

    let mut cur = None;
    let mut backward = Vec::new();
    for _ in 0..n {
        cur = step_index(cur, n, false);
        backward.push(cur.unwrap());
    }
    assert_eq!(backward, vec![6, 5, 4, 3, 2, 1, 0]);
    assert_eq!(step_index(cur, n, false), Some(6), "wraps after visiting every patch once backward");

    // Empty flagged list on a clean fully connected board.
    let mut clean = crate::tests::board_fill::board();
    clean.set_size(egui::vec2(1200.0, 760.0));
    clean.state_mut().views.active.board.pour_inspector.set_open(true);
    clean.state_mut().views.active.board.pour_inspector.islands_expanded = true;
    clean.run();
    assert_eq!(clean.state().views.active.board.pour_inspector.island_entries().len(), 0);
    assert_eq!(clean.state().views.active.board.pour_inspector.island_counts().flagged(), 0);
    assert!(clean.state_mut().views.active.board.pour_inspector.step_island(true).is_none());
    let _ = clean.get_by_label("All retained copper patches are connected to their net reference.");

    // Long virtualized list: 300 entries render only visible rows inside show_rows.
    let (h, front, _, _) = mixed_multilayer_board();
    let target = h.state().session.project().unwrap().board_target().unwrap();
    let (identity, _) = h.state().session.project().unwrap().board_view(target).unwrap().completed_zone_fill_identity().unwrap();
    let authority = FillAuthority { opening: h.state().session.history_root_revision(), revision: h.state().session.revision(), identity };
    let long_entries: Vec<IslandReviewEntry> = (0..300)
        .map(|i| IslandReviewEntry {
            target: IslandTarget {
                authority: authority.clone(),
                key: PourKey { zone: Uuid::from_u128(10 + i as u128), layer: front },
                zone_index: 0,
                island_index: i,
            },
            stack_index: 0,
            priority: 1,
            net_id: Uuid::from_u128(100),
            net: "GND".to_owned(),
            layer: "Top".to_owned(),
            layer_color: Color32::RED,
            pour_label: format!("P1 · #{i:06x}"),
            connectivity: pcbcraft_engine::board::fill::IslandConnectivity {
                component: pcbcraft_engine::board::fill::IslandComponent::Floating(i),
                status: IslandStatus::Floating,
                direct_pad: false,
                direct_via: false,
                direct_pads: 0,
                direct_vias: 0,
                group_pads: 0,
                group_vias: 0,
            },
            area_nm2: 1_500_000_000_000.0,
            bounds_nm: [0.0, 0.0, 1_000_000.0, 1_500_000.0],
            location: Some(Point { x_nm: 500_000, y_nm: 750_000 }),
        })
        .collect();
    let mut vh = Harness::builder().with_context_setup(pcbcraft_chrome::install).with_size(Vec2::new(360.0, 220.0)).build_ui_state(
        |ui, (entries, rendered_rows): &mut (Vec<IslandReviewEntry>, usize)| {
            *rendered_rows = 0;
            egui::ScrollArea::vertical().max_height(160.0).show_rows(
                ui,
                pcbcraft_chrome::pour_inspector::ISLAND_ROW_HEIGHT,
                entries.len(),
                |ui, range| {
                    *rendered_rows = range.len();
                    for idx in range {
                        let e = &entries[idx];
                        let _ = pcbcraft_chrome::pour_inspector::island_row(
                            ui,
                            egui::Id::unique(("virt_island", idx)),
                            &pcbcraft_chrome::pour_inspector::IslandRow {
                                status: e.status_label(),
                                status_color: e.status_color(),
                                net: &e.net,
                                layer: &e.layer,
                                layer_color: e.layer_color,
                                pour: &e.pour_label,
                                area: &e.area_text(),
                                location: &e.location_text(pcbcraft_chrome::units::Unit::Mm),
                                contacts: &e.contacts_summary(),
                                highlighted: false,
                            },
                            &e.accessible_label(pcbcraft_chrome::units::Unit::Mm),
                            None,
                        );
                    }
                },
            );
        },
        (long_entries, 0usize),
    );
    vh.run();
    let rendered_rows = vh.state().1;
    assert!(rendered_rows > 0 && rendered_rows < 20, "virtualized scroll area must bound rendered rows, got {rendered_rows}");
}

/// 3. Opt-in DRC card supplemental warnings: off by default, clearly labeled supplemental,
///    zero changes to standard DRC totals/status/markers/ratsnest, direct jump to Pour Inspector,
///    and Previous/Next stepping across both panels without mutating board documents or selection.
#[test]
fn drc_opt_in_warnings_keep_native_drc_unchanged_and_jump_to_pour_inspector() {
    let (mut h, _, _, _) = mixed_multilayer_board();
    let rev_before = h.state().session.revision();
    let bytes_before = encode_documents(h.state().session.snapshot().unwrap()).unwrap();
    let target = h.state().session.project().unwrap().board_target().unwrap();
    let ratsnest_before = h.state().session.project().unwrap().board_view(target).unwrap().ratsnest().unwrap().lines.len();

    run_drc_to_completion(&mut h);
    let drc_status_off = h.state().views.active.board.drc.status(Some(target), &h.state().session);
    let drc_markers_off = h.state().views.active.board.drc.markers(Some(target), &h.state().session).len();

    // Off by default: supplemental warnings list is NOT shown yet.
    assert!(!h.state().views.active.board.drc.show_pour_island_warnings);
    assert!(h.query_by_label_contains("Supplemental review from current fill").is_none());

    // Opt in via the DRC card checkbox.
    h.get_by_label("Pour island warnings (supplemental)").click();
    h.run();
    assert!(h.state().views.active.board.drc.show_pour_island_warnings);
    let _ = h.get_by_label_contains("Supplemental review from current fill — not a DRC violation.");

    // Native DRC status, markers, and ratsnest are 100% unchanged!
    assert_eq!(h.state().views.active.board.drc.status(Some(target), &h.state().session), drc_status_off);
    assert_eq!(h.state().views.active.board.drc.markers(Some(target), &h.state().session).len(), drc_markers_off);
    assert_eq!(h.state().session.project().unwrap().board_view(target).unwrap().ratsnest().unwrap().lines.len(), ratsnest_before);

    // Pour Inspector starts closed; clicking a supplemental warning opens & expands it on that exact patch.
    assert!(!h.state().views.active.board.pour_inspector.open);
    let first_entry = h.state().views.active.board.pour_inspector.island_entries()[0].clone();
    let first_label = first_entry.accessible_label(h.state().preferences.units);
    h.get_by_label(&first_label).click();
    h.run();

    assert!(h.state().views.active.board.pour_inspector.open);
    assert!(h.state().views.active.board.pour_inspector.islands_expanded);
    assert_eq!(h.state().views.active.board.pour_inspector.focused_island.as_ref(), Some(&first_entry.target));
    assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(first_entry.target.key.layer.to_string().as_str()));

    // Step through every affected patch forward and backward via Previous/Next buttons.
    let total = h.state().views.active.board.pour_inspector.island_entries().len();
    assert!(total >= 3, "expected at least 3 affected patches across Top and Bottom");
    let mut visited = vec![h.state().views.active.board.pour_inspector.focused_island.clone().unwrap()];
    for _ in 1..total {
        h.get_by_label("Next copper island").click();
        h.run();
        visited.push(h.state().views.active.board.pour_inspector.focused_island.clone().unwrap());
    }
    let unique: std::collections::BTreeSet<(usize, usize)> = visited.iter().map(|t| (t.zone_index, t.island_index)).collect();
    assert_eq!(unique.len(), total, "Next must visit every affected patch once before wrapping");
    h.get_by_label("Next copper island").click();
    h.run();
    assert_eq!(h.state().views.active.board.pour_inspector.focused_island.as_ref(), Some(&first_entry.target), "wraps to first patch");

    // Step backward once -> lands on last patch.
    h.get_by_label("Previous copper island").click();
    h.run();
    assert_eq!(
        h.state().views.active.board.pour_inspector.focused_island.as_ref(),
        Some(&h.state().views.active.board.pour_inspector.island_entries()[total - 1].target)
    );

    // Zero design edits, zero selection mutation!
    assert_eq!(h.state().session.revision(), rev_before);
    assert_eq!(encode_documents(h.state().session.snapshot().unwrap()).unwrap(), bytes_before);
    assert!(h.state().views.active.board.selection.is_empty());
}

/// 4. Exact framing of disjoint & holed patches, hidden-layer cue without unhiding, narrow-view
///    deferred framing, mirrored "Bottom view" framing, and free manual stitching via placement.
#[test]
fn exact_framing_disjoint_holed_hidden_narrow_mirrored_and_no_edits() {
    let (mut h, _, back, top_zone) = mixed_multilayer_board();
    // Give the floating patch on Top a central hole so its bbox center falls in a void.
    let rev = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            SET_ZONE,
            &json!({
                "zone": top_zone,
                "points": rect_mm(-6, 16, -7, 9),
                "holes": [rect_mm(2, 3, -6, 8), rect_mm(7, 8, -6, 8), rect_mm(4, 6, 0, 2)],
                "options": Options { connection: Connection::Solid, priority: 2, ..Options::default() },
                "expected_revision": rev
            }),
        )
        .unwrap();
    let target = h.state().session.project().unwrap().board_target().unwrap();
    h.state_mut().session.execute(REFILL_ZONES, &json!({"board": target.board})).unwrap();
    h.state_mut().views.active.board.pour_inspector.set_open(true);
    h.state_mut().views.active.board.pour_inspector.islands_expanded = true;
    h.run();

    let entries = h.state().views.active.board.pour_inspector.island_entries().to_vec();
    let top_entries: Vec<_> = entries.iter().filter(|e| e.target.key.zone == top_zone).collect();
    assert!(top_entries.len() >= 2, "expected multiple disjoint flagged patches on the same pour");

    // Focusing disjoint patch A vs patch B moves camera to distinct centers around each patch!
    assert!(h.state_mut().focus_pour_island(top_entries[0].target.clone(), false));
    h.run();
    let center_a = h.state().views.active.camera.visible_bounds_nm().unwrap();
    let mid_a_x = (center_a[0].x_nm + center_a[1].x_nm) / 2;

    assert!(h.state_mut().focus_pour_island(top_entries[1].target.clone(), false));
    h.run();
    let center_b = h.state().views.active.camera.visible_bounds_nm().unwrap();
    let mid_b_x = (center_b[0].x_nm + center_b[1].x_nm) / 2;
    assert!((mid_a_x - mid_b_x).abs() > 1_000_000, "framing disjoint patches must center on each patch individually");

    // Verify holed patch location lies strictly on retained copper (never void center).
    let project = h.state().session.project().unwrap();
    let (_, fill) = project.board_view(target).unwrap().completed_zone_fill_identity().unwrap();
    for entry in &top_entries {
        let island = &fill.zones[entry.target.zone_index].islands[entry.target.island_index];
        let loc = entry.location.expect("holed patch must resolve a verified copper point");
        assert_eq!(island.region.contains([loc.x_nm, loc.y_nm]).unwrap(), Some(true));
    }

    // Hidden layer: hide Bottom copper, focus Bottom island -> active_layer switches, hidden_layers
    // is UNCHANGED, and clear hidden-layer cue appears.
    h.state_mut().views.active.board.hidden_layers.insert(back.to_string());
    let back_entry = entries.iter().find(|e| e.target.key.layer == back).expect("bottom island").clone();
    assert!(h.state_mut().focus_pour_island(back_entry.target.clone(), false));
    h.run();
    assert_eq!(h.state().views.active.board.active_layer.as_deref(), Some(back.to_string().as_str()));
    assert!(h.state().views.active.board.hidden_layers.contains(&back.to_string()), "must not mutate hidden_layers");
    assert!(
        h.state().views.active.board.pour_inspector.hidden_layer_hint.as_deref().is_some_and(|s| s.contains("hidden")),
        "hidden layer cue must be shown"
    );

    // Mirrored view ("Bottom view"): framing succeeds with finite bounds and keeps target visible.
    h.state_mut().views.active.board.hidden_layers.remove(&back.to_string());
    h.state_mut().views.active.camera.set_mirrored(true);
    assert!(h.state_mut().focus_pour_island(top_entries[0].target.clone(), false));
    h.run();
    let vis = h.state().views.active.camera.visible_bounds_nm().unwrap();
    let loc0 = top_entries[0].location.expect("verified location");
    assert!(vis[0].x_nm <= loc0.x_nm && loc0.x_nm <= vis[1].x_nm);
    assert!(vis[0].y_nm <= loc0.y_nm && loc0.y_nm <= vis[1].y_nm);

    // Narrow layout (same 3-pane Compact WindowEdges layout as DRC's narrow-pane test):
    // panels cover the entire narrow PCB pane -> defers frame with cue, then frames outside
    // panels once widened!
    h.state_mut().views.active.camera.set_mirrored(false);
    h.state_mut().preferences.panel_placement = crate::preferences::PanelPlacement::WindowEdges;
    h.state_mut().preferences.panel_style = pcbcraft_chrome::workspace::PanelStyle::Compact;
    {
        use pcbcraft_chrome::editor::DockSide;
        let app = h.state_mut();
        let origin = app.views.active.id();
        let peer = app.views.open_at(origin, Some(DockSide::Right)).unwrap();
        let pcb = app.views.open_at(peer, Some(DockSide::Right)).unwrap();
        app.views.switch_workspace(pcb, crate::editor_view::Workspace::Board, &app.session);
        app.views.bind(pcb);
        app.views.active.board.target = Some(target);
    }
    h.run();
    run_drc_to_completion(&mut h);
    h.state_mut().views.active.board.drc.show_pour_island_warnings = true;
    h.get_by_label("Collapse Properties").click();
    h.run();
    h.set_size(egui::vec2(720.0, 360.0));
    h.run();
    assert!(h.state_mut().focus_pour_island(top_entries[1].target.clone(), true));
    h.run();
    assert!(
        h.state().views.active.board.pour_inspector.has_deferred_frame_hint(),
        "narrow viewport covered by panels must defer frame and show cue (pending={}, cards={:?})",
        h.state().views.active.camera.has_pending_frame(),
        h.state().views.active.canvas_cards
    );
    assert!(h.state().views.active.camera.has_pending_frame());
    h.set_size(egui::vec2(1600.0, 900.0));
    h.run();
    assert!(!h.state().views.active.board.pour_inspector.has_deferred_frame_hint(), "widening viewport must settle deferred frame and clear cue");
    let vis_after = h.state().views.active.camera.visible_bounds_nm().unwrap();
    let loc1 = top_entries[1].location.expect("verified location");
    assert!(vis_after[0].x_nm <= loc1.x_nm && loc1.x_nm <= vis_after[1].x_nm);
    assert!(vis_after[0].y_nm <= loc1.y_nm && loc1.y_nm <= vis_after[1].y_nm);

    // User stays completely free to arm Place Via manually while reviewing islands.
    h.state_mut().start_via();
    assert!(crate::board_clipboard::busy(&h.state().views.active.board));
}

/// 5. Desktop and browser keyboard gating + non-interception while fields, popups or canvas tools
///    own keys.
#[test]
fn desktop_and_browser_keyboard_gating_and_non_interception() {
    // Desktop requires OS window focus; browser permits keys even when window_focused is false.
    assert!(!keyboard_ready(false, false, true, false, false, false), "desktop unfocused must block keys");
    assert!(keyboard_ready(false, true, true, false, false, false), "desktop focused permits keys");
    assert!(keyboard_ready(true, false, true, false, false, false), "browser permits keys without OS focus");
    assert!(!keyboard_ready(true, true, true, true, false, false), "collapsed panel blocks keys");
    assert!(!keyboard_ready(true, true, true, false, true, false), "open popup blocks keys");
    assert!(!keyboard_ready(true, true, true, false, false, true), "active canvas tool blocks keys");
    assert!(!keyboard_ready(true, true, false, false, false, false), "disabled UI blocks keys");

    let (mut h, _, _, _) = mixed_multilayer_board();
    h.state_mut().views.active.board.pour_inspector.set_open(true);
    h.state_mut().views.active.board.pour_inspector.islands_expanded = true;
    h.run();

    // Focus the first island row and press ArrowDown -> steps to second island cleanly.
    let entries = h.state().views.active.board.pour_inspector.island_entries().to_vec();
    assert!(entries.len() >= 2);
    let label0 = entries[0].accessible_label(h.state().preferences.units);
    h.get_by_label(&label0).focus();
    h.run();
    h.key_press(Key::ArrowDown);
    h.run();
    assert_eq!(h.state().views.active.board.pour_inspector.focused_island.as_ref(), Some(&entries[0].target));
    h.key_press(Key::ArrowDown);
    h.run();
    assert_eq!(h.state().views.active.board.pour_inspector.focused_island.as_ref(), Some(&entries[1].target));

    // Modified arrow chord (Shift+Down) must NOT step.
    h.key_press_modifiers(Modifiers::SHIFT, Key::ArrowDown);
    h.run();
    assert_eq!(h.state().views.active.board.pour_inspector.focused_island.as_ref(), Some(&entries[1].target));

    // Active canvas tool (Place Via) owns keys -> Pour Inspector must NOT intercept ArrowDown.
    h.state_mut().start_via();
    h.key_press(Key::ArrowDown);
    h.run();
    assert_eq!(
        h.state().views.active.board.pour_inspector.focused_island.as_ref(),
        Some(&entries[1].target),
        "active Place Via tool must prevent Pour Inspector from intercepting arrow keys"
    );

    // Desktop unfocused window (`input.focused = false`) blocks Pour Inspector keys.
    h.key_press(Key::Escape);
    h.run();
    if !crate::IN_BROWSER {
        h.input_mut().focused = false;
        h.key_press(Key::ArrowDown);
        h.run();
        assert_eq!(h.state().views.active.board.pour_inspector.focused_island.as_ref(), Some(&entries[1].target));
        h.input_mut().focused = true;
    }
}

/// 6. Pending, failed/unavailable, stale, canceled, removed fills, same-revision refill,
///    board switching, undo and redo all invalidate island targets and never imply zero problems.
#[test]
fn invalidation_across_removed_pending_refill_board_switch_undo_and_redo() {
    let (mut h, _, _, top_zone) = mixed_multilayer_board();
    run_drc_to_completion(&mut h);
    h.state_mut().views.active.board.drc.show_pour_island_warnings = true;
    h.state_mut().views.active.board.pour_inspector.set_open(true);
    h.state_mut().views.active.board.pour_inspector.islands_expanded = true;
    h.run();

    let target_board = h.state().session.project().unwrap().board_target().unwrap();
    let old_target = h.state().views.active.board.pour_inspector.island_entries()[0].target.clone();
    assert!(h.state_mut().focus_pour_island(old_target.clone(), false));
    h.run();
    let rev0 = h.state().session.revision();

    // (a) Same-revision refill invalidates old target AND invalidates the prior DRC check so
    // stale supplemental warnings are never shown alongside a mismatched fill authority!
    h.state_mut().session.execute(REFILL_ZONES, &json!({"board": target_board.board})).unwrap();
    assert_eq!(h.state().session.revision(), rev0, "refill keeps same revision");
    h.run();
    assert_eq!(h.state().views.active.board.pour_inspector.focused_island, None, "same-revision refill clears old focus");
    assert!(!h.state_mut().focus_pour_island(old_target.clone(), false), "old target from before refill must be rejected");
    let _ = h.get_by_label(crate::board_drc::OUT_OF_DATE);
    assert!(
        h.query_by_label_contains("Supplemental review from current fill").is_none(),
        "DRC card must not display supplemental warnings after fill authority changed"
    );

    // Re-run DRC to match new fill, focus fresh target, then remove pours (unfilled).
    run_drc_to_completion(&mut h);
    let fresh_target = h.state().views.active.board.pour_inspector.island_entries()[0].target.clone();
    assert!(h.state_mut().focus_pour_island(fresh_target.clone(), false));
    h.run();

    // (b) Removed pours: must NOT imply zero problems and must reject jumping to old patch!
    h.state_mut().session.execute(UNFILL_ZONES, &json!({"board": target_board.board})).unwrap();
    h.run();
    assert_eq!(h.state().views.active.board.pour_inspector.fill_state(), FillState::Unfilled);
    assert_eq!(h.state().views.active.board.pour_inspector.focused_island, None);
    assert!(!h.state_mut().focus_pour_island(fresh_target.clone(), false));
    let _ = h.get_by_label_contains("copper pours removed (fill status unknown)");

    // (c) Pending fill: pause queue and request refill -> reports pending, never zero problems!
    h.state_mut().views.active.board.fills.pause_queue = true;
    h.state_mut().session.execute(REFILL_ZONES, &json!({"board": target_board.board})).unwrap();
    // Simulate pending by editing zone while queue is paused.
    let rev = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            SET_ZONE,
            &json!({
                "zone": top_zone,
                "options": Options { connection: Connection::Solid, priority: 3, ..Options::default() },
                "expected_revision": rev
            }),
        )
        .unwrap();
    h.run();
    assert_eq!(h.state().views.active.board.pour_inspector.fill_state(), FillState::Pending);
    assert!(!h.state_mut().focus_pour_island(fresh_target.clone(), false));
    let _ = h.get_by_label_contains("copper fill pending");

    // Unpause queue and let fill complete, then verify Undo & Redo invalidate focused island.
    h.state_mut().views.active.board.fills.pause_queue = false;
    h.state_mut().session.execute(REFILL_ZONES, &json!({"board": target_board.board})).unwrap();
    h.run();
    let edited_target = h.state().views.active.board.pour_inspector.island_entries()[0].target.clone();
    assert!(h.state_mut().focus_pour_island(edited_target.clone(), false));
    h.run();

    h.state_mut().session.apply("edit.undo", &json!({})).unwrap();
    h.run();
    assert_eq!(h.state().views.active.board.pour_inspector.focused_island, None, "undo must invalidate focused island");
    assert!(!h.state_mut().focus_pour_island(edited_target.clone(), false));

    h.state_mut().session.execute(REFILL_ZONES, &json!({"board": target_board.board})).unwrap();
    h.run();
    let undo_target = h.state().views.active.board.pour_inspector.island_entries()[0].target.clone();
    assert!(h.state_mut().focus_pour_island(undo_target.clone(), false));
    h.run();

    h.state_mut().session.apply("edit.redo", &json!({})).unwrap();
    h.run();
    assert_eq!(h.state().views.active.board.pour_inspector.focused_island, None, "redo must invalidate focused island");
    assert!(!h.state_mut().focus_pour_island(undo_target, false));

    // (d) Board switching: switch to a different board -> old target rejected cleanly!
    h.state_mut().session.execute(REFILL_ZONES, &json!({"board": target_board.board})).unwrap();
    h.run();
    let board1_target = h.state().views.active.board.pour_inspector.island_entries()[0].target.clone();
    assert!(h.state_mut().focus_pour_island(board1_target.clone(), false));
    h.run();

    h.state_mut().run("project.new", &json!({"name": "Aux Board", "create_board": true}));
    let board2 = h.state().session.project().unwrap().board_target().unwrap();
    assert_ne!(board2, target_board);
    h.state_mut().views.active.board.target = Some(board2);
    h.run();
    assert_eq!(h.state().views.active.board.pour_inspector.focused_island, None, "board switch must clear old island focus");
    assert!(!h.state_mut().focus_pour_island(board1_target, false), "target from board 1 must be rejected on board 2");
}

/// Extract the painted copper warning legend backdrop and warning text labels on `canvas`.
fn painted_warning_legend(h: &Harness<'_, PcbApp>, canvas: egui::Rect) -> (Option<egui::Rect>, Vec<(String, egui::Rect)>) {
    let mut backdrop = None;
    let mut labels = Vec::new();
    for shape in h.output().shapes.iter().filter(|shape| shape.clip_rect == canvas) {
        match &shape.shape {
            egui::Shape::Rect(rect) if rect.fill == crate::board_fills::LEGEND_BG => {
                assert!(backdrop.is_none(), "expected at most one copper warning legend backdrop on {canvas:?}");
                backdrop = Some(rect.rect);
            }
            egui::Shape::Text(text) if matches!(text.galley.text(), "Floating copper" | "Split / unanchored" | "Unknown connection") => {
                labels.push((text.galley.text().to_owned(), text.visual_bounding_rect()));
            }
            _ => {}
        }
    }
    (backdrop, labels)
}

/// Helper: project an island's bounds, highlight halo and optional copper-point marker into
/// screen coordinates of the active canvas and assert that every part lies strictly inside the
/// painted canvas and outside every covering workspace card and any painted warning legend.
fn assert_island_projected_outside_cards(h: &Harness<'_, PcbApp>, entry: &IslandReviewEntry) {
    let app = h.state();
    let canvas = app.views.active.camera.painted_rect().expect("painted board canvas rect");
    let painted = crate::board_fills::island_painted_rect(&app.views.active.camera, canvas, entry.bounds_nm, entry.location, &[])
        .expect("finite island painted rect");
    assert!(canvas.contains_rect(painted), "projected patch + clearance {painted:?} must stay inside canvas {canvas:?}");
    for card in &app.views.active.canvas_cards {
        assert!(
            !card.intersects(painted),
            "projected patch + clearance {painted:?} must stay clear of card {card:?} (cards={:?})",
            app.views.active.canvas_cards
        );
    }
    let (legend_rect, legend_labels) = painted_warning_legend(h, canvas);
    if let Some(legend) = legend_rect {
        assert!(
            !legend.intersects(painted),
            "projected patch + clearance {painted:?} must stay clear of painted warning legend {legend:?} (labels={legend_labels:?})"
        );
    }
    for (label, bounds) in &legend_labels {
        assert!(!bounds.intersects(painted), "projected patch + clearance {painted:?} must stay clear of warning legend text '{label}' {bounds:?}");
    }
}

/// 7 (F1): Clicking a DRC warning while Pour Inspector is closed on a stable canvas retains the
/// authority-bound frame request until the newly docked Pour Inspector and repositioned DRC card
/// enter layout, keeping the projected patch outside all cards (normal & mirrored) or pending
/// with a cue when fully covered.
#[test]
fn warning_click_from_closed_inspector_frames_after_layout_normal_mirrored_and_narrow() {
    let (mut h, _, _, _) = mixed_multilayer_board();
    run_drc_to_completion(&mut h);
    h.state_mut().views.active.board.drc.show_pour_island_warnings = true;
    h.run();

    // Normal wide view: Inspector starts closed on a stable canvas.
    assert!(!h.state().views.active.board.pour_inspector.open);
    let entry = h.state().views.active.board.pour_inspector.island_entries()[0].clone();
    let label = entry.accessible_label(h.state().preferences.units);
    h.get_by_label(&label).click();
    h.run();
    assert!(h.state().views.active.board.pour_inspector.open);
    assert!(!h.state().views.active.camera.has_pending_frame());
    assert!(!h.state().views.active.board.pour_inspector.has_deferred_frame_hint());
    assert_island_projected_outside_cards(&h, &entry);

    // Mirrored wide view ("Bottom view"): close Inspector, stabilize, click DRC warning again.
    h.state_mut().views.active.board.pour_inspector.set_open(false);
    h.state_mut().views.active.camera.set_mirrored(true);
    h.run();
    assert!(!h.state().views.active.board.pour_inspector.open);
    h.get_by_label(&label).click();
    h.run();
    assert!(h.state().views.active.board.pour_inspector.open);
    assert!(!h.state().views.active.camera.has_pending_frame());
    assert!(!h.state().views.active.board.pour_inspector.has_deferred_frame_hint());
    assert_island_projected_outside_cards(&h, &entry);

    // Narrow 3-pane Compact layout (mirrored): Pour Inspector starts closed; clicking the DRC
    // warning opens Pour Inspector so panels cover the narrow pane -> must NOT settle against
    // the pre-open canvas, must stay pending with cue, and frame outside cards once widened.
    let target = h.state().session.project().unwrap().board_target().unwrap();
    h.state_mut().views.active.board.pour_inspector.set_open(false);
    h.state_mut().preferences.panel_placement = crate::preferences::PanelPlacement::WindowEdges;
    h.state_mut().preferences.panel_style = pcbcraft_chrome::workspace::PanelStyle::Compact;
    {
        use pcbcraft_chrome::editor::DockSide;
        let app = h.state_mut();
        let origin = app.views.active.id();
        let peer = app.views.open_at(origin, Some(DockSide::Right)).unwrap();
        let pcb = app.views.open_at(peer, Some(DockSide::Right)).unwrap();
        app.views.switch_workspace(pcb, crate::editor_view::Workspace::Board, &app.session);
        app.views.bind(pcb);
        app.views.active.board.target = Some(target);
        app.views.active.camera.set_mirrored(true);
    }
    h.run();
    run_drc_to_completion(&mut h);
    h.state_mut().views.active.board.drc.show_pour_island_warnings = true;
    h.get_by_label("Collapse Properties").click();
    h.run();
    h.set_size(egui::vec2(520.0, 580.0));
    h.run();
    assert!(!h.state().views.active.board.pour_inspector.open);
    let narrow_entry = h.state().views.active.board.pour_inspector.island_entries()[0].clone();
    let narrow_label = narrow_entry.accessible_label(h.state().preferences.units);
    h.get_by_label(&narrow_label).focus();
    h.run();
    h.key_press(egui::Key::Enter);
    h.run();
    assert!(h.state().views.active.board.pour_inspector.open);
    assert!(
        h.state().views.active.camera.has_pending_frame(),
        "narrow pane opening Pour Inspector must keep deferred frame pending (pi={:?}, drc={:?}, cards={:?})",
        h.state().views.active.board.pour_inspector.rect,
        h.state().views.active.board.drc.rect,
        h.state().views.active.canvas_cards
    );
    assert!(h.state().views.active.board.pour_inspector.has_deferred_frame_hint(), "narrow pane must display deferred-frame cue");
    h.set_size(egui::vec2(1600.0, 900.0));
    h.run();
    assert!(!h.state().views.active.camera.has_pending_frame());
    assert!(!h.state().views.active.board.pour_inspector.has_deferred_frame_hint());
    assert_island_projected_outside_cards(&h, &narrow_entry);
}

/// 8 (F2): A deferred island frame in a covered pane is canceled on refill, unfill, panel close,
/// or switching to a whole pour so widening later never jumps to stale copper — while never
/// canceling a newer non-island camera request.
#[test]
fn deferred_island_frame_cancels_on_stale_transitions_without_canceling_newer_request() {
    let (mut h, _, _, _) = mixed_multilayer_board();
    let target = h.state().session.project().unwrap().board_target().unwrap();
    h.state_mut().preferences.panel_placement = crate::preferences::PanelPlacement::WindowEdges;
    h.state_mut().preferences.panel_style = pcbcraft_chrome::workspace::PanelStyle::Compact;
    {
        use pcbcraft_chrome::editor::DockSide;
        let app = h.state_mut();
        let origin = app.views.active.id();
        let peer = app.views.open_at(origin, Some(DockSide::Right)).unwrap();
        let pcb = app.views.open_at(peer, Some(DockSide::Right)).unwrap();
        app.views.switch_workspace(pcb, crate::editor_view::Workspace::Board, &app.session);
        app.views.bind(pcb);
        app.views.active.board.target = Some(target);
    }
    h.run();
    run_drc_to_completion(&mut h);
    h.state_mut().views.active.board.drc.show_pour_island_warnings = true;
    h.get_by_label("Collapse Properties").click();
    h.run();

    let defer_in_narrow = |h: &mut Harness<'_, PcbApp>| {
        h.set_size(egui::vec2(720.0, 360.0));
        h.run();
        h.state_mut().refresh_pour_island_review();
        let entry = h.state().views.active.board.pour_inspector.island_entries()[0].clone();
        assert!(h.state_mut().focus_pour_island(entry.target.clone(), true));
        h.run();
        assert!(h.state().views.active.camera.has_pending_frame(), "must defer frame in covered narrow pane");
        assert!(h.state().views.active.board.pour_inspector.has_deferred_frame_hint());
    };

    // (a) Refill at same revision cancels the deferred frame -> widening must not jump.
    defer_in_narrow(&mut h);
    let cam_before = h.state().views.active.camera.clone();
    h.state_mut().session.execute(REFILL_ZONES, &json!({"board": target.board})).unwrap();
    h.run();
    assert!(!h.state().views.active.camera.has_pending_frame(), "refill must cancel deferred island frame");
    h.set_size(egui::vec2(1600.0, 900.0));
    h.run();
    assert_eq!(h.state().views.active.camera.zoom(), cam_before.zoom(), "widening after refill must not apply stale jump");

    // (b) Unfill cancels the deferred frame -> widening must not jump.
    defer_in_narrow(&mut h);
    let cam_before = h.state().views.active.camera.clone();
    h.state_mut().session.execute(UNFILL_ZONES, &json!({"board": target.board})).unwrap();
    h.run();
    assert!(!h.state().views.active.camera.has_pending_frame(), "unfill must cancel deferred island frame");
    h.set_size(egui::vec2(1600.0, 900.0));
    h.run();
    assert_eq!(h.state().views.active.camera.zoom(), cam_before.zoom(), "widening after unfill must not apply stale jump");

    // Restore ready fill for remaining checks.
    h.state_mut().session.execute(REFILL_ZONES, &json!({"board": target.board})).unwrap();
    h.run();

    // (c) Closing Pour Inspector cancels the deferred frame -> widening must not jump.
    defer_in_narrow(&mut h);
    let cam_before = h.state().views.active.camera.clone();
    h.state_mut().views.active.board.pour_inspector.set_open(false);
    h.run();
    assert!(!h.state().views.active.camera.has_pending_frame(), "closing Pour Inspector must cancel deferred island frame");
    h.set_size(egui::vec2(1600.0, 900.0));
    h.run();
    assert_eq!(h.state().views.active.camera.zoom(), cam_before.zoom(), "widening after closing panel must not apply stale jump");

    // (d) Switching focus to a whole pour cancels the deferred island frame -> widening must not jump.
    defer_in_narrow(&mut h);
    let cam_before = h.state().views.active.camera.clone();
    assert!(h.state_mut().views.active.board.pour_inspector.step(true));
    h.run();
    assert!(!h.state().views.active.camera.has_pending_frame(), "switching to a whole pour must cancel deferred island frame");
    h.set_size(egui::vec2(1600.0, 900.0));
    h.run();
    assert_eq!(h.state().views.active.camera.zoom(), cam_before.zoom(), "widening after whole-pour switch must not apply stale jump");

    // (e) A newer non-island camera frame request is NOT canceled when Pour Inspector closes or refills.
    defer_in_narrow(&mut h);
    let other_bounds = egui::Rect::from_center_size(egui::pos2(12.0, -18.0), egui::vec2(14.0, 14.0));
    assert!(h.state_mut().views.active.camera.request_frame(other_bounds));
    h.state_mut().session.execute(REFILL_ZONES, &json!({"board": target.board})).unwrap();
    h.state_mut().views.active.board.pour_inspector.set_open(false);
    h.run();
    assert!(h.state().views.active.camera.has_pending_frame(), "stale island cancellation must preserve a newer non-island camera frame request");
    h.set_size(egui::vec2(1600.0, 900.0));
    h.run();
    assert!(!h.state().views.active.camera.has_pending_frame(), "widening settles the preserved non-island frame");
}

/// 9 (F3): Long list (300 entries) inside the real Pour Inspector panel (with panel item_spacing)
/// scrolls accurately to index 299 via Previous, ArrowUp/ArrowDown and direct warning target,
/// keeping actual row visibility, keyboard focus, and bidirectional wrap intact.
#[test]
fn long_list_300_entries_scrolls_focuses_and_wraps_in_real_inspector() {
    let (app_h, front, _, _) = mixed_multilayer_board();
    let target_board = app_h.state().session.project().unwrap().board_target().unwrap();
    let (identity, base_fill) = app_h.state().session.project().unwrap().board_view(target_board).unwrap().completed_zone_fill_identity().unwrap();
    let authority = FillAuthority { opening: app_h.state().session.history_root_revision(), revision: app_h.state().session.revision(), identity };

    // Build a synthetic 300-island Fill backed by a real island mesh so set_focused_island succeeds.
    let sample_island = base_fill.zones[0].islands[0].clone();
    let mut big_fill = (*base_fill).clone();
    big_fill.zones[0].islands = vec![sample_island; 300];
    let big_fill = std::sync::Arc::new(big_fill);
    let zone_id = big_fill.zones[0].id;

    let entries: Vec<IslandReviewEntry> = (0..300)
        .map(|i| IslandReviewEntry {
            target: IslandTarget { authority: authority.clone(), key: PourKey { zone: zone_id, layer: front }, zone_index: 0, island_index: i },
            stack_index: 0,
            priority: 1,
            net_id: Uuid::from_u128(100),
            net: "GND".to_owned(),
            layer: "Top".to_owned(),
            layer_color: Color32::RED,
            pour_label: format!("P1 · #{i:06x}"),
            connectivity: pcbcraft_engine::board::fill::IslandConnectivity {
                component: pcbcraft_engine::board::fill::IslandComponent::Floating(i),
                status: IslandStatus::Floating,
                direct_pad: false,
                direct_via: false,
                direct_pads: 0,
                direct_vias: 0,
                group_pads: 0,
                group_vias: 0,
            },
            area_nm2: 1_500_000_000_000.0,
            bounds_nm: [0.0, 0.0, 1_000_000.0, 1_500_000.0],
            location: Some(Point { x_nm: 500_000, y_nm: 750_000 }),
        })
        .collect();
    let counts = IslandCounts { floating: 300, ..Default::default() };

    let row = crate::board_panels::pour_inspector::PourRow {
        key: PourKey { zone: zone_id, layer: front },
        net_id: Uuid::from_u128(100),
        net: "GND".to_owned(),
        layer: "Top".to_owned(),
        layer_color: Color32::RED,
        priority: 1,
        pieces: Some(300),
        coverage_percent: Some(50.0),
        stitching_vias: Some(0),
    };
    let state = State {
        open: true,
        islands_expanded: true,
        rows: vec![row],
        cache: Some(Cache {
            opening: authority.opening,
            target: target_board,
            revision: authority.revision,
            fill_enabled: true,
            authority: Some(authority),
            fill: Some(big_fill),
            fill_state: FillState::Ready,
            net_names: BTreeMap::new(),
            metrics: BTreeMap::new(),
            island_counts: counts,
            islands: entries.clone(),
            incomplete_zones: Vec::new(),
            overview: OverviewCache { bounds: egui::Rect::NOTHING, outlines: Vec::new(), pour_keys: Vec::new(), pours: Vec::new() },
        }),
        ..Default::default()
    };

    let mut h = Harness::builder().with_context_setup(pcbcraft_chrome::install).with_max_steps(64).with_size(Vec2::new(560.0, 560.0)).build_ui_state(
        |ui, state: &mut State| {
            let area = ui.available_rect_before_wrap();
            let mut panel = pcbcraft_chrome::workspace::panels::Panel::new(pcbcraft_chrome::workspace::panels::Position::Right);
            panel.want_full_height();
            state.show_card(
                ui,
                &mut panel,
                area,
                area,
                crate::editor_view::ViewId(1),
                &FillState::Ready,
                None,
                false,
                pcbcraft_chrome::units::Unit::Mm,
                false,
                true,
            );
        },
        state,
    );
    h.run();

    // 1. Clicking Previous from unfocused jumps to last entry (299) and scrolls it into view.
    h.get_by_label("Previous copper island").click();
    h.run();
    assert_eq!(h.state().focused_island.as_ref(), Some(&entries[299].target));
    let label_299 = entries[299].accessible_label(pcbcraft_chrome::units::Unit::Mm);
    let node_299 = h.get_by_label(&label_299);
    assert!(h.state().rect.contains(node_299.rect().center()), "row 299 must be built and visible inside Pour Inspector");

    // 2. Focus row 299, ArrowDown wraps to 0 with focus preserved, ArrowUp wraps back to 299 with focus preserved!
    h.get_by_label(&label_299).focus();
    h.run();
    assert!(h.get_by_label(&label_299).is_focused());
    h.key_press(Key::ArrowDown);
    h.run();
    assert_eq!(h.state().focused_island.as_ref(), Some(&entries[0].target), "ArrowDown on 299 must wrap to 0");
    let label_0 = entries[0].accessible_label(pcbcraft_chrome::units::Unit::Mm);
    assert!(h.get_by_label(&label_0).is_focused(), "keyboard focus must follow wrap to row 0");

    h.key_press(Key::ArrowUp);
    h.run();
    assert_eq!(h.state().focused_island.as_ref(), Some(&entries[299].target), "ArrowUp on 0 must wrap to 299");
    assert!(h.get_by_label(&label_299).is_focused(), "keyboard focus must follow wrap back to row 299");

    h.key_press(Key::ArrowUp);
    h.run();
    assert_eq!(h.state().focused_island.as_ref(), Some(&entries[298].target), "ArrowUp on 299 must step to 298");
    let label_298 = entries[298].accessible_label(pcbcraft_chrome::units::Unit::Mm);
    assert!(h.get_by_label(&label_298).is_focused(), "keyboard focus must remain on row 298");

    // 3. Direct warning jump to row 250 builds and scrolls row 250 into view.
    assert_eq!(h.state_mut().set_focused_island(entries[250].target.clone()), Some(250));
    h.run();
    let label_250 = entries[250].accessible_label(pcbcraft_chrome::units::Unit::Mm);
    let node_250 = h.get_by_label(&label_250);
    assert!(h.state().rect.contains(node_250.rect().center()), "direct jump to row 250 must scroll it into view");
}

/// 10 (F4): An entry without a verified interior copper point discloses unavailability instead of
/// fabricating a bounding-box or void coordinate, while remaining reviewable with its bounds.
#[test]
fn entry_without_verified_copper_point_discloses_unavailable_and_omits_marker() {
    let (app_h, front, _, _) = mixed_multilayer_board();
    let target_board = app_h.state().session.project().unwrap().board_target().unwrap();
    let (identity, base_fill) = app_h.state().session.project().unwrap().board_view(target_board).unwrap().completed_zone_fill_identity().unwrap();
    let authority = FillAuthority { opening: app_h.state().session.history_root_revision(), revision: app_h.state().session.revision(), identity };
    let zone_id = base_fill.zones[0].id;

    let entry = IslandReviewEntry {
        target: IslandTarget { authority: authority.clone(), key: PourKey { zone: zone_id, layer: front }, zone_index: 0, island_index: 0 },
        stack_index: 0,
        priority: 1,
        net_id: Uuid::from_u128(100),
        net: "GND".to_owned(),
        layer: "Top".to_owned(),
        layer_color: Color32::RED,
        pour_label: "P1 · #000001".to_owned(),
        connectivity: pcbcraft_engine::board::fill::IslandConnectivity {
            component: pcbcraft_engine::board::fill::IslandComponent::Floating(0),
            status: IslandStatus::Floating,
            direct_pad: false,
            direct_via: false,
            direct_pads: 0,
            direct_vias: 0,
            group_pads: 0,
            group_vias: 0,
        },
        area_nm2: 12_000.0,
        bounds_nm: [0.0, 0.0, 1_000_000.0, 1_000_000.0],
        location: None,
    };
    assert_eq!(entry.location_text(pcbcraft_chrome::units::Unit::Mm), "location unavailable");
    assert!(entry.accessible_label(pcbcraft_chrome::units::Unit::Mm).contains("location unavailable"));
    assert!(entry.drc_row_text(pcbcraft_chrome::units::Unit::Mm).contains("location unavailable"));

    let counts = IslandCounts { floating: 1, ..Default::default() };
    let mut state = State {
        open: true,
        islands_expanded: true,
        rows: vec![crate::board_panels::pour_inspector::PourRow {
            key: PourKey { zone: zone_id, layer: front },
            net_id: Uuid::from_u128(100),
            net: "GND".to_owned(),
            layer: "Top".to_owned(),
            layer_color: Color32::RED,
            priority: 1,
            pieces: Some(1),
            coverage_percent: Some(10.0),
            stitching_vias: Some(0),
        }],
        cache: Some(Cache {
            opening: authority.opening,
            target: target_board,
            revision: authority.revision,
            fill_enabled: true,
            authority: Some(authority),
            fill: Some(base_fill),
            fill_state: FillState::Ready,
            net_names: BTreeMap::new(),
            metrics: BTreeMap::new(),
            island_counts: counts,
            islands: vec![entry.clone()],
            incomplete_zones: Vec::new(),
            overview: OverviewCache { bounds: egui::Rect::NOTHING, outlines: Vec::new(), pour_keys: Vec::new(), pours: Vec::new() },
        }),
        ..Default::default()
    };
    assert_eq!(state.set_focused_island(entry.target.clone()), Some(0));
    assert!(state.active_island().unwrap().location.is_none());

    let mut h = Harness::builder().with_context_setup(pcbcraft_chrome::install).with_size(Vec2::new(560.0, 460.0)).build_ui_state(
        |ui, state: &mut State| {
            let area = ui.available_rect_before_wrap();
            let mut panel = pcbcraft_chrome::workspace::panels::Panel::new(pcbcraft_chrome::workspace::panels::Position::Right);
            panel.want_full_height();
            state.show_card(
                ui,
                &mut panel,
                area,
                area,
                crate::editor_view::ViewId(1),
                &FillState::Ready,
                None,
                false,
                pcbcraft_chrome::units::Unit::Mm,
                false,
                true,
            );
        },
        state,
    );
    h.run();
    let _ = h.get_by_label_contains("Copper point: unavailable (no verified interior point)");
}

/// 11 (F5): Zones skipped with `ProblemKind::NetUnavailable` inside a completed `Ok(fill)`
/// surface incomplete-fill diagnostics in both Pour Inspector and DRC supplemental warnings
/// without reporting "0 flagged" / clean, while preserving valid patches on mixed boards.
#[test]
fn skipped_and_mixed_ambiguous_zones_surface_incomplete_diagnostics_without_false_clean() {
    let mut h = crate::tests::harness();
    h.set_size(Vec2::new(1280.0, 820.0));
    h.state_mut().run("project.new", &json!({"name": "AmbiguousPour", "create_board": true}));
    let rev = h.state().session.revision();
    h.state_mut().session.apply(INITIALIZE_BOARD_SETUP, &json!({"copper_layers": 2, "expected_revision": rev})).unwrap();
    for x in 0..8 {
        let rev = h.state().session.revision();
        h.state_mut()
            .session
            .apply(
                PLACE_SYMBOL,
                &json!({"definition": "resistor", "x_nm": x * 25_400_000, "y_nm": if x < 6 { 0 } else { 25_400_000 }, "expected_revision": rev}),
            )
            .unwrap();
    }
    let pins: Vec<serde_json::Value> =
        h.state().session.project().unwrap().symbols().iter().map(|s| json!({"symbol": s.id(), "terminal": "1"})).collect();
    // Connect pins 0 and 1 first so there is a single registered net -> guaranteed competitor_net.
    let rev = h.state().session.revision();
    h.state_mut().session.apply(CONNECT_PINS, &json!({"from": pins[0], "to": pins[1], "expected_revision": rev})).unwrap();
    let (target_board, front, back, outline_layer, competitor_anchor) = {
        let p = h.state().session.project().unwrap();
        let target = p.board_target().unwrap();
        let v = p.board_view(target).unwrap();
        let front = v.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)).unwrap().id;
        let back = v.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Back)).unwrap().id;
        let outline = v.layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
        let registry = p.inspect_net_registry().unwrap();
        let anchor = registry["nets"].as_array().unwrap()[0]["anchor"].clone();
        (target, front, back, outline, anchor)
    };
    let rev = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            ADD_DRAWING,
            &json!({"layer": outline_layer.to_string(), "points": rect_mm(-20, 20, -20, 20), "closed": true, "expected_revision": rev}),
        )
        .unwrap();
    let rev = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            ADD_ZONE,
            &json!({"target": {"kind": "derived", "anchor": competitor_anchor}, "layer": front, "points": rect_mm(-10, 10, -10, 10), "options": Options { connection: Connection::Solid, priority: 1, ..Options::default() }, "expected_revision": rev}),
        )
        .unwrap();
    let competitor_net = h.state().session.project().unwrap().board_view(target_board).unwrap().zones()[0].net;

    // Now connect pins 6 and 7 for a second independent active net, and split competitor_net
    // into two subnets by deleting symbols 0 and 1 so competitor_net becomes "ambiguous".
    let rev = h.state().session.revision();
    h.state_mut().session.apply(CONNECT_PINS, &json!({"from": pins[6], "to": pins[7], "expected_revision": rev})).unwrap();
    for (a, b) in [(0, 2), (2, 3), (0, 4), (4, 5)] {
        let rev = h.state().session.revision();
        h.state_mut().session.apply(CONNECT_PINS, &json!({"from": pins[a], "to": pins[b], "expected_revision": rev})).unwrap();
    }
    let selection =
        Selection { symbols: [pins[0]["symbol"].as_str().unwrap().into(), pins[1]["symbol"].as_str().unwrap().into()].into(), ..Default::default() };
    let rev = h.state().session.revision();
    h.state_mut().session.apply(DELETE_ITEMS, &json!({"items": selection, "expected_revision": rev})).unwrap();
    let (valid_net, valid_anchor) = {
        let p = h.state().session.project().unwrap();
        let v = p.board_view(target_board).unwrap();
        let registry = p.inspect_net_registry().unwrap();
        let entry = registry["nets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| {
                row["id"].as_str().and_then(|s| Uuid::parse_str(s).ok()).is_some_and(|id| id != competitor_net && v.zone_net_state(id) == "active")
            })
            .expect("active non-competitor net");
        (Uuid::parse_str(entry["id"].as_str().unwrap()).unwrap(), entry["anchor"].clone())
    };
    assert_eq!(h.state().session.project().unwrap().board_view(target_board).unwrap().zone_net_state(competitor_net), "ambiguous");
    assert_eq!(h.state().session.project().unwrap().board_view(target_board).unwrap().zone_net_state(valid_net), "active");

    // Case A: All-skipped board (only the ambiguous zone exists).
    h.state_mut().session.execute(REFILL_ZONES, &json!({"board": target_board.board})).unwrap();
    {
        let app = h.state_mut();
        let active = app.views.active.id();
        app.views.switch_workspace(active, crate::editor_view::Workspace::Board, &app.session);
        app.views.bind(active);
        app.views.active.board.target = Some(target_board);
        app.views.active.board.pour_inspector.set_open(true);
        app.views.active.board.pour_inspector.islands_expanded = true;
    }
    h.run();
    run_drc_to_completion(&mut h);
    let drc_status_before = h.state().views.active.board.drc.status(Some(target_board), &h.state().session);
    h.state_mut().views.active.board.drc.show_pour_island_warnings = true;
    h.run();

    assert_eq!(h.state().views.active.board.pour_inspector.incomplete_zones().len(), 1);
    assert!(h.query_by_label("All retained copper patches are connected to their net reference.").is_none());
    assert!(h.query_by_label("0 pour island warnings (supplemental).").is_none());
    let _ = h.get_by_label_contains("Incomplete fill: 1 pour is unavailable");
    let _ = h.get_by_label_contains("Pour island review incomplete (supplemental): 1 pour is unavailable");
    assert_eq!(h.state().views.active.board.drc.status(Some(target_board), &h.state().session), drc_status_before);

    // Case B: Mixed board (ambiguous zone + valid zone producing a floating patch on Back).
    let rev = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            ADD_ZONE,
            &json!({"target": {"kind": "derived", "anchor": valid_anchor}, "layer": back, "points": rect_mm(-8, 8, -8, 8), "options": Options { connection: Connection::Solid, priority: 2, ..Options::default() }, "expected_revision": rev}),
        )
        .unwrap();
    h.state_mut().session.execute(REFILL_ZONES, &json!({"board": target_board.board})).unwrap();
    h.run();
    run_drc_to_completion(&mut h);
    h.run();

    assert_eq!(h.state().views.active.board.pour_inspector.incomplete_zones().len(), 1);
    assert!(
        !h.state().views.active.board.pour_inspector.island_entries().is_empty(),
        "valid zone's flagged patch must remain reviewable alongside an unavailable pour"
    );
    let _ = h.get_by_label_contains("partial; 1 unavailable");
    let _ = h.get_by_label_contains("(supplemental, partial)");
    let valid_row = h.state().views.active.board.pour_inspector.rows.iter().find(|r| r.net_id == valid_net).unwrap();
    let skipped_row = h.state().views.active.board.pour_inspector.rows.iter().find(|r| r.net_id == competitor_net).unwrap();
    assert!(valid_row.pieces.is_some(), "valid pour keeps original fill metrics");
    assert!(skipped_row.pieces.is_none(), "skipped pour keeps unavailable metrics");
}

/// 12 (F6): Same-revision fill replacement bumps the per-view review epoch so keyboard focus or
/// an in-flight pointer press on row 0 in either Pour Inspector or DRC cannot activate a
/// replacement patch at the same index.
#[test]
fn same_revision_fill_replacement_invalidates_row_focus_and_in_flight_press() {
    let (mut h, _, _, _) = mixed_multilayer_board();
    let target_board = h.state().session.project().unwrap().board_target().unwrap();
    h.state_mut().views.active.board.pour_inspector.set_open(true);
    h.state_mut().views.active.board.pour_inspector.islands_expanded = true;
    h.run();

    let rev0 = h.state().session.revision();
    let epoch0 = h.state().views.active.board.pour_inspector.review_epoch();
    let label0 = h.state().views.active.board.pour_inspector.island_entries()[0].accessible_label(h.state().preferences.units);

    // (a) Keyboard focus held on row 0 across same-revision refill -> Enter must NOT activate new row 0.
    h.get_by_label(&label0).focus();
    h.run();
    assert!(h.get_by_label(&label0).is_focused());
    assert_eq!(h.state().views.active.board.pour_inspector.focused_island, None);

    h.state_mut().session.execute(REFILL_ZONES, &json!({"board": target_board.board})).unwrap();
    assert_eq!(h.state().session.revision(), rev0);
    h.key_press(Key::Enter);
    h.run();
    assert!(h.state().views.active.board.pour_inspector.review_epoch() > epoch0, "refill must advance review epoch");
    assert_eq!(
        h.state().views.active.board.pour_inspector.focused_island,
        None,
        "Enter on stale row focus after same-revision refill must not activate replacement patch"
    );

    // (b) In-flight pointer press on row 0 before refill -> release after refill must NOT activate new row 0.
    let row0_center = h.get_by_label(&label0).rect().center();
    h.input_mut().events.push(Event::PointerMoved(row0_center));
    h.input_mut().events.push(Event::PointerButton { pos: row0_center, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE });
    h.step();
    let epoch1 = h.state().views.active.board.pour_inspector.review_epoch();
    h.state_mut().session.execute(REFILL_ZONES, &json!({"board": target_board.board})).unwrap();
    assert_eq!(h.state().session.revision(), rev0);
    h.input_mut().events.push(Event::PointerButton { pos: row0_center, button: PointerButton::Primary, pressed: false, modifiers: Modifiers::NONE });
    h.run();
    assert!(h.state().views.active.board.pour_inspector.review_epoch() > epoch1);
    assert_eq!(
        h.state().views.active.board.pour_inspector.focused_island,
        None,
        "pointer release after same-revision refill must not activate replacement patch"
    );

    // (c) DRC supplemental warning row focus across same-revision refill + DRC re-run must not
    //     remain focused on the replacement row's widget ID.
    h.state_mut().views.active.board.pour_inspector.set_open(false);
    run_drc_to_completion(&mut h);
    h.state_mut().views.active.board.drc.show_pour_island_warnings = true;
    h.run();
    h.get_by_label(&label0).focus();
    h.run();
    assert!(h.get_by_label(&label0).is_focused());
    h.state_mut().session.execute(REFILL_ZONES, &json!({"board": target_board.board})).unwrap();
    run_drc_to_completion(&mut h);
    h.key_press(Key::Enter);
    h.run();
    assert_eq!(
        h.state().views.active.board.pour_inspector.focused_island,
        None,
        "stale DRC warning focus must not survive fill replacement to activate new row 0"
    );
}

/// 13 (F7): Drive the shared UI event path for keyboard activation (Enter/Space) of DRC warnings,
/// desktop vs browser host policy (`in_browser_keyboard`), and non-interception when a competing
/// text field or canvas tool owns keyboard input.
#[test]
fn keyboard_warning_activation_browser_event_routing_and_text_field_ownership() {
    let (mut h, _, _, _) = mixed_multilayer_board();
    let target_board = h.state().session.project().unwrap().board_target().unwrap();
    run_drc_to_completion(&mut h);
    let drc_status_before = h.state().views.active.board.drc.status(Some(target_board), &h.state().session);
    let drc_markers_before = h.state().views.active.board.drc.markers(Some(target_board), &h.state().session);
    h.state_mut().views.active.board.drc.show_pour_island_warnings = true;
    h.run();

    let entries = h.state().views.active.board.pour_inspector.island_entries().to_vec();
    assert!(entries.len() >= 2);
    let label0 = entries[0].accessible_label(h.state().preferences.units);
    let label1 = entries[1].accessible_label(h.state().preferences.units);

    // 1. Keyboard Enter on focused DRC warning activates exact patch 0 and opens Pour Inspector
    //    without altering native DRC status or markers.
    assert!(!h.state().views.active.board.pour_inspector.open);
    h.get_by_label(&label0).focus();
    h.run();
    h.key_press(Key::Enter);
    h.run();
    assert!(h.state().views.active.board.pour_inspector.open);
    assert_eq!(h.state().views.active.board.pour_inspector.focused_island.as_ref(), Some(&entries[0].target));
    assert_eq!(h.state().views.active.board.drc.status(Some(target_board), &h.state().session), drc_status_before);
    assert_eq!(h.state().views.active.board.drc.markers(Some(target_board), &h.state().session), drc_markers_before);

    // 2. Keyboard Space on focused DRC warning activates exact patch 1 without changing native DRC.
    let drc_rect = h.state().views.active.board.drc.rect;
    h.get_all_by_label(&label1).find(|node| drc_rect.contains(node.rect().center())).expect("DRC warning row 1").focus();
    h.run();
    h.key_press(Key::Space);
    h.run();
    assert_eq!(h.state().views.active.board.pour_inspector.focused_island.as_ref(), Some(&entries[1].target));
    assert_eq!(h.state().views.active.board.drc.status(Some(target_board), &h.state().session), drc_status_before);
    assert_eq!(h.state().views.active.board.drc.markers(Some(target_board), &h.state().session), drc_markers_before);

    // 3. Shared UI event routing: desktop unfocused blocks stepping; browser policy permits
    //    stepping through the real Pour Inspector event path even when `input.focused == false`.
    let pi_rect = h.state().views.active.board.pour_inspector.rect;
    h.get_all_by_label(&label1).find(|node| pi_rect.contains(node.rect().center())).expect("Pour Inspector island row 1").focus();
    h.run();
    h.state_mut().views.active.board.pour_inspector.in_browser_keyboard = false;
    h.input_mut().focused = false;
    h.key_press(Key::ArrowDown);
    h.run();
    assert_eq!(
        h.state().views.active.board.pour_inspector.focused_island.as_ref(),
        Some(&entries[1].target),
        "desktop mode with unfocused window must not step"
    );

    h.state_mut().views.active.board.pour_inspector.in_browser_keyboard = true;
    h.input_mut().focused = false;
    h.key_press(Key::ArrowDown);
    h.run();
    let expected_next = &entries[2 % entries.len()].target;
    assert_eq!(
        h.state().views.active.board.pour_inspector.focused_island.as_ref(),
        Some(expected_next),
        "browser mode must step through real UI event path even when OS window_focused is false"
    );

    // 4. Competing text field owning focus must prevent Pour Inspector from intercepting arrows.
    let mut text_harness = Harness::builder().with_context_setup(pcbcraft_chrome::install).with_size(Vec2::new(720.0, 480.0)).build_ui_state(
        |ui, (state, query): &mut (State, String)| {
            ui.horizontal(|ui| {
                let edit = ui.add(egui::TextEdit::singleline(query).hint_text("Search filter"));
                edit.widget_info(|| egui::WidgetInfo::labeled(egui::Role::TextInput, true, "Competing search field"));
            });
            let area = ui.available_rect_before_wrap();
            let mut panel = pcbcraft_chrome::workspace::panels::Panel::new(pcbcraft_chrome::workspace::panels::Position::Right);
            panel.want_full_height();
            state.show_card(
                ui,
                &mut panel,
                area,
                area,
                crate::editor_view::ViewId(1),
                &FillState::Ready,
                None,
                false,
                pcbcraft_chrome::units::Unit::Mm,
                false,
                true,
            );
        },
        (
            State {
                open: true,
                islands_expanded: true,
                in_browser_keyboard: true,
                rows: h.state().views.active.board.pour_inspector.rows.clone(),
                ..Default::default()
            },
            String::from("GND"),
        ),
    );
    text_harness.run();
    text_harness.get_by_label("Competing search field").focus();
    text_harness.run();
    assert!(text_harness.get_by_label("Competing search field").is_focused());
    text_harness.key_press(Key::ArrowDown);
    text_harness.run();
    assert_eq!(
        text_harness.state().0.highlighted,
        None,
        "Pour Inspector must not intercept ArrowDown while a competing text field owns keyboard focus"
    );
    assert_eq!(text_harness.state().0.focused_island, None);
}

/// 14 (F1): Switching a covered board view with a deferred island frame to Schematic parks its
/// board camera; running frames in Schematic must preserve ownership against the parked board
/// camera so refill or unfill from another pane cancels the parked stale island frame without
/// touching unrelated Schematic or newer board camera requests, and returning to Board + widening
/// never jumps to the stale patch.
#[test]
fn parked_board_deferred_island_frame_cancels_on_refill_unfill_without_touching_schematic_or_newer_board_frame() {
    let (mut h, _, _, _) = mixed_multilayer_board();
    let target = h.state().session.project().unwrap().board_target().unwrap();
    h.state_mut().preferences.panel_placement = crate::preferences::PanelPlacement::WindowEdges;
    h.state_mut().preferences.panel_style = pcbcraft_chrome::workspace::PanelStyle::Compact;
    let (other_pane, pcb_pane) = {
        use pcbcraft_chrome::editor::DockSide;
        let app = h.state_mut();
        let origin = app.views.active.id();
        let peer = app.views.open_at(origin, Some(DockSide::Right)).unwrap();
        let pcb = app.views.open_at(peer, Some(DockSide::Right)).unwrap();
        app.views.switch_workspace(peer, crate::editor_view::Workspace::Board, &app.session);
        app.views.switch_workspace(pcb, crate::editor_view::Workspace::Board, &app.session);
        if let Some(view) = app.views.view_mut(peer) {
            view.board.target = Some(target);
        }
        if let Some(view) = app.views.view_mut(pcb) {
            view.board.target = Some(target);
        }
        app.views.bind(pcb);
        (peer, pcb)
    };
    h.run();
    run_drc_to_completion(&mut h);
    h.state_mut().views.active.board.drc.show_pour_island_warnings = true;
    h.get_by_label("Collapse Properties").click();
    h.run();

    let defer_and_park_in_schematic = |h: &mut Harness<'_, PcbApp>| -> crate::canvas_camera::CameraState {
        h.state_mut().views.bind(pcb_pane);
        h.set_size(egui::vec2(720.0, 360.0));
        h.run();
        h.state_mut().refresh_pour_island_review();
        let cam_before = h.state().views.active.camera.saved_state();
        let entry = h.state().views.active.board.pour_inspector.island_entries()[0].clone();
        assert!(h.state_mut().focus_pour_island(entry.target.clone(), true));
        h.run();
        assert!(h.state().views.active.camera.has_pending_frame(), "covered board must defer island frame");
        assert!(h.state().views.active.board.pour_inspector.has_deferred_frame_hint());

        // Switch the same view to Schematic (parking the board camera) and run a full frame while
        // the active Schematic camera is empty — ownership of the parked board frame must survive.
        {
            let app = h.state_mut();
            app.views.switch_workspace(pcb_pane, crate::editor_view::Workspace::Schematic, &app.session);
        }
        h.run();
        assert!(
            h.state().views.view(pcb_pane).unwrap().board.pour_inspector.has_deferred_frame_hint(),
            "running a frame in Schematic must not drop ownership of the parked board island frame"
        );
        cam_before
    };

    // (a) Refill from another pane while parked in Schematic cancels the parked stale island frame
    //     and leaves an unrelated Schematic camera request intact.
    let cam_before = defer_and_park_in_schematic(&mut h);
    let sch_bounds = egui::Rect::from_center_size(egui::pos2(8.0, -6.0), egui::vec2(24.0, 24.0));
    assert!(h.state_mut().views.view_mut(pcb_pane).unwrap().camera.request_frame(sch_bounds));
    h.state_mut().views.bind(other_pane);
    h.state_mut().session.execute(REFILL_ZONES, &json!({"board": target.board})).unwrap();
    {
        let app = h.state_mut();
        app.views.sync(&app.session);
    }
    assert!(
        h.state().views.view(pcb_pane).unwrap().camera.has_pending_frame(),
        "stale board island cancellation must never cancel an unrelated Schematic camera frame"
    );
    assert!(
        !h.state().views.view(pcb_pane).unwrap().board.pour_inspector.has_deferred_frame_hint(),
        "refill while parked must clear Pour Inspector deferred-frame ownership and cue"
    );
    h.run();
    {
        let app = h.state_mut();
        app.views.switch_workspace(pcb_pane, crate::editor_view::Workspace::Board, &app.session);
        app.views.bind(pcb_pane);
    }
    assert!(!h.state().views.active.camera.has_pending_frame(), "parked stale board island frame must already be canceled on return");
    h.set_size(egui::vec2(1600.0, 900.0));
    h.run();
    assert_eq!(h.state().views.active.camera.saved_state(), cam_before, "widening after parked refill must not jump to the stale patch");

    // (b) Unfill from another pane while parked in Schematic cancels the parked stale island frame.
    let cam_before = defer_and_park_in_schematic(&mut h);
    h.state_mut().views.bind(other_pane);
    h.state_mut().session.execute(UNFILL_ZONES, &json!({"board": target.board})).unwrap();
    h.run();
    {
        let app = h.state_mut();
        app.views.switch_workspace(pcb_pane, crate::editor_view::Workspace::Board, &app.session);
        app.views.bind(pcb_pane);
    }
    assert!(!h.state().views.active.camera.has_pending_frame(), "parked stale board island frame must be canceled after unfill");
    h.set_size(egui::vec2(1600.0, 900.0));
    h.run();
    assert_eq!(h.state().views.active.camera.saved_state(), cam_before, "widening after parked unfill must not jump to the stale patch");

    // Restore ready fill for (c).
    h.state_mut().session.execute(REFILL_ZONES, &json!({"board": target.board})).unwrap();
    h.run();

    // (c) A newer non-island board frame queued before parking survives refill while parked and
    //     executes normally after switching back to Board and widening.
    h.state_mut().views.bind(pcb_pane);
    h.set_size(egui::vec2(720.0, 360.0));
    h.run();
    h.state_mut().refresh_pour_island_review();
    let entry = h.state().views.active.board.pour_inspector.island_entries()[0].clone();
    assert!(h.state_mut().focus_pour_island(entry.target.clone(), true));
    h.run();
    assert!(h.state().views.active.camera.has_pending_frame());
    let newer_board_bounds = egui::Rect::from_center_size(egui::pos2(16.0, -20.0), egui::vec2(18.0, 18.0));
    assert!(h.state_mut().views.active.camera.request_frame(newer_board_bounds));
    {
        let app = h.state_mut();
        app.views.switch_workspace(pcb_pane, crate::editor_view::Workspace::Schematic, &app.session);
    }
    h.run();
    h.state_mut().views.bind(other_pane);
    h.state_mut().session.execute(REFILL_ZONES, &json!({"board": target.board})).unwrap();
    h.run();
    {
        let app = h.state_mut();
        app.views.switch_workspace(pcb_pane, crate::editor_view::Workspace::Board, &app.session);
        app.views.bind(pcb_pane);
    }
    assert!(h.state().views.active.camera.has_pending_frame(), "stale island cancellation while parked must preserve a newer non-island board frame");
    h.set_size(egui::vec2(1600.0, 900.0));
    h.run();
    assert!(!h.state().views.active.camera.has_pending_frame(), "widening must settle the preserved newer board frame");
}

/// 15 (F2): Both immediate and deferred island framing check the achievable projected bounds
/// (including highlight stroke and copper-point marker clearance) against the actual uncovered
/// rectangle before consuming the request. A positive 2-point clear strip cannot contain a 100 mm
/// wide patch (4 points wide at MIN_ZOOM, plus halo/marker), so framing retains the token and
/// narrow cue until widened — in both normal and mirrored views — without altering native DRC
/// `Camera::frame_bounds` behavior.
#[test]
fn thin_positive_strip_defers_100mm_island_and_marker_until_widened_normal_and_mirrored() {
    let mut h = crate::tests::board_fill::board();
    h.set_size(egui::vec2(1280.0, 820.0));
    h.run();

    // Expand the board outline so a 100 mm x 100 mm floating copper patch (4.0 x 4.0 pt at
    // MIN_ZOOM = 0.005) stays completely inside the board and clear of all pads.
    let (front, outline_drawing, zone_id) = {
        let p = h.state().session.project().unwrap();
        let b = p.board_target().unwrap();
        let v = p.board_view(b).unwrap();
        let front = v.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)).unwrap().id;
        let outline_layer = v.layers().into_iter().find(|l| l.purpose == LayerPurpose::Outline).unwrap().id;
        let outline_drawing = v.drawings().into_iter().find(|d| d.layer == outline_layer && d.closed).unwrap().id;
        (front, outline_drawing, v.zones()[0].id)
    };
    let rev = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            pcbcraft_engine::board::drawing::SET_DRAWING,
            &json!({
                "drawing": outline_drawing,
                "points": rect_mm(-10, 140, -10, 140),
                "closed": true,
                "expected_revision": rev
            }),
        )
        .unwrap();
    let rev = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            SET_ZONE,
            &json!({
                "zone": zone_id,
                "points": rect_mm(20, 120, 20, 120),
                "holes": [],
                "options": Options { connection: Connection::Solid, priority: 2, ..Options::default() },
                "expected_revision": rev
            }),
        )
        .unwrap();
    let target = h.state().session.project().unwrap().board_target().unwrap();
    h.state_mut().session.execute(REFILL_ZONES, &json!({"board": target.board})).unwrap();
    h.state_mut().views.active.board.pour_inspector.set_open(true);
    h.state_mut().views.active.board.pour_inspector.islands_expanded = true;
    h.run();

    let entry = h
        .state()
        .views
        .active
        .board
        .pour_inspector
        .island_entries()
        .iter()
        .find(|e| e.target.key.zone == zone_id && e.target.key.layer == front)
        .expect("100 mm wide floating copper patch")
        .clone();
    assert!((entry.bounds_nm[2] - entry.bounds_nm[0]) >= 99_000_000.0, "expected ~100 mm wide island, got bounds {:?}", entry.bounds_nm);
    assert!(entry.location.is_some(), "expected verified copper point on 100 mm island");

    // 1. Direct clearance check (`frame_model_bounds_fitting`) and deferred settlement check on an
    //    exact positive 2-point strip and a positive 14-point strip (fits 4 pt copper + 5 pt halo,
    //    but NOT 16 pt marker) in both normal and mirrored views, plus unchanged native DRC
    //    `frame_bounds` behavior.
    let canvas = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(600.0, 500.0));
    let strip_2pt = egui::Rect::from_min_size(egui::pos2(299.0, 0.0), egui::vec2(2.0, 500.0));
    let strip_14pt = egui::Rect::from_min_size(egui::pos2(293.0, 0.0), egui::vec2(14.0, 500.0));
    let wide_uncovered = egui::Rect::from_min_size(egui::pos2(120.0, 40.0), egui::vec2(360.0, 420.0));
    assert!(strip_2pt.is_positive() && strip_14pt.is_positive());

    let [left, top, right, bottom] = entry.bounds_nm;
    let corners = [Point { x_nm: left.floor() as i64, y_nm: top.floor() as i64 }, Point { x_nm: right.ceil() as i64, y_nm: bottom.ceil() as i64 }];
    let clearance = crate::canvas_camera::FrameClearance {
        edge_pad: pcbcraft_chrome::board::ISLAND_HIGHLIGHT_EDGE_PAD,
        marker: entry.location.map(|loc| (loc, pcbcraft_chrome::board::ISLAND_HIGHLIGHT_MARKER_RADIUS)),
    };

    // Native DRC framing (`frame_bounds`) stays unchanged on a positive strip.
    let mut native_cam = crate::canvas_camera::Camera::default();
    native_cam.set_uncovered(canvas, strip_2pt);
    assert!(
        native_cam.frame_bounds(egui::Rect::from_center_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 160.0))),
        "native DRC frame_bounds behavior must remain unchanged"
    );

    for mirrored in [false, true] {
        h.state_mut().views.active.camera.set_mirrored(mirrored);
        h.state_mut().views.active.camera.set_zoom(1.0);
        h.state_mut().views.active.camera.center_on(Point { x_nm: 0, y_nm: 0 });
        // Stabilize camera on the positive 2-point strip.
        h.state_mut().views.active.camera.set_uncovered(canvas, strip_2pt);
        let cam_before = h.state().views.active.camera.saved_state();

        // Direct fitting helper rejects 2-point and 14-point strips without moving the camera.
        assert!(!h.state_mut().views.active.camera.frame_model_bounds_fitting(corners, clearance));
        assert_eq!(h.state().views.active.camera.saved_state(), cam_before);

        // `focus_pour_island` retains an authority-bound tracked request across the current layout
        // pass without flashing the narrow cue prematurely or moving the camera.
        assert!(h.state_mut().focus_pour_island(entry.target.clone(), false));
        let token = h.state().views.active.camera.pending_frame_token().expect("focus must retain pending frame token");
        assert!(!h.state().views.active.board.pour_inspector.has_deferred_frame_hint(), "cue waits for post-layout check");
        assert_eq!(h.state().views.active.camera.saved_state(), cam_before, "camera must not move before post-layout check");

        // First pass skips settling for post-selection layout; second pass checks the 2-point strip,
        // retains the token, and turns on the narrow cue without moving the camera.
        assert!(h.state_mut().views.active.camera.set_uncovered(canvas, strip_2pt));
        h.state_mut().views.active.camera.set_uncovered(canvas, strip_2pt);
        let pending = h.state().views.active.camera.pending_frame_token();
        let cannot_fit = h.state().views.active.camera.pending_frame_cannot_fit();
        h.state_mut().views.active.board.pour_inspector.sync_deferred_frame_hint(pending, cannot_fit);
        assert_eq!(pending, Some(token), "deferred settlement on 2-point strip must keep token");
        assert!(h.state().views.active.board.pour_inspector.has_deferred_frame_hint(), "deferred settlement on 2-point strip must show cue");
        assert_eq!(h.state().views.active.camera.saved_state(), cam_before);

        // Positive 14-point strip still cannot fit the 16-point copper-point marker halo -> must stay deferred.
        h.state_mut().views.active.camera.set_uncovered(canvas, strip_14pt);
        h.state_mut().views.active.camera.set_uncovered(canvas, strip_14pt);
        let pending = h.state().views.active.camera.pending_frame_token();
        let cannot_fit = h.state().views.active.camera.pending_frame_cannot_fit();
        h.state_mut().views.active.board.pour_inspector.sync_deferred_frame_hint(pending, cannot_fit);
        assert_eq!(pending, Some(token), "14-point strip cannot fit 16-point marker and must keep token");
        assert!(h.state().views.active.board.pour_inspector.has_deferred_frame_hint());
        assert_eq!(h.state().views.active.camera.saved_state(), cam_before);

        // Widening to a usable uncovered rectangle settles the deferred frame and keeps the
        // entire 100 mm patch + halo + marker strictly inside `wide_uncovered`.
        h.state_mut().views.active.camera.set_uncovered(canvas, wide_uncovered);
        h.state_mut().views.active.camera.set_uncovered(canvas, wide_uncovered);
        let pending = h.state().views.active.camera.pending_frame_token();
        let cannot_fit = h.state().views.active.camera.pending_frame_cannot_fit();
        h.state_mut().views.active.board.pour_inspector.sync_deferred_frame_hint(pending, cannot_fit);
        assert_eq!(pending, None, "widening must consume deferred island frame");
        assert!(!h.state().views.active.board.pour_inspector.has_deferred_frame_hint(), "widening must clear narrow cue");

        let a = h.state().views.active.camera.screen(Point { x_nm: left.floor() as i64, y_nm: top.floor() as i64 }, canvas);
        let b = h.state().views.active.camera.screen(Point { x_nm: right.ceil() as i64, y_nm: bottom.ceil() as i64 }, canvas);
        let mut painted = egui::Rect::from_two_pos(a, b).expand(pcbcraft_chrome::board::ISLAND_HIGHLIGHT_EDGE_PAD);
        if let Some(loc) = entry.location {
            let at = h.state().views.active.camera.screen(loc, canvas);
            let marker_size = egui::Vec2::splat(2.0 * pcbcraft_chrome::board::ISLAND_HIGHLIGHT_MARKER_RADIUS);
            painted = painted.union(egui::Rect::from_center_size(at, marker_size));
        }
        assert!(
            wide_uncovered.contains_rect(painted),
            "widened frame (mirrored={mirrored}) must keep 100 mm patch + clearance {painted:?} inside {wide_uncovered:?}"
        );
    }

    // 2. End-to-end UI harness check: use Compact WindowEdges in a 3-pane layout with only Pour
    //    Inspector docked in the PCB pane, resize until the real pane leaves a positive ~2-point
    //    clear strip beside Pour Inspector, trigger island focus in both normal and mirrored
    //    views, confirm deferral + narrow cue, then widen and assert the 100 mm patch + clearance
    //    stay outside every workspace card.
    h.state_mut().preferences.panel_placement = crate::preferences::PanelPlacement::WindowEdges;
    h.state_mut().preferences.panel_style = pcbcraft_chrome::workspace::PanelStyle::Compact;
    {
        use pcbcraft_chrome::editor::DockSide;
        let app = h.state_mut();
        let origin = app.views.active.id();
        let peer = app.views.open_at(origin, Some(DockSide::Right)).unwrap();
        let pcb = app.views.open_at(peer, Some(DockSide::Right)).unwrap();
        app.views.switch_workspace(pcb, crate::editor_view::Workspace::Board, &app.session);
        app.views.bind(pcb);
        app.views.active.board.target = Some(target);
        app.views.active.board.properties_panel_hidden = true;
        app.views.active.board.layers_panel_hidden = true;
        app.views.active.board.pour_inspector.set_open(true);
        app.views.active.board.pour_inspector.islands_expanded = true;
    }
    let find_strip_height = |h: &mut Harness<'_, PcbApp>, min_h: f32, max_h: f32| -> egui::Rect {
        let (mut lo, mut hi) = (400.0_f32, 950.0_f32);
        let mut strip_uncovered = egui::Rect::NOTHING;
        for _ in 0..16 {
            let mid = (lo + hi) * 0.5;
            h.set_size(egui::vec2(720.0, mid));
            h.run();
            let strip_canvas = h.state().views.active.camera.painted_rect().expect("strip canvas");
            strip_uncovered = pcbcraft_chrome::workspace::catalog::uncovered(strip_canvas, &h.state().views.active.canvas_cards);
            if strip_uncovered.is_positive() && strip_uncovered.height() >= min_h && strip_uncovered.height() <= max_h {
                break;
            }
            if strip_uncovered.height() < min_h {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        strip_uncovered
    };
    for mirrored in [false, true] {
        h.state_mut().views.active.camera.set_mirrored(mirrored);
        let strip_uncovered = find_strip_height(&mut h, 1.5, 3.0);
        assert!(
            strip_uncovered.is_positive() && strip_uncovered.height() <= 3.0,
            "expected a positive ~2-point clear strip below Pour Inspector, got {strip_uncovered:?} (cards={:?})",
            h.state().views.active.canvas_cards
        );

        let cam_before = h.state().views.active.camera.saved_state();
        assert!(h.state_mut().focus_pour_island(entry.target.clone(), false));
        h.run();
        assert!(h.state().views.active.camera.has_pending_frame(), "real positive thin strip (mirrored={mirrored}) must retain pending frame");
        assert!(
            h.state().views.active.board.pour_inspector.has_deferred_frame_hint(),
            "real positive thin strip (mirrored={mirrored}) must display narrow cue"
        );
        assert_eq!(h.state().views.active.camera.saved_state(), cam_before);

        h.set_size(egui::vec2(1600.0, 900.0));
        h.run();
        assert!(!h.state().views.active.camera.has_pending_frame());
        assert!(!h.state().views.active.board.pour_inspector.has_deferred_frame_hint());
        assert_island_projected_outside_cards(&h, &entry);
    }

    // 3 (F1): Fresh, expanded, unselected docked Pour Inspector with a ~24-point pre-click clear
    //    strip (wide enough to fit the 16-pt marker + 9-pt patch before selection, but NOT after
    //    the multi-line selected-patch details grow the card). Clicking the actual Next control
    //    must wait for the post-selection card layout and either frame patch + marker strictly
    //    outside all final cards OR retain a pending token + narrow cue that recovers on widening,
    //    in both normal and mirrored views.
    for mirrored in [false, true] {
        h.state_mut().views.active.camera.set_mirrored(mirrored);
        h.state_mut().views.active.cancel_pour_inspector_pending_frame();
        h.state_mut().views.active.board.pour_inspector.clear_island_focus();
        h.state_mut().views.active.board.pour_inspector.set_open(true);
        h.state_mut().views.active.board.pour_inspector.collapsed = false;
        h.state_mut().views.active.board.pour_inspector.islands_expanded = true;
        h.run();
        assert_eq!(h.state().views.active.board.pour_inspector.focused_island, None);

        let pre_strip = find_strip_height(&mut h, 22.0, 26.0);
        assert!(
            pre_strip.is_positive() && (22.0..=26.0).contains(&pre_strip.height()),
            "expected ~24-point pre-click clear strip below unselected Pour Inspector (mirrored={mirrored}), got {pre_strip:?} (cards={:?})",
            h.state().views.active.canvas_cards
        );
        // Confirm the pre-click strip WOULD have accepted immediate framing before the details grew.
        let mut pre_probe = h.state().views.active.camera.clone();
        assert!(
            pre_probe.frame_model_bounds_fitting(corners, clearance),
            "pre-click ~24-point strip (mirrored={mirrored}) must fit the 100 mm patch + marker before details expand"
        );
        let pre_card_height = h.state().views.active.board.pour_inspector.rect.height();
        let cam_before = h.state().views.active.camera.saved_state();

        h.get_by_label("Next copper island").click();
        h.run();

        assert_eq!(h.state().views.active.board.pour_inspector.focused_island.as_ref(), Some(&entry.target));
        assert!(
            h.state().views.active.board.pour_inspector.rect.height() > pre_card_height + 10.0,
            "selecting island details must grow the docked Pour Inspector card (before={pre_card_height}, after={})",
            h.state().views.active.board.pour_inspector.rect.height()
        );
        if h.state().views.active.camera.has_pending_frame() {
            assert!(
                h.state().views.active.camera.pending_frame_token().is_some(),
                "deferred frame after Next click (mirrored={mirrored}) must keep an owned token"
            );
            assert!(
                h.state().views.active.board.pour_inspector.has_deferred_frame_hint(),
                "deferred frame after Next click (mirrored={mirrored}) must show narrow cue"
            );
            assert_eq!(
                h.state().views.active.camera.saved_state(),
                cam_before,
                "deferred frame after Next click (mirrored={mirrored}) must leave camera unchanged until widened"
            );

            h.set_size(egui::vec2(1600.0, 900.0));
            h.run();
            assert!(!h.state().views.active.camera.has_pending_frame(), "widening after Next click must settle deferred frame");
            assert!(!h.state().views.active.board.pour_inspector.has_deferred_frame_hint(), "widening after Next click must clear cue");
            assert_island_projected_outside_cards(&h, &entry);
        } else {
            assert!(!h.state().views.active.board.pour_inspector.has_deferred_frame_hint());
            assert_island_projected_outside_cards(&h, &entry);
        }
    }
}

/// 16 (F1): Switching between two selected islands whose details blocks have different heights
/// (e.g. a visible layer vs a hidden layer adding the hidden-layer cue) via row click, Previous,
/// arrow step or DRC jump retains the tracked frame through the next settled panel layout so the taller
/// post-switch card never covers the newly framed patch, in both normal and mirrored views.
#[test]
fn switching_to_taller_island_details_waits_for_post_switch_layout() {
    let (mut h, front, back, _) = mixed_multilayer_board();
    let target = h.state().session.project().unwrap().board_target().unwrap();
    h.state_mut().preferences.panel_placement = crate::preferences::PanelPlacement::WindowEdges;
    h.state_mut().preferences.panel_style = pcbcraft_chrome::workspace::PanelStyle::Compact;
    {
        use pcbcraft_chrome::editor::DockSide;
        let app = h.state_mut();
        let origin = app.views.active.id();
        let peer = app.views.open_at(origin, Some(DockSide::Right)).unwrap();
        let pcb = app.views.open_at(peer, Some(DockSide::Right)).unwrap();
        app.views.switch_workspace(pcb, crate::editor_view::Workspace::Board, &app.session);
        app.views.bind(pcb);
        app.views.active.board.target = Some(target);
        app.views.active.board.properties_panel_hidden = true;
        app.views.active.board.layers_panel_hidden = true;
        app.views.active.board.pour_inspector.set_open(true);
        app.views.active.board.pour_inspector.islands_expanded = true;
    }
    h.run();

    // Run DRC once so the DrcJump trigger has a current check matching board, revision and fill.
    run_drc_to_completion(&mut h);
    h.state_mut().views.active.board.drc.show_pour_island_warnings = true;
    h.state_mut().views.active.board.drc.open = false;
    h.run();

    // Hide Bottom copper so selecting a Bottom island adds the extra hidden-layer cue line,
    // making its details block taller than a visible Top island's details block.
    h.state_mut().views.active.board.hidden_layers.insert(back.to_string());
    let entries = h.state().views.active.board.pour_inspector.island_entries().to_vec();
    let top_entry = entries.first().expect("first island").clone();
    let back_entry = entries.last().expect("last island").clone();
    assert_eq!(top_entry.target.key.layer, front, "expected first island on visible Top layer");
    assert_eq!(back_entry.target.key.layer, back, "expected last island on hidden Bottom layer");

    let [left, top, right, bottom] = back_entry.bounds_nm;
    let back_corners =
        [Point { x_nm: left.floor() as i64, y_nm: top.floor() as i64 }, Point { x_nm: right.ceil() as i64, y_nm: bottom.ceil() as i64 }];
    let back_clearance = crate::canvas_camera::FrameClearance {
        edge_pad: pcbcraft_chrome::board::ISLAND_HIGHLIGHT_EDGE_PAD,
        marker: back_entry.location.map(|loc| (loc, pcbcraft_chrome::board::ISLAND_HIGHLIGHT_MARKER_RADIUS)),
    };
    let top_label = top_entry.accessible_label(h.state().preferences.units);
    let back_label = back_entry.accessible_label(h.state().preferences.units);

    let calibrate_strip = |h: &mut Harness<'_, PcbApp>, target_gap: f32, drc_open: bool| -> egui::Rect {
        let mut window_h = 1500.0_f32;
        let mut strip = egui::Rect::NOTHING;
        for _ in 0..6 {
            h.set_size(egui::vec2(720.0, window_h));
            h.run();
            let canvas = h.state().views.active.camera.painted_rect().expect("canvas");
            strip = pcbcraft_chrome::workspace::catalog::uncovered(canvas, &h.state().views.active.canvas_cards);
            if strip.is_positive() && (target_gap - 2.0..=target_gap + 2.0).contains(&strip.height()) {
                break;
            }
            let pi_bottom = h.state().views.active.board.pour_inspector.rect.bottom();
            let drc_bottom = if drc_open { h.state().views.active.board.drc.rect.bottom() } else { 0.0 };
            let cards_bottom = pi_bottom.max(drc_bottom);
            let nav_reserve = if drc_open {
                h.state()
                    .views
                    .active
                    .canvas_cards
                    .iter()
                    .filter(|card| card.left() > canvas.left() + 1.0 && card.right() < canvas.right() - 1.0)
                    .map(|nav| canvas.bottom() - nav.top())
                    .fold(0.0_f32, f32::max)
            } else {
                0.0
            };
            let bottom_margin = window_h - canvas.bottom();
            window_h = (cards_bottom + nav_reserve + bottom_margin + target_gap).max(400.0);
        }
        strip
    };

    #[derive(Clone, Copy, Debug)]
    enum Trigger {
        RowClick,
        Previous,
        ArrowStep,
        DrcJump,
    }

    for mirrored in [false, true] {
        for trigger in [Trigger::RowClick, Trigger::Previous, Trigger::ArrowStep, Trigger::DrcJump] {
            let drc_open = matches!(trigger, Trigger::DrcJump);
            h.state_mut().views.active.camera.set_mirrored(mirrored);
            h.state_mut().views.active.cancel_pour_inspector_pending_frame();
            h.state_mut().views.active.board.pour_inspector.set_open(true);
            h.state_mut().views.active.board.pour_inspector.collapsed = false;
            h.state_mut().views.active.board.pour_inspector.islands_expanded = true;
            h.state_mut().views.active.board.drc.open = drc_open;
            h.state_mut().views.active.board.drc.show_pour_island_warnings = true;
            h.set_size(egui::vec2(1280.0, 900.0));
            h.run();

            // Start with the shorter Top island selected, then calibrate a ~22-pt strip below the
            // card (fits the Bottom island's marker/patch before the hidden-layer cue grows it).
            assert!(h.state_mut().focus_pour_island(top_entry.target.clone(), false));
            h.run();
            let pre_strip = calibrate_strip(&mut h, 22.0, drc_open);
            assert!(
                pre_strip.is_positive() && (20.0..=24.0).contains(&pre_strip.height()),
                "trigger={trigger:?} mirrored={mirrored} pre_strip={pre_strip:?} (pi={:?}, drc={:?}, cards={:?})",
                h.state().views.active.board.pour_inspector.rect,
                h.state().views.active.board.drc.rect,
                h.state().views.active.canvas_cards
            );
            let mut pre_probe = h.state().views.active.camera.clone();
            assert!(
                pre_probe.frame_model_bounds_fitting(back_corners, back_clearance),
                "pre-switch ~22-pt strip (trigger={trigger:?} mirrored={mirrored}) must fit Bottom island + marker before hidden-layer cue"
            );
            if matches!(trigger, Trigger::ArrowStep) {
                h.get_by_label(&top_label).focus();
                h.run();
            }
            let pre_height = h.state().views.active.board.pour_inspector.rect.height();
            let cam_before = h.state().views.active.camera.saved_state();

            match trigger {
                Trigger::RowClick => {
                    h.get_by_label(&back_label).click();
                }
                Trigger::Previous => {
                    h.get_by_label("Previous copper island").click();
                }
                Trigger::ArrowStep => {
                    h.key_press(Key::ArrowUp);
                }
                Trigger::DrcJump => {
                    let drc_rect = h.state().views.active.board.drc.rect;
                    assert!(drc_rect.is_positive(), "DRC card must be visible for DrcJump (mirrored={mirrored})");
                    h.get_all_by_label(&back_label)
                        .find(|node| drc_rect.contains(node.rect().center()))
                        .expect("DRC warning row for Bottom island")
                        .click();
                }
            }
            h.run();

            assert_eq!(
                h.state().views.active.board.pour_inspector.focused_island.as_ref(),
                Some(&back_entry.target),
                "trigger={trigger:?} mirrored={mirrored} must focus Bottom island"
            );
            assert!(
                h.state().views.active.board.pour_inspector.rect.height() > pre_height + 2.0,
                "hidden-layer cue must grow details height (trigger={trigger:?} mirrored={mirrored} before={pre_height} after={})",
                h.state().views.active.board.pour_inspector.rect.height()
            );
            if h.state().views.active.camera.has_pending_frame() {
                assert!(
                    h.state().views.active.camera.pending_frame_token().is_some(),
                    "trigger={trigger:?} mirrored={mirrored} must keep owned token"
                );
                assert!(
                    h.state().views.active.board.pour_inspector.has_deferred_frame_hint(),
                    "trigger={trigger:?} mirrored={mirrored} must show narrow cue"
                );
                assert_eq!(
                    h.state().views.active.camera.saved_state(),
                    cam_before,
                    "trigger={trigger:?} mirrored={mirrored} must leave camera unchanged until widened"
                );
                h.set_size(egui::vec2(1600.0, 1200.0));
                h.run();
                assert!(!h.state().views.active.camera.has_pending_frame(), "widening must settle deferred frame");
                assert!(!h.state().views.active.board.pour_inspector.has_deferred_frame_hint(), "widening must clear cue");
                assert_island_projected_outside_cards(&h, &back_entry);
            } else {
                assert!(!h.state().views.active.board.pour_inspector.has_deferred_frame_hint());
                assert_island_projected_outside_cards(&h, &back_entry);
            }
        }
    }
}

/// 17. With mixed Floating and Split copper warnings visible and a narrow top strip
///     (~300x96) above a floating Pour Inspector, framing a small 0.25 mm square patch must keep the
///     entire projected island, highlight halo and copper-point marker clear of both workspace cards
///     and the actual painted copper warning legend in normal and mirrored views — while preserving
///     normal top-left legend placement outside island review, relocating when another clear corner
///     exists, and leaving native DRC framing unchanged.
#[test]
fn floating_split_warning_legend_stays_clear_of_focused_small_patch_normal_and_mirrored() {
    use pcbcraft_chrome::workspace::panels::Position;

    let mut h = crate::tests::board_fill::board();
    h.set_size(egui::vec2(1280.0, 820.0));
    h.run();

    let (front, main_zone) = {
        let p = h.state().session.project().unwrap();
        let v = p.board_view(p.board_target().unwrap()).unwrap();
        let front = v.layers().into_iter().find(|l| l.purpose == LayerPurpose::Copper && l.side == Some(Side::Front)).unwrap().id;
        (front, v.zones()[0].id)
    };

    // Split main zone into Connected (left pad) and Split (right pad), and add a small 0.25 mm x
    // 0.25 mm Floating square zone on the same net inside the central gap so both "Floating copper"
    // and "Split / unanchored" appear in the painted warning legend.
    let rev = h.state().session.revision();
    h.state_mut()
        .session
        .apply(
            SET_ZONE,
            &json!({
                "zone": main_zone,
                "points": rect_mm(-6, 16, -7, 9),
                "holes": [rect_mm(2, 7, -6, 8)],
                "options": Options { connection: Connection::Solid, priority: 2, ..Options::default() },
                "expected_revision": rev
            }),
        )
        .unwrap();
    let net_target = {
        let p = h.state().session.project().unwrap();
        let v = p.board_view(p.board_target().unwrap()).unwrap();
        let line = v.ratsnest().unwrap().lines[0].clone();
        v.net_class_target_for_copper(&format!("{}:{}", line.from.footprint, line.from.pad.inspect()["pad"].as_str().unwrap())).unwrap().unwrap()
    };
    let rev = h.state().session.revision();
    let small_square = [[4_000_000, 0], [4_250_000, 0], [4_250_000, 250_000], [4_000_000, 250_000]].map(|[x_nm, y_nm]| Point { x_nm, y_nm });
    h.state_mut()
        .session
        .apply(
            ADD_ZONE,
            &json!({
                "target": net_target,
                "layer": front,
                "points": small_square,
                "options": Options { connection: Connection::Solid, priority: 1, ..Options::default() },
                "expected_revision": rev
            }),
        )
        .unwrap();
    let target = h.state().session.project().unwrap().board_target().unwrap();
    let small_zone_id = {
        let p = h.state().session.project().unwrap();
        p.board_view(target).unwrap().zones().iter().find(|z| z.id != main_zone).expect("small floating zone").id
    };
    h.state_mut().session.execute(REFILL_ZONES, &json!({"board": target.board})).unwrap();
    h.run();

    // Hide side panels so the narrow window exposes the exact top strip above a floating Inspector.
    h.state_mut().browser.open = false;
    h.state_mut().views.active.board.properties_panel_hidden = true;
    h.state_mut().views.active.board.layers_panel_hidden = true;
    h.state_mut().views.active.board.drc.open = false;
    h.state_mut().views.active.board.pour_inspector.set_open(false);
    h.set_size(egui::vec2(300.0, 760.0));
    h.run();

    // Normal non-review mode: both Floating and Split warnings paint the standard top-left legend.
    let canvas_before = h.state().views.active.camera.painted_rect().expect("painted board canvas");
    let expected_default = crate::board_fills::legend_rect(canvas_before, 2, None, &[]).expect("default 2-row legend rect");
    let (backdrop_before, labels_before) = painted_warning_legend(&h, canvas_before);
    assert_eq!(backdrop_before, Some(expected_default), "non-review legend must keep fixed top-left rect");
    let label_names: Vec<&str> = labels_before.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(label_names, ["Floating copper", "Split / unanchored"]);

    // Float Pour Inspector at y=96 spanning the lower canvas so the uncovered region is the
    // exact ~300x96 top strip above the floating Inspector.
    let panel_w = (canvas_before.width() - 24.0).max(240.0);
    let panel_h = (canvas_before.height() - 108.0).max(180.0);
    h.state_mut().views.active.panels[crate::workspace_panels::POURS] =
        pcbcraft_chrome::workspace::panels::Panel::from_state(pcbcraft_chrome::workspace::panels::PanelState {
            position: Position::Floating,
            at: Some([0.0, 96.0]),
            size: Some([panel_w, panel_h]),
            ..pcbcraft_chrome::workspace::panels::PanelState::default()
        });
    h.state_mut().views.active.board.pour_inspector.set_open(true);
    h.state_mut().views.active.board.pour_inspector.collapsed = false;
    h.state_mut().views.active.board.pour_inspector.islands_expanded = true;
    h.run();

    let entries = h.state().views.active.board.pour_inspector.island_entries().to_vec();
    let small_entry = entries
        .iter()
        .find(|e| e.target.key.zone == small_zone_id && e.connectivity.status == IslandStatus::Floating)
        .expect("0.25 mm floating square patch")
        .clone();
    assert!(entries.iter().any(|e| e.connectivity.status == IslandStatus::Split), "board must also include a Split patch");
    assert!(
        (small_entry.bounds_nm[2] - small_entry.bounds_nm[0]) <= 300_000.0 && (small_entry.bounds_nm[3] - small_entry.bounds_nm[1]) <= 300_000.0,
        "expected ~0.25 mm square patch, got bounds {:?}",
        small_entry.bounds_nm
    );

    for mirrored in [false, true] {
        h.state_mut().views.active.camera.set_mirrored(mirrored);
        h.state_mut().views.active.board.pour_inspector.clear_island_focus();
        h.set_size(egui::vec2(300.0, 760.0));
        h.run();

        let canvas = h.state().views.active.camera.painted_rect().expect("narrow canvas");
        let clear = pcbcraft_chrome::workspace::catalog::uncovered(canvas, &h.state().views.active.canvas_cards);
        assert!(
            clear.is_positive() && clear.width() <= 305.0 && (90.0..=102.0).contains(&clear.height()),
            "expected ~300x96 top strip above floating Inspector (mirrored={mirrored}), got {clear:?} (cards={:?})",
            h.state().views.active.canvas_cards
        );
        let default_legend = crate::board_fills::legend_rect(canvas, 2, None, &[]).expect("default legend rect");
        assert!(
            default_legend.contains(clear.center()),
            "strip center {:?} must fall inside the default top-left legend {default_legend:?} so the legend would otherwise cover the focused patch",
            clear.center()
        );

        assert!(h.state_mut().focus_pour_island(small_entry.target.clone(), false));
        h.run();

        assert!(!h.state().views.active.camera.has_pending_frame(), "small patch must settle in ~300x96 top strip (mirrored={mirrored})");
        assert!(!h.state().views.active.board.pour_inspector.has_deferred_frame_hint());
        // Must stay clear of BOTH workspace cards AND the actual painted warning legend.
        assert_island_projected_outside_cards(&h, &small_entry);
        let (narrow_legend, narrow_labels) = painted_warning_legend(&h, canvas);
        assert!(
            narrow_legend.is_none() && narrow_labels.is_empty(),
            "narrow ~300x96 strip with no clear corner must omit the warning legend instead of covering the focused patch (got {narrow_legend:?})"
        );

        // When the canvas is wider and the focused patch sits under the default top-left legend,
        // the legend relocates to another clear corner rather than disappearing or covering the patch.
        h.set_size(egui::vec2(820.0, 760.0));
        h.run();
        let wide_canvas = h.state().views.active.camera.painted_rect().expect("wide canvas");
        let wide_clear = pcbcraft_chrome::workspace::catalog::uncovered(wide_canvas, &h.state().views.active.canvas_cards);
        let patch_center = small_entry.location.expect("verified copper point on 0.25 mm square");
        let under_top_left = wide_canvas.left_top() + egui::vec2(90.0, 35.0);
        let shifted = {
            let cam = &h.state().views.active.camera;
            cam.unsnapped(cam.screen(patch_center, wide_canvas) + (wide_clear.center() - under_top_left), wide_canvas)
        };
        h.state_mut().views.active.camera.center_on(shifted);
        h.run();
        assert_island_projected_outside_cards(&h, &small_entry);
        let wide_default = crate::board_fills::legend_rect(wide_canvas, 2, None, &[]).expect("wide default legend");
        let (relocated_legend, relocated_labels) = painted_warning_legend(&h, wide_canvas);
        let relocated = relocated_legend.expect("wide canvas should relocate legend to a non-intersecting clear corner");
        assert_ne!(relocated, wide_default, "relocated legend must move away from the occupied top-left corner");
        assert_eq!(relocated_labels.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>(), ["Floating copper", "Split / unanchored"]);
        for card in &h.state().views.active.canvas_cards {
            assert!(!card.intersects(relocated), "relocated legend {relocated:?} must stay clear of card {card:?}");
        }

        // Clearing island focus restores the standard top-left legend immediately.
        h.state_mut().views.active.board.pour_inspector.clear_island_focus();
        h.run();
        let (restored_legend, restored_labels) = painted_warning_legend(&h, wide_canvas);
        assert_eq!(restored_legend, Some(wide_default), "clearing island focus must restore default top-left legend");
        assert_eq!(restored_labels.iter().map(|(s, _)| s.as_str()).collect::<Vec<_>>(), ["Floating copper", "Split / unanchored"]);
    }

    // Native DRC framing stays unchanged on the same narrow top strip.
    h.set_size(egui::vec2(300.0, 760.0));
    h.run();
    let narrow_canvas = h.state().views.active.camera.painted_rect().expect("narrow canvas");
    let narrow_clear = pcbcraft_chrome::workspace::catalog::uncovered(narrow_canvas, &h.state().views.active.canvas_cards);
    let mut native_cam = crate::canvas_camera::Camera::default();
    native_cam.set_uncovered(narrow_canvas, narrow_clear);
    assert!(native_cam.frame_bounds(egui::Rect::from_center_size(egui::pos2(0.0, 0.0), egui::vec2(16.0, 16.0))));
}

/// 18. A pour island jump keeps the camera when the layout changes later, although an earlier
///     DRC finding still has focus. Focusing a finding again lets DRC follow the layout.
#[test]
fn island_jump_keeps_the_camera_from_an_earlier_finding_when_the_layout_changes() {
    let (mut h, _, _, _) = mixed_multilayer_board();
    let target = h.state().session.project().unwrap().board_target().unwrap();
    run_drc_to_completion(&mut h);
    let at = h.state().views.active.board.drc.report().unwrap().violations[0].at;
    h.state_mut().focus_drc_finding(at, target, 0);
    h.run();
    assert_eq!(h.state().views.active.board.drc.focused(), Some(0));
    assert!(h.state().views.active.board.drc.follows_layout());

    let entry = h.state().views.active.board.pour_inspector.island_entries()[0].clone();
    assert!(h.state_mut().focus_pour_island(entry.target.clone(), true));
    h.run();
    assert_island_projected_outside_cards(&h, &entry);
    let framed = h.state().views.active.camera.saved_state();

    let size = h.ctx.content_rect().size();
    h.set_size(size + egui::vec2(240.0, 0.0));
    h.run();
    assert_eq!(h.state().views.active.board.drc.focused(), Some(0), "the finding keeps its focus");
    assert_eq!(h.state().views.active.camera.saved_state(), framed, "a wider window must not pull the view back to the finding");
    assert_eq!(h.state().views.active.board.pour_inspector.focused_island.as_ref(), Some(&entry.target));

    h.state_mut().focus_drc_finding(at, target, 0);
    assert!(h.state().views.active.board.drc.follows_layout());
}

/// 19. Personal layer-color edits and resets leave session revision and fill authority unchanged
///     while immediately refreshing cached island review swatches to match the pour table.
#[test]
fn layer_color_edit_updates_island_swatches_without_changing_fill_authority() {
    let (mut h, front, back, _) = mixed_multilayer_board();
    h.state_mut().views.active.board.pour_inspector.open = true;
    h.state_mut().views.active.board.pour_inspector.islands_expanded = true;
    h.run();
    let view = h.state().views.active.id();
    let initial_rev = h.state().session.revision();
    let initial_auth = h.state().views.active.board.pour_inspector.current_authority().cloned().expect("ready fill authority");
    let initial_epoch = h.state().views.active.board.pour_inspector.review_epoch();

    let front_entry = h
        .state()
        .views
        .active
        .board
        .pour_inspector
        .island_entries()
        .iter()
        .find(|entry| entry.target.key.layer == front)
        .expect("flagged top-layer island")
        .clone();
    let back_color_before = h
        .state()
        .views
        .active
        .board
        .pour_inspector
        .island_entries()
        .iter()
        .find(|entry| entry.target.key.layer == back)
        .expect("flagged bottom-layer island")
        .layer_color;
    let default_front_color = front_entry.layer_color;
    assert!(h.state_mut().focus_pour_island(front_entry.target.clone(), false));
    h.run();

    let custom_rgb = [35, 180, 130];
    let custom_color = egui::Color32::from_rgb(custom_rgb[0], custom_rgb[1], custom_rgb[2]);
    assert_ne!(default_front_color, custom_color);

    h.state_mut().set_layer_color(view, &front.to_string(), Some(custom_rgb)).unwrap();
    h.run();

    assert_eq!(h.state().session.revision(), initial_rev, "personal layer-color edits must leave session revision unchanged");
    assert_eq!(h.state().views.active.board.pour_inspector.current_authority(), Some(&initial_auth), "fill authority must stay unchanged");
    assert_eq!(h.state().views.active.board.pour_inspector.review_epoch(), initial_epoch, "review epoch must not churn on appearance edits");
    assert_eq!(
        h.state().views.active.board.pour_inspector.focused_island.as_ref(),
        Some(&front_entry.target),
        "focused island target must remain valid"
    );

    let front_row_color =
        h.state().views.active.board.pour_inspector.rows.iter().find(|row| row.key.layer == front).expect("top pour row").layer_color;
    assert_eq!(front_row_color, custom_color);
    for entry in h.state().views.active.board.pour_inspector.island_entries() {
        if entry.target.key.layer == front {
            assert_eq!(entry.layer_color, custom_color, "top-layer island swatch must match the custom layer color");
        } else if entry.target.key.layer == back {
            assert_eq!(entry.layer_color, back_color_before, "unedited bottom-layer island swatch must stay unchanged");
        }
    }

    // Resetting the override restores the default swatch while keeping fill authority intact.
    h.state_mut().set_layer_color(view, &front.to_string(), None).unwrap();
    h.run();
    assert_eq!(h.state().views.active.board.pour_inspector.current_authority(), Some(&initial_auth));
    assert_eq!(h.state().views.active.board.pour_inspector.review_epoch(), initial_epoch);
    for entry in h.state().views.active.board.pour_inspector.island_entries() {
        if entry.target.key.layer == front {
            assert_eq!(entry.layer_color, default_front_color, "resetting layer color must restore default island swatch");
        }
    }
}

/// 20. On an 800-point compact canvas with both left-docked Layers and right-docked Pour Inspector
///     visible, DRC relocation excludes the left column so DRC never overlaps Layers controls;
///     on a wider canvas with room between columns, DRC relocates cleanly beside Pour Inspector.
#[test]
fn compact_800pt_canvas_keeps_drc_off_left_docked_layers_when_pour_inspector_open() {
    let (mut h, _, _, _) = mixed_multilayer_board();
    run_drc_to_completion(&mut h);
    {
        let app = h.state_mut();
        app.preferences.panel_style = pcbcraft_chrome::workspace::PanelStyle::Compact;
        app.browser.open = false;
        app.properties_open = true;
        app.views.active.filters_open = true;
        app.views.active.board.layers_panel_hidden = false;
        app.views.active.board.layers_collapsed = false;
        app.views.active.board.pour_inspector.open = true;
        app.views.active.board.pour_inspector.collapsed = false;
        app.views.active.board.pour_inspector.islands_expanded = true;
        app.views.active.board.drc.open = true;
    }
    h.set_size(egui::vec2(800.0, 680.0));
    h.run();

    let canvas = h.state().views.active.camera.painted_rect().expect("compact 800pt canvas");
    let pours_rect = h.state().views.active.board.pour_inspector.rect;
    let drc_rect = h.state().views.active.board.drc.rect;
    assert!(pours_rect.is_positive(), "Pour Inspector must be visible on the right");
    let left_cards: Vec<egui::Rect> = h
        .state()
        .views
        .active
        .canvas_cards
        .iter()
        .copied()
        .filter(|card| *card != drc_rect && *card != pours_rect && card.left() <= canvas.left() + 8.0 && card.right() < pours_rect.left())
        .collect();
    assert!(!left_cards.is_empty(), "left-docked Layers column must be visible on 800pt compact canvas");
    if drc_rect.is_positive() {
        for left_card in &left_cards {
            assert!(
                !drc_rect.intersects(*left_card),
                "DRC card {drc_rect:?} must not overlap left-docked card {left_card:?} on an 800pt compact canvas"
            );
        }
        assert!(
            drc_rect.top() >= pours_rect.bottom() - 1.0,
            "without enough width between columns, DRC {drc_rect:?} must remain below Pour Inspector {pours_rect:?}"
        );
    }

    // On a wider compact canvas whose right column still leaves < 220 pt below Pour Inspector
    // (window height 560 pt) and >= 300 pt between Layers and Pour Inspector, DRC relocates
    // beside Pour Inspector without overlapping either column.
    h.set_size(egui::vec2(1280.0, 560.0));
    h.run();
    let wide_canvas = h.state().views.active.camera.painted_rect().expect("wide compact canvas");
    let wide_pours = h.state().views.active.board.pour_inspector.rect;
    let wide_drc = h.state().views.active.board.drc.rect;
    assert!(wide_drc.is_positive(), "DRC should relocate beside Pour Inspector when >= 300 pt remain between columns");
    let wide_left_cards: Vec<egui::Rect> = h
        .state()
        .views
        .active
        .canvas_cards
        .iter()
        .copied()
        .filter(|card| *card != wide_drc && *card != wide_pours && card.left() <= wide_canvas.left() + 8.0 && card.right() < wide_pours.left())
        .collect();
    assert!(!wide_left_cards.is_empty(), "left-docked Layers column must remain visible on 1280pt compact canvas");
    for left_card in &wide_left_cards {
        assert!(!wide_drc.intersects(*left_card), "relocated DRC {wide_drc:?} must stay clear of left card {left_card:?}");
    }
    assert!(
        wide_drc.right() <= wide_pours.left() + 1.0,
        "relocated DRC {wide_drc:?} must sit beside Pour Inspector {wide_pours:?} without overlapping it"
    );
}
