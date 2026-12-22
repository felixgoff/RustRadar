//! The airport models' mesh builder: walls, boxes, prisms and flat polygons in local metres (east,
//! north, up), each vertex with its surface's own coordinates and its material.

use glam::{DVec2, DVec3};

use super::{Material, ModelVertex};
use crate::geom::earcut::earcut;

/// A mesh being built.
#[derive(Debug, Clone, Default)]
pub struct Mesh {
    pub vertices: Vec<ModelVertex>,
    pub indices: Vec<u32>,
}

/// The unit normal of a wall from `a` to `b` facing out of a counter-clockwise ring (to the right
/// of `a → b`).
pub fn outward(a: DVec2, b: DVec2) -> DVec2 {
    let d = (b - a).normalize_or_zero();
    DVec2::new(d.y, -d.x)
}

impl Mesh {
    pub fn vertex(&mut self, p: DVec3, n: DVec3, uv: [f64; 2], extent: [f64; 2], m: Material) -> u32 {
        let i = self.vertices.len() as u32;
        self.vertices.push(ModelVertex {
            position: p.as_vec3().to_array(),
            normal: n.as_vec3().to_array(),
            uv: [uv[0] as f32, uv[1] as f32],
            extent: [extent[0] as f32, extent[1] as f32],
            material: [m.kind, m.seed, m.flags, 0],
            tint: m.tint,
        });
        i
    }

    /// A quad `a b c d` counter-clockwise seen from its front, facing `n`, with each corner's
    /// surface coordinates.
    #[allow(clippy::too_many_arguments)]
    pub fn quad(&mut self, [a, b, c, d]: [DVec3; 4], n: DVec3, uv: [[f64; 2]; 4], extent: [f64; 2], m: Material) {
        let i = [a, b, c, d].iter().zip(uv).map(|(&p, uv)| self.vertex(p, n, uv, extent, m)).collect::<Vec<_>>();
        self.indices.extend_from_slice(&[i[0], i[1], i[2], i[0], i[2], i[3]]);
    }

    /// A wall from `a` to `b` (ground places, metres), facing out to the right of `a → b`, from
    /// `z0` to `z1` metres up; along it its coordinate runs from `u0` (metres), up it from `v0` at
    /// `z0`.
    #[allow(clippy::too_many_arguments)]
    pub fn wall(&mut self, a: DVec2, b: DVec2, z0: f64, z1: f64, u0: f64, v0: f64, extent: [f64; 2], m: Material) {
        let len = a.distance(b);
        if len <= 1e-6 || z1 <= z0 {
            return;
        }
        let n = outward(a, b).extend(0.0);
        let (v1, u1) = (v0 + z1 - z0, u0 + len);
        self.quad([a.extend(z0), b.extend(z0), b.extend(z1), a.extend(z1)], n, [[u0, v0], [u1, v0], [u1, v1], [u0, v1]], extent, m);
    }

    /// A ring's walls (counter-clockwise: facing out; a hole's clockwise, facing into it), the
    /// coordinate along them running on round the ring from `u0`; returns where it ends.
    pub fn ring_walls(&mut self, ring: &[DVec2], z0: f64, z1: f64, u0: f64, extent: [f64; 2], m: Material) -> f64 {
        let mut u = u0;
        for i in 0..ring.len() {
            let (a, b) = (ring[i], ring[(i + 1) % ring.len()]);
            self.wall(a, b, z0, z1, u, 0.0, extent, m);
            u += a.distance(b);
        }
        u
    }

    /// A flat polygon at `z` facing up (or down), its coordinates the place's own metres.
    pub fn polygon(&mut self, outer: &[DVec2], holes: &[Vec<DVec2>], z: f64, up: bool, extent: [f64; 2], m: Material) {
        self.polygon_on(outer, holes, z, up, extent, m, (DVec2::ZERO, DVec2::X));
    }

    /// [`Self::polygon`] with its coordinates metres along `axis` (a unit vector) and across it
    /// (to its left) from `origin`.
    #[allow(clippy::too_many_arguments)]
    pub fn polygon_on(&mut self, outer: &[DVec2], holes: &[Vec<DVec2>], z: f64, up: bool, extent: [f64; 2], m: Material, (origin, axis): (DVec2, DVec2)) {
        let mut flat: Vec<f64> = Vec::with_capacity(2 * (outer.len() + holes.iter().map(Vec::len).sum::<usize>()));
        let mut starts = Vec::with_capacity(holes.len());
        let mut points: Vec<DVec2> = Vec::new();
        for (k, ring) in std::iter::once(outer).chain(holes.iter().map(Vec::as_slice)).enumerate() {
            if k > 0 {
                starts.push(points.len());
            }
            for &p in ring {
                flat.extend_from_slice(&[p.x, p.y]);
                points.push(p);
            }
        }
        let n = if up { DVec3::Z } else { -DVec3::Z };
        let base = self.vertices.len() as u32;
        for &p in &points {
            let q = p - origin;
            self.vertex(p.extend(z), n, [q.dot(axis), q.dot(axis.perp())], extent, m);
        }
        for t in earcut(&flat, &starts, 2).chunks_exact(3) {
            // (earcut's triangles wind as the outer ring does, counter-clockwise for ours; but not
            // every one of a ring that touches itself: each is put the right way round)
            let [a, b, c] = [t[0], t[1], t[2]].map(|k| base + k as u32);
            let ccw = (points[t[1]] - points[t[0]]).perp_dot(points[t[2]] - points[t[0]]) >= 0.0;
            if up == ccw {
                self.indices.extend_from_slice(&[a, b, c]);
            } else {
                self.indices.extend_from_slice(&[a, c, b]);
            }
        }
    }

