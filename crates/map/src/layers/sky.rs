//! The sky behind the realistic map (item R1; doc 04 §3.6, doc 03 §12): today the map container's
//! CSS background (`skyCss`, `realistic.ts:189-207`), set by `updateLook` before every frame
//! (G:3661-3681); here the first thing the map pass draws on the realistic basemap, one triangle
//! over the whole target (`shaders/sky.wgsl`), under everything else.
//!
//! Each frame, for that frame's camera: the light ([`look::frame_look`]), the sky's inputs
//! (`scene::look::sky_view`: the elevation of the top of the screen, where the horizon is, the sun on
//! the screen when it is in front of the camera on the flat map, how much of space shows) and its
//! gradient (`scene::look::sky_gradient`: the top's and the horizon's colours as whole bytes, the
//! horizon at a whole percent, the sun's glow), drawn as CSS draws it ([`twin`]). At night, over it
//! (the port's own, `scene::look::night_sky`): the towns' warm glow low over the horizon and the
//! stars, fixed to the sky ([`night_twin`]). Far out, in space: the stars whatever the hour, the
//! sun, and over the ground the Earth's atmosphere ([`Sky::air`]).
//!
//! This layer's [`Input`] is also what the realistic map's light is made from (the chosen or live
//! weather, the *daylight* setting): every realistic layer reads `SceneInput::sky` through
//! [`look::LightUniform`].
//!
//! Deviations: the sky is drawn into the map target (today the browser composites the transparent
//! canvas over the container's background: the same picture, as the layers blend over it with
//! deck's blending either way). The dark and satellite basemaps keep the clear colour, the page's
//! own `--ink` today.

use rustradar_core::geo::{Basemap, middle};
use rustradar_core::weather::Conditions;
use rustradar_scene::camera::ViewState;
use rustradar_scene::look::{NightSky, SkyGradient, night_sky, sky_gradient, sky_view};

use super::{DrawCx, Init, Layer, Pass, PrepareCx};
use crate::look;
use crate::pipelines::{Desc, build_blended};
use crate::shaders;
use crate::state::{DrawState, color_target};
use crate::textures::Sampling;

/// `shaders/sky.wgsl`.
pub const SHADER: &str = include_str!("../shaders/sky.wgsl");

/// What the realistic map is lit by (`SceneInput::sky`): the weather (`sky` in `Globe.svelte`:
/// the chosen preset, or the live weather's conditions; `None` until it has come, a fine day) and
/// the *daylight* setting (off: the fixed afternoon sun).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Input {
    /// Whether the sky and the realistic ground are drawn at all (on the realistic basemap). Off
    /// in a scene made with `SceneInput::new`, which has nothing on it; the app's scene builder
    /// always turns it on.
    pub shown: bool,
    pub weather: Option<Conditions>,
    pub daylight: bool,
}

/// How strong the northern and southern lights are (`backend::aurora::Oval`: percent, a value for each
/// whole degree, [`AURORA_SIZE`]); none: none are drawn.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Aurora(pub Option<std::sync::Arc<[u8]>>);

/// Longitudes 0° to 359°, and latitudes from 90° to −90°.
pub const AURORA_SIZE: [u32; 2] = [360, 181];

/// The values as a texture's (255 for 100 %), each the mean of those round it: the forecast's whole
/// degrees and whole percents show as steps otherwise.
fn smoothed(percent: &[u8]) -> Vec<u8> {
    let [w, h] = AURORA_SIZE.map(|n| n as i32);
    let mean = |x: i32, y: i32| {
        let round = (-2..=2).flat_map(|dy| (-4..=4).map(move |dx| ((y + dy).clamp(0, h - 1) * w + (x + dx).rem_euclid(w)) as usize));
        (round.map(|i| f32::from(percent[i])).sum::<f32>() / 45.0 * 2.55).round() as u8
    };
    (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).map(|(x, y)| mean(x, y)).collect()
}

/// [`Aurora`] as a texture (one black pixel for none).
fn aurora_texture(gpu: &crate::gpu::Gpu, aurora: &Aurora) -> wgpu::TextureView {
    let [w, h] = AURORA_SIZE;
    let (size, values) = match &aurora.0 {
        Some(v) if v.len() == (w * h) as usize => ([w, h], smoothed(v)),
        _ => ([1, 1], vec![0]),
    };
    let descriptor = wgpu::TextureDescriptor {
        label: Some("aurora"),
        size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: wgpu::TextureFormat::R8Unorm,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
    };
    let texture = wgpu::util::DeviceExt::create_texture_with_data(&gpu.device, &gpu.queue, &descriptor, wgpu::util::TextureDataOrder::LayerMajor, &values);
    texture.create_view(&Default::default())
}

/// `sky.wgsl`'s `Sky`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, bytemuck::Pod, bytemuck::Zeroable)]
pub struct SkyUniform {
    /// The top's colour (0–1); `[3]`: the blue hour's afterglow, 0 to 1.
    pub top: [f32; 4],
    /// The horizon's colour (0–1); `[3]`: where the horizon is, 0 (top) to 1 (bottom).
    pub horizon: [f32; 4],
    /// The glow's centre (CSS pixels), its alpha at 0 and 14 px, its alpha at 40 px.
    pub glow_at: [f32; 4],
    /// The glow's colour at 40 and 320 px (0–1); `[3]`: 1 when there is a glow.
    pub glow: [f32; 4],
    /// The camera's bearing and pitch (radians), its focal length (CSS pixels); `[3]`: the sun's
    /// azimuth (radians from north, east of it).
    pub camera: [f32; 4],
    /// The night sky: the stars' brightness, the towns' glow; the camera's longitude and latitude
    /// (degrees), where the towns' lights are looked up.
    pub night: [f32; 4],
    /// Where the camera looks: CSS pixels right of and below the canvas's middle; `[2]`: how much
    /// of space shows, 0 to 1.
    pub middle: [f32; 4],
    /// Towards the sun: east, north and up at the view's centre.
    pub sun: [f32; 4],
    /// The lightning (`Look::flash`).
    pub flash: [f32; 4],
}

