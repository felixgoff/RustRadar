//! The realistic map's small landmarks and street furniture, as simple models in the airport
//! models' materials ([`crate::airport_models::ModelVertex`]) and thin struts, tile by tile:
//!
//! - [`landmarks`]: from Overture's `base` theme (OpenStreetMap's `infrastructure`): wind turbines,
//!   pylons and poles with their wires sagging between them, storage tanks, silos, gas holders,
//!   water towers, radio and phone masts;
//! - [`marks`]: from an Overpass answer (what Overture leaves out): chimneys, lighthouses, buoys
//!   and beacons with their lights, and the level crossings ([`crate::crossings`]); Sweden's tall ones of
//!   both are as high and as lit as `crate::obstacles` has them;
//! - [`details`]: from Streets GL's tiles, close in: walls, fences, hedges, benches, statues,
//!   memorials, fountains, flagpoles, advertising columns, hydrants, picnic tables, bus stops.
//!
//! What is not tagged (a height, a rotor) is a usual one's. Models are made in metres round the
//! tile's north-west corner (east, north, up) and handed over in the tile's units (`u` east, `v`
//! south) and metres up, each vertex with the place whose ground it stands on.

use std::f64::consts::TAU;

use glam::{DVec2, DVec3};
use rustradar_core::airport_osm::metres;
use rustradar_core::mvt::{self, Feature, GeomType};
use serde_json::Value;

use crate::airport_models::mesh::Mesh;
use crate::airport_models::{CONCRETE, DARK, Material, ModelVertex, PAINTED, STEEL};
pub use crate::bridges::TileIndex;
use crate::bridges::metres_per_unit;
use crate::camera::lng_lat_to_world;
use crate::crossings::{self, Crossing};
use crate::launch_pads;
use crate::obstacles::{self, Kind, Lit, OTHER_M, TURBINE_M};

/// The zoom of Overture's `base` tiles, and of the squares [`marks`] are asked for in.
pub const LANDMARKS_ZOOM: u32 = 13;
pub const MARKS_ZOOM: u32 = 10;

/// A thin bar or wire between two places (tile units and metres over the ground at its feet): drawn
/// at least a hairline wide, fainter the thinner it truly is.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Strut {
    pub a: [f32; 3],
    pub b: [f32; 3],
    pub width_m: f32,
    pub colour: [u8; 3],
    /// Whether floodlights light it at night.
    pub lit: bool,
    /// The two places it hangs from (tile units), and how far from the first to the second `a` and
    /// `b` are: the ground under them is theirs, not that under a wire.
    pub feet: [[f32; 2]; 2],
    pub mix: [f32; 2],
}

/// A light on a model, flashing or steady, at night or by day.
/// shortcut: every light flashes in the same time (the map's layer has it) and not as its own
/// `seamark:light:period` says, so the map is drawn again once a second at night, not at every
/// buoy's own moments; keep the periods if they should be true.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Light {
    pub at: [f32; 2],
    pub height_m: f32,
    pub colour: [u8; 3],
    pub size_m: f32,
    pub steady: bool,
    pub shows: Shows,
}

/// When a light is lit.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shows {
    Night,
    Day,
    Always,
}

/// A tile's models.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Objects {
    pub vertices: Vec<ModelVertex>,
    pub indices: Vec<u32>,
    /// Each vertex's foot (tile units).
    pub feet: Vec<[f32; 2]>,
    pub struts: Vec<Strut>,
    pub lights: Vec<Light>,
    /// The level crossings with lights or barriers; what of them stands still is in the rest.
    pub crossings: Vec<Crossing>,
    /// The wind turbines, whose heads and blades [`turned`] makes; their towers are in the rest.
    pub turbines: Vec<Turbine>,
    /// Whether ski slopes came with them, for the ground (`crate::pistes`).
    pub pistes: bool,
}

/// A wind turbine: where (metres round the tile's corner), its hub's height and its rotor's diameter.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Turbine {
    at: DVec2,
    hub: f64,
    pub rotor: f64,
}

/// The heads and blades of a tile's turbines in a wind blowing to `wind` (m/s east and north), their
/// blades' tips `gone` metres round: always as many vertices.
pub fn turned(tile: TileIndex, turbines: &[Turbine], [east, north]: [f64; 2], gone: f64) -> Objects {
    let mut b = Builder::new(tile);
    let ahead = (-north).atan2(-east);
    turbines.iter().for_each(|t| b.turbine_head(t, ahead, gone));
    b.finish()
}

/// How fast the tips of a turbine's blades go in a wind of `speed` m/s, m/s: some seven times as fast,
/// up to what they are kept to; still in a calm and, braked, in a storm.
pub fn tip_mps(speed: f64) -> f64 {
    if (3.0..=25.0).contains(&speed) { (7.0 * speed).min(80.0) } else { 0.0 }
}

impl Objects {
    pub fn is_empty(&self) -> bool {
        self.indices.is_empty() && self.struts.is_empty() && self.lights.is_empty() && !self.pistes
    }
}

/// A tile at most holds this many struts and model vertices (a city's fences, a tank farm).
const MAX_STRUTS: usize = 120_000;
const MAX_VERTICES: usize = 400_000;

const WHITE: [u8; 3] = [236, 238, 238];
const RED: [u8; 3] = [196, 38, 32];
const GREEN: [u8; 3] = [24, 128, 70];
const YELLOW: [u8; 3] = [242, 190, 24];
const BLACK: [u8; 3] = [28, 28, 30];
const GALVANISED: [u8; 3] = [92, 98, 102];
const WOOD: [u8; 3] = [112, 88, 66];
/// Obstruction lights.
const RED_LIGHT: [u8; 3] = [255, 40, 28];
const WHITE_LIGHT: [u8; 3] = [240, 246, 255];

/// Things at least this high carry a red light, metres.
const LIT_FROM_M: f64 = 60.0;
/// A pylon this near a line (the tiles' lines are a little simplified) carries it, metres.
const ON_LINE_M: f64 = 15.0;
/// How far a wire sags, as a share of its span.
const SAG: f64 = 0.03;
/// A power line's bundle of wires, metres across (drawn a little thicker than they are).
const WIRE_M: f64 = 0.12;
/// A tile's line ends at its edge, the next pylon beyond it: taken to be this far on, metres.
const USUAL_SPAN_M: f64 = 300.0;

/// Models being made: in metres round the tile's corner.
pub(crate) struct Builder {
    size_m: f64,
    pub(crate) mesh: Mesh,
    out: Objects,
}

fn paint([r, g, b]: [u8; 3]) -> Material {
    Material { tint: [r, g, b, 255], ..Material::new(PAINTED, 0) }
}

/// A number of its own for a place, 0 to 1.
fn seed(p: DVec2) -> f64 {
    ((p.x * 12.9898 + p.y * 78.233).sin() * 43_758.545).rem_euclid(1.0)
}

impl Builder {
    fn new(tile: TileIndex) -> Self {
        Builder { size_m: metres_per_unit(tile), mesh: Mesh::default(), out: Objects::default() }
    }

    fn units(&self, p: DVec2) -> [f32; 2] {
        [(p.x / self.size_m) as f32, (-p.y / self.size_m) as f32]
    }

    /// `p` in the tile's units, to work on with.
    pub(crate) fn tile_units(&self, p: DVec2) -> DVec2 {
        DVec2::new(p.x, -p.y) / self.size_m
    }

    /// Whether `p` is in this tile (its neighbours draw what is not).
    pub(crate) fn mine(&self, p: DVec2) -> bool {
        (0.0..self.size_m).contains(&p.x) && (0.0..self.size_m).contains(&-p.y)
    }

    pub(crate) fn full(&self) -> bool {
        self.mesh.vertices.len() > MAX_VERTICES || self.out.struts.len() > MAX_STRUTS
    }

    /// What the mesh got since the last call stands on the ground at `foot` (`None`: each vertex on
    /// its own).
    fn stand(&mut self, foot: Option<DVec2>) {
        for v in &self.mesh.vertices[self.out.feet.len()..] {
            let p = foot.unwrap_or(DVec2::new(f64::from(v.position[0]), f64::from(v.position[1])));
            self.out.feet.push([(p.x / self.size_m) as f32, (-p.y / self.size_m) as f32]);
        }
    }

