use super::*;

/// A UUID no other call in these tests returns.
fn fresh_id() -> Uuid {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    Uuid::from_u128(u128::from(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)))
}

fn p(x_nm: i64, y_nm: i64) -> Point {
    Point { x_nm, y_nm }
}

/// A straight track on `layer` from `start` to `end`, 0.2 mm wide.
fn track(layer: Uuid, start: Point, end: Point) -> Track {
    Track { id: fresh_id(), locked: false, layer, width_nm: 200_000, start, end }
}

/// The pointer's height above the track rounds down to whole 10 µm steps, on either side, and
/// nothing is asked for closer than one step.
#[test]
fn the_pointer_distance_sets_the_meander_height() {
    assert_eq!(height_nm(1_234_567.), Some(1_230_000));
    assert_eq!(height_nm(-1_234_567.), Some(1_230_000));
    assert_eq!(height_nm(10_000.), Some(10_000));
    assert_eq!(height_nm(9_999.), None);
    assert_eq!(height_nm(0.), None);
}

/// Left and right are the meander planner's: on screen with y down, looking from the start to the
/// end. A track drawn left to right has left above it; reversed, the sides swap. Both sides
/// ignore where the pointer is.
#[test]
fn the_pointer_side_follows_the_planner_convention() {
    let along = (p(0, 0), p(10_000_000, 0));
    let above = left_of(along, p(0, 0), p(5_000_000, -1_000_000));
    assert!((above - 1_000_000.).abs() < 1e-6, "{above}");
    assert_eq!(side(above, false), "left");
    assert_eq!(side(left_of(along, p(0, 0), p(5_000_000, 2_000_000)), false), "right");
    assert_eq!(side(left_of((p(10_000_000, 0), p(0, 0)), p(0, 0), p(5_000_000, -1_000_000)), false), "right");
    // Running down the screen, left is toward +x.
    assert_eq!(side(left_of((p(0, 0), p(0, 10_000_000)), p(0, 0), p(1_000_000, 5_000_000)), false), "left");
    assert_eq!(side(-5., true), "both");
}

/// A pair's offset is measured from its centerline, halfway between the two tracks, whichever way
/// the negative track runs.
#[test]
fn a_pair_measures_from_its_centerline() {
    let layer = fresh_id();
    let positive = track(layer, p(0, 0), p(10_000_000, 0));
    let negative = track(layer, p(10_000_000, 400_000), p(0, 400_000));
    let pair = Copper::Pair { pair: fresh_id(), positive, negative };
    // The centerline is at y = 0.2 mm; 1.2 mm above it is y = -1 mm.
    assert!((pair.offset_nm(p(5_000_000, -1_000_000)) - 1_200_000.).abs() < 1e-6);
    assert!(pair.offset_nm(p(5_000_000, 200_000)).abs() < 1e-6);
}

/// The partner of a pair track is the nearest parallel track of the same width and layer that
/// runs beside it; crossing, distant-but-not-overlapping, narrower or other-layer tracks are not.
#[test]
fn the_pair_partner_is_the_nearest_parallel_track_beside_it() {
    let layer = fresh_id();
    let own = track(layer, p(0, 0), p(10_000_000, 0));
    let near = track(layer, p(9_000_000, 400_000), p(1_000_000, 400_000));
    let far = track(layer, p(0, 900_000), p(10_000_000, 900_000));
    let crossing = track(layer, p(5_000_000, -1_000_000), p(5_000_000, 1_000_000));
    let beyond = track(layer, p(11_000_000, 300_000), p(20_000_000, 300_000));
    let mut narrow = track(layer, p(0, 200_000), p(10_000_000, 200_000));
    narrow.width_nm = 100_000;
    let other_layer = track(fresh_id(), p(0, 300_000), p(10_000_000, 300_000));
    let candidates = [far.clone(), crossing, beyond.clone(), narrow, other_layer, near.clone()];
    assert_eq!(partner_track(&own, PairRole::Positive, &candidates).map(|t| t.id), Some(near.id));
    assert_eq!(partner_track(&own, PairRole::Positive, [&far, &beyond]).map(|t| t.id), Some(far.id));
    assert!(partner_track(&own, PairRole::Positive, [&beyond]).is_none());
}

