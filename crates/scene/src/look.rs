//! Pure part of `realistic.ts` (S1.28; doc 04 §3, §7.2): the light the realistic map is drawn in.
//!
//! [`look_for`] turns the weather ([`Conditions`]) and the sun into a [`Look`]: the sun's light
//! reddened by the air it comes through ([`transmittance`]), the sky's colours, the haze and the
//! exposure. [`display_rgb`] takes a linear colour through the shaders' exposure and gamma for
//! colours worked out on the CPU; [`sky_gradient`] is the sky behind the map (the TypeScript's
//! `skyCss`, as gradient stops instead of CSS) and [`sky_view`] the inputs `Globe.svelte` gives it;
//! [`scene_sun`] and [`from_local`] the sun the map is lit by. [`building_style`] and
//! [`roof_colour`] pick each building's façade, roof and wall colour. The shader code (`rlight`
//! and the layer extensions) is the map crate's.
//!
//! Transliterated as written: `Math.min`/`Math.max` are `geom::js_min`/`js_max` (NaN stays NaN),
//! `Math.round` is [`js_round`], the glow's `toFixed(2)` alphas [`fixed_number`]; colours are linear `f64` triples, and
//! screen colours `u8` (they are whole numbers 0 to 255 in the TypeScript too).

use std::f64::consts::PI;

use rustradar_core::geo::middle;
use rustradar_core::num::{clamp01, fixed_number, js_round};
use rustradar_core::weather::{Conditions, USUAL_WAVES, USUAL_WIND};

use crate::geom::{js_max, js_min};

/// A colour (linear light unless said otherwise), or a direction as east, north, up.
pub type Rgb = [f64; 3];

const DEG: f64 = PI / 180.0;

/// `smooth(a, b, x)`: 0 up to `a`, 1 from `b`, the cubic ease between.
fn smooth(a: f64, b: f64, x: f64) -> f64 {
    let t = clamp01((x - a) / (b - a));
    t * t * (3.0 - 2.0 * t)
}

fn mix(a: Rgb, b: Rgb, t: f64) -> Rgb {
    [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t, a[2] + (b[2] - a[2]) * t]
}

fn scale(a: Rgb, k: f64) -> Rgb {
    a.map(|v| v * k)
}

/// `Math.max(...c)`.
fn max3(c: Rgb) -> f64 {
    js_max(js_max(c[0], c[1]), c[2])
}

// --------------------------------------------------------------- the light

/// The light the realistic map is drawn in this frame (colours linear).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Look {
    /// Towards the sun: east, north and up at the middle of the view.
    pub sun_dir: Rgb,
    /// The sine of the sun's altitude.
    pub sun_up: f64,
    /// The sun's light on a surface facing it (0 when clouds or the night hide it).
    pub sun_color: Rgb,
    /// The sky overhead and at the horizon, and the light thrown up by the ground.
    pub sky_zenith: Rgb,
    pub sky_horizon: Rgb,
    pub ground_color: Rgb,
    /// How strong the sky's light is on surfaces.
    pub ambient: f64,
    /// The air's colour in the distance, its extinction per metre, and from how far out it starts (fog).
    pub haze_color: Rgb,
    pub haze_density: f64,
    pub haze_start: f64,
    /// Aerial perspective, whatever the weather: per metre, the scale of the air's depth `x` that
    /// takes `x · (AERIAL_RAMP + x)` of the light ([`Look::clear_at`]): faint at the middle of the
    /// view, the land fading into the haze towards the horizon.
    pub haze_aerial: f64,
    pub wet: f64,
    pub snow: f64,
    /// Shadows of drifting clouds, 0 to 1.
    pub cloud_shadow: f64,
    /// 0 by day to 1 at night: windows light up.
    pub night: f64,
    /// The blue hour: 0 with the sun up or deep in the night, 1 with it about 4° below the
    /// horizon (clear skies; less under cloud). Lights come on through it.
    pub twilight: f64,
    /// How much of the night sky's stars show: 0 by day and under thick cloud, 1 on a clear
    /// night.
    pub night_sky: f64,
    /// Brightening before the screen's gamma: under cloud a little, at night more.
    pub exposure: f64,
    /// How far bright colours roll off softly ([`shoulder`]) rather than clip: 1 by day, 0 at night.
    pub shoulder: f64,
    /// 0 close in to 1 from far out over the globe, where each place has its own day: its sky's
    /// light only where the sun is up there, its towns' lights where it isn't.
    pub globe: f64,
    /// The share of rooms lit by kind of building at the place's hour (homes, offices, shops,
    /// halls: [`crate::night_windows::rooms_lit`]); [`look_for`] has no clock and gives the
    /// evening's, the map's frame light the hour's.
    pub rooms_lit: [f64; 4],
    /// How far through the year the place's date is, 0 to 1 (the crops' colours; [`look_for`], with no
    /// clock, gives midsummer).
    pub season: f64,
    /// How much of the land in the middle of the view is under snow, whatever the weather, 0 to 1.
    pub lying: f64,
    /// Where the wind blows to, m/s east and north, and how high the sea's waves are, metres.
    pub wind: [f64; 2],
    pub waves: f64,
    /// The lightning lighting the sky and the land: from the camera to it, metres east, north and up, and
    /// how bright, 0 for none.
    pub flash: [f64; 4],
    /// Whether that light is a rocket's flame, on the land alone: 1, else 0.
    pub fire: f64,
    /// How dark the sky is for the height the camera follows a rocket at, 0 to 1 ([`Look::from_height`]).
    pub high: f64,
}

/// The sun's light above the air, as the shading's units go.
pub const SUN: f64 = 3.2;
/// Optical depth of a clear atmosphere straight up (Rayleigh and aerosol), red, green, blue.
const TAU: Rgb = [0.13, 0.19, 0.33];
const DAY_ZENITH: Rgb = [0.06, 0.19, 0.55];
/// A pale blue: the far land fades into it, and the sky meets it at the horizon.
const DAY_HORIZON: Rgb = [0.4, 0.59, 0.84];
const DUSK_HORIZON: Rgb = [0.75, 0.38, 0.16];
/// A clear night's sky: deep navy overhead, a lighter blue towards the horizon, where the far land
/// fades into it (dark, so a night scene is lit by its lights, not by a grey haze).
const NIGHT_ZENITH: Rgb = [0.0004, 0.0016, 0.011];
const NIGHT_HORIZON: Rgb = [0.0018, 0.0062, 0.028];
/// The blue hour's sky overhead, the sun a few degrees under the horizon.
const TWILIGHT_ZENITH: Rgb = [0.006, 0.017, 0.075];
/// ...and at its horizon once the sun's warmth has gone (the sun 2° or more down): a cool lilac
/// grey, the haze the far land fades into, so the blue hour is blue down to the ground.
const TWILIGHT_HORIZON: Rgb = [0.06, 0.068, 0.11];
/// The towns' light in the night's haze ([`Look::haze_color`]): the far land fades into a faint
/// blue-grey rather than black (the sky's own glow over the horizon is `layers::sky`'s).
const NIGHT_HAZE_GLOW: Rgb = [0.0016, 0.0019, 0.0028];
const OVERCAST_ZENITH: Rgb = [0.5, 0.52, 0.56];
const OVERCAST_HORIZON: Rgb = [0.62, 0.63, 0.66];
/// Under cloud at night, the towns' light comes back off it.
const CITY_GLOW: Rgb = [0.006, 0.004, 0.0028];
/// The sky's light on the land on a clear night (the moon's, the stars', the towns' off the air).
const NIGHT_SKY_LIGHT: f64 = 0.016;
/// How much of the day's brightening for a dim scene is kept at night: a little (eyes adapt) but
/// not so much that the night looks like a grey day.
const NIGHT_BRIGHTENING: f64 = 0.12;

