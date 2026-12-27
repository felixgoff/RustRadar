#!/usr/bin/env python3
# /// script
# dependencies = ["duckdb", "numpy", "pmtiles"]
# ///
"""Packs EUBUCCO v0.2's building heights (https://eubucco.com, ODbL) into one PMTiles file.

    uv run scripts/building-heights.py OUT.pmtiles SE22 DK01...    (NUTS 2 regions)
    uv run scripts/building-heights.py --check

Of each building only the middle of its box and its height are kept. A zoom-14 tile, gzipped
(little-endian), its buildings sorted by x, then y (`rustradar_scene::overture::estimates_of`):

    u32 count; then a column each: u16 x less the one before; u16 y; u8 height, half metres

x and y count 65536 to a tile from its north-west corner. Left out: Microsoft's own heights, which
run low, and Abruzzo's and Prague's buildings, which are not ODbL.
"""

import gzip
import sys

import numpy as np
from pmtiles.tile import Compression, TileType, zxy_to_tileid
from pmtiles.writer import write

ZOOM = 14
REGION = "https://s3.eubucco.com/eubucco/v0.2/buildings/parquet/nuts_id={0}/{0}.parquet"


def read(regions):
    """The longitudes, latitudes and heights of the regions' buildings."""
    import duckdb

    db = duckdb.connect()
    db.execute("install httpfs; load httpfs; install spatial; load spatial")
    rows = db.execute(
        """select st_x(p) lon, st_y(p) lat, height::double height from (
            select height, st_transform(st_point((bbox.xmin + bbox.xmax) / 2, (bbox.ymin + bbox.ymax) / 2),
                'EPSG:3035', 'EPSG:4326', always_xy := true) p
            from read_parquet(?)
            where height > 0 and height_source <> 'msft'
                and geometry_source not in ('gov-czechia-prague', 'gov-italy-abruzzo'))""",
        [[REGION.format(r) for r in regions]],
    ).fetchnumpy()
    return rows["lon"], rows["lat"], rows["height"]


def tiles_of(lon, lat, heights):
    """Each tile's x, y and bytes."""
    across = 65536 << ZOOM
    x = ((lon + 180) / 360 * across).astype(np.int64)
    y = ((1 - np.arcsinh(np.tan(np.radians(lat))) / np.pi) / 2 * across).astype(np.int64)
    order = np.lexsort((y, x, y >> 16, x >> 16))
    x, y, heights = x[order], y[order], np.rint(heights[order] * 2).clip(1, 255).astype(np.uint8)
    tile = (x >> 16 << ZOOM) | (y >> 16)
    starts = np.flatnonzero(np.r_[True, tile[1:] != tile[:-1]])
    for a, b in zip(starts, [*starts[1:], len(tile)]):
        columns = np.diff(x[a:b] & 65535, prepend=0).astype("<u2"), (y[a:b] & 65535).astype("<u2"), heights[a:b]
        yield int(x[a] >> 16), int(y[a] >> 16), np.uint32(b - a).tobytes() + b"".join(c.tobytes() for c in columns)


def pack(out, regions):
    lon, lat, heights = read(regions)
    tiles = sorted((zxy_to_tileid(ZOOM, x, y), data) for x, y, data in tiles_of(lon, lat, heights))
    with write(out) as archive:
        for tile, data in tiles:
            archive.write_tile(tile, gzip.compress(data, 9, mtime=0))
        west, south, east, north = (int(v * 1e7) for v in (lon.min(), lat.min(), lon.max(), lat.max()))
        archive.finalize(
            {
                "tile_type": TileType.UNKNOWN, "tile_compression": Compression.GZIP, "min_zoom": ZOOM, "max_zoom": ZOOM,
                "min_lon_e7": west, "min_lat_e7": south, "max_lon_e7": east, "max_lat_e7": north,
                "center_zoom": ZOOM, "center_lon_e7": (west + east) // 2, "center_lat_e7": (south + north) // 2,
            },
            {"attribution": "EUBUCCO v0.2, © OpenStreetMap contributors and others (ODbL)"},
        )
    print(f"{out}: {len(lon)} buildings, {len(tiles)} tiles")


def check():
    # two in one tile out of order, and one a tile east
    lon, lat = np.array([13.1940, 13.1930, 13.2100]), np.array([55.7040, 55.7041, 55.7040])
    (x, y, data), (east, same, _) = tiles_of(lon, lat, np.array([20.4, 9.6, 300.0]))
    assert (east, same) == (x + 1, y)
    assert np.frombuffer(data[:4], "<u4")[0] == 2 and list(data[-2:]) == [19, 41]
    xs = np.cumsum(np.frombuffer(data[4:8], "<u2"))
    assert np.allclose((x + xs / 65536) / (1 << ZOOM) * 360 - 180, [13.1930, 13.1940], atol=1e-6)
    print("ok")


if __name__ == "__main__":
    if sys.argv[1:] == ["--check"]:
        check()
    elif len(sys.argv) > 2:
        pack(sys.argv[1], sys.argv[2:])
    else:
        sys.exit(__doc__)
