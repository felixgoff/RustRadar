//! The airport models' buildings: terminals, hangars, car parks, control towers and floodlight
//! masts (the rules are the module's header, `super`).

use glam::{DVec2, DVec3};

use super::mesh::{Mesh, outward};
use super::{
    ARCH_RISE, CAB_GLASS, CAR, CLADDING, CONCRETE, DARK, DECK, CABIN, DECK_LIT, DECK_STOREY_M, DECK_TOP, DOOR, FLOODLIT, GLASS, HANGAR_ROOF, HANGAR_WALL, Material,
    ModelLight, PARAPET_M, ROOF, STEEL, area, hash,
};
use crate::apron_lights::{Local, Ring, segment_distance};
use crate::geom::walls_axis;
use crate::roofs::{RoofInput, roof_parts};

/// Rooftop plant on a terminal: a grid of cells this big along the building, each with an air
/// handler on this share of them and a plant room on that; kept this far in from the roof's edge;
/// at most this many boxes a building; none on a roof smaller than this, m².
pub const PLANT_CELL_M: f64 = 22.0;
pub const PLANT_SHARE: f64 = 0.32;
pub const PLANT_ROOM_SHARE: f64 = 0.05;
pub const PLANT_EDGE_M: f64 = 3.0;
pub const MAX_PLANT: usize = 600;
pub const MIN_PLANT_ROOF_M2: f64 = 1500.0;
/// A terminal's rooflights: this wide, their upstand and their ridge over it; rows this far apart;
/// at least and at most this long, found in steps of this; none on a roof smaller than this, m².
pub const ROOFLIGHT_M: [f64; 3] = [5.0, 0.9, 1.5];
pub const ROOFLIGHT_ROW_M: f64 = 32.0;
pub const ROOFLIGHT_SHORT_M: f64 = 12.0;
pub const ROOFLIGHT_LONG_M: f64 = 48.0;
const ROOFLIGHT_STEP_M: f64 = 2.0;
pub const MIN_ROOFLIT_M2: f64 = 4000.0;

/// A hangar is drawn as a box with a barrel roof where its footprint fills this share of the box
/// round it; its door is at least this wide.
pub const RECT_FILL: f64 = 0.85;
pub const MIN_DOOR_M: f64 = 12.0;
/// Where a hangar's door faces: the outside of each side this far out is looked at (on an apron or
/// by a stand counts).
pub const DOOR_LOOK_M: f64 = 30.0;
pub const DOOR_STAND_M: f64 = 60.0;

/// Cars parked on a car park's roof: bays this wide and deep, an aisle between each two rows, this
/// share of bays taken, kept this far in from the edge; at most this many on all the roofs (an
/// airport's: shared by its car parks).
pub const BAY_M: [f64; 2] = [2.6, 5.0];
pub const AISLE_M: f64 = 6.5;
pub const BAYS_TAKEN: f64 = 0.55;
pub const BAY_EDGE_M: f64 = 2.5;
pub const MAX_CARS: usize = 2500;
/// Lamp posts on a car park's roof: this far apart, this high; their light.
pub const DECK_LAMP_SPACING_M: f64 = 30.0;
pub const DECK_LAMP_M: f64 = 6.0;
pub const DECK_LAMP: [u8; 3] = [255, 214, 160];

/// Hangar cladding's colours (sRGB): light greys, off-white, a pale blue-grey, a beige.
const HANGAR_TINTS: [[u8; 3]; 5] = [[206, 208, 210], [228, 226, 218], [176, 188, 198], [214, 206, 188], [150, 158, 164]];
/// A control tower's obstruction lights.
const OBSTRUCTION_RED: [u8; 3] = [255, 40, 24];

fn byte(seed: u64, salt: u64) -> u8 {
    (hash(seed, salt) * 255.0) as u8
}

