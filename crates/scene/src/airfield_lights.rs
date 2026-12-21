//! The realistic map's airfield lights, made procedurally from the runways (OurAirports') and the
//! OSM taxi lines the painted airports are made from (`airport_paint`): where each light stands,
//! its colour (and its other colour, seen from the other way), its beam and its flash. The map's
//! `airfield_lights` layer draws them as glows (`pipelines::glow`). After FAA AC 150/5340-30 and
//! ICAO Annex 14 Vol. I §5.3, simplified to what reads from above:
//!
//! - **Runway edge** lights every [`EDGE_SPACING_M`] (at most) just outside both edges, white, and
//!   yellow over the last 600 m (a third of a short runway) towards the end a pilot rolls to; red
//!   towards the approach before a displaced threshold.
//! - **Threshold and end** bars across the runway at each end, a light every
//!   [`BAR_SPACING_M`]: green towards the approach, red towards the runway (a displaced threshold:
//!   green wing bars at the threshold, a red bar at the runway's end).
//! - **Centreline** lights (on Cat II/III runways: 44 m wide or more and 2400 m long) every 15 m:
//!   white, alternating red and white from 900 m to
//!   300 m before the end a pilot rolls towards, red over the last 300 m.
//! - **Touchdown zone** barrettes, three white lights each side every 30 m over the first 900 m,
//!   seen from the approach.
//! - **Approach lights** ([`Approach`]) from the threshold out: in the Americas (FAA practice)
//!   ALSF-2 on long precision runways (barrettes every 100 ft to 2400 ft, crossbars at 500 and
//!   1000 ft, red side rows, sequenced flashers over the outer 1400 ft: "the rabbit"), MALSR on
//!   medium ones (barrettes every 200 ft to 1400 ft, a crossbar at 1000 ft, five sequenced
//!   flashers out to 2400 ft); elsewhere (ICAO) Calvert: centreline lights every 30 m to 900 m,
//!   distance-coded by how many lights each has, five crossbars, and on Cat II runways barrettes
//!   and red side barrettes over the inner 300 m. Short runways get the simple system (420 m, one
//!   crossbar) or none, with runway end identifier strobes (REIL) instead. An approach system that
//!   would run over another runway stops short of it, or is left out when most of it would.
//! - **PAPI**: four boxes left of the runway at the aiming point, white seen from above their
//!   angle and red below (3.5°, 3.17°, 2.83°, 2.5° from the runway outwards: two white and two red
//!   on a 3° path).
//! - **Taxiways**: green centreline lights every 30 m (15 m on curves), alternating green and
//!   yellow where they cross a runway's strip (lead-off and lead-on lights), none on the runway
//!   itself; blue edge lights every 60 m (20 m on curves) either side of taxiways (not apron
//!   taxilanes), left out where they would stand on another taxiway's or a runway's pavement;
//!   runway guard lights, a pair of yellow lights flashing in turn, where a taxiway holds short of
//!   a runway.
//!
//! Which systems a runway has is not in the data the app has worldwide, so [`plan`] chooses them by
//! its length and width; runways OurAirports marks unlit get none.

use std::collections::HashMap;

use glam::DVec2;
use rustradar_core::model::{Runway, TaxiKind, TaxiLine};

use crate::airport_paint::{RunwayQuad, hold_distance, hold_points};
use crate::camera::{lng_lat_to_world, world_to_lng_lat};

/// Runway edge lights at most this far apart, metres (FAA 200 ft).
pub const EDGE_SPACING_M: f64 = 60.0;
/// ...and this far outside the runway's edge, metres.
pub const EDGE_OUTSIDE_M: f64 = 1.5;
/// Threshold and end bar lights at most this far apart, metres.
pub const BAR_SPACING_M: f64 = 3.0;
/// The touchdown zone's barrettes: their inner light this far from the centreline, metres (FAA
/// 36 ft), its lights this far apart, a row every [`TDZ_ROW_M`], over the first [`TDZ_LENGTH_M`].
pub const TDZ_INNER_M: f64 = 11.0;
pub const TDZ_LIGHT_SPACING_M: f64 = 1.5;
pub const TDZ_ROW_M: f64 = 30.0;
pub const TDZ_LENGTH_M: f64 = 900.0;
/// The centreline's colour code: red within this many metres of the end rolled towards...
pub const CENTRE_RED_M: f64 = 300.0;
/// ...and alternating red and white within this many.
pub const CENTRE_ALTERNATE_M: f64 = 900.0;
/// Edge lights are yellow over this many metres before the end (or a third of the runway).
pub const EDGE_CAUTION_M: f64 = 600.0;
/// PAPI: the inner box this far outside the runway's edge, the boxes this far apart, metres;
/// their angles from the inner box out, degrees.
pub const PAPI_EDGE_M: f64 = 15.0;
pub const PAPI_SPACING_M: f64 = 9.0;
pub const PAPI_ANGLES_DEG: [f64; 4] = [3.5, 3.0 + 10.0 / 60.0, 3.0 - 10.0 / 60.0, 2.5];
/// Taxiway centreline lights this far apart on straights and on curves, metres.
pub const TAXI_CENTRE_M: [f64; 2] = [30.0, 15.0];
/// Taxiway edge lights this far apart on straights and on curves, metres, and this far outside
/// the pavement.
pub const TAXI_EDGE_M: [f64; 2] = [60.0, 20.0];
pub const TAXI_EDGE_OUTSIDE_M: f64 = 1.5;
/// A taxi line bends this sharply (a radius under this many metres) where its lights close up.
pub const CURVE_RADIUS_M: f64 = 400.0;
/// The sequenced flashers run from the outermost in twice a second.
pub const RABBIT_PERIOD_S: f64 = 0.5;
/// ...their flashes on a clock of this many steps a period (so a frame is drawn 24 times a second
/// while they run, not at every flasher's edge)...
pub const RABBIT_STEPS: u32 = 12;
/// ...and the run over this share of the period (the rest dark before the next).
pub const RABBIT_SWEEP: f64 = 0.85;

const FT: f64 = 0.3048;

/// Colours as the screen shows them (sRGB bytes).
pub const WHITE: [u8; 3] = [255, 238, 208];
pub const YELLOW: [u8; 3] = [255, 190, 60];
pub const RED: [u8; 3] = [255, 42, 28];
pub const GREEN: [u8; 3] = [50, 255, 140];
pub const BLUE: [u8; 3] = [40, 75, 255];
pub const APPROACH_WHITE: [u8; 3] = [255, 228, 180];
pub const FLASH_WHITE: [u8; 3] = [225, 236, 255];
pub const TAXI_GREEN: [u8; 3] = [20, 225, 105];
pub const BLACK: [u8; 3] = [0, 0, 0];

/// What a light is (its look on the map: [`Kind::glow`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Kind {
    Edge,
    Threshold,
    Centre,
    Touchdown,
    Approach,
    /// A sequenced flasher or a runway end identifier strobe.
    Strobe,
    Papi,
    TaxiCentre,
    /// An apron taxilane's centreline light (dimmer).
    ApronCentre,
    TaxiEdge,
    Guard,
}

