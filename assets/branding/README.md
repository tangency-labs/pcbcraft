# PCBcraft logo

`pcbcraft.svg` is the approved three-board green/gold logo selected by @travle1
on December 7, 2026. It is original PCBcraft vector artwork under the repository's
MIT OR Apache-2.0 license. Its square frame trims transparent margins for icon use;
the board shapes, colors and spacing match the approved design.

The app bar embeds this master. The browser favicon, native window icons and
Linux packages use its generated 256 px PNG or scalable SVG. The macOS bundle
uses its generated ICNS through the existing packaging script.

After editing the master, install the development tools `rsvg-convert` (librsvg)
and Python's Pillow, then run from the repository root:

```sh
python3 scripts/generate-app-icons.py
```

Commit the generated files with the master. Builds consume the checked-in assets
and do not require either rendering tool.
