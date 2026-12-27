//! A rocket's climb, its smoke and its shape, worked out from the launch (`core::launches`) and the clock
//! alone: the same moment always looks the same. The launch, its pad and the rocket's size are real; the
//! climb is a usual one (no free source tells the real path): straight up, leaning over the sea, the first
//! stage out at [`STAGE_S`] and 64 km up, the second to [`ORBIT_S`], 200 km up and some 2,000 km away.
//! What it carries is not drawn.

use std::f64::consts::TAU;

use glam::{DVec2, DVec3};
use rustradar_core::geo::sphere::destination;
use rustradar_core::launches::{Launch, Shown};

use crate::airport_models::mesh::Mesh;
use crate::launch_pads;
use crate::airport_models::{DARK, Material, ModelVertex, PAINTED};

/// The engines light so long before lift-off, seconds.
pub const IGNITION_S: f64 = 3.0;
/// The first stage's engines stop; the second's light; they stop.
pub const STAGE_S: f64 = 150.0;
const SECOND_S: f64 = 157.0;
pub const ORBIT_S: f64 = 540.0;
/// Its smoke and its trail last so long, seconds; then nothing is left of it.
const SMOKE_S: f64 = 300.0;
const TRAIL_S: f64 = 360.0;
pub const OVER_S: f64 = ORBIT_S + TRAIL_S;

/// How high and how far along its way it is at [`STAGE_S`] and [`ORBIT_S`], metres.
const STAGE_M: [f64; 2] = [64_000.0, 80_000.0];
const ORBIT_M: [f64; 2] = [200_000.0, 2_000_000.0];
/// How its height and its way grow until [`STAGE_S`]: powers of the time.
const GROW: [f64; 2] = [2.4, 4.0];

/// What `launch` shows at `now_ms`.
pub fn shown(launch: &Launch, now_ms: f64) -> Shown {
    launch.shown(now_ms, IGNITION_S, OVER_S)
}

/// How high over the pad and how far along its way it is `t` seconds after lift-off, metres.
pub fn climb(t: f64) -> [f64; 2] {
    let first = |k: usize| STAGE_M[k] * (t.clamp(0.0, STAGE_S) / STAGE_S).powf(GROW[k]);
    if t <= STAGE_S {
        return [first(0), first(1)];
    }
    let span = ORBIT_S - STAGE_S;
    let s = ((t - STAGE_S) / span).min(1.0);
    let speed = [0, 1].map(|k| GROW[k] * STAGE_M[k] / STAGE_S * span);
    // (up: slowing to none; along: ever faster)
    let up = STAGE_M[0] * (1.0 - s * s * (3.0 - 2.0 * s)) + speed[0] * s * (1.0 - s) * (1.0 - s) + ORBIT_M[0] * s * s * (3.0 - 2.0 * s);
    let along = STAGE_M[1] + speed[1] * s + (ORBIT_M[1] - STAGE_M[1] - speed[1]) * s * s;
    [up, along]
}

/// How far it leans from upright along its way, radians: the way it flies.
pub fn lean(t: f64) -> f64 {
    let ([h0, d0], [h1, d1]) = (climb(t.max(0.5) - 0.5), climb(t.max(0.5) + 0.5));
    (d1 - d0).atan2(h1 - h0).max(0.0)
}

/// How strong its flame is, 0 to 1 (the second stage's a third): it swells once and flickers by a few
/// hundredths, never a flash.
pub fn flame(t: f64) -> f64 {
    let ramp = |from: f64, over: f64| ((t - from) / over).clamp(0.0, 1.0);
    let steady = ramp(-IGNITION_S, IGNITION_S) * (1.0 - ramp(STAGE_S, 0.7)) + 0.33 * ramp(SECOND_S, 1.5) * (1.0 - ramp(ORBIT_S - 6.0, 6.0));
    steady * (1.0 + 0.025 * (TAU * 6.3 * t).sin() + 0.015 * (TAU * 10.7 * t).sin())
}