/// The share of each colour of the sun's light that comes through the air at `alt_deg`, by
/// Kasten and Young's air mass.
pub fn transmittance(alt_deg: f64, haze: f64) -> Rgb {
    let alt = js_max(alt_deg, -1.0);
    let air_mass = 1.0 / ((js_max(alt, 0.0) * DEG).sin() + 0.50572 * (alt + 6.07995).powf(-1.6364));
    // hazier air dims and reddens it more
    let aerosol = js_min(1.2, haze * 2500.0);
    TAU.map(|tau| (-(tau + aerosol * 0.4) * (air_mass - 1.0) * 0.9).exp())
}

/// How bright a colour looks (Rec. 709's weights).
fn luminance(c: Rgb) -> f64 {
    0.2126 * c[0] + 0.7152 * c[1] + 0.0722 * c[2]
}

/// The daylight of a clear day with the sun 40° up, which the exposure is set for (Streets GL's:
/// no adjusting); dimmer scenes are taken brighter.
const CLEAR_DAYLIGHT: f64 = 1.84;
/// The clear air's own haze, per metre: Streets GL's atmosphere at the ground (about 2 % a kilometre).
const CLEAR_AIR: f64 = 2.2e-5;
/// ...and with the sun up (see [`AERIAL_CENTRE_DAY`]).
const CLEAR_AIR_DAY: f64 = 1e-5;
/// How thick falling rain's veil is, against the camera's distance (fog's is up to 0.86).
const RAIN_MIST: f64 = 0.2;

/// The sky's light on a clear day (Streets GL's is 0.2: a little more, for softer shadows; the
/// shaders' `RL_SKY_LIGHT`).
pub const SKY_LIGHT: f64 = 0.26;
/// The camera's exposure under the sun, a little under Streets GL's, so what faces the sun keeps
/// its colour instead of washing out.
const EXPOSURE: f64 = 0.88;

/// Aerial perspective's air ([`Look::haze_aerial`]): its depth at the middle of the view
/// ([`AERIAL_CENTRE`] times the camera's distance) takes about 6 % of the light there, a quarter
/// three times as far, more than four fifths ten times as far; close in, as for a camera
/// [`AERIAL_NEAREST_M`] out (the air is clear over a few hundred metres).
const AERIAL_CENTRE: f64 = 0.09;
/// ...and with the sun up, when the air is bright and even a little of it greys the land.
const AERIAL_CENTRE_DAY: f64 = 0.06;
const AERIAL_NEAREST_M: f64 = 2000.0;
/// How much of the air's depth counts in a straight line besides its square (see [`Look::haze_aerial`]).
pub const AERIAL_RAMP: f64 = 0.4;

/// `lookFor`'s default camera distance, metres (the TypeScript's default argument).
pub const DEFAULT_CAMERA_M: f64 = 1000.0;

