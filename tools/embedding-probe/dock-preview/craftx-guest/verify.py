"""Run the local native placement relay, with an optional edit-and-refresh check."""
import fcntl
import importlib.util
import json
import math
import os
from pathlib import Path
import select
import signal
import subprocess
import sys
import time

root = Path(__file__).resolve().parent
checkout = root.parents[3]
proof = Path(os.environ["PCBCRAFT_CRAFTX_PROOF"])
snapshot = Path(os.environ["PCBCRAFT_CRAFTX_SNAPSHOT"])
exchange = proof / "board.craftx"
source = Path(os.environ["PCBCRAFT_CRAFTX_SOURCE"])


def load(name, path):
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


bridge = load("outline_bridge", checkout / "scripts" / "parametric-outline-bridge.py")
control = load("workspace_control", root.parent / "check-workspace.py")
assembly = load("fast_assembly", root / "fast-assembly.py")
placement_relay = load("placement_relay", root / "placement-relay.py")


def setup_views():
    control.host("ui.prefs", {"design_views_as_tabs": True})
    control.command("view.visual_style", {"style": "shaded"})
    electronics = control.command("tab.view.open", {"kind": "electronics", "window": 0, "reuse": True})["id"]
    model, = [view["id"] for view in control.command("tab.view.list")["views"] if view["kind"] == "model"]
    layout = control.command("tab.view.beside", {"id": model, "edge": "left", "window": 0})
    assert layout["shown"] == 2
    control.command("tab.view.activate", {"id": model})
    control.command("view.fit")
    time.sleep(.5)
    _, parts = bridge.read_exchange(exchange)
    bounds = json.loads(parts[bridge.BOARD])["bounds_mm"]
    target = [(lo + hi) / 2 for lo, hi in zip(bounds["min"], bounds["max"], strict=True)]
    # Keep the tops of the headers visible without hiding their references behind the pins.
    control.host("ui.camera", {"target": target, "yaw": -0.12, "pitch": 1.47, "distance": 65.0})
    control.command("tab.view.activate", {"id": electronics})
    control.wait(snapshot.is_file, "initial guest snapshot")
    if open_copy := os.environ.get("PCBCRAFT_PREVIEW_OPEN_COPY"):
        initial = control.guest("project.inspect")["revision"]
        control.guest("engine.execute", {"command": "file.open", "params": {"path": open_copy}})
        control.wait(lambda: control.guest("project.inspect")["revision"] > initial, "retained PCB snapshot")
        expected = placement_relay.packed_board(source.read_bytes())
        control.wait(lambda: placement_relay.packed_board(snapshot.read_bytes()) == expected, "retained snapshot publication")


def measured_board():
    return {body["name"]: body for body in control.command("document.inspect", {"measure": True})["bodies"]}


def checked_substrate(bodies):
    """Check the displayed layer order on the temporary mesh and the exact linked board."""
    ink = bodies[assembly.SILK_BODY]
    copper = bodies[assembly.COPPER_BODY]
    stock, = [bodies[name] for name in (assembly.STOCK_BODY, "Board substrate")
              if name in bodies and bodies[name]["visible"]]
    assert ink["visible"] and copper["visible"]
    for surface in (stock, copper):
        assert ink["bbox"]["min"][2] > surface["bbox"]["max"][2], (ink["bbox"], surface["bbox"])
    return stock


