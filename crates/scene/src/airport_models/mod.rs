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
//! - **Floodlight masts** (`apron_lights::masts`): a tapering pole and a lamp frame facing the way
//!   the lamps aim, under each mapped mast and each generated one at the pavement's edge or a
//!   stand's head clear of the bridges and the stands' lines ([`POLE_CLEAR_M`],
//!   [`POLE_BEHIND_M`]); the lamps of an apron's middle are lights only (a pole there would stand
//!   on a taxilane).
//! - **Jet bridges** ([`bridges`]): mapped ones from their line (a fixed link from the terminal,
//!   the rotunda at its last sharp bend, a straight tunnel to the cab), else made at each contact
//!   stand (a stand whose stop point is within
//!   [`bridges::CONTACT_M`] of a terminal, nose in): a rotunda on its column, a telescoping tunnel
//!   in three sections on a drive bogie sloping down to a cab with its dark bellows at the
//!   aircraft's forward left door.
//! - **Taxiway signs** ([`signs`], X-Plane's): their panels letter by letter, lit at night.
//!
//! **Standing in for the tile buildings**: the map's tiles hold the same buildings (OpenStreetMap
//! as Streets GL and OpenFreeMap serve it), so the buildings the models stand in for are left out:
//! [`ReplaceMask`] is a raster of the models' footprints ([`CUT`]), with round them ([`AROUND`])
//! their outlines grown by [`MASK_GROW_M`] and a tower's clearance ([`TOWER_CLEAR_M`]). A tile
//! building whose anchor (the middle of its outline's box) lies on either is left out whole, its
//! walls, roofs, foot shade and shadow (the buildings' shader and their shadows read the mask
//! there); one anchored elsewhere is only cut where it reaches into a footprint. The models cast
//! their own shadows ([`Caster`]).

pub mod bridges;
mod buildings;
pub mod mesh;
pub mod signs;

use bytemuck::{Pod, Zeroable};
use glam::DVec2;
use rustradar_core::model::{AirportFeature, AirportFeatureKind as Kind};

use crate::apron_lights::{self, Local, Ring, area_of, origin};
pub use buildings::{BAY_EDGE_M, DECK_LAMP_SPACING_M, MAX_CARS};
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
/// A rooflight's glass.
pub const SKYLIGHT: u8 = 16;
/// A sign's panel with one letter ([`signs`]: `seed` its glyph, `flags` its colours).
pub const SIGN: u8 = 17;
/// Paint in the tint's colour.
pub const PAINTED: u8 = 18;

/// [`ModelVertex::material`]'s third byte: a face floodlit at night (a tower's shaft).
pub const FLOODLIT: u8 = 1;
/// ...a car's cabin (its windows).
pub const CABIN: u8 = 2;
/// ...a car on a car park's roof, lit by its lamps at night (its `extent` is its place in the
/// roof deck's own frame, where the lamps stand on their grid).
pub const DECK_LIT: u8 = 4;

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

/// A raster of the footprints the models stand in for over a square: each texel [`CUT`] inside a
/// model's footprint, [`AROUND`] round it (within [`MASK_GROW_M`] of its outline, and a tower's
/// clearance), 0 elsewhere; rows from the north, texels from the west, linear in Web Mercator
/// between its corners. A tile building whose anchor (the middle of its outline's box) lies on
/// either is left out whole, its walls, roofs, foot shade and shadow; one whose anchor lies off
/// them is cut only where it reaches into a footprint ([`CUT`]: hidden in the model anyway).
#[derive(Debug, Clone, PartialEq)]
pub struct ReplaceMask {
    /// `[lon, lat]` of its north-west and south-east corners.
    pub north_west: [f64; 2],
    pub south_east: [f64; 2],
    /// [`MASK_TEXELS`] a side.
    pub texels: Vec<u8>,
}

impl ReplaceMask {
    /// The texel under `[lon, lat]` (outside the square: 0).
    pub fn texel(&self, [lon, lat]: [f64; 2]) -> u8 {
        let [w, n] = self.north_west;
        let [e, s] = self.south_east;
        let (u, v) = ((lon - w) / (e - w), (n - lat) / (n - s));
        if !(0.0..1.0).contains(&u) || !(0.0..1.0).contains(&v) {
            return 0;
        }
        let side = MASK_TEXELS as f64;
        self.texels[(v * side) as usize * MASK_TEXELS as usize + (u * side) as usize]
    }

    /// Whether a tile building anchored at `[lon, lat]` is left out (outside the square: no).
    pub fn covers(&self, at: [f64; 2]) -> bool {
        self.texel(at) >= AROUND / 2
    }

