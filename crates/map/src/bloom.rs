//! The realistic map's bloom: what is brighter than a threshold spills light round it, as bright
//! lights do in the eye and in a camera. It runs on the resolved map picture after the map pass and
//! before the composite (and the tilt-shift, which then blurs the bloomed picture), on the
//! realistic basemap only, when the scene asks for it ([`crate::post::Input::bloom`]: the app's
//! scene does), and only as the light falls: by day it is off and costs nothing ([`bloom_look`]).
//! `shaders/bloom.wgsl` says what each pass does.
//!
//! - **What blooms**: the map's light over the threshold, counted by the map target's alpha, the
//!   bloom's mask: 1 wherever the map is drawn, less under the overlays (labels, icons, the
//!   markers' discs blend with [`crate::state::OVERLAY_BLEND`], which takes their coverage out of
//!   it), so text stays crisp at night while lamps and lit windows bloom.
//! - **Off by day, on purpose**: the critique's F5 asked for a threshold of `mix(0.75, 0.29,
//!   night)`, a faint bloom by day too. It is off by day instead: a day picture has nothing as
//!   bright as a lamp against the dark that is worth the five passes, and day shots stay byte for
//!   byte what they were.
//! - **Its reach is in map texels**: the levels are fractions of the map target, which is
//!   `map_scale` texels to the CSS pixel (at most 1.5 on the realistic map), so on a sharp screen
//!   the glow reaches two thirds as far in CSS pixels as at a scale of 1. Accepted: spreading the
//!   tent's taps by the scale would leave gaps between them, and the difference is that of the
//!   screen's own sharpness.
//!
//! The passes: a bright pass into a half-size level, three more levels each half the one before,
//! then from the smallest up each added onto the one above it with a tent filter, and the map with
//! the first level screened over it onto the surface. The levels are 8-bit and hold
//! [`HEADROOM`] of the light (a WebGL2-class device renders to no float texture for sure): their
//! memory is a third of the map's; the bright pass reads the map once, the rest read the small
//! levels.

use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU64, Ordering};

use bytemuck::{Pod, Zeroable};
use rustradar_core::num::clamp01;

use crate::gpu::Gpu;
use crate::shaders;
use crate::target::{MAP_FORMAT, map_format};

/// `shaders/bloom.wgsl`.
pub const SHADER: &str = include_str!("shaders/bloom.wgsl");

/// How many levels: half the map's size down to a sixteenth.
pub const LEVELS: usize = 4;

/// What the first level holds of the light (`bloom.wgsl`'s `HEADROOM`); each smaller one holds
/// [`LEVEL_GAIN`] times what the one above it does.
pub const HEADROOM: f64 = 0.5;

/// How much more light each level holds than the one above it.
pub const LEVEL_GAIN: f64 = 2.0;

/// How much the bloom falls where much of the wide neighbourhood is bright ([`area_damping`]).
pub const AREA_DAMPING: f64 = 12.0;

/// Each level's weight as it is added onto the one above it, from the second up (the wider glows a
/// little fainter than the near one).
pub const UP_WEIGHTS: [f64; LEVELS - 1] = [0.9, 0.8, 0.7];

/// How the bloom is drawn for a frame's light.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BloomLook {
    /// From this brightness (the brightest channel, 0–1) what is brighter blooms...
    pub threshold: f64,
    /// ...fully from this much over it.
    pub knee: f64,
    /// How strong the bloom is over the map.
    pub strength: f64,
}

/// The bloom for a light of `night` and `twilight` (`Look::night`, `Look::twilight`): none by day.
/// Through the blue hour a faint one, of what is much brighter than the bright evening sky (lit
/// windows); as the sky goes dark the threshold comes down to what lamps and lit windows reach,
/// and the bloom grows.
pub fn bloom_look(night: f64, twilight: f64) -> Option<BloomLook> {
    let dark = clamp01(night * (1.0 - twilight));
    let dusk = clamp01(night * twilight);
    let strength = 0.85 * dark + 0.3 * dusk;
    if strength < 0.02 {
        return None;
    }
    Some(BloomLook { threshold: 0.84 - 0.46 * dark, knee: 0.2 + 0.1 * dark, strength })
}