/// The light in some weather with the sun towards `sun` (east, north, up), the camera
/// `camera_metres` from what it looks at ([`DEFAULT_CAMERA_M`] where the TypeScript left it out).
/// The weather's own haze is as Streets GL has it: clear air (a couple of percent a kilometre)
/// whatever the clouds; only fog thickens it, and never so much that the map gets hard to read:
/// at most about a fifth of the way to the middle of the view, more in fog, which only begins half
/// way there. Over it, whatever the weather, aerial perspective ([`Look::haze_aerial`]): faint
/// round the middle of the view, so the map reads, the distance of a tilted view fading into the
/// haze towards the horizon, so depth does (none from far over the globe).
pub fn look_for(c: &Conditions, sun: Rgb, camera_metres: f64) -> Look {
    let sun_up = js_max(-1.0, js_min(1.0, sun[2]));
    // from far out each place on the globe has its own day (the shaders light it): the light's
    // colours are the day's, as with the sun well up, whatever the time in the middle of the view
    let globe = smooth(150_000.0, 600_000.0, camera_metres);
    let real_alt = sun_up.asin() / DEG;
    let alt_deg = real_alt + (js_max(real_alt, 35.0) - real_alt) * globe;
    // daylight from 6° below the horizon (civil twilight) to full from 15° up
    let day = smooth(-6.0, 15.0, alt_deg);
    // the sun up where the camera is: what is the day's alone, so the night stays as it is
    let up = smooth(-1.0, 4.0, real_alt);
    // (a low sun is gold, not orange: the eye takes some of its red for white)
    let sun_through = transmittance(alt_deg, c.haze);
    let sun_through = mix(sun_through, [luminance(sun_through); 3], 0.25 * up * (1.0 - smooth(10.0, 35.0, alt_deg)));
    let sun_color = scale(sun_through, SUN * c.sun * smooth(-0.8, 3.0, alt_deg));
    // the clear sky, warming at its horizon around sunset
    let dusk = clamp01(1.0 - (alt_deg - 1.0).abs() / 9.0) * (1.0 - c.cloud);
    // the blue hour: the sun 0.5° to 10° below the horizon, most at 4°
    let blue = smooth(-10.0, -4.0, alt_deg) * (1.0 - smooth(-4.0, 0.5, alt_deg));
    let twilight = blue * (1.0 - 0.7 * c.cloud);
    let clear_zenith = mix(mix(NIGHT_ZENITH, DAY_ZENITH, day), TWILIGHT_ZENITH, blue * 0.85);
    let warm_horizon = mix(mix(NIGHT_HORIZON, DAY_HORIZON, day), scale(DUSK_HORIZON, js_max(day, 0.15)), dusk * (0.75 - 0.6 * up));
    // (the sunset's warmth gives way to the blue hour's cool once the sun is 2° down)
    let clear_horizon = mix(warm_horizon, TWILIGHT_HORIZON, blue * smooth(-1.0, -3.5, alt_deg) * 0.85);
    // an overcast sky: grey, darker in rain, as bright as the day; at night lit a little by the towns below
    let dim = (0.12 + 0.88 * day) * (1.0 - 0.3 * c.wet) * day;
    let glow = scale(CITY_GLOW, 1.0 - day);
    let grey_zenith = {
        let s = scale(OVERCAST_ZENITH, dim);
        [s[0] + glow[0] * 0.5, s[1] + glow[1] * 0.5, s[2] + glow[2] * 0.5]
    };
    let grey_horizon = {
        let s = scale(OVERCAST_HORIZON, dim);
        [s[0] + glow[0], s[1] + glow[1], s[2] + glow[2]]
    };
    let sky_zenith = mix(clear_zenith, grey_zenith, c.cloud);
    let sky_horizon = mix(clear_horizon, grey_horizon, c.cloud);
    // a dim scene is taken brighter ([`Look::exposure`]), the clear sky over it not: it dims with
    // the sun, so it keeps its blue instead of whitening
    let direct = luminance(sun_color) * js_max(sun_up, 0.0);
    let adapt_to = |ambient: f64, most: f64| js_min(most, js_max(1.0, (CLEAR_DAYLIGHT / js_max(direct + ambient, 1e-3)).powf(0.5 + 0.15 * up * (1.0 - c.cloud))));
    let dimmed = 1.0 - (1.0 - 1.0 / adapt_to(SKY_LIGHT * day, 1.8 + 0.5 * up)) * up * (1.0 - c.cloud) * (1.0 - globe);
    let [sky_zenith, sky_horizon] = [scale(sky_zenith, dimmed), scale(sky_horizon, dimmed)];
    let sky_light = mix(sky_horizon, sky_zenith, 0.5);
    let night = 1.0 - smooth(-7.0, 1.0, alt_deg);
    // Streets GL's light from the sky: grey and the same from every side, a little over a fifth of
    // the sun's on a clear day (softer than Streets GL's fifth); under cloud the sky gives what the sun doesn't; at night a little, so the
    // streets are dim but there to see, not black
    let overcast = luminance(mix(OVERCAST_ZENITH, OVERCAST_HORIZON, 0.5)) * (1.0 - 0.3 * c.wet);
    // ...dimming into the night to the night sky's own faint light (a little more under cloud,
    // which throws back the towns' light)
    let ambient = (SKY_LIGHT + (overcast * 1.1 - SKY_LIGHT) * c.cloud) * (0.15 + 0.85 * day) * (1.0 - night)
        + NIGHT_SKY_LIGHT * (1.0 + 0.5 * c.cloud) * night;
    // the ground throws back about a fifth of what falls on it
    let sun_on_ground = js_max(sun_up, 0.0);
    let ground_color = [0, 1, 2].map(|i| 0.2 * (sky_light[i] + sun_color[i] * sun_on_ground));
    // fog is the air itself lit: whiter than a hazy sky
    let fog = clamp01((c.haze - 3e-4) / 2e-3);
    let fog_colour = scale([0.7, 0.71, 0.72], js_max(day, 0.02));
    let haze_color = mix(sky_horizon, mix(sky_light, fog_colour, 0.5), fog);
    let haze_color = [0, 1, 2].map(|i| haze_color[i] + NIGHT_HAZE_GLOW[i] * night * (1.0 - globe));
    let camera = js_max(camera_metres, 50.0);
    // falling rain: a grey veil from some way out, thickening with the distance (lighter than fog)
    let rain_mist = c.rain * (1.0 - fog);
    // a clear day as Streets GL shows it; a grey one taken a little brighter, as a camera would (more so at night)
    let adapt = adapt_to(ambient, 1.8 + 0.5 * up * (1.0 - c.cloud));
    Look {
        sun_dir: [sun[0], sun[1], sun_up],
        sun_up,
        sun_color,
        sky_zenith,
        sky_horizon,
        ground_color,
        ambient,
        haze_color,
        haze_density: js_max(
            js_min(js_min(c.haze, CLEAR_AIR + (CLEAR_AIR_DAY - CLEAR_AIR) * up) * (1.0 - fog) + c.haze * fog, (0.22 - 0.12 * up * (1.0 - fog) + 0.64 * fog) / camera),
            (rain_mist * RAIN_MIST) / camera,
        ),
        haze_start: js_max(fog * 0.5, rain_mist * 0.3) * camera,
        haze_aerial: (AERIAL_CENTRE + (AERIAL_CENTRE_DAY - AERIAL_CENTRE) * up) * (1.0 - globe) / js_max(camera, AERIAL_NEAREST_M),
        wet: c.wet,
        snow: c.snow,
        cloud_shadow: c.cloud_shadows * 0.85,
        night,
        twilight,
        // (the stars come out after the blue hour, from the sun 6° down to all of them at 14°;
        // from far out the sun's height is the day's, so none)
        night_sky: smooth(-6.0, -14.0, alt_deg) * (1.0 - c.cloud),
        // dim scenes are taken brighter, through the evening more, but less again into the night
        exposure: EXPOSURE * adapt * (1.0 + 2.2 * (1.0 - day) * (1.0 - (1.0 - NIGHT_BRIGHTENING) * night)),
        shoulder: up * (1.0 - globe),
        globe,
        rooms_lit: crate::night_windows::rooms_lit(crate::night_windows::EVENING_HOUR),
        season: 0.5,
        lying: 0.0,
        wind: c.wind,
        waves: c.waves,
        flash: [0.0; 4],
        fire: 0.0,
        high: 0.0,
    }
}

impl Look {
    /// The light as the camera sees it when what it looks at is `over` metres over the ground (a rocket):
    /// the land far below as clear as when it is looked at itself, the sky dark towards space.
    pub fn from_height(self, over: f64, camera_metres: f64) -> Self {
        let camera = camera_metres.max(AERIAL_NEAREST_M);
        let clear = camera / (camera + 3.0 * over.max(0.0));
        Look { haze_density: self.haze_density * clear, haze_aerial: self.haze_aerial * clear, high: smooth(12_000.0, 90_000.0, over), ..self }
    }

    /// How much of what is `metres` from the camera gets through the air to it (`rl_clear`).
    pub fn clear_at(&self, metres: f64) -> f64 {
        let x = metres * self.haze_aerial;
        (-(metres - self.haze_start).max(0.0) * self.haze_density - x * (AERIAL_RAMP + x)).exp()
    }
}

/// The light before the map has set any (`realistic.ts`'s initial `look`): a fine day, the sun
/// to the east, south of it, 47° up.
impl Default for Look {
    fn default() -> Self {
        let fine = Conditions { sun: 1.0, cloud: 0.05, haze: 2e-5, wet: 0.0, snow: 0.0, cloud_shadows: 0.0, rain: 0.0, wind: USUAL_WIND, waves: USUAL_WAVES, thunder: 0.0 };
        look_for(&fine, [0.4, -0.55, 0.73], DEFAULT_CAMERA_M)
    }
}

/// A linear colour as the screen shows it, 0–255, through the same exposure and gamma as the
/// shaders (Streets GL's: no tone curve). The TypeScript's default exposure, the current look's,
/// is the caller's to pass. (A NaN channel comes out 0.)
pub fn display_rgb(linear: Rgb, exposure: f64) -> [u8; 3] {
    linear.map(|v| js_round(255.0 * clamp01(v * exposure).powf(1.0 / 2.2)) as u8)
}

/// Where the day's highlights start to roll off, of the brightest the screen has.
pub const SHOULDER_FROM: f64 = 0.45;

/// A bright colour (linear, exposed) rolled off softly towards white by `k` ([`Look::shoulder`]), so
/// pale roofs and paving in the sun keep their shape instead of clipping (`rl_shoulder`).
pub fn shoulder(v: f64, k: f64) -> f64 {
    let room = 1.0 - SHOULDER_FROM;
    let soft = SHOULDER_FROM + room * (1.0 - (-(v - SHOULDER_FROM) / room).exp());
    if v > SHOULDER_FROM { clamp01(v) + (soft - clamp01(v)) * k } else { v }
}

