//! The realistic map's airport models: the terminals, hangars, multi-storey car parks, control
//! towers, floodlight masts and jet bridges of the airports near the view, made from their
//! OpenStreetMap bundles (`rustradar_core::airport_osm`) by rules, the same at every airport (no
//! airport is modelled by hand). The map's `airport_models` layer draws them in
//! `airport_model.wgsl` and has the realistic buildings' shader leave out the tile buildings they
//! stand in for ([`ReplaceMask`]).
//!
//! **What each is made of** (metres; [`Material`] tells the shader how to draw each face):
//! - **Terminals and concourses** (`aeroway=terminal`): their outline (with its courtyards)
//!   extruded to their height, walls of curtain-wall glazing ([`GLASS`]: mullions, a spandrel at
//!   each floor, a solid parapet over the roof, the lit hall behind the glass at night), a flat
//!   roof [`PARAPET_M`] under the walls' top (the parapet's inner face shows over it), with plant
//!   on it ([`plant`]: boxes of air handlers on a grid along the building, a few plant rooms).
//!   Height: `height`, else `building:levels` × [`TERMINAL_STOREY_M`] + a parapet, else a pier's
//!   ([`PIER_HEIGHT_M`]) or a main hall's ([`HALL_HEIGHT_M`]) by how wide the building is.
//! - **Hangars**: a near-rectangular one a box with a barrel roof spanning its short side (rising
//!   [`ARCH_RISE`] of the span), others a flat-roofed box; clad in ribbed metal with a band of
//!   clerestory windows, a big door ([`DOOR`]) on the side facing the apron (the side whose
//!   outside lies most on an apron or by a stand, weighted by its length). Height: `height`, else
//!   `0.18·√area` within [`HANGAR_HEIGHT_M`].
//! - **Multi-storey car parks**: open decks [`DECK_STOREY_M`] apart behind slab edges, a parapet,
//!   cars parked in rows on the roof deck and lamp posts lighting it at night.
//! - **Control towers**: a concrete shaft flaring at its foot, an equipment level and the cab of
//!   leaning glass with its roof and an antenna, a flashing red obstruction light on top and
//!   steady ones at the roof's edge; the shaft floodlit at night. Height: `height`, else by its
//!   footprint (within [`TOWER_HEIGHT_M`]).
//! - **Floodlight masts** (`apron_lights::masts`: mapped and generated, as the apron floodlights
//!   place them): a tapering pole and a lamp frame facing the way the lamps aim.
//! - **Jet bridges** ([`bridges`]): mapped ones from their line (the end nearer a terminal is the
//!   rotunda's), else made at each contact stand (a stand whose stop point is within
//!   [`bridges::CONTACT_M`] of a terminal, nose in): a rotunda on its column, a telescoping tunnel
//!   in three sections on a drive bogie sloping down to a cab with its dark bellows at the
//!   aircraft's forward left door.
//!
//! **Standing in for the tile buildings**: the map's tiles hold the same buildings (OpenStreetMap
//! as Streets GL and OpenFreeMap serve it), so the buildings the models stand in for are left out
//! where they stand: [`ReplaceMask`] is a raster of their footprints, grown by [`MASK_GROW_M`] so a
//! tile building's walls on the same outline fall in it, which the buildings' shader samples and
//! discards in.

pub mod bridges;
mod buildings;
pub mod mesh;

use bytemuck::{Pod, Zeroable};
use glam::DVec2;
use rustradar_core::model::{AirportFeature, AirportFeatureKind as Kind};

use crate::apron_lights::{self, Local, Ring, area_of, origin};
pub use buildings::{oriented_box, principal_axis};
use mesh::Mesh;

/// A vertex of the models: its place (metres east and north of [`AirportModels::origin`] and up
/// from the ground), its normal, its surface's own coordinates (metres: a wall's along it and up
/// from its foot, a roof's east and north), the face's [`extent`](Self::extent) (a wall's height
/// and a storey's, as its material reads them), its [`Material`] (kind, seed, flags) and a tint
/// (sRGB). 48 bytes.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct ModelVertex {
    pub position: [f32; 3],
    pub normal: [f32; 3],
    pub uv: [f32; 2],
    pub extent: [f32; 2],
    pub material: [u8; 4],
    pub tint: [u8; 4],
}

