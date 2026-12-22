//! The aircraft's own lights on the realistic map (night above all): the red, green and white
//! navigation lights, the white wingtip strobes, the red anti-collision beacons and the landing and
//! taxi lights, with the pool a low aircraft's landing lights throw on the ground ahead of it.
//! Plain data: the map's `layers::aircraft::lights` places them on each aircraft drawn as a mesh
//! and draws them as glows.
//!
//! - **Where** ([`Spots`]): worked out once per airframe from its mesh ([`spots`]: the vertices in
//!   model metres, nose +y, right wing +x, up +z), with no table per type: the wingtips are the
//!   outermost vertices across; the fuselage is measured a little behind the nose (its half-width,
//!   its top and bottom); the tail light is at the aftmost point of the fuselage below its top (not
//!   the fin, not the tailplane); the beacons on the top and the belly of the fuselage over the
//!   wing; the landing lights on the wing roots' leading edges; the taxi light on the nose gear.
//!   Helicopters have no wingtips: their navigation lights go on the fuselage's sides
//!   ([`Airframe::Rotorcraft`]); balloons, gliders and ground vehicles get none.
//! - **When** ([`Switches::of`], from the motion model's phase and height): all off while parked;
//!   navigation lights and beacons whenever the engines run (taxiing, rolling, flying); strobes on
//!   the runway and in the air; landing lights on the take-off and landing rolls and in the air
//!   below [`LANDING_LIGHTS_BELOW_M`]; the taxi light while the gear is down.
//! - **How they flash** ([`STROBES`], [`BEACONS`], [`lit`]): every [`CYCLE_S`] seconds the strobes
//!   flash twice, quickly, then the beacons once, while the strobes are dark, each aircraft on a
//!   cycle of its own ([`phase_of`]: one of [`PHASES`] offsets, so a sky of aircraft does not flash
//!   in step, nor ask for a frame at every millisecond).

use glam::DVec2;
use rustradar_core::motion::aircraft::{Phase, Pose};
use rustradar_core::num::clamp01;

use crate::airport_paint::RunwayQuad;

use crate::airfield_lights::Flash;
use crate::aircraft_models::ModelKind;

/// The strobes' and beacons' cycle, seconds.
pub const CYCLE_S: f64 = 1.2;
/// Each strobe's flashes in a cycle: when each comes on (a share of the cycle) and for how long.
pub const STROBES: [(f64, f64); 2] = [(0.0, 0.045), (0.14, 0.045)];
/// The beacons' flash in a cycle (top, belly): after the strobes, apart from each other a little.
pub const BEACONS: [(f64, f64); 2] = [(0.48, 0.11), (0.56, 0.11)];
/// How many different offsets an aircraft's cycle may start at ([`phase_of`]).
pub const PHASES: u32 = 16;
/// The landing lights are on below this height, metres: 10 000 feet, as the airlines' rule. (The
/// motion model's height is over the field near an airport, so at a high field such as La Paz
/// they stay on up to 10 000 feet over its ground rather than over the sea: near enough.)
pub const LANDING_LIGHTS_BELOW_M: f64 = 3050.0;
/// The landing lights' light shows on the ground below this height, metres (fading in as the
/// aircraft comes down: [`pools`])...
pub const POOL_BELOW_M: f64 = 55.0;
/// ...as a fan from the nose out: overlapping pools, each `[where it starts past the nose, half
/// its length, half its width, how bright]` (metres), small and bright at the nose, longer, wider
/// and dimmer further out, nested so that their sum runs smoothly (no beads): brightest some 10 to
/// 25 m ahead of the nose, then wider and fainter out to some 250 m...
pub const BEAM_POOLS: [[f64; 4]; 5] = [[0.0, 9.0, 8.0, 0.58], [0.0, 19.0, 12.0, 0.55], [0.0, 40.0, 21.0, 0.38], [5.0, 70.0, 36.0, 0.25], [12.0, 130.0, 68.0, 0.12]];
/// ...and the taxi light's alone on the ground (no landing lights): nearer, shorter, narrower,
/// dimmer.
pub const TAXI_POOL_AHEAD: (f64, f64) = (0.5, 16.0);
pub const TAXI_POOL_HALF: [f64; 2] = [14.0, 7.0];
pub const TAXI_POOL_STRENGTH: f64 = 0.45;
/// An aircraft this low (metres) is on the ground: its pools are on land. Higher up its pools show
/// only over a runway ([`over_runway`]): elsewhere the ground under an approach may be water, which
/// shows no pool.
pub const POOL_GROUNDED_M: f64 = 3.0;
/// A pool shows over a runway's strip, this far either side of its edges (metres), and fades out
/// over this many metres past the strip.
pub const RUNWAY_SHOULDER_M: f64 = 30.0;
pub const RUNWAY_FADE_M: f64 = 80.0;
/// The lights stand off the skin by this much, metres (so the airframe does not hide a light on its
/// own surface).
pub const STAND_OFF_M: f64 = 0.25;

