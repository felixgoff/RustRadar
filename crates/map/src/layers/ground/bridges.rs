//! The bridges' structures on the realistic map's flat ground (`rustradar_scene::bridges`): each
//! tile's slabs, parapets and piers as one lit mesh in the tile's frame, drawn with the mesh
//! pipeline's local entry after the ground of all tiles and before its raised deck surfaces, depth
//! written so what passes under a deck is hidden by it, and unclipped (the stencil's square lies at
//! sea level, and would cut a deck short of the tile's edge; in two tiles a bridge is the same); and
//! each deck's shadow on the ground, cast away from the key light (the same light that
//! shades the structures) and worked out again on the CPU only when that light turns.
//!
//! On the 3D terrain the near tiles' bridges ([`StandingBridges`]) stand in the map pass: their
//! structures and painted lines raised by the ground under them, as the vehicles, lamps and trains
//! on them are, with no shadow. The far ones' lines are draped into the covers with the ground.

use std::sync::Arc;

use rustradar_scene::bridges::Structures;

use crate::frame::FrameSlot;
use super::city::SQUARE;
use super::{GroundShader, LineMesh, LineWidth};
use crate::jobs::{Job, JobPoll, Pool};
use crate::layers::terrain::ground::{Footing, Ground};
use crate::layers::{DrawCx, Init, Pass, PrepareCx, TileIndex};
use crate::pipelines::fill::{self, Fill};
use crate::pipelines::path::Segment as PathSegment;
use crate::pipelines::mesh::{Material, MeshPipeline, Shape, Style, StyleUniform, Vertex};
use crate::state::DrawState;

/// The shadows' colour (the building shadows' blue-black), its alpha their strength.
const SHADOW: [u8; 4] = [6, 12, 28, 84];
/// No shadow from a light this close to the horizon (its up component), nor longer than this many
/// times the deck's height.
const LOW_LIGHT: f64 = 0.15;
const LONGEST: f64 = 3.0;

/// A tile's bridges on the GPU: the structures, and the decks' outlines with their shadow for the
/// light it was last cast from.
pub struct TileBridges {
    shape: Shape,
    decks: Vec<Vec<[[f32; 3]; 2]>>,
    metres_per_unit: f64,
    shadow: Option<([f32; 3], fill::Mesh<fill::Vertex>)>,
}

/// A tile's bridges on the GPU, `None` for a tile without.
pub fn upload(device: &wgpu::Device, structures: &Structures) -> Option<TileBridges> {
    (!structures.is_empty()).then(|| {
        let vertices: &[Vertex] = bytemuck::cast_slice(&structures.vertices);
        TileBridges {
            shape: Shape::new(device, "bridge structures", vertices, Some(&structures.indices)),
            decks: structures.decks.clone(),
            metres_per_unit: structures.metres_per_unit,
            shadow: None,
        }
    })
}

/// A tile's bridges as decoded, at sea level.
struct Raised {
    vertices: Vec<Vertex>,
    indices: Vec<u32>,
    edges: Vec<PathSegment>,
    lines: Vec<PathSegment>,
}

impl Raised {
    /// The same on the ground of `footing`.
    fn on(&self, tile: TileIndex, footing: &Footing) -> (Vec<Vertex>, [Vec<PathSegment>; 2]) {
        let up = |[u, v, h]: [f32; 3]| [u, v, h + footing.at(tile, f64::from(u), f64::from(v)) as f32];
        let lines = |segments: &[PathSegment]| {
            segments.iter().map(|s| PathSegment { left: up(s.left), start: up(s.start), end: up(s.end), right: up(s.right), ..*s }).collect()
        };
        let vertices = self.vertices.iter().map(|v| Vertex { position: up(v.position), ..*v }).collect();
        (vertices, [lines(&self.edges), lines(&self.lines)])
    }
}

/// A tile's bridges on the 3D terrain.
pub struct StandingBridges {
    raised: Arc<Raised>,
    /// On the GPU, and the ground they stand on there.
    stood: Option<(Footing, Shape, [LineMesh; 2])>,
    /// Being raised by a worker, and onto what.
    #[allow(clippy::type_complexity)]
    rising: Option<(Footing, Job<(Vec<Vertex>, [Vec<PathSegment>; 2])>)>,
}

impl StandingBridges {
    /// The bridges of a tile, their edging and their lines, `None` for a tile without.
    pub fn new(structures: &Structures, edges: &[PathSegment], lines: &[PathSegment]) -> Option<Self> {
        (!edges.is_empty() || !lines.is_empty()).then(|| StandingBridges {
            raised: Arc::new(Raised {
                vertices: bytemuck::cast_slice(&structures.vertices).to_vec(),
                indices: structures.indices.clone(),
                edges: edges.to_vec(),
                lines: lines.to_vec(),
            }),
            stood: None,
            rising: None,
        })
    }

    /// Raises them onto `ground` on `pool` where what they stand on changed; they stand as they
    /// stood until that is in. Whether some is to come.
    pub fn stand(&mut self, device: &wgpu::Device, pool: &Pool, tile: TileIndex, ground: &Ground) -> bool {
        if let Some((footing, mut job)) = self.rising.take() {
            match job.poll() {
                JobPoll::Pending => {
                    self.rising = Some((footing, job));
                    return true;
                }
                JobPoll::Done((vertices, [edges, lines])) => {
                    let shape = Shape::new(device, "bridge structures on the terrain", &vertices, Some(&self.raised.indices));
                    let lines = [LineMesh::new(device, "bridge edges on the terrain", &edges), LineMesh::new(device, "bridge lines on the terrain", &lines)];
                    self.stood = Some((footing, shape, lines));
                }
                JobPoll::Cancelled | JobPoll::Lost => {}
            }
        }
        let footing = ground.footing(tile);
        if self.stood.as_ref().is_some_and(|(on, ..)| *on == footing) {
            return false;
        }
        let (raised, under) = (Arc::clone(&self.raised), footing.clone());
        self.rising = Some((footing, pool.spawn(0.0, move |_| raised.on(tile, &under))));
        true
    }
}

