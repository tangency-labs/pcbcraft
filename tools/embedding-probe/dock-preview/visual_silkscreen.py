"""Convert PCBcraft-resolved top silk to named presentation overlays."""
from collections import defaultdict
import math
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory


COLOR = "#f5f1de"
BASE_NM = 62_000
HEIGHT_NM = 18_000


def overlays(exporter, archive):
    """Return (footprint ID, native body name, geometry) for the visible ink."""
    number = defaultdict(int)

    def named(owner, kind, geometry):
        key = (owner, kind)
        number[key] += 1
        prefix = {"board": "Board silkscreen", "reference": "Silkscreen reference",
                  "mark": "Silkscreen footprint"}[kind]
        return (None if kind == "board" else owner,
                f"{prefix} {owner} {number[key]:03d}", geometry)

    with TemporaryDirectory(prefix=".silkscreen-", dir=exporter.parent) as folder:
        data = Path(folder) / "silkscreen.tsv"
        subprocess.run([exporter, "--silkscreen", archive, data], check=True)
        for row in data.read_text().splitlines():
            owner, kind, width, coordinates = row.split("\t")
            if width == "fill":
                yield named(owner, kind, f"fill {coordinates}")
                continue
            values = list(map(int, coordinates.split()))
            points = list(zip(values[::2], values[1::2], strict=True))
            stroke = int(width)
            for (x0, y0), (x1, y1) in zip(points, points[1:]):
                span = math.hypot(x1 - x0, y1 - y0)
                if span > 0:
                    angle = math.degrees(math.atan2(y1 - y0, x1 - x0))
                    box = ((x0 + x1) / 2, (y0 + y1) / 2, BASE_NM, span, stroke, HEIGHT_NM, angle * 1000)
                    yield named(owner, kind, " ".join(str(round(value)) for value in box))
