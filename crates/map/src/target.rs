//! The offscreen map target and the composite pass (plan 1.4.1, 1.4.4).
//!
//! The map is always drawn into an `Rgba8Unorm` texture (not sRGB) with 4× MSAA where the adapter
//! has it and a [`DEPTH_FORMAT`] attachment, resolved into a single-sample texture: colours from the
//! specs go in unchanged and blend in gamma space, as on the WebGL canvas (doc 01 §10.1). The
//! composite pass then draws that texture onto the surface, bilinear when the sizes differ.

use std::num::NonZeroU64;
use std::sync::atomic::{AtomicU64, Ordering};

use bytemuck::{Pod, Zeroable};

use crate::gpu::DEPTH_FORMAT;
use crate::shaders;

/// The map texture's format.
pub const MAP_FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

/// The map target's format for a surface of `surface` format: a floating-point surface is an HDR one
/// (the Mac's and the iPhone's), and the map keeps its highlights over 1 for it.
pub fn map_format(surface: wgpu::TextureFormat) -> wgpu::TextureFormat {
    if surface == wgpu::TextureFormat::Rgba16Float { surface } else { MAP_FORMAT }
}

/// The map's clear colour, `--ink` `#1e1e1e`: the "space" around the globe on dark and satellite,
/// unless a scene has another ([`crate::renderer::SceneInput::space`]);
/// on realistic the sky layer paints over it (doc 04 §3.6).
pub const CLEAR_RGB: [u8; 3] = [30, 30, 30];

/// A colour as a clear value for the gamma-space map texture.
pub fn clear([r, g, b]: [u8; 3]) -> wgpu::Color {
    let part = |v: u8| f64::from(v) / 255.0;
    wgpu::Color { r: part(r), g: part(g), b: part(b), a: 1.0 }
}

/// The map's attachments at one size.
pub struct MapTarget {
    size: [u32; 2],
    samples: u32,
    /// `None` without MSAA: the map pass then draws straight into `resolved`.
    msaa: Option<wgpu::TextureView>,
    depth: wgpu::TextureView,
    /// The depth alone, for a shader to read ([`crate::occlusion`]); `None` where it can't.
    depth_to_read: Option<wgpu::TextureView>,
    resolved: wgpu::Texture,
    resolved_view: wgpu::TextureView,
    /// Unique to these textures, so bind groups made on them know when to follow.
    generation: u64,
    /// The attachments of the other size the map is drawn at ([`Self::ensure_size`]), and which of
    /// the two these are ([`Self::slot`]).
    other: Option<Box<MapTarget>>,
    slot: usize,
}