/// Metres from `q` to the nearest edge of `ring` (inside or out).
fn edge_distance(ring: &Ring, q: DVec2) -> f64 {
    ring.edges().map(|(a, b)| segment_distance(q, a, b)).fold(f64::INFINITY, f64::min)
}

/// [`walls_axis`] of a ring.
pub fn principal_axis(points: &[DVec2]) -> DVec2 {
    walls_axis((0..points.len()).map(|i| points[(i + 1) % points.len()] - points[i]))
}

/// The smallest box round `points` with a side along one of their edges: its middle, its long
/// axis (a unit vector) and its half length and width (length first).
pub fn oriented_box(points: &[DVec2]) -> (DVec2, DVec2, [f64; 2]) {
    let mut best: Option<(f64, DVec2, DVec2, [f64; 2])> = None;
    for i in 0..points.len() {
        let d = (points[(i + 1) % points.len()] - points[i]).normalize_or_zero();
        if d == DVec2::ZERO {
            continue;
        }
        let side = d.perp();
        let (mut lo, mut hi) = (DVec2::splat(f64::INFINITY), DVec2::splat(f64::NEG_INFINITY));
        for &p in points {
            let q = DVec2::new(p.dot(d), p.dot(side));
            lo = lo.min(q);
            hi = hi.max(q);
        }
        let size = hi - lo;
        let a = size.x * size.y;
        if best.is_none_or(|b| a < b.0) {
            let mid = 0.5 * (lo + hi);
            let centre = d * mid.x + side * mid.y;
            let (axis, half) = if size.x >= size.y { (d, [0.5 * size.x, 0.5 * size.y]) } else { (side, [0.5 * size.y, 0.5 * size.x]) };
            best = Some((a, centre, axis, half));
        }
    }
    best.map_or((DVec2::ZERO, DVec2::X, [0.0, 0.0]), |(_, c, a, h)| (c, a, h))
}

/// A terminal or a part of one: its outline and courtyards' walls of curtain-wall glazing from
/// `z0` to `h` (storeys `storey` apart), its flat roof [`PARAPET_M`] under their top with the
/// rooflights and plant on it, or its pitched one (`roof`: its shape and height, part of `h`).
pub(crate) fn terminal(mesh: &mut Mesh, ring: &Ring, [z0, h]: [f64; 2], storey: f64, roof: Option<(&str, f64)>, seed: u64) {
    if z0 > 0.0 {
        mesh.polygon(&ring.points, &ring.holes, z0, false, [0.0; 2], Material::new(CLADDING, 0));
    }
    let xy = |r: &[DVec2]| r.iter().map(|p| p.to_array()).collect::<Vec<_>>();
    if let Some((shape, rise)) = roof {
        let holes: Vec<Vec<[f64; 2]>> = ring.holes.iter().map(|h| xy(h)).collect();
        let parts = roof_parts(&RoofInput { ring: &xy(&ring.points), holes: &holes, base: h - rise, height: rise, shape, orientation: None, direction: None });
        if !parts.walls.is_empty() {
            let glass = Material::new(GLASS, byte(seed, 1));
            let mut u = 0.0;
            for r in std::iter::once(&ring.points).chain(&ring.holes) {
                u = mesh.ring_walls(r, z0, h - rise, u, [h - rise, storey], glass);
            }
            for i in 0..parts.walls.len() {
                let v3 = |a: &[f64]| glam::DVec3::new(a[3 * i], a[3 * i + 1], a[3 * i + 2]);
                let kind = if parts.walls[i] { CLADDING } else { super::HANGAR_ROOF };
                let k = mesh.vertex(v3(&parts.positions), v3(&parts.normals), [parts.uvs[2 * i], parts.uvs[2 * i + 1]], [0.0; 2], Material::new(kind, byte(seed, 2)));
                mesh.indices.push(k);
            }
            return;
        }
    }
    let glass = Material::new(GLASS, byte(seed, 1));
    let extent = [h, storey];
    let mut u = mesh.ring_walls(&ring.points, z0, h, 0.0, extent, glass);
    for hole in &ring.holes {
        u = mesh.ring_walls(hole, z0, h, u, extent, glass);
    }
    let roof_z = h - PARAPET_M;
    mesh.polygon_on(&ring.points, &ring.holes, roof_z, true, [h, storey], Material::new(ROOF, byte(seed, 2)), (DVec2::ZERO, principal_axis(&ring.points)));
    let lights = rooflights(mesh, ring, roof_z, seed);
    plant(mesh, ring, roof_z, seed, &lights);
}

