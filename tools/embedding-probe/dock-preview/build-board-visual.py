"""Build a visual reference of the sample using its resolved PCB tracks and footprints."""
import argparse
import json
import math
import os
from pathlib import Path
import subprocess
from zipfile import ZipFile

import visual_silkscreen

root = Path(__file__).resolve().parent
project_root = root.parents[2]
parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--exchange-parts", nargs=3, type=Path, metavar=("PROJECT", "STEP", "META"))
parser.add_argument("--stem", default="sensor-node-visual", help="New output basename")
parser.add_argument("--header-exposed-mm", type=float, default=6.0, help="Illustrative exposed J-header pin length above the housing")
args = parser.parse_args()
if not 0 < args.header_exposed_mm <= 50:
    parser.error("header exposure must be positive and at most 50 mm")
if Path(args.stem).name != args.stem or args.stem in ("", ".", ".."):
    parser.error("use a basename for --stem")
header_exposed_nm = round(args.header_exposed_mm * 1_000_000)
archive = args.exchange_parts[0] if args.exchange_parts else project_root / "examples/sensor-node.pc"
request = {"jsonrpc": "2.0", "id": 1, "method": "tools/call",
           "params": {"name": "inspect_project", "arguments": {}}}
cli_dir = Path(os.environ["PCBCRAFT_PREVIEW_BIN_DIR"])
reply = subprocess.check_output([cli_dir / "pcbcraft-cli", "mcp", "--read-only", "--project", archive],
                                input=json.dumps(request) + "\n", text=True)
inspection = json.loads(json.loads(reply)["result"]["content"][0]["text"])
state = inspection["project"]
references = {row["id"]: row["reference"] for row in state["components"]}
board, = state["boards"]
assert board["id"] == state["board"]["id"]
top, = (row["id"] for row in board["layers"] if row["purpose"] == "copper" and row["side"] == "front")
with ZipFile(archive) as packed:
    definitions = {}
    for name in packed.namelist():
        if name.startswith("library/footprints/") and name.endswith(".json"):
            definition = json.loads(packed.read(name))
            definitions[(definition["library"], definition["id"], definition["revision"])] = definition

overlay = []
footprint_bodies = {}
colors = {"#0d5945": ["Board substrate"]}
# Keep the overlay names previously allocated after the straight trace boxes so existing
# linked component bodies retain their names when this reference is refreshed.
legacy_track_count = sum(track["layer"] == top and track["start"] != track["end"] for track in board["tracks"])


def box(kind, color, x, y, z, width, depth, height, angle):
    name = f"{kind} {legacy_track_count + len(overlay) + 1:03d}"
    values = (x, y, z, width, depth, height, angle * 1000)
    overlay.append(name + "\t" + " ".join(str(round(value)) for value in values))
    colors.setdefault(color, []).append(name)


def segment(kind, color, a, b, width, z, height):
    x0, y0 = a
    x1, y1 = b
    span = math.hypot(x1 - x0, y1 - y0)
    if span > 0:
        box(kind, color, (x0+x1)/2, (y0+y1)/2, z, span, width, height, math.degrees(math.atan2(y1-y0, x1-x0)))


def board_point(point):
    return point["x_nm"], -point["y_nm"]