impl MapTarget {
    /// Attachments of `size` map pixels with `samples` (4 or 1) samples; with `read_depth` a
    /// shader may read the depth a pass kept.
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat, size: [u32; 2], samples: u32, read_depth: bool) -> Self {
        let size = [size[0].max(1), size[1].max(1)];
        let texture = |label, format, sample_count, usage| {
            device.create_texture(&wgpu::TextureDescriptor {
                label: Some(label),
                size: wgpu::Extent3d { width: size[0], height: size[1], depth_or_array_layers: 1 },
                mip_level_count: 1,
                sample_count,
                dimension: wgpu::TextureDimension::D2,
                format,
                usage,
                view_formats: &[],
            })
        };
        let resolved = texture(
            "map",
            format,
            1,
            wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_SRC,
        );
        // (transient: only its resolve is kept, so a tile-based GPU needs no memory for it)
        let passing = wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TRANSIENT_ATTACHMENT;
        let msaa = (samples > 1).then(|| texture("map msaa", format, samples, passing).create_view(&Default::default()));
        let read = if read_depth { wgpu::TextureUsages::TEXTURE_BINDING } else { wgpu::TextureUsages::empty() };
        let depth = texture("map depth", DEPTH_FORMAT, samples, wgpu::TextureUsages::RENDER_ATTACHMENT | read);
        let depth_to_read =
            read_depth.then(|| depth.create_view(&wgpu::TextureViewDescriptor { aspect: wgpu::TextureAspect::DepthOnly, ..Default::default() }));
        let depth = depth.create_view(&Default::default());
        let resolved_view = resolved.create_view(&Default::default());
        static GENERATIONS: AtomicU64 = AtomicU64::new(1);
        let generation = GENERATIONS.fetch_add(1, Ordering::Relaxed);
        MapTarget { size, samples, msaa, depth, depth_to_read, resolved, resolved_view, generation, other: None, slot: 0 }
    }

    /// Attachments of `size` for this frame. The map is drawn less sharp while it moves: those it
    /// goes back to, of size `other`, are kept, so a drag that starts or stops makes none. (Not one
    /// large set drawn into in part: a pass clears and stores all of its textures.)
    pub fn ensure_size(&mut self, device: &wgpu::Device, size: [u32; 2], other: [u32; 2]) {
        let size = [size[0].max(1), size[1].max(1)];
        if size != self.size {
            let next = match self.other.take() {
                Some(kept) if kept.size == size => *kept,
                _ => MapTarget {
                    slot: if self.size == other { 1 - self.slot } else { self.slot },
                    ..Self::new(device, self.resolved.format(), size, self.samples, self.depth_to_read.is_some())
                },
            };
            self.other = Some(Box::new(std::mem::replace(self, next)));
        }
        if self.other.as_ref().is_some_and(|t| t.size != other) {
            self.other = None;
        }
    }

    /// Which of the map's two sizes these are, 0 or 1: what else is made for each is kept by it.
    pub fn slot(&self) -> usize {
        self.slot
    }

    /// Lets go of what was `made` for the other size once its attachments are gone.
    pub fn prune<T>(&self, made: &mut [Option<T>; 2]) {
        if self.other.is_none() {
            made[1 - self.slot] = None;
        }
    }

    /// Map pixels.
    pub fn size(&self) -> [u32; 2] {
        self.size
    }

    /// MSAA samples of the map pass (4, or 1 where the adapter cannot).
    pub fn samples(&self) -> u32 {
        self.samples
    }

    /// The resolved map picture (single-sample, `MAP_FORMAT`).
    pub fn texture(&self) -> &wgpu::Texture {
        &self.resolved
    }

    pub fn view(&self) -> &wgpu::TextureView {
        &self.resolved_view
    }

    /// The depth of the last pass that kept it.
    pub fn depth_to_read(&self) -> Option<&wgpu::TextureView> {
        self.depth_to_read.as_ref()
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Begins the map pass: colour cleared to `clear`, depth to 1, stencil to 0 (once per frame,
    /// for the shadows' rule). Only the resolved picture is kept, and with `keep_depth` the depth.
    pub fn begin_pass<'e>(&self, encoder: &'e mut wgpu::CommandEncoder, clear: wgpu::Color, keep_depth: bool) -> wgpu::RenderPass<'e> {
        let (view, resolve_target) = match &self.msaa {
            Some(msaa) => (msaa, Some(&self.resolved_view)),
            None => (&self.resolved_view, None),
        };
        encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("map"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view,
                depth_slice: None,
                resolve_target,
                ops: wgpu::Operations {
                    load: wgpu::LoadOp::Clear(clear),
                    store: if resolve_target.is_some() { wgpu::StoreOp::Discard } else { wgpu::StoreOp::Store },
                },
            })],
            depth_stencil_attachment: Some(wgpu::RenderPassDepthStencilAttachment {
                view: &self.depth,
                depth_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(1.0), store: if keep_depth { wgpu::StoreOp::Store } else { wgpu::StoreOp::Discard } }),
                stencil_ops: Some(wgpu::Operations { load: wgpu::LoadOp::Clear(0), store: wgpu::StoreOp::Discard }),
            }),
            ..Default::default()
        })
    }
}

/// `composite.wgsl`'s `Composite`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
struct CompositeParams {
    target_size: [f32; 2],
    flags: u32,
    pad: u32,
}

