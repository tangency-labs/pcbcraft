"""Measure committed PCB edits reaching the native SolidCraft placement preview."""

import json
import math
from pathlib import Path
import statistics
import time


PRECISION_MM = 1e-6


def header(state):
    """Return the sample board and J1's resolved footprint, including pin positions."""
    project = state["project"]
    component, = [item["id"] for item in project["components"] if item["reference"] == "J1"]
    board = project["board"]
    footprint, = [item for item in board["footprints"] if item["component"] == component]
    return board["id"], footprint


def inspect_header_pins(control):
    """Read bounds for the nine header pins from the open assembly."""
    bodies = control.command("document.inspect", {"measure": True})["bodies"]
    return {body["name"]: body["bbox"] for body in bodies if "illustrative pin" in body["name"]}


def assert_placement(pins, baseline, footprint):
    """Compare rendered pin centers to the PCB's resolved pads in the board frame."""
    assert set(pins) == set(baseline), ("header pins changed identity", pins.keys(), baseline.keys())
    actual_j1 = []
    for name, box in pins.items():
        initial = baseline[name]
        if name.startswith("J1 "):
            actual_j1.append(tuple((box["max"][i] + box["min"][i]) / 2 for i in range(2)))
            for corner in ("min", "max"):
                assert math.isclose(box[corner][2], initial[corner][2], abs_tol=PRECISION_MM), (name, box, initial)
        else:
            for corner in ("min", "max"):
                assert all(math.isclose(a, b, abs_tol=PRECISION_MM) for a, b in zip(box[corner], initial[corner])), (name, box, initial)
    def order(point):
        return tuple(round(value, 6) for value in point)

    expected_j1 = sorted(((pin["x_nm"] / 1_000_000, -pin["y_nm"] / 1_000_000) for pin in footprint["pins"]), key=order)
    actual_j1.sort(key=order)
    assert len(actual_j1) == len(expected_j1) == 2
    for actual, expected in zip(actual_j1, expected_j1):
        assert all(math.isclose(a, b, abs_tol=PRECISION_MM) for a, b in zip(actual, expected)), (actual_j1, expected_j1)


def check_fast_updates(control, pump_fast, *, inspect_pins=None, proof=None):
    """Require each committed translation, rotation and Undo to appear within one second.

    pump_fast returns the guest revision represented by the applied preview.
    inspect_pins can override the default document inspection when the preview
    provides a separate viewport readback. Leave J1 shifted 1 mm right for the
    caller to verify that the full CraftX geometry converges to the same pose.
    """
    state = control.guest("project.inspect")
    board, initial = header(state)
    footprint = initial["id"]
    measure = inspect_pins or (lambda: inspect_header_pins(control))
    baseline = measure()
    assert len(baseline) == 9
    assert_placement(baseline, baseline, initial)
    samples = []

    def apply(label, command, params):
        nonlocal state
        start = time.perf_counter()
        revision = control.guest("engine.execute", {"command": command, "params": params, "inspect": False})["revision"]
        committed = time.perf_counter()
        assert revision == state["revision"] + 1, (label, state["revision"], revision)
        applied = None
        deadline = committed + 1.0
        while time.perf_counter() < deadline:
            if pump_fast() == revision:
                applied = time.perf_counter()
                break
            time.sleep(0.01)
        assert applied is not None and applied < deadline, f"{label}: revision {revision} missed the 1 s placement target"
        observed = measure()
        verified = time.perf_counter()
        assert verified < deadline, f"{label}: native pin readback missed the 1 s target"
        state = control.guest("project.inspect")
        assert state["revision"] == revision, (label, state["revision"], revision)
        assert_placement(observed, baseline, header(state)[1])
        sample = {
            "operation": label,
            "revision": revision,
            "submit_to_applied_ms": round((applied - start) * 1000, 1),
            "commit_reply_to_applied_ms": round((applied - committed) * 1000, 1),
            "commit_reply_to_pin_readback_ms": round((verified - committed) * 1000, 1),
        }
        samples.append(sample)
        print(f"{label}: applied in {sample['commit_reply_to_applied_ms']:.1f} ms after commit reply.", flush=True)

    def move(label, dx_nm, dy_nm):
        apply(label, "pcb.move_items", {
            "board": board, "items": {"footprints": [footprint]},
            "dx_nm": dx_nm, "dy_nm": dy_nm, "expected_revision": state["revision"],
        })

    move("J1 +1 mm X", 1_000_000, 0)
    move("J1 +0.3 mm Y", 0, 300_000)
    current = header(state)[1]
    apply("Rotate J1 90°", "pcb.set_footprint_transform", {
        "board": board, "footprint": footprint, "x_nm": current["x_nm"], "y_nm": current["y_nm"],
        "rotation": (current["rotation"] + 90) % 360, "expected_revision": state["revision"],
    })
    for label in ("Undo rotation", "Undo Y move", "Undo X move"):
        apply(label, "edit.undo", {})
    assert header(state)[1] == initial, "Undo did not restore J1's authored placement"
    move("Final J1 +1 mm X for CraftX", 1_000_000, 0)

    elapsed = [sample["commit_reply_to_applied_ms"] for sample in samples]
    if proof:
        (Path(proof) / "fast-placement-timings.json").write_text(json.dumps(samples, indent=2) + "\n")
    print(f"Fast placement median {statistics.median(elapsed):.1f} ms, range {min(elapsed):.1f}–{max(elapsed):.1f} ms.", flush=True)
    return samples