def check_dimension_ribbon(relay):
    """Use SolidCraft's ribbon and pointer to add both of main's placement dimensions."""
    def execute(command, params):
        return control.guest("engine.execute", {"command": command, "params": params, "inspect": False})

    state = control.guest("project.inspect")["project"]
    board = state["board"]["id"]
    names = {row["id"]: row["reference"] for row in state["components"]}
    footprints = {names[row["component"]]: row for row in state["board"]["footprints"] if row["component"] in names}
    view = next(row["id"] for row in control.guest("editor.inspect")["views"] if row["workspace"] == "board")
    options = {"board": board}

    def relations():
        return execute("pcb.relations", options)["relations"]

    def pick(part):
        point = {key: footprints[part][key] for key in ("x_nm", "y_nm")}
        # The dimension status bar changes the canvas fit after the ribbon command.
        # Wait for the same projected position across successive guest frames.
        previous = None

        def stable_projection():
            nonlocal previous
            at = execute("ui.project", {"view": view, "at": point})
            position = (at["layout"], at["x"], at["y"])
            stable = position == previous
            previous = position
            return at if stable else None

        at = control.wait(stable_projection, f"stable guest projection for {part}")
        assert at["uncovered"], (part, at)
        surface = control.wait(lambda: control.handle("electronics:canvas"), "host Electronics canvas")
        client = execute("ui.window", {"window": 0})["client"]
        control.host("ui.click", {"x": surface["x"] - client["width"] / 2 + at["x"],
                                  "y": surface["y"] - client["height"] / 2 + at["y"]})

    baseline = relations()
    results = []
    electronics, = [row["id"] for row in control.command("tab.view.list")["views"] if row["kind"] == "electronics"]
    control.command("tab.view.activate", {"id": electronics})
    control.wait(lambda: control.handle("electronics:route") and control.handle("electronics:via"), "routing ribbon")
    assert all(control.handle(f"electronics:{tool}") is None for tool in ("undo", "redo", "top", "bottom"))
    for handle, driving in (("electronics:dimension", False), ("electronics:driving-dimension", True)):
        control.command("tab.view.activate", {"id": electronics})
        control.click(handle)
        time.sleep(.15)
        pick("J2")
        time.sleep(.15)  # Let the guest consume the first pick before the next host frame.
        pick("J1")
        added = control.wait(lambda: [row for row in relations() if row not in baseline], "dimension from native ribbon")
        dimension, = added
        assert dimension["status"] == ("driving" if driving else "reference"), dimension
        result = {"ribbon": handle, "status": dimension["status"], "id": dimension["id"]}
        if driving:
            _, second = dimension["refs"]
            driven = f"footprint-{second['fp']}"
            assert driven == footprints["J1"]["id"], dimension
            before = control.guest("project.inspect")["revision"]
            bodies = measured_board()
            pin_name = next(name for name in bodies if name.startswith("J1 illustrative pin "))
            start = bodies[pin_name]["center_of_mass"]
            target = dimension["target_nm"]
            delta = 200_000
            edit = execute("pcb.edit_relation", {**options, "id": dimension["id"],
                           "edit": {"value_nm": abs(target) + delta}, "expected_revision": before})
            assert edit["moved"] == [driven], edit
            committed = time.perf_counter()

            def moved_reference():
                if relay.pump_fast() != edit["revision"]:
                    return False
                pin = measured_board()[pin_name]["center_of_mass"]
                axis = 0 if dimension["kind"] == "horizontal" else 1
                return math.isclose(abs(pin[axis] - start[axis]), delta / 1_000_000, abs_tol=1e-5)

            control.wait(moved_reference, "driving dimension's placement in the native model", timeout=2)
            result["native_placement_ms"] = round((time.perf_counter() - committed) * 1000, 1)
            execute("edit.undo", {})
        results.append(result)
        control.click("appbar:undo")
        control.wait(lambda: relations() == baseline, "dimension Undo")
        relay.pump_fast()
    return results