/// How much of the bloom is kept where `around` (the mean light over the threshold round a pixel,
/// at most a quarter: the smallest level's) is bright: all of it round a lamp, a quarter where a
/// wide area is bright.
pub fn area_damping(around: f64) -> f64 {
    1.0 / (1.0 + AREA_DAMPING * around.clamp(0.0, 0.25))
}

/// What of the colour `c` (0–1) is over the threshold (`bloom.wgsl`'s `bright`).
pub fn bright(c: [f64; 3], look: &BloomLook) -> [f64; 3] {
    let peak = c[0].max(c[1]).max(c[2]);
    let t = clamp01((peak - look.threshold) / look.knee);
    let k = t * t * (3.0 - 2.0 * t);
    c.map(|v| v * k)
}

/// The map `picture` with `spill` of bloom over it (`fs_final` without the dither): a screen blend.
pub fn screen(picture: [f64; 3], spill: [f64; 3]) -> [f64; 3] {
    std::array::from_fn(|i| 1.0 - (1.0 - picture[i]) * (1.0 - spill[i].min(1.0)))
}

/// The levels' sizes for a map of `size` texels: each half the one before (rounded up), at least 1.
pub fn level_sizes(size: [u32; 2]) -> [[u32; 2]; LEVELS] {
    let mut out = [[1, 1]; LEVELS];
    let mut s = size;
    for level in &mut out {
        s = [s[0].div_ceil(2).max(1), s[1].div_ceil(2).max(1)];
        *level = s;
    }
    out
}

/// `bloom.wgsl`'s `Bloom`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
struct BloomUniform {
    target_size: [f32; 2],
    texel: [f32; 2],
    threshold: f32,
    knee: f32,
    strength: f32,
    flags: u32,
}

impl BloomUniform {
    /// For a pass from `source` onto `target` (texels), `strength` the bloom's (the final pass) or
    /// the level's scale (the downs and ups).
    fn new(target: [u32; 2], source: [u32; 2], look: &BloomLook, strength: f64, flags: u32) -> Self {
        BloomUniform {
            target_size: [target[0].max(1) as f32, target[1].max(1) as f32],
            texel: [1.0 / source[0].max(1) as f32, 1.0 / source[1].max(1) as f32],
            threshold: look.threshold as f32,
            knee: look.knee as f32,
            strength: strength as f32,
            flags,
        }
    }
}

/// Linearise for an sRGB surface (the uniform's `flags`).
const LINEARISE: u32 = 1;

/// Uniforms: the bright pass, the downs, the ups, the final.
const UNIFORMS: usize = 2 * LEVELS;
const DOWN: usize = 1;
const UP: usize = LEVELS;
const FINAL: usize = 2 * LEVELS - 1;

/// The levels and their bind groups, for one map picture at one size.
struct Targets {
    key: u64,
    size: [u32; 2],
    levels: Vec<(wgpu::TextureView, [u32; 2])>,
    /// `UNIFORMS` bind groups in the uniforms' order.
    groups: Vec<wgpu::BindGroup>,
    /// The map with its bloom, for the tilt-shift to blur, made when first needed.
    bloomed: Option<(wgpu::TextureView, u64)>,
    _textures: Vec<wgpu::Texture>,
}

/// The bloom's pipelines and working textures, for surfaces of one format.
pub struct Bloom {
    format: wgpu::TextureFormat,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    bright: wgpu::RenderPipeline,
    down: wgpu::RenderPipeline,
    up: wgpu::RenderPipeline,
    onto_surface: wgpu::RenderPipeline,
    onto_map: wgpu::RenderPipeline,
    uniforms: Vec<wgpu::Buffer>,
    targets: Option<Targets>,
    look: Option<BloomLook>,
}

