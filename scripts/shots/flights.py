"""Writes a --fixture folder's live_flights.json: a few aircraft round a view's centre.

usage: python3 -I flights.py OUT_JSON LAT LON BEARING NOW_MS [STANDS_JSON]

Parked aircraft on the named OSM stands (aeroway=parking_position, from stands/stands.json, made
by airfields.py: the stop end, nose in) nearest the view's centre when there are any within 3 km,
spaced by their wingspans, and one on approach in the air ahead of the camera,
so a shot shows how aircraft are lit.
"""
import json
import math
import sys


def main(argv):
    out, lat, lon, bearing, now = argv[0], float(argv[1]), float(argv[2]), float(argv[3]), float(argv[4])
    b = math.radians(bearing)
    fwd = (math.sin(b), math.cos(b))  # east, north
    right = (math.cos(b), -math.sin(b))
    m_lat = 111_320.0
    m_lon = 111_320.0 * math.cos(math.radians(lat))

    def at(ahead, side):
        e = fwd[0] * ahead + right[0] * side
        n = fwd[1] * ahead + right[1] * side
        return lat + n / m_lat, lon + e / m_lon

    rows = [
        # (ahead m, right m, track offset, alt ft, speed kt, on ground, type, icon)
        (0.0, -90.0, 90, 0, 0, True, "B738", "B738"),
        (60.0, 70.0, 250, 0, 0, True, "A20N", "A320"),
        (-80.0, 20.0, 180, 0, 0, True, "A359", "A359"),
        (220.0, -10.0, 300, 0, 14, True, "B77W", "B77W"),
        (1400.0, 250.0, 200, 1500, 150, False, "A321", "A321"),
    ]
    stands_file = argv[5] if len(argv) > 5 else None
    if stands_file:
        stands = [p for pts in json.load(open(stands_file)).values() for p in pts]

        def dist(p, q=(lat, lon)):
            return math.hypot((p[0] - q[0]) * m_lat, (p[1] - q[1]) * m_lon)

        # named stands only (unnamed ones are often duplicates of a named one), nearest first;
        # each aircraft clear of the others by its own and their half spans, widebodies where
        # there is room, the nose at the stand's stop point (the position is the airframe's
        # middle, half its length back along the heading)
        types = [("A359", "A359", 64.8, 66.8), ("B738", "B738", 35.8, 39.5), ("B77W", "B77W", 64.8, 73.9), ("A20N", "A320", 35.8, 37.6)]
        narrow = [t for t in types if t[2] < 40.0]
        near = sorted((p for p in stands if p[3] and p[2] is not None and dist(p) < 3000), key=dist)
        placed, rows = [], []
        for p in near:
            if len(placed) == 5:
                break
            if any(dist(p, q) < 8.0 for q, _ in placed):
                continue
            want = types[len(placed) % len(types)]
            for t in ([want] + narrow if want not in narrow else [want]):
                if all(dist(p, q) >= (t[2] + s) / 2 + 6.0 for q, s in placed):
                    break
            else:
                continue
            hd = math.radians(p[2])
            back = 0.5 * t[3]
            la = p[0] - math.cos(hd) * back / m_lat
            lo = p[1] - math.sin(hd) * back / m_lon
            placed.append(((p[0], p[1]), t[2]))
            rows.append((la, lo, int(round(p[2])) % 360, 0, 0, True, t[0], t[1]))
        if rows:
            la, lo = at(1400.0, 250.0)
            rows.append((la, lo, int(bearing + 200) % 360, 1500, 150, False, "A321", "A321"))
        else:
            rows = [r for r in rows if not r[5]]
            rows = [(*at(r[0], r[1]), int(bearing + r[2]) % 360) + r[3:] for r in [
                (1400.0, 250.0, 200, 1500, 150, False, "A321", "A321")]]
    else:
        rows = [(*at(r[0], r[1]), int(bearing + r[2]) % 360) + r[3:] for r in rows]
    flights = []
    for i, (la, lo, track, alt, speed, ground, typecode, icon) in enumerate(rows):
        flights.append({
            "id": 9100 + i,
            "lat": round(la, 6),
            "lon": round(lo, 6),
            "track": track,
            "alt": alt,
            "speed": speed,
            "onGround": ground,
            "timestampMs": int(now) - 2000,
            "callsign": f"NGT{i}",
            "flight": f"NG{i}",
            "reg": f"N-NGT{i}",
            "typecode": typecode,
            "origin": "",
            "destination": "",
            "icon": icon,
            "positions": [],
        })
    snap = {"flights": flights, "serverTimeMs": int(now), "requests": 1, "errors": [], "elapsedMs": 120, "authenticated": False}
    with open(out, "w") as f:
        json.dump(snap, f)


if __name__ == "__main__":
    main(sys.argv[1:])