/// What kind of airframe a group draws: what lights it carries.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Airframe {
    /// Wings: navigation lights and strobes at the wingtips.
    Winged,
    /// A helicopter: navigation lights on the fuselage's sides, no landing light pair.
    Rotorcraft,
    /// No lights (balloons, gliders, ground vehicles).
    Dark,
}

impl Airframe {
    /// The airframe of a group opened by a flight of `kind` (its icon's model).
    pub fn of(kind: ModelKind) -> Airframe {
        match kind {
            ModelKind::Heli => Airframe::Rotorcraft,
            ModelKind::Balloon | ModelKind::Glider | ModelKind::Ground => Airframe::Dark,
            _ => Airframe::Winged,
        }
    }
}

/// Where an airframe's lights are, model metres (nose +y, right wing +x, up +z). The left side's
/// are the right's mirrored across.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spots {
    /// The right wingtip (green and a strobe; the left: red and a strobe).
    pub wingtip: [f64; 3],
    /// The tail's white light.
    pub tail: [f64; 3],
    /// The beacons on top of the fuselage and under its belly.
    pub beacon_top: [f64; 3],
    pub beacon_belly: [f64; 3],
    /// The right landing light (the left mirrored).
    pub landing: [f64; 3],
    /// The taxi light on the nose gear.
    pub taxi: [f64; 3],
    /// The airframe's length, metres.
    pub length: f64,
}

/// Where the plane `p[axis] = at` cuts `triangles`: a point on each edge it crosses.
fn section(triangles: &[[[f64; 3]; 3]], axis: usize, at: f64) -> Vec<[f64; 3]> {
    let mut out = Vec::new();
    for t in triangles {
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            let (da, db) = (a[axis] - at, b[axis] - at);
            if (da <= 0.0) != (db <= 0.0) {
                let k = da / (da - db);
                out.push([0, 1, 2].map(|i| a[i] + (b[i] - a[i]) * k));
            }
        }
    }
    out
}

/// Where the lights of an airframe go: its mesh's vertices `positions` (`x, y, z` per vertex,
/// model metres) and its triangles, `indices` into them (`None`: every three vertices a
/// triangle, as the built-in models are); `None` for an empty mesh.
pub fn spots(positions: &[f32], indices: Option<&[u16]>, airframe: Airframe) -> Option<Spots> {
    let v: Vec<[f64; 3]> = positions.chunks_exact(3).map(|p| [f64::from(p[0]), f64::from(p[1]), f64::from(p[2])]).collect();
    if v.is_empty() {
        return None;
    }
    let corner = |i: usize| v.get(i).copied().unwrap_or(v[0]);
    let triangles: Vec<[[f64; 3]; 3]> = match indices {
        Some(indices) => indices.chunks_exact(3).map(|t| [0, 1, 2].map(|k| corner(usize::from(t[k])))).collect(),
        None => v.chunks_exact(3).map(|t| [t[0], t[1], t[2]]).collect(),
    };
    let fold = |init: f64, f: fn(f64, f64) -> f64, k: usize| v.iter().map(|p| p[k]).fold(init, f);
    let (x_max, x_min) = (fold(f64::MIN, f64::max, 0), fold(f64::MAX, f64::min, 0));
    let (y_max, y_min) = (fold(f64::MIN, f64::max, 1), fold(f64::MAX, f64::min, 1));
    let (z_max, z_min) = (fold(f64::MIN, f64::max, 2), fold(f64::MAX, f64::min, 2));
    let half_span = x_max.max(-x_min).max(1e-3);
    let length = (y_max - y_min).max(1e-3);

    // the fuselage, cut across a fifth of its length behind the nose (ahead of the wings and
    // engines, behind the cockpit's taper): its half-width, top and bottom
    let cut = section(&triangles, 1, y_max - 0.2 * length);
    let half_width = cut.iter().map(|p| p[0].abs()).fold(0.0, f64::max).clamp(0.02 * length, 0.1 * length);
    let central = |p: &[f64; 3], share: f64| p[0].abs() <= share * half_width;
    let (top, bottom) = cut.iter().filter(|p| central(p, 1.0)).fold((f64::MIN, f64::MAX), |(t, b), p| (t.max(p[2]), b.min(p[2])));
    let (top, bottom) = if top > bottom { (top, bottom) } else { (z_max, z_min) };
    let radius = 0.5 * (top - bottom);
    let middle = 0.5 * (top + bottom);

    // the wingtip: the middle of the outermost vertices (a tip's leading and trailing edges)
    let wingtip = match airframe {
        Airframe::Rotorcraft => [half_width + STAND_OFF_M, y_max - 0.35 * length, middle],
        _ => {
            let tip: Vec<&[f64; 3]> = v.iter().filter(|p| p[0] >= x_max - 0.015 * 2.0 * half_span).collect();
            let n = tip.len().max(1) as f64;
            let mean = |k: usize| tip.iter().map(|p| p[k]).sum::<f64>() / n;
            [x_max + STAND_OFF_M, mean(1), mean(2)]
        }
    };

    // the tail light: the aftmost point of the fuselage below its top (not the fin's trailing edge,
    // not the tailplane's tips)
    let tail = v
        .iter()
        .filter(|p| central(p, 0.6) && p[2] <= top + 0.1 * radius)
        .min_by(|a, b| a[1].total_cmp(&b[1]))
        .map_or([0.0, y_min - STAND_OFF_M, middle], |p| [0.0, p[1] - STAND_OFF_M, p[2]]);

    // the beacons, over the wing (halfway between the middle and the wingtips' station, a little
    // ahead): on the fuselage's crown and keel there
    let beacon_y = 0.5 * wingtip[1] + 0.05 * length;
    let (crown, keel) = section(&triangles, 1, beacon_y)
        .iter()
        .filter(|p| central(p, 0.75))
        .fold((f64::MIN, f64::MAX), |(t, b), p| (t.max(p[2]), b.min(p[2])));
    let (crown, keel) = if crown > keel { (crown, keel) } else { (top, bottom) };
    let beacon_top = [0.0, beacon_y, crown + STAND_OFF_M];
    let beacon_belly = [0.0, beacon_y, keel - STAND_OFF_M];

    // the landing lights: on the wing roots' leading edges, just outside the fuselage, below its
    // top (a high wing's on its root)
    let root_x = 1.15 * half_width + 0.02 * half_span;
    let landing = section(&triangles, 0, root_x)
        .into_iter()
        .filter(|p| p[2] <= top && p[1] < y_max - 0.15 * length)
        .max_by(|a, b| a[1].total_cmp(&b[1]))
        .map_or([root_x, y_max - 0.35 * length, middle - 0.5 * radius], |p| [p[0], p[1] + STAND_OFF_M, p[2]]);

    // the taxi light on the nose gear's strut, under the fuselage an eighth of the way back
    let taxi = [0.0, y_max - 0.12 * length, bottom - 0.3 * radius];

    Some(Spots { wingtip, tail, beacon_top, beacon_belly, landing, taxi, length })
}

