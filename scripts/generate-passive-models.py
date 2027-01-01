"""Generate original nominal Basic components bodies in mm, centred on the footprint with Z up.

Run from any folder; the output is the same on every run. Published revisions are pinned by
projects, so give a changed body a new revision instead of rewriting an existing one.
"""
import hashlib
import json
from pathlib import Path
import runpy

script = Path(__file__).resolve()
step = runpy.run_path(str(script.with_name("generate-step-fixtures.py")))
library = script.parents[1] / "libraries/basic-components"
models = library / "models"
# Imperial size, metric size, length, width, termination length, resistor and capacitor height
sizes = [
    ("0402", "1005", 1.0, 0.5, 0.2, 0.35, 0.5),
    ("0603", "1608", 1.6, 0.8, 0.3, 0.45, 0.8),
    ("0805", "2012", 2.0, 1.25, 0.35, 0.5, 1.25),
    ("1206", "3216", 3.2, 1.6, 0.45, 0.55, 1.6),
]
silver = "0.80,0.80,0.79"
# Harwin M20-9990345, https://www.harwin.com/products/M20-9990345: 0.64 mm square pins at 2.54 mm
# pitch, 3.00 mm tail, 6.1 mm mating length and 8.64 mm above the board, so a 2.54 mm insulator.
pitch, pin, tail, insulator, above = 2.54, 0.64, 3.0, 2.54, 8.64
headers = ["1x02", "1x03", "1x04", "1x06", "1x08", "2x03"]


def paint(file, solid, rgb):
    add = file.w.add
    color = add(f"COLOUR_RGB('',{rgb})")
    fill = add(f"FILL_AREA_STYLE_COLOUR('',#{color})")
    area = add(f"FILL_AREA_STYLE('',(#{fill}))")
    face = add(f"SURFACE_STYLE_FILL_AREA(#{area})")
    side = add(f"SURFACE_SIDE_STYLE('',(#{face}))")
    usage = add(f"SURFACE_STYLE_USAGE(.BOTH.,#{side})")
    style = add(f"PRESENTATION_STYLE_ASSIGNMENT((#{usage}))")
    return add(f"STYLED_ITEM('',(#{style}),#{solid})")


def publish(out, file, key, name, locator, styles, subject, reference="PCBcraft"):
    """Write the finished `file` under its digest in `out`/assets, with the record that names it."""
    file.w.add(f"MECHANICAL_DESIGN_GEOMETRIC_PRESENTATION_REPRESENTATION('',{file.w.refs(styles)},#{file.context})")
    data = file.text(key.removeprefix("chip-") + ".step").replace("STEP qualification fixture", subject).encode()
    digest = hashlib.sha256(data).hexdigest()
    (out / "assets").mkdir(parents=True, exist_ok=True)
    (out / "assets" / f"{digest}.step").write_bytes(data)
    record = {
        "format": "pcbcraft-model/1", "library": "basic-components", "id": key,
        "revision": 1, "name": name, "license": "MIT OR Apache-2.0",
        "source": {"kind": "original", "reference": reference, "locator": f"scripts/{script.name}, {locator}"},
        "redistribution": "allowed",
        "geometry": {"kind": "step", "sha256": digest, "size_bytes": len(data)},
    }
    (out / f"{key}.json").write_text(json.dumps(record, indent=2) + "\n", newline="\n")


def chip(out, kind, size, metric, length, width, end, height, color):
    file = step["StepFile"]("ap214", "mm")
    x, y = length / 2, width / 2
    block = step["block"]
    solids = [
        block(file.w, "Terminal 1", (-x, -y, 0), (-x + end, y, height)),
        block(file.w, kind, (-x + end, -y + 0.01, 0.02), (x - end, y - 0.01, height - 0.01)),
        block(file.w, "Terminal 2", (x - end, -y, 0), (x, y, height)),
    ]
    name = f"{kind} {size} ({metric} metric)"
    file.part(name, solids)
    styles = [paint(file, body, tint) for body, tint in zip(solids, [silver, color, silver])]
    publish(out, file, f"chip-{kind.lower()}-{size}", name, f"nominal {length} x {width} x {height} mm", styles, "generic chip component")


def led(out):
    """The 0402 LED the footprint was drawn for. Its moulding draft and underside lands are left out."""
    file = step["StepFile"]("ap214", "mm")
    x, y, lens, base, height = 0.5, 0.25, 0.3, 0.08, 0.2
    block = step["block"]
    solids = [
        block(file.w, "Cathode", (-x, -y, 0), (-lens, y, base)),
        block(file.w, "Substrate", (-lens, -y, 0), (lens, y, base)),
        block(file.w, "Anode", (lens, -y, 0), (x, y, base)),
        block(file.w, "Lens", (-lens, -y, base), (lens, y, height)),
    ]
    name = "LED 0402 (1005 metric)"
    file.part(name, solids)
    styles = [paint(file, body, tint) for body, tint in zip(solids, [silver, "0.86,0.84,0.76", silver, "0.93,0.94,0.88"])]
    publish(out, file, "chip-led-0402", name, "DSAM9856 V11B, 2025-03-12, p. 1; nominal 1.0 x 0.5 x 0.2 mm", styles,
            "generic LED", "https://www.kingbrightusa.com/images/catalog/spec/apg1005cgc-t.pdf")


def header(out, size):
    """A vertical header with one pin on each pad of its footprint. The pins share one tail and one
    post body, which meet the insulator at its faces."""
    footprint = json.loads((library / f"footprints/header-{size}-254.json").read_text(encoding="utf-8"))
    # Footprint Y points down the board, model Y up.
    pins = [(pad["center"]["x_nm"] / 1e6, -pad["center"]["y_nm"] / 1e6) for pad in footprint["pads"]]
    x, y = (max(at[axis] for at in pins) + pitch / 2 for axis in (0, 1))
    file, half = step["StepFile"]("ap214", "mm"), pin / 2
    block, up, along = step["block"], step["Z"], step["X"]
    solids = [
        block(file.w, "Insulator", (-x, -y, 0), (x, y, insulator)),
        block(file.w, "Pin tail", (-half, -half, -tail), (half, half, 0)),
        block(file.w, "Pin post", (-half, -half, insulator), (half, half, above)),
    ]
    body, lower, upper = (file.part(part, [solid], linked=True) for part, solid in zip(["Insulator", "Pin tail", "Pin post"], solids))
    uses = [(body, "Insulator", (0.0, 0.0, 0.0), up, along)]
    for pad, at in zip(footprint["pads"], pins):
        uses += [(part, f"Pin {pad['number']} {end}", (*at, 0.0), up, along) for part, end in [(lower, "tail"), (upper, "post")]]
    name = f"Pin header {size}, {pitch} mm"
    file.assembly(name, uses)
    gold = "0.83,0.69,0.30"
    styles = [paint(file, solid, tint) for solid, tint in zip(solids, ["0.10,0.10,0.11", gold, gold])]
    publish(out, file, f"pin-header-{size}-254", name,
            f"M20 series, {pin} mm square pins, {tail} mm tail, {insulator} mm insulator, {above} mm above the board",
            styles, "generic pin header", "https://www.harwin.com/products/M20-9990345")


def generate(out=models):
    """Write every model record and STEP asset into `out`."""
    for size, metric, length, width, end, rh, ch in sizes:
        chip(out, "Resistor", size, metric, length, width, end, rh, "0.12,0.12,0.13")
        chip(out, "Capacitor", size, metric, length, width, end, ch, "0.76,0.55,0.31")
    led(out)
    for size in headers:
        header(out, size)


if __name__ == "__main__":
    generate()
