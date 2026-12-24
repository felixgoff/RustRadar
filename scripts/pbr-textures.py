#!/usr/bin/env python3
"""
Lays Poly Haven's scanned materials (https://polyhaven.com, CC0) into the realistic map's texture
layers in textures/realistic/, over Streets GL's (scripts/realistic-textures.py makes those), then
scripts/compress-textures.mjs makes the app's files:

    python3 scripts/pbr-textures.py path/to/a/download/folder

A scan gives a layer its detail: colour, normals, roughness and the shade in its crevices. The
layer keeps its own mean colour and mean roughness, so the light tuned against them holds, and
with `keep` its own large patches too. Run it on Streets GL's layers (`git checkout` them first):
a second run would take the first's for them. Needs Pillow, NumPy and curl.

The ground's normal maps carry two axes in red and green and, in blue, how much rougher than its
surface a texel is (128: as rough).
"""

import subprocess
import sys
from pathlib import Path

import numpy as np
from PIL import Image

SIZE = 512
OUT = Path(__file__).resolve().parent.parent / "textures" / "realistic"
URL = "https://dl.polyhaven.org/file/ph-assets/Textures/jpg/1k/{0}/{0}_{1}_1k.jpg"

# layer: (scan, repeats of it across the layer, keep the layer's own patches, its colours' strength)
BUILDINGS = {
    "plaster-wall": ("plastered_wall_04", 1, False, 0.8),
    "brick-wall": ("red_brick_03", 4, False, 1.0),
    "block-wall": ("concrete_block_wall", 2, False, 1.0),
    "wood-wall": ("white_planks_clean", 2, False, 1.0),
    "roof-tar": ("bitumen", 1, False, 0.6),
    "roof-concrete": ("concrete_floor_worn_001", 3, False, 1.0),
    "roof-metal": ("box_profile_metal_sheet", 2, False, 0.8),
    "roof-tiles": ("clay_roof_tiles_02", 1, False, 0.4),
    "roof-eternit": ("asbestos_sheet", 2, False, 1.0),
}
# the airports' alone, made whole: scan, repeats, mean colour (sRGB) and roughness
NEW = {
    "roof-gravel": ("gravel_floor_02", 2, 128, 0.9),
    "door-shutter": ("painted_metal_shutter", 1, 200, 0.45),
}
WINDOWS = ["plaster", "brick", "block", "wood"]
GROUND = {
    "grass": ("leafy_grass", 8, True, 0.8),
    "park": ("leafy_grass", 8, True, 0.7),
    "pitch": ("leafy_grass", 8, True, 0.6),
    "forest": ("forrest_ground_01", 5, True, 1.0),
    "sand": ("aerial_sand", 1, False, 1.0),
    "rock": ("aerial_rocks_02", 1, False, 1.0),
    "soil": ("dirt_aerial_02", 1, False, 1.0),
    "pavement": ("concrete_floor_worn_001", 3, False, 0.9),
    "asphalt": ("aerial_asphalt_01", 1, False, 1.0),
    "gravel": ("gravel_stones", 3, False, 1.0),
    "cobblestone": ("patterned_cobblestone", 2, False, 1.0),
    "wood": ("wood_planks", 3, False, 1.0),
    "cycleway": ("clean_asphalt", 3, False, 0.8),
}
# ...and those that stay Streets GL's
GROUND_KEPT = ["farmland0", "farmland1", "farmland2", "garden", "road", "road-unmarked", "railway", "dirt", "tram", "terrain"]
# how far a scan's own large patches are evened out
EVEN = 0.8
LUM = np.array([0.2126, 0.7152, 0.0722])


def linear(a):
    return np.where(a <= 0.04045, a / 12.92, ((a + 0.055) / 1.055) ** 2.4)


def srgb(a):
    a = np.clip(a, 0, 1)
    return np.where(a <= 0.0031308, a * 12.92, 1.055 * a ** (1 / 2.4) - 0.055)


def read(path, size=SIZE):
    image = Image.open(path).convert("RGB")
    return np.asarray(image.resize((size, size), Image.LANCZOS) if image.width != size else image, dtype=np.float64) / 255


def write(a, name, quality):
    Image.fromarray((np.clip(a, 0, 1) * 255 + 0.5).astype(np.uint8), "RGB").save(OUT / f"{name}.webp", "WEBP", quality=quality, method=6)


def blur(a, sigma):
    """A Gaussian blur that wraps round, as the texture does."""
    f = np.fft.fftfreq(a.shape[0])
    g = np.exp(-2 * (np.pi * sigma) ** 2 * (f[:, None] ** 2 + f[None, :] ** 2))
    return np.real(np.fft.ifft2(np.fft.fft2(a, axes=(0, 1)) * g[..., None], axes=(0, 1)))