// --------------------------------------------------------------- the sky behind the map

/// One stop of the sun's glow: at `radius` pixels from its centre, `rgb` (sRGB) at `alpha`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlowStop {
    pub radius: f64,
    pub rgb: [u8; 3],
    /// As CSS was given it: to two decimals.
    pub alpha: f64,
}

/// The sun's glow, a radial gradient drawn over the sky's (normal alpha blending), its colours
/// between the stops interpolated as CSS does, in sRGB bytes, transparent past the last.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SunGlow {
    /// Its centre, pixels from the top left (whole pixels).
    pub at: [f64; 2],
    pub stops: [GlowStop; 4],
}

/// The sky behind the map (the TypeScript's `skyCss`, as stops instead of CSS): from
/// [`top`](Self::top) at the top of the screen down to [`horizon`](Self::horizon) at
/// [`horizon_percent`](Self::horizon_percent) of the way down, the same colour below that
/// (interpolated in sRGB bytes, as CSS does); over it the sun's glow when the sun is in view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SkyGradient {
    pub top: [u8; 3],
    pub horizon: [u8; 3],
    /// 0 (top) to 100 (bottom), a whole number.
    pub horizon_percent: f64,
    pub glow: Option<SunGlow>,
}

/// Space's colours, far out (at the top of the screen and at the horizon).
const SPACE_TOP: Rgb = [4.0, 7.0, 16.0];
const SPACE_HORIZON: Rgb = [12.0, 18.0, 34.0];

fn bytes(c: [u8; 3]) -> Rgb {
    c.map(f64::from)
}

/// The sky behind the map: `top` the elevation (degrees above the horizon) at the top of the
/// screen, `horizon` where the horizon is down it (0 top, 1 bottom), the sun's glow round
/// `sun_at` (pixels) when it is in view; far out, `space`, the globe hangs in space instead.
pub fn sky_gradient(l: &Look, top: f64, horizon: f64, sun_at: Option<[f64; 2]>, space: f64) -> SkyGradient {
    let display_rgb = |c: Rgb, exposure: f64| display_rgb(c.map(|v| shoulder(v * exposure, l.shoulder)), 1.0);
    let elevation_colour = |deg: f64| mix(l.sky_horizon, l.sky_zenith, clamp01((deg * DEG).sin()).sqrt());
    let at_top = mix(bytes(display_rgb(elevation_colour(js_max(top, 0.0)), l.exposure)), SPACE_TOP, js_max(space, l.high)).map(|v| js_round(v) as u8);
    let at_horizon = mix(bytes(display_rgb(l.haze_color, l.exposure)), SPACE_HORIZON, space).map(|v| js_round(v) as u8);
    let at = js_round(clamp01(horizon) * 100.0);
    let sun = max3(l.sun_color);
    let glow = match sun_at {
        Some(sun_at) if sun > 0.05 && space < 1.0 => {
            let glow = display_rgb([0, 1, 2].map(|i| l.sun_color[i] * 0.5 + l.sky_horizon[i]), l.exposure);
            let alpha = js_min(0.85, sun / SUN) * (1.0 - space);
            let [a, faint] = [fixed_number(alpha, 2), fixed_number(alpha * 0.55, 2)];
            Some(SunGlow {
                at: [js_round(sun_at[0]), js_round(sun_at[1])],
                stops: [
                    GlowStop { radius: 0.0, rgb: [255, 252, 240], alpha: a },
                    GlowStop { radius: 14.0, rgb: [255, 250, 235], alpha: a },
                    GlowStop { radius: 40.0, rgb: glow, alpha: faint },
                    GlowStop { radius: 320.0, rgb: glow, alpha: 0.0 },
                ],
            })
        }
        _ => None,
    };
    SkyGradient { top: at_top, horizon: at_horizon, horizon_percent: at, glow }
}

/// The night sky over the gradient (the port's own; the TypeScript's sky had none): how bright its
/// stars are, and how much of the towns' light glows low over the horizon, each 0 to 1.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct NightSky {
    pub stars: f64,
    pub glow: f64,
    /// The blue hour's afterglow over the horizon towards the sun, 0 to 1 ([`Look::twilight`]),
    /// and the sun's azimuth (radians from north, east of it), where it is.
    pub afterglow: f64,
    pub sun_azimuth: f64,
}

/// The night sky for the light `l`, `space` as [`sky_gradient`] has it: stars on a clear night,
/// the towns' glow whatever the cloud (it lights the haze and the clouds' undersides), in the blue
/// hour the afterglow over the horizon the sun has set behind (less under cloud), none from far out
/// (where the globe hangs in space) and none by day.
pub fn night_sky(l: &Look, space: f64) -> NightSky {
    let near = (1.0 - l.globe) * (1.0 - space);
    let afterglow = afterglow(l) * (1.0 - space);
    // (none, and no azimuth, when there is no afterglow: by day the night sky is the default)
    let sun_azimuth = if afterglow > 0.0 { l.sun_dir[0].atan2(l.sun_dir[1]) } else { 0.0 };
    NightSky { stars: js_max(l.night_sky, l.high * l.high) * near, glow: l.night * l.night * near, afterglow, sun_azimuth }
}

/// The blue hour's afterglow over the horizon the sun has set behind, 0 to 1: the twilight, none
/// from far over the globe (the haze and the sky's reflections take it as the sky does: the map's
/// `RLight::afterglow`; the sky has less of it where it hangs in space, [`night_sky`]).
pub fn afterglow(l: &Look) -> f64 {
    // a low sun up lights the air round it as it does once it has set
    let clear = js_min(1.0, max3(l.sun_color) / 0.4);
    let alt = l.sun_dir[2].clamp(-1.0, 1.0).asin() / DEG;
    let low = clear * smooth(-0.8, 2.0, alt) * (1.0 - smooth(4.0, 14.0, alt));
    js_max(l.twilight, low * 0.45) * (1.0 - l.globe)
}

/// What the sky is drawn for (`Globe.svelte`'s `updateLook`, doc 04 §3.6): [`sky_gradient`]'s
/// `top`, `horizon`, `sun_at` and `space`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SkyView {
    pub top: f64,
    pub horizon: f64,
    pub sun_at: Option<[f64; 2]>,
    pub space: f64,
}

/// Over this zoom the map is flat, and the sun can be in view (`Globe.svelte`'s `FLAT_ABOVE_ZOOM`).
const FLAT_ABOVE_ZOOM: f64 = 12.0;