impl Kind {
    /// Its glow: radius in metres, intensity, and its least and most radius on the screen in CSS
    /// pixels.
    pub fn glow(self) -> (f64, f64, [f64; 2]) {
        match self {
            Kind::Edge => (4.0, 0.95, [2.6, 12.0]),
            Kind::Threshold => (3.0, 1.25, [2.8, 10.0]),
            Kind::Centre => (2.4, 0.6, [1.8, 7.0]),
            Kind::Touchdown => (1.8, 0.6, [1.8, 6.0]),
            Kind::Approach => (3.0, 1.0, [2.6, 10.0]),
            Kind::Strobe => (14.0, 1.6, [5.0, 30.0]),
            Kind::Papi => (4.0, 1.1, [3.0, 12.0]),
            Kind::TaxiCentre => (2.4, 0.38, [1.5, 6.0]),
            Kind::ApronCentre => (2.0, 0.24, [1.3, 5.0]),
            Kind::TaxiEdge => (2.4, 0.42, [1.5, 6.0]),
            Kind::Guard => (3.0, 1.0, [2.6, 9.0]),
        }
    }
}

/// How a light's colour depends on the way it is seen from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Beam {
    /// The same all round.
    AllRound,
    /// Its colour towards `toward` (east, north), `alt` away from it, changing where the cosine of
    /// the angle between `toward` and the way to the viewer crosses `boundary` (seen from straight
    /// above the cosine is 0: a negative boundary shows the colour from above).
    Split { alt: [u8; 3], toward: [f64; 2], boundary: f64 },
    /// A PAPI box aimed out along `toward`: its colour (white) seen from higher over it than the
    /// angle whose tangent is `tan`, `red` from lower; nothing from behind.
    Papi { red: [u8; 3], toward: [f64; 2], tan: f64 },
}

/// A light's flash: on for `duty` of every `period_s` seconds from `phase` of it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Flash {
    pub period_s: f64,
    pub phase: f64,
    pub duty: f64,
}

/// One light.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Light {
    pub kind: Kind,
    /// `[lon, lat]`.
    pub at: [f64; 2],
    /// Metres over the ground.
    pub height_m: f64,
    pub colour: [u8; 3],
    pub beam: Beam,
    pub flash: Option<Flash>,
}

/// An approach lighting system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Approach {
    None,
    /// ICAO's simple approach lighting: 420 m, a crossbar at 300 m.
    Simple,
    /// ICAO Calvert, Cat I: 900 m, distance-coded centreline, five crossbars.
    CalvertI,
    /// ICAO Calvert, Cat II/III: as Cat I, with barrettes and red side barrettes over the inner
    /// 300 m.
    CalvertII,
    /// FAA MALSR: barrettes to 1400 ft, a crossbar at 1000 ft, five sequenced flashers to 2400 ft.
    Malsr,
    /// FAA ALSF-2: barrettes to 2400 ft, crossbars at 500 and 1000 ft, red side rows to 900 ft,
    /// sequenced flashers from 1000 ft out.
    Alsf2,
}

impl Approach {
    /// How far out it reaches from the threshold, metres.
    pub fn length_m(self) -> f64 {
        match self {
            Approach::None => 0.0,
            Approach::Simple => 420.0,
            Approach::CalvertI | Approach::CalvertII => 900.0,
            Approach::Malsr | Approach::Alsf2 => 2400.0 * FT,
        }
    }

    /// Whether it goes with touchdown zone lights (Cat II/III).
    pub fn precision_cat2(self) -> bool {
        matches!(self, Approach::CalvertII | Approach::Alsf2)
    }
}

/// The lights a runway has.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plan {
    pub centreline: bool,
    /// Centreline lights this far apart, metres.
    pub centre_spacing_m: f64,
    /// Per end (the runway's first end, then its second): its approach lights, touchdown zone
    /// lights, PAPI and runway end identifier strobes.
    pub approach: [Approach; 2],
    pub touchdown: [bool; 2],
    pub papi: [bool; 2],
    pub reil: [bool; 2],
}

/// Whether a place follows FAA practice (the Americas north of the tropics' south: the US,
/// Canada, Mexico and the Caribbean) rather than ICAO's.
pub fn faa_region([lon, lat]: [f64; 2]) -> bool {
    (-170.0..=-50.0).contains(&lon) && lat > 10.0
}

/// The lights a runway `length_m` long and `width_m` wide has, by FAA or ICAO practice.
pub fn plan(length_m: f64, width_m: f64, faa: bool) -> Plan {
    let cat2 = length_m >= 2400.0 && width_m >= 44.0;
    let cat1 = length_m >= 1500.0 && width_m >= 29.0;
    let approach = match (cat2, cat1, length_m >= 900.0) {
        (true, ..) if faa => Approach::Alsf2,
        (true, ..) => Approach::CalvertII,
        (_, true, _) if faa => Approach::Malsr,
        (_, true, _) => Approach::CalvertI,
        (_, _, true) => Approach::Simple,
        _ => Approach::None,
    };
    Plan {
        centreline: cat2,
        centre_spacing_m: if cat2 { 15.0 } else { 30.0 },
        approach: [approach; 2],
        touchdown: [approach.precision_cat2(); 2],
        papi: [length_m >= 800.0; 2],
        reil: [matches!(approach, Approach::None | Approach::Simple) && length_m >= 600.0; 2],
    }
}

/// A runway's frame in metres: its quad, world units per metre and the unit vector along it (a
/// world Mercator direction: east, north).
#[derive(Debug, Clone, Copy)]
struct Frame {
    quad: RunwayQuad,
    k: f64,
    dir: DVec2,
}

impl Frame {
    fn new(quad: RunwayQuad) -> Self {
        let k = quad.along.length();
        Frame { quad, k, dir: quad.along / k }
    }

    /// The world point `s` metres along from the first end and `r` right of the centreline.
    fn world(&self, s: f64, r: f64) -> DVec2 {
        self.quad.ends[0] + self.quad.along * s + self.quad.right * r
    }

    fn at(&self, s: f64, r: f64) -> [f64; 2] {
        world_to_lng_lat(self.world(s, r).to_array())
    }

    /// Metres along and right of a world point.
    fn metres(&self, p: DVec2) -> DVec2 {
        self.quad.runway_metres(p)
    }

    /// Whether a world point stands on the runway's pavement grown by `margin` metres.
    fn covers(&self, p: DVec2, margin: f64) -> bool {
        let m = self.metres(p);
        (-margin..=self.quad.length_m + margin).contains(&m.x) && m.y.abs() <= 0.5 * self.quad.width_m + margin
    }
}

fn east_north(v: DVec2) -> [f64; 2] {
    [v.x, v.y]
}

/// The colour code of an edge light seen by a pilot rolling towards an end `remaining` metres on,
/// before a displaced threshold (red) or not.
fn edge_colour(remaining: f64, caution: f64, before_threshold: bool) -> [u8; 3] {
    if before_threshold {
        RED
    } else if remaining < caution {
        YELLOW
    } else {
        WHITE
    }
}

/// The colour code of the `index`th centreline light seen by a pilot rolling towards an end
/// `remaining` metres on.
pub fn centre_colour(remaining: f64, index: usize) -> [u8; 3] {
    let red = remaining < CENTRE_RED_M || (remaining < CENTRE_ALTERNATE_M && index % 2 == 1);
    if red { RED } else { WHITE }
}

