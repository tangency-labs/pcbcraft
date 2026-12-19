"""Measure committed track additions and width edits reaching the native copper preview."""

import json
import math
from pathlib import Path
import time


BODY = "Top copper preview"
SENSOR_TOP_RAIL = "043e5692-12de-45ca-8348-2fbf8dcb984f"
NARROW_WIDTH_NM = 250_000
NEW_TRACK_POINTS = [{"x_nm": 6_000_000, "y_nm": 13_000_000}, {"x_nm": 16_000_000, "y_nm": 13_000_000}]


def inspect_preview(control):
    """Read the visible mesh's surface area from the open SolidCraft model."""
    bodies = control.command("document.inspect", {"measure": True})["bodies"]
    copper, = [body for body in bodies if body["name"] == BODY]
    assert copper["visible"] and copper["measured_by"] == "mesh", copper
    return copper


def track_from(state):
    """Read the sample's 33.5 mm top copper rail and the board that owns it."""
    board, = state["project"]["boards"]
    track, = [row for row in board["tracks"] if row["id"] == SENSOR_TOP_RAIL]
    assert any(layer["id"] == track["layer"] and layer["purpose"] == "copper" and layer["side"] == "front"
               for layer in board["layers"]), track
    return board["id"], track


def check_fast_tracks(control, pump, *, inspect_copper=None, proof=None, leave_narrowed=False):
    """Verify track additions, width edits and Undo in the mesh within one second of commit.

    pump returns the guest revision applied on the native model. An optional
    inspect_copper callback reads the displayed copper body and its area_mm2.
    Use leave_narrowed to finish with an edit for the full CraftX check.
    """
    state = control.guest("project.inspect")
    board, initial = track_from(state)
    assert initial["width_nm"] == 350_000 and not initial["locked"], initial
    measure = inspect_copper or (lambda: inspect_preview(control))
    baseline = measure()["area_mm2"]
    assert math.isfinite(baseline) and baseline > 0, baseline
    timings = []

    def track_rows():
        active, = state["project"]["boards"]
        return {row["id"]: row for row in active["tracks"]}

    def original_area(area):
        return math.isclose(area, baseline, rel_tol=0, abs_tol=1e-5)

    def edit(label, command, params, expected_width, expected_area):
        nonlocal state
        start = time.perf_counter()
        reply = control.guest("engine.execute", {"command": command, "params": params, "inspect": False})
        committed = time.perf_counter()
        revision = reply["revision"]
        assert revision == state["revision"] + 1, (label, state["revision"], revision)

        deadline = committed + 1
        applied = now = None
        area = None
        while time.perf_counter() < deadline:
            if pump() == revision:
                if applied is None:
                    applied = time.perf_counter()
                copper = measure()
                area = copper["area_mm2"]
                if expected_area(area):
                    now = time.perf_counter()
                    break
            time.sleep(.01)
        assert now is not None and now < deadline, (f"{label}: native copper missed 1 s", revision, area, baseline)
        state = control.guest("project.inspect")
        assert state["revision"] == revision
        after_board, after = track_from(state)
        assert after_board == board and after == dict(initial, width_nm=expected_width), (initial, after)
        sample = {
            "operation": label,
            "revision": revision,
            "width_nm": expected_width,
            "mesh_area_mm2": area,
            "submit_to_readback_ms": round((now - start) * 1000, 1),
            "commit_reply_to_applied_ms": round((applied - committed) * 1000, 1),
            "commit_reply_to_readback_ms": round((now - committed) * 1000, 1),
        }
        timings.append(sample)
        print(f"{label}: updated native copper in {sample['commit_reply_to_readback_ms']:.1f} ms after commit reply.", flush=True)
        return reply

    def narrow(label):
        edit(label, "pcb.set_track_width", {
            "board": board, "tracks": [SENSOR_TOP_RAIL], "width_nm": NARROW_WIDTH_NM, "expected_revision": state["revision"],
        }, NARROW_WIDTH_NM, lambda area: area < baseline - 1)

    initial_tracks = track_rows()
    reply = edit("Draw a new 10 mm top copper track", "pcb.add_tracks", {
        "board": board, "layer": initial["layer"], "points": NEW_TRACK_POINTS,
        "width_nm": NARROW_WIDTH_NM, "expected_revision": state["revision"],
    }, initial["width_nm"], lambda area: area > baseline + 1)
    added_id, = reply["track_ids"]
    assert added_id not in initial_tracks and not reply["via_ids"] and not reply["replacement_track_ids"]
    remaining = track_rows()
    added = remaining.pop(added_id)
    assert (added["start"], added["end"]) == tuple(NEW_TRACK_POINTS)
    assert added["layer"] == initial["layer"] and added["width_nm"] == NARROW_WIDTH_NM
    assert remaining == initial_tracks
    timings[-1]["added_track_id"] = added_id
    edit("Undo new top copper track", "edit.undo", {}, initial["width_nm"], original_area)
    assert track_rows() == initial_tracks

    narrow("Top rail 350 → 250 µm")
    edit("Undo top rail width", "edit.undo", {}, initial["width_nm"], original_area)
    if leave_narrowed:
        narrow("Final top rail 250 µm for CraftX")
    if proof:
        (Path(proof) / "fast-track-timings.json").write_text(json.dumps(timings, indent=2) + "\n")
    return timings