/// The long glazed rooflights over a terminal's hall on its flat roof at `z`: rows along the
/// building's axis [`ROOFLIGHT_ROW_M`] apart, each a low pitched house of glass wherever the roof
/// is wide enough for it; their middle lines.
fn rooflights(mesh: &mut Mesh, ring: &Ring, z: f64, seed: u64) -> Vec<[DVec2; 2]> {
    let mut made = Vec::new();
    if area(ring) < MIN_ROOFLIT_M2 {
        return made;
    }
    let [w, up, ridge] = ROOFLIGHT_M;
    let axis = principal_axis(&ring.points);
    let side = axis.perp();
    let range = |d: DVec2| ring.points.iter().map(|p| p.dot(d)).fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), v| (lo.min(v), hi.max(v)));
    let ((x0, x1), (y0, y1)) = (range(axis), range(side));
    let rows = ((y1 - y0) / ROOFLIGHT_ROW_M).floor().max(1.0);
    let clear = |q: DVec2| ring.contains(q) && edge_distance(ring, q) > 0.5 * w + PLANT_EDGE_M;
    let glass = Material::new(super::SKYLIGHT, byte(seed, 3));
    for j in 0..rows as usize {
        let y = y0 + (y1 - y0) * (j as f64 + 0.5) / rows;
        let at = |x: f64| axis * x + side * y;
        let mut from = None;
        let mut x = x0;
        while x <= x1 + ROOFLIGHT_STEP_M {
            let ok = x <= x1 && clear(at(x));
            match (ok, from) {
                (true, None) => from = Some(x),
                // (broken every so often, as a roof's joints break it)
                (_, Some(a)) if !ok || x - a >= ROOFLIGHT_LONG_M => {
                    let b = x - 2.0 * ROOFLIGHT_STEP_M;
                    if b - a >= ROOFLIGHT_SHORT_M {
                        let (p, q, s) = (at(a), at(b), side * (0.5 * w));
                        let foot = [p - s, q - s, q + s, p + s];
                        mesh.ring_walls(&foot, z, z + up, 0.0, [up, 0.0], Material::new(CLADDING, 0));
                        let (e, r) = (z + up, z + up + ridge);
                        let slope = (0.5 * w).hypot(ridge);
                        for (c, d, out) in [(p - s, q - s, -side), (q + s, p + s, side)] {
                            let (rc, rd) = (c + if out == side { -s } else { s }, d + if out == side { -s } else { s });
                            let n = (out * ridge).extend(0.5 * w).normalize();
                            mesh.quad([c.extend(e), d.extend(e), rd.extend(r), rc.extend(r)], n, [[0.0, 0.0], [b - a, 0.0], [b - a, slope], [0.0, slope]], [slope, 0.0], glass);
                        }
                        for (c, d, top, out) in [(p + s, p - s, p, -axis), (q - s, q + s, q, axis)] {
                            let i = [(c.extend(e), 0.0, 0.0), (d.extend(e), w, 0.0), (top.extend(r), 0.5 * w, ridge)].map(|(v, u, h)| mesh.vertex(v, out.extend(0.0), [u, h], [ridge, 0.0], glass));
                            mesh.indices.extend(i);
                        }
                        made.push([p, q]);
                    }
                    from = None;
                }
                _ => {}
            }
            x += ROOFLIGHT_STEP_M;
        }
    }
    made
}