/// Whether the second stage flies.
pub fn second(t: f64) -> bool {
    t >= SECOND_S
}

/// Where rockets fly to from the busy launch sites: the pad within a degree or two of `[lon, lat]`, and
/// the ways that go out over the sea or empty land, degrees from north, from the first to the second.
const SITES: [([f64; 2], [f64; 2]); 16] = [
    ([-80.6, 28.5], [35.0, 120.0]),   // Cape Canaveral, Kennedy
    ([-120.6, 34.7], [140.0, 200.0]), // Vandenberg
    ([-52.7, 5.2], [-10.0, 95.0]),    // Guiana
    ([131.0, 30.4], [90.0, 190.0]),   // Tanegashima
    ([80.2, 13.7], [95.0, 190.0]),    // Satish Dhawan
    ([177.9, -39.3], [80.0, 190.0]),  // Mahia
    ([15.6, 69.1], [-60.0, 10.0]),    // Andøya
    ([40.6, 62.9], [-5.0, 80.0]),     // Plesetsk
    ([63.3, 45.9], [-10.0, 65.0]),    // Baikonur
    ([100.3, 40.9], [90.0, 190.0]),   // Jiuquan
    ([121.2, 36.6], [90.0, 190.0]),   // Haiyang
    ([111.0, 19.6], [90.0, 190.0]),   // Wenchang
    ([135.9, 33.5], [90.0, 190.0]),   // Kii
    ([-75.5, 37.8], [85.0, 150.0]),   // Wallops
    ([-97.2, 26.0], [90.0, 100.0]),   // Starbase
    ([111.6, 38.8], [90.0, 190.0]),   // Taiyuan
];

/// The way it flies, degrees from north: east, or near a pole for an orbit over the poles, as near to that
/// as its site lets it.
pub fn azimuth(launch: &Launch) -> f64 {
    let polar = ["SSO", "PO", "Polar"].contains(&launch.orbit.as_str());
    let [lon, lat] = launch.pad;
    let site = SITES.iter().find(|(at, _)| (at[0] - lon).abs() < 2.0 && (at[1] - lat).abs() < 1.5);
    let Some((_, [from, to])) = site else {
        return if polar { if lat >= 0.0 { -10.0 } else { 190.0 } } else { 90.0 };
    };
    let wanted: &[f64] = if polar { &[190.0, -10.0] } else { &[90.0] };
    let kept = wanted.iter().map(|w| (w.clamp(*from, *to), w));
    kept.min_by(|a, b| (a.0 - a.1).abs().total_cmp(&(b.0 - b.1).abs())).map_or(90.0, |k| k.0)
}

/// The place `along` metres on the way from the pad, `[lon, lat]`.
pub fn place(launch: &Launch, along: f64) -> [f64; 2] {
    destination(launch.pad, azimuth(launch), along)
}

/// How high the pad holds its foot over the ground, metres.
pub fn mount(launch: &Launch) -> f64 {
    launch_pads::at(launch.pad).map_or(0.0, |p| p.foot_m())
}

/// Where the foot of `launch` is `t` seconds after lift-off, `[lon, lat, metres]`, over ground `ground` high.
pub fn foot(launch: &Launch, t: f64, ground: f64) -> [f64; 3] {
    let [height, along] = climb(t.max(0.0));
    let [lon, lat] = place(launch, along);
    [lon, lat, ground + mount(launch) + height]
}

/// Its middle: what a camera that follows it looks at.
pub fn middle(launch: &Launch, t: f64, ground: f64) -> [f64; 3] {
    let (t, half) = (t.max(0.0), 0.5 * launch.length_m * if second(t) { 1.0 - UPPER_FROM } else { 1.0 });
    let ([height, along], lean) = (climb(t), lean(t));
    let [lon, lat] = place(launch, along + half * lean.sin());
    [lon, lat, ground + mount(launch) + height + half * lean.cos()]
}

