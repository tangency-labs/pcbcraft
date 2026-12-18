"""Generate synthetic reference vectors, not measured impedances.

Run with Python 3, no external libraries. Thin centred: Cohn (1954), as
restated in Hammood (2012), Impedance of Stripline, Eqs. (6)–(8).
Integrate K by composite Simpson quadrature, independently of the Rust AGM.
Thick centred: Hammood (2012), Impedance of Stripline, Eqs. (9)–(11), written
as a sum of parallel-plate and fringing capacitance terms using Decimal.
Offset: sum half the capacitance of each corresponding centred line.
"""

import csv
import math
import sys
from decimal import Decimal as D, getcontext

getcontext().prec = 48
# 2022 CODATA vacuum impedance (ohms): https://physics.nist.gov/cgi-bin/cuu/Value?z0
ETA = D("376.730313412")
PI = D("3.141592653589793238462643383279502884197169399375")


def elliptic_k(k):
    n = 16384
    step = math.pi / (2 * n)
    k2 = k * k
    total = 1 + 1 / math.sqrt(1 - k2)
    for i in range(1, n):
        total += (4 if i % 2 else 2) / math.sqrt(1 - k2 * math.sin(i * step) ** 2)
    return step * total / 3


def relative_capacitance(width, height, thickness):
    b = D(2 * height + thickness)
    if not thickness:
        k = 1 / math.cosh(math.pi * width / (2 * float(b)))
        kp = math.sqrt(1 - k * k)
        return D(4 * elliptic_k(kp) / elliptic_k(k))
    gap = b - thickness
    a = b / gap
    fringe = (2 * a * (1 + a).ln() - D(thickness) / gap * (a * a - 1).ln()) / PI
    return 4 * (D(width) / gap + fringe)


vectors = [
    (140_000, 140_000, 1, 1_000_000, 100_000),
    (200_000, 200_000, 35_000, 4_200_000, 175_000),
    (200_000, 200_000, 35_000, 4_200_000, 750_000),
    (150_000, 300_000, 100_000, 4_200_000, 245_000),
    (300_000, 150_000, 50_000, 7_100_000, 250_000),
    (150_000, 200_000, 80_000, 128_000_000, 500_000),
    (200_000, 200_000, 0, 4_200_000, 20_000),
    (200_000, 200_000, 0, 4_200_000, 160_000),
    (200_000, 200_000, 0, 4_200_000, 800_000),
]

writer = csv.writer(sys.stdout, lineterminator="\n")
writer.writerow(("front_nm", "back_nm", "copper_nm", "dk_millionths", "width_nm", "z0_ohm"))
for h1, h2, t, dk, w in vectors:
    capacitance = (relative_capacitance(w, h1, t) + relative_capacitance(w, h2, t)) / 2
    z = ETA / ((D(dk) / 1_000_000).sqrt() * capacitance)
    writer.writerow((h1, h2, t, dk, w, f"{z:.16f}"))