/// What a face is drawn as (`airport_model.wgsl`'s `MAT_*`, its first byte).
pub const GLASS: u8 = 1;
/// Plain metal cladding (a terminal's service walls, a bridge's rotunda).
pub const CLADDING: u8 = 2;
/// A flat roof's membrane.
pub const ROOF: u8 = 3;
/// Rooftop plant: air handlers, plant rooms.
pub const PLANT: u8 = 4;
/// A hangar's ribbed metal walls, a band of clerestory windows high up.
pub const HANGAR_WALL: u8 = 5;
/// A hangar's door: tall leaves with a horizontal rib every few metres.
pub const DOOR: u8 = 6;
/// A hangar's metal roof, its seams along the slope.
pub const HANGAR_ROOF: u8 = 7;
/// Bare concrete (a tower's shaft, columns).
pub const CONCRETE: u8 = 8;
/// A control tower's cab glazing.
pub const CAB_GLASS: u8 = 9;
/// A jet bridge's tunnel and cab: painted metal with a band of windows along its sides.
pub const BRIDGE: u8 = 10;
/// Dark rubber and paint: a bridge's bellows, tyres, a roof's cap.
pub const DARK: u8 = 11;
/// Galvanised steel: poles, lamp frames, a bridge's legs, antennas.
pub const STEEL: u8 = 12;
/// A car park's façade: a slab edge at each deck over an opening.
pub const DECK: u8 = 13;
/// A car park's roof deck: asphalt with painted bays.
pub const DECK_TOP: u8 = 14;
/// A parked car's body (its colour the tint).
pub const CAR: u8 = 15;

/// [`ModelVertex::material`]'s third byte: a face floodlit at night (a tower's shaft).
pub const FLOODLIT: u8 = 1;
/// ...a car's cabin (its windows).
pub const CABIN: u8 = 2;

/// A face's material: its kind, a seed of its own (0 to 255) and its flags, and a tint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Material {
    pub kind: u8,
    pub seed: u8,
    pub flags: u8,
    pub tint: [u8; 4],
}

impl Material {
    pub fn new(kind: u8, seed: u8) -> Self {
        Material { kind, seed, flags: 0, tint: [255; 4] }
    }

    pub fn tinted(self, tint: [u8; 3]) -> Self {
        Material { tint: [tint[0], tint[1], tint[2], 255], ..self }
    }

    pub fn with(self, flags: u8) -> Self {
        Material { flags: self.flags | flags, ..self }
    }
}

/// A light of the models (drawn as a glow): an obstruction light, a car park's lamp.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ModelLight {
    /// `[lon, lat]`, and metres up.
    pub at: [f64; 2],
    pub height_m: f64,
    /// sRGB.
    pub colour: [u8; 3],
    /// The glow's radius, metres, and how bright.
    pub size_m: f64,
    pub intensity: f64,
    /// Flashing: its period, seconds, and the share of it it is on (`[0, 0]` steady).
    pub flash: [f64; 2],
    /// Lit by day too (an obstruction light on a tall tower), else only at night.
    pub always: bool,
}

/// A raster of the footprints the models stand in for over a square: each texel 255 where a
/// tile building is left out, 0 elsewhere; rows from the north, texels from the west, linear in
/// Web Mercator between its corners.
#[derive(Debug, Clone, PartialEq)]
pub struct ReplaceMask {
    /// `[lon, lat]` of its north-west and south-east corners.
    pub north_west: [f64; 2],
    pub south_east: [f64; 2],
    /// [`MASK_TEXELS`] a side.
    pub texels: Vec<u8>,
}

impl ReplaceMask {
    /// Whether the texel under `[lon, lat]` is left out (outside the square: no).
    pub fn covers(&self, [lon, lat]: [f64; 2]) -> bool {
        let [w, n] = self.north_west;
        let [e, s] = self.south_east;
        let (u, v) = ((lon - w) / (e - w), (n - lat) / (n - s));
        if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
            return false;
        }
        let side = MASK_TEXELS as f64;
        self.texels[(v * side) as usize * MASK_TEXELS as usize + (u * side) as usize] > 127
    }
}

