//! The realistic map's ambient occlusion: by day, corners and the feet of walls a little darker,
//! as less of the sky's light reaches them. Worked out from the map pass's depth on the screen
//! (`shaders/occlusion.wgsl`) and multiplied into the resolved map picture, before the bloom, the
//! tilt-shift and the composite; labels and icons are left out by the map target's alpha
//! ([`crate::state::OVERLAY_BLEND`]). None at night, whose light is its lamps', none on the globe
//! (a street's corner is less than a pixel there) and none through OpenGL, whose older devices
//! cannot read a multisampled depth buffer.

use std::borrow::Cow;
use std::num::NonZeroU64;

use bytemuck::{Pod, Zeroable};
use glam::DVec3;

use crate::frame::ViewFrame;
use crate::gpu::Gpu;
use crate::shaders;
use crate::target::{MAP_FORMAT, MapTarget};

pub const SHADER: &str = include_str!("shaders/occlusion.wgsl");

/// How far round a point what rises counts, metres: a storey or a few.
const RADIUS_M: f64 = 18.0;
/// How much of the light a closed corner loses by day.
const STRENGTH: f64 = 0.8;

/// `occlusion.wgsl`'s `Occlusion`.
#[repr(C)]
#[derive(Debug, Clone, Copy, PartialEq, Pod, Zeroable)]
pub struct Uniform {
    unproject: [f32; 2],
    near: f32,
    far: f32,
    ground: [f32; 4],
    metres: f32,
    radius: f32,
    strength: f32,
    texels: f32,
    centre: [f32; 2],
    _pad: [f32; 2],
}

impl Uniform {
    /// The occlusion of `view` with `day` of it (0 to 1); `None` where there is none to draw.
    pub fn new(view: &ViewFrame, day: f64) -> Option<Uniform> {
        if view.is_globe() || day <= 0.0 {
            return None;
        }
        let base = &*view.viewport;
        let (x, y) = (base.projection_matrix.x_axis.x, base.projection_matrix.y_axis.y);
        // the ground is where common z is 0
        let to_view = base.view_matrix_uncentered;
        let up = to_view.transform_vector3(DVec3::Z).normalize();
        let along = up.dot(to_view.transform_point3(DVec3::new(0.0, 0.0, -base.center.z)));
        Some(Uniform {
            unproject: [1.0 / x, 1.0 / y].map(|v| v as f32),
            near: base.near as f32,
            far: base.far as f32,
            ground: [up.x, up.y, up.z, along].map(|v| v as f32),
            // the view's unit is the canvas's height
            metres: (base.meters_per_pixel() * base.height) as f32,
            radius: RADIUS_M as f32,
            strength: (STRENGTH * day) as f32,
            texels: (0.5 * y * base.height * view.map_scale) as f32,
            centre: [base.projection_matrix.z_axis.x, base.projection_matrix.z_axis.y].map(|v| v as f32),
            _pad: [0.0; 2],
        })
    }
}

/// The shader for a depth buffer of `samples`.
fn shader(samples: u32) -> Cow<'static, str> {
    if samples > 1 { SHADER.into() } else { SHADER.replace("texture_depth_multisampled_2d", "texture_depth_2d").into() }
}

/// What is made for one size of the map: its generation, the two half-size textures and each pass's
/// bind group.
type Targets = (u64, [wgpu::TextureView; 2], [wgpu::BindGroup; 3]);

/// The passes, made on the first frame that has any.
pub struct Occlusion {
    layout: wgpu::BindGroupLayout,
    /// The occlusion, its blur, and its multiplying into the map.
    pipelines: [wgpu::RenderPipeline; 3],
    uniform: wgpu::Buffer,
    /// For each of the map's two sizes ([`MapTarget::slot`]).
    pub(crate) targets: [Option<Targets>; 2],
}