def check_silk(relay, footprint):
    """Move the reference across the mesh bounds, then undo before exact refresh."""
    def ink():
        measured = measured_board()
        assert not any(assembly.display_ink(name) for name in measured)
        checked_substrate(measured)
        return measured[assembly.SILK_BODY]

    original = ink()
    state = control.guest("project.inspect")
    def reference(state):
        return next(row for row in state["project"]["board"]["footprints"] if row["id"] == footprint)

    initial = reference(state)
    pin = next(name for name in measured_board() if name.startswith("J1 illustrative pin"))
    pin_bounds = measured_board()[pin]["bbox"]
    samples = []
    for label, command, params, moved in (
        ("Move R5 silkscreen", "pcb.set_footprint_reference_offset",
         {"footprint": footprint, "offset": {"x_nm": 40_000_000, "y_nm": 0}}, True),
        ("Undo R5 silkscreen move", "edit.undo", {}, False),
    ):
        if moved:
            params["expected_revision"] = state["revision"]
        revision = control.guest("engine.execute", {"command": command, "params": params})["revision"]
        committed = time.perf_counter()
        assert revision == state["revision"] + 1
        while time.perf_counter() - committed < 1:
            relay.pump_fast()
            if relay.pump_silk() == revision:
                updated = ink()
                difference = updated["bbox"]["max"][0] - original["bbox"]["max"][0]
                if (difference > 5 if moved else abs(difference) < 1e-6):
                    elapsed = (time.perf_counter() - committed) * 1000
                    assert elapsed < 1000 and updated["visible"] and updated["measured_by"] == "mesh"
                    assert math.isclose(updated["area_mm2"], original["area_mm2"], abs_tol=1e-5)
                    assert measured_board()[pin]["bbox"] == pin_bounds
                    samples.append({"operation": label, "commit_reply_to_readback_ms": round(elapsed, 1)})
                    print(f"{label}: a single visible silkscreen mesh updated in {elapsed:.1f} ms.", flush=True)
                    break
            time.sleep(.01)
        else:
            raise AssertionError(f"{label} did not update the native mesh within 1 second")
        state = control.guest("project.inspect")
        after = reference(state)
        assert all(after[key] == initial[key] for key in ("component", "x_nm", "y_nm", "rotation"))
        assert after.get("reference_offset") == (params["offset"] if moved else initial.get("reference_offset"))
    return samples


def check(relay):
    original_hash = bridge.digest(source.read_bytes())
    first, first_parts = bridge.read_exchange(exchange)
    original = measured_board()
    footprint_ink = {
        key: [name for name in names if name.startswith("Silkscreen reference ")]
        for key, names in json.loads(first_parts[bridge.META])["footprint_bodies"].items()
    }
    placements = json.loads(first_parts[bridge.BOARD])["placements"]
    assert footprint_ink and set(footprint_ink) == {part["id"] for part in placements}
    assert all(footprint_ink.values())
    colors = control.command("appearance.list")["bodies"]
    assert original[assembly.SILK_BODY]["visible"] and colors[assembly.SILK_BODY]["color"] == assembly.SILK_COLOR
    r5, = [row["id"] for row in json.loads(first_parts[bridge.BOARD])["placements"] if row["reference"] == "R5"]
    silk_samples = check_silk(relay, r5)
    dimensions = bool(os.environ.get("SOLIDCRAFT_PCBCRAFT_DIMENSIONS"))
    if os.environ.get("PCBCRAFT_DOCK_PREVIEW"):
        probe = load("dock_check", checkout / "scripts" / "check-dock-session.py")
        probe.check(control, proof)
        time.sleep(.75)  # Allow the redocked canvas to settle before projecting picks.
    dimension_samples = check_dimension_ribbon(relay) if dimensions else []
    verify = load("fast_update", root / "check-fast-update.py")
    def pump():
        revision = relay.pump_fast()
        relay.pump_copper()
        relay.pump_silk()
        relay.pump_stock()
        relay.pump_exact()
        return revision

    samples = verify.check_fast_updates(control, pump, proof=proof)
    control.wait(lambda: relay.pump_copper() == relay.revision, "copper after final J1 move")
    verify_tracks = load("fast_tracks", root / "check-fast-tracks.py")

    def pump_tracks():
        relay.pump_fast()
        revision = relay.pump_copper()
        relay.pump_silk()
        relay.pump_stock()
        relay.pump_exact()
        return revision

    track_samples = verify_tracks.check_fast_tracks(control, pump_tracks, proof=proof, leave_narrowed=True)
    verify_outline = load("fast_outline", root / "check-fast-outline.py")

    def pump_outline():
        relay.pump_fast()
        revision = relay.pump_stock()
        relay.pump_copper()
        relay.pump_silk()
        relay.pump_exact()
        return revision

    outline_samples = verify_outline.check_fast_outline(
        control, pump_outline, inspect_board=lambda: checked_substrate(measured_board()), proof=proof, leave_resized=True,
        use_dimensions=dimensions,
    )

    def exact_current():
        relay.pump_fast()
        relay.pump_copper()
        relay.pump_silk()
        relay.pump_stock()
        revision = relay.pump_exact()
        return revision > first["revision"] and relay.exact_stamp == relay.seen_stamp and relay.status_value == "current"

    control.wait(exact_current, "exact CraftX and SolidCraft convergence", timeout=45)
    manifest, parts = bridge.read_exchange(exchange)
    assert manifest["source_id"] == first["source_id"]
    assert first_parts[bridge.BODY] != parts[bridge.BODY], "the PTH substrate did not change"
    assert bridge.digest(source.read_bytes()) == original_hash
    before, after = map(json.loads, (first_parts[bridge.BOARD], parts[bridge.BOARD]))
    initial_j1, = [row for row in before["placements"] if row["reference"] == "J1"]
    final_j1, = [row for row in after["placements"] if row["reference"] == "J1"]
    x, y = initial_j1["origin_mm"]
    assert final_j1["origin_mm"] == [x + 1, y]
    final = measured_board()
    assert set(final) == set(original)
    assert math.isclose(final["Board substrate"]["bbox"]["max"][0],
                        original["Board substrate"]["bbox"]["max"][0] + 1, abs_tol=1e-6)
    assert final["Board substrate"]["visible"]
    for name, body in final.items():
        if name.startswith("J1 illustrative pin"):
            assert math.isclose(body["center_of_mass"][0], original[name]["center_of_mass"][0] + 1, abs_tol=1e-6)
    checked_substrate(final)
    assert not any(assembly.display_ink(name) for name in final)
    assert not math.isclose(final["Board substrate"]["center_of_mass"][0],
                            original["Board substrate"]["center_of_mass"][0], abs_tol=1e-6)
    assert not any(link["changed"] for link in control.command("component.links")["links"])
    window, = control.command("tab.window.list")["windows"]
    assert window["id"] == 0 and len(window["views"]) == 2
    control.wait(lambda: control.handle("electronics:canvas"), "Electronics still tiled after refresh")
    report = {"final_exchange_revision": manifest["revision"], "samples": samples, "track_samples": track_samples,
              "outline_samples": outline_samples, "silkscreen_samples": silk_samples, "exact_holes_changed": True,
              "visible_silkscreen_references": len(footprint_ink), "dimension_ribbon_samples": dimension_samples}
    (proof / "native-refresh.json").write_text(json.dumps(report, indent=2) + "\n")
    control.host("ui.screenshot", {"path": str(proof / "fast-placement-preview.png")})
    model, = [view["id"] for view in control.command("tab.view.list")["views"] if view["kind"] == "model"]
    control.command("tab.view.activate", {"id": model})
    control.host("ui.camera", {"yaw": 0.0, "pitch": math.pi / 2})
    control.host("ui.screenshot", {"path": str(proof / "silkscreen-top.png")})
    print("CraftX restored the exact resized, drilled substrate without moving J1 a second time.", flush=True)
    print(f"The native preview used one visible mesh for {len(footprint_ink)} front silkscreen references.", flush=True)