    fn finish(mut self) -> Objects {
        self.stand(None);
        for v in &mut self.mesh.vertices {
            let k = self.size_m as f32;
            v.position = [v.position[0] / k, -v.position[1] / k, v.position[2]];
        }
        Objects { vertices: self.mesh.vertices, indices: self.mesh.indices, ..self.out }
    }

    pub(crate) fn strut(&mut self, a: DVec3, b: DVec3, width_m: f64, colour: [u8; 3], foot: DVec2) {
        self.hang(a, b, width_m, colour, [foot, foot], [0.0; 2]);
    }

    /// A strut under floodlights.
    pub(crate) fn lit_strut(&mut self, a: DVec3, b: DVec3, width_m: f64, colour: [u8; 3], foot: DVec2) {
        self.strut(a, b, width_m, colour, foot);
        if let Some(s) = self.out.struts.last_mut() {
            s.lit = true;
        }
    }

    /// All the mesh got since the last call stands on the ground at `foot`.
    pub(crate) fn stand_on(&mut self, foot: DVec2) {
        self.stand(Some(foot));
    }

    /// The red light on the top, `height` metres up, of what is high enough for one.
    pub(crate) fn warn(&mut self, at: DVec2, height: f64) {
        self.obstruction(at, height, height, Lit::Unknown);
    }

    fn hang(&mut self, a: DVec3, b: DVec3, width_m: f64, colour: [u8; 3], feet: [DVec2; 2], mix: [f64; 2]) {
        let place = |p: DVec3| {
            let [u, v] = self.units(p.truncate());
            [u, v, p.z as f32]
        };
        let strut = Strut { a: place(a), b: place(b), width_m: width_m as f32, colour, lit: false, feet: feet.map(|f| self.units(f)), mix: mix.map(|m| m as f32) };
        self.out.struts.push(strut);
    }

    /// A light that flashes at night.
    fn light(&mut self, at: DVec2, height_m: f64, colour: [u8; 3], size_m: f64) {
        self.lamp(at, height_m, colour, size_m, false, Shows::Night);
    }

    pub(crate) fn lamp(&mut self, at: DVec2, height_m: f64, colour: [u8; 3], size_m: f64, steady: bool, shows: Shows) {
        let at = self.units(at);
        self.out.lights.push(Light { at, height_m: height_m as f32, colour, size_m: size_m as f32, steady, shows });
    }

    /// The light, `z` metres up, of something `height` high: a flashing red one where it is not known
    /// which it carries, if it is high enough.
    fn obstruction(&mut self, at: DVec2, height: f64, z: f64, lit: Lit) {
        match lit {
            Lit::Unknown if height < LIT_FROM_M => {}
            Lit::Unknown | Lit::FlashingRed => self.light(at, z, RED_LIGHT, 5.0),
            Lit::Red => self.lamp(at, z, RED_LIGHT, 5.0, true, Shows::Night),
            Lit::FlashingWhite => self.lamp(at, z, WHITE_LIGHT, 8.0, false, Shows::Always),
            Lit::WhiteThenRed => {
                self.lamp(at, z, WHITE_LIGHT, 8.0, false, Shows::Day);
                self.lamp(at, z, RED_LIGHT, 5.0, true, Shows::Night);
            }
        }
    }

    /// A lattice round `at`: `legs` legs leaning from `r0` out at the ground to `r1` at `top`,
    /// crossed in `sections`, banded in `colours`.
    #[allow(clippy::too_many_arguments)]
    fn lattice(&mut self, at: DVec2, turned: f64, legs: usize, [r0, r1, top]: [f64; 3], sections: usize, width: f64, colours: [[u8; 3]; 2]) {
        let place = |leg: usize, k: usize| {
            let t = k as f64 / sections as f64;
            (at + DVec2::from_angle(turned + TAU * leg as f64 / legs as f64) * (r0 + (r1 - r0) * t)).extend(top * t)
        };
        for k in 0..sections {
            let colour = colours[(sections - 1 - k) * 7 / sections % 2];
            for leg in 0..legs {
                self.strut(place(leg, k), place(leg, k + 1), width, colour, at);
                self.strut(place(leg, k), place(leg + 1, k + 1), 0.5 * width, colour, at);
                self.strut(place(leg + 1, k), place(leg, k + 1), 0.5 * width, colour, at);
            }
        }
    }

    /// A round body in bands of `colours` from the ground up, `r0` at its foot to `r1` at its top.
    fn bands(&mut self, at: DVec2, [r0, r1, top]: [f64; 3], colours: &[[u8; 3]], segments: usize) {
        let n = colours.len();
        for (k, &c) in colours.iter().enumerate() {
            let (a, b) = (k as f64 / n as f64, (k + 1) as f64 / n as f64);
            self.mesh.prism(at, r0 + (r1 - r0) * a, r0 + (r1 - r0) * b, top * a, top * b, segments, k + 1 == n, [0.0; 2], paint(c));
        }
    }

    /// A wind turbine's tower (its head and blades turn: [`turned`]); `sea`: on a yellow foundation.
    fn turbine(&mut self, at: DVec2, hub: f64, rotor: f64, sea: bool, lit: Lit) {
        let foot = (0.022 * hub).clamp(0.4, 4.0);
        if sea {
            self.mesh.prism(at, 1.5 * foot, 1.5 * foot, 0.0, 12.0, 16, true, [0.0; 2], paint(YELLOW));
        }
        self.mesh.prism(at, foot, 0.55 * foot, 0.0, hub, 16, true, [0.0; 2], paint(WHITE));
        self.stand(Some(at));
        self.obstruction(at, hub + 0.5 * rotor, hub + 0.025 * rotor, lit);
        self.out.turbines.push(Turbine { at, hub, rotor });
    }

    /// Its head and blades, facing `ahead` (radians from east to north), its blades' tips `gone`
    /// metres round.
    fn turbine_head(&mut self, &Turbine { at, hub, rotor }: &Turbine, ahead: f64, gone: f64) {
        let white = paint(WHITE);
        let ahead = DVec2::from_angle(ahead + (16.0 * (seed(at) - 0.5)).to_radians());
        let long = (0.05 * rotor).max(1.0);
        self.mesh.cuboid(at, ahead, [long, 0.32 * long], hub - 0.3 * long, hub + 0.35 * long, true, white);
        // the blades: each a flat, tapering box ahead of the tower, clockwise seen from the front
        let hub_at = (at + ahead * (1.2 * long)).extend(hub);
        let (side, up, out) = (ahead.perp().extend(0.0), DVec3::Z, ahead.extend(0.0));
        for k in 0..3 {
            let (s, c) = (TAU * (seed(at) + f64::from(k)) / 3.0 + gone / (0.5 * rotor)).sin_cos();
            let (along, wide) = (side * s + up * c, side * c - up * s);
            let tip = hub_at + along * (0.5 * rotor);
            let (w, t) = (0.022 * rotor, 0.004 * rotor);
            for (o, n) in [(t, out), (-t, -out)] {
                let o = out * o;
                let corners = [hub_at - wide * (0.3 * w) + o, hub_at + wide * w + o, tip + wide * (0.2 * w), tip - wide * (0.05 * w)];
                self.mesh.quad(corners, n, [[0.0; 2]; 4], [0.0; 2], white);
            }
        }
        self.stand(Some(at));
    }

    /// A storage tank, silo or gas holder.
    fn tank(&mut self, at: DVec2, r: f64, h: f64) {
        let c = [[226, 228, 226], [206, 210, 212], [222, 214, 196]][(seed(at) * 3.0) as usize % 3];
        self.mesh.prism(at, r, r, 0.0, h, 28, false, [0.0; 2], paint(c));
        self.mesh.prism(at, r, 0.1 * r, h, h + 0.12 * r, 28, true, [0.0; 2], paint(c.map(|v| v - 14)));
        self.stand(Some(at));
        // its ladder and the rail round its roof
        let side = at + DVec2::from_angle(TAU * seed(at)) * (r + 0.3);
        self.strut(side.extend(0.0), side.extend(h + 1.0), 0.5, GALVANISED, at);
        for k in 0..16 {
            let p = |k: usize| (at + DVec2::from_angle(TAU * k as f64 / 16.0) * r).extend(h + 1.0);
            self.strut(p(k), p(k + 1), 0.06, GALVANISED, at);
        }
    }