/// A cloud of smoke: how far along the rocket's way it was left, metres; how far the wind has taken it from
/// there, east and north, and how high it is over the pad's ground; how far round, how thick (0 to 1), how
/// much the flame still lights it, and a random number of its own.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Puff {
    pub along: f64,
    pub at: [f64; 3],
    pub radius: f64,
    pub thick: f64,
    pub hot: f64,
    pub own: f64,
}

/// A number of its own for the `k`th of something, 0 to 1.
fn random(k: usize) -> f64 {
    ((k as f64 * 12.9898).sin() * 43_758.545).rem_euclid(1.0)
}

const PAD_PUFFS: usize = 90;

/// The smoke `t` seconds after lift-off in a wind blowing to `wind` (m/s east and north) at the ground,
/// stronger higher up: rolling out over the pad, and up the first stage's way.
pub fn smoke(launch: &Launch, t: f64, wind: [f64; 2]) -> Vec<Puff> {
    let mut out = Vec::new();
    let size = (launch.length_m / 70.0).clamp(0.3, 1.8);
    let drift = |height: f64, age: f64| wind.map(|w| w * (1.0 + height / 2500.0).min(5.0) * age);
    let trench = launch_pads::at(launch.pad).and_then(|p| p.trench());
    for k in 0..PAD_PUFFS {
        let (a, b, c) = (random(k), random(k + 1000), random(k + 2000));
        let age = t + IGNITION_S - 11.0 * k as f64 / PAD_PUFFS as f64;
        let life = SMOKE_S * (0.45 + 0.4 * b);
        if !(0.0..life).contains(&age) {
            continue;
        }
        // (the first thrown out go furthest: they roll out as one front)
        let far = 0.3 * b + 0.7 * (1.0 - k as f64 / PAD_PUFFS as f64);
        // (out both ends of the flame trench, or all round)
        let (way, reach) = match trench {
            Some(deg) => (deg.to_radians() + if k % 2 == 0 { 0.5 * TAU } else { 0.0 } + (2.0 * a - 1.0) * (1.4 - 0.8 * far), 190.0),
            None => (TAU * a, 110.0),
        };
        // (thrown out fast, then rolling to a stop)
        let out_m = size * (12.0 + reach * far) * (1.0 - (-age / 7.0).exp());
        let up = size * (4.0 + 26.0 * c * (1.0 - (-age / 12.0).exp())) + 0.25 * age;
        let [east, north] = drift(up, 0.6 * age);
        out.push(Puff {
            along: 0.0,
            at: [out_m * way.sin() + east, out_m * way.cos() + north, up],
            radius: size * (9.0 + 30.0 * (1.0 - (-age / 9.0).exp())) + 0.35 * age,
            thick: 0.62 * (age / 0.6).min(1.0) * (1.0 - age / life).powf(1.3),
            hot: 0.55 * flame(t) * (-climb(t)[0] / (90.0 * size)).exp() * (-out_m / (60.0 * size)).exp(),
            own: b,
        });
    }
    let (mut height, mut k, foot) = (0.0, 0, mount(launch));
    while height < 0.96 * STAGE_M[0] {
        let step = 9.0 * size.min(1.0) + 0.026 * height;
        let left = STAGE_S * (height / STAGE_M[0]).powf(1.0 / GROW[0]);
        let age = t - left;
        if age <= 0.0 {
            break;
        }
        let own = random(k);
        // (thin air: it spreads at once, and is gone sooner)
        let life = SMOKE_S * (1.0 - 0.45 * height / STAGE_M[0]);
        if age < life {
            let [east, north] = drift(height, age);
            // (the wind is not the same all the way up: the trail winds)
            let bend = [height / 1100.0 + 1.3, height / 1700.0].map(|a| a.sin() * age * (0.6 + height / 9000.0).min(6.0));
            out.push(Puff {
                along: climb(left)[1],
                at: [east + bend[0], north + bend[1], foot + height],
                radius: step * (0.95 + 0.35 * own) * (0.55 + 0.45 * (age / 1.5).min(1.0)) + 0.5 * age.min(120.0),
                // (close behind the rocket `plume`'s take its place)
                thick: 0.6 * (1.0 - 0.6 * height / STAGE_M[0]) * (1.0 - age / life).powf(1.4) * ((climb(t)[0] - height) / (2.5 * step)).min(1.0),
                hot: flame(t) * ((height - climb(t)[0]) / (120.0 * size)).exp(),
                own,
            });
        }
        height += step;
        k += 1;
    }
    plume(launch, t, size, &mut out);
    out
}

