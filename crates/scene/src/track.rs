//! The realistic map's railway track in 3D, close in (item R13): what `rustradar_map`'s ground
//! rails layer draws over the flat track (`crate::ground_rails`) where the camera is near enough
//! to see it. Made on the worker pool with the tile's ground rails, from the same lines.
//!
//! Each track is a raised **ballast bed** (a flat top [`BED_TOP_HALF_M`] either side of the
//! middle, [`BED_M`] up, sloping down to the ground [`BED_TOE_HALF_M`] out), **sleepers** across it
//! every [`SLEEPER_SPACING_M`] (instances of one box, [`SLEEPER`]), and **two steel rails** on them
//! at the track's gauge, their tops [`RAIL_TOP_M`] up. Everything across it stands at the height of its
//! [`Section`], a sleeper between the two beside it: on level ground 0, on a bridge its deck's as
//! `crate::bridges::bridge_parts` raises it.
//!
//! On the 3D terrain ([`Profile`]) that is a smooth line along the track, as a railway is built: the
//! ground read every [`STEP_M`] along it, at its middle and either side; without the short humps no
//! railway climbs (a bridge over it, a house); up to higher ground near by at [`GRADE`], or as the ground
//! goes where that is steeper; averaged over some 30 m. The bed's sides reach down into the ground, which
//! dips under it. Tracks in one bed, as at a switch, lie as high as the highest of them; two tiles have one
//! height where a line crosses the edge between them; and on a bridge the track lies on its deck
//! (`crate::bridges::Spans`), which begins no lower than the ground there.
//!
//! Lines are clipped to the tile's square here (the flat track is clipped by the stencil; a solid
//! drawn twice by two tiles would fight itself), and both the mesh's triangles and the sleepers
//! are sorted into [`TrackCell`]s about [`CELL_M`] across, so that only those near the camera are
//! drawn. Positions are in the tile's units (`u` east, `v` south) and metres up; normals east,
//! north, up; paints the ground's (`crate::ground::paint`).

use std::collections::HashMap;
use std::ops::Range;

use bytemuck::{Pod, Zeroable};
use glam::DVec2;
use rustradar_core::num::clamp01;

use crate::bridges::{Bridges, Span};
use crate::ground::{Rgba, paint};

/// The ballast bed's height over what it stands on, metres.
pub const BED_M: f64 = 0.3;
/// Half the bed's flat top, metres.
pub const BED_TOP_HALF_M: f64 = 1.65;
/// Half the bed's width at its toe, on the ground, metres: beds of tracks 4.5 m apart do not meet.
pub const BED_TOE_HALF_M: f64 = 2.2;
/// A sleeper's top, metres up; its underside sits in the ballast.
pub const SLEEPER_TOP_M: f64 = 0.37;
const SLEEPER_BOTTOM_M: f64 = 0.2;
/// A sleeper's length across the track and its width along it, metres.
const SLEEPER_LONG_M: f64 = 2.6;
const SLEEPER_WIDE_M: f64 = 0.26;
/// From one sleeper to the next, metres.
pub const SLEEPER_SPACING_M: f64 = 0.65;
/// The rails' tops, metres up: where a train's wheels run.
pub const RAIL_TOP_M: f64 = 0.52;
/// A rail's head, metres across (a little wider than a real one's 7 cm: it is seen from afar).
const RAIL_HEAD_M: f64 = 0.08;
/// Standard gauge, metres between the rails' inner edges; a track's own (`gaugeint0`, mm) where
/// it says so.
pub const STANDARD_GAUGE_M: f64 = 1.435;
/// The cells the mesh and sleepers are sorted into, metres across.
pub const CELL_M: f64 = 256.0;
/// The most from one [`Section`] to the next, metres: between two the track is straight.
const SECTION_M: f64 = 8.0;
/// On the 3D terrain the bed's sides reach this far down, metres, so that no gap shows where the ground
/// dips under it.
const SIDE_M: f64 = 2.5;
/// A tile wider than this has no track in 3D, metres (one of zoom 12 is 9.8 km wide on the equator, less
/// elsewhere): it is never near enough to show it.
const WIDEST_M: f64 = 10_000.0;

/// The ballast: a gravel bed, its texture fixed to the world.
pub const BALLAST: Rgba = paint(18, [255, 255, 255]);
/// The rails' heads, bright where the wheels polish them, and their sides, rust brown.
pub const RAIL_HEAD: Rgba = paint(19, [255, 255, 255]);
pub const RAIL_SIDE: Rgba = paint(19, [150, 98, 70]);
/// Concrete sleepers.
pub const SLEEPER_PAINT: Rgba = paint(20, [255, 255, 255]);

/// A cross-section of a track: all of it there stands at one height.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Section {
    /// The track's middle, tile units.
    pub at: [f32; 2],
    /// How high it is on level ground, metres: a bridge's deck, else 0.
    pub base: f32,
    /// How far along its line it is, metres.
    pub along: f32,
}

/// One vertex of the track's mesh: `(u, v, h)` with `h` metres over its [`Section`], its normal (east,
/// north, up), its paint, and which section that is ([`FOOT`] added for the foot of the bed's side). 32
/// bytes, `#[repr(C)]`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct TrackVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub paint: Rgba,
    pub section: u32,
}

/// Marks a vertex at the foot of the bed's side: down in the ground on the 3D terrain ([`SIDE_M`]), else
/// at the toe.
pub const FOOT: u32 = 1 << 31;
/// ... and here which of [`TrackMesh::ends`] it is, no section.
pub const END: u32 = 1 << 30;

/// One sleeper: its middle `(u, v)`, the track's way there (tile units per metre along it, so
/// `(u, v) + dir · x` is `x` metres on), and where it lies between a [`Section`] and the next: this share
/// of the way. 24 bytes, `#[repr(C)]`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct Sleeper {
    pub at: [f32; 2],
    pub dir: [f32; 2],
    pub section: u32,
    pub share: f32,
}

/// One vertex of the sleeper box: metres along the track, across it (left) and up, its normal in
/// the same axes, and its paint. 28 bytes, `#[repr(C)]`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct BoxVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub paint: Rgba,
}

/// The sleeper every [`Sleeper`] places: a box without its underside (5 faces), and its indices.
pub fn sleeper_box() -> (Vec<BoxVertex>, Vec<u32>) {
    let (x, y) = ((SLEEPER_WIDE_M / 2.0) as f32, (SLEEPER_LONG_M / 2.0) as f32);
    let (z0, z1) = (SLEEPER_BOTTOM_M as f32, SLEEPER_TOP_M as f32);
    let faces: [([f32; 3], [[f32; 3]; 4]); 5] = [
        ([0.0, 0.0, 1.0], [[-x, -y, z1], [x, -y, z1], [x, y, z1], [-x, y, z1]]),
        ([1.0, 0.0, 0.0], [[x, -y, z0], [x, y, z0], [x, y, z1], [x, -y, z1]]),
        ([-1.0, 0.0, 0.0], [[-x, y, z0], [-x, -y, z0], [-x, -y, z1], [-x, y, z1]]),
        ([0.0, 1.0, 0.0], [[x, y, z0], [-x, y, z0], [-x, y, z1], [x, y, z1]]),
        ([0.0, -1.0, 0.0], [[-x, -y, z0], [x, -y, z0], [x, -y, z1], [-x, -y, z1]]),
    ];
    let (mut vertices, mut indices) = (Vec::new(), Vec::new());
    for (normal, corners) in faces {
        let base = vertices.len() as u32;
        vertices.extend(corners.map(|position| BoxVertex { position, normal, paint: SLEEPER_PAINT }));
        indices.extend([0, 1, 2, 0, 2, 3].map(|k| base + k));
    }
    (vertices, indices)
}

/// Some of a tile's track lying together: what of it to draw when the camera is near.
#[derive(Debug, Clone, PartialEq)]
pub struct TrackCell {
    /// Its middle, tile units.
    pub centre: [f32; 2],
    /// How far from the middle anything of it lies, metres (level).
    pub radius_m: f32,
    /// Its triangles in [`TrackMesh::indices`] and its sleepers in [`TrackMesh::sleepers`].
    pub indices: Range<u32>,
    pub sleepers: Range<u32>,
}

/// One tile's track in 3D.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TrackMesh {
    pub vertices: Vec<TrackVertex>,
    pub indices: Vec<u32>,
    pub sleepers: Vec<Sleeper>,
    pub cells: Vec<TrackCell>,
    /// Each track's bed for its shadow: per vertex of its line its left and right edges at the
    /// bed's top, `(u, v, top)`, with the base under them.
    pub outlines: Vec<Vec<([[f32; 3]; 2], f32)>>,
    /// Metres per tile unit.
    pub metres_per_unit: f64,
    /// Every line's sections, and which are whose: all along it, also where it goes on past the tile's
    /// square.
    pub sections: Vec<Section>,
    pub lines: Vec<Range<usize>>,
    /// The places of the beds' rounded ends, a little past their lines': each the section before it and the
    /// share of the way to the next (under 0 or over 1).
    pub ends: Vec<(u32, f32)>,
}