    /// Whether the tile buildings' fragments at `[lon, lat]` are cut (inside a model's footprint).
    pub fn cuts(&self, at: [f64; 2]) -> bool {
        self.texel(at) > ((u16::from(AROUND) + 255) / 2) as u8
    }
}

/// [`ReplaceMask`]'s texels: inside a model's footprint, and round it.
pub const CUT: u8 = 255;
pub const AROUND: u8 = 128;

/// Whether a tile building anchored at `[lon, lat]` is left out by any of `masks`.
pub fn replaced(masks: &[ReplaceMask], at: [f64; 2]) -> bool {
    masks.iter().any(|m| m.covers(at))
}

/// What a model casts its shadow from (the buildings' shadows' footprints): its outline and holes
/// (`[lon, lat]`, the outline first) swept up to `height_m`; with the foot shade along its walls
/// where `foot` (a building standing on the ground, not a pole or a bridge on its legs).
#[derive(Debug, Clone, PartialEq)]
pub struct Caster {
    pub rings: Vec<Vec<[f64; 2]>>,
    pub height_m: f64,
    pub foot: bool,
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
    /// Their shadows' footprints.
    pub casters: Vec<Caster>,
    /// How many of each were made (logs, tests): terminals, hangars, car parks, towers, masts,
    /// jet bridges mapped and made.
    pub counts: Counts,
    /// The jet bridges, to be moved to the aircraft parked by them ([`bridges::dock`]), and the
    /// first of their tunnels' among `casters`.
    pub bridges: Vec<bridges::Bridge>,
    pub tunnel_casters: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Counts {
    pub terminals: usize,
    pub parts: usize,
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

    /// `at` in the metres the bridges are in.
    pub fn local(&self, at: [f64; 2]) -> DVec2 {
        Local::new(self.origin).to(at)
    }

    /// The shadows' footprints with the bridges' cabs at `cabs`.
    pub fn casters_with(&self, cabs: &[bridges::Cab]) -> Vec<Caster> {
        let local = Local::new(self.origin);
        let mut casters = self.casters.clone();
        for (b, cab) in self.bridges.iter().zip(cabs) {
            casters[self.tunnel_casters + b.tunnel].rings = vec![b.outline(*cab).into_iter().map(|p| local.from(p)).collect()];
        }
        casters
    }
}

/// An aircraft's nose stops at least this far from the terminal's wall, metres.
const NOSE_CLEAR_M: f64 = 4.0;

/// The stands of `features` a parked aircraft is drawn on: those with a way to point.
pub fn stands(features: &[AirportFeature]) -> Vec<rustradar_core::motion::aircraft::stands::Stand> {
    let Some(origin) = origin(features) else { return Vec::new() };
    let local = Local::new(origin);
    let buildings: Vec<DVec2> =
        features.iter().filter(|f| matches!(f.kind, Kind::Terminal | Kind::Hangar | Kind::JetBridge | Kind::Gate)).flat_map(|f| f.points.iter().map(|&p| local.to(p))).collect();
    let terminals: Vec<Ring> = features.iter().filter(|f| f.kind == Kind::Terminal && f.area).filter_map(|f| area_of(&local, f)).collect();
    features
        .iter()
        .filter(|f| f.kind == Kind::Stand)
        .filter_map(|f| {
            let pts: Vec<DVec2> = f.points.iter().map(|&p| local.to(p)).collect();
            let s = apron_lights::stand_of(&pts, &buildings).filter(|s| s.nose != DVec2::ZERO)?;
            // (a line drawn on to the wall, or through it: its stop back from it)
            let clear = |at: &DVec2| !terminals.iter().any(|t| t.contains(*at) || t.near(*at, NOSE_CLEAR_M));
            let stop = (0..30).map(|m| s.stop - s.nose * f64::from(m)).find(clear).unwrap_or(s.stop);
            let [lon, lat] = local.from(stop);
            Some(rustradar_core::motion::aircraft::stands::Stand { lon, lat, heading: s.nose.x.atan2(s.nose.y).to_degrees() })
        })
        .collect()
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
/// A building whose mapped parts stand on this share of it is made of them alone.
pub const PARTS_COVER: f64 = 0.8;
/// A pitched roof's height when only its shape is mapped.
pub const ROOF_RISE_M: f64 = 4.0;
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
    // footprints the models stand in for (for the mask: inside, or only round), and what casts
    let mut replaced: Vec<(Ring, u8)> = Vec::new();
    let mut casters: Vec<Caster> = Vec::new();
    let mut cast = |rings: Vec<&[DVec2]>, height_m: f64, foot: bool| {
        casters.push(Caster { rings: rings.iter().map(|r| r.iter().map(|&p| local.from(p)).collect()).collect(), height_m, foot });
    };
    let areas = |k: Kind| {
        features.iter().filter(move |f| f.kind == k && f.area).filter_map(|f| Some((f, wound(area_of(&local, f)?)))).filter(|(_, r)| (1.0..MAX_BUILDING_M2).contains(&area(r)))
    };
    let aprons: Vec<Ring> = features.iter().filter(|f| f.kind == Kind::Apron && f.area).filter_map(|f| area_of(&local, f)).collect();
    let stands: Vec<DVec2> = features.iter().filter(|f| f.kind == Kind::Stand).filter_map(|f| f.points.last().map(|&p| local.to(p))).collect();
    let rings_of = |ring: &Ring| -> Vec<Vec<DVec2>> { std::iter::once(ring.points.clone()).chain(ring.holes.iter().cloned()).collect() };

    let terminals: Vec<Ring> = areas(Kind::Terminal).map(|(_, r)| r).collect();
    // the mapped parts, each with the terminal it is in (not the control tower's: a model of its own)
    let tower_at: Vec<DVec2> = features.iter().filter(|f| f.kind == Kind::Tower).filter_map(|f| f.points.first().map(|&p| local.to(p))).collect();
    let parts: Vec<(usize, &AirportFeature, Ring)> = areas(Kind::BuildingPart)
        .filter(|(f, _)| f.height_m.or(f.levels).is_some())
        .filter_map(|(f, ring)| {
            let middle = ring.points.iter().copied().sum::<DVec2>() / ring.points.len() as f64;
            let inside = |t: &Ring| 2 * ring.points.iter().filter(|&&p| t.near(p, 0.5)).count() > ring.points.len();
            let of = terminals.iter().position(inside)?;
            (!tower_at.iter().any(|t| t.distance(middle) < TOWER_SAME_M)).then_some((of, f, ring))
        })
        .collect();
    let mut one = |f: &AirportFeature, ring: &Ring, z0: f64, h: f64, storey: f64| {
        let roof = f.roof.as_deref().filter(|s| *s != "flat").map(|s| (s, f.roof_height_m.unwrap_or(ROOF_RISE_M).min(0.6 * (h - z0))));
        buildings::terminal(&mut mesh, ring, [z0, h], storey, roof, seed_of(f));
        let rings = rings_of(ring);
        cast(rings.iter().map(Vec::as_slice).collect(), h, z0 <= 0.0);
        replaced.push((ring.clone(), CUT));
    };
    for (i, (f, ring)) in areas(Kind::Terminal).enumerate() {
        let a = area(&ring);
        let (h, storey) = terminal_height(f.height_m, f.levels, a, perimeter(&ring.points));
        counts.terminals += 1;
        let mine: Vec<(&AirportFeature, &Ring, f64, f64, f64)> = parts
            .iter()
            .filter(|(of, ..)| *of == i)
            .map(|(_, f, r)| {
                let (h, storey) = terminal_height(f.height_m, f.levels, area(r), perimeter(&r.points));
                (*f, r, f.min_height_m.filter(|z| *z < h - 2.0).unwrap_or(0.0), h, storey)
            })
            .collect();
        // where the parts leave some of the building out, the outline stands under them, no higher
        // than the lowest of them; its courtyards kept
        let covered: f64 = mine.iter().filter(|(_, _, z0, ..)| *z0 <= 0.0).map(|(_, r, ..)| area(r)).sum();
        if covered < PARTS_COVER * a {
            let lowest = mine.iter().filter(|(_, _, z0, ..)| *z0 <= 0.0).map(|(.., h, _)| *h).fold(h, f64::min);
            let above = mine.iter().map(|(_, _, z0, ..)| *z0).filter(|z| *z > 0.0).fold(h, f64::min);
            one(f, &ring, f.min_height_m.filter(|z| *z < h - 2.0).unwrap_or(0.0), lowest.min(above.max(TERMINAL_STOREY_M)), storey);
        }
        for (f, r, z0, h, storey) in mine {
            one(f, r, z0, h, storey);
            counts.parts += 1;
        }
    }
    for (f, ring) in areas(Kind::Hangar) {
        let h = hangar_height(f.height_m, area(&ring));
        buildings::hangar(&mut mesh, &ring, h, &aprons, &stands, seed_of(f));
        counts.hangars += 1;
        let rings = rings_of(&ring);
        cast(rings.iter().map(Vec::as_slice).collect(), h, true);
        replaced.push((ring, CUT));
    }
    let mut cars = MAX_CARS;
    for (f, ring) in areas(Kind::ParkingDeck) {
        let levels = deck_levels(f.height_m, f.levels);
        buildings::deck(&mut mesh, &mut lights, &local, &ring, levels, seed_of(f), &mut cars);
        counts.decks += 1;
        let rings = rings_of(&ring);
        cast(rings.iter().map(Vec::as_slice).collect(), levels * DECK_STOREY_M + PARAPET_M, true);
        replaced.push((ring, CUT));
    }
    // towers: mapped areas, then points not by one
    let tower_areas: Vec<(&AirportFeature, Ring)> = areas(Kind::Tower).collect();
    let mut tower = |mesh: &mut Mesh, lights: &mut Vec<ModelLight>, at: DVec2, r: f64, h: f64, seed: u64| {
        let shaft = buildings::tower(mesh, lights, &local, at, r, h, seed);
        cast(vec![disc(at, shaft).points.as_slice()], h, true);
    };
    for (f, ring) in &tower_areas {
        let centre = ring.points.iter().copied().sum::<DVec2>() / ring.points.len() as f64;
        let r = (area(ring) / std::f64::consts::PI).sqrt();
        tower(&mut mesh, &mut lights, centre, r, tower_height(f.height_m, Some(r)), seed_of(f));
        counts.towers += 1;
        replaced.push((ring.clone(), CUT));
        replaced.push((disc(centre, r + TOWER_CLEAR_M), AROUND));
    }
    for f in features.iter().filter(|f| f.kind == Kind::Tower && !f.area) {
        let Some(&p) = f.points.first() else { continue };
        let at = local.to(p);
        if tower_areas.iter().any(|(_, r)| r.distance(at) <= TOWER_SAME_M) {
            continue;
        }
        // a point tower is a slim one (half the radius a mapped area would usually give)
        let r = 4.5;
        tower(&mut mesh, &mut lights, at, r, tower_height(f.height_m, None), seed_of(f));
        counts.towers += 1;
        replaced.push((disc(at, r), CUT));
        replaced.push((disc(at, TOWER_POINT_RADIUS_M), AROUND));
    }
    // jet bridges
    let made = bridges::build(&mut mesh, &local, features, &terminals);
    counts.bridges_mapped = made.mapped;
    counts.bridges_made = made.made;
    let tunnels = made.tunnels.len();
    for b in &made.tunnels {
        cast(vec![b.as_slice()], bridges::ROOT_Z_M + bridges::TUNNEL_M[1], false);
    }
    // floodlight masts' poles: those mapped, and those made at the pavement's edge (behind them,
    // against the way their lamps face, no apron, or a building near) and at the stand heads,
    // clear of the bridges and the stands' lines (the lamps of a deep apron's middle, or of an
    // edge between two aprons mapped apart, have no pole: one there would stand on a taxilane)
    let lines: Vec<[DVec2; 2]> = made.paths.iter().chain(&stand_lines(&local, features)).copied().collect();
    let hangars: Vec<Ring> = areas(Kind::Hangar).map(|(_, r)| r).collect();
    for m in apron_lights::masts(features) {
        let at = local.to(m.at);
        let clear = lines.iter().all(|&[a, b]| apron_lights::segment_distance(at, a, b) >= POLE_CLEAR_M);
        let behind = at - DVec2::from_array(m.aim) * POLE_BEHIND_M;
        let edge = !aprons.iter().any(|a| a.contains(behind)) || terminals.iter().chain(&hangars).any(|t| t.near(at, POLE_BEHIND_M));
        if !m.mapped && (m.aim == [0.0, 0.0] || !clear || !edge) {
            continue;
        }
        buildings::mast(&mut mesh, at, m.height_m, DVec2::from_array(m.aim));
        counts.masts += 1;
        let foot = disc(at, 0.3);
        cast(vec![foot.points.as_slice()], m.height_m, false);
    }

    signs::build(&mut mesh, &local, features);

    // (the masts' alone come after the tunnels')
    let tunnel_casters = casters.len() - counts.masts - tunnels;
    AirportModels { origin, vertices: mesh.vertices, indices: mesh.indices, lights, masks: masks(&local, &replaced), casters, counts, bridges: made.bridges, tunnel_casters }
}

/// A made mast's pole stands at least this far from a jet bridge and a stand's line (its lead-in,
/// and on past the stop point to the building), metres.
pub const POLE_CLEAR_M: f64 = 6.0;
/// A made mast's pole stands at the pavement's edge: this far behind it (against the way its
/// lamps face) is off every apron, or a building is this near, metres.
pub const POLE_BEHIND_M: f64 = 25.0;
/// A stand's line is taken on past its stop point this far (the nose, the bridge's cab).
pub const STAND_ON_M: f64 = 30.0;

/// The stands' lines (local metres): each from its lead-in on past its stop point.
fn stand_lines(local: &Local, features: &[AirportFeature]) -> Vec<[DVec2; 2]> {
    let buildings: Vec<DVec2> =
        features.iter().filter(|f| matches!(f.kind, Kind::Terminal | Kind::Hangar | Kind::JetBridge | Kind::Gate)).flat_map(|f| f.points.iter().map(|&p| local.to(p))).collect();
    let mut out = Vec::new();
    for f in features.iter().filter(|f| f.kind == Kind::Stand) {
        let pts: Vec<DVec2> = f.points.iter().map(|&p| local.to(p)).collect();
        let Some(stand) = apron_lights::stand_of(&pts, &buildings) else { continue };
        let ahead = stand.stop + stand.nose * STAND_ON_M;
        let back = if pts.len() >= 2 && pts[0].distance(pts[pts.len() - 1]) >= 1.0 { pts.iter().copied().max_by(|a, b| a.distance(stand.stop).total_cmp(&b.distance(stand.stop))).unwrap_or(stand.stop) } else { stand.stop - stand.nose * STAND_ON_M };
        out.push([back, ahead]);
    }
    out
}

/// A 16-gon of radius `r` round `at` (local metres).
fn disc(at: DVec2, r: f64) -> Ring {
    Ring::new((0..16).map(|k| at + DVec2::from_angle(std::f64::consts::TAU * f64::from(k) / 16.0) * r).collect(), Vec::new())
}

/// The replace masks of `footprints` (local metres, each with what its inside is set to:
/// [`CUT`] or [`AROUND`]): grouped by place (each group's box more than [`MASK_GAP_M`] from the
/// others'), at most [`MAX_MASKS`] (the nearest merged).
pub(crate) fn masks(local: &Local, footprints: &[(Ring, u8)]) -> Vec<ReplaceMask> {
    // groups of boxes
    let mut groups: Vec<(DVec2, DVec2, Vec<usize>)> = footprints.iter().enumerate().map(|(i, (r, _))| (r.min, r.max, vec![i])).collect();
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
    groups.iter().map(|(min, max, members)| mask(local, *min, *max, &members.iter().map(|&i| (&footprints[i].0, footprints[i].1)).collect::<Vec<_>>())).collect()
}

/// One mask over the box `min`..`max` (local metres) of `rings`, each inside set to its value.
fn mask(local: &Local, min: DVec2, max: DVec2, rings: &[(&Ring, u8)]) -> ReplaceMask {
    let n = MASK_TEXELS as usize;
    let span = (max - min).max_element() + 2.0 * (MASK_GROW_M + 4.0);
    let texel = (span / n as f64).max(MASK_TEXEL_M);
    let grow = MASK_GROW_M + MASK_GROW_TEXELS * texel;
    let centre = 0.5 * (min + max);
    let side = texel * n as f64;
    let west_south = centre - DVec2::splat(0.5 * side);
    let mut texels = vec![0u8; n * n];
    let at = |i: usize, j: usize| west_south + DVec2::new((i as f64 + 0.5) * texel, side - (j as f64 + 0.5) * texel);
    for &(ring, value) in rings {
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
                for t in &mut texels[j * n + i0.min(n)..j * n + i1.min(n).max(i0.min(n))] {
                    *t = (*t).max(value);
                }
            }
        }
        // and round it within `grow` of its edges (a tile building's wall on the same outline)
        for &(a, b) in &edges {
            let (lo, hi) = (a.min(b) - DVec2::splat(grow), a.max(b) + DVec2::splat(grow));
            let i0 = ((lo.x - west_south.x) / texel).floor().max(0.0) as usize;
            let i1 = (((hi.x - west_south.x) / texel).ceil().max(0.0) as usize).min(n);
            let j0 = ((west_south.y + side - hi.y) / texel).floor().max(0.0) as usize;
            let j1 = (((west_south.y + side - lo.y) / texel).ceil().max(0.0) as usize).min(n);
            for j in j0..j1 {
                for i in i0..i1 {
                    if apron_lights::segment_distance(at(i, j), a, b) <= grow {
                        let t = &mut texels[j * n + i];
                        *t = (*t).max(AROUND);
                    }
                }
            }
        }
    }
    ReplaceMask { north_west: local.from(DVec2::new(west_south.x, west_south.y + side)), south_east: local.from(DVec2::new(west_south.x + side, west_south.y)), texels }
}

#[cfg(test)]
mod tests;