/// How many lights, evenly apart at most `spacing` metres, span `length` metres (both ends lit).
fn span_count(length: f64, spacing: f64) -> usize {
    (length / spacing).ceil().max(1.0) as usize + 1
}

/// A runway's lights (`plan` for it, `displaced` its ends' displaced thresholds in metres, its
/// approach lights at most `reach` metres out from each threshold).
fn runway_lights(f: &Frame, plan: &Plan, displaced: [f64; 2], reach: [f64; 2], out: &mut Vec<Light>) {
    let l = f.quad.length_m;
    let half = 0.5 * f.quad.width_m;
    let to_b = east_north(f.dir);
    let to_a = east_north(-f.dir);
    let steady = |kind, at, colour, beam| Light { kind, at, height_m: 0.4, colour, beam, flash: None };
    // (a split light whose two colours both matter: from above, the code of the nearer end shows)
    let bias = |s: f64| if s < 0.5 * l { -0.3 } else { 0.3 };

    // edge lights: the colour towards B is what a pilot rolling towards A sees (A `s` metres on)
    let caution = EDGE_CAUTION_M.min(l / 3.0);
    let n = span_count(l, EDGE_SPACING_M);
    for i in 0..n {
        let s = l * i as f64 / (n - 1) as f64;
        let towards_a = edge_colour(s, caution, l - s < displaced[1]);
        let towards_b = edge_colour(l - s, caution, s < displaced[0]);
        for side in [-1.0, 1.0] {
            let beam = Beam::Split { alt: towards_b, toward: to_b, boundary: bias(s) };
            out.push(steady(Kind::Edge, f.at(s, side * (half + EDGE_OUTSIDE_M)), towards_a, beam));
        }
    }

    // the ends: threshold (green, to the approach) and end (red, to the runway) bars
    let across = span_count(2.0 * half, BAR_SPACING_M);
    for (e, &d) in displaced.iter().enumerate() {
        let (s_end, inward, outward) = if e == 0 { (0.0, to_b, to_a) } else { (l, to_a, to_b) };
        let sign = if e == 0 { 1.0 } else { -1.0 };
        for j in 0..across {
            let r = -half + 2.0 * half * j as f64 / (across - 1) as f64;
            if d > 0.0 {
                out.push(steady(Kind::Threshold, f.at(s_end, r), RED, Beam::Split { alt: BLACK, toward: inward, boundary: -0.3 }));
            } else {
                out.push(steady(Kind::Threshold, f.at(s_end, r), GREEN, Beam::Split { alt: RED, toward: outward, boundary: -0.3 }));
            }
        }
        if d > 0.0 {
            // green wing bars outside the edges at the displaced threshold
            for side in [-1.0, 1.0] {
                for j in 0..5 {
                    let r = side * (half + EDGE_OUTSIDE_M + BAR_SPACING_M * j as f64);
                    out.push(steady(Kind::Threshold, f.at(s_end + sign * d, r), GREEN, Beam::Split { alt: BLACK, toward: outward, boundary: -0.3 }));
                }
            }
        }
    }

    // the centreline
    if plan.centreline {
        let c = plan.centre_spacing_m;
        // (a runway's length is its ends' distance: a few centimetres off a whole number of steps)
        let n = (l / c + 0.01).floor() as usize;
        let start = 0.5 * (l - (n - 1) as f64 * c);
        for k in 0..n {
            let s = start + c * k as f64;
            let beam = Beam::Split { alt: centre_colour(l - s, k), toward: to_b, boundary: bias(s) };
            out.push(steady(Kind::Centre, f.at(s, 0.0), centre_colour(s, k), beam));
        }
    }

    // each end's touchdown zone, approach lights, PAPI and strobes
    for e in 0..2 {
        let outward = if e == 0 { -f.dir } else { f.dir };
        let threshold = if e == 0 { displaced[0] } else { l - displaced[1] };
        // (metres in from the threshold and right of the inbound pilot: as `f.at`'s)
        let sign = if e == 0 { 1.0 } else { -1.0 };
        let inside = |x: f64, y: f64| f.at(threshold + sign * x, sign * y);
        let landing = l - displaced[e];
        if plan.touchdown[e] {
            let mut x = TDZ_ROW_M;
            while x <= TDZ_LENGTH_M.min(0.5 * landing) + 1e-6 {
                for side in [-1.0, 1.0] {
                    for j in 0..3 {
                        let y = side * (TDZ_INNER_M + TDZ_LIGHT_SPACING_M * j as f64);
                        out.push(steady(Kind::Touchdown, inside(x, y), WHITE, Beam::Split { alt: BLACK, toward: east_north(outward), boundary: -0.4 }));
                    }
                }
                x += TDZ_ROW_M;
            }
        }
        if plan.papi[e] {
            let aim = if landing >= 2400.0 {
                400.0
            } else if landing >= 1500.0 {
                300.0
            } else {
                (landing / 4.0).min(250.0)
            };
            // left of the inbound pilot: y negative
            for (i, angle) in PAPI_ANGLES_DEG.iter().enumerate() {
                let y = -(half + PAPI_EDGE_M + PAPI_SPACING_M * i as f64);
                let beam = Beam::Papi { red: RED, toward: east_north(outward), tan: angle.to_radians().tan() };
                out.push(Light { kind: Kind::Papi, at: inside(aim, y), height_m: 0.8, colour: WHITE, beam, flash: None });
            }
        }
        if plan.reil[e] {
            for side in [-1.0, 1.0] {
                let flash = Flash { period_s: 0.5, phase: 0.0, duty: 0.08 };
                out.push(Light { kind: Kind::Strobe, at: inside(0.0, side * (half + 12.0)), height_m: 0.8, colour: FLASH_WHITE, beam: Beam::AllRound, flash: Some(flash) });
            }
        }
        // the approach lights, out from the threshold (x metres out, y right of the inbound pilot)
        let outside = |x: f64, y: f64| f.at(threshold - sign * x, sign * y);
        approach_lights(plan.approach[e], &outside, reach[e], out);
    }
}

/// An approach system's lights, placed by `at(metres out from the threshold, metres right)`, those
/// at most `reach` metres out.
pub fn approach_lights(system: Approach, at: &dyn Fn(f64, f64) -> [f64; 2], reach: f64, out: &mut Vec<Light>) {
    let mut all: Vec<(f64, Light)> = Vec::new();
    approach_lights_all(system, &mut |x, y, colour| {
        all.push((x, Light { kind: Kind::Approach, at: at(x, y), height_m: 1.0, colour, beam: Beam::AllRound, flash: None }));
    });
    all.retain(|(x, _)| *x <= reach + 1.0);
    out.extend(all.into_iter().map(|(_, l)| l));
    // the sequenced flashers left, outermost first
    let mut xs: Vec<f64> = flasher_stations(system).into_iter().filter(|x| *x <= reach + 1.0).collect();
    xs.sort_by(|a, b| b.total_cmp(a));
    let n = xs.len();
    for (i, x) in xs.iter().enumerate() {
        out.push(Light { kind: Kind::Strobe, at: at(*x, 0.0), height_m: 2.0, colour: FLASH_WHITE, beam: Beam::AllRound, flash: Some(rabbit_flash(i, n)) });
    }
}