impl TrackMesh {
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty() && self.sleepers.is_empty()
    }

    /// The bytes it holds.
    pub fn byte_size(&self) -> usize {
        size_of_val(self.vertices.as_slice())
            + size_of_val(self.indices.as_slice())
            + size_of_val(self.sleepers.as_slice())
            + self.cells.len() * size_of::<TrackCell>()
            + self.outlines.iter().map(|o| size_of_val(o.as_slice())).sum::<usize>()
            + size_of_val(self.sections.as_slice())
            + size_of_val(self.lines.as_slice())
            + size_of_val(self.ends.as_slice())
    }

    /// What its vertices and sleepers stand on.
    pub fn stands(&self) -> Stands {
        Stands {
            vertices: self.vertices.iter().map(|v| v.section).collect(),
            sleepers: self.sleepers.iter().map(|s| (s.section, s.share)).collect(),
            ends: self.ends.clone(),
        }
    }
}

/// Which section each vertex of a tile's track stands on ([`FOOT`], [`END`]), and each sleeper (this share
/// of the way to the next).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Stands {
    vertices: Vec<u32>,
    sleepers: Vec<(u32, f32)>,
    ends: Vec<(u32, f32)>,
}

impl Stands {
    /// How high what each vertex and each sleeper stands on is, metres, with the sections at `heights`: where
    /// a section is `sunk` the bed's sides go down into the ground, and its rounded end goes on as steep as it.
    pub fn bases(&self, heights: &[f32], sunk: impl Fn(usize) -> bool) -> [Vec<f32>; 2] {
        let between = |(section, share): (u32, f32)| {
            let [a, b] = [0, 1].map(|k| heights[section as usize + k]);
            a + (b - a) * share
        };
        let vertex = |&v: &u32| {
            let section = (v & !FOOT) as usize;
            if v & END != 0 {
                let (section, share) = self.ends[(v & !END) as usize];
                return between((section, if sunk(section as usize) { share } else { share.clamp(0.0, 1.0) }));
            }
            heights[section] - if v & FOOT != 0 && sunk(section) { SIDE_M as f32 } else { 0.0 }
        };
        [self.vertices.iter().map(vertex).collect(), self.sleepers.iter().map(|&s| between(s)).collect()]
    }

    /// The bytes it holds.
    pub fn byte_size(&self) -> usize {
        size_of_val(self.vertices.as_slice()) + size_of_val(self.sleepers.as_slice()) + size_of_val(self.ends.as_slice())
    }
}

/// A tile's track as it is being made: the triangles and sleepers by cell.
pub struct TrackBuilder {
    metres: f64,
    cell: f64,
    vertices: Vec<TrackVertex>,
    cells: std::collections::BTreeMap<(i32, i32), (Vec<u32>, Vec<Sleeper>)>,
    outlines: Vec<Vec<([[f32; 3]; 2], f32)>>,
    sections: Vec<Section>,
    lines: Vec<Range<usize>>,
    ends: Vec<(u32, f32)>,
}

/// A place on a line (tile units), its base and how far along it is, metres.
type Point = ([f64; 2], f64, f64);

/// Two places along a line are one this near, metres.
const EDGE_M: f64 = 1e-3;

/// The cross-section's faces: each from `(across, up)` to `(across, up)` (metres; across left of
/// the track's way), in its paint. Its outward normal follows from the order (the bed's sides down into
/// the ground take the light as its slopes over them do).
fn faces(gauge: f64) -> Vec<([f64; 2], [f64; 2], Rgba)> {
    let (top, toe, bed, foot) = (BED_TOP_HALF_M, BED_TOE_HALF_M, BED_M, -SIDE_M);
    let bed = [[toe, foot], [toe, 0.0], [top, bed], [-top, bed], [-toe, 0.0], [-toe, foot]];
    let mut out: Vec<_> = bed.windows(2).map(|w| (w[0], w[1], BALLAST)).collect();
    let half = gauge / 2.0 + RAIL_HEAD_M / 2.0;
    for c in [half, -half] {
        let (l, r) = (c + RAIL_HEAD_M / 2.0, c - RAIL_HEAD_M / 2.0);
        out.push(([l, SLEEPER_TOP_M], [l, RAIL_TOP_M], RAIL_SIDE));
        out.push(([l, RAIL_TOP_M], [r, RAIL_TOP_M], RAIL_HEAD));
        out.push(([r, RAIL_TOP_M], [r, SLEEPER_TOP_M], RAIL_SIDE));
    }
    out
}

/// A track's gauge, metres: its `gaugeint0` (mm) where it is a sensible one, else standard.
pub fn gauge_of(p: &crate::bridges::Properties) -> f64 {
    let mm = p.get("gaugeint0").and_then(serde_json::Value::as_f64).unwrap_or(0.0);
    if (600.0..=1700.0).contains(&mm) { mm / 1000.0 } else { STANDARD_GAUGE_M }
}

/// `path` (tile units, metres up) cut to the tile's square: the pieces inside it.
pub fn clip_to_square(path: &[[f64; 3]]) -> Vec<Vec<[f64; 3]>> {
    let mut out: Vec<Vec<[f64; 3]>> = Vec::new();
    let mut current: Vec<[f64; 3]> = Vec::new();
    for w in path.windows(2) {
        let (a, b) = (w[0], w[1]);
        // Liang–Barsky against 0 ≤ u, v ≤ 1
        let (du, dv) = (b[0] - a[0], b[1] - a[1]);
        let (mut t0, mut t1) = (0.0_f64, 1.0_f64);
        let mut inside = true;
        for (p, q) in [(-du, a[0]), (du, 1.0 - a[0]), (-dv, a[1]), (dv, 1.0 - a[1])] {
            if p == 0.0 {
                if q < 0.0 {
                    inside = false;
                    break;
                }
            } else {
                let r = q / p;
                if p < 0.0 {
                    t0 = t0.max(r);
                } else {
                    t1 = t1.min(r);
                }
            }
        }
        if !inside || t0 > t1 {
            if current.len() > 1 {
                out.push(std::mem::take(&mut current));
            }
            current.clear();
            continue;
        }
        let at = |t: f64| [a[0] + du * t, a[1] + dv * t, a[2] + (b[2] - a[2]) * t];
        let (p0, p1) = (at(t0), at(t1));
        if current.last() != Some(&p0) {
            if current.len() > 1 {
                out.push(std::mem::take(&mut current));
            }
            current.clear();
            current.push(p0);
        }
        if p1 != p0 {
            current.push(p1);
        }
        if t1 < 1.0 {
            if current.len() > 1 {
                out.push(std::mem::take(&mut current));
            }
            current.clear();
        }
    }
    if current.len() > 1 {
        out.push(current);
    }
    out
}

impl TrackBuilder {
    /// For a tile of `metres_per_unit`.
    pub fn new(metres_per_unit: f64) -> Self {
        TrackBuilder {
            metres: metres_per_unit,
            cell: CELL_M / metres_per_unit,
            vertices: Vec::new(),
            cells: std::collections::BTreeMap::new(),
            outlines: Vec::new(),
            sections: Vec::new(),
            lines: Vec::new(),
            ends: Vec::new(),
        }
    }

    fn cell_of(&self, [u, v]: [f64; 2]) -> (i32, i32) {
        ((u / self.cell).floor() as i32, (v / self.cell).floor() as i32)
    }

    /// One track along `path` (tile units, the third number its base in metres), `gauge` metres.
    pub fn push(&mut self, path: &[[f64; 3]], gauge: f64) {
        let m = self.metres;
        if m > WIDEST_M {
            return;
        }
        // its points, repeated ones dropped, and those where the tile's edges cut it
        let mut points: Vec<Point> = Vec::with_capacity(path.len());
        for &[u, v, base] in path {
            let along = points.last().map_or(0.0, |&([x, y], _, along)| along + (u - x).hypot(v - y) * m);
            if points.last().is_none_or(|last| along - last.2 >= 0.05) {
                points.push(([u, v], base, along));
            }
        }
        if points.len() < 2 {
            return;
        }
        let inside = clip_to_square(&points.iter().map(|&([u, v], _, along)| [u, v, along]).collect::<Vec<_>>());
        for &[u, v, along] in inside.iter().flat_map(|piece| [&piece[0], &piece[piece.len() - 1]]) {
            let i = points.partition_point(|p| p.2 < along - EDGE_M);
            if points[i].2 > along + EDGE_M {
                let ((_, from, a), (_, to, b)) = (points[i - 1], points[i]);
                points.insert(i, ([u, v], from + (to - from) * (along - a) / (b - a), along));
            }
        }
        // cut to short segments: its sections
        let mut cut = vec![points[0]];
        for w in points.windows(2) {
            let (([u, v], base, along), to) = (w[0], w[1]);
            let n = ((to.2 - along) / SECTION_M).ceil().max(1.0) as usize;
            let part = |k: usize, a: f64, b: f64| a + (b - a) * k as f64 / n as f64;
            cut.extend((1..n).map(|k| ([part(k, u, to.0[0]), part(k, v, to.0[1])], part(k, base, to.1), part(k, along, to.2))));
            cut.push(to);
        }
        let first = self.sections.len();
        self.sections.extend(cut.iter().map(|&(at, base, along)| Section { at: at.map(|c| c as f32), base: base as f32, along: along as f32 }));
        self.lines.push(first..self.sections.len());
        for piece in inside {
            let from = cut.partition_point(|p| p.2 < piece[0][2] - EDGE_M);
            let to = cut.partition_point(|p| p.2 <= piece[piece.len() - 1][2] + EDGE_M);
            self.push_inside(&cut[from..to], first + from, gauge);
        }
    }

