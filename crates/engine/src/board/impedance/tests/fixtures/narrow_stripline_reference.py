"""Generate reference impedances for narrow stripline: synthetic, not measured.

Run with Python 3 and NumPy. Each row holds two independent figures:

- `field_ohm`: the capacitance of the rectangular strip from a 2-D boundary-element solution.
  The unknown is the charge on the strip's four faces, on a mesh graded towards the corners. The
  two planes enter through the parallel-plate Green's function, so only the strip is meshed. At
  t/B = 1e-6 the solution meets the exact thin-strip impedance (Cohn 1954) within 20 ppm for
  W/B from 0.05 to 1.
- `formula_ohm`: the closed form the engine uses, written as capacitance terms. Below W/B = 0.35
  it takes the effective width of Bahl and Garg (Microwaves, January 1978, pp. 90-96), as
  restated by Steer, Microwave and RF Design II, section 3.7, eqs. (1)-(3). An offset strip has
  half of each reflected centred line's capacitance.
"""

import csv
import math
import sys

import numpy as np

# 2022 CODATA vacuum impedance (ohms): https://physics.nist.gov/cgi-bin/cuu/Value?z0
ETA = 376.730313412
NODES = np.polynomial.legendre.leggauss(12)


def graded(count):
    """Element ends from 0 to 1, clustered cubically at both."""
    s = np.linspace(0, 1, count + 1)
    return np.where(s < 0.5, 4 * s**3, 1 - 4 * (1 - s) ** 3)


def field_capacitance(width, front, back, copper, count=48):
    """Capacitance per unit length over the permittivity; any one length unit."""
    b, low, high = front + copper + back, front, front + copper
    xs, ys = width * (graded(count) - 0.5), low + copper * graded(count * 3 // 4)
    faces = [(np.stack([xs, np.full_like(xs, y)], 1)) for y in (low, high)]
    faces += [(np.stack([np.full_like(ys, x), ys], 1)) for x in (-width / 2, width / 2)]
    start, end = (np.concatenate([part(face) for face in faces]) for part in (lambda f: f[:-1], lambda f: f[1:]))
    middle, length = (start + end) / 2, np.hypot(*(end - start).T)
    along = (end - start) / length[:, None]
    offset = middle[:, None] - start[None]
    u = np.einsum("ijk,jk->ij", offset, along)
    v = np.abs(offset[..., 0] * along[None, :, 1] - offset[..., 1] * along[None, :, 0])

    def log_integral(x):
        square = x * x + v * v
        arc = np.arctan2(x, np.where(v > 0, v, 1)) * (v > 0)
        return 0.5 * x * np.log(np.where(square > 0, square, 1)) - x + v * arc

    # The singular -ln(r) / 2 pi exactly, then the smooth rest by Gauss quadrature.
    matrix = -(log_integral(u) - log_integral(u - length[None])) / (2 * math.pi)
    for node, weight in zip(*NODES):
        source = middle + node / 2 * (end - start)
        dx = np.sinh(math.pi * (middle[:, None, 0] - source[None, :, 0]) / (2 * b)) ** 2
        y, q = middle[:, None, 1], source[None, :, 1]
        near = dx + np.sin(math.pi * (y - q) / (2 * b)) ** 2
        far = dx + np.sin(math.pi * (y + q) / (2 * b)) ** 2
        square = ((middle[:, None] - source[None]) ** 2).sum(-1)
        ratio = np.where(square > 1e-20 * b * b, near / np.where(square > 0, square, 1), (math.pi / (2 * b)) ** 2)
        matrix += weight / 2 * length[None] * (np.log(far) - np.log(ratio)) / (4 * math.pi)
    return float(np.linalg.solve(matrix, np.ones(len(middle))) @ length)


def formula_capacitance(width, height, copper):
    b = 2 * height + copper
    gap = b - copper
    a = b / gap
    effective = width / b - max(0.35 - width / b, 0) ** 2 / (1 + 12 * copper / b)
    fringe = (2 * a * math.log(1 + a) - copper / gap * math.log(a * a - 1)) / math.pi
    return 4 * (effective * a + fringe)


ROWS = [
    # The issue's stack: 50 ohm at 150 um either side with 17.5 um and 35 um copper.
    (150_000, 150_000, 17_500, 4_200_000, 118_000),
    (150_000, 150_000, 17_500, 4_200_000, 100_000),
    (150_000, 150_000, 35_000, 4_000_000, 105_000),
    # Down to the narrow limit, thin to thick copper.
    (200_000, 200_000, 200, 4_200_000, 36_000),
    (200_000, 200_000, 200, 4_200_000, 120_000),
    (150_000, 150_000, 17_500, 4_200_000, 16_000),
    (200_000, 200_000, 2_000, 4_200_000, 36_000),
    (200_000, 200_000, 2_000, 4_200_000, 120_000),
    (200_000, 200_000, 35_000, 4_200_000, 45_000),
    (150_000, 150_000, 100_000, 3_500_000, 30_000),
    # Offset, both spans narrow and only the far one narrow, to the far/near limit of 2.
    (150_000, 200_000, 17_500, 4_200_000, 70_000),
    (150_000, 300_000, 35_000, 4_200_000, 130_000),
    (300_000, 150_000, 2_000, 4_200_000, 36_000),
]

writer = csv.writer(sys.stdout, lineterminator="\n")
writer.writerow(("front_nm", "back_nm", "copper_nm", "dk_millionths", "width_nm", "field_ohm", "formula_ohm"))
for front, back, copper, dk, width in ROWS:
    scale = ETA / math.sqrt(dk / 1e6)
    field = scale / field_capacitance(width, front, back, copper)
    formula = 2 * scale / (formula_capacitance(width, front, copper) + formula_capacitance(width, back, copper))
    writer.writerow((front, back, copper, dk, width, f"{field:.4f}", f"{formula:.12f}"))