    fn water_tower(&mut self, at: DVec2, h: f64) {
        let concrete = Material::new(CONCRETE, 0);
        let r = (0.28 * h).clamp(3.0, 14.0);
        self.mesh.prism(at, 0.3 * r, 0.26 * r, 0.0, 0.7 * h, 16, false, [0.0; 2], concrete);
        self.mesh.prism(at, 0.26 * r, r, 0.62 * h, 0.8 * h, 28, false, [0.0; 2], concrete);
        self.mesh.prism(at, r, r, 0.8 * h, 0.96 * h, 28, false, [0.0; 2], concrete);
        self.mesh.prism(at, r, 0.05 * r, 0.96 * h, h, 28, true, [0.0; 2], concrete);
        self.stand(Some(at));
        self.obstruction(at, h, h + 1.0, Lit::Unknown);
    }

    /// A radio mast: a lattice in red and white, dishes on it.
    fn mast(&mut self, at: DVec2, h: f64, lit: Lit) {
        let r = (0.03 * h).clamp(0.5, 5.0);
        self.lattice(at, TAU * seed(at), 3, [r, 0.35, h], ((h / 4.0) as usize).clamp(6, 24), 0.18, [RED, WHITE]);
        for (k, z) in [0.72, 0.8, 0.9].into_iter().enumerate() {
            let way = DVec2::from_angle(TAU * (seed(at) + 0.37 * k as f64));
            self.mesh.cuboid(at + way * (0.02 * h + 0.6), way, [0.25, 0.8], z * h, z * h + 1.6, true, paint(WHITE));
        }
        self.stand(Some(at));
        self.obstruction(at, h, h + 1.0, lit);
    }

    /// A phone mast: a pole with its antennas round the top.
    fn phone_mast(&mut self, at: DVec2, h: f64, lit: Lit) {
        self.mesh.prism(at, 0.45, 0.25, 0.0, h, 10, true, [0.0; 2], Material::new(STEEL, 0));
        for k in 0..3 {
            let way = DVec2::from_angle(TAU * (seed(at) + f64::from(k) / 3.0));
            self.mesh.cuboid(at + way * 0.9, way, [0.12, 0.22], h - 2.4, h - 0.2, true, paint(WHITE));
        }
        self.stand(Some(at));
        self.obstruction(at, h, h + 1.0, lit);
    }

    fn chimney(&mut self, at: DVec2, h: f64, r: f64, lit: Lit) {
        self.mesh.prism(at, 1.3 * r, r, 0.0, 0.8 * h, 20, false, [0.0; 2], Material::new(CONCRETE, 0));
        // (a tall one's top banded for aircraft)
        let top = if h >= LIT_FROM_M { [RED, WHITE, RED] } else { [[150, 146, 140]; 3] };
        for (k, c) in top.into_iter().enumerate() {
            let z = |k: usize| h * (0.8 + 0.2 * k as f64 / 3.0);
            self.mesh.prism(at, r, r, z(k), z(k + 1), 20, false, [0.0; 2], paint(c));
        }
        self.mesh.polygon(&circle(at, r, 20), &[], h - 0.5, true, [0.0; 2], Material::new(DARK, 0));
        self.stand(Some(at));
        self.obstruction(at, h, h + 1.0, lit);
    }

    fn lighthouse(&mut self, at: DVec2, h: f64, light: [u8; 3]) {
        let r = (0.11 * h).clamp(1.2, 5.0);
        self.bands(at, [r, 0.65 * r, 0.84 * h], &[WHITE, WHITE, RED, WHITE], 20);
        self.mesh.prism(at, 0.9 * r, 0.9 * r, 0.84 * h, 0.86 * h, 20, true, [0.0; 2], paint(BLACK));
        self.mesh.prism(at, 0.45 * r, 0.45 * r, 0.86 * h, 0.95 * h, 12, false, [0.0; 2], Material::new(STEEL, 0));
        self.mesh.prism(at, 0.55 * r, 0.05 * r, 0.95 * h, h, 12, true, [0.0; 2], paint(RED));
        self.stand(Some(at));
        self.light(at, 0.9 * h, light, 14.0);
    }

    /// A buoy, or a beacon standing on the sea's bed, in bands of `colours` from its top down.
    fn sea_mark(&mut self, at: DVec2, beacon: bool, spar: bool, colours: &[[u8; 3]], light: Option<[u8; 3]>) {
        let from_below: Vec<[u8; 3]> = colours.iter().rev().copied().collect();
        let h = if beacon { 7.0 } else { 5.0 };
        if beacon {
            self.mesh.prism(at, 1.8, 1.5, -1.0, 1.2, 14, true, [0.0; 2], Material::new(CONCRETE, 0));
        } else if !spar {
            self.mesh.prism(at, 1.5, 1.5, -0.5, 0.9, 14, true, [0.0; 2], paint(from_below[0]));
        }
        let r = if spar || beacon { [0.4, 0.4] } else { [0.95, 0.3] };
        self.bands(at, [r[0], r[1], h], &from_below, 12);
        self.stand(Some(at));
        if let Some(colour) = light {
            self.light(at, h + 0.4, colour, 5.0);
        }
    }

    // ---------------------------------------------------------------- power lines

    fn pylon(&mut self, p: &Pylon) {
        let Pylon { at, h, across, .. } = *p;
        if p.pole {
            self.strut(at.extend(0.0), at.extend(h), 0.28, WOOD, at);
            self.strut((at - across).extend(h - 0.4), (at + across).extend(h - 0.4), 0.14, WOOD, at);
            return;
        }
        let steel = [GALVANISED; 2];
        self.lattice(at, across.to_angle() + TAU / 8.0, 4, [0.11 * h, 0.018 * h, h], 6, 0.22, steel);
        let mut arms: Vec<(f64, f64)> = Vec::new();
        for [out, z] in p.wires() {
            let z = z + p.insulator();
            if out == 0.0 {
                continue;
            }
            match arms.iter_mut().find(|a| a.0 == z) {
                Some(a) => a.1 = a.1.max(out),
                None => arms.push((z, out)),
            }
            self.strut((at + across * out).extend(z), (at + across * out).extend(z - p.insulator()), 0.16, [90, 104, 100], at);
        }
        for (z, out) in arms {
            let (l, r) = (at - across * out, at + across * out);
            self.strut(l.extend(z), r.extend(z), 0.24, GALVANISED, at);
            for end in [l, r] {
                self.strut(end.extend(z), at.extend(z + 0.05 * h), 0.14, GALVANISED, at);
            }
        }
    }

    /// The wires between two pylons (their lines' order kept: left to left), as far as `to` of the
    /// way.
    fn span(&mut self, a: &Pylon, b: &Pylon, to: f64) {
        const PIECES: usize = 10;
        let sag = (SAG * a.at.distance(b.at)).min(0.35 * a.h.min(b.h));
        let colour = [44, 47, 50];
        for ([ax, az], [bx, bz]) in a.wires().into_iter().zip(b.wires()) {
            let place = |t: f64| {
                let t = t * to;
                let p = (a.at + a.across * ax).lerp(b.at + b.across * bx, t);
                p.extend(az + (bz - az) * t - 4.0 * sag * t * (1.0 - t))
            };
            for k in 0..PIECES {
                let t = [k, k + 1].map(|k| k as f64 / PIECES as f64);
                let ends = t.map(place);
                if self.mine(0.5 * (ends[0] + ends[1]).truncate()) {
                    self.hang(ends[0], ends[1], WIRE_M, colour, [a.at, b.at], t.map(|t| t * to));
                }
            }
        }
    }