    /// The part of a track inside the tile's square, `path` its sections from the `section`th on.
    fn push_inside(&mut self, path: &[Point], section: usize, gauge: f64) {
        if path.len() < 2 {
            return;
        }
        let m = self.metres;
        // in metres east and north (from the path's first point)
        let origin = DVec2::from(path[0].0);
        let pts: Vec<(DVec2, f64)> = path.iter().map(|&([u, v], base, _)| (DVec2::new((u - origin.x) * m, -(v - origin.y) * m), base)).collect();
        let back = |e: DVec2| [origin.x + e.x / m, origin.y - e.y / m];
        // each point's way, and its left offset (a miter, no longer than twice the half widths)
        let n = pts.len();
        let dirs: Vec<DVec2> = (0..n - 1).map(|i| (pts[i + 1].0 - pts[i].0).normalize_or_zero()).collect();
        let lefts: Vec<DVec2> = (0..n)
            .map(|i| {
                let (a, b) = (dirs[i.saturating_sub(1)], dirs[(i).min(n - 2)]);
                let t = (a + b).normalize_or(b);
                let left = DVec2::new(-t.y, t.x);
                let seg_left = DVec2::new(-b.y, b.x);
                left / left.dot(seg_left).max(0.5)
            })
            .collect();
        // the mesh: per point each face's two vertices
        let faces = faces(gauge);
        let first = self.vertices.len() as u32;
        let per = (faces.len() * 2) as u32;
        let mut outline = Vec::with_capacity(n);
        for i in 0..n {
            let (p, base) = pts[i];
            let left = lefts[i];
            let way = dirs[i.min(n - 2)];
            let side_left = DVec2::new(-way.y, way.x);
            for &(a, b, paint) in &faces {
                // the face's outward normal: its direction (across, up) turned a quarter right
                let (da, dz) = match [a[1] < 0.0, b[1] < 0.0] {
                    [true, _] => (BED_TOP_HALF_M - BED_TOE_HALF_M, BED_M),
                    [_, true] => (BED_TOP_HALF_M - BED_TOE_HALF_M, -BED_M),
                    _ => (b[0] - a[0], b[1] - a[1]),
                };
                let len = da.hypot(dz);
                let (na, nz) = (dz / len, -da / len);
                let normal = side_left * na;
                for c in [a, b] {
                    let at = back(p + left * c[0]);
                    self.vertices.push(TrackVertex {
                        position: [at[0] as f32, at[1] as f32, c[1].max(0.0) as f32],
                        normal: [normal.x as f32, normal.y as f32, nz as f32],
                        paint,
                        section: (section + i) as u32 | if c[1] < 0.0 { FOOT } else { 0 },
                    });
                }
            }
            let (l, r) = (back(p + left * BED_TOP_HALF_M), back(p - left * BED_TOP_HALF_M));
            let top = (base + BED_M) as f32;
            outline.push(([[l[0] as f32, l[1] as f32, top], [r[0] as f32, r[1] as f32, top]], base as f32));
        }
        self.outlines.push(outline);
        // a bed that ends here (not at the tile's edge, where the next tile's goes on) rounds off
        let on_edge = |p: DVec2| {
            let [u, v] = back(p);
            u <= 1e-6 || v <= 1e-6 || u >= 1.0 - 1e-6 || v >= 1.0 - 1e-6
        };
        for (end, next) in [(0, 1), (n - 1, n - 2)] {
            if !on_edge(pts[end].0) {
                self.bed_end([pts[end].0, pts[next].0], [section + end, section + next], &back);
            }
        }
        // the triangles of each segment, in the cell of its middle
        for i in 0..n - 1 {
            let mid = back((pts[i].0 + pts[i + 1].0) / 2.0);
            let cell = self.cell_of(mid);
            let (a, b) = (first + i as u32 * per, first + (i as u32 + 1) * per);
            let tris = &mut self.cells.entry(cell).or_default().0;
            for f in 0..faces.len() as u32 {
                let (a0, a1, b0, b1) = (a + 2 * f, a + 2 * f + 1, b + 2 * f, b + 2 * f + 1);
                tris.extend([a0, b0, b1, a0, b1, a1]);
            }
        }
        // the sleepers, evenly along it
        let mut next = SLEEPER_SPACING_M / 2.0;
        let mut walked = 0.0;
        for i in 0..n - 1 {
            let (p0, p1) = (pts[i].0, pts[i + 1].0);
            let len = p0.distance(p1);
            let way = dirs[i];
            let dir = [(way.x / m) as f32, (-way.y / m) as f32];
            while next <= walked + len {
                let t = (next - walked) / len;
                let at = back(p0.lerp(p1, t));
                let cell = self.cell_of(at);
                let sleeper = Sleeper { at: [at[0] as f32, at[1] as f32], dir, section: (section + i) as u32, share: t as f32 };
                self.cells.entry(cell).or_default().1.push(sleeper);
                next += SLEEPER_SPACING_M;
            }
            walked += len;
        }
    }

    /// The rounded end of a bed at `p` (metres) away from `q`, its `section` and the `next` one: a half cone
    /// from its top down to its toe and on into the ground, and the top's half disc.
    fn bed_end(&mut self, [p, q]: [DVec2; 2], [section, next]: [usize; 2], back: &dyn Fn(DVec2) -> [f64; 2]) {
        const STEPS: usize = 8;
        let out = (p - q).normalize_or_zero();
        let left = DVec2::new(-out.y, out.x);
        let (rise, run) = (BED_M, BED_TOE_HALF_M - BED_TOP_HALF_M);
        let len = rise.hypot(run);
        let first = self.vertices.len() as u32;
        let vertex = |q: DVec2, h: f64, normal: [f64; 3]| {
            let at = back(q);
            TrackVertex {
                position: [at[0] as f32, at[1] as f32, h as f32],
                normal: normal.map(|c| c as f32),
                paint: BALLAST,
                section: section as u32,
            }
        };
        self.vertices.push(vertex(p, BED_M, [0.0, 0.0, 1.0]));
        for k in 0..=STEPS {
            let a = std::f64::consts::PI * (k as f64 / STEPS as f64 - 0.5);
            let radial = out * a.cos() + left * a.sin();
            let slope = [radial.x * rise / len, radial.y * rise / len, run / len];
            // so far past its end
            let past = [BED_TOP_HALF_M, BED_TOE_HALF_M].map(|r| (r * a.cos() / p.distance(q)) as f32);
            let at = |i: usize| TrackVertex { section: END | (self.ends.len() + i) as u32, ..vertex(p + radial * [BED_TOP_HALF_M, BED_TOE_HALF_M][i], [BED_M, 0.0][i], slope) };
            let (top, toe) = (at(0), at(1));
            self.vertices.extend([TrackVertex { normal: [0.0, 0.0, 1.0], ..top }, top, toe, TrackVertex { section: section as u32 | FOOT, ..toe }]);
            self.ends.extend(past.map(|x| if next > section { (section as u32, -x) } else { (next as u32, 1.0 + x) }));
        }
        let cell = self.cell_of(back(p));
        let tris = &mut self.cells.entry(cell).or_default().0;
        for k in 0..STEPS as u32 {
            let (a, b) = (first + 1 + 4 * k, first + 1 + 4 * (k + 1));
            tris.extend([first, a, b]);
            for (a, b) in [(a + 1, b + 1), (a + 2, b + 2)] {
                tris.extend([a, b, b + 1, a, b + 1, a + 1]);
            }
        }
    }

    pub fn finish(self) -> TrackMesh {
        let mut mesh = TrackMesh { vertices: self.vertices, metres_per_unit: self.metres, outlines: self.outlines, sections: self.sections, lines: self.lines, ends: self.ends, ..TrackMesh::default() };
        // a segment reaches at most half its length and the bed's half width out of its cell
        let reach = (SECTION_M / 2.0 + BED_TOE_HALF_M) as f32;
        let half = (self.cell / 2.0) as f32;
        let radius_m = (CELL_M as f32 / 2.0) * std::f32::consts::SQRT_2 + reach;
        for ((x, y), (tris, sleepers)) in self.cells {
            let (i0, s0) = (mesh.indices.len() as u32, mesh.sleepers.len() as u32);
            mesh.indices.extend(tris);
            mesh.sleepers.extend(sleepers);
            mesh.cells.push(TrackCell {
                centre: [x as f32 * 2.0 * half + half, y as f32 * 2.0 * half + half],
                radius_m,
                indices: i0..mesh.indices.len() as u32,
                sleepers: s0..mesh.sleepers.len() as u32,
            });
        }
        mesh
    }
}

