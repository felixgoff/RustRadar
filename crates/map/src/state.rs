//! Draw-state presets (plan 1.4.5): deck.gl's `parameters` objects of `Globe.svelte` as wgpu
//! primitive, depth and stencil states.
//!
//! Every pipeline blends with [`BLEND`] (deck's default: colour `SrcAlpha, OneMinusSrcAlpha`, alpha
//! `One, OneMinusSrcAlpha`); a layer's opacity multiplies fragment alpha in its shader. The
//! overlays (texts, icons, the markers' discs) blend their colour the same way but take their alpha
//! out of the map target's ([`OVERLAY_BLEND`]): the map target's alpha is the bloom's mask
//! ([`crate::bloom`]), 1 wherever the map is and less under what is drawn over it as a sign, so
//! labels do not bloom. Nothing else reads the map target's alpha (the composite and the
//! tilt-shift write 1). Depth
//! compare is `LessEqual` unless stated. There is no polygon offset anywhere: order is the draw
//! order, and ground layers write no depth (doc 02 §14.3.10).
//!
//! Front faces are counter-clockwise in clip space, as in WebGL (the matrices of `frame` keep
//! GL's handedness; only depth is remapped to wgpu's `[0, 1]`). Local Mercator has `v` growing
//! south, so a ring that is counter-clockwise on the map is clockwise in `(u, v)`.
//!
//! | Preset | Cull | Depth write | Depth compare | Stencil |
//! |---|---|---|---|---|
//! | [`DrawState::DEFAULT`] | back | on | less-equal | – |
//! | [`DrawState::NO_CULL`] | none | on | less-equal | – |
//! | [`DrawState::SURFACE`], `CLOUD` | back | off | less-equal | – |
//! | [`DrawState::SURFACE_NO_CULL`], `RADAR_LIFTED`, `SHIP`, `TRAIN` | none | off | less-equal | – |
//! | [`DrawState::LABEL`], `THROUGH_GROUND`, `RAISED_NO_CULL` | none | off | always | – |
//! | [`DrawState::SHADOW`] | none | off | less-equal | equal to 0, pass increment-clamp |

use crate::gpu::DEPTH_FORMAT;

/// deck.gl's default blending (doc 01 §4): colour `SrcAlpha, OneMinusSrcAlpha`; alpha `One,
/// OneMinusSrcAlpha`.
pub const BLEND: wgpu::BlendState = wgpu::BlendState {
    color: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::SrcAlpha,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::One,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
};

/// The overlays' blending (texts, icons, the markers' discs): colour as [`BLEND`]; alpha `Zero,
/// OneMinusSrcAlpha`, so the map target's alpha falls to `1 − coverage` under them, and the bloom,
/// which counts each texel's light by its alpha, leaves them crisp. What is drawn over them with
/// [`BLEND`] brings the alpha back (`a + dst · (1 − a)`).
pub const OVERLAY_BLEND: wgpu::BlendState = wgpu::BlendState {
    color: BLEND.color,
    alpha: wgpu::BlendComponent {
        src_factor: wgpu::BlendFactor::Zero,
        dst_factor: wgpu::BlendFactor::OneMinusSrcAlpha,
        operation: wgpu::BlendOperation::Add,
    },
};

/// The stencil rule of every shadow (`SHADOW_PARAMETERS`, G:366-375): draw where the stencil is
/// still 0 and bump it, so a pixel is darkened at most once per frame.
pub const SHADOW_STENCIL: wgpu::StencilFaceState = wgpu::StencilFaceState {
    compare: wgpu::CompareFunction::Equal,
    fail_op: wgpu::StencilOperation::Keep,
    depth_fail_op: wgpu::StencilOperation::Keep,
    pass_op: wgpu::StencilOperation::IncrementClamp,
};

/// The stencil reference value of the map pass (set once per pass with `set_stencil_reference`):
/// the water's bit, [`WATER_STENCIL`]. Every other test reads and writes the low bits alone
/// ([`LOW_STENCIL`]), where the reference is 0, as the `SHADOW` preset and the flat map's tile clip
/// compare it.
pub const SHADOW_STENCIL_REFERENCE: u32 = WATER_STENCIL;

/// The stencil's high bit: the realistic map's water at night, set where the ground draws water
/// (`layers::ground::city`) and read by the lights' reflections on it (`pipelines::glow`), so they
/// show on water alone. Nothing else reads or writes it.
pub const WATER_STENCIL: u32 = 0x80;
/// The stencil's other bits: the shadows' and the tile clip's counts.
pub const LOW_STENCIL: u32 = 0x7f;