/// A short stub of the other net beside one end of a long track is not its partner, even when it
/// is nearer than the track that runs beside the whole length; a stub alone gives no partner.
#[test]
fn a_short_stub_beside_one_end_is_not_the_partner() {
    let layer = fresh_id();
    let own = track(layer, p(0, 0), p(20_000_000, 0));
    let stub = track(layer, p(0, 300_000), p(1_500_000, 300_000));
    let beside = track(layer, p(0, 600_000), p(20_000_000, 600_000));
    assert_eq!(partner_track(&own, PairRole::Positive, [&stub, &beside]).map(|t| t.id), Some(beside.id));
    assert!(partner_track(&own, PairRole::Positive, [&stub]).is_none());
    // Hovering the stub, the long track beside all of it is its partner.
    assert_eq!(partner_track(&stub, PairRole::Positive, [&own]).map(|t| t.id), Some(own.id));
}

/// A partner must be parallel as `pcb.tune_pair_length` requires, both ends within 2 nm of one
/// distance from the positive track's line. A nearer track that drifts 5 nm over its length,
/// within a small angle but refused by the command, does not hide an exactly parallel one
/// further out; alone it gives no partner, so the hovered track is tuned by itself.
#[test]
fn a_drifting_track_is_not_the_partner() {
    let layer = fresh_id();
    let own = track(layer, p(0, 0), p(10_000_000, 0));
    let drifted = track(layer, p(0, 300_000), p(10_000_000, 300_005));
    let exact = track(layer, p(0, 600_000), p(10_000_000, 600_000));
    assert_eq!(partner_track(&own, PairRole::Positive, [&drifted, &exact]).map(|t| t.id), Some(exact.id));
    assert!(partner_track(&own, PairRole::Positive, [&drifted]).is_none());
    // Hovering the negative track, the candidate is the positive one and its line is the reference.
    assert_eq!(partner_track(&own, PairRole::Negative, [&drifted, &exact]).map(|t| t.id), Some(exact.id));
    assert!(partner_track(&own, PairRole::Negative, [&drifted]).is_none());
}

/// A partner must lie within the edge-to-edge gap a coupled pair allows, as `pcb.tune_pair_length`
/// checks it: for 0.2 mm tracks the 1 mm floor. The other net's segment 4.5 mm away is not the
/// partner, so the hovered track is tuned by itself.
#[test]
fn a_distant_track_of_the_other_net_is_not_the_partner() {
    let layer = fresh_id();
    let own = track(layer, p(0, 0), p(20_000_000, 0));
    let distant = track(layer, p(0, -4_500_000), p(20_000_000, -4_500_000));
    assert!(partner_track(&own, PairRole::Positive, [&distant]).is_none());
    // 1 mm edge to edge is still coupled; just beyond it is not.
    let edge = track(layer, p(0, 1_200_000), p(20_000_000, 1_200_000));
    let beyond = track(layer, p(0, -1_210_000), p(20_000_000, -1_210_000));
    assert_eq!(partner_track(&own, PairRole::Positive, [&edge, &distant]).map(|t| t.id), Some(edge.id));
    assert!(partner_track(&own, PairRole::Positive, [&beyond]).is_none());
    // Wide tracks allow four widths: 0.5 mm tracks 2 mm apart edge to edge stay coupled.
    let mut wide = track(layer, p(0, 0), p(20_000_000, 0));
    wide.width_nm = 500_000;
    let mut wide_partner = track(layer, p(0, 2_500_000), p(20_000_000, 2_500_000));
    wide_partner.width_nm = 500_000;
    assert_eq!(partner_track(&wide, PairRole::Positive, [&wide_partner]).map(|t| t.id), Some(wide_partner.id));
}