/// `sky.wgsl`'s `CITY_GLOW`, `CITY_GLOW_MIX` and `CITY_GLOW_DEG`: the towns' light in the haze over
/// the horizon (sRGB 0–1, a pale blue grey), the share of it mixed in at the horizon at full night,
/// and the degrees an e-fold over which it fades above and below the horizon.
pub const CITY_GLOW: [f64; 3] = [0.4, 0.45, 0.56];
pub const CITY_GLOW_MIX: f64 = 0.42;
pub const CITY_GLOW_DEG: f64 = 5.0;
/// `sky.wgsl`'s `CITY_GLOW_FLOOR`: the glow's share where no towns are about (the rest as bright
/// as the lights round the horizon's way, [`lights_strength`]).
pub const CITY_GLOW_FLOOR: f64 = 0.25;
/// `sky.wgsl`'s `CITY_GLOW_REACH_KM`, `CITY_GLOW_WEIGHT`, `CITY_GLOW_GAIN`: where the towns'
/// lights are looked up the horizon's way (NASA's Black Marble at the mip levels
/// [`CITY_GLOW_LEVEL`], about as coarse as each place is far), how much each counts, and the gain
/// on their brightness's square root.
pub const CITY_GLOW_REACH_KM: [f64; 3] = [6.0, 18.0, 45.0];
pub const CITY_GLOW_WEIGHT: [f64; 3] = [0.25, 0.35, 0.4];
pub const CITY_GLOW_GAIN: f64 = 2.5;
pub const CITY_GLOW_LEVEL: [f64; 3] = [0.0, 1.0, 2.0];
/// `sky.wgsl`'s `CITY_GLOW_SKIP_DEG`: no glow is worked out further than this from the horizon.
pub const CITY_GLOW_SKIP_DEG: f64 = 30.0;
/// `sky.wgsl`'s `AFTERGLOW*`: the blue hour's afterglow over the horizon the sun has set behind
/// (sRGB 0–1, a warm rose), the share of it mixed in at the horizon towards the sun at full
/// twilight, the degrees an e-fold over which it fades up the sky, and how sharply it falls off
/// round the horizon away from the sun (the power of the cosine's half-turn `(1 + cos)/2`).
pub const AFTERGLOW: [f64; 3] = [1.0, 0.64, 0.48];
pub const AFTERGLOW_MIX: f64 = 0.5;
pub const AFTERGLOW_DEG: f64 = 7.0;
pub const AFTERGLOW_POWER: f64 = 2.0;
/// `sky.wgsl`'s stars: a lattice of cells [`STAR_CELL_DEG`] a side in the Earth's longitude and
/// latitude ([`STAR_CELLS`] round its equator), [`STAR_SHARE`] of them with a star, a Gaussian of
/// [`STAR_SIGMA_PX`] device pixels whose light over each pixel's square times [`STAR_GAIN`] is
/// drawn, coming out between [`STAR_FROM_DEG`] and [`STAR_FULL_DEG`] over the horizon.
pub const STAR_CELL_DEG: f64 = 0.36;
pub const STAR_CELLS: i32 = 1000;
pub const STAR_SHARE: f64 = 0.05;
pub const STAR_SIGMA_PX: f64 = 0.7;
pub const STAR_GAIN: f64 = 3.0;
pub const STAR_FROM_DEG: f64 = 0.3;
pub const STAR_FULL_DEG: f64 = 3.0;

/// The sky's camera: the view's bearing and pitch, and deck's focal length on a canvas `height`
/// CSS pixels high (it sees 2·atan(1/3) top to bottom).
fn camera(view: &ViewState, height: f64) -> [f32; 4] {
    [view.bearing.to_radians() as f32, view.pitch.to_radians() as f32, (1.5 * height) as f32, 0.0]
}

impl SkyUniform {
    /// The uniform for the gradient `g`, the night sky `night`, and the camera `view` on a canvas
    /// `height` CSS pixels high, the sun towards `sun` (east, north, up).
    pub fn new(g: &SkyGradient, night: &NightSky, view: &ViewState, height: f64, sun: [f64; 3]) -> Self {
        let space = sky_view(view.zoom, view.pitch, view.bearing, sun, height, height).space;
        let stars = [night.stars as f32, night.glow as f32, view.longitude as f32, view.latitude as f32];
        let plain = SkyUniform::from(g);
        let mut camera = camera(view, height);
        camera[3] = night.sun_azimuth as f32;
        let top = [plain.top[0], plain.top[1], plain.top[2], night.afterglow as f32];
        let [x, y] = middle();
        SkyUniform { camera, night: stars, top, middle: [x as f32, y as f32, space as f32, 0.0], sun: [sun[0] as f32, sun[1] as f32, sun[2] as f32, 0.0], ..plain }
    }
}

impl From<&SkyGradient> for SkyUniform {
    /// The gradient alone, with no night sky.
    fn from(g: &SkyGradient) -> Self {
        let c = |rgb: [u8; 3], a: f64| [f32::from(rgb[0]) / 255.0, f32::from(rgb[1]) / 255.0, f32::from(rgb[2]) / 255.0, a as f32];
        let (glow_at, glow) = match &g.glow {
            Some(glow) => ([glow.at[0] as f32, glow.at[1] as f32, glow.stops[0].alpha as f32, glow.stops[2].alpha as f32], c(glow.stops[2].rgb, 1.0)),
            None => ([0.0; 4], [0.0; 4]),
        };
        SkyUniform { top: c(g.top, 0.0), horizon: c(g.horizon, g.horizon_percent / 100.0), glow_at, glow, camera: [0.0; 4], night: [0.0; 4], middle: [0.0; 4], sun: [0.0; 4], flash: [0.0; 4] }
    }
}

/// The sky of a frame: `look` (that frame's light) for the camera `view` on a canvas of `size` CSS
/// pixels (`updateLook`'s `skyCss` call, G:3662-3680).
pub fn gradient(look: &look::Look, view: &rustradar_scene::camera::ViewState, size: [f64; 2]) -> SkyGradient {
    let at = sky_view(view.zoom, view.pitch, view.bearing, look.sun_dir, size[0], size[1]);
    sky_gradient(look, at.top, at.horizon, at.sun_at, at.space)
}

/// The night sky of a frame: `look`'s, as far out as `view` is (space shows from zoom 11.5 out).
pub fn night(look: &look::Look, view: &ViewState, size: [f64; 2]) -> NightSky {
    let at = sky_view(view.zoom, view.pitch, view.bearing, look.sun_dir, size[0], size[1]);
    night_sky(look, at.space)
}

/// `sky.wgsl`'s `pcg`: PCG's output permutation of a 32-bit state.
pub fn pcg(v: u32) -> u32 {
    let state = v.wrapping_mul(747_796_405).wrapping_add(2_891_336_453);
    let word = ((state >> ((state >> 28) + 4)) ^ state).wrapping_mul(277_803_737);
    (word >> 22) ^ word
}

/// `sky.wgsl`'s `cell_random`: a lattice cell's `salt`-th random number, 0 to 1.
pub fn cell_random(cell: [i32; 2], salt: u32) -> f64 {
    let h = pcg((cell[0] as u32).wrapping_mul(1_597_334_677) ^ pcg((cell[1] as u32).wrapping_add(salt.wrapping_mul(2_654_435_769))));
    // (as the GPU's f32 has it)
    f64::from(h as f32) / 4_294_967_295.0
}

/// `sky.wgsl`'s `direction`: towards where the CSS pixel `xy` of a canvas `size` CSS pixels looks
/// in `view`, as east, north and up (not of unit length).
pub fn direction(view: &ViewState, size: [f64; 2], xy: [f64; 2]) -> [f64; 3] {
    let [b, p] = [view.bearing.to_radians(), view.pitch.to_radians()];
    let (sb, cb, sp, cp) = (b.sin(), b.cos(), p.sin(), p.cos());
    let f = 1.5 * size[1];
    let [x, y] = middle();
    let (r, u) = ((xy[0] - 0.5 * size[0] - x) / f, (0.5 * size[1] + y - xy[1]) / f);
    [sb * sp + cb * r + sb * cp * u, cb * sp - sb * r + cb * cp * u, -cp + sp * u]
}

