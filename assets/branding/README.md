# PCBcraft logo

`pcbcraft.svg` is the approved three-board green/gold logo selected by @travle1
on December 7, 2026. It is original PCBcraft vector artwork under the repository's
MIT OR Apache-2.0 license. Its square frame trims transparent margins for icon use;
the board shapes, colors and spacing match the approved design.

The app bar embeds this master. The browser favicon, native window icons and
Linux packages use its generated 256 px PNG or scalable SVG. The macOS bundle
uses its generated ICNS through the existing packaging script. The Windows
executable embeds its generated multi-size ICO (`assets/app-icon/pcbcraft.ico`,
16 to 256 px, each size rendered from the SVG) through `apps/pcbcraft/build.rs`.

`pcbcraft-loading.svg` animates the same three boards for the loading screens: they drop
in one at a time, press together once and settle into the logo, and the "PCBCraft" wordmark
lands beneath them last. The wordmark is IBM Plex Sans SemiBold (the app bar's face, under
the SIL Open Font License) converted to outlines, so the page needs no font before the app
starts. Its board shapes and colors
are copied from the master, and its still frame (with reduced motion, or without CSS) is the
logo itself. The browser page inlines it. The desktop app paints the same animation in
`crates/chrome/src/loading_mark.rs`, whose keyframes copy the SVG's. Change both together.

After editing the master, install the development tools `rsvg-convert` (librsvg)
and Python's Pillow, then run from the repository root:

```sh
python3 scripts/generate-app-icons.py
```

Commit the generated files with the master. Builds consume the checked-in assets
and do not require either rendering tool.