/// The partner follows the coupled-run rule of `pcb.tune_pair_length` exactly, whichever track of
/// the pair is hovered: a track touching the hovered one (under 1 nm apart edge to edge) or just
/// beyond the widest coupled gap is no partner, so the hovered track is tuned by itself instead
/// of offering a pair the command refuses; a track at a valid gap is the partner.
#[test]
fn the_partner_gap_follows_the_pair_command_for_both_roles() {
    let layer = fresh_id();
    let own = track(layer, p(0, 0), p(10_000_000, 0));
    // 0.2 mm tracks 0.2 mm apart centre to centre touch edge to edge; 0.1 mm apart they overlap.
    let touching = track(layer, p(0, 200_000), p(10_000_000, 200_000));
    let overlapping = track(layer, p(10_000_000, -100_000), p(0, -100_000));
    // The widest coupled gap for 0.2 mm tracks is 1 mm edge to edge: 1.2 mm centre to centre.
    let beyond = track(layer, p(0, 1_200_001), p(10_000_000, 1_200_001));
    let valid = track(layer, p(10_000_000, -500_000), p(0, -500_000));
    for role in [PairRole::Positive, PairRole::Negative] {
        assert!(partner_track(&own, role, [&touching]).is_none(), "{role:?}");
        assert!(partner_track(&own, role, [&overlapping]).is_none(), "{role:?}");
        assert!(partner_track(&own, role, [&beyond]).is_none(), "{role:?}");
        assert_eq!(partner_track(&own, role, [&valid]).map(|t| t.id), Some(valid.id), "{role:?}");
        // A touching track nearer than the valid one does not hide it.
        assert_eq!(partner_track(&own, role, [&touching, &beyond, &valid]).map(|t| t.id), Some(valid.id), "{role:?}");
    }
}

/// The groups listing a member, in order, and the choice that G steps wraps around them.
#[test]
fn groups_hold_the_member_and_g_cycles_through_them() {
    let net = fresh_id();
    let (a, b, c) = (fresh_id(), fresh_id(), fresh_id());
    let member = Member::Net { net };
    let inspected = [
        json!({"id": a, "name": "RX", "members": [json!(member), {"kind": "net", "net": fresh_id()}]}),
        json!({"id": b, "name": "Other", "members": [{"kind": "net", "net": fresh_id()}]}),
        json!({"id": c, "name": "All", "members": [json!(member)]}),
    ];
    let groups = groups_of(&inspected, member);
    assert_eq!(groups, [Group { id: a, name: "RX".into() }, Group { id: c, name: "All".into() }]);
    assert_eq!(chosen(&groups, 0).map(|g| g.id), Some(a));
    assert_eq!(chosen(&groups, 1).map(|g| g.id), Some(c));
    assert_eq!(chosen(&groups, 2).map(|g| g.id), Some(a), "G wraps around");
    assert!(chosen(&[], 3).is_none());
    assert!(groups_of(&inspected, Member::Pair { pair: net }).is_empty());

    let mut tool = TuneTool::default();
    tool.next_group();
    assert_eq!(tool.choice, 0, "nothing to step without a target");
    let layer = fresh_id();
    let source = ViewInput::picture(BoardTarget { project: fresh_id(), board: fresh_id() });
    tool.target = Some(Target {
        source,
        copper: Copper::Track(track(layer, p(0, 0), p(1, 0))),
        name: "RXD2".into(),
        groups: groups.clone(),
        member: Some(member),
    });
    tool.next_group();
    assert_eq!(tool.group().map(|g| g.id), Some(c));
    tool.next_group();
    assert_eq!(tool.group().map(|g| g.id), Some(a));
}