/// Which of an aircraft's lights are on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Switches {
    pub nav: bool,
    pub beacon: bool,
    pub strobes: bool,
    pub landing: bool,
    pub taxi: bool,
}

impl Switches {
    /// Every light off (parked).
    pub const OFF: Switches = Switches { nav: false, beacon: false, strobes: false, landing: false, taxi: false };

    /// The lights of an aircraft in `pose` (its phase, its height over the field and its gear).
    pub fn of(pose: &Pose) -> Switches {
        let height_m = pose.alt_ft.max(0.0) * 0.3048;
        let low = height_m < LANDING_LIGHTS_BELOW_M;
        let gear_down = pose.gear > 0.5;
        match pose.phase {
            Phase::Parked => Switches::OFF,
            Phase::Taxi => Switches { nav: true, beacon: true, strobes: false, landing: false, taxi: true },
            Phase::TakeoffRoll | Phase::LandingRoll | Phase::Flare => Switches { nav: true, beacon: true, strobes: true, landing: true, taxi: true },
            Phase::Approach => Switches { nav: true, beacon: true, strobes: true, landing: low, taxi: gear_down },
            Phase::InitialClimb | Phase::Climb | Phase::Cruise | Phase::Descent => {
                Switches { nav: true, beacon: true, strobes: true, landing: low, taxi: gear_down && low }
            }
        }
    }

    /// Whether any is on.
    pub fn any(&self) -> bool {
        self.nav || self.beacon || self.strobes || self.landing || self.taxi
    }
}

/// One kind of light.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// The left wingtip's red navigation light.
    NavRed,
    /// The right wingtip's green one.
    NavGreen,
    /// The tail's white one.
    NavWhite,
    /// A white wingtip strobe (one of its two flashes).
    Strobe,
    /// A red beacon.
    Beacon,
    /// A landing light: bright, aimed ahead.
    Landing,
    /// The taxi light on the nose gear, aimed ahead.
    Taxi,
}

/// One light of an aircraft: where on the airframe (model metres), what, and its flash.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Light {
    pub at: [f64; 3],
    pub kind: Kind,
    pub flash: Option<Flash>,
}

/// The share of the cycle an aircraft's flashes are offset by: one of [`PHASES`], from its id
/// (the same for an aircraft from one refresh to the next).
pub fn phase_of(id: u32) -> f64 {
    let mut x = id.wrapping_mul(0x9E37_79B9);
    x ^= x >> 16;
    x = x.wrapping_mul(0x85EB_CA6B);
    x ^= x >> 13;
    f64::from(x % PHASES) / f64::from(PHASES)
}