/// Where an approach system's sequenced flashers stand, metres out from the threshold.
pub fn flasher_stations(system: Approach) -> Vec<f64> {
    let station = 100.0 * FT;
    match system {
        Approach::Malsr => (8..=12).map(|k| 2.0 * station * f64::from(k)).collect(),
        Approach::Alsf2 => (10..=24).map(|k| station * f64::from(k)).collect(),
        _ => Vec::new(),
    }
}

/// An approach system's steady lights, each as `light(metres out, metres right, colour)`.
fn approach_lights_all(system: Approach, light: &mut dyn FnMut(f64, f64, [u8; 3])) {
    // a barrette of `n` lights `spacing` apart across, centred on `y`
    fn barrette(light: &mut dyn FnMut(f64, f64, [u8; 3]), x: f64, y: f64, n: usize, spacing: f64, colour: [u8; 3]) {
        for j in 0..n {
            light(x, y + (j as f64 - 0.5 * (n - 1) as f64) * spacing, colour);
        }
    }
    // a crossbar from `inner` to `outer` metres either side, lights `spacing` apart
    fn crossbar(light: &mut dyn FnMut(f64, f64, [u8; 3]), x: f64, inner: f64, outer: f64, spacing: f64) {
        let mut y = inner;
        while y <= outer + 1e-6 {
            light(x, y, APPROACH_WHITE);
            light(x, -y, APPROACH_WHITE);
            y += spacing;
        }
    }
    // red side barrettes at the touchdown zone's lights' offset
    fn side_rows(light: &mut dyn FnMut(f64, f64, [u8; 3]), xs: impl Iterator<Item = f64>) {
        for x in xs {
            for side in [-1.0, 1.0] {
                barrette(light, x, side * (TDZ_INNER_M + TDZ_LIGHT_SPACING_M), 3, TDZ_LIGHT_SPACING_M, RED);
            }
        }
    }
    let station = 100.0 * FT;
    match system {
        Approach::None => {}
        Approach::Simple => {
            for k in 1..=7 {
                light(60.0 * f64::from(k), 0.0, APPROACH_WHITE);
            }
            crossbar(light, 300.0, 3.0, 9.0, 3.0);
        }
        Approach::CalvertI | Approach::CalvertII => {
            let cat2 = system == Approach::CalvertII;
            for k in 1..=30 {
                let x = 30.0 * f64::from(k);
                if cat2 && x <= 300.0 {
                    barrette(light, x, 0.0, 5, 1.0, APPROACH_WHITE);
                } else {
                    // distance coding: one light, two, three by the third of the system
                    let n = 1 + ((x - 1.0) / 300.0).floor() as usize;
                    barrette(light, x, 0.0, n, 1.5, APPROACH_WHITE);
                }
            }
            for (x, half) in [(150.0, 8.0), (300.0, 15.0), (450.0, 18.0), (600.0, 21.0), (750.0, 24.0)] {
                crossbar(light, x, 3.0, half, 2.7);
            }
            if cat2 {
                side_rows(light, (1..=9).map(|k| 30.0 * f64::from(k)));
            }
        }
        Approach::Malsr => {
            for k in 1..=7 {
                barrette(light, 2.0 * station * f64::from(k), 0.0, 5, 1.05, APPROACH_WHITE);
            }
            crossbar(light, 10.0 * station, 3.0, 10.5, 1.5);
        }
        Approach::Alsf2 => {
            for k in 1..=24 {
                barrette(light, station * f64::from(k), 0.0, 5, 1.05, APPROACH_WHITE);
            }
            crossbar(light, 5.0 * station, 3.0, 7.5, 1.5);
            crossbar(light, 10.0 * station, 3.0, 15.0, 1.5);
            side_rows(light, (1..=9).map(|k| station * f64::from(k)));
        }
    }
}

/// The `i`th of `n` sequenced flashers' flash (the outermost the 0th): on for a step of the
/// rabbit's clock as the run passes it ([`RABBIT_PERIOD_S`], [`RABBIT_STEPS`], [`RABBIT_SWEEP`]).
pub fn rabbit_flash(i: usize, n: usize) -> Flash {
    let steps = f64::from(RABBIT_STEPS);
    let step = (i as f64 * RABBIT_SWEEP * steps / n.max(1) as f64).floor();
    Flash { period_s: RABBIT_PERIOD_S, phase: (-step / steps).rem_euclid(1.0), duty: 1.0 / steps }
}

/// How far out `system` may reach from the threshold `at(0, 0)` before it runs over another
/// runway (within 30 m of its pavement) of `others`: its length, or where it meets one.
fn approach_reach(system: Approach, at: &dyn Fn(f64) -> DVec2, others: &[Frame]) -> f64 {
    let length = system.length_m();
    let mut x = 30.0;
    while x <= length + 1e-6 {
        let p = at(x);
        if others.iter().any(|o| o.covers(p, 30.0)) {
            return x - 30.0;
        }
        x += 30.0;
    }
    length
}

/// The lights of `runways` and of the taxi `lines` among them.
pub fn build(runways: &[Runway], lines: &[TaxiLine]) -> Vec<Light> {
    let frames: Vec<(Frame, &Runway)> =
        runways.iter().filter(|r| r.lighted != Some(false)).filter_map(|r| RunwayQuad::of(r).map(|q| (Frame::new(q), r))).collect();
    let mut out = Vec::new();
    for (i, (f, r)) in frames.iter().enumerate() {
        let l = f.quad.length_m;
        let displaced = [0, 1].map(|e| (r.ends[e].displaced_ft.max(0.0) * FT).min(0.4 * l));
        let faa = faa_region(world_to_lng_lat(f.quad.ends[0].to_array()));
        let mut plan = plan(l, f.quad.width_m, faa);
        // an approach system that would run over another runway stops short, or is left out (with
        // strobes instead) when it would lose more than half of itself
        let others: Vec<Frame> = frames.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, o)| o.0).collect();
        let reach = [0, 1].map(|e| {
            let system = plan.approach[e];
            let (threshold, out_dir) = if e == 0 { (displaced[0], -f.dir) } else { (l - displaced[1], f.dir) };
            let origin = f.world(threshold, 0.0);
            let reach = approach_reach(system, &|x| origin + out_dir * (x * f.k), &others);
            if system != Approach::None && reach < 0.5 * system.length_m() {
                plan.approach[e] = Approach::None;
                plan.reil[e] = true;
            }
            reach
        });
        runway_lights(f, &plan, displaced, reach, &mut out);
    }
    let quads: Vec<Frame> = frames.iter().map(|(f, _)| *f).collect();
    taxi_lights(&quads, lines, &mut out);
    guard_lights(&frames, lines, &mut out);
    out
}

/// A taxi line in metres: its points (east, north from the frame's origin), and at each point
/// whether the line bends there tighter than [`CURVE_RADIUS_M`].
struct Path {
    points: Vec<DVec2>,
    curved: Vec<bool>,
    /// Arc length at each point.
    at: Vec<f64>,
}