/// A group target lets the command find the height and place that fit, whatever the pointer's
/// distance; without one the meander fills the segment at the pointer's height. The ribbon's spacing and sides go along, and only the dry run
/// carries `dry_run`.
#[test]
fn the_request_follows_the_group_and_the_options() {
    let (board, group, track) = (fresh_id(), fresh_id(), fresh_id());
    let member = json!({"kind": "net", "net": fresh_id()});
    let copper = json!({"track": track});
    let grouped = request(
        &copper,
        Some(&member),
        (-1_234_567., "right", 4_000_000),
        Options { spacing_nm: Some(300_000), min_height_nm: Some(100_000), max_height_nm: Some(800_000), pitch_nm: Some(2_000_000) },
        Some(group),
        (board, 7),
        true,
    )
    .unwrap();
    assert_eq!(
        grouped,
        json!({"track": track, "board": board, "expected_revision": 7, "amplitude_max_nm": 800_000, "side": "right",
            "spacing_nm": 300_000, "amplitude_min_nm": 100_000, "bump_pitch_nm": 2_000_000, "group": group, "member": member, "layout": "fit", "near_nm": 4_000_000, "dry_run": true})
    );
    let auto = |offset: f64| request(&copper, Some(&member), (offset, "left", 0), Options::default(), Some(group), (board, 7), true).unwrap();
    assert_eq!(auto(0.)["amplitude_max_nm"], json!(FIT_LIMIT_NM));
    assert_eq!(auto(0.), auto(3_000_000.), "the pointer's distance changes nothing, so nothing is planned again");
    let free = request(&copper, Some(&member), (2_000_000., "both", 4_000_000), Options::default(), None, (board, 7), false).unwrap();
    assert_eq!(
        free,
        json!({"track": track, "board": board, "expected_revision": 7, "amplitude_max_nm": 2_000_000, "side": "both",
            "add_length_nm": MOST_ADDED_NM, "at_most": true})
    );
    assert!(request(&copper, None, (5_000., "left", 0), Options::default(), None, (board, 7), true).is_none(), "too close to raise a bump");
    // Chosen heights come first: the smallest also right on the track, the largest also above 20 mm.
    let low = Options { min_height_nm: Some(300_000), ..Options::default() };
    assert_eq!(request(&copper, None, (5_000., "left", 0), low, None, (board, 7), true).unwrap()["amplitude_max_nm"], json!(300_000));
    let high = Options { max_height_nm: Some(30_000_000), ..Options::default() };
    let high = request(&copper, Some(&member), (0., "left", 0), high, Some(group), (board, 7), true).unwrap();
    assert_eq!(high["amplitude_max_nm"], json!(30_000_000));
}

/// The label gives the net, its length before and after and what is left to the group's target,
/// or the length added without a group; a refusal keeps its first part with lengths in the unit.
#[test]
fn the_label_reads_lengths_and_refusals() {
    let report = json!({"added_nm": 5_000_000, "length": {"before_nm": 41_200_000, "after_nm": 46_200_000, "target_nm": 46_200_000}});
    assert_eq!(label("RXD2", &report, Some("RX"), Unit::Mm), "RXD2 41.20 → 46.20 mm\ngroup RX 0.00 mm left");
    let short = json!({"added_nm": 3_000_000, "length": {"before_nm": 41_200_000, "after_nm": 44_200_000, "target_nm": 46_200_000}});
    assert_eq!(label("RXD2", &short, Some("RX"), Unit::Mm), "RXD2 41.20 → 44.20 mm\ngroup RX 2.00 mm left");
    let over = json!({"length": {"before_nm": 0, "after_nm": 46_500_000, "target_nm": 46_200_000}});
    assert!(label("RXD2", &over, Some("RX"), Unit::Mm).ends_with("0.30 mm over"));
    assert_eq!(label("RXD2", &json!({"added_nm": 5_000_000, "length": null}), None, Unit::Mm), "RXD2 +5.00 mm");
    assert_eq!(label("CLK", &json!({"added_nm": 2_540_000}), None, Unit::Mil), "CLK +100.0 mil");
    let one = json!({"added_nm": 5_000_000, "amplitude_nm": {"min": 799_999, "max": 800_000}, "bump_pitch_nm": null});
    assert_eq!(label("CLK", &one, None, Unit::Mm), "CLK +5.00 mm\nheight 0.80 mm");
    let several = json!({"added_nm": 5_000_000, "amplitude_nm": {"min": 799_999, "max": 800_000}, "bump_pitch_nm": 2_400_000});
    assert_eq!(label("CLK", &several, None, Unit::Mm), "CLK +5.00 mm\nheight 0.80, pitch 2.40 mm");

    let reason = "the meander would come 50000 nm from track abc (net GND), inside the 200000 nm clearance; lower amplitude_max_nm, change side";
    assert_eq!(readable(reason, Unit::Mm), "The meander would come 0.05 mm from track abc (net GND), inside the 0.20 mm clearance");
    assert_eq!(readable("inside the 254000 nm clearance", Unit::Mil), "Inside the 10.0 mil clearance");
}

