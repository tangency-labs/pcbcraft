#!/usr/bin/env python3
"""Regenerate packaged icons from the approved SVG using librsvg and Pillow."""

from pathlib import Path
import shutil
import subprocess
import tempfile

from PIL import Image


ROOT = Path(__file__).resolve().parents[1]
SOURCE = ROOT / "assets/branding/pcbcraft.svg"


def main() -> None:
    """Render transparent native and macOS icons without changing the source artwork."""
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


if __name__ == "__main__":
    main()