    /// A ski lift of `kind` up `line`: its towers (`pylons`: the mapped ones; where it has none, at the
    /// usual distance), its two ropes, and what hangs on them, still.
    fn lift(&mut self, kind: &str, line: &[DVec2], pylons: &[DVec2]) {
        let length = line.windows(2).map(|w| w[0].distance(w[1])).sum::<f64>();
        // how high the ropes run and how far out; how far apart what hangs on them is, how far down, its
        // width and height (metres)
        let (h, out, every, down, [wide, high]) = match kind {
            "cable_car" => (24.0, 4.0, 700.0, 3.5, [3.0, 3.0]),
            "gondola" | "mixed_lift" => (13.0, 2.8, 60.0, 1.8, [1.9, 2.1]),
            "chair_lift" => (10.0, 2.6, 25.0, 2.6, [2.2, 0.0]),
            _ => (7.0, 1.1, 20.0, 3.4, [1.3, 0.0]),
        };
        let drag = h < 8.0;
        let mut at: Vec<f64> = pylons.iter().filter_map(|&p| along(line, p)).filter(|a| a.1 < ON_LINE_M).map(|a| a.0).collect();
        if at.is_empty() {
            let n = (length / 120.0).round().max(1.0);
            at = (1..n as usize).map(|k| length * k as f64 / n).collect();
        }
        at.retain(|s| (10.0..length - 10.0).contains(s));
        at.sort_by(f64::total_cmp);
        // each tower: how far up the line, where, how high its ropes are and which way they reach
        // (at both ends they come down to a wheel)
        let tower = |s: f64, h: f64| (s, place(line, s), h, -(place(line, s + 5.0) - place(line, s - 5.0)).normalize_or(DVec2::X).perp());
        let towers: Vec<(f64, DVec2, f64, DVec2)> = [tower(0.0, 4.5)].into_iter().chain(at.into_iter().map(|s| tower(s, h))).chain([tower(length, 4.5)]).collect();
        for &(_, p, h, across) in &towers {
            if self.mine(p) {
                self.strut(p.extend(0.0), p.extend(h), if drag { 0.35 } else { 0.8 }, GALVANISED, p);
                self.strut((p - across * out).extend(h), (p + across * out).extend(h), 0.3, GALVANISED, p);
            }
        }
        for w in towers.windows(2) {
            let [(s0, a, ha, ca), (s1, b, hb, cb)] = [w[0], w[1]];
            let sag = 0.02 * (s1 - s0);
            for side in [-out, out] {
                let rope = |t: f64| (a + ca * side).lerp(b + cb * side, t).extend(ha + (hb - ha) * t - 4.0 * sag * t * (1.0 - t));
                for k in 0..4 {
                    let t = [f64::from(k) / 4.0, f64::from(k + 1) / 4.0];
                    if self.mine(rope(t[0]).truncate()) && !self.full() {
                        self.hang(rope(t[0]), rope(t[1]), WIRE_M, [44, 47, 50], [a, b], t);
                    }
                }
                // (a drag lift's come down rolled up)
                if drag && side < 0.0 {
                    continue;
                }
                for k in (s0 / every).ceil() as usize..(s1 / every).ceil() as usize {
                    let t = (k as f64 * every - s0) / (s1 - s0);
                    let (top, down) = (rope(t), DVec3::Z * down);
                    if !self.mine(top.truncate()) || self.full() {
                        continue;
                    }
                    let mut part = |from: DVec3, to: DVec3, width: f64, colour| self.hang(from, to, width, colour, [a, b], [t; 2]);
                    part(top, top - down, 0.12, GALVANISED);
                    if high > 0.0 {
                        part(top - down, top - down - DVec3::Z * high, wide, RED);
                    } else {
                        let half = (ca * (0.5 * wide)).extend(0.0);
                        part(top - down - half, top - down + half, if drag { 0.12 } else { 0.45 }, BLACK);
                    }
                }
            }
        }
    }

    /// The pylons `at` (their mapped heights) and the lines between them.
    fn power(&mut self, at: &[(DVec2, Option<f64>, bool)], lines: &[(Vec<DVec2>, usize, f64)]) {
        let mut ways: Vec<Option<Pylon>> = vec![None; at.len()];
        let mut spans: Vec<(Pylon, Pylon, f64)> = Vec::new();
        for (line, cables, volts) in lines {
            // the pylons on it, by how far along it they are
            let mut on: Vec<(f64, Pylon)> = Vec::new();
            for (i, &(p, height, pole)) in at.iter().enumerate() {
                let Some((s, away)) = along(line, p) else { continue };
                if away > ON_LINE_M {
                    continue;
                }
                let way = (place(line, s + 20.0) - place(line, s - 20.0)).normalize_or(DVec2::X);
                let h = height.unwrap_or(match *volts {
                    _ if pole => 10.0,
                    v if v >= 300_000.0 => 42.0,
                    v if v >= 100_000.0 => 30.0,
                    _ => 20.0,
                });
                let mut pylon = Pylon { at: p, h, across: -way.perp(), cables: *cables, pole };
                // (one it shares with a line before: as that one has it, its way round kept)
                if let Some(first) = &ways[i] {
                    let turn = if first.across.dot(pylon.across) < 0.0 { -1.0 } else { 1.0 };
                    pylon = Pylon { across: first.across * turn, h: first.h, ..pylon };
                } else {
                    ways[i] = Some(pylon.clone());
                }
                on.push((s, pylon));
            }
            on.sort_by(|a, b| a.0.total_cmp(&b.0));
            for w in on.windows(2) {
                spans.push((w[0].1.clone(), w[1].1.clone(), 1.0));
            }
            // on to the tile's edge at both ends
            // shortcut: the pylon beyond is taken to be a usual span on, so the wires of two tiles may
            // meet a metre or two apart; read the tile beside if that shows
            let length = line.windows(2).map(|w| w[0].distance(w[1])).sum::<f64>();
            let ends = [(on.first(), 0.0, -1.0), (on.last(), length, 1.0)];
            for (last, end, toward) in ends {
                let Some((s, from)) = last else { continue };
                let left = (end - s) * toward;
                if left < 30.0 {
                    continue;
                }
                let span = left.max(USUAL_SPAN_M);
                let way = (place(line, end) - from.at).normalize_or(DVec2::X);
                spans.push((from.clone(), Pylon { at: from.at + way * span, ..from.clone() }, left / span));
            }
        }
        for (a, b, to) in &spans {
            if self.full() {
                return;
            }
            self.span(a, b, *to);
        }
        for (&(p, height, pole), way) in at.iter().zip(ways) {
            if self.mine(p) && !self.full() {
                let alone = Pylon { at: p, h: height.unwrap_or(if pole { 10.0 } else { 26.0 }), across: DVec2::X, cables: 3, pole };
                self.pylon(&way.unwrap_or(alone));
            }
        }
    }
}

/// A pylon or a pole: where its arms reach, right of its line, and the cables it carries.
#[derive(Debug, Clone, PartialEq)]
struct Pylon {
    at: DVec2,
    h: f64,
    across: DVec2,
    cables: usize,
    pole: bool,
}

impl Pylon {
    fn insulator(&self) -> f64 {
        if self.pole { 0.0 } else { 0.06 * self.h }
    }

    /// Its wires: metres across, and up.
    fn wires(&self) -> Vec<[f64; 2]> {
        let h = self.h;
        if self.pole {
            return vec![[-0.9, h - 0.3], [0.0, h], [0.9, h - 0.3]];
        }
        let hang = self.insulator();
        let mut out = vec![[0.0, h]];
        if self.cables >= 6 {
            for (z, reach) in [(0.66, 0.17), (0.79, 0.22), (0.92, 0.15)] {
                out.extend([[-reach * h, z * h - hang], [reach * h, z * h - hang]]);
            }
        } else {
            out.extend([[-0.24 * h, 0.84 * h - hang], [0.0, 0.84 * h - hang], [0.24 * h, 0.84 * h - hang]]);
        }
        out
    }
}

/// How far along `line` the place nearest `p` is, and how far off it.
fn along(line: &[DVec2], p: DVec2) -> Option<(f64, f64)> {
    let mut run = 0.0;
    let mut best: Option<(f64, f64)> = None;
    for w in line.windows(2) {
        let d = w[1] - w[0];
        let t = ((p - w[0]).dot(d) / d.length_squared().max(1e-9)).clamp(0.0, 1.0);
        let away = p.distance(w[0] + d * t);
        if best.is_none_or(|b| away < b.1) {
            best = Some((run + t * d.length(), away));
        }
        run += d.length();
    }
    best
}

/// The place `s` metres along `line` (its ends past them).
fn place(line: &[DVec2], mut s: f64) -> DVec2 {
    s = s.max(0.0);
    for w in line.windows(2) {
        let long = w[0].distance(w[1]);
        if s <= long {
            return w[0].lerp(w[1], s / long.max(1e-9));
        }
        s -= long;
    }
    line.last().copied().unwrap_or_default()
}

