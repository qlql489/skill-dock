#!/usr/bin/env python3
# Regenerates src-tauri/icons/icon.icns from src-tauri/icons/icon.png.
#
# The macOS Dock draws every app into the same canvas, so an icon whose artwork
# fills the canvas renders larger than its neighbours. Apple's grid keeps the
# icon body at 824/1024 of the canvas with corner radius 185.4 and leaves the
# rest transparent. icon.png is full-bleed (Windows/Linux want that), so this
# script rescales and re-masks it onto the macOS grid instead of touching it.
#
# Usage: python3 scripts/make-macos-icon.py [--body-ratio R]   (needs Pillow + Xcode iconutil)
#
# R defaults to 1 (full-bleed). macOS 26 puts a light plate behind icons whose
# canvas has transparent padding — the plate is what reads as a grey border
# around the icon in the installed bundle. A full-bleed artwork scales into
# that plate and fills it completely, so no border shows. The 824/1024 Apple
# grid (the old default) is still correct for `tauri dev`, whose Dock icon is
# this same file drawn at the FULL tile size without a plate — a full-bleed
# icon then looks one ring bigger than its neighbours. Installed-bundle look
# wins, so the default is 1; pass --body-ratio 0.805 to get the grid back.

import argparse
import shutil
import subprocess
import tempfile
from pathlib import Path

from PIL import Image, ImageChops, ImageDraw

ICONS_DIR = Path(__file__).resolve().parent.parent / "src-tauri" / "icons"
SOURCE = ICONS_DIR / "icon.png"
TARGET = ICONS_DIR / "icon.icns"

DEFAULT_BODY_RATIO = 1.0
CORNER_RATIO = 185.4 / 824
SUPERSAMPLE = 4
# iconset entry name -> pixel size; @2x entries reuse the next size up.
VARIANTS = [
    ("icon_16x16.png", 16),
    ("icon_16x16@2x.png", 32),
    ("icon_32x32.png", 32),
    ("icon_32x32@2x.png", 64),
    ("icon_128x128.png", 128),
    ("icon_128x128@2x.png", 256),
    ("icon_256x256.png", 256),
    ("icon_256x256@2x.png", 512),
    ("icon_512x512.png", 512),
    ("icon_512x512@2x.png", 1024),
]


def render(source: Image.Image, size: int, body_ratio: float) -> Image.Image:
    body = max(1, round(size * body_ratio))
    art = source.resize((body, body), Image.LANCZOS)

    mask = Image.new("L", (body * SUPERSAMPLE, body * SUPERSAMPLE), 0)
    ImageDraw.Draw(mask).rounded_rectangle(
        [0, 0, body * SUPERSAMPLE - 1, body * SUPERSAMPLE - 1],
        radius=CORNER_RATIO * body * SUPERSAMPLE,
        fill=255,
    )
    mask = mask.resize((body, body), Image.LANCZOS)
    art.putalpha(ImageChops.multiply(art.split()[-1], mask))

    canvas = Image.new("RGBA", (size, size), (0, 0, 0, 0))
    offset = (size - body) // 2
    canvas.paste(art, (offset, offset))
    return canvas


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--body-ratio", type=float, default=DEFAULT_BODY_RATIO,
                        help="icon body as a fraction of the canvas (default 824/1024, use 1 for full-bleed)")
    args = parser.parse_args()
    if not 0 < args.body_ratio <= 1:
        raise SystemExit("[make-macos-icon] --body-ratio must be in (0, 1]")

    if shutil.which("iconutil") is None:
        raise SystemExit("[make-macos-icon] iconutil not found (needs Xcode CLT)")

    source = Image.open(SOURCE).convert("RGBA")
    with tempfile.TemporaryDirectory() as tmp:
        iconset = Path(tmp) / "icon.iconset"
        iconset.mkdir()
        for name, size in VARIANTS:
            render(source, size, args.body_ratio).save(iconset / name)
        subprocess.run(["iconutil", "-c", "icns", str(iconset), "-o", str(TARGET)], check=True)

    print(
        f"[make-macos-icon] {TARGET.relative_to(ICONS_DIR.parent.parent)} "
        f"({TARGET.stat().st_size} bytes, body ratio {args.body_ratio:.3f})"
    )


if __name__ == "__main__":
    main()
