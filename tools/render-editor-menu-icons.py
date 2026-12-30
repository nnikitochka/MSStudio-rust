#!/usr/bin/env python3
"""Воспроизводимые альфа-атласы лицензированных SVG; в сборке и рантайме не нужны."""

from io import BytesIO
from pathlib import Path
from subprocess import check_output

from PIL import Image

ASSETS = Path(__file__).resolve().parents[1] / "assets" / "editor-menu-icons"
ICONS = ("cut", "copy", "paste", "chevronRight", "hide")
EDGES = (16, 20, 24, 32, 48)

for edge in EDGES:
    stride = edge + 2
    atlas = Image.new("L", (len(ICONS) * stride, stride))
    for i, name in enumerate(ICONS):
        data = check_output([
            "rsvg-convert", "-w", str(edge), "-h", str(edge),
            str(ASSETS / f"{name}_dark.svg"),
        ])
        icon = Image.open(BytesIO(data)).convert("RGBA").getchannel("A")
        atlas.paste(icon, (i * stride + 1, 1))
    (ASSETS / f"atlas-{edge}.alpha").write_bytes(atlas.tobytes())