impl Occlusion {
    /// For a map target of `format` and `samples`.
    pub fn new(device: &wgpu::Device, format: wgpu::TextureFormat, samples: u32) -> Self {
        let texture = |binding, sample_type, multisampled| wgpu::BindGroupLayoutEntry {
            binding,
            visibility: wgpu::ShaderStages::FRAGMENT,
            ty: wgpu::BindingType::Texture { sample_type, view_dimension: wgpu::TextureViewDimension::D2, multisampled },
            count: None,
        };
        let layout = device.create_bind_group_layout(&wgpu::BindGroupLayoutDescriptor {
            label: Some("occlusion"),
            entries: &[
                texture(0, wgpu::TextureSampleType::Depth, samples > 1),
                texture(1, wgpu::TextureSampleType::Float { filterable: false }, false),
                wgpu::BindGroupLayoutEntry {
                    binding: 2,
                    visibility: wgpu::ShaderStages::FRAGMENT,
                    ty: wgpu::BindingType::Buffer {
                        ty: wgpu::BufferBindingType::Uniform,
                        has_dynamic_offset: false,
                        min_binding_size: NonZeroU64::new(size_of::<Uniform>() as u64),
                    },
                    count: None,
                },
            ],
        });
        let module = shaders::module(device, "occlusion", &shader(samples));
        let pipeline_layout = device.create_pipeline_layout(&wgpu::PipelineLayoutDescriptor {
            label: Some("occlusion"),
            bind_group_layouts: &[Some(&layout)],
            immediate_size: 0,
        });
        // the map's colour times the open share, its alpha (the bloom's mask) left
        let times = wgpu::BlendComponent { src_factor: wgpu::BlendFactor::Dst, dst_factor: wgpu::BlendFactor::Zero, operation: wgpu::BlendOperation::Add };
        let pipelines = [("fs_occlusion", None), ("fs_blur", None), ("fs_apply", Some(wgpu::BlendState { color: times, alpha: times }))].map(|(entry, blend)| {
            device.create_render_pipeline(&wgpu::RenderPipelineDescriptor {
                label: Some(entry),
                layout: Some(&pipeline_layout),
                vertex: wgpu::VertexState { module: &module, entry_point: Some("vs"), compilation_options: Default::default(), buffers: &[] },
                primitive: wgpu::PrimitiveState::default(),
                depth_stencil: None,
                multisample: wgpu::MultisampleState::default(),
                fragment: Some(wgpu::FragmentState {
                    module: &module,
                    entry_point: Some(entry),
                    compilation_options: Default::default(),
                    targets: &[Some(wgpu::ColorTargetState {
                        format: if blend.is_some() { format } else { MAP_FORMAT },
                        blend,
                        write_mask: if blend.is_some() { wgpu::ColorWrites::COLOR } else { wgpu::ColorWrites::ALL },
                    })],
                }),
                multiview_mask: None,
                cache: None,
            })
        });
        let uniform = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("occlusion"),
            size: size_of::<Uniform>() as u64,
            usage: wgpu::BufferUsages::UNIFORM | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        Occlusion { layout, pipelines, uniform, targets: [None, None] }
    }