/// The airports' models.
#[derive(Debug, Clone, Default)]
pub struct AirportModels {
    /// `[lon, lat]` the vertices are measured from.
    pub origin: [f64; 2],
    pub vertices: Vec<ModelVertex>,
    pub indices: Vec<u32>,
    pub lights: Vec<ModelLight>,
    /// At most [`MAX_MASKS`].
    pub masks: Vec<ReplaceMask>,
    /// How many of each were made (logs, tests): terminals, hangars, car parks, towers, masts,
    /// jet bridges mapped and made.
    pub counts: Counts,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub terminals: usize,
    pub hangars: usize,
    pub decks: usize,
    pub towers: usize,
    pub masts: usize,
    pub bridges_mapped: usize,
    pub bridges_made: usize,
}

impl AirportModels {
    /// `p` (a vertex's place) as `[lon, lat]`.
    pub fn lon_lat(&self, p: [f32; 2]) -> [f64; 2] {
        place_of(self.origin, p)
    }
}

/// The `[lon, lat]` of `p`, metres east and north of `origin`.
pub fn place_of(origin: [f64; 2], p: [f32; 2]) -> [f64; 2] {
    Local::new(origin).from(DVec2::new(f64::from(p[0]), f64::from(p[1])))
}

/// A terminal's storey, where its levels are not mapped.
pub const TERMINAL_STOREY_M: f64 = 5.0;
/// A terminal's storey at least and at most, from its mapped height and levels.
pub const STOREY_RANGE_M: [f64; 2] = [3.5, 7.0];
/// The walls stand this far over a flat roof (its parapet).
pub const PARAPET_M: f64 = 1.1;
/// A terminal's height when not mapped: a pier's (narrower than [`PIER_WIDTH_M`]) or a main hall's.
pub const PIER_HEIGHT_M: f64 = 15.0;
pub const HALL_HEIGHT_M: f64 = 19.0;
pub const PIER_WIDTH_M: f64 = 45.0;
/// A hangar's height when not mapped, at least and at most (`0.18·√area`).
pub const HANGAR_HEIGHT_M: [f64; 2] = [10.0, 30.0];
/// A barrel roof's rise over its span.
pub const ARCH_RISE: f64 = 0.13;
/// A car park's deck height, and its levels when not mapped.
pub const DECK_STOREY_M: f64 = 3.0;
pub const DECK_LEVELS: f64 = 4.0;
/// A control tower's height when not mapped, at least and at most (from its footprint), and a
/// mapped point's.
pub const TOWER_HEIGHT_M: [f64; 2] = [30.0, 90.0];
pub const TOWER_POINT_HEIGHT_M: f64 = 45.0;
/// Areas bigger than this are not one building (a whole terminal area drawn as one), m².
pub const MAX_BUILDING_M2: f64 = 400_000.0;

/// The replace mask's texels a side; at least this many metres a texel; grown this far (and
/// [`MASK_GROW_TEXELS`] texels) round each footprint; footprints this far apart in separate
/// masks; at most this many masks.
pub const MASK_TEXELS: u32 = 1024;
pub const MASK_TEXEL_M: f64 = 1.0;
pub const MASK_GROW_M: f64 = 2.0;
pub const MASK_GROW_TEXELS: f64 = 0.75;
pub const MASK_GAP_M: f64 = 800.0;
pub const MAX_MASKS: usize = 4;
/// A mapped tower point within this far of a mapped tower area is the same tower.
pub const TOWER_SAME_M: f64 = 40.0;
/// A tower mapped as a point leaves out the tile buildings this far round it.
pub const TOWER_POINT_RADIUS_M: f64 = 16.0;
/// A tower mapped as an area leaves out the tile buildings this much further round it than its
/// own radius: the tiles' copy of a tower is often an older mapping a few metres off, or its
/// shaft and cab as separate building parts.
pub const TOWER_CLEAR_M: f64 = 14.0;

/// A whole number's hash, 0 to 1.
pub(crate) fn hash(a: u64, b: u64) -> f64 {
    apron_lights::hash01(a as i64, b as i64)
}