/// A flash coming on at `start` of the cycle, for `duty` of it, on a cycle offset by `offset`: as
/// the glow's flash has it (on while `fract(t / period + phase) < duty`).
pub fn flash(start: f64, duty: f64, offset: f64) -> Flash {
    Flash { period_s: CYCLE_S, phase: (2.0 - start - offset).rem_euclid(1.0), duty }
}

/// Whether `flash` is on at `t` seconds (the glow's flash, `pipelines::glow::twin::flash`).
pub fn lit(flash: &Flash, t: f64) -> bool {
    (t / flash.period_s + flash.phase).rem_euclid(1.0) < flash.duty
}

fn mirrored([x, y, z]: [f64; 3]) -> [f64; 3] {
    [-x, y, z]
}

/// The lights on of an airframe of `spots` (and kind `airframe`) with `switches`, for the
/// aircraft `id`, into `out`.
pub fn lights(spots: &Spots, airframe: Airframe, switches: Switches, id: u32, out: &mut Vec<Light>) {
    if airframe == Airframe::Dark {
        return;
    }
    let offset = phase_of(id);
    let steady = |at, kind| Light { at, kind, flash: None };
    if switches.nav {
        out.push(steady(mirrored(spots.wingtip), Kind::NavRed));
        out.push(steady(spots.wingtip, Kind::NavGreen));
        out.push(steady(spots.tail, Kind::NavWhite));
    }
    if switches.strobes && airframe == Airframe::Winged {
        for at in [mirrored(spots.wingtip), spots.wingtip] {
            for (start, duty) in STROBES {
                out.push(Light { at, kind: Kind::Strobe, flash: Some(flash(start, duty, offset)) });
            }
        }
    }
    if switches.beacon {
        for (at, (start, duty)) in [spots.beacon_top, spots.beacon_belly].into_iter().zip(BEACONS) {
            out.push(Light { at, kind: Kind::Beacon, flash: Some(flash(start, duty, offset)) });
        }
    }
    if switches.landing {
        if airframe == Airframe::Winged {
            out.push(steady(mirrored(spots.landing), Kind::Landing));
            out.push(steady(spots.landing, Kind::Landing));
        } else {
            out.push(steady(spots.taxi, Kind::Landing));
        }
    }
    // (a helicopter's one landing light is where its taxi light would be: one light there)
    if switches.taxi && !(switches.landing && airframe == Airframe::Rotorcraft) {
        out.push(steady(spots.taxi, Kind::Taxi));
    }
}

/// The light a low aircraft's landing (or taxi) lights throw on the ground ahead of it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pool {
    /// How far ahead of the aircraft's middle its middle is, metres along the heading.
    pub ahead_m: f64,
    /// Half its length along the heading and half its width, metres.
    pub half: [f64; 2],
    /// How bright its middle is (0 to 1).
    pub strength: f64,
}

/// The light ahead of an aircraft `length_m` long, `height_m` over the ground, with `switches`, as
/// pools on the ground: the landing lights' fan ([`BEAM_POOLS`]) while they are on and it is under
/// [`POOL_BELOW_M`] (fading in as the cube of how far down it has come, so a pool is faint until
/// the wheels are near the ground), else the taxi light's on the ground; none for none.
pub fn pools(length_m: f64, height_m: f64, switches: Switches) -> [Option<Pool>; BEAM_POOLS.len()] {
    let nose = 0.5 * length_m;
    if switches.landing {
        let t = clamp01(1.0 - height_m.max(0.0) / POOL_BELOW_M);
        if t > 0.0 {
            // (from higher up the light lies further ahead and spreads)
            let spread = 1.0 + 0.6 * (1.0 - t);
            return BEAM_POOLS.map(|[start, half_length, half_width, strength]| {
                Some(Pool { ahead_m: nose + (start + half_length) * spread, half: [half_length * spread, half_width * spread], strength: strength * t * t * t })
            });
        }
    }
    if switches.taxi && height_m <= 1.0 {
        let mut out = [None; BEAM_POOLS.len()];
        out[0] = Some(Pool { ahead_m: TAXI_POOL_AHEAD.0 * length_m + TAXI_POOL_AHEAD.1, half: TAXI_POOL_HALF, strength: TAXI_POOL_STRENGTH });
        return out;
    }
    [None; BEAM_POOLS.len()]
}