    /// Records the passes over `map`, whose pass has just kept its depth ([`MapTarget::begin_pass`]).
    pub fn draw(&mut self, gpu: &Gpu, encoder: &mut wgpu::CommandEncoder, map: &MapTarget, value: &Uniform) {
        let Some(depth) = map.depth_to_read() else { return };
        gpu.queue.write_buffer(&self.uniform, 0, bytemuck::bytes_of(value));
        map.prune(&mut self.targets);
        let targets = &mut self.targets[map.slot()];
        if targets.as_ref().is_none_or(|(key, ..)| *key != map.generation()) {
            let [width, height] = map.size().map(|s| s.div_ceil(2));
            let views = ["occlusion", "occlusion blurred"].map(|label| {
                let texture = gpu.device.create_texture(&wgpu::TextureDescriptor {
                    label: Some(label),
                    size: wgpu::Extent3d { width, height, depth_or_array_layers: 1 },
                    mip_level_count: 1,
                    sample_count: 1,
                    dimension: wgpu::TextureDimension::D2,
                    format: MAP_FORMAT,
                    usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::TEXTURE_BINDING,
                    view_formats: &[],
                });
                texture.create_view(&Default::default())
            });
            let groups = [map.view(), &views[0], &views[1]].map(|source| {
                gpu.device.create_bind_group(&wgpu::BindGroupDescriptor {
                    label: Some("occlusion"),
                    layout: &self.layout,
                    entries: &[
                        wgpu::BindGroupEntry { binding: 0, resource: wgpu::BindingResource::TextureView(depth) },
                        wgpu::BindGroupEntry { binding: 1, resource: wgpu::BindingResource::TextureView(source) },
                        wgpu::BindGroupEntry { binding: 2, resource: self.uniform.as_entire_binding() },
                    ],
                })
            });
            *targets = Some((map.generation(), views, groups));
        }
        let (_, views, groups) = targets.as_ref().expect("made above");
        for (i, view) in [&views[0], &views[1], map.view()].into_iter().enumerate() {
            let mut pass = encoder.begin_render_pass(&wgpu::RenderPassDescriptor {
                label: Some("occlusion"),
                color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                    view,
                    depth_slice: None,
                    resolve_target: None,
                    ops: wgpu::Operations { load: if i == 2 { wgpu::LoadOp::Load } else { wgpu::LoadOp::Clear(wgpu::Color::WHITE) }, store: wgpu::StoreOp::Store },
                })],
                ..Default::default()
            });
            pass.set_pipeline(&self.pipelines[i]);
            pass.set_bind_group(0, &groups[i], &[]);
            pass.draw(0..3, 0..1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipelines::fill::tests::wgsl_members;
    use rustradar_scene::camera::ViewState;

    fn view(zoom: f64, pitch: f64) -> ViewFrame {
        ViewFrame::new(&ViewState { latitude: 59.33, longitude: 18.07, zoom, pitch, bearing: 20.0, position: None }, [800.0, 600.0], 1.5, 0.0)
    }

    #[test]
    fn the_uniform_is_the_shader_s() {
        let (size, members) = wgsl_members(SHADER, "Occlusion");
        assert_eq!(size as usize, size_of::<Uniform>());
        assert_eq!(members.iter().map(|m| m.1).collect::<Vec<_>>(), [0, 8, 12, 16, 32, 36, 40, 44, 48]);
    }

    #[test]
    fn by_day_over_the_flat_map_only() {
        assert!(Uniform::new(&view(16.0, 60.0), 1.0).is_some());
        assert!(Uniform::new(&view(16.0, 60.0), 0.0).is_none(), "the night as it was");
        assert!(Uniform::new(&view(10.0, 30.0), 1.0).is_none(), "the globe");
    }

    /// The ground the shader works out for itself: the middle of the screen is the view's centre,
    /// as far as the camera is from it.
    #[test]
    fn the_ground_is_where_the_camera_looks() {
        for pitch in [0.0, 45.0, 70.0] {
            let v = view(16.0, pitch);
            let u = Uniform::new(&v, 1.0).unwrap();
            let metres = f64::from(u.ground[3] / -u.ground[2]) * f64::from(u.metres);
            let away = (v.viewport.camera_position - v.viewport.center).length() / v.viewport.distance_scales.units_per_meter[2];
            assert!((metres / away - 1.0).abs() < 1e-3, "{pitch}: {metres} m, not {away}");
        }
    }

    /// Bare ground under the sky, near and far, comes out as it was: nothing shades itself.
    #[test]
    fn flat_ground_and_sky_are_left_alone() {
        let Some(gpu) = crate::gpu::testing::gpu() else { return };
        for (samples, pitch) in [(gpu.msaa_samples(MAP_FORMAT), 0.0), (gpu.msaa_samples(MAP_FORMAT), 75.0), (1, 60.0)] {
            let map = MapTarget::new(&gpu.device, MAP_FORMAT, [401, 301], samples, gpu.reads_depth());
            let mut encoder = gpu.device.create_command_encoder(&Default::default());
            drop(map.begin_pass(&mut encoder, crate::target::clear(crate::target::CLEAR_RGB), true));
            Occlusion::new(&gpu.device, MAP_FORMAT, samples).draw(&gpu, &mut encoder, &map, &Uniform::new(&view(16.0, pitch), 1.0).unwrap());
            gpu.queue.submit([encoder.finish()]);
            let image = crate::headless::read_texture(&gpu, map.texture(), map.size()).expect("read");
            assert!(image.rgba.chunks(4).all(|c| c == [30, 30, 30, 255]), "{samples} samples, pitch {pitch}");
        }
    }
}