/// Every figure of a list sharing one trailing unit is converted, at the label's precision, and
/// parameter names read as words, including names the tool has no wording for.
#[test]
fn refusals_convert_ranges_and_name_parameters_in_words() {
    assert_eq!(
        readable("the window is 1500000 to 1600000 nm, or 1000000, 2000000 and 3000000 nm wide", Unit::Mm),
        "The window is 1.50 to 1.60 mm, or 1.00, 2.00 and 3.00 mm wide"
    );
    assert_eq!(
        readable(
            "amplitude_min_nm must be at least 450000 nm (width plus spacing plus one corner cut) so the bump's corners keep the spacing",
            Unit::Mm
        ),
        "The smallest bump height must be at least 0.45 mm (width plus spacing plus one corner cut) so the bump's corners keep the spacing"
    );
    assert_eq!(readable("from_nm 0 to 5000000 nm leaves 0 nm for bumps", Unit::Mm), "From 0.00 to 5.00 mm leaves 0.00 mm for bumps");
    assert_eq!(readable("between 1 and 2 bumps", Unit::Mm), "Between 1 and 2 bumps", "counts without a unit stay");
    assert_eq!(readable("track abc (net clk_in) is 100000 nm away", Unit::Mm), "Track abc (net clk_in) is 0.10 mm away", "net names stay");
}

/// The planner refusals the pointer meets most say what to do there: move further out, lower the
/// spacing, or tune a longer stretch.
#[test]
fn common_refusals_say_what_to_do() {
    assert_eq!(
        readable("amplitude_max_nm 100000 nm is below the minimum amplitude 450000 nm", Unit::Mm),
        "Move further out: a bump needs at least 0.45 mm of height"
    );
    assert_eq!(
        readable("2403124 nm falls between 1 and 2 bumps within amplitudes 1500000 to 1600000 nm; widen the amplitude range", Unit::Mm),
        "2.40 mm to add falls between 1 and 2 bumps: move further out for 1, or lower the spacing for 2"
    );
    let short = "the segment is 1900000 nm long; one bump needs at least 2400000 nm with the straight track kept at the segment's ends";
    assert_eq!(readable(short, Unit::Mm), "One bump needs 2.40 mm of straight track: lower the spacing or tune a longer track");
    assert_eq!(
        readable(&format!("{short}; spacing_nm 328000 nm or less fits one"), Unit::Mm),
        "One bump needs 2.40 mm of straight track: set Spacing to 0.32 mm or less, or tune a longer track"
    );
    let full = "the side-by-side stretch of the two tracks holds at most 1 bumps, which add at most 2000000 nm at amplitude_max_nm \
        1000000 nm; 3000000 nm is needed. Raise amplitude_max_nm or tune a longer side-by-side stretch";
    assert_eq!(
        readable(full, Unit::Mm),
        "The side-by-side stretch of the two tracks holds 1 bump, 2.00 mm at this height; 3.00 mm is needed: move further out or tune a longer stretch"
    );
}

/// A refused request draws no meander, so the last good one cannot linger deeper than the label
/// says; a newer request dims it, a commit keeps it, and on the track itself nothing is drawn.
/// While a meander is drawn, the copper painter leaves out the tracks it replaces.
#[test]
fn a_refusal_leaves_no_earlier_meander_behind() {
    let (old, new) = (json!({"amplitude_max_nm": 1_000_000}), json!({"amplitude_max_nm": 2_000_000}));
    assert_eq!(shown_ink(&old, Some(&old), false, false), Some(true));
    assert_eq!(shown_ink(&old, Some(&new), false, false), Some(false), "dimmed while the newer request is planned");
    assert_eq!(shown_ink(&old, Some(&new), false, true), None, "refused: drawn not at all");
    assert_eq!(shown_ink(&old, Some(&old), true, true), Some(true), "a pending commit keeps its meander");
    assert_eq!(shown_ink(&old, None, false, false), None, "no height on the track itself");

    let layer = fresh_id();
    let original = track(layer, p(0, 0), p(10_000_000, 0));
    let mut tool = TuneTool { tool: true, unit: Unit::Mm, ..TuneTool::default() };
    tool.target = Some(Target {
        source: ViewInput::picture(BoardTarget { project: fresh_id(), board: fresh_id() }),
        copper: Copper::Track(original.clone()),
        name: "RXD2".into(),
        groups: Vec::new(),
        member: None,
    });
    tool.shown =
        Some(Shown { params: old.clone(), paths: vec![vec![original.start, original.end]], width_nm: original.width_nm, label: String::new() });
    tool.requested = Some(old);
    assert_eq!(tool.replaced(false, false), [original.id]);
    assert!(tool.replaced(false, true).is_empty(), "the straight track shows again after a refusal");
    assert_eq!(
        tool.refusal(Some("the meander would come 50000 nm from track abc")).as_deref(),
        Some("The meander would come 0.05 mm from track abc")
    );
    assert_eq!(tool.refusal(None), None);
    tool.off = Some("This track is locked. Unlock it to tune it.".into());
    assert_eq!(tool.refusal(None).as_deref(), Some("This track is locked. Unlock it to tune it."), "the tool's own advice stays");
}