/// The smoke just behind the first stage's flame: streaming back from it, small at first and ever wider,
/// until it is as wide as what stays in the air.
fn plume(launch: &Launch, t: f64, size: f64, out: &mut Vec<Puff>) {
    if !(0.0..STAGE_S).contains(&t) {
        return;
    }
    const RATIO: f64 = 1.2;
    let ([up, _], strong) = (climb(t), flame(t));
    let speed = (climb(t + 0.5)[0] - up).max(1.0) * 2.0 / lean(t).cos().max(0.2);
    let from = 0.45 * launch.length_m;
    let steps = (3.0 * (9.0 * size.min(1.0) + 0.026 * up) / from).max(1.5).log(RATIO);
    let flow = 9.0 * t;
    for k in 0..steps.ceil() as usize {
        let far = k as f64 + flow.fract();
        let behind = from * RATIO.powf(far);
        let [height, along] = climb(t - behind / speed);
        if behind > speed * t || height < 3.0 {
            break;
        }
        let own = random((k as f64 - flow.floor()).rem_euclid(5000.0) as usize);
        let fades = (far / 2.0).min((steps - far) / 4.0).clamp(0.0, 1.0);
        out.push(Puff {
            along,
            at: [0.0, 0.0, mount(launch) + height],
            radius: 0.6 * launch.diameter_m + (0.17 + 0.07 * own) * behind,
            thick: 0.6 * strong.min(1.0) * fades * (1.0 - 0.75 * up / STAGE_M[0]),
            hot: strong * (-behind / (110.0 * size)).exp(),
            own,
        });
    }
}

/// The trail as a line from far off, oldest first: how high, how far along, how thick (0 to 1). After the
/// first stage's smoke only a thin one.
pub fn trail(t: f64) -> Vec<[f64; 3]> {
    const POINTS: usize = 72;
    let to = t.min(ORBIT_S);
    let from = (t - TRAIL_S).max(0.0);
    if to <= from {
        return Vec::new();
    }
    (0..=POINTS)
        .map(|k| {
            let at = from + (to - from) * k as f64 / POINTS as f64;
            let [height, along] = climb(at);
            let burnt = if at <= STAGE_S { 1.0 } else if at < SECOND_S { 0.15 } else { 0.6 };
            [height, along, burnt * (1.0 - (t - at) / TRAIL_S).max(0.0)]
        })
        .collect()
}