/// How much of a pool at the world Mercator point `p` shows over the runways `quads` (0 to 1): all
/// over a runway's strip ([`RUNWAY_SHOULDER_M`] past its edges), fading to none
/// [`RUNWAY_FADE_M`] past it; the most of any runway.
pub fn over_runway(quads: &[RunwayQuad], p: DVec2) -> f64 {
    let mut best: f64 = 0.0;
    for q in quads {
        let m = q.runway_metres(p);
        let along = (-m.x).max(m.x - q.length_m).max(0.0);
        let across = (m.y.abs() - 0.5 * q.width_m - RUNWAY_SHOULDER_M).max(0.0);
        let outside = along.hypot(across);
        if outside < RUNWAY_FADE_M {
            let k = outside / RUNWAY_FADE_M;
            best = best.max(1.0 - k * k * (3.0 - 2.0 * k));
            if best >= 1.0 {
                break;
            }
        }
    }
    best
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aircraft_assets::AircraftModels;
    use crate::aircraft_models::{MODEL_KINDS, model};

    fn shipped() -> AircraftModels {
        let read = |name: &str| {
            let path = format!("{}/../../assets/aircraft/{name}", env!("CARGO_MANIFEST_DIR"));
            std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
        };
        AircraftModels::parse(&read("index.json"), &read("meshes.bin")).unwrap()
    }

    fn pose(phase: Phase, alt_ft: f64, gear: f64) -> Pose {
        Pose { lon: 0.0, lat: 0.0, alt_ft, heading: 0.0, track: 0.0, pitch: 0.0, bank: 0.0, gear, phase }
    }

    /// Each on-interval of `flash` within one cycle from `t0`, as `[on, off)` shares of the cycle,
    /// sampled every millisecond.
    fn intervals(flash: &Flash, t0: f64) -> Vec<[f64; 2]> {
        let steps = (CYCLE_S * 1000.0) as usize;
        let mut out = Vec::new();
        let mut on: Option<usize> = None;
        for i in 0..=steps {
            let t = t0 + i as f64 / 1000.0;
            match (lit(flash, t), on) {
                (true, None) => on = Some(i),
                (false, Some(s)) => {
                    out.push([s as f64 / steps as f64, i as f64 / steps as f64]);
                    on = None;
                }
                _ => {}
            }
        }
        out
    }

    #[test]
    fn the_strobes_flash_twice_then_the_beacons_once_a_cycle() {
        // the table itself: two short strobe flashes, then the beacons, all within the cycle and
        // never on together
        let mut windows: Vec<(f64, f64)> = STROBES.iter().chain(BEACONS.iter().take(1)).copied().collect();
        windows.sort_by(|a, b| a.0.total_cmp(&b.0));
        for w in windows.windows(2) {
            assert!(w[0].0 + w[0].1 < w[1].0, "{w:?} overlap");
        }
        assert!(BEACONS.iter().all(|(s, d)| s + d <= 1.0 && *s > STROBES[1].0 + STROBES[1].1));
        // each strobe flash about 50 ms, the pair under 0.25 s, about once a second
        for (_, d) in STROBES {
            assert!((0.04..=0.07).contains(&(d * CYCLE_S)), "{d}");
        }
        assert!((STROBES[1].0 + STROBES[1].1) * CYCLE_S < 0.25);
        assert!((1.0..=1.5).contains(&CYCLE_S));

        // and as the glow flashes them: at the aircraft's offset, one interval each, as long as
        // the table says, starting where it says
        for id in [0, 7, 123_456, u32::MAX] {
            let offset = phase_of(id);
            for (start, duty) in STROBES.into_iter().chain(BEACONS) {
                let f = flash(start, duty, offset);
                assert_eq!(f.period_s, CYCLE_S);
                // a cycle's start, at the aircraft's offset (its zero, 3600 s on the clock)
                let t0 = (3600.0 / CYCLE_S).round() * CYCLE_S + offset * CYCLE_S;
                let on = intervals(&f, t0);
                assert_eq!(on.len(), 1, "id {id} flash at {start}: {on:?}");
                assert!((on[0][0] - start).abs() < 2e-3, "id {id}: on at {:?}, not {start}", on[0]);
                assert!((on[0][1] - on[0][0] - duty).abs() < 2e-3, "id {id}: {:?}", on[0]);
            }
        }
    }

    #[test]
    fn aircraft_flash_on_cycles_of_their_own_but_few_of_them() {
        let phases: std::collections::BTreeSet<u32> = (0..1000).map(|id| (phase_of(id) * f64::from(PHASES)).round() as u32).collect();
        assert_eq!(phases.len(), PHASES as usize, "every offset used");
        assert!(phases.iter().all(|&p| p < PHASES));
        assert_eq!(phase_of(42), phase_of(42));
    }

    #[test]
    fn parked_aircraft_are_dark_and_moving_ones_lit_by_phase() {
        assert_eq!(Switches::of(&pose(Phase::Parked, 0.0, 1.0)), Switches::OFF);
        assert!(!Switches::OFF.any());
        let taxi = Switches::of(&pose(Phase::Taxi, 0.0, 1.0));
        assert!(taxi.nav && taxi.beacon && taxi.taxi && !taxi.strobes && !taxi.landing);
        for phase in [Phase::TakeoffRoll, Phase::LandingRoll, Phase::Flare] {
            assert_eq!(Switches::of(&pose(phase, 0.0, 1.0)), Switches { nav: true, beacon: true, strobes: true, landing: true, taxi: true }, "{phase:?}");
        }
        let approach = Switches::of(&pose(Phase::Approach, 2500.0, 1.0));
        assert!(approach.strobes && approach.landing && approach.taxi);
        // landing lights below 10 000 ft only
        let low = Switches::of(&pose(Phase::Climb, 9000.0, 0.0));
        let high = Switches::of(&pose(Phase::Climb, 11_000.0, 0.0));
        assert!(low.landing && !high.landing && high.nav && high.beacon && high.strobes);
        assert!(!low.taxi, "gear up: no taxi light");
        assert!(!Switches::of(&pose(Phase::Cruise, 35_000.0, 0.0)).landing);
        assert!(Switches::of(&pose(Phase::Descent, 5000.0, 0.0)).landing);
    }

    #[test]
    fn a_lit_airliner_has_its_lights_and_a_parked_one_none() {
        let spots = spots(&model(ModelKind::Narrow).combined.positions, None, Airframe::Winged).unwrap();
        let mut out = Vec::new();
        lights(&spots, Airframe::Winged, Switches::OFF, 1, &mut out);
        assert!(out.is_empty());
        let on = Switches::of(&pose(Phase::Approach, 1000.0, 1.0));
        lights(&spots, Airframe::Winged, on, 1, &mut out);
        let count = |k: Kind| out.iter().filter(|l| l.kind == k).count();
        assert_eq!([count(Kind::NavRed), count(Kind::NavGreen), count(Kind::NavWhite)], [1, 1, 1]);
        assert_eq!(count(Kind::Strobe), 4, "two flashes at each wingtip");
        assert_eq!(count(Kind::Beacon), 2);
        assert_eq!(count(Kind::Landing), 2);
        assert_eq!(count(Kind::Taxi), 1);
        // red left, green right; flashing ones flash, steady ones do not
        let at = |k: Kind| out.iter().find(|l| l.kind == k).unwrap().at;
        assert!(at(Kind::NavRed)[0] < 0.0 && at(Kind::NavGreen)[0] > 0.0);
        assert!(out.iter().all(|l| l.flash.is_some() == matches!(l.kind, Kind::Strobe | Kind::Beacon)));
        // a balloon has none; a helicopter no strobes
        out.clear();
        lights(&spots, Airframe::Dark, on, 1, &mut out);
        assert!(out.is_empty());
        lights(&spots, Airframe::Rotorcraft, on, 1, &mut out);
        assert!(out.iter().all(|l| l.kind != Kind::Strobe) && out.iter().any(|l| l.kind == Kind::Beacon));
    }

    /// Checks `s`, the spots of an airframe `span` wide and `length` long, `name`.
    fn check(name: &str, s: &Spots, [x_min, y_min, z_min]: [f64; 3], [x_max, y_max, z_max]: [f64; 3]) {
        let span = x_max - x_min;
        let length = y_max - y_min;
        let height = z_max - z_min;
        // the wingtips at the very edge, a little behind the middle at most a third of the length
        assert!((s.wingtip[0] - x_max - STAND_OFF_M).abs() < 1e-9, "{name}: {:?}", s.wingtip);
        assert!(s.wingtip[1] > y_min + 0.15 * length && s.wingtip[1] < y_max - 0.2 * length, "{name}: wingtip {:?}", s.wingtip);
        assert!(s.wingtip[2] > z_min && s.wingtip[2] < z_max, "{name}");
        // the tail light at the back, on the centreline, below the fin's top
        assert!(s.tail[1] < y_min + 0.12 * length, "{name}: tail {:?}", s.tail);
        assert!(s.tail[2] < z_max - 0.25 * height, "{name}: tail {:?} under a fin to {z_max}", s.tail);
        assert_eq!(s.tail[0], 0.0);
        // the beacons over and under the fuselage, near the middle, the top above the belly
        for b in [s.beacon_top, s.beacon_belly] {
            assert!(b[1].abs() < 0.3 * length, "{name}: beacon {b:?}");
            assert_eq!(b[0], 0.0);
        }
        assert!(s.beacon_top[2] > s.beacon_belly[2] + 0.04 * length, "{name}: {:?} {:?}", s.beacon_top, s.beacon_belly);
        // the landing lights near the roots, ahead of the wingtips
        assert!(s.landing[0] > 0.0 && s.landing[0] < 0.3 * span, "{name}: landing {:?}", s.landing);
        assert!(s.landing[1] > s.wingtip[1], "{name}: landing {:?} behind the tip {:?}", s.landing, s.wingtip);
        // the taxi light up front, under the fuselage
        assert!(s.taxi[1] > y_max - 0.2 * length && s.taxi[2] < s.beacon_top[2], "{name}: taxi {:?}", s.taxi);
        assert!((s.length - length).abs() < 1e-6);
    }

    #[test]
    fn the_lights_sit_on_every_shipped_airliner_where_its_mesh_puts_them() {
        let models = shipped();
        assert!(models.len() > 40);
        for m in models.iter() {
            // (the helicopter and the glider carry none of an airliner's)
            if ["heli", "ask21"].contains(&m.name.as_str()) {
                continue;
            }
            let mesh = &m.lods.last().unwrap().mesh;
            let positions = &mesh.positions;
            let s = spots(positions, Some(&mesh.indices), Airframe::Winged).unwrap();
            let [min, max] = crate::aircraft::bounds_of(positions);
            check(&m.name, &s, min, max);
            // and within the coarse level of detail's box too (the lights are placed from the
            // fine one at every level)
            let [cmin, cmax] = crate::aircraft::bounds_of(&m.lods[0].mesh.positions);
            for p in [s.wingtip, s.tail, s.beacon_top, s.beacon_belly, s.landing] {
                assert!((0..3).all(|k| p[k] > cmin[k] - 0.1 * s.length && p[k] < cmax[k] + 0.1 * s.length), "{}: {p:?}", m.name);
            }
        }
    }

    #[test]
    fn known_airframes_have_their_lights_where_the_real_ones_are() {
        let models = shipped();
        let s = |name: &str| {
            let mesh = &models.get(name).unwrap().lods.last().unwrap().mesh;
            spots(&mesh.positions, Some(&mesh.indices), Airframe::Winged).unwrap()
        };
        // the A320's wingtips 17 m out (its span 34 m), about 3.6 m behind its middle
        let a320 = s("a320");
        assert!((a320.wingtip[0] - 17.0).abs() < 0.5 && (a320.wingtip[1] + 3.6).abs() < 1.5, "{:?}", a320.wingtip);
        // its tail light at the tail cone, not the fin's top 5.6 m up
        assert!(a320.tail[1] < -17.5 && a320.tail[2] < 2.0, "{:?}", a320.tail);
        // the 777's tail light on the cone, not on a tailplane's tip 10 m out
        let b77w = s("b77w");
        assert_eq!(b77w.tail[0], 0.0);
        assert!(b77w.tail[1] < -34.0, "{:?}", b77w.tail);
        // the A380's beacons over and under its double deck: some 9 m apart or more
        let a380 = s("a380");
        assert!(a380.beacon_top[2] - a380.beacon_belly[2] > 9.0, "{:?} {:?}", a380.beacon_top, a380.beacon_belly);
    }

    #[test]
    fn the_built_in_models_have_their_lights_too() {
        for kind in MODEL_KINDS {
            let airframe = Airframe::of(kind);
            let s = spots(&model(kind).combined.positions, None, airframe).unwrap();
            if matches!(kind, ModelKind::Narrow | ModelKind::Wide2 | ModelKind::Wide4) {
                let [min, max] = crate::aircraft::bounds_of(&model(kind).combined.positions);
                check(kind.as_str(), &s, min, max);
            }
            assert!(s.wingtip[0] > 0.0 && s.length > 0.0, "{kind:?}");
        }
        assert_eq!(spots(&[], None, Airframe::Winged), None);
        assert_eq!(Airframe::of(ModelKind::Heli), Airframe::Rotorcraft);
        assert_eq!(Airframe::of(ModelKind::Balloon), Airframe::Dark);
        assert_eq!(Airframe::of(ModelKind::Narrow), Airframe::Winged);
    }

    #[test]
    fn a_low_aircraft_lights_the_ground_ahead_of_it() {
        let on = Switches { nav: true, beacon: true, strobes: true, landing: true, taxi: true };
        let some = |p: [Option<Pool>; BEAM_POOLS.len()]| p.into_iter().flatten().collect::<Vec<Pool>>();
        let rolling = some(pools(37.0, 0.0, on));
        assert_eq!(rolling.len(), BEAM_POOLS.len());
        // a fan from the nose out: the first starts at the nose, each further one longer, wider,
        // reaching further and dimmer
        let near = rolling[0];
        assert!((near.ahead_m - near.half[0] - 37.0 / 2.0).abs() < 1e-9, "from the nose: {near:?}");
        for w in rolling.windows(2) {
            let [a, b] = [w[0], w[1]];
            assert!(b.half[0] > a.half[0] && b.half[1] > a.half[1] && b.ahead_m + b.half[0] > a.ahead_m + a.half[0] && b.strength < a.strength, "{a:?} {b:?}");
        }
        let far = rolling[rolling.len() - 1];
        assert!((150.0..=300.0).contains(&(far.ahead_m + far.half[0] - 37.0 / 2.0)), "reaches some 250 m: {far:?}");
        // the sum of the fan along its axis: brightest in its first third, fading out
        let falloff = |r2: f64| if r2 >= 1.0 { 0.0 } else { (1.0 - r2).powi(2) * (-0.6 * r2).exp() };
        let sum = |x: f64| rolling.iter().map(|p| p.strength * falloff(((x - p.ahead_m) / p.half[0]).powi(2))).sum::<f64>();
        let reach = far.ahead_m + far.half[0];
        let peak = (0..100).map(|i| 18.5 + (reach - 18.5) * f64::from(i) / 100.0).max_by(|a, b| sum(*a).total_cmp(&sum(*b))).unwrap();
        assert!(peak - 18.5 < (reach - 18.5) / 3.0, "brightest at {peak} m, of {reach}");
        assert!(sum(reach - 20.0) < 0.2 * sum(peak) && sum(peak) <= 1.0, "{} {}", sum(reach - 20.0), sum(peak));
        // and smooth: past its peak it never brightens again by more than a little (no beads)
        let mut least = sum(peak);
        for i in 0..200 {
            let x = peak + (reach - peak) * f64::from(i) / 200.0;
            assert!(sum(x) < least + 0.06, "a bead at {x} m: {} after {least}", sum(x));
            least = least.min(sum(x));
        }
        // from higher up fainter (as the cube), further ahead and spread; none past POOL_BELOW_M
        let low = some(pools(37.0, 30.0, on));
        let t = 1.0 - 30.0 / POOL_BELOW_M;
        assert!((low[0].strength - near.strength * t * t * t).abs() < 1e-9 && low[0].ahead_m > near.ahead_m && low[0].half[1] > near.half[1]);
        assert!(some(pools(37.0, 50.0, on)).iter().all(|p| p.strength < 0.001));
        assert!(some(pools(37.0, POOL_BELOW_M + 1.0, Switches { taxi: false, ..on })).is_empty());
        // high up the gear is down but no taxi pool reaches the ground
        assert!(some(pools(37.0, 500.0, on)).is_empty());
        let taxiing = some(pools(37.0, 0.0, Switches { landing: false, strobes: false, ..on }));
        assert_eq!(taxiing.len(), 1);
        assert!(taxiing[0].strength < near.strength + 0.3 && taxiing[0].ahead_m + taxiing[0].half[0] < near.ahead_m + near.half[0] + 20.0);
        assert!(some(pools(37.0, 0.0, Switches::OFF)).is_empty());
    }

    #[test]
    fn a_pool_aloft_shows_over_a_runway_only() {
        use rustradar_core::model::{Runway, RunwayEnd};
        let end = |ident: &str, lat: f64, lon: f64| RunwayEnd { ident: ident.into(), lat, lon, ..Default::default() };
        // a runway 3 km long, 45 m wide, running north from (0, 0)
        let runway = Runway { length_ft: None, width_ft: Some(150.0), surface: "ASP".into(), ends: [end("18", 0.0, 0.0), end("36", 0.027, 0.0)], lighted: None };
        let quad = RunwayQuad::of(&runway).unwrap();
        let at = |east_m: f64, north_m: f64| {
            let k = crate::camera::mercator_units_per_meter(0.0);
            DVec2::from(crate::camera::lng_lat_to_world([0.0, 0.0])) + DVec2::new(east_m * k, north_m * k)
        };
        assert_eq!(over_runway(&[quad], at(0.0, 1500.0)), 1.0);
        assert_eq!(over_runway(&[quad], at(22.5 + RUNWAY_SHOULDER_M - 1.0, 10.0)), 1.0);
        let past = over_runway(&[quad], at(0.0, -0.5 * RUNWAY_FADE_M));
        assert!(past > 0.2 && past < 0.8, "{past}");
        // the water short of it, and beside it, none
        assert_eq!(over_runway(&[quad], at(0.0, -RUNWAY_FADE_M - 1.0)), 0.0);
        assert_eq!(over_runway(&[quad], at(400.0, 1500.0)), 0.0);
        assert_eq!(over_runway(&[], at(0.0, 1500.0)), 0.0);
    }

    #[test]
    fn a_helicopter_has_one_light_ahead_not_two_on_one_spot() {
        let heli = spots(&model(ModelKind::Heli).combined.positions, None, Airframe::Rotorcraft).unwrap();
        let mut out = Vec::new();
        let on = Switches { nav: true, beacon: true, strobes: true, landing: true, taxi: true };
        lights(&heli, Airframe::Rotorcraft, on, 1, &mut out);
        let ahead: Vec<&Light> = out.iter().filter(|l| matches!(l.kind, Kind::Landing | Kind::Taxi)).collect();
        assert_eq!(ahead.len(), 1, "{ahead:?}");
        assert_eq!(ahead[0].kind, Kind::Landing);
        // taxiing (no landing light): its taxi light
        out.clear();
        lights(&heli, Airframe::Rotorcraft, Switches { landing: false, ..on }, 1, &mut out);
        assert_eq!(out.iter().filter(|l| matches!(l.kind, Kind::Landing | Kind::Taxi)).map(|l| l.kind).collect::<Vec<_>>(), [Kind::Taxi]);
        // an airliner keeps both its landing lights and its taxi light
        let narrow = spots(&model(ModelKind::Narrow).combined.positions, None, Airframe::Winged).unwrap();
        out.clear();
        lights(&narrow, Airframe::Winged, on, 1, &mut out);
        assert_eq!(out.iter().filter(|l| matches!(l.kind, Kind::Landing | Kind::Taxi)).count(), 3);
    }
}