def scan(folder, name, repeats):
    """The scan's colour (linear, its crevices shaded), normal and roughness, `repeats` across."""
    maps = {}
    for kind in ("diff", "nor_gl", "arm"):
        path = folder / f"{name}_{kind}_1k.jpg"
        if not path.exists():
            subprocess.run(["curl", "-sSf", "--retry", "3", "-o", str(path), URL.format(name, kind)], check=True)
        # (cut to whole pixels a repeat, then to the layer's size)
        one = -(-SIZE // repeats)
        a = np.tile(read(path, one), (repeats, repeats, 1))
        maps[kind] = a if a.shape[0] == SIZE else np.asarray(Image.fromarray((a * 255).astype(np.uint8)).resize((SIZE, SIZE), Image.LANCZOS), dtype=np.float64) / 255
    colour = linear(maps["diff"]) * (0.4 + 0.6 * maps["arm"][..., :1])
    # (level: a scan leaning a few degrees would turn a whole wall out of a grazing sun)
    maps["nor_gl"][..., :2] += 0.5 - maps["nor_gl"][..., :2].mean((0, 1))
    return colour, maps["nor_gl"], maps["arm"][..., 1]


def coloured(colour, own, keep, strength, grey):
    """The scan's colour round the layer's own: its mean, or its large patches; with `grey` the
    scan's shades alone. The scan's own large patches, which would show it repeat, are evened."""
    if grey:
        colour = np.repeat((colour @ LUM)[..., None], 3, axis=2)
    around = np.maximum(blur(colour, SIZE / 24) if keep else blur(colour, SIZE / 12) ** EVEN * colour.mean((0, 1)) ** (1 - EVEN), 1e-3)
    base = blur(own, SIZE / 48) if keep else np.broadcast_to(own.mean((0, 1)), own.shape)
    out = base * np.clip(colour / around, 0, 4) ** strength
    for _ in range(4):
        out = np.clip(out * (own.mean((0, 1)) / np.maximum(out.mean((0, 1)), 1e-6)), 0, 1)
    return srgb(out)


def main():
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    folder = Path(sys.argv[1])
    folder.mkdir(parents=True, exist_ok=True)
    for name, (which, repeats, keep, strength) in BUILDINGS.items():
        colour, normal, rough = scan(folder, which, repeats)
        own, mask = linear(read(OUT / f"{name}.color.webp")), read(OUT / f"{name}.mask.webp")
        # (a building's own colour tints it: the scan's shades alone)
        write(coloured(colour, own, keep, strength, True), f"{name}.color", 88)
        write(normal, f"{name}.normal", 90)
        mask = np.broadcast_to(mask.mean((0, 1)), mask.shape).copy()
        mask[..., 0] = np.clip(mask[..., 0] * rough / rough.mean(), 0.05, 1)
        if name == "brick-wall":
            # (the mortar keeps its own colour: the greyest texels, as many as Streets GL's had)
            red = colour[..., 0] / np.maximum(colour.sum(axis=2), 1e-6)
            mask[..., 2] = red > np.quantile(red, 1 - mask[..., 2].mean())
        write(mask, f"{name}.mask", 90)
    # a window set in each wall: Streets GL's, frame and all (its dark frame's box)
    for wall in WINDOWS:
        frame = read(OUT / f"{wall}-window.color.webp").max(axis=2) < 40 / 255
        ys, xs = np.where(frame)
        y, x = slice(ys.min(), ys.max() + 1), slice(xs.min(), xs.max() + 1)
        for kind, quality in (("color", 88), ("normal", 90), ("mask", 90)):
            a, window = read(OUT / f"{wall}-wall.{kind}.webp"), read(OUT / f"{wall}-window.{kind}.webp")
            a[y, x] = window[y, x]
            write(a, f"{wall}-window.{kind}", quality)
    for name, (which, repeats, mean, roughness) in NEW.items():
        colour, normal, rough = scan(folder, which, repeats)
        write(coloured(colour, np.full((SIZE, SIZE, 3), linear(np.float64(mean / 255))), False, 1.0, True), f"{name}.color", 88)
        write(normal, f"{name}.normal", 90)
        mask = np.zeros((SIZE, SIZE, 3))
        mask[..., 0] = np.clip(roughness * rough / rough.mean(), 0.05, 1)
        write(mask, f"{name}.mask", 90)
        Image.new("RGB", (128, 128)).save(OUT / f"{name}.glow.webp", "WEBP", quality=85, method=6)
    for name, (which, repeats, keep, strength) in GROUND.items():
        colour, normal, rough = scan(folder, which, repeats)
        write(coloured(colour, linear(read(OUT / f"{name}.color.webp")), keep, strength, name == "rock"), f"{name}.color", 88)
        normal[..., 2] = np.clip(0.5 * rough / rough.mean(), 0, 1)
        write(normal, f"{name}.normal", 90)
    for name in GROUND_KEPT:
        normal = read(OUT / f"{name}.normal.webp")
        normal[..., 2] = 0.5
        write(normal, f"{name}.normal", 90)


if __name__ == "__main__":
    main()
