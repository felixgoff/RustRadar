#!/usr/bin/env python3
"""
Builds the realistic map's waves (textures/realistic/water.normal.webp): the
normals of a wind-blown sea, made here from the Phillips spectrum (Tessendorf,
"Simulating Ocean Water"), its crests pinched as real ones are. The wind blows
along +x and the tile repeats without a seam:

    python3 scripts/water-texture.py

The shader (`water_waves`, crates/map/src/shaders/lib/seen_ground.wgsl) lays it
at several sizes, from ripples to swell. Needs Pillow, NumPy and SciPy.
"""

from pathlib import Path

import numpy as np
from PIL import Image
from scipy.ndimage import map_coordinates

SIZE = 512
OUT = Path(__file__).resolve().parent.parent / "textures/realistic/water.normal.webp"
# the longest waves, in waves to the tile: enough of them that the repeats do not show
PEAK = 6.0
# how much steeper than flat, as the standard deviation of the slope
SLOPE = 0.22
# how far the crests are pinched (1: until they would break)
CHOP = 0.8


def main():
    rng = np.random.default_rng(7)
    f = np.fft.fftfreq(SIZE, 1 / SIZE)
    kx, ky = np.meshgrid(f, f)
    k = np.hypot(kx, ky)
    k[0, 0] = 1
    # along the wind, the longest waves the most (their crests are long), the short ones less so
    along = kx / k
    spread = np.abs(along) ** (2 + 14 * np.exp(-k / (3 * PEAK))) * np.where(along < 0, 0.1, 1)
    power = np.exp(-((PEAK / k) ** 2)) / k**4 * spread * np.exp(-((k / (SIZE / 9)) ** 2))
    power[0, 0] = 0
    noise = rng.normal(size=k.shape) + 1j * rng.normal(size=k.shape)
    waves = noise * np.sqrt(power)

    def field(spectrum):
        return np.fft.ifft2(spectrum).real

    # (all in tiles)
    sx, sy = field(2j * np.pi * kx * waves), field(2j * np.pi * ky * waves)
    scale = SLOPE / np.sqrt((sx**2 + sy**2).mean() / 2)
    height, dx, dy = field(waves) * scale, field(1j * kx / k * waves) * scale, field(1j * ky / k * waves) * scale
    # each point of the surface is where the wave has moved it to: find what has moved to each pixel
    y, x = np.mgrid[0:SIZE, 0:SIZE].astype(float)
    px, py = x.copy(), y.copy()
    at = lambda a: map_coordinates(a, [py, px], order=1, mode="grid-wrap")
    for _ in range(12):
        px, py = x - CHOP * SIZE * at(dx), y - CHOP * SIZE * at(dy)
    h = map_coordinates(height, [py, px], order=3, mode="grid-wrap") * SIZE
    n = np.dstack([np.roll(h, 1, 1) - np.roll(h, -1, 1), np.roll(h, 1, 0) - np.roll(h, -1, 0), np.full_like(h, 2)])
    n /= np.linalg.norm(n, axis=2, keepdims=True)
    Image.fromarray((n * 127.5 + 128).clip(0, 255).astype(np.uint8)).save(OUT, "WEBP", lossless=True, method=6)
    print(OUT, OUT.stat().st_size, "bytes")


if __name__ == "__main__":
    main()