// --- on the 3D terrain -------------------------------------------------------

/// The ground is read about every this many metres along a track, and at its ends.
const STEP_M: f64 = 4.0;
/// What stands this far over the ground and is no longer than twice this many steps is not the railway's
/// ground: a bridge over it, a house, a tree.
const HUMP_M: f64 = 1.5;
const HUMP: usize = 4;
/// Up to higher ground at most this many steps off the track climbs at this grade (over the ground's own
/// where that is steeper).
const GRADE: f64 = 0.025;
const CLIMB: usize = 7;
/// The average of so many steps each way.
const MEAN: usize = 4;
/// How many steps off the ground can still tell in a height.
const REACH: usize = 2 * HUMP + CLIMB + MEAN;
/// Two lines this near are at one place, metres (the tiles' points are rounded to a metre or so).
const JOIN_M: f64 = 1.0;
/// Tracks this near lie in one bed, metres: no one's ballast covers the other's sleepers.
const BESIDE_M: f64 = 3.0;
/// Where a track is to be at another height than its own it is led up to it over so many metres.
const LEAD_M: f64 = 28.0;
/// A track goes straight on over the next where it turns less than this, its cosine (30°), its way at its
/// end taken over so many metres.
const STRAIGHT_COS: f64 = 0.866;
const WAY_M: f64 = 5.0;
/// How far past a tile's edge its lines go on, in tiles (OpenRailwayMap's 64 of 4096 units, less one for its
/// rounding).
const MARGIN: f64 = 63.0 / 4096.0;
/// The ground is read at whole steps of a tile's width by this: a millimetre or so.
const SNAP: f64 = (1u32 << 22) as f64;
/// The squares the lines' segments are sorted into, metres, and how far from a line a train or a signal
/// still is on it (as `crate::bridges::level_at`).
const SQUARE_M: f64 = 32.0;
const ON_TRACK_M: f64 = 4.0;

/// A tile's tracks as smooth lines over the 3D terrain (see the module notes): where the ground is read
/// for them, where they lie in one bed, and where on the bridges' decks. How high that makes its
/// [`Section`]s is worked out for each ground anew: [`read`](Self::read), [`smooth`](Self::smooth),
/// [`heights`](Self::heights).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Profile {
    metres_per_unit: f64,
    sections: Vec<Section>,
    lines: Vec<Range<usize>>,
    /// Which of the lines are bridges.
    raised: Vec<bool>,
    /// The lines' segments, each by the section it starts at, in the squares they pass near.
    squares: HashMap<[i32; 2], Vec<u32>>,
    /// The places the ground is read at: a track's middle, and from there to the bed's edge.
    samples: Vec<[[f32; 2]; 2]>,
    /// Each line's row of them (a bridge's is empty).
    rows: Vec<Row>,
    /// The sections where the tile's edge cuts a line, each with the rows round it that the tile beside has
    /// the same (its own, and those of the lines cut there that lie in one bed with it) and how far along
    /// those it is.
    cuts: Vec<(usize, Vec<(Row, f64)>)>,
    /// The sections on the ground where a bridge ends, and those that lie in another track's bed.
    ends: Vec<(usize, On)>,
    beside: Vec<(usize, On)>,
    /// The stretches on the bridges and on what leads up to them, by line.
    decks: Vec<Deck>,
}

/// Samples one after the other, as far apart (about [`STEP_M`]): which, how far along the line the first is and
/// from there to the next, and at which of its two ends a bridge begins.
#[derive(Debug, Clone, Default, PartialEq)]
struct Row {
    samples: Range<usize>,
    first: f64,
    step: f64,
    bridges: [bool; 2],
}

impl Row {
    /// What `heights` (one a sample) have at a place along the line (at the nearest end past them).
    fn at(&self, heights: &[f32], along: f64) -> f64 {
        let own = &heights[self.samples.clone()];
        let x = ((along - self.first) / self.step).clamp(0.0, (own.len() - 1) as f64);
        let [a, b] = [own[x as usize], own[(x as usize + 1).min(own.len() - 1)]].map(f64::from);
        a + (b - a) * x.fract()
    }
}

/// A stretch of a line on one of the bridges' pieces (`crate::bridges::Spans`): from where to where along
/// the line, and along the piece.
#[derive(Debug, Clone, PartialEq)]
struct Deck {
    line: usize,
    along: [f64; 2],
    piece: usize,
    on: [f64; 2],
}

/// A place on a line: the section before it and the share of the way to the next.
#[derive(Debug, Clone, Copy, PartialEq)]
struct On {
    section: usize,
    share: f64,
}

impl On {
    /// What `heights` (one a section) have there.
    fn at<H: Copy + Into<f64>>(self, heights: &[H]) -> f64 {
        let [a, b] = [0, 1].map(|k| heights[self.section + k].into());
        a + (b - a) * self.share
    }
}

/// The nearest place on a line: how far along it that is, and how far off, metres.
struct Near {
    line: usize,
    along: f64,
    off: f64,
    on: On,
}

impl Profile {
    /// For a tile's `track` and its `bridges`.
    pub fn new(track: &TrackMesh, bridges: &Bridges) -> Self {
        let TrackMesh { metres_per_unit, sections, lines, .. } = track;
        let raised = lines.iter().map(|l| sections[l.clone()].iter().any(|s| s.base > 0.0)).collect();
        let mut p = Profile { metres_per_unit: *metres_per_unit, sections: sections.clone(), lines: lines.clone(), raised, ..Profile::default() };
        let reach = ON_TRACK_M / p.metres_per_unit;
        for i in lines.iter().flat_map(|l| l.start..l.end - 1) {
            let [a, b] = [i, i + 1].map(|i| p.place(i));
            let [low, high] = [a.min(b) - reach, a.max(b) + reach].map(|c| p.square(c));
            for x in low[0]..=high[0] {
                for y in low[1]..=high[1] {
                    p.squares.entry([x, y]).or_default().push(i as u32);
                }
            }
        }
        p.lay_on(bridges);
        for line in 0..lines.len() {
            if p.raised[line] {
                p.rows.push(Row::default());
            } else {
                p.sample(line);
                p.pair(line);
            }
        }
        p
    }

    fn place(&self, section: usize) -> DVec2 {
        DVec2::from(self.sections[section].at.map(f64::from))
    }

    fn along(&self, section: usize) -> f64 {
        f64::from(self.sections[section].along)
    }

    fn square(&self, at: DVec2) -> [i32; 2] {
        (at * self.metres_per_unit / SQUARE_M).floor().as_ivec2().to_array()
    }

    /// How long a line is, metres.
    fn long(&self, line: usize) -> f64 {
        self.along(self.lines[line].end - 1)
    }