    /// A box on the ground at `centre`, `axis` along its length (a unit vector), `half` its half
    /// length and width, from `z0` to `z1`: its four sides and its top (and its bottom when
    /// `bottom`); its sides' coordinates metres along and up, its top's the place's own.
    #[allow(clippy::too_many_arguments)]
    pub fn cuboid(&mut self, centre: DVec2, axis: DVec2, half: [f64; 2], z0: f64, z1: f64, bottom: bool, m: Material) {
        let side = axis.perp();
        let c = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)].map(|(a, s)| centre + axis * (a * half[0]) + side * (s * half[1]));
        let extent = [z1 - z0, 0.0];
        self.ring_walls(&c, z0, z1, 0.0, extent, m);
        self.polygon(&c, &[], z1, true, extent, m);
        if bottom {
            self.polygon(&c, &[], z0, false, extent, m);
        }
    }

    /// A tube from `a` to `b` (3D: its floor's middle at each end), `w` wide and `h` high, its
    /// four sides and its ends (`caps`: at `a`, at `b`); along it its coordinate runs from `u0`
    /// metres, up its sides from its floor.
    #[allow(clippy::too_many_arguments)]
    pub fn tube(&mut self, a: DVec3, b: DVec3, w: f64, h: f64, u0: f64, caps: [bool; 2], m: Material) {
        let flat = (b - a).truncate();
        let len = flat.length();
        if len <= 1e-6 {
            return;
        }
        let along = flat / len;
        let side = along.perp() * (0.5 * w);
        let up = DVec3::new(0.0, 0.0, h);
        let extent = [h, w];
        let (u1, s) = (u0 + len, side.extend(0.0));
        let (n_left, n_right) = (along.perp().extend(0.0), -along.perp().extend(0.0));
        // right side, left side (seen from outside), top, floor
        self.quad([a - s, b - s, b - s + up, a - s + up], n_right, [[u0, 0.0], [u1, 0.0], [u1, h], [u0, h]], extent, m);
        self.quad([b + s, a + s, a + s + up, b + s + up], n_left, [[u1, 0.0], [u0, 0.0], [u0, h], [u1, h]], extent, m);
        let slope = (b.z - a.z) / len;
        let n_top = DVec3::new(-along.x * slope, -along.y * slope, 1.0).normalize();
        self.quad([a - s + up, b - s + up, b + s + up, a + s + up], n_top, [[u0, -w], [u1, -w], [u1, -2.0 * w], [u0, -2.0 * w]], extent, m);
        self.quad([a + s, b + s, b - s, a - s], -n_top, [[u0, -w], [u1, -w], [u1, -2.0 * w], [u0, -2.0 * w]], extent, m);
        let ends = [(a, -along, u0), (b, along, u1)];
        for (k, &(p, out, u)) in ends.iter().enumerate() {
            if !caps[k] {
                continue;
            }
            let s2 = out.perp().extend(0.0) * (0.5 * w);
            let n = out.extend(0.0);
            self.quad([p - s2, p + s2, p + s2 + up, p - s2 + up], n, [[u, 0.0], [u + w, 0.0], [u + w, h], [u, h]], extent, m);
        }
    }

    /// A prism round `centre`, `segments` sides, its radius going from `r0` at `z0` to `r1` at `z1`
    /// (a cone's frustum), its top closed when `top`; its sides' coordinates metres round and up.
    #[allow(clippy::too_many_arguments)]
    pub fn prism(&mut self, centre: DVec2, r0: f64, r1: f64, z0: f64, z1: f64, segments: usize, top: bool, extent: [f64; 2], m: Material) {
        let segments = segments.max(3);
        let corner = |k: usize, r: f64| {
            let t = std::f64::consts::TAU * k as f64 / segments as f64;
            centre + DVec2::new(t.cos(), t.sin()) * r
        };
        let (h, side) = (z1 - z0, (r0 - r1));
        let mut u = 0.0;
        for k in 0..segments {
            let (a0, b0, a1, b1) = (corner(k, r0), corner(k + 1, r0), corner(k, r1), corner(k + 1, r1));
            let mid = (0.5 * (a0 + b0) - centre).normalize_or_zero();
            let n = DVec3::new(mid.x * h, mid.y * h, side).normalize_or_zero();
            let len = a0.distance(b0);
            self.quad([a0.extend(z0), b0.extend(z0), b1.extend(z1), a1.extend(z1)], n, [[u, 0.0], [u + len, 0.0], [u + len, h], [u, h]], extent, m);
            u += len;
        }
        if top {
            let ring: Vec<DVec2> = (0..segments).map(|k| corner(k, r1)).collect();
            self.polygon(&ring, &[], z1, true, extent, m);
        }
    }
}
