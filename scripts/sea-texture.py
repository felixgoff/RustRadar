#!/usr/bin/env python3
"""
Adds how open the sea is to the alpha of the realistic map's picture of the
Earth at night (textures/realistic/earth.night.webp, run after
night-texture.py): 0 on land and at the shore, rising smoothly to 1 at 400 km
from any land, as the square root of the distance. The waves grow with it. From
Natural Earth 1:10m (public domain; its lakes count as water):

    for f in land minor_islands lakes; do curl -O https://raw.githubusercontent.com/nvkelso/natural-earth-vector/master/geojson/ne_10m_$f.geojson; done
    python3 scripts/sea-texture.py path/to/the/three/files

Needs Pillow, NumPy and SciPy.
"""

import json
import sys
from pathlib import Path

import numpy as np
from PIL import Image, ImageDraw
from scipy.spatial import cKDTree

NIGHT = Path(__file__).resolve().parent.parent / "textures/realistic/earth.night.webp"
EARTH_KM = 6371.0
OPEN_KM = 400.0


def points(w, h, where):
    """The unit vectors of the pixels of a w × h picture that are `where`."""
    row, col = np.nonzero(where)
    lat, lon = np.pi / 2 - (row + 0.5) * np.pi / h, (col + 0.5) * 2 * np.pi / w
    return np.stack([np.cos(lat) * np.cos(lon), np.cos(lat) * np.sin(lon), np.sin(lat)], 1)


def main(folder):
    night = Image.open(NIGHT).convert("RGB")
    w, h = night.size
    # the land at twice the picture's size
    big = Image.new("1", (2 * w, 2 * h))
    draw = ImageDraw.Draw(big)
    for name, land in (("land", 1), ("lakes", 0), ("minor_islands", 1)):
        for feature in json.loads((Path(folder) / f"ne_10m_{name}.geojson").read_text())["features"]:
            shape = feature["geometry"]
            for rings in [shape["coordinates"]] if shape["type"] == "Polygon" else shape["coordinates"]:
                for i, ring in enumerate(rings):
                    draw.polygon([((p[0] + 180) / 360 * 2 * w, (90 - p[1]) / 180 * 2 * h) for p in ring], fill=land if i == 0 else 1 - land)
    land = np.asarray(big)
    # (the shore alone is enough to measure from)
    inside = land & np.roll(land, 1, 0) & np.roll(land, -1, 0) & np.roll(land, 1, 1) & np.roll(land, -1, 1)
    sea = ~(land[0::2, 0::2] | land[1::2, 0::2] | land[0::2, 1::2] | land[1::2, 1::2])
    chord, _ = cKDTree(points(2 * w, 2 * h, land & ~inside)).query(points(w, h, sea), workers=-1)
    openness = np.zeros((h, w))
    openness[sea] = np.sqrt(np.clip(2 * np.arcsin(chord / 2) * EARTH_KM / OPEN_KM, 0, 1))
    night.putalpha(Image.fromarray((openness * 255 + 0.5).astype(np.uint8)))
    # (lossless, and with the lights over land kept where the alpha is 0)
    night.save(NIGHT, "WEBP", lossless=True, exact=True, method=4)
    print(NIGHT, NIGHT.stat().st_size, "bytes")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    main(sys.argv[1])
