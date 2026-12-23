"""Luma statistics of screenshots (Rec. 709 luma of the sRGB bytes, 0-255).

usage: python3 -I lumastats.py [--json] IMAGE...

Per image: mean, standard deviation, share of pixels darker than 20 and brighter than 200, the
99.5th percentile (the brightest lights), the mean of the top fifth of the picture (the sky when
tilted) and of the rest (the ground), and the mean colour (R G B) of the whole picture.
"""
import json
import sys

import numpy as np
from PIL import Image


def stats(path):
    img = np.asarray(Image.open(path).convert("RGB"), dtype=np.float64)
    luma = 0.2126 * img[..., 0] + 0.7152 * img[..., 1] + 0.0722 * img[..., 2]
    h = luma.shape[0]
    top = luma[: h // 5]
    rest = luma[h // 5 :]
    return {
        "file": path,
        "mean": round(float(luma.mean()), 1),
        "std": round(float(luma.std()), 1),
        "dark<20": round(float((luma < 20).mean()), 3),
        "bright>200": round(float((luma > 200).mean()), 4),
        "p99.5": round(float(np.percentile(luma, 99.5)), 1),
        "top_mean": round(float(top.mean()), 1),
        "ground_mean": round(float(rest.mean()), 1),
        "rgb": [round(float(img[..., i].mean()), 1) for i in range(3)],
    }


def main(argv):
    as_json = "--json" in argv
    files = [a for a in argv if a != "--json"]
    if not files:
        print(__doc__)
        return 2
    rows = [stats(f) for f in files]
    if as_json:
        print(json.dumps(rows, indent=1))
        return 0
    print(f"{'file':48} {'mean':>6} {'std':>6} {'<20':>6} {'>200':>7} {'p99.5':>6} {'top':>6} {'ground':>6}  rgb")
    for r in rows:
        name = r["file"].split("/")[-1][:48]
        print(f"{name:48} {r['mean']:6} {r['std']:6} {r['dark<20']:6} {r['bright>200']:7} {r['p99.5']:6} {r['top_mean']:6} {r['ground_mean']:6}  {r['rgb']}")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