/// One row of the table above.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DrawState {
    /// The face culled, `None` for none.
    pub cull: Option<wgpu::Face>,
    pub depth_write: bool,
    pub depth_compare: wgpu::CompareFunction,
    /// The stencil test for both faces, `None` for no stencil use.
    pub stencil: Option<wgpu::StencilFaceState>,
    /// The stencil's read and write masks: [`LOW_STENCIL`] for every test but the water's
    /// ([`WATER_STENCIL`]).
    pub stencil_masks: [u32; 2],
    /// The depth lies a hair behind what is drawn: what it is written for, the same shapes drawn after
    /// it in colour, passes it however either was rounded.
    pub behind: bool,
}

impl DrawState {
    /// deck's default under `GlobeView`: back faces culled, depth test and write.
    pub const DEFAULT: DrawState = DrawState {
        cull: Some(wgpu::Face::Back),
        depth_write: true,
        depth_compare: wgpu::CompareFunction::LessEqual,
        stencil: None,
        stencil_masks: [LOW_STENCIL; 2],
        behind: false,
    };
    /// `NO_CULL` (G:327): camera-facing quads and geometry with inconsistent winding.
    pub const NO_CULL: DrawState = DrawState { cull: None, ..Self::DEFAULT };
    /// `SURFACE` (G:332): ground layers, depth-tested against the earth sphere but writing no
    /// depth, so they paint strictly in layer order.
    pub const SURFACE: DrawState = DrawState { depth_write: false, ..Self::DEFAULT };
    /// `SURFACE_NO_CULL` (G:333).
    pub const SURFACE_NO_CULL: DrawState = DrawState { cull: None, depth_write: false, ..Self::DEFAULT };
    /// `RADAR_LIFTED` (G:1154).
    pub const RADAR_LIFTED: DrawState = Self::SURFACE_NO_CULL;
    /// `SHIP_PARAMETERS` (G:1604).
    pub const SHIP: DrawState = Self::SURFACE_NO_CULL;
    /// `TRAIN_PARAMETERS` (G:1882).
    pub const TRAIN: DrawState = Self::SURFACE_NO_CULL;
    /// The clouds, unlike `CLOUD_PARAMETERS` culled: the earth sphere is smaller than the ground, so
    /// it does not hide the far side's just inside the globe's edge.
    pub const CLOUD: DrawState = Self::SURFACE;
    /// `LABEL_PARAMETERS` (G:724): text ignores depth entirely (far-side labels are filtered on
    /// the CPU).
    pub const LABEL: DrawState = DrawState {
        cull: None,
        depth_write: false,
        depth_compare: wgpu::CompareFunction::Always,
        stencil: None,
        stencil_masks: [LOW_STENCIL; 2],
        behind: false,
    };
    /// `THROUGH_GROUND` (G:1885).
    pub const THROUGH_GROUND: DrawState = Self::LABEL;
    /// `RAISED_NO_CULL` (`rail-layer.ts:113`).
    pub const RAISED_NO_CULL: DrawState = Self::LABEL;
    /// `SHADOW_PARAMETERS` (G:366-375): every shadow (aircraft, building, foot shade, tree).
    pub const SHADOW: DrawState = DrawState {
        cull: None,
        depth_write: false,
        depth_compare: wgpu::CompareFunction::LessEqual,
        stencil: Some(SHADOW_STENCIL),
        stencil_masks: [LOW_STENCIL; 2],
        behind: false,
    };

    /// The primitive state for this preset (counter-clockwise front faces).
    pub fn primitive(&self, topology: wgpu::PrimitiveTopology) -> wgpu::PrimitiveState {
        wgpu::PrimitiveState {
            topology,
            strip_index_format: None,
            front_face: wgpu::FrontFace::Ccw,
            cull_mode: self.cull,
            unclipped_depth: false,
            polygon_mode: wgpu::PolygonMode::Fill,
            conservative: false,
        }
    }

    /// The depth/stencil state for the map pass's [`DEPTH_FORMAT`] attachment.
    pub fn depth_stencil(&self) -> wgpu::DepthStencilState {
        let stencil = match self.stencil {
            Some(face) => wgpu::StencilState { front: face, back: face, read_mask: self.stencil_masks[0], write_mask: self.stencil_masks[1] },
            None => wgpu::StencilState::default(),
        };
        wgpu::DepthStencilState {
            format: DEPTH_FORMAT,
            depth_write_enabled: Some(self.depth_write),
            depth_compare: Some(self.depth_compare),
            stencil,
            bias: if self.behind { wgpu::DepthBiasState { constant: 16, slope_scale: 1.0, clamp: 0.0 } } else { Default::default() },
        }
    }
}