fn circle(at: DVec2, r: f64, n: usize) -> Vec<DVec2> {
    (0..n).map(|k| at + DVec2::from_angle(TAU * k as f64 / n as f64) * r).collect()
}

/// A feature's middle and radius: a point's (0), a polygon's as a circle of its area; none for a
/// polygon that is not about round.
fn round(f: &Feature<'_>, k: f64) -> Option<(DVec2, f64)> {
    let at = |(x, y): (f64, f64)| DVec2::new(x * k, -y * k);
    if f.kind == GeomType::Point {
        return f.points().next().map(|p| (at(p), 0.0));
    }
    let rings = f.rings();
    let ring: Vec<DVec2> = rings.first()?.iter().copied().map(at).collect();
    let (min, max) = ring.iter().fold((DVec2::INFINITY, DVec2::NEG_INFINITY), |(a, b), p| (a.min(*p), b.max(*p)));
    let area = (0..ring.len()).map(|i| ring[i].perp_dot(ring[(i + 1) % ring.len()])).sum::<f64>().abs() / 2.0;
    let (r, size) = ((area / std::f64::consts::PI).sqrt(), max - min);
    (r > 0.5 && size.max_element() < 2.5 * r && size.min_element() > 1.6 * r).then_some((0.5 * (min + max), r))
}

/// `[lon, lat]` in `tile`: tiles east and north of its north-west corner.
fn place_in(tile: TileIndex, lon_lat: [f64; 2]) -> DVec2 {
    let n = f64::from(1u32 << tile.z.min(30));
    let [x, y] = lng_lat_to_world(lon_lat);
    DVec2::new(x / 512.0 * n - f64::from(tile.x), f64::from(tile.y) - (512.0 - y) / 512.0 * n)
}

/// The landmarks of Overture's `base` tile `tile`, and the launch pads there.
pub fn landmarks(tile: TileIndex, bytes: &[u8]) -> Objects {
    let mut b = Builder::new(tile);
    let listed = obstacles::in_tile(bytes, b.size_m);
    let mut pylons = Vec::new();
    let mut lines = Vec::new();
    // (where, how high, its hub, its rotor, whether at sea; where, how high, whether a phone mast, on a roof)
    let mut turbines = Vec::new();
    let mut masts = Vec::new();
    for layer in mvt::layers_named(bytes, &["infrastructure"]) {
        let k = b.size_m / layer.extent;
        for f in layer.features() {
            let Some(class) = f.text("class") else { continue };
            if !matches!(
                class,
                "generator" | "power_tower" | "power_pole" | "utility_pole" | "power_line" | "minor_line" | "storage_tank" | "silo" | "gasometer" | "water_tower" | "communication_tower" | "mobile_phone_tower"
            ) {
                continue;
            }
            let tags: Value = f.text("source_tags").and_then(|t| serde_json::from_str(t).ok()).unwrap_or_default();
            let tag = |k: &str| tags[k].as_str().unwrap_or_default();
            if matches!(tag("location"), "underground" | "indoor") || tag("level").starts_with('-') || tag("layer").starts_with('-') || b.full() {
                continue;
            }
            let tall = |least: f64, usual: f64| metres(tag("height")).or(f.num("height")).filter(|h| (least..=700.0).contains(h)).unwrap_or(usual);
            if matches!(class, "power_line" | "minor_line") {
                let number = |s: &str| s.split(';').filter_map(|v| v.trim().parse::<f64>().ok()).fold(0.0, f64::max);
                for line in f.lines() {
                    let line: Vec<DVec2> = line.into_iter().map(|(x, y)| DVec2::new(x * k, -y * k)).collect();
                    lines.push((line, number(tag("cables")) as usize, number(tag("voltage"))));
                }
                continue;
            }
            let Some((at, r)) = round(&f, k) else { continue };
            if matches!(class, "power_tower" | "power_pole" | "utility_pole") {
                // (those a little outside too: the wires go on to them)
                let pole = class != "power_tower";
                pylons.push((at, metres(tag("height")).filter(|h| (4.0..=350.0).contains(h)), pole));
                continue;
            }
            // (what the list has may stand in the tile beside: these are told apart below)
            match class {
                "generator" if tag("generator:source") == "wind" => {
                    let rotor = metres(tag("rotor:diameter")).filter(|d| (1.0..=300.0).contains(d));
                    let top = metres(tag("height")).filter(|h| (5.0..=400.0).contains(h));
                    let sea = tags.as_object().is_some_and(|t| t.keys().any(|k| k.starts_with("seamark:"))) || tag("offshore") == "yes";
                    turbines.push((at, top, metres(tag("height:hub")), rotor, sea));
                    continue;
                }
                "communication_tower" | "mobile_phone_tower" => {
                    let phone = class == "mobile_phone_tower";
                    // (one on a roof is part of its building)
                    let roof = tag("antenna:mount") == "roof" || tag("location").contains("roof");
                    masts.push((at, if phone { tall(6.0, 30.0) } else { tall(10.0, 60.0) }, phone, roof));
                    continue;
                }
                _ => {}
            }
            if !b.mine(at) {
                continue;
            }
            match class {
                // (grown a little: over the plain building the same outline is drawn as elsewhere)
                "storage_tank" | "gasometer" => {
                    let r = if r > 0.0 { 1.02 * r + 0.5 } else { 6.0 };
                    b.tank(at, r, tall(2.0, (0.9 * r).clamp(7.0, 18.0)));
                }
                "silo" => {
                    let r = if r > 0.0 { 1.02 * r + 0.5 } else { 3.0 };
                    b.tank(at, r, tall(4.0, (4.0 * r).clamp(9.0, 35.0)));
                }
                "water_tower" => b.water_tower(at, tall(8.0, 35.0)),
                _ => {}
            }
        }
    }
    // Sweden's tall ones as they are listed, and those the map lacks
    let places: Vec<DVec2> = turbines.iter().map(|t| t.0).collect();
    let pairs = obstacles::pair(&places, &listed, Kind::Turbine, TURBINE_M);
    let more = obstacles::unmapped(&listed, Kind::Turbine, &pairs).into_iter().map(|o| ((o.at, None, None, None, false), Some(o)));
    for ((at, top, hub, rotor, sea), o) in turbines.into_iter().zip(pairs.iter().map(|l| l.map(|l| &listed[l]))).chain(more) {
        if !b.mine(at) || b.full() {
            continue;
        }
        let top = o.map(|o| o.height).or(top);
        let (hub, rotor) = o.and_then(|o| o.hub_and_rotor).map_or((hub, rotor), |[hub, rotor]| (Some(hub), Some(rotor)));
        let hub = hub.or(top.zip(rotor).map(|(t, r)| t - 0.5 * r)).filter(|h| *h > 3.0);
        // (its tip is well over the ground: a usual one's proportions from what is known)
        let hub = hub.or(top.map(|t| 0.64 * t)).or(rotor.map(|r| 0.95 * r)).unwrap_or(80.0);
        b.turbine(at, hub, rotor.unwrap_or(1.05 * hub).min(1.8 * hub), sea, o.map_or(Lit::Unknown, |o| o.lit));
    }
    let places: Vec<DVec2> = masts.iter().map(|m| m.0).collect();
    let pairs = obstacles::pair(&places, &listed, Kind::Mast, OTHER_M);
    let more = obstacles::unmapped(&listed, Kind::Mast, &pairs).into_iter().map(|o| ((o.at, o.height, false, false), Some(o)));
    for ((at, h, phone, roof), o) in masts.into_iter().zip(pairs.iter().map(|l| l.map(|l| &listed[l]))).chain(more) {
        if !b.mine(at) || b.full() {
            continue;
        }
        let lit = o.map_or(Lit::Unknown, |o| o.lit);
        match o {
            Some(o) if roof => b.obstruction(at, o.height, o.height + 1.0, lit),
            None if roof => {}
            // (a phone mast as high as those listed is a lattice too)
            Some(o) => b.mast(at, o.height, lit),
            None if phone => b.phone_mast(at, h, lit),
            None => b.mast(at, h, lit),
        }
    }
    for o in listed.iter().filter(|o| o.kind == Kind::Other) {
        if b.mine(o.at) {
            b.obstruction(o.at, o.height, o.height + 1.0, o.lit);
        }
    }
    b.power(&pylons, &lines);
    for pad in launch_pads::PADS {
        let at = place_in(tile, pad.at) * b.size_m;
        if b.mine(at) && !pad.sails() {
            pad.build(&mut b, at);
        }
    }
    b.finish()
}