/// The decks' shadows on the ground, cast toward `-light` (the key light's direction, east, north,
/// up): each deck's outline moved away from the light by its height, as strips of quads.
fn shadow_mesh(device: &wgpu::Device, b: &TileBridges, light: [f64; 3]) -> fill::Mesh<fill::Vertex> {
    let (mut vertices, mut indices) = (Vec::new(), Vec::new());
    if -light[2] > LOW_LIGHT {
        let m = b.metres_per_unit;
        // metres east and north per metre up (no longer than LONGEST), as tile units (v south)
        let (east, north) = (light[0] / -light[2], light[1] / -light[2]);
        let k = (LONGEST / east.hypot(north)).min(1.0);
        let (du, dv) = (east * k / m, -north * k / m);
        let cast = |p: [f32; 3]| {
            let h = f64::from(p[2]).max(0.0);
            fill::Vertex { position: [(f64::from(p[0]) + du * h) as f32, (f64::from(p[1]) + dv * h) as f32, 0.0], color: SHADOW }
        };
        for deck in &b.decks {
            for (i, pair) in deck.iter().enumerate() {
                let base = vertices.len() as u32;
                vertices.extend(pair.map(cast));
                if i > 0 {
                    indices.extend([base - 2, base - 1, base + 1, base - 2, base + 1, base]);
                }
            }
        }
    }
    fill::Mesh::new(device, "bridge shadows", &vertices, &indices)
}

/// The pipelines and style every tile's bridges are drawn with.
pub struct BridgeStructures {
    shadows: Fill,
    shadow_style: fill::Style,
    /// The structures' and the lines'.
    standing: MeshPipeline,
    standing_style: Style,
    standing_lines: wgpu::RenderPipeline,
    /// This frame's key light direction.
    light: [f64; 3],
}

impl BridgeStructures {
    /// The bridges' pipelines, those of their lines made with `shader`.
    pub fn new(init: &Init<'_>, label: &str, shader: &GroundShader) -> Self {
        let device = &init.gpu.device;
        let standing = MeshPipeline::local(init, label, DrawState::NO_CULL);
        let standing_style = standing.style(device, &StyleUniform::new(&Material::DECK_DEFAULT, 1.0, [255; 4]));
        let standing_lines = shader.lines(init, label, DrawState::SURFACE_NO_CULL);
        let shadows = Fill::new(init, label, SQUARE);
        let shadow_style = shadows.style(device, fill::OPAQUE);
        BridgeStructures { shadows, shadow_style, standing, standing_style, standing_lines, light: [0.0, 0.0, -1.0] }
    }

    /// This frame's lights.
    pub fn prepare(&mut self, cx: &PrepareCx<'_>) {
        cx.set_lights(&self.standing);
        self.light = cx.scene.lights.key_direction;
    }

    /// Casts a tile's shadows again if the light has turned since (a hundredth of a radian).
    pub fn shade(&self, device: &wgpu::Device, bridges: Option<&mut TileBridges>) {
        let Some(b) = bridges else { return };
        let light = self.light.map(|c| c as f32);
        let turned = b.shadow.as_ref().is_none_or(|(was, _)| was.iter().zip(light).any(|(a, b)| (a - b).abs() > 0.01));
        if turned {
            b.shadow = Some((light, shadow_mesh(device, b, self.light)));
        }
    }

    /// The shadows of one tile's decks on its ground (with the tile's square marked in the stencil).
    pub fn draw_shadows(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>, slot: FrameSlot, bridges: Option<&TileBridges>) {
        let Some(b) = bridges else { return };
        if cx.pass != Pass::Map || cx.scene.terrain.shown {
            return;
        }
        if let Some((_, shadow)) = &b.shadow {
            self.shadows.draw(pass, cx, slot, &self.shadow_style, shadow);
        }
    }

    /// One tile's bridges over the ground without the 3D terrain (the map pass), their edging and
    /// lines (`lines`) at least `width` wide.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_flat(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>, shader: &GroundShader, slot: FrameSlot, bridges: Option<&TileBridges>, lines: [&LineMesh; 2], width: LineWidth) {
        if let Some(b) = bridges {
            self.draw_raised(pass, cx, shader, slot, &b.shape, lines, width);
        }
    }

    /// One tile's bridges on the 3D terrain (the map pass), their lines at least `width` wide.
    pub fn draw_standing(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>, shader: &GroundShader, slot: FrameSlot, bridges: &StandingBridges, width: LineWidth) {
        if let Some((_, shape, [edges, lines])) = &bridges.stood {
            self.draw_raised(pass, cx, shader, slot, shape, [edges, lines], width);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_raised(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>, shader: &GroundShader, slot: FrameSlot, shape: &Shape, lines: [&LineMesh; 2], width: LineWidth) {
        self.standing.draw_local(pass, cx, slot, &self.standing_style, shape);
        shader.begin(pass, &self.standing_lines, width);
        for mesh in lines {
            shader.draw_lines(pass, cx, slot, mesh);
        }
    }
}