impl Bloom {
    /// The bloom for surfaces of `format`.
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let texture_entry = |binding| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture {
                sample_type: wgpu::TextureSampleType::Float { filterable: true },
                view_dimension: wgpu::TextureViewDimension::D2,
                multisampled: false,
            },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("bloom"),
            entries: &[
                texture_entry(0),
                texture_entry(1),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 3,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(size_of::<BloomUniform>() as u64),
                    },
                    count: None,
                },
                texture_entry(4),
            ],
        });
        let shader = shaders::module(device, "bloom", SHADER);
        let pipeline_layout =
            device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor { label: Some("bloom"), bind_group_layouts: &[Some(&layout)], immediate_size: 0 });
        let pipeline = |label, entry, format, blend| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(label),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &shader,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState { format, blend, write_mask: wgpu::ColorWrites::ALL })],
                }),
                multiview_mask: None,
                cache: None,
            })
        };
        // a level added onto the one above it, by the blend constant
        let add = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Constant, dst_factor: wgpu::BlendFactor::One, operation: wgpu::BlendOperation::Add };
        let up_blend = wgpu::BlendState { color: add, alpha: add };
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("bloom"),
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let uniforms = (0..UNIFORMS)
            .map(|_| {
                device.create_buffer(&wgpu::BufferDescriptor {
                    label: Some("bloom"),
                    size: size_of::<BloomUniform>() as u64,
                    usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
                    mapped_at_creation: false,
                })
            })
            .collect();
        Bloom {
            format,
            bright: pipeline("bloom bright", "fs_bright", MAP_FORMAT, None),
            down: pipeline("bloom down", "fs_down", MAP_FORMAT, None),
            up: pipeline("bloom up", "fs_up", MAP_FORMAT, Some(up_blend)),
            onto_surface: pipeline("bloom final", "fs_final", format, None),
            onto_map: pipeline("bloom onto the map", "fs_final", map_format(format), None),
            layout,
            sampler,
            uniforms,
            targets: None,
            look: None,
        }
    }

    /// This frame's bloom, none to draw none (its textures go).
    pub fn set(&mut self, look: Option<BloomLook>) {
        self.look = look;
        if look.is_none() {
            self.targets = None;
        }
    }

    /// The bloom drawn this frame.
    pub fn look(&self) -> Option<BloomLook> {
        self.look
    }

    /// The levels and bind groups for the map picture `map` (`size`, `key` its generation), made
    /// anew when it changed.
    fn targets(&mut self, device: &wgpu::Device, map: &wgpu::TextureView, size: [u32; 2], key: u64) {
        if self.targets.as_ref().is_some_and(|t| t.key == key && t.size == size) {
            return;
        }
        let mut textures = Vec::new();
        let mut levels = Vec::new();
        for s in level_sizes(size) {
            let texture = device.create_texture(&wgpu::TextureDescriptor {
                label: Some("bloom level"),
                size: wgpu::Extent3d { width: s[0], height: s[1], depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: MAP_FORMAT,
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            levels.push((texture.create_view(&Default::default()), s));
            textures.push(texture);
        }
        let group = |source: &wgpu::TextureView, glow: &wgpu::TextureView, wide: &wgpu::TextureView, uniform: &wgpu::Buffer| {
            device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("bloom"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(source) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(glow) },
                    wgpu::BindGroupEntry { binding: 2, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                    wgpu::BindGroupEntry { binding: 3, resource: uniform.as_entire_binding() },
                    wgpu::BindGroupEntry { binding: 4, resource: wgpu::BindingResource::TextureView(wide) },
                ],
            })
        };
        let u = &self.uniforms;
        // (what a pass does not read is bound to its source)
        let mut groups = vec![group(map, map, map, &u[0])];
        for i in 1..LEVELS {
            let source = &levels[i - 1].0;
            groups.push(group(source, source, source, &u[DOWN + i - 1]));
        }
        // the ups from the smallest: level i onto level i − 1
        for (n, i) in (1..LEVELS).rev().enumerate() {
            let source = &levels[i].0;
            groups.push(group(source, source, source, &u[UP + n]));
        }
        // the final: the first level holds them all, the smallest (never drawn onto) the wide light
        groups.push(group(map, &levels[0].0, &levels[LEVELS - 1].0, &u[FINAL]));
        self.targets = Some(Targets { key, size, levels, groups, bloomed: None, _textures: textures });
    }

    /// Records the bloom's levels of the map picture `map` (`size` texels, `key` its generation).
    pub fn draw_levels(&mut self, gpu: &Gpu, encoder: &mut wgpu::CommandEncoder, map: &wgpu::TextureView, size: [u32; 2], key: u64) {
        let Some(look) = self.look else { return };
        self.targets(&gpu.device, map, size, key);
        let t = self.targets.as_ref().expect("made above");
        let sizes: [[u32; 2]; LEVELS] = std::array::from_fn(|i| t.levels[i].1);
        let write = |i: usize, value: BloomUniform| gpu.queue.write_buffer(&self.uniforms[i], 0, bytemuck::bytes_of(&value));
        write(0, BloomUniform::new(sizes[0], size, &look, 1.0, 0));
        for i in 1..LEVELS {
            write(DOWN + i - 1, BloomUniform::new(sizes[i], sizes[i - 1], &look, LEVEL_GAIN, 0));
        }
        for (n, i) in (1..LEVELS).rev().enumerate() {
            write(UP + n, BloomUniform::new(sizes[i - 1], sizes[i], &look, 1.0 / LEVEL_GAIN, 0));
        }
        let pass = |encoder: &mut wgpu::CommandEncoder, pipeline: &wgpu::RenderPipeline, target: &wgpu::TextureView, group: &wgpu::BindGroup, weight: Option<f64>| {
            let load = if weight.is_some() { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(wgpu::Color::BLACK) };
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("bloom"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view: target,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load, store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            pass.set_pipeline(pipeline);
            if let Some(w) = weight {
                pass.set_blend_constant(wgpu::Color { r: w, g: w, b: w, a: w });
            }
            pass.set_bind_group(0, group, &[]);
            pass.draw(0..3, 0..1);
        };
        pass(encoder, &self.bright, &t.levels[0].0, &t.groups[0], None);
        for i in 1..LEVELS {
            pass(encoder, &self.down, &t.levels[i].0, &t.groups[DOWN + i - 1], None);
        }
        for (n, i) in (1..LEVELS).rev().enumerate() {
            pass(encoder, &self.up, &t.levels[i - 1].0, &t.groups[UP + n], Some(UP_WEIGHTS[i - 1]));
        }
    }

    /// Records the map with its bloom onto `surface` (`surface_size` pixels, the format the bloom
    /// was made for), after [`Self::draw_levels`].
    pub fn draw_final(&self, gpu: &Gpu, encoder: &mut wgpu::CommandEncoder, surface: &wgpu::TextureView, surface_size: [u32; 2]) {
        let flags = if self.format.is_srgb() { LINEARISE } else { 0 };
        self.final_pass(gpu, encoder, &self.onto_surface, surface, surface_size, flags);
    }

    /// Records the map with its bloom into a texture of the map's size and format, after
    /// [`Self::draw_levels`], for the tilt-shift to blur: its view, and a key that changes when it
    /// is made anew.
    pub fn draw_bloomed(&mut self, gpu: &Gpu, encoder: &mut wgpu::CommandEncoder) -> Option<(wgpu::TextureView, u64)> {
        let t = self.targets.as_mut()?;
        if t.bloomed.is_none() {
            let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
                label: Some("map bloomed"),
                size: wgpu::Extent3d { width: t.size[0], height: t.size[1], depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count: 1,
                dimension: wgpu::TextureDimension::D2,
                format: map_format(self.format),
                usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                view_formats: &[],
            });
            // (keys of their own, far from the map targets' generations)
            static KEYS: AtomicU64 = AtomicU64::new(1 << 62);
            t.bloomed = Some((texture.create_view(&Default::default()), KEYS.fetch_add(1, Ordering::Relaxed)));
            t._textures.push(texture);
        }
        let (view, key) = t.bloomed.clone().expect("made above");
        let size = t.size;
        self.final_pass(gpu, encoder, &self.onto_map, &view, size, 0);
        Some((view, key))
    }

    fn final_pass(&self, gpu: &Gpu, encoder: &mut wgpu::CommandEncoder, pipeline: &wgpu::RenderPipeline, target: &wgpu::TextureView, target_size: [u32; 2], flags: u32) {
        let (Some(look), Some(t)) = (self.look, self.targets.as_ref()) else { return };
        let value = BloomUniform::new(target_size, t.size, &look, look.strength, flags);
        gpu.queue.write_buffer(&self.uniforms[FINAL], 0, bytemuck::bytes_of(&value));
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("bloom final"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: target,
                depth_slice: None,
                resolve_target: None,
                // every pixel is written
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        pass.set_pipeline(pipeline);
        pass.set_bind_group(0, &t.groups[FINAL], &[]);
        pass.draw(0..3, 0..1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpu::testing::gpu;
    use crate::headless::{FORMAT, Image, Offscreen};
    use crate::pipelines::fill::tests::{wgsl_const, wgsl_members};

    #[test]
    fn the_uniform_and_constants_are_the_shader_s() {
        let (size, members) = wgsl_members(SHADER, "Bloom");
        assert_eq!(size as usize, size_of::<BloomUniform>());
        let names: Vec<&str> = members.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["target_size", "texel", "threshold", "knee", "strength", "flags"]);
        assert_eq!(members.iter().map(|m| m.1).collect::<Vec<_>>(), [0, 8, 16, 20, 24, 28]);
        assert_eq!(wgsl_const(SHADER, "HEADROOM"), [HEADROOM]);
        assert_eq!(wgsl_const(SHADER, "LEVEL_GAIN"), [LEVEL_GAIN]);
        assert_eq!(wgsl_const(SHADER, "AREA_DAMPING"), [AREA_DAMPING]);
    }

    /// No bloom by day; through the blue hour a faint one over a threshold the bright evening sky
    /// does not reach; at night the threshold is low enough for lit windows and lamps and it is at
    /// its strongest. Where a wide area is bright it blooms less.
    #[test]
    fn the_bloom_comes_with_the_night() {
        assert_eq!(bloom_look(0.0, 0.0), None);
        assert_eq!(bloom_look(0.01, 0.0), None);
        assert_eq!(bloom_look(0.0, 1.0), None);
        let dusk = bloom_look(0.84, 1.0).expect("the blue hour, the sun 5° down");
        let night = bloom_look(1.0, 0.0).expect("night");
        assert!(dusk.threshold > 0.8 && dusk.strength < 0.3, "{dusk:?}");
        assert!(night.threshold < dusk.threshold && night.strength > dusk.strength);
        assert!((0.3..0.4).contains(&night.threshold), "{night:?}");
        assert_eq!(night.strength, 0.85);
        // the bright pass: nothing under the threshold, all of it a knee over it
        assert_eq!(bright([0.3, 0.2, 0.1], &night), [0.0; 3]);
        assert_eq!(bright([1.0, 0.8, 0.5], &night), [1.0, 0.8, 0.5]);
        assert_eq!(screen([0.4, 0.4, 0.4], [0.0; 3]), [0.4, 0.4, 0.4]);
        assert!((screen([0.5, 0.0, 1.0], [0.5, 0.5, 0.5])[0] - 0.75).abs() < 1e-12);
        assert_eq!(area_damping(0.0), 1.0);
        assert!((area_damping(0.25) - 0.25).abs() < 1e-12);
        assert_eq!(area_damping(1.0), area_damping(0.25));
        assert_eq!(level_sizes([1650, 1080]), [[825, 540], [413, 270], [207, 135], [104, 68]]);
        assert_eq!(level_sizes([1, 1]), [[1, 1]; LEVELS]);
    }

    fn picture(gpu: &Gpu, size: [u32; 2], pixels: &[[u8; 4]]) -> wgpu::Texture {
        let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
            label: Some("test picture"),
            size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D2,
            format: MAP_FORMAT,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
        });
        gpu.queue.write_texture(
            texture.as_image_copy(),
            bytemuck::cast_slice(pixels),
            wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(size[0] * 4), rows_per_image: Some(size[1]) },
            wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
        );
        texture
    }

    /// The bloom of `pixels` under `look`, read back.
    fn bloomed(gpu: &Gpu, size: [u32; 2], pixels: &[[u8; 4]], look: Option<BloomLook>) -> Image {
        let texture = picture(gpu, size, pixels);
        let view = texture.create_view(&Default::default());
        let mut bloom = Bloom::new(&gpu.device, FORMAT);
        bloom.set(look);
        let surface = Offscreen::new(gpu, size);
        let mut encoder = gpu.device.create_command_encoder(&Default::default());
        bloom.draw_levels(gpu, &mut encoder, &view, size, 7);
        bloom.draw_final(gpu, &mut encoder, surface.view(), size);
        gpu.queue.submit([encoder.finish()]);
        surface.read(gpu).expect("read back")
    }

    /// The map target's alpha masks the bloom: white text-like strokes drawn over the map as an
    /// overlay (alpha 0 under them, as `state::OVERLAY_BLEND` leaves it) spill nothing round them,
    /// while a dot on the map (alpha 1) blooms, even a single pixel of it.
    #[test]
    fn masked_strokes_do_not_bloom_and_a_one_pixel_light_does() {
        let Some(gpu) = gpu() else { return };
        let size = [160u32, 120u32];
        let ground = [12u8, 16, 26, 255];
        let mut pixels = vec![ground; (size[0] * size[1]) as usize];
        // "text": three 1-px white strokes and a 2-px one, masked, round (40, 60)
        for y in 50..70 {
            for x in [30u32, 34, 38, 39] {
                pixels[(y * size[0] + x) as usize] = [255, 255, 255, 0];
            }
        }
        for x in 30..50 {
            pixels[(60 * size[0] + x) as usize] = [255, 255, 255, 0];
        }
        // a single-pixel light on the map at (110, 60)
        pixels[(60 * size[0] + 110) as usize] = [255, 240, 210, 255];
        let image = bloomed(&gpu, size, &pixels, bloom_look(1.0, 0.0));
        // round the strokes: the ground, untouched
        for y in 44..76 {
            for x in 24..56 {
                let want = pixels[(y * size[0] + x) as usize];
                let p = image.pixel(x, y);
                assert!((0..3).all(|c| p[c] == want[c]), "({x}, {y}) {p:?} against {want:?}");
            }
        }
        // round the one-pixel light: a glow
        let luma = |p: [u8; 4]| 0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2]);
        let ring: Vec<f64> = [2u32, 4, 8].iter().map(|&d| luma(image.pixel(110 + d, 60)) - luma(ground)).collect();
        eprintln!("bloom round a one-pixel light, 2, 4 and 8 px out: {ring:?}");
        assert!(ring[0] > 5.0 && ring[1] > 1.0, "{ring:?}");
    }

    /// A bright dot on a dark night ground blooms: the dot stays white, a glow falls away round it
    /// (warm as the dot), the far corners are untouched; a dim patch under the threshold does not
    /// bloom at all.
    #[test]
    fn a_bright_dot_blooms_and_a_dim_patch_does_not() {
        let Some(gpu) = gpu() else { return };
        let size = [160u32, 120u32];
        let ground = [12u8, 16, 26, 255];
        let mut pixels = vec![ground; (size[0] * size[1]) as usize];
        // a 3×3 warm white light at (50, 60), a dim grey patch round (120, 60)
        for y in 59..62 {
            for x in 49..52 {
                pixels[(y * size[0] + x) as usize] = [255, 230, 190, 255];
            }
        }
        for y in 50..70 {
            for x in 110..130 {
                pixels[(y * size[0] + x) as usize] = [70, 70, 70, 255];
            }
        }
        let night = bloom_look(1.0, 0.0);
        let image = bloomed(&gpu, size, &pixels, night);
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/shots");
        std::fs::create_dir_all(&dir).expect("shot folder");
        image.save_png(&dir.join("b2-bloom-dot.png")).expect("png");
        let luma = |p: [u8; 4]| 0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2]);
        let centre = image.pixel(50, 60);
        assert!(centre[0] == 255 && centre[1] >= 230, "{centre:?}");
        let ring: Vec<f64> = [3u32, 6, 10, 16, 24].iter().map(|&d| luma(image.pixel(50 + d, 60)) - luma(ground)).collect();
        eprintln!("bloom round the dot, 3 to 24 px out: {ring:?}");
        assert!(ring[0] > 10.0, "{ring:?}");
        assert!(ring.windows(2).all(|w| w[0] >= w[1]), "{ring:?}");
        assert!(ring[2] > 2.0 && ring[3] > 0.5, "a wide glow: {ring:?}");
        let glow = image.pixel(56, 60);
        let added = |c: usize| i32::from(glow[c]) - i32::from(ground[c]);
        assert!(added(0) >= added(1) && added(1) >= added(2) && added(0) > added(2), "warm as the light: {glow:?}");
        // far away nothing (within the dither's half level)
        for (x, y) in [(2, 2), (157, 117), (2, 117)] {
            let p = image.pixel(x, y);
            assert!((0..3).all(|c| p[c].abs_diff(ground[c]) <= 1), "({x}, {y}) {p:?}");
        }
        // the dim patch, away from the dot's glow: as it was
        let p = image.pixel(125, 60);
        assert!((0..3).all(|c| p[c].abs_diff(70) <= 1), "{p:?}");
        // and by day none at all: the bloom draws nothing (the composite draws the map unchanged)
        let day = bloomed(&gpu, size, &pixels, bloom_look(0.0, 0.0));
        assert!(day.rgba.iter().all(|&b| b == 0), "no bloom drawn by day");
    }
}