impl Path {
    fn new(points: Vec<DVec2>) -> Self {
        let mut at = vec![0.0; points.len()];
        for i in 1..points.len() {
            at[i] = at[i - 1] + (points[i] - points[i - 1]).length();
        }
        let mut curved = vec![false; points.len()];
        for i in 1..points.len().saturating_sub(1) {
            let (a, b) = (points[i] - points[i - 1], points[i + 1] - points[i]);
            let (la, lb) = (a.length(), b.length());
            if la < 1e-6 || lb < 1e-6 {
                continue;
            }
            let turn = (a.dot(b) / (la * lb)).clamp(-1.0, 1.0).acos();
            // the radius of a circle through the bend's neighbouring halves
            curved[i] = turn > 1e-3 && 0.5 * (la + lb) / turn < CURVE_RADIUS_M;
        }
        Path { points, curved, at }
    }

    fn length(&self) -> f64 {
        self.at.last().copied().unwrap_or(0.0)
    }

    /// The point `s` metres along, and the unit direction there.
    fn point(&self, s: f64) -> (DVec2, DVec2) {
        let i = self.at.partition_point(|a| *a <= s).clamp(1, self.points.len() - 1);
        let (a, b) = (self.points[i - 1], self.points[i]);
        let len = self.at[i] - self.at[i - 1];
        let t = if len > 1e-9 { ((s - self.at[i - 1]) / len).clamp(0.0, 1.0) } else { 0.0 };
        (a.lerp(b, t), (b - a).normalize_or(DVec2::X))
    }

    /// Whether the line bends within `near` metres of `s`.
    fn curved_near(&self, s: f64, near: f64) -> bool {
        self.at.iter().zip(&self.curved).any(|(a, c)| *c && (a - s).abs() <= near)
    }

    /// Places along it: from half a straight step in, `steps[0]` apart, `steps[1]` near bends.
    fn walk(&self, steps: [f64; 2]) -> Vec<f64> {
        let length = self.length();
        let mut out = Vec::new();
        let mut s = 0.5 * steps[1].min(length);
        while s <= length {
            out.push(s);
            s += if self.curved_near(s, steps[0]) { steps[1] } else { steps[0] };
        }
        out
    }
}

/// Points in a grid of cells, to find those near a place.
struct Near {
    cell: f64,
    cells: HashMap<(i64, i64), Vec<DVec2>>,
}

impl Near {
    fn new(cell: f64) -> Self {
        Near { cell, cells: HashMap::new() }
    }

    fn key(&self, p: DVec2) -> (i64, i64) {
        ((p.x / self.cell).floor() as i64, (p.y / self.cell).floor() as i64)
    }

    /// Whether a point lies within `r` (at most the cell) of `p`.
    fn any_within(&self, p: DVec2, r: f64) -> bool {
        let (x, y) = self.key(p);
        (x - 1..=x + 1).any(|i| (y - 1..=y + 1).any(|j| self.cells.get(&(i, j)).is_some_and(|v| v.iter().any(|q| q.distance_squared(p) < r * r))))
    }

    fn add(&mut self, p: DVec2) {
        let k = self.key(p);
        self.cells.entry(k).or_default().push(p);
    }
}

/// Segments in a grid of cells, to find those near a place.
struct Segments {
    cell: f64,
    cells: HashMap<(i64, i64), Vec<(DVec2, DVec2)>>,
}

impl Segments {
    fn new(cell: f64) -> Self {
        Segments { cell, cells: HashMap::new() }
    }

    fn add(&mut self, a: DVec2, b: DVec2) {
        let (lo, hi) = (a.min(b), a.max(b));
        let c = self.cell;
        for i in (lo.x / c).floor() as i64..=(hi.x / c).floor() as i64 {
            for j in (lo.y / c).floor() as i64..=(hi.y / c).floor() as i64 {
                self.cells.entry((i, j)).or_default().push((a, b));
            }
        }
    }

    /// Whether a segment passes within `r` (at most the cell) of `p`.
    fn any_within(&self, p: DVec2, r: f64) -> bool {
        let (x, y) = ((p.x / self.cell).floor() as i64, (p.y / self.cell).floor() as i64);
        (x - 1..=x + 1).any(|i| {
            (y - 1..=y + 1).any(|j| {
                self.cells.get(&(i, j)).is_some_and(|v| {
                    v.iter().any(|(a, b)| {
                        let d = *b - *a;
                        let t = if d.length_squared() > 1e-12 { ((p - *a).dot(d) / d.length_squared()).clamp(0.0, 1.0) } else { 0.0 };
                        (*a + d * t).distance_squared(p) < r * r
                    })
                })
            })
        })
    }
}

/// The half width of a taxiway near a runway `width_m` wide (ICAO code E's 23 m by the widest
/// runways, 18 m by medium ones, 15 m else), metres.
pub fn taxiway_half_width(width_m: f64) -> f64 {
    match width_m {
        w if w >= 44.0 => 11.5,
        w if w >= 29.0 => 9.0,
        _ => 7.5,
    }
}

/// The taxi lines' centreline and edge lights.
fn taxi_lights(runways: &[Frame], lines: &[TaxiLine], out: &mut Vec<Light>) {
    let lines: Vec<&TaxiLine> = lines.iter().filter(|l| l.kind != TaxiKind::Runway && l.points.len() >= 2).collect();
    let Some(first) = lines.first().map(|l| DVec2::from(lng_lat_to_world(l.points[0]))) else { return };
    // a frame in metres round the first point (east, north)
    let k = 512.0 / (rustradar_core::geo::EARTH_CIRCUMFERENCE_M * world_to_lng_lat(first.to_array())[1].to_radians().cos());
    let to_m = |p: [f64; 2]| {
        let mut w = DVec2::from(lng_lat_to_world(p)) - first;
        w.x -= 512.0 * (w.x / 512.0).round();
        w / k
    };
    let to_world = |m: DVec2| first + m * k;
    let at = |m: DVec2| world_to_lng_lat(to_world(m).to_array());
    let paths: Vec<(Path, &TaxiLine)> = lines.iter().map(|l| (Path::new(l.points.iter().map(|p| to_m(*p)).collect()), *l)).collect();
    let mut segments = Segments::new(40.0);
    for (p, _) in &paths {
        for w in p.points.windows(2) {
            segments.add(w[0], w[1]);
        }
    }
    // the nearest runway to a place: its frame
    let nearest = |p: DVec2| {
        runways.iter().min_by(|a, b| {
            let d = |f: &Frame| (to_m(world_to_lng_lat(f.world(0.5 * f.quad.length_m, 0.0).to_array())) - p).length();
            d(a).total_cmp(&d(b))
        })
    };
    let on_runway = |w: DVec2, margin: f64| runways.iter().any(|f| f.covers(w, margin));
    let mut centres = Near::new(20.0);
    let mut edges = Near::new(20.0);
    for (path, line) in &paths {
        if path.length() < 1.0 {
            continue;
        }
        let near = nearest(path.points[path.points.len() / 2]);
        let half = near.map_or(9.0, |f| taxiway_half_width(f.quad.width_m));
        // centreline: green, green and yellow by turns across a runway's strip, none on it
        let apron = line.kind == TaxiKind::Taxilane;
        for (i, s) in path.walk(TAXI_CENTRE_M).into_iter().enumerate() {
            let (p, _) = path.point(s);
            let w = to_world(p);
            if on_runway(w, 1.0) || centres.any_within(p, 0.4 * TAXI_CENTRE_M[1]) {
                continue;
            }
            centres.add(p);
            let in_strip = runways.iter().any(|f| {
                let m = f.metres(w);
                (0.0..=f.quad.length_m).contains(&m.x) && m.y.abs() < hold_distance(f.quad.width_m)
            });
            let colour = if in_strip && i % 2 == 1 { YELLOW } else { TAXI_GREEN };
            let kind = if apron { Kind::ApronCentre } else { Kind::TaxiCentre };
            out.push(Light { kind, at: at(p), height_m: 0.2, colour, beam: Beam::AllRound, flash: None });
        }
        if apron {
            continue;
        }
        // edges: blue, either side, not on another taxiway's or a runway's pavement
        for s in path.walk(TAXI_EDGE_M) {
            let (p, dir) = path.point(s);
            let normal = DVec2::new(dir.y, -dir.x);
            for side in [-1.0, 1.0] {
                let q = p + normal * (side * (half + TAXI_EDGE_OUTSIDE_M));
                if segments.any_within(q, half + 0.5) || on_runway(to_world(q), 8.0) || edges.any_within(q, 0.5 * TAXI_EDGE_M[1]) {
                    continue;
                }
                edges.add(q);
                out.push(Light { kind: Kind::TaxiEdge, at: at(q), height_m: 0.3, colour: BLUE, beam: Beam::AllRound, flash: None });
            }
        }
    }
}