/// The colour target of every map pipeline: `format` with [`BLEND`].
pub fn color_target(format: wgpu::TextureFormat) -> wgpu::ColorTargetState {
    wgpu::ColorTargetState { format, blend: Some(BLEND), write_mask: wgpu::ColorWrites::ALL }
}

/// The colour target of a pipeline that draws into the depth or the stencil alone. (Blending a colour,
/// even an invisible one, would have a tiled GPU colour all that lies under it first.)
pub fn no_color(format: wgpu::TextureFormat) -> wgpu::ColorTargetState {
    wgpu::ColorTargetState { format, blend: None, write_mask: wgpu::ColorWrites::empty() }
}

/// The colour target of the overlays' pipelines: `format` with [`OVERLAY_BLEND`].
pub fn overlay_target(format: wgpu::TextureFormat) -> wgpu::ColorTargetState {
    wgpu::ColorTargetState { format, blend: Some(OVERLAY_BLEND), write_mask: wgpu::ColorWrites::ALL }
}

#[cfg(test)]
mod tests {
    use super::*;
    use wgpu::CompareFunction::{Always, LessEqual};

    #[test]
    fn presets_follow_the_table_of_plan_1_4_5() {
        let row = |s: DrawState| (s.cull, s.depth_write, s.depth_compare, s.stencil.is_some());
        assert_eq!(row(DrawState::DEFAULT), (Some(wgpu::Face::Back), true, LessEqual, false));
        assert_eq!(row(DrawState::NO_CULL), (None, true, LessEqual, false));
        for s in [DrawState::SURFACE, DrawState::CLOUD] {
            assert_eq!(row(s), (Some(wgpu::Face::Back), false, LessEqual, false));
        }
        for s in [DrawState::SURFACE_NO_CULL, DrawState::RADAR_LIFTED, DrawState::SHIP, DrawState::TRAIN] {
            assert_eq!(row(s), (None, false, LessEqual, false));
        }
        for s in [DrawState::LABEL, DrawState::THROUGH_GROUND, DrawState::RAISED_NO_CULL] {
            assert_eq!(row(s), (None, false, Always, false));
        }
        assert_eq!(row(DrawState::SHADOW), (None, false, LessEqual, true));
    }

    #[test]
    fn the_shadow_preset_darkens_a_pixel_once() {
        let ds = DrawState::SHADOW.depth_stencil();
        for face in [ds.stencil.front, ds.stencil.back] {
            assert_eq!(face.compare, wgpu::CompareFunction::Equal);
            assert_eq!(face.pass_op, wgpu::StencilOperation::IncrementClamp);
            assert_eq!(face.fail_op, wgpu::StencilOperation::Keep);
            assert_eq!(face.depth_fail_op, wgpu::StencilOperation::Keep);
        }
        // (the low bits alone: the high one is the water's, under which the reference is 0, so the
        // shadows' test is what it was before the water took the bit, on any style)
        assert_eq!((ds.stencil.read_mask, ds.stencil.write_mask), (LOW_STENCIL, LOW_STENCIL));
        assert_eq!(SHADOW_STENCIL_REFERENCE & LOW_STENCIL, 0);
        assert_eq!(LOW_STENCIL & WATER_STENCIL, 0);
        // the other presets leave the stencil alone
        let plain = DrawState::DEFAULT.depth_stencil();
        assert!(!plain.stencil.is_enabled());
        assert_eq!(plain.depth_write_enabled, Some(true));
        assert_eq!(DrawState::LABEL.depth_stencil().depth_write_enabled, Some(false));
    }

    #[test]
    fn blending_is_decks_default() {
        let t = color_target(wgpu::TextureFormat::Rgba8Unorm);
        let blend = t.blend.expect("blends");
        assert_eq!(blend.color.src_factor, wgpu::BlendFactor::SrcAlpha);
        assert_eq!(blend.color.dst_factor, wgpu::BlendFactor::OneMinusSrcAlpha);
        assert_eq!(blend.alpha.src_factor, wgpu::BlendFactor::One);
        assert_eq!(blend.alpha.dst_factor, wgpu::BlendFactor::OneMinusSrcAlpha);
        assert_eq!(DrawState::NO_CULL.primitive(wgpu::PrimitiveTopology::TriangleList).front_face, wgpu::FrontFace::Ccw);
    }
}
