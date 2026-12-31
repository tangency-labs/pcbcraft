"""Measure a committed Board Outline resize reaching the native substrate preview."""

import json
import math
from pathlib import Path
import time


PREVIEW = "Board substrate preview"
EXACT = "Board substrate"
NM_PER_MM = 1_000_000


def inspect_substrate(control):
    """Read the visible substrate's name, bounds, and measurement source."""
    bodies = control.command("document.inspect", {"measure": True})["bodies"]
    substrate, = [body for body in bodies if body["visible"] and body["name"] in (PREVIEW, EXACT)]
    return substrate


def outline_from(state):
    """Read the sample's single closed rectangular Board Outline."""
    board, = state["project"]["boards"]
    layer, = [row["id"] for row in board["layers"] if row["purpose"] == "outline"]
    outline, = [row for row in board["drawings"] if row["layer"] == layer]
    points = outline["points"]
    corners = {(point["x_nm"], point["y_nm"]) for point in points}
    xs, ys = {x for x, _ in corners}, {y for _, y in corners}
    assert outline["closed"] and not outline.get("arcs") and len(points) == 4
    assert len(xs) == len(ys) == 2 and corners == {(x, y) for x in xs for y in ys}
    return board["id"], outline


def bounds_match(observed, expected):
    return all(math.isclose(a, b, rel_tol=0, abs_tol=1e-5)
               for corner in ("min", "max") for a, b in zip(observed[corner], expected[corner], strict=True))


def check_fast_outline(control, pump, *, inspect_board=None, proof=None, leave_resized=False, use_dimensions=False):
    """Require a resized mesh under one second and verify the bounds after Undo.

    pump returns the PCBcraft revision applied on the native model. An optional
    inspect_board callback reads the visible substrate's name, measured_by and
    bbox. Leave the safe 1 mm expansion applied to verify full CraftX separately.
    """
    state = control.guest("project.inspect")
    board, initial = outline_from(state)
    measure = inspect_board or (lambda: inspect_substrate(control))
    original_bounds = measure()["bbox"]
    x_max = max(point["x_nm"] for point in initial["points"])
    assert math.isclose(original_bounds["max"][0], x_max / NM_PER_MM, abs_tol=1e-5), original_bounds
    resized = [dict(point, x_nm=x_max + NM_PER_MM) if point["x_nm"] == x_max else point for point in initial["points"]]
    expected_bounds = {"min": original_bounds["min"], "max": [original_bounds["max"][0] + 1, *original_bounds["max"][1:]]}
    timings = []

    def edit(label, command, params, points, expected, mesh_required):
        nonlocal state
        start = time.perf_counter()
        reply = control.guest("engine.execute", {"command": command, "params": params, "inspect": False})
        committed = time.perf_counter()
        revision = reply["revision"]
        assert revision == state["revision"] + 1, (label, state["revision"], revision)

        deadline = committed + 1
        applied = readback = None
        substrate = None
        while time.perf_counter() < deadline:
            if pump() == revision:
                if applied is None:
                    applied = time.perf_counter()
                substrate = measure()
                mesh = substrate["name"] == PREVIEW and substrate["measured_by"] == "mesh"
                if (mesh or not mesh_required) and bounds_match(substrate["bbox"], expected):
                    readback = time.perf_counter()
                    break
            time.sleep(.01)
        assert readback is not None and readback < deadline, (f"{label}: native substrate missed 1 s", revision, substrate, expected)

        state = control.guest("project.inspect")
        assert state["revision"] == revision
        after_board, after = outline_from(state)
        assert after_board == board and after == dict(initial, points=points), (initial, after)
        sample = {
            "operation": label,
            "revision": revision,
            "body": substrate["name"],
            "bbox_mm": substrate["bbox"],
            "submit_to_readback_ms": round((readback - start) * 1000, 1),
            "commit_reply_to_applied_ms": round((applied - committed) * 1000, 1),
            "commit_reply_to_readback_ms": round((readback - committed) * 1000, 1),
        }
        timings.append(sample)
        print(f"{label}: native substrate read back in {sample['commit_reply_to_readback_ms']:.1f} ms after commit reply.", flush=True)

    def resize(label):
        params = {"board": board, "drawing": initial["id"], "expected_revision": state["revision"]}
        if use_dimensions:
            width = x_max - min(point["x_nm"] for point in initial["points"])
            edit(label, "pcb.set_outline_dimension", {**params, "dimension": "width", "value_nm": width + NM_PER_MM},
                 resized, expected_bounds, mesh_required=True)
        else:
            edit(label, "pcb.set_drawing", {**params, "points": resized, "closed": True},
                 resized, expected_bounds, mesh_required=True)

    resize("Expand right board edge by 1 mm")
    edit("Undo outline resize", "edit.undo", {}, initial["points"], original_bounds, mesh_required=False)
    if leave_resized:
        resize("Final 1 mm expansion for CraftX")
    if proof:
        (Path(proof) / "fast-outline-timings.json").write_text(json.dumps(timings, indent=2) + "\n")
    return timings