/// A length option reads Auto or empty as no value and refuses zero.
#[test]
fn a_length_option_takes_auto_or_a_length() {
    assert_eq!(parse_option("Auto", Unit::Mm), Ok(None));
    assert_eq!(parse_option("  ", Unit::Mm), Ok(None));
    assert_eq!(parse_option("0.3", Unit::Mm), Ok(Some(300_000)));
    assert_eq!(parse_option("0.3 mm", Unit::Mil), Ok(Some(300_000)));
    assert!(parse_option("0", Unit::Mm).is_err());
    assert!(parse_option("wide", Unit::Mm).is_err());
    let mut field = Field::default();
    assert_eq!(field.label(Unit::Mm), "Auto");
    field.select("0.25", Unit::Mm).unwrap();
    assert!(field.select("0", Unit::Mm).is_err());
    assert_eq!(field.value_nm, Some(250_000), "refused text keeps the value");
}

/// A target stays only for the view input and active layer it was picked on: switching the active
/// layer drops it, so a later click cannot tune copper on a layer that is not being routed.
#[test]
fn a_target_is_dropped_when_its_layer_is_not_active() {
    let (layer, other) = (fresh_id(), fresh_id());
    let source = ViewInput::picture(BoardTarget { project: fresh_id(), board: fresh_id() });
    let target =
        Target { source, copper: Copper::Track(track(layer, p(0, 0), p(10_000_000, 0))), name: "RXD2".into(), groups: Vec::new(), member: None };
    let (active, switched) = (layer.to_string(), other.to_string());
    assert!(!stale(&target, Some(source), Some(&active)));
    assert!(stale(&target, Some(source), Some(&switched)), "another active layer");
    assert!(stale(&target, Some(source), None), "no active layer");
    assert!(stale(&target, None, Some(&active)), "no view input");
}

/// A dry run the preview has not adopted keeps the host repainting until it answers, and only
/// while the tool is armed; dropping the target, or the tool, forgets it with any unlatched click.
#[test]
fn an_unadopted_dry_run_waits_for_a_repaint() {
    let mut tool = TuneTool { tool: true, awaiting: true, click: Some(Pos2::ZERO), ..TuneTool::default() };
    assert!(tool.awaiting_preview());
    tool.drop_target();
    assert!(!tool.awaiting_preview());
    assert!(tool.click.is_none());
    tool.awaiting = true;
    tool.cancel();
    assert!(!tool.awaiting_preview(), "a disarmed tool waits for nothing");
}

/// A click latched on a request other than the shown meander's drops that meander, so the canvas
/// does not show geometry the click will not commit while it waits for its own dry run; a click on
/// the shown request keeps it. Either way the click waits on the latched request.
#[test]
fn a_click_on_another_request_drops_the_earlier_meander() {
    let earlier = json!({"amplitude_max_nm": 500_000, "side": "left", "dry_run": true});
    let clicked = json!({"amplitude_max_nm": 900_000, "side": "left", "dry_run": true});
    let shown = |params: &Value| Shown { params: params.clone(), paths: Vec::new(), width_nm: 200_000, label: String::new() };
    let mut tune = TuneTool { shown: Some(shown(&earlier)), ..TuneTool::default() };
    tune.latch(&clicked);
    assert!(tune.shown.is_none());
    assert_eq!(tune.pending.as_ref(), Some(&clicked));

    let mut tune = TuneTool { shown: Some(shown(&clicked)), ..TuneTool::default() };
    tune.latch(&clicked);
    assert_eq!(tune.shown.as_ref().map(|shown| &shown.params), Some(&clicked));
    assert_eq!(tune.pending.as_ref(), Some(&clicked));
}

