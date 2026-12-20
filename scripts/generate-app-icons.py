#!/usr/bin/env python3
"""Regenerate packaged icons from the approved SVG using librsvg and Pillow."""

from pathlib import Path
import shutil
import subprocess
import tempfile

from PIL import Image


ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "assets/branding/pcbcraft.svg"
# Sizes Windows picks from for Explorer, shortcuts, the taskbar and Alt+Tab at 100% to 200% scale.
WINDOWS_ICON_SIZES = (16, 20, 24, 32, 40, 48, 64, 256)


def main() -> None:
    """Render transparent native, macOS and Windows icons without changing the source artwork."""
    icon_dir = ROOT / "crates/app/assets/icon"
    shutil.copyfile(SOURCE, icon_dir / "io.tangencylabs.pcbcraft.svg")
    subprocess.run(
        ["rsvg-convert", "-w", "256", "-h", "256", "-o", str(icon_dir / "io.tangencylabs.pcbcraft-256.png"), str(SOURCE)],
        check=True,
    )
    mac_icon = ROOT / "assets/app-icon/pcbcraft.icns"
    mac_icon.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="pcbcraft-icons-") as temporary:
        png = Path(temporary) / "icon-1024.png"
        subprocess.run(["rsvg-convert", "-w", "1024", "-h", "1024", "-o", str(png), str(SOURCE)], check=True)
        with Image.open(png) as image:
            image.save(mac_icon, format="ICNS")
        # Windows executable icon: each size rendered from the SVG, not downscaled from one bitmap.
        frames = []
        for size in WINDOWS_ICON_SIZES:
            frame = Path(temporary) / f"icon-{size}.png"
            subprocess.run(["rsvg-convert", "-w", str(size), "-h", str(size), "-o", str(frame), str(SOURCE)], check=True)
            with Image.open(frame) as image:
                frames.append(image.convert("RGBA"))
        largest = frames[-1]
        largest.save(
            ROOT / "assets/app-icon/pcbcraft.ico",
            format="ICO",
            sizes=[(size, size) for size in WINDOWS_ICON_SIZES],
            append_images=frames[:-1],
        )


if __name__ == "__main__":
    main()