for part in state["board"]["footprints"]:
    if part["side"] != "front":
        continue
    first_body = len(overlay)
    definition = definitions[part["library"], part["definition"], part["definition_revision"]]
    pads = {pad["number"]: pad for pad in definition["pads"]}
    for pin in part["pins"]:
        pad = pads[pin["pad"]["pad"]]
        if pad.get("drill") or pad.get("drill_nm") or part["definition"].startswith("header"):
            continue
        if top in pin["copper_layers"].get("layers", []):
            x, y = board_point(pin)
            box("Land", "#c3a86a", x, y, 34_000, pad["width_nm"], pad["height_nm"], 33_000, part["rotation"] + pad.get("rotation", 0))
    origin = board_point(part)
    angle = math.radians(part["rotation"])
    s, c = math.sin(angle), math.cos(angle)
    def place(point):
        x, y = board_point(point)
        return origin[0]+c*x-s*y, origin[1]+s*x+c*y
    for path in definition.get("silkscreen", []):
        points = [place(point) for point in path["points"]]
        if points and path.get("closed"):
            points.append(points[0])
        for start, end in zip(points, points[1:]):
            segment("Silkscreen", "#d7e5d8", start, end, 90_000, 62_000, 18_000)
    package = part["definition"]
    if package.startswith("header"):
        # Use measured pin-centre ranges to orient the illustrative connector housing.
        points = [board_point(pin) for pin in part["pins"]]
        dx = max(p[0] for p in points) - min(p[0] for p in points)
        dy = max(p[1] for p in points) - min(p[1] for p in points)
        x = sum(p[0] for p in points) / len(points)
        y = sum(p[1] for p in points) / len(points)
        reference = references[part["component"]]
        housing_base_nm = 80_000
        housing_height_nm = 2_300_000
        box(f"{reference} illustrative header", "#292b32", x, y, housing_base_nm, dx + 2_400_000, dy + 2_400_000, housing_height_nm, 0)
        for x, y in points:
            box(f"{reference} illustrative pin", "#d5ae64", x, y, housing_base_nm + housing_height_nm, 620_000, 620_000, header_exposed_nm, 0)
    else:
        dimensions = {
            "soic8": (3_650_000, 4_650_000, 1_350_000, "#292d35"),
            "sot563": (1_250_000, 1_500_000, 600_000, "#343941"),
            "capacitor-0603": (1_550_000, 800_000, 565_000, "#bba47a"),
            "resistor-0603": (1_550_000, 800_000, 470_000, "#383f47"),
            "led-0402": (1_000_000, 520_000, 420_000, "#dccd99"),
        }
        if package in dimensions:
            width, depth, height, color = dimensions[package]
            box("Illustrative component", color, *origin, 80_000, width, depth, height, part["rotation"])
    footprint_bodies[part["id"]] = [row.split("\t", 1)[0] for row in overlay[first_body:]]

exporter = Path(os.environ.get("PCBCRAFT_PREVIEW_BIN_DIR", root)) / "export-reference-joined"
for footprint, name, geometry in visual_silkscreen.overlays(exporter, archive):
    overlay.append(f"{name}\t{geometry}")
    colors.setdefault(visual_silkscreen.COLOR, []).append(name)
    if footprint is not None:
        footprint_bodies.setdefault(footprint, []).append(name)

step = args.exchange_parts[1] if args.exchange_parts else root / f"{args.stem}.step"
design = root / f"{args.stem}.sc"
if step.exists() or (not args.exchange_parts and design.exists()):
    parser.error("choose fresh output paths")
reply = subprocess.check_output([exporter, archive, step, "--visual"],
                                input="\n".join(overlay) + ("\n" if overlay else ""), text=True)
copper = [line.removeprefix("Copper body: ") for line in reply.splitlines() if line.startswith("Copper body: ")]
if copper:
    colors["#266244"] = copper
if args.exchange_parts:
    _, _, metadata = args.exchange_parts
    metadata.write_text(json.dumps({"body_colors": colors, "footprint_bodies": footprint_bodies}, sort_keys=True) + "\n")
    raise SystemExit(0)

recipe = [{"command": "appearance.assign", "params": {"bodies": bodies, "color": color}} for color, bodies in colors.items()]
solidcraft = cli_dir / "solidcraft"
subprocess.run([solidcraft, "--cli", "run", "-", "--in", step, "--save", design, "--quiet"],
               input=json.dumps(recipe), text=True, check=True)
print(f"Saved visual reference with {len(copper)} joined trace bodies and {args.header_exposed_mm:g} mm exposed above the J-header housings.")