/// Runway guard lights: a pair of yellow lights flashing in turn either side of each taxiway where
/// it holds short of a runway.
fn guard_lights(frames: &[(Frame, &Runway)], lines: &[TaxiLine], out: &mut Vec<Light>) {
    for (f, _) in frames {
        let half = taxiway_half_width(f.quad.width_m) + TAXI_EDGE_OUTSIDE_M;
        for (p, _) in hold_points(&f.quad, lines) {
            for (side, phase) in [(-1.0, 0.0), (1.0, 0.5)] {
                let w = p + f.quad.along * (side * half);
                let flash = Flash { period_s: 1.2, phase, duty: 0.5 };
                out.push(Light { kind: Kind::Guard, at: world_to_lng_lat(w.to_array()), height_m: 0.6, colour: YELLOW, beam: Beam::AllRound, flash: Some(flash) });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use rustradar_core::model::RunwayEnd;

    use super::*;

    const M_PER_DEG: f64 = rustradar_core::geo::EARTH_CIRCUMFERENCE_M / 360.0;

    fn end(ident: &str, lat: f64, lon: f64, displaced_ft: f64) -> RunwayEnd {
        RunwayEnd { ident: ident.into(), lat, lon, elevation_ft: None, displaced_ft }
    }

    /// A runway `length` metres long east from `[lon, lat]`, `width` metres wide.
    fn runway(lon: f64, lat: f64, length: f64, width: f64) -> Runway {
        let dlon = length / (M_PER_DEG * lat.to_radians().cos());
        Runway {
            length_ft: Some(length / FT),
            width_ft: Some(width / FT),
            surface: "ASP".into(),
            ends: [end("09", lat, lon, 0.0), end("27", lat, lon + dlon, 0.0)],
            lighted: None,
        }
    }

    /// Metres east and north of `[lon, lat]` from `[lon0, lat0]`.
    fn metres([lon0, lat0]: [f64; 2], [lon, lat]: [f64; 2]) -> DVec2 {
        DVec2::new((lon - lon0) * M_PER_DEG * lat0.to_radians().cos(), (lat - lat0) * M_PER_DEG)
    }

    fn of(lights: &[Light], kind: Kind) -> Vec<Light> {
        lights.iter().filter(|l| l.kind == kind).copied().collect()
    }

    /// The colour seen by a pilot rolling west (towards the first end) and east.
    fn colours(light: &Light) -> ([u8; 3], [u8; 3]) {
        match light.beam {
            Beam::Split { alt, toward, .. } => {
                assert!(toward[0] > 0.99, "the colour is the one shown east: {toward:?}");
                (light.colour, alt)
            }
            _ => (light.colour, light.colour),
        }
    }

    /// A 3000 m by 45 m runway (ICAO, at 60° N): edge lights every 60 m both sides, yellow over
    /// the last 600 m one way; the centreline every 15 m, red over the last 300 m and red and
    /// white by turns before that; touchdown zone barrettes; threshold bars green one way and red
    /// the other; Calvert Cat II approach lights; PAPI.
    #[test]
    fn a_long_wide_runway_has_every_runway_light() {
        let origin = [18.0, 60.0];
        let lights = build(&[runway(origin[0], origin[1], 3000.0, 45.0)], &[]);
        let m = |l: &Light| metres(origin, l.at);
        // edges: 51 a side, 60 m apart, 24 m off the centreline
        let edges = of(&lights, Kind::Edge);
        assert_eq!(edges.len(), 2 * 51);
        let north: Vec<DVec2> = edges.iter().map(m).filter(|p| p.y > 0.0).collect();
        assert_eq!(north.len(), 51);
        for w in north.windows(2) {
            assert!(((w[1].x - w[0].x) - 60.0).abs() < 0.5, "{w:?}");
        }
        assert!(north.iter().all(|p| (p.y - 24.0).abs() < 0.5), "{north:?}");
        for e in &edges {
            let x = m(e).x;
            let (west, east) = colours(e);
            assert_eq!(west, if x < 600.0 { YELLOW } else { WHITE }, "at {x}");
            assert_eq!(east, if x > 2400.0 { YELLOW } else { WHITE }, "at {x}");
        }
        // the centreline: 200 lights 15 m apart
        let centre = of(&lights, Kind::Centre);
        assert_eq!(centre.len(), 200);
        let xs: Vec<f64> = centre.iter().map(|l| m(l).x).collect();
        assert!((xs[0] - 7.5).abs() < 0.5 && (xs[199] - 2992.5).abs() < 0.5, "{} {}", xs[0], xs[199]);
        for (l, x) in centre.iter().zip(&xs) {
            let (west, _) = colours(l);
            if *x < 300.0 {
                assert_eq!(west, RED, "{x}");
            } else if *x > 900.0 {
                assert_eq!(west, WHITE, "{x}");
            }
        }
        let alternating: Vec<[u8; 3]> = centre.iter().zip(&xs).filter(|(_, x)| (300.0..900.0).contains(*x)).map(|(l, _)| l.colour).collect();
        assert_eq!(alternating.len(), 40);
        assert!(alternating.windows(2).all(|w| w[0] != w[1]), "red and white by turns");
        // touchdown zone: 30 rows each end, 3 lights a side
        assert_eq!(of(&lights, Kind::Touchdown).len(), 2 * 30 * 6);
        // threshold bars: 16 lights across each end, green outwards, red inwards
        let bars = of(&lights, Kind::Threshold);
        assert_eq!(bars.len(), 2 * 16);
        for b in &bars {
            let Beam::Split { alt, toward, .. } = b.beam else { panic!("split") };
            assert_eq!((b.colour, alt), (GREEN, RED));
            assert!((m(b).x < 1.0 && toward[0] < -0.99) || (m(b).x > 2999.0 && toward[0] > 0.99));
        }
        // Calvert II: no flashers, 900 m out, red side barrettes
        assert!(of(&lights, Kind::Strobe).is_empty());
        let approach = of(&lights, Kind::Approach);
        let west = approach.iter().map(|l| m(l).x).fold(0.0, f64::min);
        assert!((west + 900.0).abs() < 1.0, "{west}");
        assert_eq!(approach.iter().filter(|l| l.colour == RED).count(), 2 * 9 * 2 * 3);
        // PAPI: four boxes an end, left of the inbound pilot (south of the westbound... north of
        // the eastbound runway's first end), 15 m out from the edge and 9 m apart
        let papi = of(&lights, Kind::Papi);
        assert_eq!(papi.len(), 8);
        let west_papi: Vec<DVec2> = papi.iter().map(m).filter(|p| p.x < 1500.0).collect();
        assert!(west_papi.iter().all(|p| (p.x - 400.0).abs() < 0.5 && p.y > 0.0), "{west_papi:?}");
        let ys: Vec<f64> = west_papi.iter().map(|p| p.y).collect();
        assert!(ys.iter().zip([37.5, 46.5, 55.5, 64.5]).all(|(y, want)| (y - want).abs() < 0.5), "{ys:?}");
    }

    /// PAPI boxes: white from above their angle, red below, seen out along the approach; on a 3°
    /// path two of four are white.
    #[test]
    fn papi_boxes_show_two_white_on_the_glide_path() {
        let lights = build(&[runway(18.0, 60.0, 2500.0, 45.0)], &[]);
        let papi: Vec<Light> = of(&lights, Kind::Papi).into_iter().filter(|l| l.at[0] < 18.02).collect();
        assert_eq!(papi.len(), 4);
        let white = |deg: f64| {
            papi.iter()
                .filter(|l| {
                    let Beam::Papi { toward, tan, red } = l.beam else { panic!("papi") };
                    assert_eq!((l.colour, red), (WHITE, RED));
                    assert!(toward[0] < -0.99, "aimed west, out along the approach");
                    deg.to_radians().tan() > tan
                })
                .count()
        };
        assert_eq!(white(3.0), 2);
        assert_eq!(white(2.0), 0);
        assert_eq!(white(4.0), 4);
        assert_eq!(white(2.7), 1);
    }

    /// In the Americas, ALSF-2 with its rabbit: 15 sequenced flashers from 1000 ft to 2400 ft out
    /// from each threshold, each on for one step of its clock, the outermost first, the run over
    /// most of the half second; a medium runway MALSR with 5; a short one strobes at its ends.
    #[test]
    fn faa_runways_have_alsf2_and_malsr_with_a_rabbit() {
        let origin = [-122.4, 37.6];
        let lights = build(&[runway(origin[0], origin[1], 3000.0, 60.0)], &[]);
        let flashers = of(&lights, Kind::Strobe);
        assert_eq!(flashers.len(), 2 * 15);
        let mut west: Vec<(f64, Flash)> = flashers.iter().map(|l| (metres(origin, l.at).x, l.flash.expect("flashes"))).filter(|(x, _)| *x < 0.0).collect();
        west.sort_by(|a, b| a.0.total_cmp(&b.0));
        assert!((west[0].0 + 2400.0 * FT).abs() < 1.0 && (west[14].0 + 1000.0 * FT).abs() < 1.0, "{west:?}");
        // the outermost lights first: each comes on at or after the one outside it
        let on = |f: &Flash| ((1.0 - f.phase).rem_euclid(1.0) * f64::from(RABBIT_STEPS)).round();
        for w in west.windows(2) {
            assert!(on(&w[1].1) >= on(&w[0].1), "{w:?}");
            assert_eq!(w[1].1.period_s, RABBIT_PERIOD_S);
            assert!((w[1].1.duty - 1.0 / f64::from(RABBIT_STEPS)).abs() < 1e-12);
        }
        assert_eq!(on(&west[0].1), 0.0);
        assert!(on(&west[14].1) >= 9.0, "{}", on(&west[14].1));
        // a crossbar at 1000 ft, red side rows
        let approach = of(&lights, Kind::Approach);
        assert!(approach.iter().any(|l| { let p = metres(origin, l.at); (p.x + 1000.0 * FT).abs() < 1.0 && p.y.abs() > 14.0 }));
        assert_eq!(approach.iter().filter(|l| l.colour == RED).count(), 2 * 9 * 2 * 3);
        // medium: MALSR, 5 flashers an end
        let medium = build(&[runway(origin[0], origin[1], 2000.0, 45.0)], &[]);
        assert_eq!(of(&medium, Kind::Strobe).len(), 2 * 5);
        assert!(of(&medium, Kind::Touchdown).is_empty() && of(&medium, Kind::Centre).is_empty());
        // short: simple approach lights and strobes at the threshold, synchronised
        let short = build(&[runway(origin[0], origin[1], 1000.0, 30.0)], &[]);
        let strobes = of(&short, Kind::Strobe);
        assert_eq!(strobes.len(), 4);
        assert!(strobes.iter().all(|l| l.flash == Some(Flash { period_s: 0.5, phase: 0.0, duty: 0.08 })));
        // ICAO style is chosen by the place
        assert!(faa_region([-122.4, 37.6]) && faa_region([-79.6, 43.7]) && !faa_region([18.0, 60.0]) && !faa_region([-58.5, -34.8]));
    }

    /// Unlit and unpaved runways have none; a runway lit or not known to be unlit has them.
    #[test]
    fn unlit_runways_have_no_lights() {
        let lit = runway(18.0, 60.0, 2000.0, 45.0);
        assert!(!build(std::slice::from_ref(&lit), &[]).is_empty());
        assert!(!build(&[Runway { lighted: Some(true), ..lit.clone() }], &[]).is_empty());
        assert!(build(&[Runway { lighted: Some(false), ..lit.clone() }], &[]).is_empty());
        assert!(build(&[Runway { surface: "GRS".into(), ..lit }], &[]).is_empty());
    }

    /// A displaced threshold: the edge lights before it red to the approach, green wing bars at
    /// it, a red end bar at the runway's end seen from the runway only.
    #[test]
    fn a_displaced_threshold_has_wing_bars_and_red_edges_before_it() {
        let mut r = runway(18.0, 60.0, 2500.0, 45.0);
        r.ends[0].displaced_ft = 300.0 / FT;
        let origin = [18.0, 60.0];
        let lights = build(&[r], &[]);
        for e in of(&lights, Kind::Edge) {
            let x = metres(origin, e.at).x;
            let (_, east) = colours(&e);
            if x < 299.0 {
                assert_eq!(east, RED, "before the threshold at {x}");
            }
        }
        let bars = of(&lights, Kind::Threshold);
        let wings: Vec<&Light> = bars.iter().filter(|l| (metres(origin, l.at).x - 300.0).abs() < 1.0).collect();
        assert_eq!(wings.len(), 10);
        assert!(wings.iter().all(|l| l.colour == GREEN && metres(origin, l.at).y.abs() > 22.5));
        let end: Vec<&Light> = bars.iter().filter(|l| metres(origin, l.at).x.abs() < 1.0).collect();
        assert_eq!(end.len(), 16);
        assert!(end.iter().all(|l| l.colour == RED && matches!(l.beam, Beam::Split { alt: BLACK, toward, .. } if toward[0] > 0.99)));
        // the touchdown zone starts at the displaced threshold
        let first_tdz = of(&lights, Kind::Touchdown).iter().map(|l| metres(origin, l.at).x).filter(|x| *x < 1250.0).fold(f64::MAX, f64::min);
        assert!((first_tdz - 330.0).abs() < 1.0, "{first_tdz}");
    }

    /// Approach lights that would run over a crossing runway stop short of it, or are left out
    /// (strobes instead) when they would lose most of their length.
    #[test]
    fn approach_lights_stop_short_of_another_runway() {
        let origin = [18.0, 60.0];
        let main = runway(origin[0], origin[1], 3000.0, 45.0);
        // a north-south runway 600 m west of the first end
        let x = -600.0 / (M_PER_DEG * 60f64.to_radians().cos());
        let cross = Runway {
            ends: [end("18", 60.0 + 1500.0 / M_PER_DEG, 18.0 + x, 0.0), end("36", 60.0 - 1500.0 / M_PER_DEG, 18.0 + x, 0.0)],
            ..runway(origin[0], origin[1], 3000.0, 45.0)
        };
        let lights = build(&[main.clone(), cross], &[]);
        let west = of(&lights, Kind::Approach).iter().map(|l| metres(origin, l.at)).filter(|p| p.y.abs() < 30.0 && p.x < 0.0).map(|p| p.x).fold(0.0, f64::min);
        assert!(west > -600.0 + 22.5 + 30.0 - 1.0 && west < -500.0, "{west}");
        // the cross runway 200 m out: none, strobes instead
        let x = -200.0 / (M_PER_DEG * 60f64.to_radians().cos());
        let near = Runway { ends: [end("18", 60.0 + 1500.0 / M_PER_DEG, 18.0 + x, 0.0), end("36", 60.0 - 1500.0 / M_PER_DEG, 18.0 + x, 0.0)], ..main.clone() };
        let lights = build(&[main, near], &[]);
        assert!(!of(&lights, Kind::Approach).iter().any(|l| { let p = metres(origin, l.at); p.x < -10.0 && p.x > -150.0 && p.y.abs() < 5.0 }));
        assert!(of(&lights, Kind::Strobe).iter().any(|l| metres(origin, l.at).x.abs() < 1.0));
    }

    /// A taxiway 1 km north of a runway: green centreline lights every 30 m, blue edge lights
    /// every 60 m 13 m either side; one running into the runway: none on it, green and yellow by
    /// turns in its strip; at a T junction no edge light stands in the mouth of the side taxiway.
    #[test]
    fn taxiways_have_green_centrelines_and_blue_edges() {
        let origin = [18.0, 60.0];
        let r = runway(origin[0], origin[1], 3000.0, 45.0);
        let at = |x: f64, y: f64| [origin[0] + x / (M_PER_DEG * 60f64.to_radians().cos()), origin[1] + y / M_PER_DEG];
        let line = |pts: &[(f64, f64)]| TaxiLine { kind: TaxiKind::Taxiway, r#ref: None, points: pts.iter().map(|&(x, y)| at(x, y)).collect() };
        // a parallel taxiway 1 km north, a link from it down across the runway, a stub north
        let lines = vec![line(&[(500.0, 1000.0), (1100.0, 1000.0)]), line(&[(800.0, 1000.0), (800.0, 0.0), (800.0, -200.0)]), line(&[(1000.0, 1000.0), (1000.0, 1300.0)])];
        let lights = build(std::slice::from_ref(&r), &lines);
        let m = |l: &Light| metres(origin, l.at);
        let centre: Vec<DVec2> = of(&lights, Kind::TaxiCentre).iter().map(m).collect();
        let parallel: Vec<f64> = centre.iter().filter(|p| (p.y - 1000.0).abs() < 0.5).map(|p| p.x).collect();
        assert!((19..=21).contains(&parallel.len()), "{parallel:?}");
        // none on the runway, which is 22.5 m either side of y = 0
        assert!(!centre.iter().any(|p| p.y.abs() < 23.5 && (0.0..3000.0).contains(&p.x)), "{centre:?}");
        // the link's lights within the strip (75 m) alternate green and yellow
        let strip: Vec<Light> = of(&lights, Kind::TaxiCentre).into_iter().filter(|l| m(l).y.abs() < 75.0).collect();
        assert!(strip.iter().any(|l| l.colour == YELLOW) && strip.iter().any(|l| l.colour == TAXI_GREEN), "{strip:?}");
        // edges: either side of the parallel taxiway, 13 m off it, 60 m apart
        let edges: Vec<DVec2> = of(&lights, Kind::TaxiEdge).iter().map(m).collect();
        let north: Vec<f64> = edges.iter().filter(|p| (p.y - 1013.0).abs() < 0.5).map(|p| p.x).collect();
        let south: Vec<f64> = edges.iter().filter(|p| (p.y - 987.0).abs() < 0.5).map(|p| p.x).collect();
        assert!(north.len() >= 7 && south.len() >= 7, "{north:?} {south:?}");
        // no edge light in the mouths: the link (x = 800) south, the stub (x = 1000) north
        assert!(!south.iter().any(|x| (x - 800.0).abs() < 11.0), "{south:?}");
        assert!(!north.iter().any(|x| (x - 1000.0).abs() < 11.0), "{north:?}");
        // none on the runway's pavement or near it
        assert!(!edges.iter().any(|p| p.y.abs() < 30.0 && (0.0..3000.0).contains(&p.x)));
        // guard lights: a flashing pair where the link holds short, each side of the runway
        let guards = of(&lights, Kind::Guard);
        assert_eq!(guards.len(), 4, "{guards:?}");
        assert!(guards.iter().all(|g| g.colour == YELLOW && g.flash.is_some_and(|f| f.duty == 0.5)));
    }

    /// Taxi lines close up their lights on curves: a quarter circle of 100 m radius gets them every
    /// 15 m.
    #[test]
    fn curves_have_closer_lights() {
        let points: Vec<DVec2> = (0..=18).map(|i| {
            let a = f64::from(i) * 5f64.to_radians();
            DVec2::new(100.0 * a.sin(), 100.0 * (1.0 - a.cos()))
        }).collect();
        let path = Path::new(points);
        let walk = path.walk(TAXI_CENTRE_M);
        let length = path.length();
        assert!((length - 157.0).abs() < 1.0, "{length}");
        assert!((10..=11).contains(&walk.len()), "{walk:?}");
        let straight = Path::new(vec![DVec2::ZERO, DVec2::new(300.0, 0.0)]);
        assert_eq!(straight.walk(TAXI_CENTRE_M).len(), 10);
    }
}

