#!/usr/bin/env python3
"""Generate edge-coupled stripline modal reference rows with high-precision Decimal, no PCBCraft code.

Run with Python 3.11+, no external libraries.
Stripline: Cohn, IRE MTT 3(5), pp. 29–38 (1955), eqs. (2)–(6), (18),
(20); uses the wide single-strip fringe formula from Cohn (1954), p. 56,
with K(k) evaluated by Landen reduction and Gauss hypergeometric series
independently of the Rust AGM.
"""

from decimal import Decimal as D, localcontext

PI = D("3.1415926535897932384626433832795028841971693993751058209749445923078164062862")
ETA = D("376.730313412")  # CODATA 2022, vacuum impedance in ohms


def tanh_d(x):
    e2 = (2 * x).exp()
    return (e2 - 1) / (e2 + 1)


def ellipk(k):
    """Complete elliptic integral K(k) via descending Landen step + hypergeometric series."""
    kp = (1 - k * k).sqrt()
    k1 = (1 - kp) / (1 + kp)
    factor = 1 + k1
    while k1 > D("0.25"):
        kp1 = (1 - k1 * k1).sqrt()
        k1 = (1 - kp1) / (1 + kp1)
        factor *= 1 + k1
    k2 = k1 * k1
    term = D(1)
    total = D(1)
    n = 1
    while term > D("1e-62"):
        ratio = D(2 * n - 1) / (2 * n)
        term *= ratio * ratio * k2
        total += term
        n += 1
    return (PI / 2) * factor * total


def stripline(w, s, h, t, er):
    b = 2 * h + t
    u, g, x = D(w) / b, D(s) / b, D(t) / b
    a, c = (tanh_d(PI * v / 2) for v in (u, u + g))
    scale = ETA / (4 * er.sqrt())

    def z(k):
        kp = (1 - k * k).sqrt()
        return scale * ellipk(kp) / ellipk(k)

    even, odd = z(a * c), z(a / c)
    if t:
        single_thin = z(a)
        r = 1 / (1 - x)
        fringe = (2 * r * (r + 1).ln() - (r - 1) * (r * r - 1).ln()) / PI
        single_thick_inverse = (u * r + fringe) / scale
        ratio = PI * fringe / (2 * D(2).ln())
        return tuple(1 / (single_thick_inverse + ratio * (1 / y - 1 / single_thin)) for y in (even, odd))
    return even, odd


def main():
    with localcontext() as ctx:
        ctx.prec = 65
        print("topology,h_nm,t_nm,dk_millionths,width_nm,gap_nm,even_ohm,odd_ohm")
        for topology, h, t, dk, w, s in (
            ("stripline", 200_000, 0, 4_200_000, 160_000, 120_000),
            ("stripline", 250_000, 17_500, 4_300_000, 225_000, 120_000),
            ("stripline", 200_000, 10_000, 3_750_000, 160_000, 200_000),
            ("stripline", 210_000, 14_000, 4_600_000, 210_000, 350_000),
            ("stripline", 150_000, 35_000, 3_400_000, 300_000, 175_000),
            ("stripline", 200_000, 17_500, 10_200_000, 500_000, 200_000),
        ):
            e = D(dk) / 1_000_000
            values = stripline(w, s, h, t, e)
            print(",".join(map(str, (topology, h, t, dk, w, s))) + "," + ",".join(f"{v:.20g}" for v in values))


if __name__ == "__main__":
    main()