/// A family of rockets: what its name holds, its side boosters (how many, how long and thick against the
/// rocket), how much wider its head is, and its colours: body, bands and boosters.
type Family = (&'static str, (usize, f64, f64), f64, [[u8; 3]; 3]);

const WHITE: [u8; 3] = [238, 239, 240];
const BLACK: [u8; 3] = [30, 30, 33];
const ORANGE: [u8; 3] = [206, 112, 44];
const GREY: [u8; 3] = [128, 132, 128];

/// The first that fits; the others are white, without boosters.
const FAMILIES: [Family; 20] = [
    ("Falcon Heavy", (2, 0.62, 1.0), 1.4, [WHITE, BLACK, WHITE]),
    ("Falcon", (0, 0.0, 0.0), 1.4, [WHITE, BLACK, WHITE]),
    ("Electron", (0, 0.0, 0.0), 1.0, [BLACK, [70, 70, 74], BLACK]),
    ("Soyuz", (4, 0.42, 0.9), 1.25, [GREY, ORANGE, GREY]),
    ("Ariane 62", (2, 0.35, 0.62), 1.0, [WHITE, BLACK, WHITE]),
    ("Ariane 6", (4, 0.35, 0.62), 1.0, [WHITE, BLACK, WHITE]),
    ("Atlas V", (2, 0.33, 0.42), 1.1, [[172, 112, 70], WHITE, WHITE]),
    ("Vulcan", (2, 0.33, 0.3), 1.0, [WHITE, [176, 48, 40], WHITE]),
    ("H3-30", (0, 0.0, 0.0), 1.0, [ORANGE, WHITE, WHITE]),
    ("H3", (2, 0.24, 0.48), 1.0, [ORANGE, WHITE, WHITE]),
    ("Long March 5", (4, 0.48, 0.67), 1.04, [WHITE, [60, 92, 160], WHITE]),
    ("Long March 7", (4, 0.5, 0.67), 1.2, [WHITE, [60, 92, 160], WHITE]),
    ("Long March 6A", (4, 0.3, 0.6), 1.2, [WHITE, [60, 92, 160], WHITE]),
    ("Long March 3", (4, 0.28, 0.67), 1.2, [WHITE, [60, 92, 160], WHITE]),
    ("Long March 2F", (4, 0.26, 0.67), 1.1, [WHITE, [60, 92, 160], WHITE]),
    ("PSLV", (6, 0.27, 0.36), 1.14, [WHITE, [150, 62, 40], WHITE]),
    ("LVM", (2, 0.58, 0.8), 1.2, [WHITE, BLACK, WHITE]),
    ("GSLV", (4, 0.4, 0.75), 1.2, [WHITE, [150, 62, 40], WHITE]),
    ("Space Launch System", (2, 0.55, 0.44), 1.0, [ORANGE, WHITE, WHITE]),
    ("Starship", (0, 0.0, 0.0), 1.0, [[172, 176, 180], BLACK, WHITE]),
];

const SIDES: usize = 24;
/// Where the second stage begins, of the rocket's length.
pub const UPPER_FROM: f64 = 0.62;

/// The rocket standing upright on its engines, metres round its foot.
/// shortcut: its size and its family's main shape and colours, not each rocket's own; draw the ones most
/// often launched by hand if they are looked at closely.
/// `upper`: what flies on without the first stage and the boosters.
pub fn model(launch: &Launch, upper: bool) -> Mesh {
    let (_, (boosters, long, thick), head, [body, band, side]) =
        FAMILIES.into_iter().find(|f| launch.rocket.contains(f.0)).unwrap_or(("", (0, 0.0, 0.0), 1.0, [WHITE, BLACK, WHITE]));
    let mut mesh = Mesh::default();
    let (l, r) = (launch.length_m, 0.5 * launch.diameter_m);
    let paint = |c: [u8; 3]| Material::new(PAINTED, 0).tinted(c);
    let mut round = |centre: DVec2, r0: f64, r1: f64, z0: f64, z1: f64, m: Material| {
        mesh.prism(centre, r0, r1, z0, z1, SIDES, true, [z1 - z0, 0.0], m);
    };
    // a nose from `r` round at `z0`, `h` high
    let nose = |round: &mut dyn FnMut(DVec2, f64, f64, f64, f64, Material), at: DVec2, r: f64, z0: f64, h: f64, m: Material| {
        let wide = |s: f64| r * (1.0 - s * s).max(0.0).sqrt();
        for k in 0..5 {
            let (a, b) = (f64::from(k) / 5.0, f64::from(k + 1) / 5.0);
            round(at, wide(a), wide(b).max(0.02 * r), z0 + a * h, z0 + b * h, m);
        }
    };
    let bell = 0.02 * l;
    if upper {
        round(DVec2::ZERO, 0.75 * r, 0.25 * r, 0.0, 0.045 * l, Material::new(DARK, 0));
    } else {
        round(DVec2::ZERO, 0.62 * r, 0.4 * r, 0.0, bell, Material::new(DARK, 0));
        round(DVec2::ZERO, r, r, bell, 0.05 * l, paint(band));
        round(DVec2::ZERO, r, r, 0.05 * l, 0.6 * l, paint(body));
        round(DVec2::ZERO, r, r, 0.6 * l, 0.66 * l, paint(band));
    }
    // (the upper stage's foot is its bell's)
    let down = if upper { UPPER_FROM * l } else { 0.0 };
    round(DVec2::ZERO, r, r, 0.66 * l - down, 0.78 * l - down, paint(body));
    round(DVec2::ZERO, r, head * r, 0.78 * l - down, 0.8 * l - down, paint(WHITE));
    let tip = (4.2 * head * r).min(0.14 * l);
    round(DVec2::ZERO, head * r, head * r, 0.8 * l - down, l - tip - down, paint(WHITE));
    nose(&mut round, DVec2::ZERO, head * r, l - tip - down, tip, paint(WHITE));
    for k in 0..if upper { 0 } else { boosters } {
        let a = TAU * (k as f64 + 0.5) / boosters as f64;
        let rb = thick * r;
        let at = DVec2::new(a.cos(), a.sin()) * (r + 1.04 * rb);
        let top = long * l;
        round(at, 0.62 * rb, 0.4 * rb, 0.0, bell, Material::new(DARK, 0));
        round(at, rb, rb, bell, 0.12 * top, paint(band));
        round(at, rb, rb, 0.12 * top, top - 3.0 * rb, paint(side));
        nose(&mut round, at, rb, top - 3.0 * rb, 3.0 * rb, paint(side));
    }
    // four things round it, `out` of its radius from its middle: `half` out, across, from `z0` to `z1`
    let mut fins = |turn: f64, count: usize, out: f64, half: [f64; 2], [z0, z1]: [f64; 2], m: Material| {
        for k in 0..count {
            let axis = DVec2::from_angle(TAU * (k as f64 + turn) / count as f64);
            mesh.cuboid(axis * out * r, axis, half.map(|h| h * r), z0 * l - down, z1 * l - down, true, m);
        }
    };
    if launch.rocket.contains("Falcon") && !upper {
        // its folded legs and its grid fins
        fins(0.5, 4, 1.0, [0.16, 0.34], [0.03, 0.2], paint(BLACK));
        fins(0.0, 4, 1.18, [0.2, 0.3], [0.6, 0.605], paint(GREY));
    } else if launch.rocket.contains("Starship") {
        // the ship's flaps, and the booster's grid fins
        fins(0.0, 2, 1.35, [0.4, 0.07], [0.67, 0.75], paint(BLACK));
        fins(0.0, 2, 1.2, [0.35, 0.07], [0.88, 0.93], paint(BLACK));
        if !upper {
            fins(0.5, 4, 1.3, [0.3, 0.3], [0.565, 0.57], paint(GREY));
        }
    }
    mesh
}

/// Which way it points: a unit vector, east, north and up.
pub fn points(azimuth_deg: f64, lean: f64) -> DVec3 {
    let (s, c) = azimuth_deg.to_radians().sin_cos();
    DVec3::new(s * lean.sin(), c * lean.sin(), lean.cos())
}

/// `model` leaning `lean` radians towards `azimuth_deg`, `scale` as large, its foot `foot` (metres east,
/// north and up), east and south in units of which `to_local` make a metre.
pub fn posed(model: &Mesh, azimuth_deg: f64, lean: f64, scale: f64, foot: [f64; 3], to_local: f64) -> Vec<ModelVertex> {
    let axis = points(azimuth_deg, lean);
    let ahead = points(azimuth_deg, lean + 0.25 * TAU);
    let side = axis.cross(ahead);
    let turn = |v: [f32; 3]| {
        let [x, y, z] = v.map(f64::from);
        ahead * x + side * y + axis * z
    };
    let foot = DVec3::from_array(foot);
    let place = |v: &ModelVertex| {
        let p = foot + turn(v.position) * scale;
        ModelVertex { position: [(p.x * to_local) as f32, (-p.y * to_local) as f32, p.z as f32], normal: turn(v.normal).as_vec3().to_array(), ..*v }
    };
    model.vertices.iter().map(place).collect()
}

#[cfg(test)]
mod tests {
    use rustradar_core::launches::{Precision, Status};

    use super::*;

    fn launch(rocket: &str, pad: [f64; 2], orbit: &str) -> Launch {
        Launch {
            name: rocket.into(),
            rocket: rocket.into(),
            net_ms: 0.0,
            precision: Precision::Minute,
            status: Status::Go,
            pad,
            length_m: 70.0,
            diameter_m: 3.7,
            orbit: orbit.into(),
        }
    }

    const CAPE: [f64; 2] = [-80.577, 28.562];

    /// Up and away, ever higher and faster, to 200 km up after nine minutes; upright at first.
    #[test]
    fn it_climbs_ever_higher_and_faster() {
        let speed = |t: f64| {
            let ([h0, d0], [h1, d1]) = (climb(t), climb(t + 0.5));
            (h1 - h0).hypot(d1 - d0) * 2.0
        };
        for s in 0..1078 {
            let t = f64::from(s) / 2.0;
            let ([h0, d0], [h1, d1]) = (climb(t), climb(t + 0.5));
            assert!(h1 > h0 && d1 > d0, "at {t} s");
            assert!(speed(t + 0.5) > speed(t), "at {t} s: {} then {}", speed(t), speed(t + 0.5));
            assert!(lean(t + 0.5) >= lean(t) - 1e-9, "at {t} s");
        }
        assert_eq!(climb(0.0), [0.0, 0.0]);
        assert!(lean(0.0) < 0.01 && lean(10.0) < 0.05 && lean(150.0) > 0.8);
        let [h, d] = climb(ORBIT_S);
        assert!((h - 200_000.0).abs() < 1.0 && (d - 2_000_000.0).abs() < 1.0);
        assert!((6500.0..8500.0).contains(&speed(539.0)), "{}", speed(539.0));
        assert_eq!(climb(700.0), climb(ORBIT_S));
        let l = launch("Falcon 9", CAPE, "LEO");
        // (it stands on its pad's deck)
        assert!((5.0..9.0).contains(&mount(&l)) && mount(&launch("Falcon 9", [10.0, 50.0], "LEO")) == 0.0);
        assert_eq!(foot(&l, -60.0, 5.0)[2], 5.0 + mount(&l));
        assert!((middle(&l, -60.0, 5.0)[2] - 40.0 - mount(&l)).abs() < 0.01);
        assert!(middle(&l, 300.0, 0.0)[0] > foot(&l, 300.0, 0.0)[0]);
    }

    /// The flame never flashes: but for lighting and going out it changes by less than a tenth.
    #[test]
    fn the_flame_does_not_flash() {
        for (from, to) in [(0.0, STAGE_S), (SECOND_S + 1.5, ORBIT_S - 6.0)] {
            let of: Vec<f64> = (0..).map(|k| from + f64::from(k) / 60.0).take_while(|t| *t < to).map(flame).collect();
            let (low, high) = of.iter().fold((f64::MAX, 0.0f64), |(l, h), f| (l.min(*f), h.max(*f)));
            assert!(low > 0.0 && (high - low) / high < 0.1, "{low} to {high}");
        }
        assert_eq!((flame(-4.0), flame(154.0), flame(600.0)), (0.0, 0.0, 0.0));
    }

    #[test]
    fn it_flies_out_over_the_sea() {
        assert_eq!(azimuth(&launch("Falcon 9", CAPE, "LEO")), 90.0);
        assert_eq!(azimuth(&launch("Falcon 9", [-120.611, 34.632], "SSO")), 190.0);
        assert_eq!(azimuth(&launch("Falcon 9", [-120.611, 34.632], "LEO")), 140.0);
        assert_eq!(azimuth(&launch("Ariane 62", [-52.787, 5.256], "SSO")), -10.0);
        assert_eq!((azimuth(&launch("New", [10.0, 50.0], "PO")), azimuth(&launch("New", [10.0, -50.0], ""))), (-10.0, 90.0));
        let [lon, lat] = place(&launch("Falcon 9", CAPE, "LEO"), 100_000.0);
        assert!(lon > CAPE[0] + 0.9 && (lat - CAPE[1]).abs() < 0.1);
    }

    #[test]
    fn its_smoke_spreads_and_goes() {
        let l = launch("Falcon 9", CAPE, "LEO");
        assert!(smoke(&l, -IGNITION_S - 1.0, [5.0, 0.0]).is_empty());
        let most = (0..500).map(|t| smoke(&l, f64::from(t), [5.0, 0.0]).len()).max().unwrap();
        assert!((200..=420).contains(&most), "{most}");
        assert!(smoke(&l, OVER_S, [5.0, 0.0]).is_empty());
        for t in [2.0, 60.0, 200.0] {
            for p in smoke(&l, t, [5.0, 0.0]) {
                assert!((0.0..=1.0).contains(&p.thick) && p.radius > 0.0 && (0.0..=1.05).contains(&p.hot), "{p:?}");
            }
        }
        // the wind takes it east
        let east = |w: f64| smoke(&l, 100.0, [w, 0.0]).iter().map(|p| p.at[0]).sum::<f64>();
        assert!(east(8.0) > east(0.0) + 1000.0);
        assert!(trail(-1.0).is_empty() && trail(OVER_S + 1.0).is_empty());
        assert_eq!(trail(100.0).last().map(|p| p[0]), Some(climb(100.0)[0]));
    }

    /// As long and as wide as the real one, boosters where its family has them, and leaning the way it flies.
    #[test]
    fn the_model_is_the_rockets_size() {
        let of = |name| model(&launch(name, CAPE, "LEO"), false);
        let reach = |m: &Mesh, k: usize| m.vertices.iter().map(|v| f64::from(v.position[k])).fold(0.0, f64::max);
        let falcon = of("Falcon 9 Block 5");
        assert!((reach(&falcon, 2) - 70.0).abs() < 0.01 && (reach(&falcon, 0) - 1.85 * 1.4).abs() < 0.01);
        assert!(reach(&of("Falcon Heavy"), 1) > 4.0 && (reach(&of("Something new"), 2) - 70.0).abs() < 0.01);
        // (its second stage alone: from its bell up)
        assert!((reach(&model(&launch("Falcon 9", CAPE, "LEO"), true), 2) - 70.0 * (1.0 - UPPER_FROM)).abs() < 0.01);
        // (upright its tip is 70 m over its foot, laid over east 70 m east of it)
        let tip = |lean: f64, k: usize| {
            let v = posed(&falcon, 90.0, lean, 1.0, [0.0, 0.0, 5.0], 2.0);
            v.iter().max_by(|a, b| a.position[k].total_cmp(&b.position[k])).unwrap().position
        };
        assert!((tip(0.0, 2)[2] - 75.0).abs() < 0.1 && tip(0.0, 2)[0].abs() < 1.0);
        assert!((tip(0.25 * TAU, 0)[0] - 140.0).abs() < 0.1 && (tip(0.25 * TAU, 0)[2] - 5.0).abs() < 1.0);
    }
}