/// Linearise for an sRGB surface (`CompositeParams::flags`).
const LINEARISE: u32 = 1;

/// The pass that draws the map texture onto a surface of one format.
pub struct Composite {
    format: wgpu::TextureFormat,
    pipeline: wgpu::RenderPipeline,
    layout: wgpu::BindGroupLayout,
    sampler: wgpu::Sampler,
    params: wgpu::Buffer,
    /// The bind group and the map target generation it was made for.
    group: Option<(u64, wgpu::BindGroup)>,
}

impl Composite {
    /// A composite pass onto surfaces of `format`.
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat) -> Self {
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("composite"),
            entries: &[
                wgpu::BindGroupLayoutEntry {
                    binding: 0,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Texture {
                        sample_type: wgpu::TextureSampleType::Float { filterable: true },
                        view_dimension: wgpu::TextureViewDimension::D2,
                        multisampled: false,
                    },
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 1,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Sampler(wgpu::SamplerBindingType::Filtering),
                    count: None,
                },
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(size_of::<CompositeParams>() as u64),
                    },
                    count: None,
                },
            ],
        });
        let shader = shaders::module(device, "composite", shaders::COMPOSITE);
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("composite"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        let pipeline = device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
            label: Some("composite"),
            layout: Some(&pipeline_layout),
            vertex: wgpu::VertexState { module: &shader, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
            primitive: wgpu::PrimitiveState::default(),
            depth_stencil: None,
            multisample: wgpu::MultisampleState::default(),
            fragment: Some(wgpu::FragmentState {
                module: &shader,
                entry_point: Some("fs"),
                compilation_options: Default::default(),
                targets: &[Some(wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::ALL })],
            }),
            multiview_mask: None,
            cache: None,
        });
        let sampler = device.create_sampler(&wgpu::SamplerDescriptor {
            label: Some("composite"),
            address_mode_u: wgpu::AddressMode::ClampToEdge,
            address_mode_v: wgpu::AddressMode::ClampToEdge,
            mag_filter: wgpu::FilterMode::Linear,
            min_filter: wgpu::FilterMode::Linear,
            ..Default::default()
        });
        let params = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("composite"),
            size: size_of::<CompositeParams>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Composite { format, pipeline, layout, sampler, params, group: None }
    }

    /// The surface format this pass draws to.
    pub fn format(&self) -> wgpu::TextureFormat {
        self.format
    }

    /// Records the pass: `map` onto `surface` (`surface_size` pixels), every pixel written.
    pub fn draw(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        encoder: &mut wgpu::CommandEncoder,
        map: &MapTarget,
        surface: &wgpu::TextureView,
        surface_size: [u32; 2],
    ) {
        let params = CompositeParams {
            target_size: [surface_size[0].max(1) as f32, surface_size[1].max(1) as f32],
            flags: if self.format.is_srgb() { LINEARISE } else { 0 },
            pad: 0,
        };
        queue.write_buffer(&self.params, 0, bytemuck::bytes_of(&params));
        if self.group.as_ref().is_none_or(|(generation, _)| *generation != map.generation()) {
            let group = device.create_bind_group(&wgpu::BindGroupDescriptor {
                label: Some("composite"),
                layout: &self.layout,
                entries: &[
                    wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(map.view()) },
                    wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::Sampler(&self.sampler) },
                    wgpu::BindGroupEntry { binding: 2, resource: self.params.as_entire_binding() },
                ],
            });
            self.group = Some((map.generation(), group));
        }
        let (_, group) = self.group.as_ref().expect("made above");
        let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
            label: Some("composite"),
            color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                view: surface,
                depth_slice: None,
                resolve_target: None,
                // every pixel is written
                ops: wgpu::Operations { load: wgpu::LoadOp::Clear(wgpu::Color::BLACK), store: wgpu::StoreOp::Store },
            })],
            ..Default::default()
        });
        pass.set_pipeline(&self.pipeline);
        pass.set_bind_group(0, group, &[]);
        pass.draw(0..3, 0..1);
    }
}