/// The sky's inputs for a view (`zoom`, `pitch` and `bearing` in degrees), the sun as east, north,
/// up ([`scene_sun`]), on a screen `width` × `height` CSS pixels. deck.gl's camera sees
/// 2·atan(1/3) (about 37°) top to bottom; space shows from zoom 11.5 out, wholly from 9.
pub fn sky_view(zoom: f64, pitch: f64, bearing: f64, sun: Rgb, width: f64, height: f64) -> SkyView {
    let half_fov = (1.0_f64 / 3.0).atan() / DEG;
    let tilt = js_max(1.0, pitch);
    let [x, y] = middle();
    let horizon = (1.0 - 3.0 / (tilt * DEG).tan()) / 2.0 + y / height;
    // the sun on the screen, when it is in front of the camera
    let mut sun_at = None;
    if zoom > FLAT_ABOVE_ZOOM && sun[2] > -0.02 {
        let [sb, cb, sp, cp] = [(bearing * DEG).sin(), (bearing * DEG).cos(), (pitch * DEG).sin(), (pitch * DEG).cos()];
        // the camera's forward, right and up, as east, north, up
        let forward = [sb * sp, cb * sp, -cp];
        let right = [cb, -sb, 0.0];
        let up = [sb * cp, cb * cp, sp];
        let dot = |a: [f64; 3], b: Rgb| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
        let ahead = dot(forward, sun);
        if ahead > 0.05 {
            let f = 3.0 * (height / 2.0);
            sun_at = Some([width / 2.0 + x + (dot(right, sun) / ahead) * f, height / 2.0 + y - (dot(up, sun) / ahead) * f]);
        }
    }
    // (written so that with the centre in the middle it is half the view, exactly)
    let above = if y == 0.0 { half_fov } else { ((height / 2.0 + y) / (1.5 * height)).atan() / DEG };
    SkyView { top: tilt + above - 90.0, horizon, sun_at, space: clamp01((11.5 - zoom) / 2.5) }
}

/// The sun the realistic map is lit by, as [east, north, up] at the view: the real one with day
/// and night on; otherwise always a fine afternoon, the sun in the south-west 35° up.
pub fn scene_sun(daylight: bool, real_sun: Rgb) -> Rgb {
    if daylight {
        return real_sun;
    }
    let (az, alt) = (215.0 * DEG, 35.0 * DEG);
    [az.sin() * alt.cos(), az.cos() * alt.cos(), alt.sin()]
}