/// The plant on a flat roof at `z` over `ring`: air handlers and plant rooms on a grid along the
/// building's axis, clear of the roof's edge.
pub(crate) fn plant(mesh: &mut Mesh, ring: &Ring, z: f64, seed: u64, rooflights: &[[DVec2; 2]]) {
    if area(ring) < MIN_PLANT_ROOF_M2 {
        return;
    }
    let axis = principal_axis(&ring.points);
    let side = axis.perp();
    let (mut lo, mut hi) = (DVec2::splat(f64::INFINITY), DVec2::splat(f64::NEG_INFINITY));
    for &p in &ring.points {
        let q = DVec2::new(p.dot(axis), p.dot(side));
        lo = lo.min(q);
        hi = hi.max(q);
    }
    let cells = ((hi - lo) / PLANT_CELL_M).ceil();
    let mut made = 0;
    for j in 0..cells.y as u64 {
        for i in 0..cells.x as u64 {
            let cell = seed.wrapping_mul(0x9E37) ^ (j << 20) ^ i;
            let pick = hash(cell, 11);
            let room = pick < PLANT_ROOM_SHARE;
            if pick >= PLANT_SHARE + PLANT_ROOM_SHARE && !room {
                continue;
            }
            let [h1, h2, h3, h4, h5] = [12, 13, 14, 15, 16].map(|s| hash(cell, s));
            let (l, w, ht) = if room { (9.0 + 9.0 * h1, 6.0 + 5.0 * h2, 2.8 + 1.2 * h3) } else { (2.5 + 6.0 * h1, 1.8 + 2.6 * h2, 1.2 + 1.5 * h3) };
            let q = lo + DVec2::new((i as f64 + 0.2 + 0.6 * h4) * PLANT_CELL_M, (j as f64 + 0.2 + 0.6 * h5) * PLANT_CELL_M);
            let c = axis * q.x + side * q.y;
            let reach = 0.5 * l.hypot(w) + PLANT_EDGE_M;
            if !ring.contains(c) || edge_distance(ring, c) < reach || rooflights.iter().any(|&[a, b]| segment_distance(c, a, b) < reach + 0.5 * ROOFLIGHT_M[0]) {
                continue;
            }
            mesh.cuboid(c, axis, [0.5 * l, 0.5 * w], z, z + ht, false, Material::new(super::PLANT, byte(cell, 17)));
            made += 1;
            if made >= MAX_PLANT {
                return;
            }
        }
    }
}

/// A wall from `a` to `b` `top` high, with a door `door_h` high in it from `d0` to `d1` metres
/// along it (none where `d1 <= d0`).
#[allow(clippy::too_many_arguments)]
fn wall_with_door(mesh: &mut Mesh, a: DVec2, b: DVec2, top: f64, u0: f64, door: [f64; 3], wall: Material, door_m: Material) {
    let [d0, d1, door_h] = door;
    let len = a.distance(b);
    let extent = [top, 0.0];
    if d1 <= d0 || door_h <= 0.0 {
        mesh.wall(a, b, 0.0, top, u0, 0.0, extent, wall);
        return;
    }
    let along = (b - a) / len;
    let (p0, p1) = (a + along * d0, a + along * d1);
    mesh.wall(a, p0, 0.0, top, u0, 0.0, extent, wall);
    mesh.wall(p1, b, 0.0, top, u0 + d1, 0.0, extent, wall);
    mesh.wall(p0, p1, door_h, top, u0 + d0, door_h, extent, wall);
    // (the door's own coordinates from its corner: its width and height in `extent`)
    mesh.wall(p0, p1, 0.0, door_h, 0.0, 0.0, [door_h, d1 - d0], door_m);
}