/// A sea mark's or its light's colour.
fn colour_of(name: &str) -> Option<[u8; 3]> {
    Some(match name.trim() {
        "red" => RED,
        "green" => GREEN,
        "yellow" | "amber" => YELLOW,
        "black" => BLACK,
        "white" => WHITE,
        "orange" => [236, 110, 24],
        _ => return None,
    })
}

/// The chimneys, lighthouses, sea marks and level crossings of an Overpass answer
/// (`backend::landmarks::query`), those in `tile`. None for what is not one.
pub fn marks(tile: TileIndex, json_bytes: &[u8]) -> Option<Objects> {
    let json: Value = serde_json::from_slice(json_bytes).ok()?;
    let mut b = Builder::new(tile);
    let place = |lon_lat| place_in(tile, lon_lat);
    let elements = json["elements"].as_array()?;
    let mut chimneys = Vec::new();
    for e in elements {
        let [south, north, west, east] = ["minlat", "maxlat", "minlon", "maxlon"].map(|k| e["bounds"][k].as_f64());
        let middle = |a: Option<f64>, b: Option<f64>| Some(0.5 * (a? + b?));
        let (Some(lat), Some(lon)) = (e["lat"].as_f64().or(middle(south, north)), e["lon"].as_f64().or(middle(west, east))) else { continue };
        let at = place([lon, lat]) * b.size_m;
        if !b.mine(at) || b.full() {
            continue;
        }
        let tag = |k: &str| e["tags"][k].as_str().unwrap_or_default();
        let kind = tag("seamark:type");
        // (a sector light's first is as good as any)
        let lit = [tag("seamark:light:colour"), tag("seamark:light:1:colour")].into_iter().find_map(|c| colour_of(c.split(';').next()?));
        let height = metres(tag("height"));
        if tag("man_made") == "chimney" {
            // (one that starts up in the air is a flue of the building under it, drawn with it)
            if !tag("min_height").is_empty() {
                continue;
            }
            let mapped = south.zip(north).map(|(s, n)| (n - s) * 111_320.0).filter(|d| *d > 0.0);
            chimneys.push((at, height.filter(|h| *h >= 5.0), metres(tag("diameter")).or(mapped)));
        } else if tag("man_made") == "lighthouse" || kind == "light_major" {
            b.lighthouse(at, height.filter(|h| *h >= 5.0).unwrap_or(18.0), lit.unwrap_or(WHITE));
        } else if let Some(what) = kind.strip_prefix("buoy_").or(kind.strip_prefix("beacon_")) {
            let of = |k: &str| tag(&format!("seamark:{kind}:{k}"));
            let mut colours: Vec<[u8; 3]> = of("colour").split(';').filter_map(colour_of).collect();
            if colours.is_empty() {
                colours.push(match (what, of("category")) {
                    ("lateral", c) if c.contains("starboard") => GREEN,
                    ("lateral", _) => RED,
                    _ => YELLOW,
                });
            }
            b.sea_mark(at, kind.starts_with("beacon_"), matches!(of("shape"), "spar" | "pillar" | "stake" | "pole"), &colours, lit);
        } else if kind == "light_minor" {
            let c = lit.unwrap_or(WHITE);
            b.sea_mark(at, true, true, &[if c == YELLOW { WHITE } else { c }, WHITE], lit);
        }
    }
    let size = b.size_m;
    let listed = obstacles::in_answer(&json, size);
    let places: Vec<DVec2> = chimneys.iter().map(|c| c.0).collect();
    let pairs = obstacles::pair(&places, &listed, Kind::Chimney, OTHER_M);
    for ((at, height, wide), o) in chimneys.into_iter().zip(pairs.iter().map(|l| l.map(|l| &listed[l]))) {
        let h = o.map(|o| o.height).or(height).unwrap_or(40.0);
        let r = wide.map_or((0.03 * h).clamp(0.6, 5.0), |d| (0.5 * d).clamp(0.3, 15.0));
        b.chimney(at, h, r, o.map_or(Lit::Unknown, |o| o.lit));
    }
    // (nearly every one is mapped, some as a building, which is drawn with the others: only its light)
    for o in obstacles::unmapped(&listed, Kind::Chimney, &pairs) {
        if b.mine(o.at) {
            b.obstruction(o.at, o.height, o.height + 1.0, o.lit);
        }
    }
    let lifts: Vec<&Value> = elements.iter().filter(|e| e["tags"]["aerialway"].is_string()).collect();
    let point = |p: &Value| Some(place([p["lon"].as_f64()?, p["lat"].as_f64()?]) * size);
    let pylons: Vec<DVec2> = lifts.iter().filter_map(|e| point(e)).collect();
    for e in &lifts {
        let line: Vec<DVec2> = e["geometry"].as_array().into_iter().flatten().filter_map(point).collect();
        if line.len() > 1 {
            b.lift(e["tags"]["aerialway"].as_str().unwrap_or_default(), &line, &pylons);
        }
    }
    b.out.pistes = crate::pistes::any(json_bytes);
    b.out.crossings = crossings::build(&mut b, elements, |p| place(p) * size);
    Some(b.finish())
}

/// The walls, fences and street furniture of Streets GL's tile `tile`.
pub fn details(tile: TileIndex, bytes: &[u8]) -> Objects {
    let mut b = Builder::new(tile);
    for layer in mvt::layers_named(bytes, &["barriers", "point"]) {
        let k = b.size_m / layer.extent;
        for f in layer.features() {
            // (a hedge is a wall of that type)
            let Some(kind) = f.text("wallType").filter(|t| *t == "hedge").or(f.text("type")) else { continue };
            if b.full() {
                break;
            }
            let at = |(x, y): (f64, f64)| DVec2::new(x * k, -y * k);
            if layer.name == "barriers" {
                for line in f.lines() {
                    for w in line.windows(2) {
                        let (p, q) = (at(w[0]), at(w[1]));
                        if b.mine(0.5 * (p + q)) {
                            b.barrier(kind, p, q, f.num("height"));
                        }
                    }
                }
                continue;
            }
            for p in f.points().map(at) {
                if b.mine(p) {
                    b.furniture(kind, p, f.num("direction"));
                }
            }
        }
    }
    b.finish()
}

impl Builder {
    fn barrier(&mut self, kind: &str, p: DVec2, q: DVec2, height: Option<f64>) {
        let high = |usual: f64| height.filter(|h| (0.3..=12.0).contains(h)).unwrap_or(usual);
        match kind {
            "fence" => {
                let (h, long) = (high(1.4), p.distance(q));
                let posts = (long / 3.0).ceil().clamp(1.0, 400.0) as usize;
                let mut from = p;
                for i in 1..=posts {
                    let to = p.lerp(q, i as f64 / posts as f64);
                    self.strut(from.extend(0.0), from.extend(h), 0.09, GALVANISED, from);
                    for z in [0.35 * h, 0.95 * h] {
                        self.hang(from.extend(z), to.extend(z), 0.05, GALVANISED, [from, to], [0.0, 1.0]);
                    }
                    from = to;
                }
            }
            "hedge" => self.mesh.tube(p.extend(0.0), q.extend(0.0), 0.8, high(1.5), 0.0, [true; 2], paint([62, 84, 44])),
            "wall" => self.mesh.tube(p.extend(0.0), q.extend(0.0), 0.3, high(1.7), 0.0, [true; 2], paint([138, 132, 122])),
            _ => {}
        }
        self.stand(None);
    }