    /// The nearest place on every segment that passes within [`ON_TRACK_M`] of `at` (tile units), and on
    /// some farther off.
    fn segments(&self, at: DVec2) -> impl Iterator<Item = Near> + '_ {
        self.squares.get(&self.square(at)).into_iter().flatten().map(move |&i| {
            let section = i as usize;
            let (a, b) = (self.place(section), self.place(section + 1));
            let share = clamp01((at - a).dot(b - a) / (b - a).length_squared().max(1e-30));
            let along = self.along(section) + (self.along(section + 1) - self.along(section)) * share;
            let off = a.lerp(b, share).distance(at) * self.metres_per_unit;
            Near { line: self.lines.partition_point(|l| l.end <= section), along, off, on: On { section, share } }
        })
    }

    /// The nearest place on each line that passes `at` within `off` metres.
    fn lines_at(&self, at: DVec2, off: f64) -> Vec<Near> {
        nearest(self.segments(at).filter(|n| n.off <= off))
    }

    /// ... that passes a line's section, itself only where it comes by there again.
    fn lines_by(&self, line: usize, section: usize, off: f64) -> Vec<Near> {
        let other = |n: &Near| n.line != line || (n.along - self.along(section)).abs() > 3.0 * BESIDE_M;
        nearest(self.segments(self.place(section)).filter(|n| n.off <= off && other(n)))
    }

    /// Finds the stretches on the `bridges`: the lines that have both ends of one of theirs.
    fn lay_on(&mut self, bridges: &Bridges) {
        for line in &bridges.lines {
            let (Some(&(a, Some((piece, from)))), Some(&(b, Some((_, to))))) = (line.points.first(), line.points.last()) else { continue };
            // (a ring starts and ends at one place)
            let ends = [a, b].map(|p| self.segments(DVec2::from(p)).filter(|n| n.off <= JOIN_M).collect::<Vec<_>>());
            let both = ends[0].iter().flat_map(|a| ends[1].iter().filter(|b| b.line == a.line).map(move |b| (a, b)));
            let stretch = |(a, b): (&Near, &Near)| {
                let (along, on) = if a.along <= b.along { ([a.along, b.along], [from, to]) } else { ([b.along, a.along], [to, from]) };
                Deck { line: a.line, along, piece, on }
            };
            // (of lines that have both the one as long as it; of two in one place one each)
            let off = |d: &Deck| (d.along[1] - d.along[0] - (from - to).abs()).abs();
            let free = |d: &Deck| !self.decks.iter().any(|o| o.line == d.line && o.along == d.along);
            let found = both.map(stretch).filter(|d| off(d) < JOIN_M.max(0.05 * (from - to).abs()) && free(d));
            let best = found.min_by(|p, q| off(p).total_cmp(&off(q)));
            self.decks.extend(best);
        }
        self.decks.sort_by_key(|d| d.line);
    }

    /// Whether a bridge begins (or ends) at a place on it.
    fn is_bridge_s_end(&self, n: &Near) -> bool {
        self.raised[n.line] && n.off <= JOIN_M && (n.along < JOIN_M || n.along > self.long(n.line) - JOIN_M)
    }

    /// The bridges' piece a line is on at a place along it, and how far along that.
    fn deck(&self, line: usize, along: f64) -> Option<(usize, f64)> {
        let first = self.decks.partition_point(|d| d.line < line);
        let there = |d: &&Deck| along > d.along[0] - EDGE_M && along < d.along[1] + EDGE_M;
        let Deck { along: [a, b], piece, on: [from, to], .. } = self.decks[first..].iter().take_while(|d| d.line == line).find(there)?;
        Some((*piece, from + (to - from) * (along - a) / (b - a).max(1e-9)))
    }

    /// The bridges' piece that a line is on at a place (tile units), and how far along that: the last metres
    /// up to a bridge, where a tile beside this one has them too but not the bridge.
    pub fn deck_at(&self, at: [f64; 2]) -> Option<(usize, f64)> {
        self.lines_at(DVec2::from(at), JOIN_M).iter().find_map(|n| self.deck(n.line, n.along))
    }

    /// Where the tile's edge cuts its lines on the ground (tile units).
    pub fn cuts(&self) -> impl Iterator<Item = [f64; 2]> + '_ {
        self.cuts.iter().map(|c| self.place(c.0).to_array())
    }

    /// Finds where a line on the ground lies in another's bed, or a bridge ends there.
    fn pair(&mut self, line: usize) {
        for i in self.lines[line].clone() {
            for n in self.lines_by(line, i, BESIDE_M) {
                if !self.raised[n.line] {
                    self.beside.push((i, n.on));
                } else if self.is_bridge_s_end(&n) {
                    self.ends.push((i, n.on));
                }
            }
        }
    }

    /// A line's places from one along it on, towards its end or its start, each with how far off that is,
    /// metres.
    fn places(&self, line: usize, along: f64, forth: bool) -> impl Iterator<Item = (DVec2, f64)> + '_ {
        let Range { start, end } = self.lines[line];
        let before = |off: f64| start + self.sections[start..end].partition_point(|s| f64::from(s.along) < along + off);
        let (from, on) = (before(-EDGE_M), before(EDGE_M));
        // (the place itself, at a section or between two)
        let (a, b) = (from.saturating_sub(1).max(start), from.min(end - 1));
        let here = self.place(a).lerp(self.place(b), clamp01((along - self.along(a)) / (self.along(b) - self.along(a)).max(1e-9)));
        let count = if forth { end - on } else { from - start };
        let next = (0..count).map(move |k| if forth { on + k } else { from - 1 - k });
        std::iter::once((here, 0.0)).chain(next.map(move |i| (self.place(i), (self.along(i) - along).abs())))
    }

    /// The way a line leaves a place along it, over [`WAY_M`].
    fn way(&self, line: usize, along: f64, forth: bool) -> DVec2 {
        let (mut from, mut to) = (None, DVec2::ZERO);
        for (p, off) in self.places(line, along, forth) {
            (from, to) = (from.or(Some(p)), p);
            if off >= WAY_M {
                break;
            }
        }
        (to - from.unwrap_or(to)).normalize_or_zero()
    }

    /// Where a track goes on past an end of a line, as far as a height can tell: over the lines that run
    /// straight on from there, up to a bridge. Each place with how far off the end it is, metres.
    fn onward(&self, line: usize, at_end: bool) -> Vec<(DVec2, f64)> {
        let mut out: Vec<(DVec2, f64)> = Vec::new();
        let (mut line, mut forth, mut long) = (line, at_end, 0.0);
        // (more than these many in that few metres go round in a ring)
        for _ in 0..32 {
            let (end, last) = if forth { (self.long(line), self.lines[line].end - 1) } else { (0.0, self.lines[line].start) };
            let back = self.way(line, end, !forth);
            let mut best: Option<(f64, usize, f64, bool)> = None;
            for n in self.lines_by(line, last, JOIN_M) {
                for on in [true, false] {
                    let left = if on { self.long(n.line) - n.along } else { n.along };
                    let straight = -back.dot(self.way(n.line, n.along, on));
                    if left > JOIN_M && straight > best.map_or(STRAIGHT_COS, |b| b.0) {
                        best = Some((straight, n.line, n.along, on));
                    }
                }
            }
            let Some((_, next, from, on)) = best.filter(|b| !self.raised[b.1]) else { break };
            out.extend(self.places(next, from, on).skip(1).map(|(p, off)| (p, long + off)));
            long = out.last().map_or(long, |p| p.1);
            (line, forth) = (next, on);
            if long >= STEP_M * (REACH + 1) as f64 {
                break;
            }
        }
        out
    }

    /// Lays out where the ground is read for a line, and for the places where the tile's edge cuts it.
    fn sample(&mut self, line: usize) {
        let long = self.long(line);
        let own: Vec<(DVec2, f64)> = self.places(line, 0.0, true).collect();
        let mut path: Vec<(DVec2, f64)> = self.onward(line, false).into_iter().rev().map(|(p, off)| (p, -off)).collect();
        path.extend(&own);
        path.extend(self.onward(line, true).into_iter().map(|(p, off)| (p, long + off)));
        let reach = STEP_M * (REACH + 1) as f64;
        let ends = [path[0].1.max(-reach), path[path.len() - 1].1.min(long + reach)];
        let row = self.row(&path, ends);
        let bridges = ends.map(|along| self.lines_at(place_at(&path, along).0, JOIN_M).iter().any(|n| self.is_bridge_s_end(n)));
        self.rows.push(Row { bridges, ..row });
        for i in self.lines[line].clone() {
            let Some(edge) = self.edge(i) else { continue };
            let cut = |n: &Near| !self.raised[n.line] && self.lines[n.line].clone().any(|j| self.edge(j) == Some(edge));
            let beside = self.lines_by(line, i, BESIDE_M).into_iter().filter(cut).map(|n| (n.line, n.along));
            let near: Vec<(usize, f64)> = std::iter::once((line, self.along(i))).chain(beside).collect();
            let rows = near.into_iter().map(|(line, along)| (self.strip(line, along, edge), along)).collect();
            self.cuts.push((i, rows));
        }
    }

    /// The tile's edge that a section is on: which coordinate is what there.
    fn edge(&self, section: usize) -> Option<(usize, f64)> {
        let at = self.place(section);
        let on = |k: usize| (at[k].round() - at[k]).abs() < 1e-6 && (0.0..=1.0).contains(&at[1 - k]);
        (0..2).find(|&k| on(k)).map(|k| (k, at[k].round()))
    }

    /// Samples round a place along a line near the tile's `edge`: of all that lies past that the tile beside
    /// has the lines it cuts alone, and those no farther than [`MARGIN`] (so not a bridge that begins there).
    fn strip(&mut self, line: usize, along: f64, (k, edge): (usize, f64)) -> Row {
        let own: Vec<(DVec2, f64)> = self.places(line, 0.0, true).collect();
        let long = self.long(line);
        let there = |s: &f64| (place_at(&own, *s).0[k] - edge).abs() <= MARGIN;
        let ends = [-STEP_M, STEP_M].map(|step| (1..=REACH).map(|n| (along + n as f64 * step).clamp(0.0, long)).take_while(there).last().unwrap_or(along));
        self.row(&own, ends)
    }

    /// Samples along a `path` from one place on it to another, at both of them too: the same whichever way it
    /// runs.
    fn row(&mut self, path: &[(DVec2, f64)], [from, to]: [f64; 2]) -> Row {
        let start = self.samples.len();
        let steps = ((to - from) / STEP_M).round().max(1.0);
        let step = (to - from) / steps;
        for k in 0..=steps as usize {
            let (at, way) = place_at(path, from + k as f64 * step);
            let side = way.perp() * BED_TOP_HALF_M / self.metres_per_unit;
            self.samples.push([at, side].map(|p| p.as_vec2().to_array()));
        }
        Row { samples: start..self.samples.len(), first: from, step, bridges: [false; 2] }
    }

    /// The `ground` at each of its samples, metres: the highest under the bed's middle and its edges (NaN
    /// where none of them is known; there it stays as it `was`).
    pub fn read(&self, ground: impl Fn([f64; 2]) -> f64, was: &[f32]) -> Vec<f32> {
        self.read_some(0..self.samples.len(), &ground, was)
    }

    fn read_some(&self, samples: Range<usize>, ground: &impl Fn([f64; 2]) -> f64, was: &[f32]) -> Vec<f32> {
        // (on a grid that a tile and the one beside share: a place on their edge is read from the same side)
        let snapped = |c: f64| (c * SNAP).round() / SNAP;
        let read = |i: usize| {
            let [at, side] = self.samples[i];
            let places = [0.0, 1.0, -1.0].map(|k| [0, 1].map(|c| snapped(f64::from(at[c]) + k * f64::from(side[c]))));
            let high = places.map(ground).into_iter().fold(f64::NAN, f64::max) as f32;
            if high.is_nan() { was.get(i).copied().unwrap_or(high) } else { high }
        };
        samples.map(read).collect()
    }

    /// The track's height at each of its samples, from the ground there ([`Self::read`]).
    pub fn smooth(&self, ground: &[f32]) -> Vec<f32> {
        let mut out = vec![0.0; ground.len()];
        for row in self.rows.iter().chain(self.cuts.iter().flat_map(|c| c.1.iter().map(|r| &r.0))) {
            out[row.samples.clone()].copy_from_slice(&smooth(row, &ground[row.samples.clone()]));
        }
        out
    }

    /// How high the tracks on the `ground` lie at a place (tile units; what it `was` as in [`Self::read`]):
    /// what a bridge that ends there stands on. `None` where there is none, NaN where it is not known.
    pub fn under(&self, ground: impl Fn([f64; 2]) -> f64, was: &[f32], at: [f64; 2]) -> Option<f64> {
        let lines = self.lines_at(DVec2::from(at), JOIN_M).into_iter().filter(|n| !self.raised[n.line]);
        let height = |n: Near| {
            // (from the samples that can tell there)
            let row = &self.rows[n.line];
            let i = row.samples.start + ((n.along - row.first) / row.step) as usize;
            let some = i.saturating_sub(REACH).max(row.samples.start)..(i + REACH + 2).min(row.samples.end);
            let read = self.read_some(some.clone(), &ground, was);
            if read.iter().all(|h| h.is_nan()) {
                return f64::NAN;
            }
            let part = Row { samples: 0..read.len(), first: row.first + (some.start - row.samples.start) as f64 * row.step, ..row.clone() };
            part.at(&smooth(&part, &read), n.along)
        };
        lines.map(height).reduce(f64::max)
    }

    /// How high each section stands, metres: on the ground as `smooth`ed, on the bridges on their `decks`
    /// (`crate::bridges::Spans::on`), and where the tile's edge cuts a line that leads up to a bridge in
    /// the tile beside as that has it (`edge`, one for each of [`Self::cuts`]).
    pub fn heights(&self, smooth: &[f32], decks: &[Span], edge: &[Option<f64>]) -> Vec<f32> {
        // each line's own height, and where it is given
        let (mut own, mut given) = (vec![0.0; self.sections.len()], vec![f64::NAN; self.sections.len()]);
        for (line, sections) in self.lines.iter().enumerate() {
            for i in sections.clone() {
                let along = self.along(i);
                own[i] = if self.raised[line] { 0.0 } else { self.rows[line].at(smooth, along) };
                given[i] = self.deck(line, along).map_or(f64::NAN, |(piece, on)| decks[piece].height(on));
            }
        }
        for ((i, rows), edge) in self.cuts.iter().zip(edge) {
            if given[*i].is_nan() {
                given[*i] = edge.unwrap_or_else(|| rows.iter().map(|(row, along)| row.at(smooth, *along)).fold(f64::NEG_INFINITY, f64::max));
            }
        }
        for &(i, on) in &self.ends {
            given[i] = on.at(&given);
        }
        let own = self.led(&own, &given);
        // those in one bed as the highest of them, and from there down to their own again at the profile's grade,
        // as they come up to a height that is given
        let mut heights = own.clone();
        for _ in 0..8 {
            for &(i, on) in &self.beside {
                heights[i] = heights[i].max(on.at(&heights));
            }
            for line in &self.lines {
                let fall = |i: usize| GRADE * (self.along(i + 1) - self.along(i)) + (own[i + 1] - own[i]).abs();
                let pairs = line.start..line.end - 1;
                pairs.clone().for_each(|i| heights[i + 1] = heights[i + 1].max(heights[i] - fall(i)));
                pairs.clone().rev().for_each(|i| heights[i] = heights[i].max(heights[i + 1] - fall(i)));
                line.clone().filter(|&i| !given[i].is_nan()).for_each(|i| heights[i] = given[i]);
                pairs.clone().for_each(|i| heights[i + 1] = heights[i + 1].min(heights[i] + fall(i)));
                pairs.rev().for_each(|i| heights[i] = heights[i].min(heights[i + 1] + fall(i)));
            }
        }
        heights.into_iter().map(|h| h as f32).collect()
    }

    /// The sections as high as they are `given` (NaN: they are not), and the lines at their `own` heights led
    /// up or down to those over [`LEAD_M`], or over all the way between two.
    fn led(&self, own: &[f64], given: &[f64]) -> Vec<f64> {
        let mut out = own.to_vec();
        for line in &self.lines {
            let there: Vec<usize> = line.clone().filter(|&i| !given[i].is_nan()).collect();
            for i in line.clone() {
                let next = there.partition_point(|&g| g <= i);
                let (before, after) = (next.checked_sub(1).map(|k| there[k]), there.get(next).copied());
                let over = before.zip(after).map_or(LEAD_M, |(a, b)| (self.along(b) - self.along(a)).min(LEAD_M));
                for g in [before, after].into_iter().flatten() {
                    let t = clamp01((self.along(i) - self.along(g)).abs() / over);
                    out[i] += (given[g] - own[g]) * (1.0 - t * t * (3.0 - 2.0 * t));
                }
            }
        }
        out
    }

    /// Whether the bed's sides go down into the ground at a section: but on a bridge.
    pub fn is_sunk(&self, section: usize) -> bool {
        !self.raised[self.lines.partition_point(|l| l.end <= section)]
    }

    /// How high the track at a place (tile units) is with the sections at `heights`, metres: the nearest
    /// within [`ON_TRACK_M`], where a `way` (`u` east, `v` south) is given of those that run along it.
    pub fn at(&self, heights: &[f32], at: [f64; 2], way: Option<[f64; 2]>) -> Option<f64> {
        let runs = |on: On| (self.place(on.section + 1) - self.place(on.section)).normalize_or_zero();
        let along = |n: &Near| way.is_none_or(|w| runs(n.on).dot(DVec2::from(w)).abs() > STRAIGHT_COS);
        let near = self.segments(DVec2::from(at)).filter(|n| n.off <= ON_TRACK_M && along(n));
        near.min_by(|a, b| a.off.total_cmp(&b.off)).map(|n| n.on.at(heights))
    }

    /// The bytes it holds.
    pub fn byte_size(&self) -> usize {
        size_of_val(self.sections.as_slice())
            + size_of_val(self.samples.as_slice())
            + size_of_val(self.beside.as_slice())
            + self.squares.values().map(|s| size_of_val(s.as_slice())).sum::<usize>()
    }
}