/// `local` (east, north, up at `lat`, `lon`) as a direction from the Earth's centre, as
/// `core::sun::sun_direction` gives the sun's (the inverse of `core::sun::local_sun`).
pub fn from_local(local: Rgb, lat: f64, lon: f64) -> Rgb {
    let [sin_lat, cos_lat, sin_lon, cos_lon] = [(lat * DEG).sin(), (lat * DEG).cos(), (lon * DEG).sin(), (lon * DEG).cos()];
    let [e, n, u] = local;
    [
        -sin_lon * e - sin_lat * cos_lon * n + cos_lat * cos_lon * u,
        cos_lon * e - sin_lat * sin_lon * n + cos_lat * sin_lon * u,
        cos_lat * n + sin_lat * u,
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustradar_core::assert_close;
    use rustradar_core::num::{js_string, to_fixed};
    use rustradar_core::sun::local_sun;
    use rustradar_core::weather::{PRESETS, Weather, conditions_of};

    fn sun_at(alt_deg: f64, az_deg: f64) -> Rgb {
        let (alt, az) = (alt_deg * PI / 180.0, az_deg * PI / 180.0);
        [az.sin() * alt.cos(), az.cos() * alt.cos(), alt.sin()]
    }
    fn sun_at_south(alt_deg: f64) -> Rgb {
        sun_at(alt_deg, 180.0)
    }
    fn sum(c: Rgb) -> f64 {
        c[0] + c[1] + c[2]
    }
    fn look(c: Conditions, sun: Rgb) -> Look {
        look_for(&c, sun, DEFAULT_CAMERA_M)
    }

    /// The TypeScript's `skyCss` string, from the stops (to compare with what it wrote).
    fn css(sky: &SkyGradient) -> String {
        let rgb = |c: [u8; 3]| format!("rgb({} {} {})", c[0], c[1], c[2]);
        let (top, horizon, at) = (rgb(sky.top), rgb(sky.horizon), js_string(sky.horizon_percent));
        let linear = format!("linear-gradient(to bottom, {top} 0%, {horizon} {at}%, {horizon} 100%)");
        let Some(g) = sky.glow else { return linear };
        let stops: Vec<String> = g
            .stops
            .iter()
            .enumerate()
            .map(|(i, s)| {
                // (the last stop's alpha written as a plain 0)
                let alpha = if i == 3 { "0".to_owned() } else { to_fixed(s.alpha, 2) };
                format!("rgb({} {} {} / {alpha}) {}px", s.rgb[0], s.rgb[1], s.rgb[2], s.radius)
            })
            .collect();
        format!("radial-gradient(circle at {}px {}px, {}), {linear}", js_string(g.at[0]), js_string(g.at[1]), stops.join(", "))
    }

    // realistic map: light

    #[test]
    fn the_low_sun_comes_through_more_air_dimmer_and_redder() {
        let high = transmittance(60.0, 2e-5);
        let low = transmittance(5.0, 2e-5);
        assert!(sum(low) < sum(high));
        assert!(low[0] / low[2] > high[0] / high[2]);
        assert!(low[0] > low[2]);
    }

    /// Beside a rocket high up the land below stays clear and the sky goes dark; at the ground nothing changes.
    #[test]
    fn from_a_rockets_height_the_land_is_clear_and_the_sky_dark() {
        let l = look(PRESETS.sunny, sun_at_south(40.0));
        assert_eq!(l.from_height(0.0, 500.0), l);
        let up = l.from_height(150_000.0, 500.0);
        assert!(up.clear_at(150_000.0) > 0.5 && l.clear_at(150_000.0) < 0.3, "{} {}", up.clear_at(150_000.0), l.clear_at(150_000.0));
        assert!(up.high == 1.0 && night_sky(&up, 0.0).stars > 0.9 && night_sky(&l, 0.0).stars == 0.0);
    }

    #[test]
    fn sun_by_day_in_fine_weather_none_under_cloud_or_at_night() {
        let sunny = look(PRESETS.sunny, sun_at_south(40.0));
        let cloudy = look(PRESETS.cloudy, sun_at_south(40.0));
        let night = look(PRESETS.sunny, sun_at_south(-20.0));
        assert!(max3(sunny.sun_color) > 2.0);
        assert_eq!(max3(cloudy.sun_color), 0.0);
        assert_eq!(max3(night.sun_color), 0.0);
        // a blue sky overhead; a grey one under cloud; a dark one at night, its windows lit
        assert!(sunny.sky_zenith[2] > sunny.sky_zenith[0] * 3.0);
        assert!(cloudy.sky_zenith[2] / cloudy.sky_zenith[0] < 1.2);
        assert!(sum(night.sky_zenith) < 0.05);
        assert_eq!(night.night, 1.0);
        assert_eq!(sunny.night, 0.0);
    }

    #[test]
    fn the_middle_of_the_view_reads_clear_the_distance_fades_fog_closes_in_beyond_the_middle() {
        // the camera 600 m out, as close in over a town: clear to well past the middle of the view
        let near = look_for(&PRESETS.sunny, sun_at_south(40.0), 600.0);
        assert!(near.clear_at(600.0) > 0.95);
        assert!(near.clear_at(1500.0) > 0.85);
        let fog = look_for(&PRESETS.fog, sun_at_south(40.0), 600.0);
        // 3 km out, as a tilted view over a town: aerial perspective, faint at the middle of the
        // view, more the further off, most of the way into the haze ten times as far
        let clear = look_for(&PRESETS.sunny, sun_at_south(40.0), 3000.0);
        assert!(clear.clear_at(3000.0) > 0.85);
        let mut last = 1.0;
        for times in [2.0, 3.0, 5.0, 10.0] {
            let seen = clear.clear_at(3000.0 * times);
            assert!(seen < last, "{times}: {seen}");
            last = seen;
        }
        assert!(clear.clear_at(9000.0) > 0.5);
        assert!(clear.clear_at(30_000.0) < 0.45);
        // none from far over the globe
        assert_eq!(look_for(&PRESETS.sunny, sun_at_south(40.0), 1e6).haze_aerial, 0.0);
        // fog
        assert!(fog.clear_at(300.0) > 0.95);
        assert!(fog.clear_at(600.0) > 0.5);
        assert!(fog.clear_at(2400.0) < 0.1);
        // far out, the map is still there to read, whatever the weather
        for preset in PRESETS.values() {
            assert!(look_for(&preset, sun_at_south(40.0), 50_000.0).clear_at(50_000.0) > 0.4);
        }
    }

    /// The night is taken brighter than a sunny day (eyes adapt), but since the night batch no
    /// longer about three times as bright as a grey day (which made the night a grey dusk): a
    /// little brighter than a grey day, and the land under it, lit by the night sky alone, far
    /// darker than by day: the night's light is its lights'.
    #[test]
    fn a_sunny_day_is_taken_darker_than_a_grey_one_so_it_isn_t_washed_out_the_night_brighter() {
        let sunny = look(PRESETS.sunny, sun_at_south(40.0));
        let cloudy = look(PRESETS.cloudy, sun_at_south(40.0)).exposure;
        assert!(sunny.exposure < cloudy * 0.8);
        assert!(sunny.exposure >= 0.5);
        let night = look(PRESETS.sunny, sun_at_south(-20.0));
        assert!(night.exposure > cloudy && night.exposure < cloudy * 1.6, "{} vs {cloudy}", night.exposure);
        // the land's light on screen (sun and sky, times the exposure)
        let seen = |l: &Look| (luminance(l.sun_color) * l.sun_up.max(0.0) + l.ambient) * l.exposure;
        assert!(seen(&night) < seen(&sunny) / 25.0, "{} vs {}", seen(&night), seen(&sunny));
    }

    /// The blue hour: none with the sun up or deep in the night, most with it about 4° under the
    /// horizon, less under cloud; the sky overhead then a deep blue, brighter than the night's and
    /// bluer than the day's. Stars only on a clear night, close in.
    #[test]
    fn twilight_peaks_in_the_blue_hour_and_stars_come_out_on_clear_nights() {
        let at = |alt: f64| look(PRESETS.sunny, sun_at_south(alt));
        assert_eq!(at(20.0).twilight, 0.0);
        assert_eq!(at(1.0).twilight, 0.0);
        assert!(at(-4.0).twilight > 0.95);
        assert!(at(-2.0).twilight > 0.5 && at(-7.0).twilight > 0.3);
        assert_eq!(at(-20.0).twilight, 0.0);
        assert!(look(PRESETS.cloudy, sun_at_south(-4.0)).twilight < 0.4);
        let (blue, night, day) = (at(-4.0), at(-20.0), at(40.0));
        let shown = |l: &Look| display_rgb(l.sky_zenith, l.exposure);
        assert!(sum(blue.sky_zenith) > sum(night.sky_zenith) * 3.0);
        assert!(shown(&blue)[2] > shown(&night)[2] + 40, "{:?} vs {:?}", shown(&blue), shown(&night));
        assert!(blue.sky_zenith[2] / blue.sky_zenith[0] > day.sky_zenith[2] / day.sky_zenith[0]);
        // the night sky: navy, dark
        let top = shown(&night);
        assert!(top[2] > top[0] + 15 && top.iter().all(|&c| c < 60), "{top:?}");
        assert_eq!(day.night_sky, 0.0);
        // none in the blue hour (the sun 4.5° down: the dusk shots), some by 10° down, all by 14°
        assert_eq!(at(-4.5).night_sky, 0.0);
        assert!(at(-10.0).night_sky > 0.3 && at(-10.0).night_sky < 0.7);
        // the blue hour's horizon (and the haze the land fades into) cool, not the sunset's orange
        let dusk = at(-4.5);
        assert!(dusk.sky_horizon[2] > dusk.sky_horizon[0] && dusk.haze_color[2] > dusk.haze_color[0], "{:?}", dusk.sky_horizon);
        assert!(at(-0.5).sky_horizon[0] > at(-0.5).sky_horizon[2], "the sunset still warm");
        // (a fine day's few clouds hide a few of the stars)
        assert!(night.night_sky > 0.9);
        assert_eq!(look(PRESETS.cloudy, sun_at_south(-20.0)).night_sky, 0.0);
        assert_eq!(look_for(&PRESETS.sunny, sun_at_south(-20.0), 1e6).night_sky, 0.0, "none from far out");
        let sky = night_sky(&night, 0.0);
        assert_eq!((sky.stars, sky.glow), (night.night_sky, 1.0));
        assert_eq!(night_sky(&night, 1.0), NightSky::default(), "none in space");
        assert_eq!(night_sky(&day, 0.0), NightSky::default(), "none by day");
    }

    #[test]
    fn the_screen_s_colours_come_through_the_same_curve_as_the_shaders() {
        assert_eq!(display_rgb([0.0, 0.0, 0.0], 1.0), [0, 0, 0]);
        let (dim, bright) = (display_rgb([0.2, 0.2, 0.2], 1.0)[0], display_rgb([2.0, 2.0, 2.0], 1.0)[0]);
        assert!(bright > dim);
        // (`<= 255` holds for a u8 by its type)
        assert_eq!(bright, 255);
    }

    /// By day bright colours roll off instead of clipping, never past white and never out of order;
    /// the dark ones, and all of the night's, are as they were.
    #[test]
    fn the_day_s_highlights_roll_off_softly() {
        assert_eq!(shoulder(0.3, 1.0), 0.3);
        assert_eq!(shoulder(1.7, 0.0), 1.0);
        let steps: Vec<f64> = [0.45, 0.6, 0.9, 1.2, 2.0, 4.0].map(|v| shoulder(v, 1.0)).to_vec();
        assert!(steps.windows(2).all(|w| w[0] < w[1]) && steps[5] < 1.0, "{steps:?}");
        assert_eq!(look(PRESETS.sunny, sun_at_south(-1.5)).shoulder, 0.0);
        assert_eq!(look(PRESETS.sunny, sun_at_south(40.0)).shoulder, 1.0);
    }

    #[test]
    fn the_sky_behind_the_map_its_horizon_where_the_tilt_puts_it_the_sun_s_glow_when_in_view() {
        let l = look(PRESETS.sunny, sun_at_south(30.0));
        // the stops themselves...
        assert_eq!(sky_gradient(&l, 3.0, 0.25, None, 0.0).horizon_percent, 25.0);
        assert_eq!(sky_gradient(&l, 3.0, -0.5, None, 0.0).horizon_percent, 0.0);
        let glow = sky_gradient(&l, 3.0, 0.25, Some([400.0, 120.0]), 0.0).glow.expect("the sun's glow");
        assert_eq!(glow.at, [400.0, 120.0]);
        // ...and as the TypeScript wrote them
        assert!(css(&sky_gradient(&l, 3.0, 0.25, None, 0.0)).contains(" 25%"));
        assert!(css(&sky_gradient(&l, 3.0, -0.5, None, 0.0)).contains(" 0%"));
        assert!(css(&sky_gradient(&l, 3.0, 0.25, Some([400.0, 120.0]), 0.0)).contains("radial-gradient(circle at 400px 120px"));
        // under cloud, no sun to glow
        let cloudy = sky_gradient(&look(PRESETS.cloudy, sun_at_south(30.0)), 3.0, 0.25, Some([400.0, 120.0]), 0.0);
        assert!(cloudy.glow.is_none());
        assert!(!css(&cloudy).contains("radial-gradient"));
    }

    #[test]
    fn without_day_and_night_a_fine_afternoon_a_local_direction_turns_into_the_earth_s_and_back() {
        let sun = scene_sun(false, [0.0, 0.0, -1.0]);
        assert!(sun[2] > 0.5);
        assert_eq!(scene_sun(true, [0.1, 0.2, 0.3]), [0.1, 0.2, 0.3]);
        let back = local_sun(from_local(sun, 55.6, 13.0), 55.6, 13.0);
        for i in 0..3 {
            assert_close!(back[i], sun[i], 9);
        }
    }

    // realistic map: weather

    fn weather(over: impl FnOnce(&mut Weather)) -> Conditions {
        let mut w = Weather {
            cloud: 0.0,
            cloud_low: 0.0,
            fog: 0.0,
            precipitation: 0.0,
            symbol: "clearsky_day".to_owned(),
            temperature: 12.0,
            ..Default::default()
        };
        over(&mut w);
        conditions_of(&w)
    }

    #[test]
    fn clear_sky_sun_overcast_none_broken_cloud_some_and_the_clouds_shadows() {
        assert_eq!(weather(|_| {}).sun, 1.0);
        let overcast = weather(|w| {
            (w.cloud, w.cloud_low, w.symbol) = (0.995, 0.95, "cloudy".into());
        });
        assert_eq!(overcast.sun, 0.0);
        let broken = weather(|w| {
            (w.cloud, w.cloud_low, w.symbol) = (0.55, 0.3, "partlycloudy_day".into());
        });
        assert!(broken.sun > 0.2);
        assert!(broken.sun < 0.9);
        assert!(broken.cloud_shadows > 0.5);
    }

    #[test]
    fn rain_wets_fog_closes_in_snow_lies() {
        let rain = weather(|w| (w.cloud, w.precipitation, w.symbol) = (1.0, 1.5, "rain".into()));
        assert!(rain.wet > 0.7);
        let fog = weather(|w| (w.cloud, w.fog, w.symbol) = (1.0, 0.9, "fog".into()));
        assert!(fog.haze > 1e-3);
        let snow = weather(|w| (w.cloud, w.precipitation, w.symbol, w.temperature) = (1.0, 0.5, "snow".into(), -2.0));
        assert_eq!(snow.snow, 1.0);
        // rain below freezing is snow
        let frozen = weather(|w| (w.cloud, w.precipitation, w.symbol, w.temperature) = (1.0, 0.5, "rain".into(), -1.0));
        assert_eq!(frozen.snow, 1.0);
    }

    #[test]
    fn rain_falls_more_in_a_downpour_and_veils_the_distance_fog_more() {
        assert!(weather(|w| (w.cloud, w.precipitation, w.symbol) = (1.0, 0.2, "lightrain".into())).rain > 0.3);
        assert_eq!(weather(|w| (w.cloud, w.precipitation, w.symbol) = (1.0, 3.0, "heavyrain".into())).rain, 1.0);
        assert_eq!(weather(|w| (w.cloud, w.fog, w.symbol) = (1.0, 0.9, "fog".into())).rain, 0.0);
        let [cloudy, rain, fog] = [PRESETS.cloudy, PRESETS.rain, PRESETS.fog].map(|c| look_for(&c, [0.4, -0.55, 0.73], 1500.0));
        // three times as far off as the middle of the view
        assert!(rain.clear_at(4500.0) < cloudy.clear_at(4500.0) * 0.8);
        assert!(fog.clear_at(4500.0) < rain.clear_at(4500.0));
        // and near the camera all is clear but for the faintest aerial perspective
        assert!(rain.clear_at(300.0) > 0.98);
    }

    // new tests: the TypeScript's own answers (bun, realistic.ts) for the same inputs

    /// Within a few units in the last place: `sin`, `asin`, `pow`, `exp` and `sqrt` may differ in
    /// the last bit between JavaScriptCore and the C library.
    fn near(a: f64, b: f64) -> bool {
        a == b || (a - b).abs() <= 1e-13 * a.abs().max(b.abs())
    }
    fn near3(a: Rgb, b: Rgb) -> bool {
        (0..3).all(|i| near(a[i], b[i]))
    }

    #[test]
    fn transmittance_matches_the_typescript() {
        let cases: [(f64, f64, Rgb); 6] = [
            (-30.0, 0.0, [0.04120011816721661, 0.009454113863607021, 0.00030477056350122804]),
            (-0.5, 0.0, [0.023793803568191545, 0.004237790715006419, 7.563381075077447e-05]),
            (0.0, 2e-5, [0.006845613950337446, 0.0009323465446083154, 8.898065725871216e-06]),
            (5.0, 1.4e-4, [0.10421415725853848, 0.06305045346832178, 0.019519335673142596]),
            (35.0, 2e-5, [0.9049356289025153, 0.8694903422152062, 0.7920901344191015]),
            (90.0, 4.5e-3, [1.000158128972213, 1.000173683992248, 1.0002099799798043]),
        ];
        for (alt, haze, expected) in cases {
            let got = transmittance(alt, haze);
            assert!(near3(got, expected), "transmittance({alt}, {haze}) = {got:?}, not {expected:?}");
        }
    }

    /// The TypeScript's answers, but where the port's look is its own: the day's sky colours, the
    /// sky's light, the exposure and the aerial perspective, and the night's (the night batch's
    /// grade: a navy night sky, the towns' glow under cloud halved, the sky's light dimming into
    /// the night instead of rising, the night taken only a little brighter; these numbers were
    /// moved on purpose with it).
    #[test]
    fn look_for_matches_the_typescript_but_for_the_port_s_own_light() {
        // fog, the sun just up, 1.5 km out
        let l = look_for(&PRESETS.fog, [0.0, 0.99, 0.01], 1500.0);
        assert!(near3(l.sun_color, [3.3395839439647353e-9, 7.361046108345555e-10, 8.897210038141619e-11]));
        assert!(near3(l.sky_zenith, [0.03609296711002639, 0.03667717136215271, 0.038919972906748784]));
        assert!(near3(l.sky_horizon, [0.04650500502499198, 0.045645971750687214, 0.0467525052089503]));
        assert!(near3(l.ground_color, [0.008259797220181006, 0.008232314312756202, 0.008567247811747853]));
        // (the night's haze glow, `NIGHT_HAZE_GLOW`, a hair of it with the sun just up)
        assert!(near3(l.haze_color, [0.10206442301237947, 0.10316107089269792, 0.10516870605345481]));
        assert!(near(l.ambient, 0.19517347778271896));
        assert!(near(l.haze_density, 0.0005733333333333334));
        assert!(near(l.haze_start, 750.0));
        assert!(near(l.haze_aerial, 4.148044322722297e-5));
        assert!(near(l.exposure, 4.238916829091104));
        assert!(near(l.night, 0.00824379029842004));
        // the sun just up: no blue hour yet
        assert_eq!((l.twilight, l.night_sky), (0.0, 0.0));
        assert_eq!((l.wet, l.snow, l.cloud_shadow, l.globe), (0.35, 0.0, 0.0, 0.0));
        // rain at night, from far out over the globe
        let l = look_for(&PRESETS.rain, [0.0, 0.0, -1.0], 400_000.0);
        assert_eq!(l.sun_dir, [0.0, 0.0, -1.0]);
        assert_eq!(l.sun_color, [0.0; 3]);
        assert!(near(l.globe, 0.5829903978052127));
        assert!(near3(l.sky_zenith, [0.003, 0.002, 0.0014000000000000002]));
        assert!(near3(l.ground_color, [0.0009000000000000002, 0.0006000000000000001, 0.00042000000000000007]));
        assert!(near(l.ambient, 0.024));
        assert!(near(l.haze_density, 5.5e-07));
        assert!(near(l.haze_start, 120_000.0));
        assert!(near(l.haze_aerial, 1.251028806584362e-7 * 0.09 / 0.12));
        assert!(near(l.exposure, 2.002176));
        assert_eq!(l.night, 1.0);
        // under cloud, and from far out: no stars
        assert_eq!(l.night_sky, 0.0);
        // the light before the map sets one
        let l = Look::default();
        assert!(near3(l.sun_color, [3.0447308170502083, 2.9847535181701463, 2.8493609566251017]));
        assert_eq!(l.exposure, 0.88);
    }

    /// What the TypeScript wrote, in the port's own sky colours (the dusk's moved a level or two
    /// with the night batch's navy night sky, which the evening sky is mixed from, and a level
    /// again with its bluer one; the day's horizon is bluer too).
    #[test]
    fn sky_gradient_writes_what_the_typescript_wrote() {
        let sunny = look(PRESETS.sunny, [0.4, -0.55, 0.73]);
        assert_eq!(
            css(&sky_gradient(&sunny, -5.0, 0.7, Some([400.4, 120.5]), 0.0)),
            "radial-gradient(circle at 400px 121px, rgb(255 252 240 / 0.85) 0px, rgb(255 250 235 / 0.85) 14px, \
             rgb(248 250 251 / 0.47) 40px, rgb(248 250 251 / 0) 320px), \
             linear-gradient(to bottom, rgb(161 189 213) 0%, rgb(161 189 213) 70%, rgb(161 189 213) 100%)"
        );
        let dusk = look(PRESETS.sunny, [0.1, 0.9, 0.05]);
        assert_eq!(
            css(&sky_gradient(&dusk, 20.0, 1.3, Some([-30.5, 2.5]), 0.3)),
            "radial-gradient(circle at -30px 3px, rgb(255 252 240 / 0.09) 0px, rgb(255 250 235 / 0.09) 14px, \
             rgb(244 234 226 / 0.05) 40px, rgb(244 234 226 / 0) 320px), \
             linear-gradient(to bottom, rgb(91 110 145) 0%, rgb(126 138 158) 100%, rgb(126 138 158) 100%)"
        );
        let night = look(PRESETS.snow, [0.0, 0.0, -1.0]);
        assert_eq!(
            css(&sky_gradient(&night, 70.0, 0.0, Some([1.0, 2.0]), 0.999)),
            "linear-gradient(to bottom, rgb(4 7 16) 0%, rgb(12 18 34) 0%, rgb(12 18 34) 100%)"
        );
    }

    #[test]
    fn sky_view_puts_the_horizon_and_the_sun_where_the_camera_sees_them() {
        // flat on: the horizon far above the screen, no sun in view, the top 70° short of overhead
        let v = sky_view(14.0, 0.0, 0.0, [0.0, -0.5, 0.86], 800.0, 600.0);
        assert!(v.horizon < -80.0);
        assert!(v.sun_at.is_none());
        assert_close!(v.top, 1.0 + (1.0_f64 / 3.0).atan() / DEG - 90.0, 12);
        assert_eq!(v.space, 0.0);
        // tilted 75° towards the setting sun straight ahead: in the middle across, on the horizon
        let v = sky_view(15.0, 75.0, 0.0, sun_at(0.0, 0.0), 800.0, 600.0);
        let [x, y] = v.sun_at.expect("the sun in view");
        assert_close!(x, 400.0, 9);
        assert!(v.horizon > 0.0 && v.horizon < 0.5);
        assert_close!(y / 600.0, v.horizon, 12);
        // 10° up it is above the top of the screen (the camera sees 18.4° above its middle)
        assert!(sky_view(15.0, 75.0, 0.0, sun_at(10.0, 0.0), 800.0, 600.0).sun_at.expect("ahead")[1] < 0.0);
        // turned away from it: not in view; far out: space
        assert!(sky_view(15.0, 75.0, 180.0, sun_at(10.0, 0.0), 800.0, 600.0).sun_at.is_none());
        assert_eq!(sky_view(8.0, 0.0, 0.0, sun_at(10.0, 0.0), 800.0, 600.0).space, 1.0);
        assert_close!(sky_view(10.25, 0.0, 0.0, sun_at(10.0, 0.0), 800.0, 600.0).space, 0.5, 12);
    }

    #[test]
    fn display_rgb_scene_sun_and_from_local_match_the_typescript() {
        assert_eq!(display_rgb([0.2, 0.3, 0.4], 1.0), [123, 148, 168]);
        assert_eq!(display_rgb([0.01, 0.5, 0.0031], 2.3), [46, 255, 27]);
        assert_eq!(display_rgb([0.123, 0.456, 0.789], 0.7), [84, 152, 195]);
        assert!(near3(scene_sun(false, [0.0; 3]), [-0.46984631039295427, -0.6710100716628343, 0.573576436351046]));
        assert!(near3(from_local([0.1, 0.2, 0.3], 55.6, 13.0), [-0.018142203270302304, 0.0984419531272922, 0.36052745016847615]));
        assert!(near3(from_local([-0.4, 0.5, 0.7], -33.0, -70.5), [-0.09018668183726702, -0.9436183920225325, 0.038087959462193066]));
    }
}
