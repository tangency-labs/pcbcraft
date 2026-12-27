//! Tests for read-only disconnected copper island review in the Pour Inspector and the optional
//! supplemental Pour island warnings section in the DRC card.
use super::*;
use crate::{PcbApp, board_panels::pour_inspector::FillState};
use egui::{Key, Modifiers, Vec2};
use egui_kittest::{Harness, kittest::Queryable};
use pcbcraft_engine::{
    ADD_TRACKS, ADD_VIA, UNFILL_ZONES,
    board::{
        fill::{IslandStatus, REFILL_ZONES},
        setup::{LayerPurpose, Side},
        zones::{ADD_ZONE, Connection, Options, SET_ZONE},
    },
    persistence::encode_documents,
    schematic::Point,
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
        assert_eq!(
            island.region.contains([entry.location.x_nm, entry.location.y_nm]).unwrap(),
            Some(true),
            "location must lie strictly on retained copper"
        );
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
            a.location.y_nm,
            a.location.x_nm,
            a.target.island_index,
        );
        let kb = (
            b.stack_index,
            Reverse(b.priority),
            b.target.key.zone,
            bounds_sort_key(b.bounds_nm),
            b.location.y_nm,
            b.location.x_nm,
            b.target.island_index,
        );
        assert!(ka <= kb, "island order must be deterministic: {ka:?} vs {kb:?}");
    }
    assert!(entries.iter().any(|e| e.target.key.layer == front));
    assert!(entries.iter().any(|e| e.target.key.layer == back));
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
            location: Point { x_nm: 500_000, y_nm: 750_000 },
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
        assert_eq!(island.region.contains([entry.location.x_nm, entry.location.y_nm]).unwrap(), Some(true));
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
    assert!(vis[0].x_nm <= top_entries[0].location.x_nm && top_entries[0].location.x_nm <= vis[1].x_nm);
    assert!(vis[0].y_nm <= top_entries[0].location.y_nm && top_entries[0].location.y_nm <= vis[1].y_nm);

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
    assert!(vis_after[0].x_nm <= top_entries[1].location.x_nm && top_entries[1].location.x_nm <= vis_after[1].x_nm);
    assert!(vis_after[0].y_nm <= top_entries[1].location.y_nm && top_entries[1].location.y_nm <= vis_after[1].y_nm);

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