/// Which of `sides` (counter-clockwise round a building, each `[a, b]`) a hangar's door is on:
/// the one whose outside lies most on an apron or by a stand, weighted by its length.
fn door_side(sides: &[[DVec2; 2]], aprons: &[Ring], stands: &[DVec2]) -> usize {
    let score = |&[a, b]: &[DVec2; 2]| {
        let o = outward(a, b);
        let hits = [0.25, 0.5, 0.75]
            .iter()
            .filter(|&&t| {
                let q = a.lerp(b, t) + o * DOOR_LOOK_M;
                aprons.iter().any(|r| r.contains(q)) || stands.iter().any(|s| s.distance_squared(q) <= DOOR_STAND_M * DOOR_STAND_M)
            })
            .count();
        a.distance(b) * (0.2 + hits as f64)
    };
    (0..sides.len()).max_by(|&i, &j| score(&sides[i]).total_cmp(&score(&sides[j]))).unwrap_or(0)
}

/// Where along a side `len` long its door goes, and how high (`[d0, d1, h]`), under `eave`.
fn door_of(len: f64, eave: f64) -> [f64; 3] {
    let inset = (0.08 * len).max(3.0);
    let (d0, d1) = (inset, len - inset);
    if d1 - d0 < MIN_DOOR_M {
        return [0.0; 3];
    }
    [d0, d1, (0.82 * eave).min(eave - 1.5).clamp(4.0, 28.0)]
}

/// A hangar `h` high over `ring`, its door facing the apron.
pub(crate) fn hangar(mesh: &mut Mesh, ring: &Ring, h: f64, aprons: &[Ring], stands: &[DVec2], seed: u64) {
    let s = byte(seed, 3);
    let tint = HANGAR_TINTS[(hash(seed, 4) * HANGAR_TINTS.len() as f64) as usize % HANGAR_TINTS.len()];
    let wall = Material::new(HANGAR_WALL, s).tinted(tint);
    let door = Material::new(DOOR, s).tinted(tint);
    let roof = Material::new(HANGAR_ROOF, s);
    let (centre, axis, half) = oriented_box(&ring.points);
    let fill = area(ring) / (4.0 * half[0] * half[1]).max(1.0);
    if fill >= RECT_FILL && ring.holes.is_empty() && half[1] >= 5.0 {
        let side = axis.perp();
        let corner = |a: f64, b: f64| centre + axis * (a * half[0]) + side * (b * half[1]);
        let c = [corner(-1.0, -1.0), corner(1.0, -1.0), corner(1.0, 1.0), corner(-1.0, 1.0)];
        let sides: Vec<[DVec2; 2]> = (0..4).map(|k| [c[k], c[(k + 1) % 4]]).collect();
        let span = 2.0 * half[1];
        let eave = (h - (span * ARCH_RISE).clamp(1.5, 12.0)).max(6.0).min(h);
        let rise = h - eave;
        let at = door_side(&sides, aprons, stands);
        let mut u = 0.0;
        for (k, &[a, b]) in sides.iter().enumerate() {
            let len = a.distance(b);
            let d = if k == at { door_of(len, eave) } else { [0.0; 3] };
            wall_with_door(mesh, a, b, eave, u, d, wall, door);
            u += len;
        }
        // the barrel roof across the span, along the axis
        const STEPS: usize = 12;
        let profile: Vec<(f64, f64)> = (0..=STEPS)
            .map(|t| {
                let x = -1.0 + 2.0 * t as f64 / STEPS as f64;
                (x * half[1], eave + rise * (1.0 - x * x))
            })
            .collect();
        let mut arc = 0.0;
        for t in 0..STEPS {
            let ((s0, z0), (s1, z1)) = (profile[t], profile[t + 1]);
            let mid = 0.5 * (s0 + s1);
            let slope = -2.0 * rise * mid / (half[1] * half[1]);
            let n = (side.extend(0.0) * -slope + DVec3::Z).normalize();
            let len = (s1 - s0).hypot(z1 - z0);
            let p = |a: f64, s: f64, z: f64| (centre + axis * (a * half[0]) + side * s).extend(z);
            let (u0, u1) = (-half[0], half[0]);
            // (counter-clockwise seen from outside, above: its front face, as `n`)
            mesh.quad([p(-1.0, s0, z0), p(1.0, s0, z0), p(1.0, s1, z1), p(-1.0, s1, z1)], n, [[arc, u0], [arc, u1], [arc + len, u1], [arc + len, u0]], [h, span], roof);
            arc += len;
        }
        // the gable ends over the eaves
        for end in [-1.0, 1.0] {
            let n = (axis * end).extend(0.0);
            let base = (centre + axis * (end * half[0])).extend(eave);
            for t in 0..STEPS {
                let ((s0, z0), (s1, z1)) = (profile[t], profile[t + 1]);
                let p = |s: f64, z: f64| (centre + axis * (end * half[0]) + side * s).extend(z);
                let (a, b) = (p(s0, z0), p(s1, z1));
                // (counter-clockwise seen from outside: the far end's the other way round)
                let corners = if end > 0.0 { [base, b, a] } else { [base, a, b] };
                let i = corners.map(|q| mesh.vertex(q, n, [q.truncate().dot(side), q.z], [eave, 0.0], wall));
                mesh.indices.extend_from_slice(&i);
            }
        }
    } else {
        // a flat-roofed box on its own outline, the door on its best long side
        let pts = &ring.points;
        let sides: Vec<[DVec2; 2]> = (0..pts.len()).map(|k| [pts[k], pts[(k + 1) % pts.len()]]).collect();
        let long: Vec<usize> = (0..sides.len()).filter(|&k| sides[k][0].distance(sides[k][1]) >= MIN_DOOR_M + 6.0).collect();
        let at = if long.is_empty() { usize::MAX } else { long[door_side(&long.iter().map(|&k| sides[k]).collect::<Vec<_>>(), aprons, stands)] };
        let mut u = 0.0;
        for (k, &[a, b]) in sides.iter().enumerate() {
            let len = a.distance(b);
            let d = if k == at { door_of(len, h) } else { [0.0; 3] };
            wall_with_door(mesh, a, b, h, u, d, wall, door);
            u += len;
        }
        for hole in &ring.holes {
            u = mesh.ring_walls(hole, 0.0, h, u, [h, 0.0], wall);
        }
        mesh.polygon_on(&ring.points, &ring.holes, h, true, [h, 0.0], roof, (DVec2::ZERO, axis));
    }
}

