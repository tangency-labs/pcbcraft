"""Generate original nominal chip bodies in mm, centred on the footprint with Z up."""
import hashlib
import json
from pathlib import Path
import runpy

script = Path(__file__).resolve()
step = runpy.run_path(str(script.with_name("generate-step-fixtures.py")))
models = script.parents[1] / "libraries/basic-components/models"
assets = models / "assets"
# Imperial size, metric size, length, width, termination length, resistor and capacitor height
sizes = [
    ("0402", "1005", 1.0, 0.5, 0.2, 0.35, 0.5),
    ("0603", "1608", 1.6, 0.8, 0.3, 0.45, 0.8),
    ("0805", "2012", 2.0, 1.25, 0.35, 0.5, 1.25),
    ("1206", "3216", 3.2, 1.6, 0.45, 0.55, 1.6),
]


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


def generate(kind, size, metric, length, width, end, height, color):
    file = step["StepFile"]("ap214", "mm")
    x, y = length / 2, width / 2
    block = step["block"]
    solids = [
        block(file.w, "Terminal 1", (-x, -y, 0), (-x + end, y, height)),
        block(file.w, kind, (-x + end, -y + 0.01, 0.02), (x - end, y - 0.01, height - 0.01)),
        block(file.w, "Terminal 2", (x - end, -y, 0), (x, y, height)),
    ]
    name = f"{kind} {size} ({metric} metric)"
    key = f"{kind.lower()}-{size}"
    file.part(name, solids)
    silver = "0.80,0.80,0.79"
    styles = [paint(file, body, tint) for body, tint in zip(solids, [silver, color, silver])]
    file.w.add(f"MECHANICAL_DESIGN_GEOMETRIC_PRESENTATION_REPRESENTATION('',{file.w.refs(styles)},#{file.context})")
    data = file.text(key + ".step").replace("STEP qualification fixture", "generic chip component").encode()
    digest = hashlib.sha256(data).hexdigest()
    (assets / f"{digest}.step").write_bytes(data)
    key = "chip-" + key
    record = {
        "format": "pcbcraft-model/1", "library": "basic-components", "id": key,
        "revision": 1, "name": name, "license": "MIT OR Apache-2.0",
        "source": {"kind": "original", "reference": "PCBcraft", "locator":
                   f"scripts/{script.name}, nominal {length} x {width} x {height} mm"},
        "redistribution": "allowed",
        "geometry": {"kind": "step", "sha256": digest, "size_bytes": len(data)},
    }
    (models / f"{key}.json").write_text(json.dumps(record, indent=2) + "\n")


if __name__ == "__main__":
    assets.mkdir(parents=True, exist_ok=True)
    for size, metric, length, width, end, rh, ch in sizes:
        generate("Resistor", size, metric, length, width, end, rh, "0.12,0.12,0.13")
        generate("Capacitor", size, metric, length, width, end, ch, "0.76,0.55,0.31")