/// A feature's own seed: from its first point's place, so it is the same whatever else the bundle
/// holds.
fn seed_of(f: &AirportFeature) -> u64 {
    f.points.first().map_or(0, |p| ((p[0] * 1e6).round() as i64 as u64).wrapping_mul(31) ^ ((p[1] * 1e6).round() as i64 as u64))
}

/// A ring counter-clockwise (its holes clockwise), so walls face out.
fn wound(mut ring: Ring) -> Ring {
    let ccw = |p: &[DVec2]| (0..p.len()).map(|i| p[i].perp_dot(p[(i + 1) % p.len()])).sum::<f64>() > 0.0;
    if !ccw(&ring.points) {
        ring.points.reverse();
    }
    for h in &mut ring.holes {
        if ccw(h) {
            h.reverse();
        }
    }
    ring
}

/// The area of a ring less its holes, m².
fn area(ring: &Ring) -> f64 {
    let a = |p: &[DVec2]| (0..p.len()).map(|i| p[i].perp_dot(p[(i + 1) % p.len()])).sum::<f64>().abs() * 0.5;
    a(&ring.points) - ring.holes.iter().map(|h| a(h)).sum::<f64>()
}

fn perimeter(ring: &[DVec2]) -> f64 {
    (0..ring.len()).map(|i| ring[i].distance(ring[(i + 1) % ring.len()])).sum()
}

/// A terminal's height and storey from its mapped `height` and `levels`, else from how wide it is
/// (`area`, `perimeter`).
pub fn terminal_height(height: Option<f64>, levels: Option<f64>, area: f64, perimeter: f64) -> (f64, f64) {
    let levels = levels.filter(|l| (1.0..=12.0).contains(l));
    let height = height.filter(|h| (4.0..=80.0).contains(h));
    let h = height.or(levels.map(|l| l * TERMINAL_STOREY_M + PARAPET_M)).unwrap_or(if 2.0 * area / perimeter.max(1.0) < PIER_WIDTH_M { PIER_HEIGHT_M } else { HALL_HEIGHT_M });
    let storey = levels.map_or(TERMINAL_STOREY_M, |l| (h - PARAPET_M) / l).clamp(STOREY_RANGE_M[0], STOREY_RANGE_M[1]);
    (h, storey)
}

/// A hangar's height from its mapped `height`, else its area.
pub fn hangar_height(height: Option<f64>, area: f64) -> f64 {
    height.filter(|h| (5.0..=60.0).contains(h)).unwrap_or((0.18 * area.sqrt()).clamp(HANGAR_HEIGHT_M[0], HANGAR_HEIGHT_M[1]))
}

/// A car park's levels from its mapped `levels`, else `height`, else [`DECK_LEVELS`].
pub fn deck_levels(height: Option<f64>, levels: Option<f64>) -> f64 {
    levels.filter(|l| (1.0..=15.0).contains(l)).or(height.filter(|h| (3.0..=50.0).contains(h)).map(|h| (h / DECK_STOREY_M).round().max(1.0))).unwrap_or(DECK_LEVELS)
}

/// A tower's height from its mapped `height`, else its footprint's radius (`None`: a point).
pub fn tower_height(height: Option<f64>, radius: Option<f64>) -> f64 {
    height.filter(|h| (10.0..=150.0).contains(h)).unwrap_or(radius.map_or(TOWER_POINT_HEIGHT_M, |r| (6.0 * r).clamp(TOWER_HEIGHT_M[0], TOWER_HEIGHT_M[1])))
}