/// The nearest of the `places` on each line.
fn nearest(places: impl Iterator<Item = Near>) -> Vec<Near> {
    let mut out: Vec<Near> = Vec::new();
    for n in places {
        match out.iter_mut().find(|o| o.line == n.line) {
            Some(o) if o.off <= n.off => {}
            Some(o) => *o = n,
            None => out.push(n),
        }
    }
    out
}

/// The place so far along a measured path, and its way there.
fn place_at(path: &[(DVec2, f64)], along: f64) -> (DVec2, DVec2) {
    let i = path.partition_point(|p| p.1 <= along).clamp(1, path.len() - 1);
    let ((a, from), (b, to)) = (path[i - 1], path[i]);
    (a.lerp(b, clamp01((along - from) / (to - from).max(1e-9))), (b - a).normalize_or_zero())
}

/// A track's heights over the `ground` along it, both at the samples of a `row` (see the module notes). Where it
/// ends the average is as short on the other side.
fn smooth(row: &Row, ground: &[f32]) -> Vec<f32> {
    let n = ground.len();
    // (where it is not known as at the nearest place it is; the sea with none)
    let known: Vec<usize> = (0..n).filter(|&i| !ground[i].is_nan()).collect();
    let nearest = |i: usize| {
        let k = known.partition_point(|&k| k < i);
        [k.checked_sub(1), Some(k)].into_iter().flatten().filter_map(|k| known.get(k)).min_by_key(|k| k.abs_diff(i))
    };
    let ground: Vec<f32> = (0..n).map(|i| nearest(i).map_or(0.0, |&k| ground[k])).collect();
    let round = |i: usize, reach: usize, n: usize| i.saturating_sub(reach)..(i + reach + 1).min(n);
    // without the humps (the climb to where a bridge begins is none: as if the ground went on as high as there)
    let [before, after] = row.bridges.map(|begins| if begins { HUMP } else { 0 });
    let long = before + n + after;
    let there = |i: usize| ground[i.clamp(before, before + n - 1) - before];
    let low: Vec<f32> = (0..long).map(|i| round(i, HUMP, long).map(there).fold(f32::INFINITY, f32::min)).collect();
    let bare = |i: usize| low[round(before + i, HUMP, long)].iter().copied().fold(f32::NEG_INFINITY, f32::max);
    let ground: Vec<f32> = (0..n).map(|i| if ground[i] - bare(i) > HUMP_M as f32 { bare(i) } else { ground[i] }).collect();
    // up to what is higher near by
    let climb = (GRADE * row.step) as f32;
    let over = |i: usize| {
        let near = round(i, CLIMB, n);
        let slope = (ground[near.end - 1] - ground[near.start]) / (near.len() - 1).max(1) as f32;
        let steep = slope - slope.clamp(-climb, climb);
        near.map(|k| ground[k] - steep * (k as f32 - i as f32) - climb * k.abs_diff(i) as f32).fold(f32::NEG_INFINITY, f32::max)
    };
    let over: Vec<f32> = (0..n).map(over).collect();
    let mean = |i: usize| {
        let reach = MEAN.min(i).min(n - 1 - i);
        over[i - reach..=i + reach].iter().sum::<f32>() / (2 * reach + 1) as f32
    };
    (0..n).map(mean).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bridges::{BridgeLine, Spans};

    const M: f64 = 1000.0;

    /// What each vertex and each sleeper stands on on level ground.
    fn level(mesh: &TrackMesh) -> [Vec<f32>; 2] {
        mesh.stands().bases(&mesh.sections.iter().map(|s| s.base).collect::<Vec<_>>(), |_| false)
    }

    #[test]
    fn a_line_is_cut_to_the_square_where_it_leaves_and_comes_back() {
        let pieces = clip_to_square(&[[-0.5, 0.5, 0.0], [0.5, 0.5, 2.0], [1.5, 0.5, 4.0]]);
        assert_eq!(pieces, vec![vec![[0.0, 0.5, 1.0], [0.5, 0.5, 2.0], [1.0, 0.5, 3.0]]]);
        let out_and_in = clip_to_square(&[[0.5, 0.5, 0.0], [0.5, -0.5, 0.0], [0.6, 0.5, 0.0]]);
        assert_eq!(out_and_in.len(), 2);
        assert!(clip_to_square(&[[2.0, 2.0, 0.0], [3.0, 2.0, 0.0]]).is_empty());
    }

    #[test]
    fn a_straight_track_is_a_bed_two_rails_and_sleepers_every_65_cm() {
        let mut b = TrackBuilder::new(M);
        // 100 m east along the middle of a tile 1 km across
        b.push(&[[0.45, 0.5, 0.0], [0.55, 0.5, 0.0]], STANDARD_GAUGE_M);
        let mesh = b.finish();
        assert_eq!(mesh.sleepers.len(), (100.0 / SLEEPER_SPACING_M).round() as usize);
        // every vertex lies within the bed's toe of the line, on the ground up to the rails' tops
        for v in &mesh.vertices {
            let across = (f64::from(v.position[1]) - 0.5).abs() * M;
            assert!(across <= BED_TOE_HALF_M + 1e-3, "{across}");
            assert!((0.0..=RAIL_TOP_M as f32 + 1e-6).contains(&v.position[2]));
            let n = v.normal;
            assert!(((n[0] * n[0] + n[1] * n[1] + n[2] * n[2]).sqrt() - 1.0).abs() < 1e-5);
        }
        // the rails' heads stand at the rails' top, the gauge apart
        let heads: Vec<f64> = mesh.vertices.iter().filter(|v| v.paint == RAIL_HEAD).map(|v| (f64::from(v.position[1]) - 0.5) * M).collect();
        let inner = heads.iter().filter(|&&a| a > 0.0).fold(f64::INFINITY, |a, &b| a.min(b))
            + heads.iter().filter(|&&a| a < 0.0).fold(f64::INFINITY, |a, &b| a.min(-b));
        assert!((inner - STANDARD_GAUGE_M).abs() < 1e-3, "{inner}");
        // the bed's slopes face out and up, its top up; a sleeper lies across the way (east)
        assert!(mesh.vertices.iter().any(|v| v.paint == BALLAST && v.normal[1] > 0.3 && v.normal[2] > 0.8));
        assert!(mesh.vertices.iter().any(|v| v.paint == BALLAST && v.normal[2] == 1.0));
        assert!((mesh.sleepers[0].dir[0] as f64 * M - 1.0).abs() < 1e-6 && mesh.sleepers[0].dir[1] == 0.0);
        // all in one cell, every triangle and sleeper drawn once
        assert_eq!(mesh.cells.iter().map(|c| c.indices.len()).sum::<usize>(), mesh.indices.len());
        assert_eq!(mesh.cells.iter().map(|c| c.sleepers.len()).sum::<usize>(), mesh.sleepers.len());
    }

    #[test]
    fn a_bridge_s_track_stands_on_its_deck_and_a_long_line_spreads_over_cells() {
        let mut b = TrackBuilder::new(M);
        b.push(&[[0.1, 0.5, 0.0], [0.5, 0.5, 6.0], [0.9, 0.5, 0.0]], STANDARD_GAUGE_M);
        let mesh = b.finish();
        let [bases, sleepers] = level(&mesh);
        assert!((bases.iter().copied().fold(0.0, f32::max) - 6.0).abs() < 1e-4);
        assert!(sleepers.iter().any(|&s| s > 5.0));
        assert!(mesh.cells.len() >= 3);
    }

    /// How high the sections of the tracks along `paths` (tile units) are on the 3D terrain, each with how
    /// far along its line it is: line by line.
    fn on_terrain(paths: &[&[[f64; 2]]], ground: impl Fn([f64; 2]) -> f64) -> Vec<Vec<(f64, f64)>> {
        let mut b = TrackBuilder::new(M);
        paths.iter().for_each(|p| b.push(&p.iter().map(|&[u, v]| [u, v, 0.0]).collect::<Vec<_>>(), STANDARD_GAUGE_M));
        let mesh = b.finish();
        let p = Profile::new(&mesh, &Bridges::default());
        let heights = p.heights(&p.smooth(&p.read(ground, &[])), &[], &vec![None; p.cuts().count()]);
        mesh.lines.iter().map(|l| l.clone().map(|i| (f64::from(mesh.sections[i].along), f64::from(heights[i]))).collect()).collect()
    }

    /// The steepest between two sections one after the other.
    fn steepest(line: &[(f64, f64)]) -> f64 {
        line.windows(2).map(|w| ((w[1].1 - w[0].1) / (w[1].0 - w[0].0)).abs()).fold(0.0, f64::max)
    }

    /// On the 3D terrain a track lies level on level ground, goes over no house or bridge that crosses it but
    /// over a hill, over bumps without a dip or a steep step (and never under them), and up a steep slope as
    /// that goes.
    #[test]
    fn on_the_terrain_a_track_is_a_smooth_line() {
        let along = |ground: &dyn Fn(f64) -> f64| on_terrain(&[&[[0.1, 0.5], [0.9, 0.5]]], |[u, _]| ground((u - 0.1) * M)).remove(0);
        assert!(along(&|_| 20.0).iter().all(|&(_, h)| h == 20.0));
        let hump = |long: f64| move |x: f64| if (400.0..400.0 + long).contains(&x) { 23.0 } else { 20.0 };
        assert!(along(&hump(16.0)).iter().all(|&(_, h)| h == 20.0));
        assert!(along(&hump(80.0)).iter().any(|&(x, h)| (x - 440.0).abs() < 4.0 && (h - 23.0).abs() < 0.1));
        let bumps = |x: f64| 20.0 + 0.3 * (x / 3.0).sin() + 0.4 * (x / 17.0).cos();
        let line = along(&bumps);
        assert!(steepest(&line) < GRADE + 1e-3, "{}", steepest(&line));
        let kink = line.windows(3).map(|w| (w[2].1 - 2.0 * w[1].1 + w[0].1).abs() / SECTION_M).fold(0.0, f64::max);
        assert!(kink < 0.015, "{kink} from a section to the next");
        for w in line.windows(2) {
            for k in 0..8 {
                let t = f64::from(k) / 8.0;
                let [x, bed] = [w[0].0 + (w[1].0 - w[0].0) * t, w[0].1 + (w[1].1 - w[0].1) * t + BED_M];
                assert!(bed > bumps(x) && bed < 21.5, "{bed} m on ground at {} m, {x} m along", bumps(x));
            }
        }
        let climb = along(&|x| 20.0 + 0.08 * x);
        assert!(climb.iter().all(|&(x, h)| (h - 20.0 - 0.08 * x).abs() < 1e-3), "{climb:?}");
        // (nor up the hill that a tunnel goes into from its end)
        assert!(along(&|x| 20.0 + (x - 790.0).max(0.0)).iter().all(|&(_, h)| h == 20.0));
    }

    /// Where a bridge begins a track ends on the ground there, as high as that is across its bed, however far
    /// the ground climbs in the last metres (at Sege å, twice) and however long the track is; and a track
    /// pushed the other way round lies the same.
    #[test]
    fn a_track_ends_on_the_ground_where_its_bridge_begins() {
        // the ground so many metres before the bridge, and how much higher it is at one edge of the bed
        type Climb = (&'static [[f64; 2]], f64);
        let climbs: [Climb; 2] = [
            (&[[0.0, 4.06], [7.0, 3.19], [15.0, 2.32], [22.0, 2.03], [30.0, 3.65], [37.0, 3.73], [44.0, 3.48]], 0.0),
            (&[[0.0, 3.52], [8.0, 2.57], [15.0, 1.72], [22.0, 2.44], [30.0, 2.98]], 0.21),
        ];
        for ((climb, edge), k) in climbs.into_iter().flat_map(|c| (0..9).map(move |k| (c, k))) {
            let bridge = 0.3 + f64::from(k) * 0.5 / M;
            let ground = |[u, v]: [f64; 2]| {
                let off = (bridge - u) * M;
                let i = climb.partition_point(|c| c[0] <= off).clamp(1, climb.len() - 1);
                let ([a, from], [b, to]) = (climb[i - 1], climb[i]);
                from + (to - from) * clamp01((off - a) / (b - a)) + if v > 0.501 { edge } else { 0.0 }
            };
            let lie = |back: bool| {
                let mut path = [[0.1, 0.5, 0.0], [bridge, 0.5, 0.0]];
                if back {
                    path.reverse();
                }
                let mut b = TrackBuilder::new(M);
                b.push(&path, STANDARD_GAUGE_M);
                b.push(&[[bridge, 0.5, 1.0], [0.6, 0.5, 1.0]], STANDARD_GAUGE_M);
                let p = Profile::new(&b.finish(), &Bridges::default());
                let mut heights = p.heights(&p.smooth(&p.read(ground, &[])), &[], &[]);
                heights.truncate(p.lines[0].len());
                if back {
                    heights.reverse();
                }
                (heights, p.under(ground, &[], [bridge, 0.5]).expect("a track there"))
            };
            let ((forth, under), (back, other)) = (lie(false), lie(true));
            let there = ground([bridge, 0.502]);
            for end in [under, other, f64::from(forth[forth.len() - 1])] {
                assert!((end - there).abs() < 0.01, "{end} m on ground at {there} m, {} m along", (bridge - 0.1) * M);
            }
            assert!(forth.iter().zip(&back).all(|(a, b)| (a - b).abs() < 1e-3), "{forth:?} {back:?}");
        }
    }

    /// Tracks that meet lie at one height there, and a siding at its main line's as long as it lies in the
    /// same bed, whatever the ground beside; from there on it comes to its own ground without a step.
    #[test]
    fn tracks_in_one_bed_lie_at_one_height() {
        // the ground rises 1 m on 3 to the south of the main line; the siding leaves it 1 on 10
        let ground = |[_, v]: [f64; 2]| 20.0 + (v - 0.5).max(0.0) * M / 3.0;
        let siding = [[0.5, 0.5], [0.55, 0.505], [0.9, 0.505]];
        let lines = on_terrain(&[&[[0.1, 0.5], [0.5, 0.5]], &[[0.5, 0.5], [0.9, 0.5]], &siding], ground);
        let [west, east, siding] = &lines[..] else { panic!("{} lines", lines.len()) };
        let joint = [west[west.len() - 1].1, east[0].1, siding[0].1];
        assert!(joint.iter().all(|h| (h - joint[0]).abs() < 1e-3), "{joint:?}");
        let main = |x: f64| {
            let i = east.partition_point(|s| s.0 <= x).clamp(1, east.len() - 1);
            let [(a, from), (b, to)] = [east[i - 1], east[i]];
            from + (to - from) * (x - a) / (b - a)
        };
        // (within 3 m of the main line for 30 m, whose last section there is 24 m along)
        for &(x, h) in siding.iter().filter(|s| s.0 < 24.0) {
            assert!((h - main(x)).abs() < SLEEPER_TOP_M - BED_M, "{h} m and {} m, {x} m along", main(x));
        }
        assert!((siding[siding.len() - 1].1 - 21.67).abs() < 0.6 && main(200.0) < 20.6, "{siding:?} {east:?}");
        assert!([west, east, siding].iter().all(|l| steepest(l) < 0.07), "{:?}", [west, east, siding].map(|l| steepest(l)));
    }

    /// Every bridge's track is up on its deck: also a ring's, and each of two in one place.
    #[test]
    fn every_bridge_s_track_finds_its_deck() {
        let (ring, twice) = ([[0.4, 0.4], [0.6, 0.4], [0.6, 0.6], [0.4, 0.4]], [[0.1, 0.1], [0.3, 0.1]]);
        let paths: [&[[f64; 2]]; 3] = [&ring, &twice, &twice];
        let mut b = TrackBuilder::new(M);
        paths.iter().for_each(|p| b.push(&p.iter().map(|&[u, v]| [u, v, 1.0]).collect::<Vec<_>>(), STANDARD_GAUGE_M));
        let mesh = b.finish();
        let line = |(piece, l): (usize, &Range<usize>)| BridgeLine {
            points: mesh.sections[l.clone()].iter().map(|s| (s.at.map(f64::from), Some((piece, f64::from(s.along))))).collect(),
            paints: [([0; 4], 0.0); 2],
            width: 0.0,
            rail: true,
        };
        let bridges = Bridges { spans: Spans::new(&paths.map(|p| (p, 6.0)), &[], M, |_| false), lines: mesh.lines.iter().enumerate().map(line).collect() };
        let heights = Profile::new(&mesh, &bridges).heights(&[], &bridges.spans.on(|_| 40.0), &[]);
        let low = mesh.lines.iter().map(|l| heights[l.clone()].iter().copied().fold(f32::INFINITY, f32::min));
        assert!(low.clone().all(|h| h >= 40.0), "{:?} m on ground at 40 m", low.collect::<Vec<_>>());
    }

    #[test]
    fn stockholm_c_s_tile_stands_its_track_in_3d_within_a_few_megabytes() {
        let path = format!("{}/../map/tests/data/tiles/openrailwaymap/12/2253/1204.pbf", env!("CARGO_MANIFEST_DIR"));
        let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"));
        let tile = crate::tiles::TileIndex::new(2253, 1204, 12);
        let lines = crate::ground_rails::rails_tile(tile, &bytes, true, &|| false).unwrap();
        let t = &lines.track;
        // the station's tracks: hundreds of them, a sleeper every 65 cm
        assert!(t.outlines.len() > 300 && t.sleepers.len() > 100_000, "{} {}", t.outlines.len(), t.sleepers.len());
        assert!(t.byte_size() < 24 << 20, "{} bytes", t.byte_size());
        // every line cut to the tile's square (a vertex lies at most the bed's toe beyond it), every
        // bridge's at most a deck up
        let margin = (BED_TOE_HALF_M * 2.5 / t.metres_per_unit) as f32;
        let inside = |c: f32| (-margin..=1.0 + margin).contains(&c);
        assert!(t.vertices.iter().all(|v| inside(v.position[0]) && inside(v.position[1])));
        assert!(t.sleepers.iter().all(|s| (0.0..=1.0).contains(&s.at[0]) && (0.0..=1.0).contains(&s.at[1])));
        let [bases, _] = level(t);
        assert!(bases.iter().any(|&b| b > 1.0) && bases.iter().all(|&b| b <= crate::bridges::RAIL_DECK_M as f32 + 1e-3));
    }

    #[test]
    fn a_narrow_gauge_track_says_so_else_standard() {
        let p = |v: serde_json::Value| v.as_object().unwrap().clone();
        assert_eq!(gauge_of(&p(serde_json::json!({ "gaugeint0": 891 }))), 0.891);
        assert_eq!(gauge_of(&p(serde_json::json!({}))), STANDARD_GAUGE_M);
        assert_eq!(gauge_of(&p(serde_json::json!({ "gaugeint0": 5 }))), STANDARD_GAUGE_M);
    }
}
