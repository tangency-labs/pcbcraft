"""Build the native placements and independent stock link from the CraftX preview."""
import json
import os
from pathlib import Path
import subprocess
import tempfile


def command(command_id, **params):
    return {"command": command_id, "params": params}


def visual_groups(bridge, parts):
    """Find the immutable stock bodies and the named bodies attached to each footprint."""
    metadata = json.loads(parts[bridge.META])
    colors = metadata["body_colors"]
    footprints = metadata["footprint_bodies"]
    body_names = [name for names in colors.values() for name in names]
    moving = [name for names in footprints.values() for name in names]
    if len(set(body_names)) != len(body_names) or len(set(moving)) != len(moving):
        raise ValueError("CraftX presentation assigns a body more than once.")
    if not set(moving).issubset(body_names):
        raise ValueError("A CraftX footprint names a body missing from the palette.")
    stock = set(body_names) - set(moving)
    if "Board substrate" not in stock or any(
        not name.startswith(("Top copper ", "Board silkscreen ")) and name != "Board substrate" for name in stock
    ):
        raise ValueError("The board reference contains an unassigned presentation body.")
    return colors, footprints, stock


def assign_colors(colors, bodies):
    return [command("appearance.assign", color=color, bodies=selected)
            for color, names in colors.items() if (selected := [name for name in names if name in bodies])]


def save_design(cli, output, step_bytes, recipe):
    """Author a local design in a fresh path from the supplied STEP and native commands."""
    output = Path(output).absolute()
    if output.exists():
        raise FileExistsError(output)
    with tempfile.TemporaryDirectory(prefix=".craftx-native-", dir=output.parent) as folder:
        step = Path(folder) / "pcb.step"
        report = step.with_suffix(".json")
        step.write_bytes(step_bytes)
        subprocess.run([cli, "run", "-", "--in", step, "--save", output,
                        "--quiet", "--results", "--json-out", report, "--param-check", "strict"],
                       input=json.dumps(recipe), text=True, check=True)
        return json.loads(report.read_text())


COPPER_BODY = "Top copper preview"
SILK_BODY = "Top silkscreen preview"
SILK_COLOR = "#f5f1de"
STOCK_BODY = "Board substrate preview"


def display_ink(name):
    return name.startswith(("Board silkscreen ", "Silkscreen reference ", "Silkscreen footprint "))


def build_stock(bridge, parts, solidcraft_cli, stage_path, *, full=False):
    """Keep the drilled solid independent of the copper and ink meshes."""
    if not full:
        recipe = [command("appearance.assign", color="#0d5945", bodies=["Board substrate"])]
        save_design(solidcraft_cli, stage_path, parts[bridge.BODY], recipe)
        return
    colors, _, _ = visual_groups(bridge, parts)
    names = {name for group in colors.values() for name in group}
    removed = sorted(name for name in names if name.startswith("Top copper ") or display_ink(name))
    visible = names.difference(removed)
    recipe = [command("solid.remove", bodies=removed)] if removed else []
    recipe.extend(assign_colors(colors, visible))
    save_design(solidcraft_cli, stage_path, parts[bridge.VISUAL], recipe)


def build_mesh(source, stage_path, mode):
    """Tessellate the current board or its top copper into native display geometry."""
    exporter = Path(__file__).resolve().parent.parent / "export-reference-joined"
    if binaries := os.environ.get("PCBCRAFT_PREVIEW_BIN_DIR"):
        exporter = Path(binaries) / exporter.name
    result = subprocess.run([exporter, mode, source, stage_path], capture_output=True, text=True, check=True)
    return json.loads(result.stdout)["triangles"] > 0


def insert_mesh(path, name):
    return command("file.insert_mesh", path=str(path), units="mm", origin=False, name=name)


def own_mesh(occurrence, body, color):
    """Put the display mesh in the PCB frame and give it its board appearance."""
    return [
        command("occurrence.reparent", occurrence=occurrence, parent="PCB Frame"),
        command("occurrence.move", occurrence=occurrence, space="local", to={"position": [0, 0, 0]}, move_grounded=True),
        command("appearance.assign", color=color, bodies=[body]),
    ]


def prepare(bridge, proof, initial_parts, solidcraft_cli):
    """Seed the local board frame and return the occurrence handle for every modeled footprint."""
    proof = Path(proof).resolve()
    stock_path = proof / "stock.sc"
    copper_path = proof / "copper.obj"
    silk_path = proof / "silkscreen.obj"
    colors, footprints, stock = visual_groups(bridge, initial_parts)
    placements = {entry["id"]: entry for entry in json.loads(initial_parts[bridge.BOARD])["placements"]}
    if not set(footprints).issubset(placements):
        raise ValueError("CraftX presentation names an unknown footprint.")

    build_stock(bridge, initial_parts, solidcraft_cli, stock_path)
    discarded = stock | {name for names in footprints.values() for name in names if display_ink(name)}
    frame = "PCB Frame"
    recipe = [
        command("solid.remove", bodies=sorted(discarded)),
        command("component.create", name=frame, grounded=True, activate=False),
        command("component.insert_design", path=str(stock_path), name="stock", parent=frame),
    ]
    mesh_steps = {}
    for key, path, flag, label, body, color in [
        ("copper", copper_path, "--top-copper-mesh", "Copper mesh", COPPER_BODY, "#266244"),
        ("silkscreen", silk_path, "--silkscreen-mesh", "Silkscreen mesh", SILK_BODY, SILK_COLOR),
    ]:
        if build_mesh(proof / "exact-input.pc", path, flag):
            mesh_steps[key] = len(recipe)
            recipe.extend([insert_mesh(path, label), *own_mesh(f"{label}:1", body, color)])
    footprints = {key: [name for name in names if name not in discarded] for key, names in footprints.items()}
    moving = {name for names in footprints.values() for name in names}
    recipe.extend(assign_colors(colors, moving))
    occurrence_steps = {}
    for footprint, names in footprints.items():
        if names:
            component = placements[footprint]["reference"]
            occurrence_steps[footprint] = len(recipe)
            recipe.extend([
                command("component.create", name=component, parent=frame, grounded=False, activate=False),
                command("component.move_bodies", component=component, bodies=names),
            ])
    results = save_design(solidcraft_cli, proof / "assembly.sc", initial_parts[bridge.VISUAL], recipe)
    return {
        "footprints": {footprint: results[step]["occurrence"] for footprint, step in occurrence_steps.items()},
        **{key: results[mesh_steps[key]]["component"] if key in mesh_steps else None
           for key in ("copper", "silkscreen")},
    }