/// The airports' models from their OSM `features` (one or more bundles, joined).
pub fn build(features: &[AirportFeature]) -> AirportModels {
    let Some(origin) = origin(features) else { return AirportModels::default() };
    let local = Local::new(origin);
    let mut mesh = Mesh::default();
    let mut lights: Vec<ModelLight> = Vec::new();
    let mut counts = Counts::default();
    // footprints the models stand in for (for the mask)
    let mut replaced: Vec<Ring> = Vec::new();
    let areas = |k: Kind| {
        features.iter().filter(move |f| f.kind == k && f.area).filter_map(|f| Some((f, wound(area_of(&local, f)?)))).filter(|(_, r)| (1.0..MAX_BUILDING_M2).contains(&area(r)))
    };
    let aprons: Vec<Ring> = features.iter().filter(|f| f.kind == Kind::Apron && f.area).filter_map(|f| area_of(&local, f)).collect();
    let stands: Vec<DVec2> = features.iter().filter(|f| f.kind == Kind::Stand).filter_map(|f| f.points.last().map(|&p| local.to(p))).collect();

    let terminals: Vec<Ring> = areas(Kind::Terminal).map(|(_, r)| r).collect();
    for (f, ring) in areas(Kind::Terminal) {
        let a = area(&ring);
        let (h, storey) = terminal_height(f.height_m, f.levels, a, perimeter(&ring.points));
        buildings::terminal(&mut mesh, &ring, h, storey, seed_of(f));
        counts.terminals += 1;
        replaced.push(ring);
    }
    for (f, ring) in areas(Kind::Hangar) {
        let h = hangar_height(f.height_m, area(&ring));
        buildings::hangar(&mut mesh, &ring, h, &aprons, &stands, seed_of(f));
        counts.hangars += 1;
        replaced.push(ring);
    }
    for (f, ring) in areas(Kind::ParkingDeck) {
        let levels = deck_levels(f.height_m, f.levels);
        buildings::deck(&mut mesh, &mut lights, &local, &ring, levels, seed_of(f));
        counts.decks += 1;
        replaced.push(ring);
    }
    // towers: mapped areas, then points not by one
    let tower_areas: Vec<(&AirportFeature, Ring)> = areas(Kind::Tower).collect();
    for (f, ring) in &tower_areas {
        let centre = ring.points.iter().copied().sum::<DVec2>() / ring.points.len() as f64;
        let r = (area(ring) / std::f64::consts::PI).sqrt();
        buildings::tower(&mut mesh, &mut lights, &local, centre, r, tower_height(f.height_m, Some(r)), seed_of(f));
        counts.towers += 1;
        replaced.push(ring.clone());
        replaced.push(disc(centre, r + TOWER_CLEAR_M));
    }
    for f in features.iter().filter(|f| f.kind == Kind::Tower && !f.area) {
        let Some(&p) = f.points.first() else { continue };
        let at = local.to(p);
        if tower_areas.iter().any(|(_, r)| r.distance(at) <= TOWER_SAME_M) {
            continue;
        }
        // a point tower is a slim one (half the radius a mapped area would usually give)
        let r = 4.5;
        buildings::tower(&mut mesh, &mut lights, &local, at, r, tower_height(f.height_m, None), seed_of(f));
        counts.towers += 1;
        replaced.push(disc(at, TOWER_POINT_RADIUS_M));
    }
    // floodlight masts' poles
    for m in apron_lights::masts(features) {
        buildings::mast(&mut mesh, local.to(m.at), m.height_m, DVec2::from_array(m.aim));
        counts.masts += 1;
    }
    // jet bridges
    let made = bridges::build(&mut mesh, &local, features, &terminals);
    counts.bridges_mapped = made.mapped;
    counts.bridges_made = made.made;

    AirportModels { origin, vertices: mesh.vertices, indices: mesh.indices, lights, masks: masks(&local, &replaced), counts }
}

/// A 16-gon of radius `r` round `at` (local metres).
fn disc(at: DVec2, r: f64) -> Ring {
    Ring::new((0..16).map(|k| at + DVec2::from_angle(std::f64::consts::TAU * f64::from(k) / 16.0) * r).collect(), Vec::new())
}

