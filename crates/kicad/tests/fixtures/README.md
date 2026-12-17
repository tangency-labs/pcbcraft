# KiCad test fixtures

`divider.kicad_sch` was written by hand for PCBCraft from KiCad's published file
format documentation (<https://dev-docs.kicad.org/en/file-formats/>). It was not
produced by KiCad, copied or trimmed from a third-party design, or derived from
KiCad's source or tests. Its identities are made-up, patterned UUIDs.

The KiCad 10 files derive from that divider (as of commit `3a6acbd`) and use its
original artwork. KiCad 10.0.8 (`Eeschema 10.0.8-unknown-1000.20261030gitf38aee7.fc44`)
was run as a black box to save them, as file format `20260306`, and to export
each `.xml` netlist with `kicad-cli sch export netlist --format kicadxml`. The
exception is `jumper-control.kicad_sch`, written by hand as `jumper-kicad10.kicad_sch`
without its jumper group and with its two wires and label in compact form; KiCad
didn't save it, but its netlist was still exported by KiCad.
travle1 made them for the review of
[#503](https://github.com/tangency-labs/pcbcraft/pull/503#issuecomment-7094236070)
(archive `pcbcraft-pr503-kicad10-fixtures.zip`, SHA-256
`462514ff01de906846772b908d0b3f24cb445141fefe13e633c34b2b2a9f0067`), and
[contributed](https://github.com/tangency-labs/pcbcraft/pull/503#issuecomment-7118993713)
the schematics and their netlist exports under MIT OR Apache-2.0, at the
recipient's option. They are committed byte for byte. Keep each schematic and its netlist together, since the
tests compare the import with KiCad's nets.

Git attributes preserve the schematic and board fixture bytes and the engine's
`fixture_digests.txt` baseline on every platform. Import identities depend on
source bytes, so checkout line-ending conversion would change the packed-output
hashes. Keep those files unchanged rather than regenerating the baseline to
accommodate a Windows checkout.

| File | What it exercises |
| --- | --- |
| `divider.kicad_sch` | KiCad 8 format: two resistors, `+3V3` and `GND` power symbols, a junction, local and global labels, sheet text, and a two-unit symbol with common pins and a no-connect marker |
| `divider-kicad10.kicad_sch`, `.xml` | The divider resaved by KiCad 10. KiCad's named nets are `+3V3`, `/VOUT`, `GND` and `IN` |
| `exclusions-kicad10.kicad_sch`, `.xml` | One resistor, R1, placed with `(exclude_from_sim yes)` and `(in_pos_files no)` while its library symbol keeps the defaults. KiCad's netlist marks R1 `exclude_from_pos_files` |
| `jumper-kicad10.kicad_sch`, `.xml` | A part whose library symbol has `(jumper_pin_groups ("1" "2"))`, with separate wire stubs on its two pins and the label `JUMPER_BUS` on pin 1 only. KiCad puts J1.1 and J1.2 on `/JUMPER_BUS` |
| `jumper-control.kicad_sch`, `.xml` | The same without the jumper group: KiCad puts J1.2 on a net of its own |
| `notes-kicad10.kicad_sch` | The KiCad 10 divider with its sheet text replaced by synthetic notes: a two-line bottom-justified text, a centred title, a quarter-turned text, a two-line text box, and a rectangle, line, circle and arc. Written by hand and resaved with `kicad-cli sch upgrade --force` (KiCad CLI 10.0.6) |
| `text-box-corners-kicad8.kicad_sch` | Two text boxes in the legacy corner form of file format `20231120`, one with its corners in order and one reversed. Written by hand and kept as written; `kicad-cli sch upgrade --force` (KiCad CLI 10.0.6) turns them into `(at 20 20 0) (size 30 10)` and `(at 50 60 0) (size -30 -10)` |

`zone-keepout.kicad_pcb` was authored for PCBcraft using the original
divider board fixture. KiCad CLI 10.0.8 saved its reference copper with
`pcb drc --refill-zones --save-board`. The fixture exercises a copper-pour
keepout beside routed copper, overlapping zone priorities, a thermal
connection, a board cutout, and an authored zone hole.

`board-text.kicad_pcb` was authored for PCBcraft with a rectangular outline,
a 90° front-silkscreen label, and a mirrored back-silkscreen label. KiCad
CLI 10.0.8 generated the reference files using
`kicad-cli pcb export gerbers --layers F.SilkS,B.SilkS --output gerber/ board-text.kicad_pcb`.
The verification uses those outputs to check the direction of the strokes
relative to their anchors. PCBcraft uses its bundled stroke font.

`board-text-two-problems.kicad_pcb` and `board-text-logos.kicad_pcb` were made for
PCBcraft by editing `board-text.kicad_pcb` by hand; KiCad didn't save them. The
first adds two unrelated problems that block an import, a board-only mounting
hole whose drill is offset from its pad and a via ending on an inner layer the
board doesn't have, and a text box an import leaves out. The second adds two
footprints that hold only a silkscreen line: one whose reference no schematic
part has, and one with an empty reference.

The symbol library fixtures were written for PCBcraft from KiCad's published
[symbol library format documentation](https://dev-docs.kicad.org/en/file-formats/sexpr-symbol-lib/).
Their symbols and artwork are original. `symbols-kicad6.kicad_sym` was written
by hand in KiCad 6 form (file format `20211014`). KiCad CLI 10.0.8 was run as a
black box to save it as `symbols-kicad10.kicad_sym`, with
`kicad-cli sym upgrade --force -o symbols-kicad10.kicad_sym symbols-kicad6.kicad_sym`,
and as the unpacked `symbols-kicad10.kicad_symdir`, by giving an existing
`.kicad_symdir` folder as the output. Both are committed as KiCad wrote them,
with CRLF line endings; the hand-written files use LF.
KiCad refuses to load a library with a broken `extends`, so
`symbols-broken.kicad_sym` was written by hand and KiCad didn't save it.

| File | What it exercises |
| --- | --- |
| `symbols-kicad6.kicad_sym` | A resistor with datasheet, `ki_description`, keywords and footprint filters; a symbol extending it with its own value and footprint, and one extending that with its own keywords; a two-unit gate with shared supply pins in unit 0 and an alternate body that connects alike; a power symbol; a symbol with a hidden power input |
| `symbols-kicad10.kicad_sym` | The same resaved by KiCad 10: symbols sorted by name, `ki_description` turned into `Description`, the gate's `(body_styles demorgan)` added, and derived symbols' keywords and footprint filters written as their parents' |
| `symbols-kicad10.kicad_symdir/` | The same as an unpacked library, one file per symbol, with `extends` across files |
| `symbols-broken.kicad_sym` | A symbol extending one that isn't there, two symbols extending each other, a symbol with an unknown unit item, a name used twice and an unknown top-level item |