/// While the pointer only changes the height, the dry run in progress is left to answer, so a
/// moving pointer cannot postpone the preview for ever. Another side or spacing replaces it.
#[test]
fn a_moving_pointer_waits_for_the_running_plan() {
    let planned = json!({"amplitude_max_nm": 500_000, "side": "left"});
    let mut tune = TuneTool { requested: Some(planned.clone()), awaiting: true, ..TuneTool::default() };
    assert!(tune.waits_for_answer(&json!({"amplitude_max_nm": 510_000, "side": "left"})));
    assert!(!tune.waits_for_answer(&planned));
    assert!(!tune.waits_for_answer(&json!({"amplitude_max_nm": 500_000, "side": "right"})));
    tune.awaiting = false;
    assert!(!tune.waits_for_answer(&json!({"amplitude_max_nm": 510_000, "side": "left"})), "answered: the next one is planned");
}

/// The place along the track is the pointer's projection in 0.1 mm steps, inside the track, also for
/// a track drawn at an angle; a pair is measured along its positive track.
#[test]
fn the_place_along_the_track_follows_the_pointer() {
    let layer = fresh_id();
    let flat = Copper::Track(track(layer, p(1_000_000, 0), p(11_000_000, 0)));
    assert_eq!(flat.near_nm(p(5_250_000, 3_000_000)), 4_200_000);
    assert_eq!((flat.near_nm(p(-9_000_000, 0)), flat.near_nm(p(90_000_000, 0))), (0, 10_000_000));
    let slanted = Copper::Track(track(layer, p(0, 0), p(3_000_000, 4_000_000)));
    assert_eq!(slanted.near_nm(p(1_530_000, 2_040_000)), 2_500_000);
    let (positive, negative) = (track(layer, p(2_000_000, 0), p(9_000_000, 0)), track(layer, p(0, 400_000), p(9_000_000, 400_000)));
    assert_eq!(Copper::Pair { pair: fresh_id(), positive, negative }.near_nm(p(3_000_000, 0)), 1_000_000);
}

/// The last refusal stays while the next request is planned, and clears once that is answered or
/// withdrawn, so the label does not alternate with a prompt.
#[test]
fn a_refusal_stays_until_the_next_answer() {
    let mut tool = TuneTool { tool: true, unit: Unit::Mm, ..TuneTool::default() };
    tool.target = Some(Target {
        source: ViewInput::picture(BoardTarget { project: fresh_id(), board: fresh_id() }),
        copper: Copper::Track(track(fresh_id(), p(0, 0), p(10_000_000, 0))),
        name: "RXD2".into(),
        groups: Vec::new(),
        member: None,
    });
    tool.requested = Some(json!({"amplitude_max_nm": 500_000}));
    tool.refuse("the meander would come 50000 nm from track abc");
    assert!(tool.refusal(None).is_some_and(|reason| reason.contains("0.05 mm")));
    tool.requested = Some(json!({"amplitude_max_nm": 600_000}));
    assert!(tool.refusal(None).is_some(), "still there while the next one is planned");
    tool.adopt(json!({"amplitude_max_nm": 600_000}), &json!({"tune_track_length": {"points": [], "added_nm": 1_000_000}}));
    assert_eq!(tool.refusal(None), None);
    tool.refuse("no room");
    assert!(tool.withdraw());
    assert_eq!(tool.refusal(None), None);
}

/// The side follows the pointer, except within a track width of the track, where it stays.
#[test]
fn the_side_holds_while_the_pointer_is_on_the_track() {
    let mut tool = TuneTool::default();
    assert_eq!(tool.side_for(50_000., 200_000), "left", "the first side is where the pointer is");
    assert_eq!(tool.side_for(-150_000., 200_000), "left");
    assert_eq!(tool.side_for(-250_000., 200_000), "right");
    assert_eq!(tool.side_for(150_000., 200_000), "right");
    tool.both_sides = true;
    assert_eq!(tool.side_for(900_000., 200_000), "both");
}