/// A multi-storey car park over `ring`, `levels` decks: its façade of slab edges and openings,
/// a parapet, cars on its roof deck and lamp posts lighting it.
/// `cars` is how many more cars may be parked (on all the airport's roofs), counted down.
pub(crate) fn deck(mesh: &mut Mesh, lights: &mut Vec<ModelLight>, local: &Local, ring: &Ring, levels: f64, seed: u64, cars: &mut usize) {
    let top = levels * DECK_STOREY_M;
    let facade = Material::new(DECK, byte(seed, 5));
    let extent = [top + PARAPET_M, DECK_STOREY_M];
    let mut u = mesh.ring_walls(&ring.points, 0.0, top + PARAPET_M, 0.0, extent, facade);
    for hole in &ring.holes {
        u = mesh.ring_walls(hole, 0.0, top + PARAPET_M, u, extent, facade);
    }
    let axis = principal_axis(&ring.points);
    let side = axis.perp();
    let (mut lo, mut hi) = (DVec2::splat(f64::INFINITY), DVec2::splat(f64::NEG_INFINITY));
    for &p in &ring.points {
        let q = DVec2::new(p.dot(axis), p.dot(side));
        lo = lo.min(q);
        hi = hi.max(q);
    }
    // (the roof deck's coordinates from its first bay's corner, along its rows: the shader paints
    // the bays where the cars park)
    let bays = axis * (lo.x + BAY_EDGE_M) + side * (lo.y + BAY_EDGE_M);
    mesh.polygon_on(&ring.points, &ring.holes, top, true, [top, 0.0], Material::new(DECK_TOP, byte(seed, 6)), (bays, axis));
    // two rows of bays a side of each aisle, across the axis
    let module = 2.0 * BAY_M[1] + AISLE_M;
    let mut row = 0u64;
    let mut y = lo.y + BAY_EDGE_M;
    while y + BAY_M[1] <= hi.y - BAY_EDGE_M {
        for (k, off) in [0.5 * BAY_M[1], 1.5 * BAY_M[1]].into_iter().enumerate() {
            let across = y + off;
            let mut x = lo.x + BAY_EDGE_M + 0.5 * BAY_M[0];
            let mut bay = 0u64;
            while x <= hi.x - BAY_EDGE_M {
                let c = axis * x + side * across;
                let cell = seed ^ (row << 24) ^ ((k as u64) << 22) ^ bay;
                if hash(cell, 21) < BAYS_TAKEN && ring.contains(c) && edge_distance(ring, c) > 0.5 * BAY_M[1] + BAY_EDGE_M && *cars > 0 {
                    let q = c - bays;
                    parked_car(mesh, c, side, top, cell, [q.dot(axis), q.dot(axis.perp())]);
                    *cars -= 1;
                }
                x += BAY_M[0];
                bay += 1;
            }
        }
        y += module;
        row += 1;
    }
    // lamp posts on the roof
    let n = ((hi - lo) / DECK_LAMP_SPACING_M).ceil();
    for j in 0..n.y as i64 {
        for i in 0..n.x as i64 {
            let q = lo + DVec2::new((i as f64 + 0.5) * DECK_LAMP_SPACING_M, (j as f64 + 0.5) * DECK_LAMP_SPACING_M);
            let c = axis * q.x + side * q.y;
            if !ring.contains(c) || edge_distance(ring, c) < 4.0 {
                continue;
            }
            mesh.prism(c, 0.14, 0.1, top, top + DECK_LAMP_M, 6, true, [DECK_LAMP_M, 0.0], Material::new(STEEL, 0));
            lights.push(ModelLight { at: local.from(c), height_m: top + DECK_LAMP_M, colour: DECK_LAMP, size_m: 3.0, intensity: 0.9, flash: [0.0; 2], always: false });
        }
    }
}