/// The replace masks of `footprints` (local metres): grouped by place (each group's box more than
/// [`MASK_GAP_M`] from the others'), at most [`MAX_MASKS`] (the nearest merged).
pub(crate) fn masks(local: &Local, footprints: &[Ring]) -> Vec<ReplaceMask> {
    // groups of boxes
    let mut groups: Vec<(DVec2, DVec2, Vec<usize>)> = footprints.iter().enumerate().map(|(i, r)| (r.min, r.max, vec![i])).collect();
    let gap = |a: &(DVec2, DVec2, Vec<usize>), b: &(DVec2, DVec2, Vec<usize>)| {
        let d = (a.0 - b.1).max(b.0 - a.1).max(DVec2::ZERO);
        d.length()
    };
    loop {
        let mut best: Option<(usize, usize, f64)> = None;
        for i in 0..groups.len() {
            for j in i + 1..groups.len() {
                let g = gap(&groups[i], &groups[j]);
                if (g <= MASK_GAP_M || groups.len() > MAX_MASKS) && best.is_none_or(|b| g < b.2) {
                    best = Some((i, j, g));
                }
            }
        }
        let Some((i, j, _)) = best else { break };
        let b = groups.remove(j);
        let a = &mut groups[i];
        a.0 = a.0.min(b.0);
        a.1 = a.1.max(b.1);
        a.2.extend(b.2);
    }
    groups.sort_by(|a, b| a.0.x.total_cmp(&b.0.x).then(a.0.y.total_cmp(&b.0.y)));
    groups.iter().map(|(min, max, members)| mask(local, *min, *max, &members.iter().map(|&i| &footprints[i]).collect::<Vec<_>>())).collect()
}

/// One mask over the box `min`..`max` (local metres) of `rings`.
fn mask(local: &Local, min: DVec2, max: DVec2, rings: &[&Ring]) -> ReplaceMask {
    let n = MASK_TEXELS as usize;
    let span = (max - min).max_element() + 2.0 * (MASK_GROW_M + 4.0);
    let texel = (span / n as f64).max(MASK_TEXEL_M);
    let grow = MASK_GROW_M + MASK_GROW_TEXELS * texel;
    let centre = 0.5 * (min + max);
    let side = texel * n as f64;
    let west_south = centre - DVec2::splat(0.5 * side);
    let mut texels = vec![0u8; n * n];
    let at = |i: usize, j: usize| west_south + DVec2::new((i as f64 + 0.5) * texel, side - (j as f64 + 0.5) * texel);
    for ring in rings {
        // inside (even-odd, its holes out), row by row
        let edges: Vec<(DVec2, DVec2)> = ring.edges().collect();
        let j0 = (((west_south.y + side - ring.max.y) / texel).floor().max(0.0)) as usize;
        let j1 = ((((west_south.y + side - ring.min.y) / texel).ceil()) as usize).min(n);
        let mut xs: Vec<f64> = Vec::new();
        for j in j0..j1 {
            let y = at(0, j).y;
            xs.clear();
            for &(a, b) in &edges {
                if (a.y > y) != (b.y > y) {
                    xs.push(a.x + (y - a.y) * (b.x - a.x) / (b.y - a.y));
                }
            }
            xs.sort_by(f64::total_cmp);
            for pair in xs.chunks_exact(2) {
                let i0 = ((pair[0] - west_south.x) / texel - 0.5).ceil().max(0.0) as usize;
                let i1 = (((pair[1] - west_south.x) / texel - 0.5).floor() + 1.0).clamp(0.0, n as f64) as usize;
                for i in i0..i1.min(n) {
                    texels[j * n + i] = 255;
                }
            }
        }
        // and within `grow` of its edges
        for &(a, b) in &edges {
            let (lo, hi) = (a.min(b) - DVec2::splat(grow), a.max(b) + DVec2::splat(grow));
            let i0 = ((lo.x - west_south.x) / texel).floor().max(0.0) as usize;
            let i1 = (((hi.x - west_south.x) / texel).ceil().max(0.0) as usize).min(n);
            let j0 = ((west_south.y + side - hi.y) / texel).floor().max(0.0) as usize;
            let j1 = (((west_south.y + side - lo.y) / texel).ceil().max(0.0) as usize).min(n);
            for j in j0..j1 {
                for i in i0..i1 {
                    if apron_lights::segment_distance(at(i, j), a, b) <= grow {
                        texels[j * n + i] = 255;
                    }
                }
            }
        }
    }
    ReplaceMask { north_west: local.from(DVec2::new(west_south.x, west_south.y + side)), south_east: local.from(DVec2::new(west_south.x + side, west_south.y)), texels }
}

#[cfg(test)]
mod tests;