def follow(relay, host_pid):
    print("Model and Electronics are open side by side. Footprints, top copper, silkscreen, and the outline update live.", flush=True)
    last_error = None
    with os.fdopen(os.pidfd_open(host_pid), "rb") as host_process:
        watcher = select.poll()
        watcher.register(host_process, select.POLLIN)
        while not watcher.poll(35):
            try:
                relay.pump_fast()
                relay.pump_copper()
                relay.pump_silk()
                relay.pump_stock()
                relay.pump_exact()
                last_error = None
            except (OSError, RuntimeError, ValueError, subprocess.CalledProcessError) as error:
                if str(error) != last_error:
                    print(f"CraftX preview: {error}", file=sys.stderr, flush=True)
                    last_error = str(error)


def stop(_signal, _frame):
    raise SystemExit(0)


mode = sys.argv[1]
interactive = mode in {"craftx-preview", "craftx-attach"}
with (proof / "relay.lock").open("a") as lock:
    fcntl.flock(lock, fcntl.LOCK_EX | fcntl.LOCK_NB)
    if mode != "craftx-attach":
        setup_views()
    occurrences = json.loads((proof / "placement-occurrences.json").read_text())
    relay = placement_relay.Relay(control, bridge, assembly, proof, snapshot, source, occurrences)
    signal.signal(signal.SIGTERM, stop)
    try:
        if interactive:
            if mode == "craftx-attach":
                relay.resume()
            follow(relay, int(os.environ["PCBCRAFT_PREVIEW_HOST_PID"]))
        else:
            check(relay)
    finally:
        relay.close()