/// Parked cars' colours (sRGB) and how common each is: a car park seen from above is mostly white,
/// black, grey and silver, a few in colour.
pub const PARKED_PALETTE: [([u8; 3], f64); 8] = [
    ([226, 227, 224], 0.27),
    ([20, 21, 24], 0.22),
    ([160, 163, 167], 0.17),
    ([102, 105, 109], 0.13),
    ([52, 54, 58], 0.09),
    ([26, 40, 78], 0.05),
    ([142, 20, 22], 0.04),
    ([150, 132, 104], 0.03),
];

/// A parked car's colour for `u` from 0 to 1.
pub fn parked_colour(u: f64) -> [u8; 3] {
    let total: f64 = PARKED_PALETTE.iter().map(|p| p.1).sum();
    let mut acc = 0.0;
    for &(c, w) in &PARKED_PALETTE {
        acc += w / total;
        if u < acc {
            return c;
        }
    }
    PARKED_PALETTE[0].0
}

/// A parked car at `c` on a deck at `z`, its length along `along`: a body and a cabin, lit by the
/// deck's lamps (`on_deck`: its place in the deck's frame, as its roof's coordinates run).
fn parked_car(mesh: &mut Mesh, c: DVec2, along: DVec2, z: f64, cell: u64, on_deck: [f64; 2]) {
    let colour = parked_colour(hash(cell, 22));
    let m = Material::new(CAR, byte(cell, 23)).tinted(colour).with(DECK_LIT);
    let first = mesh.vertices.len();
    let length = 4.2 + 0.6 * hash(cell, 24);
    let flip = if hash(cell, 25) < 0.5 { 1.0 } else { -1.0 };
    mesh.cuboid(c, along, [0.5 * length, 0.88], z, z + 0.78, false, m);
    mesh.cuboid(c - along * (flip * 0.15 * length), along, [0.27 * length, 0.78], z + 0.78, z + 1.42, false, m.with(CABIN));
    for v in &mut mesh.vertices[first..] {
        v.extent = on_deck.map(|x| x as f32);
    }
}