/// The degrees over the horizon the CSS pixel `xy` looks.
pub fn elevation(view: &ViewState, size: [f64; 2], xy: [f64; 2]) -> f64 {
    let d = direction(view, size, xy);
    (d[2] / (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt()).clamp(-1.0, 1.0).asin().to_degrees()
}

/// `sky.wgsl`'s `erf` (Winitzki's approximation, to about 3e-4).
pub fn erf(x: f64) -> f64 {
    let x2 = x * x;
    let t = x2 * (1.273_239_5 + 0.147 * x2) / (1.0 + 0.147 * x2);
    x.signum() * (1.0 - (-t).exp()).sqrt()
}

/// `sky.wgsl`'s `pixel_share`: the share of a star's light (a Gaussian of [`STAR_SIGMA_PX`]) on a
/// pixel `off` device pixels from its centre.
pub fn pixel_share(off: [f64; 2]) -> f64 {
    let k = 1.0 / (STAR_SIGMA_PX * std::f64::consts::SQRT_2);
    off.iter().map(|o| 0.5 * (erf((o + 0.5) * k) - erf((o - 0.5) * k))).product()
}

/// The stars whose light falls on the CSS pixel `xy` (its cell's and its neighbours', in the
/// shader's order): each one's light there (before the night's strength) and tint, on a canvas
/// with one device pixel to a CSS pixel.
pub fn stars_at(view: &ViewState, size: [f64; 2], xy: [f64; 2]) -> Vec<(f64, [f64; 3])> {
    let d = direction(view, size, xy);
    let len = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
    let [x, y, z] = rustradar_scene::look::from_local(d.map(|v| v / len), view.latitude, view.longitude);
    let around = (y.atan2(x) / std::f64::consts::TAU).rem_euclid(1.0);
    let high = z.atan2(x.hypot(y)).to_degrees();
    let row = (high / STAR_CELL_DEG).floor() as i32;
    let device_px = STAR_CELL_DEG * 0.017_453_292 * 1.5 * size[1];
    let squeeze = high.to_radians().cos();
    let mut found = Vec::new();
    for dy in -1..=1 {
        let lat2 = ((f64::from(row + dy) + 0.5) * STAR_CELL_DEG).powi(2);
        let columns = ((f64::from(STAR_CELLS) * (32400.0 - 4.0 * lat2) / (32400.0 + lat2)).round() as i32).max(1);
        let at = [around * f64::from(columns), high / STAR_CELL_DEG];
        let wide = squeeze * f64::from(STAR_CELLS) / f64::from(columns);
        for dx in -1..=1 {
            let c = [at[0].floor() as i32 + dx, row + dy];
            let cell = [c[0].rem_euclid(columns), c[1]];
            if cell_random(cell, 0) >= STAR_SHARE {
                continue;
            }
            let star = [f64::from(c[0]) + 0.25 + 0.5 * cell_random(cell, 1), f64::from(c[1]) + 0.25 + 0.5 * cell_random(cell, 2)];
            let off = [(at[0] - star[0]) * wide * device_px, (at[1] - star[1]) * device_px];
            let b = cell_random(cell, 3);
            let k = cell_random(cell, 4);
            found.push(((0.25 + 0.75 * b * b * b) * STAR_GAIN * pixel_share(off), [0.8 + 0.2 * k, 0.88 + 0.04 * k, 1.0 - 0.2 * k]));
        }
    }
    found
}

/// The brightest star's light on the CSS pixel `xy` (see [`stars_at`]), if any star's falls on it.
pub fn star_at(view: &ViewState, size: [f64; 2], xy: [f64; 2]) -> Option<f64> {
    stars_at(view, size, xy).iter().map(|s| s.0.min(1.0)).reduce(f64::max)
}

fn smoothstep(a: f64, b: f64, x: f64) -> f64 {
    let t = ((x - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// `sky.wgsl`'s `lights_towards`, from the towns' lights `lights` (each of
/// [`CITY_GLOW_REACH_KM`]'s places' brightness, linear 0–1, as the Black Marble gives it there):
/// how bright the towns are the horizon's way, 0 to 1.
pub fn lights_strength(lights: [f64; 3]) -> f64 {
    ((0..3).map(|k| CITY_GLOW_WEIGHT[k] * lights[k].max(0.0).sqrt()).sum::<f64>() * CITY_GLOW_GAIN).clamp(0.0, 1.0)
}

/// `sky.wgsl`'s `night_sky` on the CPU: the colour (0–1 sRGB) `rgb` becomes at the CSS pixel `xy`
/// of a canvas `size` CSS pixels in `view` under the night sky `night`, the towns' lights round
/// the horizon's way as strong as `lights` (0 to 1, [`lights_strength`]: 0 while the Black Marble
/// has not loaded).
pub fn night_twin(night: &NightSky, lights: f64, view: &ViewState, size: [f64; 2], xy: [f64; 2], rgb: [f64; 3]) -> [f64; 3] {
    if night.stars <= 0.0 && night.glow <= 0.0 && night.afterglow <= 0.0 {
        return rgb;
    }
    let elevation = elevation(view, size, xy);
    let mut rgb = rgb;
    if night.glow > 0.0 && elevation.abs() < CITY_GLOW_SKIP_DEG {
        let strength = night.glow * (CITY_GLOW_FLOOR + (1.0 - CITY_GLOW_FLOOR) * lights);
        let glow = strength * CITY_GLOW_MIX * (-elevation.abs() / CITY_GLOW_DEG).exp();
        rgb = std::array::from_fn(|i| rgb[i] + (CITY_GLOW[i] - rgb[i]) * glow);
    }
    let stars = night.stars * smoothstep(STAR_FROM_DEG, STAR_FULL_DEG, elevation);
    if stars > 0.0 {
        for (light, tint) in stars_at(view, size, xy) {
            let light = (stars * light).min(1.0);
            rgb = std::array::from_fn(|i| rgb[i] + (tint[i] - rgb[i]) * light);
        }
    }
    // (the afterglow last, over the towns' glow too, as the land's haze takes it over all it has:
    // `look::twin::aerial`)
    if night.afterglow > 0.0 {
        let d = direction(view, size, xy);
        let toward = 0.5 + 0.5 * (d[0].atan2(d[1]) - night.sun_azimuth).cos();
        let k = night.afterglow * AFTERGLOW_MIX * toward.powf(AFTERGLOW_POWER) * (-elevation.max(0.0) / AFTERGLOW_DEG).exp();
        rgb = std::array::from_fn(|i| rgb[i] + (AFTERGLOW[i] - rgb[i]) * k);
    }
    rgb
}

/// `sky.wgsl` on the CPU: the colour (0–255, unrounded) of the CSS pixel whose centre is `xy` on a
/// canvas `height` CSS pixels high.
pub fn twin(g: &SkyGradient, height: f64, xy: [f64; 2]) -> [f64; 3] {
    let at = g.horizon_percent / 100.0 * height;
    let t = if at > 0.0 { (xy[1] / at).clamp(0.0, 1.0) } else { 1.0 };
    let t = 1.0 - (1.0 - t) * (1.0 - t);
    let mut rgb: [f64; 3] = std::array::from_fn(|i| f64::from(g.top[i]) + (f64::from(g.horizon[i]) - f64::from(g.top[i])) * t);
    if let Some(glow) = &g.glow {
        let r = (xy[0] - glow.at[0]).hypot(xy[1] - glow.at[1]);
        let stops = glow.stops;
        let premultiplied = |s: usize| (stops[s].rgb.map(|c| f64::from(c) * stops[s].alpha), stops[s].alpha);
        let between = stops.windows(2).position(|w| r >= w[0].radius && r < w[1].radius);
        let (premul, alpha) = match between {
            Some(i) => {
                let t = (r - stops[i].radius) / (stops[i + 1].radius - stops[i].radius);
                let ((a, aa), (b, ba)) = (premultiplied(i), premultiplied(i + 1));
                (std::array::from_fn::<f64, 3, _>(|k| a[k] + (b[k] - a[k]) * t), aa + (ba - aa) * t)
            }
            None => ([0.0; 3], 0.0),
        };
        rgb = std::array::from_fn(|k| premul[k] + rgb[k] * (1.0 - alpha));
    }
    rgb
}

/// The realistic sky, and as [`Sky::air`] the atmosphere over the ground.
pub struct Sky {
    name: &'static str,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    buffer: wgpu::Buffer,
    sampler: wgpu::Sampler,
    /// Group 2: the uniform, the Earth's lights at night (made again when the realistic textures
    /// swap in: `bound` says whether they were in, and which northern lights) and their sampler.
    group: Option<wgpu::BindGroup>,
    bound: Option<(bool, Aurora)>,
    /// Whether this frame draws it.
    visible: bool,
}

impl Sky {
    pub fn new(init: &Init<'_>) -> Self {
        // (opaque: a tiled GPU colours no pixel of it that the ground covers)
        Self::drawing(init, "sky", "fs", init.color_format.into())
    }

    /// The Earth's atmosphere as space sees it, over the ground and round the globe's edge.
    pub fn air(init: &Init<'_>) -> Self {
        Self::drawing(init, "air", "fs_air", color_target(init.color_format))
    }

    fn drawing(init: &Init<'_>, name: &'static str, fragment_entry: &'static str, target: wgpu::ColorTargetState) -> Self {
        let device = &init.gpu.device;
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("sky"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::VERTEX_FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: std::num::NonZeroU64::new(size_of::<SkyUniform>() as u64),
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
            ],
        });
        let buffer = wgpu::util::DeviceExt::create_buffer_init(
            device,
            &wgpu::util::BufferInitDescriptor {
                label: Some("sky"),
                contents: bytemuck::bytes_of(&SkyUniform::from(&SkyGradient { top: [0; 3], horizon: [0; 3], horizon_percent: 0.0, glow: None })),
                usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            },
        );
        let module = shaders::module(device, "sky", SHADER);
        let pipeline = build_blended(
            init,
            &Desc {
                label: name,
                module: &module,
                vertex_entry: "vs",
                fragment_entry,
                buffers: &[],
                topology: wgpu::PrimitiveTopology::TriangleList,
                // over the whole target whatever its depth, writing none
                state: DrawState::LABEL,
                groups: &[&layout],
            },
            target,
        );
        Sky { name, pipeline, layout, buffer, sampler: Sampling::Globe.sampler(device), group: None, bound: None, visible: false }
    }
}

impl Layer for Sky {
    fn name(&self) -> &'static str {
        self.name
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
        let look = &cx.look;
        let sky = gradient(look, &cx.view.view, cx.view.size);
        let night = night(look, &cx.view.view, cx.view.size);
        // (a rocket's flame lights the land, not the clouds from inside)
        let flash = if look.fire > 0.0 { [0.0; 4] } else { look.flash.map(|v| v as f32) };
        let uniform = SkyUniform { flash, ..SkyUniform::new(&sky, &night, &cx.view.view, cx.view.size[1], look.sun_dir) };
        self.visible = cx.scene.sky.shown && cx.scene.basemap == Basemap::Realistic && (self.name == "sky" || uniform.middle[2] > 0.0);
        if !self.visible {
            return;
        }
        let ready = cx.textures.ready;
        if self.bound.as_ref().is_none_or(|(r, a)| *r != ready || *a != cx.scene.aurora) {
            let aurora = aurora_texture(cx.gpu, &cx.scene.aurora);
            self.group = Some(cx.gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("sky"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: self.buffer.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(&cx.textures.night.view) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                    wgpu::BindGroupEntry { binding: 3, resource: wgpu::BindingResource::TextureView(&aurora) },
                ],
            }));
            self.bound = Some((ready, cx.scene.aurora.clone()));
        }
        cx.gpu.queue.write_buffer(&self.buffer, 0, bytemuck::bytes_of(&uniform));
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        if !self.visible || cx.pass != Pass::Map {
            return;
        }
        let Some(group) = &self.group else { return };
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(2, group, &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use rustradar_core::weather::PRESETS;
    use rustradar_scene::camera::ViewState;

    use super::*;
    use crate::gpu::testing::gpu;
    use crate::headless::{FORMAT, Image, render_with};
    use crate::pipelines::fill::tests::{wgsl_const, wgsl_members};
    use crate::renderer::{MapRenderer, SceneInput};

    /// 2026-06-21 10:00 UTC: noon in Stockholm at midsummer (the reference pictures' clock).
    const MIDSUMMER_NOON: f64 = 1_782_036_000_000.0;
    /// 2026-12-21 22:00 UTC: night in Stockholm.
    const MIDWINTER_NIGHT: f64 = 1_797_890_400_000.0;
    /// 2026-06-21 18:30 UTC: the sun 8° up in the north-west over Stockholm (20:30 local).
    const MIDSUMMER_EVENING: f64 = 1_782_066_600_000.0;
    /// 2026-12-20 14:20 UTC: the blue hour in Stockholm, the sun about 5° down in the south-west.
    const MIDWINTER_DUSK: f64 = 1_797_776_400_000.0;
    const SIZE: [f64; 2] = [1100.0, 720.0];

    /// Keeps a shot in `target/shots/` for review.
    fn save(image: &Image, name: impl AsRef<std::path::Path>) {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/shots");
        std::fs::create_dir_all(&dir).expect("shot folder");
        image.save_png(&dir.join(name)).expect("png");
    }

    /// Stockholm close in at `pitch` and `bearing`.
    fn stockholm(pitch: f64, bearing: f64) -> ViewState {
        ViewState { latitude: 59.3293, longitude: 18.0686, zoom: 15.5, pitch, bearing, position: None }
    }

    /// The shader's constants are the twin's (checked without a GPU).
    #[test]
    fn the_shader_s_constants_are_the_twin_s() {
        let one = |name: &str| wgsl_const(SHADER, name)[0];
        assert_eq!(wgsl_const(SHADER, "CITY_GLOW"), CITY_GLOW);
        assert_eq!(wgsl_const(SHADER, "CITY_GLOW_REACH_KM"), CITY_GLOW_REACH_KM);
        assert_eq!(wgsl_const(SHADER, "CITY_GLOW_WEIGHT"), CITY_GLOW_WEIGHT);
        assert_eq!(wgsl_const(SHADER, "CITY_GLOW_LEVEL"), CITY_GLOW_LEVEL);
        let glow = [CITY_GLOW_MIX, CITY_GLOW_DEG, CITY_GLOW_FLOOR, CITY_GLOW_GAIN, CITY_GLOW_SKIP_DEG];
        let names = ["CITY_GLOW_MIX", "CITY_GLOW_DEG", "CITY_GLOW_FLOOR", "CITY_GLOW_GAIN", "CITY_GLOW_SKIP_DEG"];
        assert_eq!(names.map(one), glow);
        let stars = [STAR_CELL_DEG, f64::from(STAR_CELLS), STAR_SHARE, STAR_SIGMA_PX, STAR_GAIN, STAR_FROM_DEG, STAR_FULL_DEG];
        let names = ["STAR_CELL_DEG", "STAR_CELLS", "STAR_SHARE", "STAR_SIGMA_PX", "STAR_GAIN", "STAR_FROM_DEG", "STAR_FULL_DEG"];
        assert_eq!(names.map(one), stars);
        assert_eq!(wgsl_const(SHADER, "AFTERGLOW"), AFTERGLOW);
        assert_eq!(["AFTERGLOW_MIX", "AFTERGLOW_DEG", "AFTERGLOW_POWER"].map(one), [AFTERGLOW_MIX, AFTERGLOW_DEG, AFTERGLOW_POWER]);
        // the lattice goes round the sky whole (no star cut at the azimuth's ±180°)
        assert!((f64::from(STAR_CELLS) * STAR_CELL_DEG - 360.0).abs() < 1e-9);
    }

    /// A star's light over the pixels it falls on is the same wherever its centre lies in a pixel
    /// (no shimmer as the camera turns): its share over the pixels round it sums to all of it, and
    /// the brightest pixel's is never under a third of a centred star's.
    #[test]
    fn a_star_s_light_does_not_depend_on_where_it_falls_in_a_pixel() {
        assert!((erf(0.5) - 0.5205).abs() < 5e-4 && (erf(-1.0) + 0.8427).abs() < 5e-4 && erf(0.0) == 0.0);
        let centred = pixel_share([0.0, 0.0]);
        for sub in [[0.0, 0.0], [0.5, 0.0], [0.5, 0.5], [0.25, 0.4]] {
            let mut total = 0.0;
            let mut brightest: f64 = 0.0;
            for y in -4..=4 {
                for x in -4..=4 {
                    let share = pixel_share([f64::from(x) + sub[0], f64::from(y) + sub[1]]);
                    total += share;
                    brightest = brightest.max(share);
                }
            }
            assert!((total - 1.0).abs() < 2e-3, "{sub:?}: {total}");
            assert!(brightest > centred / 3.0, "{sub:?}: {brightest} against {centred}");
        }
        // a centred bright star: the pixel lit almost white
        assert!(centred * STAR_GAIN > 0.75);
    }

    /// The towns' glow follows their lights: none of it but its floor where there are none, all
    /// of it towards a city's; stronger at the horizon than higher up, a little below it too.
    #[test]
    fn the_glow_is_as_bright_as_the_towns_that_way() {
        assert_eq!(lights_strength([0.0; 3]), 0.0);
        assert_eq!(lights_strength([0.3; 3]), 1.0);
        assert!(lights_strength([0.02, 0.0, 0.0]) < 0.15);
        let view = stockholm(85.0, 20.0);
        let night = NightSky { stars: 0.0, glow: 1.0, afterglow: 0.0, sun_azimuth: 0.0 };
        let dark = [0.05, 0.1, 0.2];
        let at = |lights: f64, up: f64| {
            // the pixel `up` degrees over the horizon, in the middle of the screen
            let y = (0..720).map(|y| f64::from(y) + 0.5).min_by(|a, b| (elevation(&view, SIZE, [550.0, *a]) - up).abs().total_cmp(&(elevation(&view, SIZE, [550.0, *b]) - up).abs())).unwrap();
            night_twin(&night, lights, &view, SIZE, [550.0, y], dark)[2] - dark[2]
        };
        assert!(at(1.0, 0.5) > 3.0 * at(0.0, 0.5) && at(0.0, 0.5) > 0.0);
        assert!(at(1.0, 0.5) > at(1.0, 6.0) * 2.0 && at(1.0, -1.5) > at(1.0, 0.5) * 0.6);
    }

    #[test]
    fn the_uniform_is_the_shaders() {
        let names = ["top", "horizon", "glow_at", "glow", "camera", "night", "middle", "sun", "flash"];
        let wgsl: Vec<(String, u32)> = names.iter().enumerate().map(|(i, n)| (n.to_string(), 16 * i as u32)).collect();
        assert_eq!(wgsl_members(SHADER, "Sky"), (144, wgsl));
        assert_eq!(size_of::<SkyUniform>(), 144);
    }

    /// The sky alone (the scene has no earth or ground on it), on the realistic basemap only.
    fn sky_shot(view: ViewState, now_ms: f64, input: Input, basemap: Basemap) -> Option<(Image, SkyGradient, NightSky)> {
        let gpu = gpu()?;
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        let mut scene = SceneInput::new(view, SIZE, 1.0, basemap);
        scene.local_now_ms = now_ms;
        scene.sky = input;
        let image = render_with(&gpu, &mut renderer, &scene, 1.0).expect("rendered");
        let look = look::frame_look(&input, &view, SIZE, now_ms);
        Some((image, gradient(&look, &view, SIZE), night(&look, &view, SIZE)))
    }

    /// A flash of lightning lights the sky over it, less of it further round, and leaves it as it was.
    #[test]
    fn lightning_lights_the_clouds_round_it() {
        let Some(gpu) = gpu() else { return };
        const NIGHT: f64 = 1_797_800_400_000.0;
        let view = ViewState { latitude: 55.6, longitude: 13.0, zoom: 14.0, pitch: 80.0, bearing: 0.0, position: None };
        let storm = rustradar_scene::lightning::Storm { lon_lat: [f64::from(13.0_f32), f64::from(55.66_f32)], reach_deg: 0.035, period_s: 120.0 };
        let start = storm.next_ms(NIGHT);
        let shot = |now_ms: f64| {
            let mut renderer = MapRenderer::new(&gpu, FORMAT);
            let mut scene = SceneInput::new(view, SIZE, 1.0, Basemap::Realistic);
            scene.local_now_ms = now_ms;
            scene.sky = Input { shown: true, daylight: true, ..Default::default() };
            scene.lightning = super::super::lightning::Input(Some([[13.0_f32, 55.66]].as_slice().into()));
            render_with(&gpu, &mut renderer, &scene, 1.0).expect("rendered")
        };
        // (the top rows: sky all along)
        let bright = |image: &Image| (0..SIZE[0] as u32).step_by(7).map(|x| (0..6).map(|y| u32::from(image.pixel(x, y)[2])).sum::<u32>()).sum::<u32>();
        let [before, lit, after] = [start - 50.0, start + 60.0, start + 3000.0].map(|t| bright(&shot(t)));
        assert!(lit > before * 5 / 4, "{before} {lit}");
        assert!(after.abs_diff(before) < before / 20, "{before} {after}");
    }

    /// [`twin`] under the night sky [`night_twin`], 0–255.
    fn full_twin(sky: &SkyGradient, night: &NightSky, view: &ViewState, xy: [f64; 2]) -> [f64; 3] {
        // (the sky alone: the realistic textures never load, the Black Marble is black)
        night_twin(night, 0.0, view, SIZE, xy, twin(sky, SIZE[1], xy).map(|c| c / 255.0)).map(|c| c * 255.0)
    }

    /// Whether a star of the night sky `night` shows within a pixel of `xy` (where the GPU's f32
    /// and the twin's f64 may put it a fraction of a pixel apart).
    fn near_a_star(night: &NightSky, view: &ViewState, xy: [f64; 2]) -> bool {
        night.stars > 0.0
            && [-1.0, 0.0, 1.0].iter().any(|dx| [-1.0, 0.0, 1.0].iter().any(|dy| star_at(view, SIZE, [xy[0] + dx, xy[1] + dy]).is_some_and(|l| l > 1e-3)))
    }

    /// Every pixel of `image` against [`full_twin`] (but where a star is: [`near_a_star`]): at most
    /// `tolerance` levels off (each channel).
    fn assert_twin(image: &Image, sky: &SkyGradient, night: &NightSky, view: &ViewState, tolerance: f64) {
        let mut worst = (0.0, [0, 0]);
        for y in (0..image.height).step_by(7) {
            for x in (0..image.width).step_by(13) {
                let xy = [f64::from(x) + 0.5, f64::from(y) + 0.5];
                if near_a_star(night, view, xy) {
                    continue;
                }
                let expected = full_twin(sky, night, view, xy);
                let got = image.pixel(x, y);
                let off = (0..3).map(|i| (f64::from(got[i]) - expected[i]).abs()).fold(0.0, f64::max);
                if off > worst.0 {
                    worst = (off, [x, y]);
                }
            }
        }
        let [x, y] = worst.1;
        assert!(worst.0 <= tolerance, "{} levels off at {x},{y}: {:?} for {:?}", worst.0, image.pixel(x, y), full_twin(sky, night, view, [f64::from(x) + 0.5, f64::from(y) + 0.5]));
    }

    /// R1's acceptance for the sky: tilted to 75° close in at noon, the top of the screen and the
    /// horizon (10 % down) in the colours of the gradient's stops within 4 levels, the gradient
    /// between, the horizon's colour below it.
    #[test]
    fn the_sky_is_the_gradient_of_its_stops() {
        let Some((image, sky, night)) = sky_shot(stockholm(75.0, 20.0), MIDSUMMER_NOON, Input { shown: true, weather: None, daylight: true }, Basemap::Realistic) else {
            return;
        };
        save(&image, "r1-sky-noon.png");
        assert_eq!(night, NightSky::default(), "no night sky by day");
        assert_eq!(sky.horizon_percent, 10.0);
        assert!(sky.glow.is_none(), "the sun is behind the camera at noon looking north-north-east");
        let near = |got: [u8; 4], rgb: [u8; 3]| (0..3).all(|i| got[i].abs_diff(rgb[i]) <= 4);
        assert!(near(image.pixel(550, 0), sky.top), "top {:?} vs {:?}", image.pixel(550, 0), sky.top);
        assert!(near(image.pixel(550, 72), sky.horizon), "horizon {:?} vs {:?}", image.pixel(550, 72), sky.horizon);
        assert!(near(image.pixel(10, 700), sky.horizon), "below {:?} vs {:?}", image.pixel(10, 700), sky.horizon);
        // a clear midsummer noon: a soft blue overhead, paler at the horizon
        assert!(sky.top[2] > sky.top[0] + 25 && sky.horizon[0] > sky.top[0], "{sky:?}");
        assert_twin(&image, &sky, &night, &stockholm(75.0, 20.0), 1.0);
    }

    /// In the evening, the camera tilted up as far as following a vehicle lets it (85°) and turned
    /// to the sun: its glow round where it is on the screen, over the gradient, as CSS composites
    /// the radial gradient (premultiplied stops) over the linear one.
    #[test]
    fn the_sun_glows_where_it_is_on_the_screen() {
        let Some((image, sky, night)) = sky_shot(stockholm(85.0, 305.0), MIDSUMMER_EVENING, Input { shown: true, weather: None, daylight: true }, Basemap::Realistic) else {
            return;
        };
        save(&image, "r1-sky-evening.png");
        let glow = sky.glow.expect("the sun is ahead");
        eprintln!("{sky:?}");
        assert!(glow.at[1] > 40.0 && glow.at[1] < 300.0 && glow.at[0] > 300.0 && glow.at[0] < 800.0, "{glow:?}");
        assert!(glow.stops[0].alpha > 0.3, "{glow:?}");
        assert_eq!((night.stars, night.glow), (0.0, 0.0), "the sun is up");
        assert!(night.afterglow > 0.1, "a low sun warms the sky round it: {night:?}");
        assert_twin(&image, &sky, &night, &stockholm(85.0, 305.0), 1.0);
        // brighter than the gradient alone at its centre, the same past 320 px
        let plain = SkyGradient { glow: None, ..sky };
        let [x, y] = glow.at;
        let centre = image.pixel(x as u32, y as u32);
        let evening = stockholm(85.0, 305.0);
        let under = full_twin(&plain, &night, &evening, [x + 0.5, y + 0.5]);
        // (a warm white over a pale blue sky: warmer, its red less short of its blue)
        let warmth = |c: [f64; 3]| c[0] - c[2];
        assert!(warmth(centre.map(f64::from)[..3].try_into().unwrap()) > warmth(under) + 10.0, "{centre:?} over {under:?}");
        let far = [if x > 550.0 { 10.0 } else { 1090.0 }, 710.0];
        assert!(((x - far[0]).hypot(y - far[1])) > 320.0);
        let got = image.pixel(far[0] as u32, far[1] as u32);
        let expected = full_twin(&plain, &night, &evening, [far[0] + 0.5, far[1] + 0.5]);
        assert!((0..3).all(|i| (f64::from(got[i]) - expected[i]).abs() <= 1.0), "{got:?} vs {expected:?}");
    }

    /// A night `--now` gives a dark sky (since the night batch a navy one, taken only a little
    /// brighter by the night's exposure: no longer the slate blue of a night taken 3.2 times
    /// brighter), well below the day's, with the towns' glow low over the horizon; far out space's
    /// colours, whatever the hour.
    #[test]
    fn the_night_sky_is_dark() {
        let Some((image, sky, night)) = sky_shot(stockholm(75.0, 20.0), MIDWINTER_NIGHT, Input { shown: true, weather: None, daylight: true }, Basemap::Realistic) else {
            return;
        };
        save(&image, "r1-sky-night.png");
        let day = gradient(&look::frame_look(&Input { shown: true, weather: None, daylight: true }, &stockholm(75.0, 20.0), SIZE, MIDSUMMER_NOON), &stockholm(75.0, 20.0), SIZE);
        eprintln!("night {sky:?}, day {day:?}");
        for (dark, day) in [(sky.top, day.top), (sky.horizon, day.horizon)] {
            assert!((0..3).all(|i| dark[i] < 80 && dark[i] + 60 < day[i]), "night {dark:?}, day {day:?}");
            // navy: its blue well over its red
            assert!(dark[2] > dark[0] + 15, "blue: {dark:?}");
        }
        assert!(night.glow == 1.0 && night.stars > 0.9, "{night:?}");
        // the top of the screen (3.4° up): the gradient's, a little of the towns' glow over it
        let top = image.pixel(550, 0);
        assert!((0..3).all(|i| top[i].abs_diff(sky.top[i]) <= 8), "{top:?} vs {:?}", sky.top);
        // at the horizon (10 % down) the towns' glow (the sky alone: its floor, the Black Marble
        // not loaded): a pale haze over the gradient's horizon, still blue (since the night
        // batch's review no longer a warm brown band)
        let at = image.pixel(550, 71);
        assert!((0..3).all(|i| at[i] > sky.horizon[i] + 2) && at[2] > at[0] + 15, "{at:?} vs {:?}", sky.horizon);
        assert_twin(&image, &sky, &night, &stockholm(75.0, 20.0), 1.0);
        // with daylight off the fixed afternoon sun lights the same night
        let Some((_, afternoon, no_night)) = sky_shot(stockholm(75.0, 20.0), MIDWINTER_NIGHT, Input { shown: true, weather: None, daylight: false }, Basemap::Realistic) else {
            return;
        };
        assert!(afternoon.top[2] > 100, "{afternoon:?}");
        assert_eq!(no_night, NightSky::default());
        // V2 is far out: space's colours behind the globe, the horizon above the screen
        let v2 = ViewState { latitude: 52.0, longitude: 10.0, zoom: 4.5, pitch: 0.0, bearing: 0.0, position: None };
        let look = look::frame_look(&Input { shown: true, weather: Some(PRESETS.rain), daylight: true }, &v2, SIZE, MIDSUMMER_NOON);
        let sky = gradient(&look, &v2, SIZE);
        assert_eq!((sky.top, sky.horizon, sky.horizon_percent), ([4, 7, 16], [12, 18, 34], 0.0));
    }

    /// From space by day: the atmosphere a blue rim round the globe, thinning outwards, brighter on
    /// the sun's side; stars past it; and the sun a white disc where it is, looking past the globe.
    #[test]
    fn space_has_an_atmosphere_a_sun_and_stars() {
        let input = Input { shown: true, weather: Some(PRESETS.rain), daylight: true };
        let luma = |p: [u8; 4]| 0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2]);
        // the whole globe, the sun over the middle of the view
        let whole = ViewState { latitude: 23.0, longitude: 30.0, zoom: 1.0, pitch: 0.0, bearing: 0.0, position: None };
        let Some((image, _, _)) = sky_shot(whole, MIDSUMMER_NOON, input, Basemap::Realistic) else {
            return;
        };
        save(&image, "space-globe.png");
        let rim = (550..1100).max_by(|a, b| luma(image.pixel(*a, 360)).total_cmp(&luma(image.pixel(*b, 360)))).unwrap();
        let edge = image.pixel(rim, 360);
        assert!(rim > 650 && rim < 950 && edge[2] > 150 && edge[2] > edge[0] + 40, "{edge:?} at {rim}");
        assert!(luma(image.pixel(rim + 4, 360)) < luma(edge) && luma(image.pixel(rim + 60, 360)) < 40.0, "it thins outwards");
        assert!(luma(image.pixel(550, 360)) + 5.0 < luma(edge), "clearer air straight down (over what the sky has behind the globe)");
        let stars = (0..720).flat_map(|y| (0..200).map(move |x| (x, y))).filter(|&(x, y)| luma(image.pixel(x, y)) > 60.0).count();
        assert!((20..3000).contains(&stars), "{stars} bright pixels left of the globe");
        // tilted, turned to a low evening sun
        let low = ViewState { zoom: 4.0, pitch: 80.0, ..stockholm(0.0, 0.0) };
        let sun = look::frame_look(&input, &low, SIZE, MIDSUMMER_EVENING).sun_dir;
        let low = ViewState { bearing: sun[0].atan2(sun[1]).to_degrees(), ..low };
        let Some((image, _, _)) = sky_shot(low, MIDSUMMER_EVENING, input, Basemap::Realistic) else {
            return;
        };
        save(&image, "space-sun.png");
        let y = (0..720).min_by(|a, b| {
            let off = |y: u32| (elevation(&low, SIZE, [550.0, f64::from(y) + 0.5]) - sun[2].asin().to_degrees()).abs();
            off(*a).total_cmp(&off(*b))
        });
        assert_eq!(image.pixel(550, y.unwrap())[..3], [255; 3], "the sun's disc");
    }

    /// In the blue hour the sky over the horizon the sun has set behind keeps a warm afterglow (the
    /// rest of the sky the blue hour's blue): looking towards the sun the horizon is warmer than
    /// looking away from it, a little way up the sky less so, the shader the twin's.
    #[test]
    fn the_blue_hour_glows_where_the_sun_has_set() {
        let input = Input { shown: true, weather: None, daylight: true };
        let look = look::frame_look(&input, &stockholm(85.0, 0.0), SIZE, MIDWINTER_DUSK);
        assert!(look.twilight > 0.9 && look.sun_dir[2] < 0.0, "{look:?}");
        let sun_bearing = look.sun_dir[0].atan2(look.sun_dir[1]).to_degrees();
        let mut warmth = Vec::new();
        for bearing in [sun_bearing, sun_bearing + 180.0] {
            let view = stockholm(85.0, bearing);
            let Some((image, sky, night)) = sky_shot(view, MIDWINTER_DUSK, input, Basemap::Realistic) else {
                return;
            };
            save(&image, format!("b10-afterglow-{}.png", bearing.round()));
            assert!(night.afterglow > 0.9 && night.stars < 0.5, "{night:?}");
            assert_twin(&image, &sky, &night, &view, 1.0);
            // just over the horizon and 8° up it
            let horizon = sky.horizon_percent / 100.0 * SIZE[1];
            let red_over_blue = |y: f64| {
                let p = image.pixel(550, y as u32);
                f64::from(p[0]) - f64::from(p[2])
            };
            warmth.push([red_over_blue(horizon - 4.0), red_over_blue(horizon - 4.0 - 8.0 * 1.5 * SIZE[1] / 57.3)]);
        }
        let [toward, away] = [warmth[0], warmth[1]];
        assert!(toward[0] > away[0] + 25.0, "towards the sun {toward:?}, away {away:?}");
        assert!(toward[0] > toward[1] + 10.0, "the afterglow hugs the horizon: {toward:?}");
    }

    /// In the blue hour, looking towards where the sun has set over Stockholm, the land's haze
    /// meets the sky's afterglow without a seam: down each column across the horizon no step of
    /// more than a few levels, the land's far haze as warm as the sky just over it (b10's afterglow
    /// was the sky's alone: a rose band over a grey-blue strip, some 50 levels apart).
    #[test]
    fn the_blue_hour_s_land_meets_its_sky_without_a_seam() {
        let Some(gpu) = gpu() else { return };
        let input = Input { shown: true, weather: Some(PRESETS.sunny), daylight: true };
        let look = look::frame_look(&input, &ViewState { zoom: 12.5, ..stockholm(82.0, 0.0) }, SIZE, MIDWINTER_DUSK);
        let sun_bearing = look.sun_dir[0].atan2(look.sun_dir[1]).to_degrees();
        // (far enough out that the land's far edge is lost in the haze; its lights left out)
        let view = ViewState { zoom: 12.5, ..stockholm(82.0, sun_bearing) };
        let mut scene = SceneInput::new(view, SIZE, 1.0, Basemap::Realistic);
        scene.local_now_ms = MIDWINTER_DUSK;
        scene.feed_now_ms = MIDWINTER_DUSK;
        scene.sky = input;
        scene.earth = crate::layers::earth::Input::SHOWN;
        scene.ground = crate::layers::ground::Input::SHOWN;
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        renderer.set_tiles(std::sync::Arc::new(crate::io::DirTiles::fixtures()), None);
        for layer in ["street-lights", "traffic"] {
            renderer.remove_layer(layer);
        }
        let image = render_with(&gpu, &mut renderer, &scene, 1.0).expect("rendered");
        save(&image, "b10-dusk-horizon.png");
        let horizon = (gradient(&look, &view, SIZE).horizon_percent / 100.0 * SIZE[1]) as u32;
        let mut worst = (0, [0, 0]);
        for x in (40..1060).step_by(60) {
            for y in horizon.saturating_sub(30)..horizon + 30 {
                let (a, b) = (image.pixel(x, y), image.pixel(x, y + 1));
                let step = (0..3).map(|i| a[i].abs_diff(b[i])).max().unwrap_or(0);
                if step > worst.0 {
                    worst = (step, [x, y]);
                }
            }
        }
        eprintln!("the horizon at {horizon} px; the biggest step down a column {worst:?}");
        assert!(worst.0 <= 6, "a seam at {:?}: {worst:?}", worst.1);
        // (and the afterglow is there, on the land's haze too: warm under the horizon)
        let under = image.pixel(550, horizon + 6);
        assert!(i32::from(under[0]) > i32::from(under[2]) + 10, "{under:?}");
    }

    /// With the map's centre off the canvas's middle the shader still puts every star and the
    /// horizon where the twin does.
    #[test]
    fn the_sky_moves_with_the_maps_middle() {
        rustradar_core::geo::set_middle([-150.0, 60.0]);
        let view = stockholm(85.0, 20.0);
        if let Some((image, sky, night)) = sky_shot(view, MIDWINTER_NIGHT, Input { shown: true, weather: None, daylight: true }, Basemap::Realistic) {
            assert_twin(&image, &sky, &night, &view, 1.0);
        }
        rustradar_core::geo::set_middle([0.0; 2]);
    }

    /// On a clear night, tilted up as far as following a vehicle lets it (85°, 13° of sky over the
    /// horizon): stars over the gradient where the twin puts them (fixed to the sky: turned 10°,
    /// the camera sees others), some bright, none in the glow low over the horizon; under cloud
    /// none, the towns' glow still there.
    #[test]
    fn stars_come_out_on_a_clear_night_over_the_towns_glow() {
        let clear = Input { shown: true, weather: None, daylight: true };
        let mut seen = Vec::new();
        for bearing in [20.0, 30.0] {
            let view = stockholm(85.0, bearing);
            let Some((image, sky, night)) = sky_shot(view, MIDWINTER_NIGHT, clear, Basemap::Realistic) else {
                return;
            };
            save(&image, format!("b1-sky-stars-{bearing}.png"));
            assert_twin(&image, &sky, &night, &view, 1.0);
            let mut stars = Vec::new();
            for y in 0..image.height {
                for x in 0..image.width {
                    let xy = [f64::from(x) + 0.5, f64::from(y) + 0.5];
                    let Some(light) = star_at(&view, SIZE, xy) else { continue };
                    let up = elevation(&view, SIZE, xy);
                    if up < STAR_FROM_DEG {
                        // too low: none drawn (the twin's star is a lattice's, not the sky's)
                        let plain = full_twin(&sky, &NightSky { stars: 0.0, ..night }, &view, xy);
                        assert!((0..3).all(|i| (f64::from(image.pixel(x, y)[i]) - plain[i]).abs() <= 1.5), "a star at {x},{y}, {up}° up");
                    } else if up > STAR_FULL_DEG && light > 0.3 {
                        let plain = full_twin(&sky, &NightSky { stars: 0.0, ..night }, &view, xy);
                        let got = image.pixel(x, y);
                        assert!(f64::from(got[2]) > plain[2] + 25.0, "{x},{y}: {got:?} over {plain:?}");
                        stars.push([x, y]);
                    }
                }
            }
            eprintln!("bearing {bearing}: {} star pixels", stars.len());
            assert!(stars.len() > 10, "{}", stars.len());
            seen.push(stars);
        }
        assert!(seen[0].iter().filter(|p| seen[1].contains(p)).count() * 4 < seen[0].len(), "the stars turn with the sky");
        // under cloud: none, but the glow
        let Some((_, _, night)) = sky_shot(stockholm(85.0, 20.0), MIDWINTER_NIGHT, Input { weather: Some(PRESETS.cloudy), ..clear }, Basemap::Realistic) else {
            return;
        };
        assert!(night.stars < 0.01 && night.glow == 1.0, "{night:?}");
    }

    /// Strong northern lights over northern Sweden stand green in the night sky, and round the globe's
    /// night side; none by day.
    #[test]
    fn the_northern_lights_are_green_at_night() {
        let Some(gpu) = gpu() else { return };
        let input = Input { shown: true, weather: None, daylight: true };
        let oval: Vec<u8> = (0..AURORA_SIZE[1]).flat_map(|row| [if (20..26).contains(&row) { 60 } else { 0 }; AURORA_SIZE[0] as usize]).collect();
        let green = |view: ViewState, now_ms: f64, aurora: Aurora, name: &str| {
            let mut renderer = MapRenderer::new(&gpu, FORMAT);
            let mut scene = SceneInput::new(view, SIZE, 1.0, Basemap::Realistic);
            (scene.local_now_ms, scene.sky, scene.aurora) = (now_ms, input, aurora);
            let image = render_with(&gpu, &mut renderer, &scene, 1.0).expect("rendered");
            save(&image, format!("sky-aurora-{name}.png"));
            let pixels = (0..image.height).flat_map(|y| (0..image.width).map(move |x| (x, y)));
            pixels.map(|(x, y)| image.pixel(x, y)).map(|p| (f64::from(p[1]) - 0.5 * (f64::from(p[0]) + f64::from(p[2]))).max(0.0)).sum::<f64>()
        };
        let kiruna = ViewState { latitude: 64.5, longitude: 20.2, zoom: 13.0, pitch: 85.0, bearing: 0.0, position: None };
        let globe = ViewState { latitude: 60.0, longitude: 20.0, zoom: 1.5, pitch: 0.0, bearing: 0.0, position: None };
        let on = Aurora(Some(oval.into()));
        for (view, name) in [(kiruna, "ground"), (globe, "globe")] {
            let [lit, unlit] = [on.clone(), Aurora(None)].map(|a| green(view, MIDWINTER_NIGHT, a, name));
            assert!(lit > 2.0 * unlit + 100_000.0, "{name}: {lit} over {unlit}");
        }
        let [lit, unlit] = [on, Aurora(None)].map(|a| green(kiruna, MIDSUMMER_NOON, a, "day"));
        assert_eq!(lit, unlit);
    }

    /// With the realistic textures in, the towns' glow over San Francisco at night is the Black
    /// Marble's: the horizon towards the city (north-north-west, over the bay) brighter than
    /// towards the open Pacific (west-south-west).
    #[test]
    fn the_glow_over_san_francisco_is_brighter_towards_the_city_than_the_ocean() {
        let Some(gpu) = gpu() else { return };
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        let mut luma = Vec::new();
        for bearing in [340.0, 245.0] {
            let view = ViewState { latitude: 37.6150, longitude: -122.3870, zoom: 15.0, pitch: 85.0, bearing, position: None };
            let mut scene = SceneInput::new(view, SIZE, 1.0, Basemap::Realistic);
            // 2026-12-20 22:00 PST
            scene.local_now_ms = 1_797_832_800_000.0;
            scene.sky = Input { shown: true, weather: None, daylight: true };
            // (the ground shown: the realistic textures load, the Black Marble with them)
            scene.ground = crate::layers::ground::Input::SHOWN;
            let image = render_with(&gpu, &mut renderer, &scene, 1.0).expect("rendered");
            save(&image, format!("b1-sky-sfo-{bearing}.png"));
            let y = (0..720).find(|&y| elevation(&view, SIZE, [550.0, f64::from(y) + 0.5]) < 1.0).expect("the horizon in view");
            let p = image.pixel(550, y);
            luma.push(0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2]));
        }
        eprintln!("1° over the horizon towards the city {:.1}, the ocean {:.1}", luma[0], luma[1]);
        assert!(luma[0] > luma[1] + 8.0, "{luma:?}");
    }

    /// Off the realistic basemap nothing is drawn, nor where the scene has not asked for it: the
    /// clear colour stays.
    #[test]
    fn only_the_realistic_map_has_a_sky() {
        let shown = Input { shown: true, ..Input::default() };
        let Some((image, _, _)) = sky_shot(stockholm(75.0, 20.0), MIDSUMMER_NOON, shown, Basemap::Dark) else {
            return;
        };
        assert_eq!(image.pixel(550, 0)[..3], crate::target::CLEAR_RGB);
        // and a scene that has not asked for it has none (`SceneInput::new` has nothing on it)
        let Some((image, _, _)) = sky_shot(stockholm(75.0, 20.0), MIDSUMMER_NOON, Input::default(), Basemap::Realistic) else {
            return;
        };
        assert_eq!(image.pixel(550, 0)[..3], crate::target::CLEAR_RGB);
    }
}
