#!/usr/bin/env python3
# /// script
# dependencies = ["duckdb", "numpy", "pmtiles"]
# ///
"""Packs EUBUCCO v0.2's building heights (https://eubucco.com, ODbL) into one PMTiles file.

    uv run scripts/building-heights.py OUT.pmtiles all             (Europe: about 7 GB of memory)
    uv run scripts/building-heights.py OUT.pmtiles SE22 DK01...    (NUTS 2 regions)
    uv run scripts/building-heights.py --check

`.github/workflows/building-heights.yml` builds Europe's and publishes it.

Of each building only the middle of its box and its height are kept. A zoom-14 tile, gzipped
(little-endian), its buildings sorted by x, then y (`rustradar_scene::overture::estimates_of`):

    u32 count; then a column each: u16 x less the one before; u16 y; u8 height, half metres

x and y count 65536 to a tile from its north-west corner (in steps of 4: 10 cm). Left out:
Microsoft's own heights, which run low, and Abruzzo's and Prague's buildings, which are not ODbL.
"""

import gzip
import re
import sys
import urllib.request

import numpy as np
from pmtiles.tile import Compression, TileType, tileid_to_zxy, zxy_to_tileid
from pmtiles.writer import write

ZOOM = 14
BUCKET = "https://s3.eubucco.com/eubucco"
FOLDER = "v0.2/buildings/parquet/"
# a building in 64 bits, to sort Europe's in place: its tile's x and y, its place in it, its height
BITS = 14


def every_region():
    with urllib.request.urlopen(f"{BUCKET}?list-type=2&prefix={FOLDER}&max-keys=1000", timeout=60) as answer:
        listing = answer.read().decode()
    if "<IsTruncated>false<" not in listing:
        sys.exit("the list of regions is cut short")
    return sorted(set(re.findall(r"nuts_id=([A-Z0-9]+)/", listing)))


def read(db, region):
    """The longitudes, latitudes and heights of a region's buildings."""
    rows = db.execute(
        """select st_x(p) lon, st_y(p) lat, height::double height from (
            select height, st_transform(st_point((bbox.xmin + bbox.xmax) / 2, (bbox.ymin + bbox.ymax) / 2),
                'EPSG:3035', 'EPSG:4326', always_xy := true) p
            from read_parquet(?)
            where height > 0 and height_source <> 'msft'
                and geometry_source not in ('gov-czechia-prague', 'gov-italy-abruzzo'))""",
        [f"{BUCKET}/{FOLDER}nuts_id={region}/{region}.parquet"],
    ).fetchnumpy()
    return (np.ma.getdata(rows[name]) for name in ("lon", "lat", "height"))


def packed(lon, lat, heights):
    across = 1 << (ZOOM + BITS)
    x = ((lon + 180) / 360 * across).astype(np.uint64)
    y = ((1 - np.arcsinh(np.tan(np.radians(lat))) / np.pi) / 2 * across).astype(np.uint64)
    place = (1 << BITS) - 1
    key = x >> BITS << ZOOM | y >> BITS
    return (key << BITS | x & place) << (BITS + 8) | (y & place) << 8 | np.rint(heights * 2).clip(1, 255).astype(np.uint64)


def tiles_of(buildings):
    """Each tile's id and bytes, by id."""
    buildings.sort()
    starts = [0]
    # (a step at a time: a column of all of Europe's tiles would be as big as the buildings)
    for a in range(1, len(buildings), 1 << 24):
        tile = buildings[a - 1 : a + (1 << 24)] >> (2 * BITS + 8)
        starts.extend((np.flatnonzero(tile[1:] != tile[:-1]) + a).tolist())
    starts.append(len(buildings))
    tiles = []
    for a, b in zip(starts, starts[1:]):
        tile = int(buildings[a]) >> (2 * BITS + 8)
        tiles.append((zxy_to_tileid(ZOOM, tile >> ZOOM, tile & (1 << ZOOM) - 1), a, b))
    place = (1 << BITS) - 1
    for tile, a, b in sorted(tiles):
        held = buildings[a:b]
        x, y = (((held >> shift & place) << 16 - BITS).astype("<u2") for shift in (BITS + 8, 8))
        columns = np.diff(x, prepend=x.dtype.type(0)).astype("<u2"), y, held.astype(np.uint8)
        yield tile, np.uint32(b - a).tobytes() + b"".join(c.tobytes() for c in columns)


def pack(out, regions):
    import duckdb

    db = duckdb.connect()
    db.execute("install httpfs; load httpfs; install spatial; load spatial; set http_retries = 8; set http_timeout = 120")
    parts, bounds = [], []
    for i, region in enumerate(regions, 1):
        lon, lat, heights = read(db, region)
        if len(lon):
            parts.append(packed(lon, lat, heights))
            bounds.append((lon.min(), lat.min(), -lon.max(), -lat.max()))
        print(f"{i}/{len(regions)} {region}: {len(lon)}", flush=True)
    buildings = np.empty(sum(map(len, parts)), np.uint64)
    at = len(buildings)
    while parts:
        part = parts.pop()
        buildings[at - len(part) : at] = part
        at -= len(part)
    count = 0
    with write(out) as archive:
        for tile, data in tiles_of(buildings):
            archive.write_tile(tile, gzip.compress(data, 9, mtime=0))
            count += 1
        west, south, east, north = (int(abs(v) * 1e7) * (-1 if v < 0 else 1) for v in np.min(bounds, axis=0) * [1, 1, -1, -1])
        archive.finalize(
            {
                "tile_type": TileType.UNKNOWN, "tile_compression": Compression.GZIP, "min_zoom": ZOOM, "max_zoom": ZOOM,
                "min_lon_e7": west, "min_lat_e7": south, "max_lon_e7": east, "max_lat_e7": north,
                "center_zoom": ZOOM, "center_lon_e7": (west + east) // 2, "center_lat_e7": (south + north) // 2,
            },
            {"attribution": "EUBUCCO v0.2, © OpenStreetMap contributors and others (ODbL)"},
        )
    print(f"{out}: {len(buildings)} buildings, {count} tiles")


def check():
    # two in one tile out of order, and one a tile east
    lon, lat = np.array([13.1940, 13.1930, 13.2100]), np.array([55.7040, 55.7041, 55.7040])
    tiles = {tileid_to_zxy(tile): data for tile, data in tiles_of(packed(lon, lat, np.array([20.4, 9.6, 300.0])))}
    (_, x, y), (_, east, same) = sorted(tiles)
    data = tiles[ZOOM, x, y]
    assert (east, same) == (x + 1, y) and tiles[ZOOM, east, same][-1] == 255
    assert np.frombuffer(data[:4], "<u4")[0] == 2 and list(data[-2:]) == [19, 41]
    xs = np.cumsum(np.frombuffer(data[4:8], "<u2"))
    assert np.allclose((x + xs / 65536) / (1 << ZOOM) * 360 - 180, [13.1930, 13.1940], atol=2e-6)
    print("ok")


if __name__ == "__main__":
    if sys.argv[1:] == ["--check"]:
        check()
    elif len(sys.argv) > 2:
        pack(sys.argv[1], every_region() if sys.argv[2:] == ["all"] else sys.argv[2:])
    else:
        sys.exit(__doc__)