/// A control tower at `c` (its footprint `r` round), `h` high to its roof: shaft, equipment
/// level, cab and roof, antenna, and its obstruction lights. Returns its shaft's radius.
pub(crate) fn tower(mesh: &mut Mesh, lights: &mut Vec<ModelLight>, local: &Local, c: DVec2, r: f64, h: f64, seed: u64) -> f64 {
    let s = byte(seed, 7);
    let rs = (0.5 * r).clamp(2.2, 6.0);
    let rc = (1.05 * r).clamp(4.5, 13.0);
    let (cab_h, roof_t, slab, eq_h) = (4.5, 1.2, 1.0, 4.0);
    let cab_z = h - roof_t - cab_h;
    let eq_z = (cab_z - slab - eq_h).max(4.0);
    let shaft = Material::new(CONCRETE, s).with(FLOODLIT);
    let foot = 0.15 * eq_z;
    mesh.prism(c, 1.5 * rs, rs, 0.0, foot, 16, false, [eq_z, 0.0], shaft);
    mesh.prism(c, rs, rs, foot, eq_z, 16, false, [eq_z, 0.0], shaft);
    mesh.prism(c, 0.78 * rc, 0.82 * rc, eq_z, eq_z + eq_h, 12, true, [eq_h, 3.0], Material::new(CLADDING, s));
    mesh.prism(c, 0.82 * rc, rc, cab_z - slab, cab_z, 12, true, [slab, 0.0], Material::new(CONCRETE, s));
    // (its facets' width at their foot, where their mullions stand)
    let facet = 2.0 * rc * (std::f64::consts::PI / 12.0).sin();
    mesh.prism(c, rc, 1.12 * rc, cab_z, cab_z + cab_h, 12, false, [cab_h, facet], Material::new(CAB_GLASS, s));
    mesh.prism(c, 1.2 * rc, 1.18 * rc, cab_z + cab_h, h, 12, true, [roof_t, 0.0], Material::new(DARK, s));
    let mast_h = 6.0;
    mesh.cuboid(c, DVec2::X, [0.2, 0.2], h, h + mast_h, false, Material::new(STEEL, s));
    let red = |at: DVec2, z: f64, flash: [f64; 2], size: f64| ModelLight { at: local.from(at), height_m: z, colour: OBSTRUCTION_RED, size_m: size, intensity: 1.4, flash, always: true };
    lights.push(red(c, h + mast_h + 0.3, [2.0, 0.4], 2.5));
    for k in 0..4 {
        let d = DVec2::from_angle(std::f64::consts::FRAC_PI_2 * f64::from(k) + 0.4);
        lights.push(red(c + d * (1.2 * rc), h + 0.2, [0.0; 2], 1.4));
    }
    rs
}

/// A floodlight mast's pole at `at`, `height` to its lamps, its lamp frame facing `aim` (east,
/// north; zero: all round).
pub fn mast(mesh: &mut Mesh, at: DVec2, height: f64, aim: DVec2) {
    let steel = Material::new(STEEL, 1);
    let top = (height - 0.8).max(2.0);
    mesh.prism(at, 0.42, 0.2, 0.0, top, 6, false, [top, 0.0], steel);
    let dir = aim.try_normalize().unwrap_or(DVec2::X);
    mesh.cuboid(at + dir * 0.35, dir.perp(), [1.5, 0.22], top - 0.6, top + 1.2, true, steel);
    if aim == DVec2::ZERO {
        mesh.cuboid(at, dir, [1.5, 0.22], top - 0.6, top + 1.2, true, steel);
    }
}