    fn furniture(&mut self, kind: &str, at: DVec2, direction: Option<f64>) {
        // (the way it faces, clockwise from the north)
        let ahead = DVec2::from_angle(direction.map_or(TAU * seed(at), |d| (90.0 - d).to_radians()));
        let side = ahead.perp();
        let m = &mut self.mesh;
        let (wood, steel, concrete) = (paint(WOOD), Material::new(STEEL, 0), Material::new(CONCRETE, 0));
        match kind {
            "bench" => {
                m.cuboid(at, side, [0.85, 0.24], 0.4, 0.47, true, wood);
                m.cuboid(at - ahead * 0.24, side, [0.85, 0.03], 0.55, 0.9, true, wood);
                for s in [-0.65, 0.65] {
                    m.cuboid(at + side * s, side, [0.04, 0.22], 0.0, 0.4, false, steel);
                }
            }
            "picnicTable" => {
                m.cuboid(at, side, [0.95, 0.38], 0.7, 0.76, true, wood);
                for s in [-0.72, 0.72] {
                    m.cuboid(at + ahead * s, side, [0.95, 0.14], 0.42, 0.47, true, wood);
                }
                m.cuboid(at, ahead, [0.7, 0.05], 0.3, 0.7, true, wood);
            }
            "statue" | "sculpture" => {
                m.cuboid(at, ahead, [0.8, 0.8], 0.0, 1.5, false, concrete);
                m.prism(at, 0.42, 0.3, 1.5, 2.9, 10, true, [0.0; 2], paint([74, 92, 80]));
                m.prism(at, 0.17, 0.15, 2.9, 3.25, 8, true, [0.0; 2], paint([74, 92, 80]));
            }
            "adColumn" => {
                m.prism(at, 0.7, 0.7, 0.0, 3.0, 16, true, [0.0; 2], paint([190, 184, 170]));
                m.prism(at, 0.85, 0.2, 3.0, 3.5, 16, true, [0.0; 2], paint([44, 70, 56]));
            }
            "memorial" => m.cuboid(at, side, [0.6, 0.18], 0.0, 1.5, true, paint([112, 110, 108])),
            "fountain" => {
                m.prism(at, 3.0, 3.0, 0.0, 0.55, 24, true, [0.0; 2], concrete);
                m.prism(at, 2.7, 2.7, 0.5, 0.58, 24, true, [0.0; 2], paint([70, 112, 132]));
                m.prism(at, 0.4, 0.25, 0.5, 1.8, 12, true, [0.0; 2], concrete);
            }
            // (which flag is not in the tile: a plain pennant)
            "flagpole" => {
                m.prism(at, 0.07, 0.04, 0.0, 9.0, 8, true, [0.0; 2], paint(WHITE));
                m.cuboid(at + side * 0.75, side, [0.7, 0.02], 7.9, 8.8, true, paint([40, 84, 140]));
            }
            "fireHydrant" => m.prism(at, 0.16, 0.13, 0.0, 0.85, 8, true, [0.0; 2], paint(RED)),
            "busStop" => {
                m.prism(at, 0.05, 0.05, 0.0, 2.7, 6, true, [0.0; 2], steel);
                m.cuboid(at, side, [0.28, 0.03], 2.05, 2.65, true, paint(YELLOW));
            }
            _ => {}
        }
        self.stand(Some(at));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TILE: TileIndex = TileIndex { x: 4384, y: 2553, z: LANDMARKS_ZOOM };

    fn sane(o: &Objects) {
        assert_eq!(o.feet.len(), o.vertices.len());
        assert!(o.indices.iter().all(|i| (*i as usize) < o.vertices.len()));
        assert!(o.vertices.iter().all(|v| v.position.iter().chain(&v.normal).all(|c| c.is_finite())));
        assert!(o.struts.iter().all(|s| s.a.iter().chain(&s.b).all(|c| c.is_finite())));
    }

    /// A line over three pylons: wires from each to the next, sagging, and on to the tile's edge;
    /// the pylons stand across it.
    #[test]
    fn wires_hang_between_the_pylons_of_a_line() {
        let mut b = Builder::new(TILE);
        let size = b.size_m;
        let y = -1000.0;
        // (the last pylon 100 m from the tile's edge; the middle one 5 m off the simplified line)
        let at = [(DVec2::new(size - 700.0, y), None, false), (DVec2::new(size - 400.0, y + 5.0), Some(50.0), false), (DVec2::new(size - 100.0, y), None, false)];
        let line = vec![DVec2::new(size - 700.0, y), DVec2::new(size + 20.0, y)];
        b.power(&at, &[(line, 3, 130_000.0)]);
        let o = b.finish();
        sane(&o);
        let wires: Vec<&Strut> = o.struts.iter().filter(|s| s.width_m == WIRE_M as f32).collect();
        // four wires, ten pieces each: two spans whole and the third as far as the edge
        assert!((80..120).contains(&wires.len()) && wires.len().is_multiple_of(4), "{}", wires.len());
        let lowest = wires.iter().map(|s| s.b[2]).fold(f32::MAX, f32::min);
        assert!((10.0..28.0).contains(&lowest), "{lowest}");
        // (the pylon's arms reach north and south of an east-west line)
        let reach = o.struts.iter().map(|s| (f64::from(s.a[1]) * size + y).abs()).fold(0.0, f64::max);
        assert!((10.0..20.0).contains(&reach), "{reach}");
        // the mapped height is kept
        assert!(o.struts.iter().any(|s| (s.b[2] - 50.0).abs() < 1e-3));
    }

    #[test]
    fn marks_are_made_from_an_overpass_answer() {
        let json = r#"{"elements": [
            {"type": "node", "id": 1, "lat": 55.6, "lon": 12.9, "tags": {"seamark:type": "buoy_lateral", "seamark:buoy_lateral:colour": "red", "seamark:buoy_lateral:shape": "spar", "seamark:light:colour": "red", "seamark:light:period": "3"}},
            {"type": "way", "id": 2, "bounds": {"minlat": 55.61, "minlon": 12.95, "maxlat": 55.6101, "maxlon": 12.9502}, "tags": {"man_made": "chimney", "height": "100"}},
            {"type": "node", "id": 3, "lat": 10.0, "lon": 12.95, "tags": {"man_made": "chimney"}},
            {"type": "node", "id": 5, "lat": 55.6, "lon": 12.93, "tags": {"man_made": "chimney", "height": "157", "min_height": "45"}},
            {"type": "node", "id": 4, "lat": 55.6, "lon": 12.92, "tags": {"seamark:type": "wreck"}}]}"#;
        let [x, y] = lng_lat_to_world([12.9, 55.6]).map(|v| v / 512.0 * 1024.0);
        let tile = TileIndex { x: x as u32, y: (1024.0 - y) as u32, z: MARKS_ZOOM };
        let o = marks(tile, json.as_bytes()).expect("an answer");
        sane(&o);
        // the buoy's light and the chimney's; the one far away, the flue and the wreck are not
        assert_eq!(o.lights.iter().map(|l| l.colour).collect::<Vec<_>>(), [RED, RED_LIGHT]);
        assert!((o.vertices.iter().map(|v| v.position[2]).fold(0.0, f32::max) - 100.0).abs() < 0.01);
        let [u, v] = o.lights[0].at.map(f64::from);
        assert!((u - x.fract()).abs() < 1e-5 && (v - (1024.0 - y).fract()).abs() < 1e-5, "{u} {v}");
        assert!(marks(tile, b"<html>busy</html>").is_none());
    }

    #[test]
    fn furniture_and_barriers_stand_on_the_ground() {
        let mut b = Builder::new(TILE);
        let p = DVec2::new(100.0, -100.0);
        for kind in ["bench", "picnicTable", "statue", "adColumn", "fireHydrant", "busStop", "memorial", "fountain", "flagpole", "roundabout"] {
            b.furniture(kind, p, Some(90.0));
        }
        for kind in ["wall", "fence", "hedge", "ditch"] {
            b.barrier(kind, p, p + DVec2::new(9.0, 0.0), None);
        }
        b.turbine(p, 80.0, 90.0, true, Lit::Unknown);
        b.turbine_head(&Turbine { at: p, hub: 80.0, rotor: 90.0 }, 1.0, 5.0);
        b.tank(p, 10.0, 12.0);
        b.water_tower(p, 35.0);
        b.mast(p, 100.0, Lit::Unknown);
        b.phone_mast(p, 30.0, Lit::Unknown);
        b.lighthouse(p, 20.0, WHITE);
        let o = b.finish();
        sane(&o);
        assert!(o.vertices.iter().all(|v| (-1.0..130.0).contains(&v.position[2])));
        // (the turbine's, the mast's and the lighthouse's)
        assert_eq!(o.lights.len(), 3);
    }

    #[test]
    fn a_turbine_faces_the_wind_and_turns_clockwise() {
        let t = Turbine { at: DVec2::new(100.0, -100.0), hub: 80.0, rotor: 90.0 };
        let size = metres_per_unit(TILE);
        // the middle of the blades' roots and tips (after the head's own vertices), from the tower
        let blades = |wind, gone| {
            let o = turned(TILE, &[t], wind, gone);
            sane(&o);
            let all: Vec<DVec3> = o.vertices.iter().map(|v| DVec3::new(f64::from(v.position[0]) * size - 100.0, 100.0 - f64::from(v.position[1]) * size, f64::from(v.position[2]) - 80.0)).collect();
            all[all.len() - 24..].to_vec()
        };
        let middle = |b: &[DVec3]| b.iter().sum::<DVec3>() / b.len() as f64;
        // from the west: the rotor west of the tower; from the north: north of it
        assert!(middle(&blades([10.0, 0.0], 0.0)).x < -3.0);
        assert!(middle(&blades([0.0, -10.0], 0.0)).y > 3.0);
        // a quarter round, seen from the west (north to the left): what was up points right, to the south
        let quarter = TAU / 4.0 * 45.0;
        let (a, b) = (blades([10.0, 0.0], 0.0), blades([10.0, 0.0], quarter));
        assert!(a.iter().zip(&b).all(|(p, q)| (q.y + p.z).abs() < 1.5 && (q.z - p.y).abs() < 1.5), "{a:?} {b:?}");
        assert_eq!([0.0, 2.9, 26.0].map(tip_mps), [0.0; 3]);
        assert!(tip_mps(5.0) < tip_mps(10.0) && tip_mps(20.0) == 80.0);
    }

    #[test]
    fn a_ski_lift_has_its_towers_its_ropes_and_its_chairs() {
        let tile = TileIndex::new(549, 276, MARKS_ZOOM);
        let node = |lat: f64| serde_json::json!({"type": "node", "lat": lat, "lon": 13.08, "tags": {"aerialway": "pylon"}});
        let lift = |kind: &str| {
            let way = serde_json::json!({"type": "way", "tags": {"aerialway": kind}, "geometry": [{"lat": 63.400, "lon": 13.08}, {"lat": 63.409, "lon": 13.08}]});
            marks(tile, serde_json::json!({"elements": [way, node(63.403), node(63.406)]}).to_string().as_bytes()).unwrap()
        };
        let chairs = lift("chair_lift");
        sane(&chairs);
        // just under 1000 m: two towers and an end each way (a mast and an arm), two ropes in four pieces over
        // three spans, a chair every 25 m on both (a hanger and a seat)
        assert_eq!(chairs.struts.len(), 4 * 2 + 3 * 2 * 4 + 40 * 2 * 2);
        assert_eq!(lift("t-bar").struts.len(), 4 * 2 + 3 * 2 * 4 + 50 * 2);
    }

    /// A list's `rows` round the middle of [`TILE`]: how far east of it (metres), kind, light, height, hub and
    /// rotor.
    fn listed(rows: &[[f64; 6]]) -> Vec<u8> {
        let n = f64::from(1u32 << TILE.z);
        let lat = (std::f64::consts::PI * (1.0 - 2.0 * (f64::from(TILE.y) + 0.5) / n)).sinh().atan().to_degrees();
        let lon = |east: f64| (f64::from(TILE.x) + 0.5 + east / metres_per_unit(TILE)) / n * 360.0 - 180.0;
        serde_json::to_vec(&rows.iter().map(|&[east, rest @ ..]| [lon(east), lat, rest[0], rest[1], rest[2], rest[3], rest[4]]).collect::<Vec<_>>()).unwrap()
    }

    #[test]
    fn listed_obstacles_stand_in_the_one_tile_they_are_in() {
        let size = metres_per_unit(TILE);
        let edge = 0.5 * size + 20.0;
        let list = listed(&[
            [0.0, 0.0, 3.0, 200.0, 125.0, 150.0],
            [500.0, 0.0, 4.0, 150.0, 0.0, 0.0],
            [900.0, 1.0, 1.0, 335.0, 0.0, 0.0],
            [-900.0, 3.0, 2.0, 107.0, 0.0, 0.0],
            [edge, 1.0, 1.0, 300.0, 0.0, 0.0],
            [100.0, 2.0, 1.0, 140.0, 0.0, 0.0],
        ]);
        // (nothing mapped here)
        let tile = obstacles::with_obstacles(TILE, None, &list).expect("obstacles");
        assert_eq!(obstacles::in_tile(&tile, size).len(), 5, "the one over the edge too, the chimney not");
        let o = landmarks(TILE, &tile);
        sane(&o);
        assert_eq!(o.turbines.iter().map(|t| (t.hub, t.rotor)).collect::<Vec<_>>()[0], (125.0, 150.0));
        assert!((o.turbines[1].hub - 96.0).abs() < 1e-9 && o.turbines.len() == 2);
        assert!((o.turbines[0].at - DVec2::new(0.5, -0.5) * size).length() < 2.0);
        let lights: Vec<_> = o.lights.iter().map(|l| (l.colour, l.steady, l.shows)).collect();
        let night = Shows::Night;
        assert_eq!(lights, [(WHITE_LIGHT, false, Shows::Always), (WHITE_LIGHT, false, Shows::Day), (RED_LIGHT, true, night), (RED_LIGHT, true, night), (RED_LIGHT, false, night)]);
        let top = |o: &Objects| o.struts.iter().map(|s| s.b[2]).fold(0.0, f32::max);
        assert!((top(&o) - 335.0).abs() < 0.1);
        // the tile beside draws the one over the edge, and no other
        let beside = TileIndex { x: TILE.x + 1, ..TILE };
        let o = landmarks(beside, &obstacles::with_obstacles(beside, None, &list).unwrap());
        assert_eq!((o.turbines.len(), o.lights.len(), top(&o)), (0, 1, 300.0));
        // one far off keeps its bytes
        assert_eq!(obstacles::with_obstacles(TileIndex { x: 1, ..TILE }, Some(vec![7]), &list), Some(vec![7]));
    }

    #[test]
    fn what_is_mapped_is_paired_with_the_nearest_listed_once() {
        let o = |x: f64, kind| obstacles::Obstacle { at: DVec2::new(x, 0.0), kind, lit: Lit::Red, height: 100.0, hub_and_rotor: None };
        let listed = [o(0.0, Kind::Turbine), o(80.0, Kind::Turbine), o(5.0, Kind::Mast), o(500.0, Kind::Turbine)];
        // both mapped ones are nearest the first listed: the nearer has it, the other the next
        let mapped = [DVec2::new(30.0, 0.0), DVec2::new(10.0, 0.0), DVec2::new(350.0, 0.0)];
        let pairs = obstacles::pair(&mapped, &listed, Kind::Turbine, TURBINE_M);
        assert_eq!(pairs, [Some(1), Some(0), None]);
        assert_eq!(obstacles::unmapped(&listed, Kind::Turbine, &pairs), [&listed[3]]);
    }

    #[test]
    fn a_mapped_chimney_takes_its_listed_height_and_light() {
        let tile = TileIndex { x: 548, y: 320, z: MARKS_ZOOM };
        let answer = br#"{"elements": [{"type": "node", "lat": 55.6, "lon": 12.93, "tags": {"man_made": "chimney"}}]}"#;
        // the mapped one, and one that is mapped as a building
        let list = b"[[12.9302,55.6,2,1,130,0,0],[12.95,55.61,2,4,120,0,0],[12.93,55.6,1,1,300,0,0]]";
        let o = marks(tile, &obstacles::with_chimneys(tile, answer.to_vec(), list)).expect("an answer");
        sane(&o);
        assert!((o.vertices.iter().map(|v| v.position[2]).fold(0.0, f32::max) - 130.0).abs() < 0.01);
        assert_eq!(o.lights.iter().map(|l| (l.height_m, l.steady)).collect::<Vec<_>>(), [(131.0, true), (121.0, false), (121.0, true)]);
        assert_eq!(obstacles::with_chimneys(tile, answer.to_vec(), b"[]"), answer);
    }
}
