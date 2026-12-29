//! The bridges' structures on the realistic map's flat ground (`rustradar_scene::bridges`): each
//! tile's slabs, parapets and piers as one lit mesh in the tile's frame, drawn with the mesh
//! pipeline's local entry after the ground of all tiles and before its raised deck surfaces, depth
//! written so what passes under a deck is hidden by it, and unclipped (the stencil's square lies at
//! sea level, and would cut a deck short of the tile's edge; in two tiles a bridge is the same); and
//! each deck's shadow on the ground, cast away from the key light (the same light that
//! shades the structures) and worked out again on the CPU only when that light turns.
//!
//! On the 3D terrain the near tiles' bridges ([`StandingBridges`]) stand in the map pass, with no
//! shadow: their structures and painted lines on decks that are straight from where each bridge starts
//! to where it ends (`rustradar_scene::bridges::Spans`), worked out once for each tile and again when
//! the ground they stand on or the rest of a bridge in the tile beside comes ([`Near`]). The far ones'
//! lines are draped into the covers with the ground, and so are the roads under the near ones' ends.

use std::cell::RefCell;
use std::collections::HashSet;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use rustradar_scene::bridges::{self, Bridges, Structures};
use rustradar_scene::geom::path::LocalMercator;
use rustradar_scene::hillshade::terrain_surface;
use rustradar_scene::sgl_bridges;
use rustradar_scene::terrain::heights::{HeightGrid, Heights};

use crate::frame::FrameSlot;
use super::city::SQUARE;
use super::{GroundShader, LineMesh, LineWidth, Lines};
use crate::jobs::{Job, JobPoll, Pool};
use crate::layers::terrain::ground::Ground;
use crate::layers::{DrawCx, Init, Pass, PrepareCx, TileIndex, note_drawn_changes};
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

/// What the tiles whose bridges stand on the 3D terrain share, so that a bridge in two of them is the
/// same in both: its rest is in the tile beside, and one of its ends may stand on ground that is out of
/// view by now.
#[derive(Default)]
struct Near {
    /// The ground as last drawn, as of `version`: where none is drawn now what was before, for as long as
    /// something holds it (a tile's bridges hold what they stand on).
    grids: Vec<(TileIndex, Weak<HeightGrid>)>,
    version: u64,
    /// The tiles' bridges as they came, numbered, each with the tile its spans are of.
    bridges: Vec<(u64, TileIndex, Weak<Bridges>)>,
    came: u64,
}

thread_local! {
    /// The one of the map this thread draws, for as long as a tile's bridges hold it.
    static NEAR: RefCell<Weak<Mutex<Near>>> = const { RefCell::new(Weak::new()) };
}

impl Near {
    /// This thread's, with these `bridges` of the tile `over` too.
    fn with(over: TileIndex, bridges: &Arc<Bridges>) -> Arc<Mutex<Near>> {
        let near = NEAR.with_borrow_mut(|held| {
            held.upgrade().unwrap_or_else(|| {
                let near = Arc::default();
                *held = Arc::downgrade(&near);
                near
            })
        });
        let mut n = Near::lock(&near);
        let number = n.came;
        n.bridges.push((number, over, Arc::downgrade(bridges)));
        n.came += 1;
        drop(n);
        near
    }

    fn lock(near: &Mutex<Near>) -> MutexGuard<'_, Near> {
        near.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes in the ground drawn now, over what was drawn there before.
    fn take_in(&mut self, ground: &Ground) {
        if self.version == ground.version() {
            return;
        }
        self.version = ground.version();
        self.bridges.retain(|b| b.2.strong_count() > 0);
        let Some(now) = ground.heights() else { return };
        self.grids.retain(|(t, grid)| grid.strong_count() > 0 && !now.tiles().any(|n| n.contains(*t)));
        self.grids.extend(now.grids().map(|(t, grid)| (t, Arc::downgrade(grid))));
    }
}

/// What a tile's bridges stand on.
struct Stood {
    /// The terrain's tiles over the places the ground was read at, down to its deepest, and the ground
    /// known there.
    under: HashSet<TileIndex>,
    grids: Vec<(TileIndex, Arc<HeightGrid>)>,
    /// The other tiles' bridges that theirs go on in, kept for the tiles that come after them.
    _rest: Vec<Arc<Bridges>>,
    /// The tiles in which one goes on that was not there, and how many had come by then ([`Near`]).
    missing: Vec<TileIndex>,
    of: u64,
}

impl Stood {
    /// Whether they stand right with the ground and the bridges there are now.
    fn is_right(&self, near: &Near) -> bool {
        let known = |grid: &Weak<HeightGrid>| self.grids.iter().any(|(_, g)| std::ptr::eq(Arc::as_ptr(g), grid.as_ptr()));
        let mut grids = near.grids.iter().filter(|(t, grid)| self.under.contains(t) && grid.strong_count() > 0);
        !near.bridges.iter().any(|(number, over, _)| *number >= self.of && self.missing.contains(over))
            && grids.clone().count() == self.grids.len()
            && grids.all(|(_, grid)| known(grid))
    }
}

/// A tile's bridges on the 3D terrain.
pub struct StandingBridges {
    bridges: Arc<Bridges>,
    /// What they share with the other tiles', once they have been drawn.
    near: Option<Arc<Mutex<Near>>>,
    /// The ground and the count of tiles they were last found to stand right with ([`Near`]).
    right: Option<(u64, u64)>,
    stood: Option<Stood>,
    drawn: Option<Drawn>,
    /// The roads on the ground under their ends, the edging and the lines (`Bridges::feet`), as `drawn` has them.
    feet: Painted,
    /// Being worked out by a worker.
    rising: Option<Job<(Stood, Drawn, Painted)>>,
}

/// Bridges standing on the terrain, on the GPU: their structures, their edging and their lines, and those of the
/// roads under their ends.
type Drawn = (Shape, [LineMesh; 2], [LineMesh; 2]);
/// The same as a worker makes them, and what they stand on.
type Made = (Stood, Structures, [Painted; 2]);
/// Lines' edging and themselves.
type Painted = [Vec<PathSegment>; 2];

impl StandingBridges {
    /// The bridges of a tile, their edging and their lines, `None` for a tile without.
    pub fn new(structures: &Structures, edges: &[PathSegment], lines: &[PathSegment]) -> Option<Self> {
        (!edges.is_empty() || !lines.is_empty()).then(|| {
            let bridges = Arc::new(structures.standing.clone());
            StandingBridges { bridges, near: None, right: None, stood: None, drawn: None, feet: Default::default(), rising: None }
        })
    }

    /// Works them out again on `pool` where the ground under them came or changed, or the rest of a
    /// bridge did (and hands them to the GPU there); they stand as they stood until that is in. Where no
    /// ground is drawn any more it is the last known. Whether some is to come. The terrain's covers are drawn
    /// again where the roads under them changed.
    pub fn stand(&mut self, device: &wgpu::Device, pool: &Pool, tile: TileIndex, ground: &Ground) -> bool {
        if let Some(mut job) = self.rising.take() {
            match job.poll() {
                JobPoll::Pending => {
                    self.rising = Some(job);
                    return true;
                }
                JobPoll::Done((stood, drawn, feet)) => {
                    (self.stood, self.drawn) = (Some(stood), Some(drawn));
                    if self.feet != feet {
                        note_drawn_changes([tile]);
                        self.feet = feet;
                    }
                }
                JobPoll::Cancelled | JobPoll::Lost => {}
            }
        }
        let Some(work_out) = self.due(tile, ground) else { return false };
        let device = device.clone();
        self.rising = Some(pool.spawn(0.0, move |_| {
            let (stood, structures, [lines, feet]) = work_out();
            let shape = Shape::new(&device, "bridge structures on the terrain", bytemuck::cast_slice(&structures.vertices), Some(&structures.indices));
            let [lines, under] = [&lines, &feet].map(|l| l.each_ref().map(|l| LineMesh::new(&device, "bridge lines on the terrain", l)));
            (stood, (shape, lines, under), feet)
        }));
        true
    }

    /// The roads on the ground under their ends, for the terrain's covers: their edging and themselves.
    pub fn feet(&self) -> Option<&[LineMesh; 2]> {
        self.drawn.as_ref().map(|d| &d.2)
    }

    /// What works them out for the `ground` drawn now, `None` where they stand right.
    fn due(&mut self, tile: TileIndex, ground: &Ground) -> Option<impl FnOnce() -> Made + Send + use<>> {
        let index = |t: TileIndex| bridges::TileIndex { x: t.x, y: t.y, z: t.z };
        // (a zoom 16 tile's are out of the zoom 14 tile over it)
        let over = sgl_bridges::parent(index(tile));
        let over = TileIndex::new(over.x, over.y, over.z);
        let mut near = Near::lock(self.near.get_or_insert_with(|| Near::with(over, &self.bridges)));
        near.take_in(ground);
        let now = Some((near.version, near.came));
        if self.right != now && self.stood.as_ref().is_some_and(|s| s.is_right(&near)) {
            self.right = now;
        }
        if self.right == now {
            return None;
        }
        let mut grids: Vec<_> = near.grids.iter().filter_map(|(t, grid)| Some((*t, grid.upgrade()?))).collect();
        let beside: Vec<_> = near.bridges.iter().filter(|(_, t, _)| t.z == over.z && *t != over).filter_map(|(_, t, b)| Some((*t, b.upgrade()?))).collect();
        let (bridges, of) = (Arc::clone(&self.bridges), near.came);
        Some(move || {
            let (heights, deepest) = (Heights::new(grids.iter().cloned()), terrain_surface(&[]).max_zoom);
            let under = RefCell::new(HashSet::new());
            let ground = |tile: TileIndex, place: [f64; 2]| {
                let world = LocalMercator::tile(tile).to_world(place).to_array();
                let [u, v] = LocalMercator::tile(TileIndex::ROOT).from_world(world.into()).map(|c| (c * f64::from(1u32 << deepest)).floor() as u32);
                let mut over = Some(TileIndex::new(u, v, deepest));
                while let Some(t) = over.filter(|t| under.borrow_mut().insert(*t)) {
                    over = t.parent();
                }
                // (sea level until some of the terrain is in, else not known)
                heights.at_world(world).unwrap_or(if heights.is_empty() { 0.0 } else { f64::NAN })
            };
            let spans: Vec<_> = beside.iter().map(|(t, b)| (index(*t), &b.spans)).collect();
            let (whole, used, lost) = bridges.spans.whole(index(over), &spans);
            let decks = whole.on(|p| ground(over, p));
            let (mut structures, lines) = bridges.on(tile, &decks, &|p| ground(tile, p));
            let feet = bridges.feet(tile, &decks, &|p| ground(tile, p));
            if heights.is_empty() {
                // (without any terrain the ground hides nothing of them that is under it)
                structures.vertices.iter_mut().for_each(|v| v.position[2] = v.position[2].max(-bridges::UNDER_PAINT_M as f32));
            }
            let under = under.into_inner();
            grids.retain(|(t, _)| under.contains(t));
            let at = |c: f64, of: u32| (f64::from(of) + c).floor() as u32;
            let missing = lost.iter().map(|p| TileIndex::new(at(p[0], over.x), at(p[1], over.y), over.z)).collect();
            let rest = used.iter().map(|&i| Arc::clone(&beside[i].1)).collect();
            (Stood { under, grids, _rest: rest, missing, of }, structures, [lines, feet])
        })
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
    standing_lines: Lines,
    /// This frame's key light direction.
    light: [f64; 3],
}

impl BridgeStructures {
    /// The bridges' pipelines, those of their lines made with `shader`.
    pub fn new(init: &Init<'_>, label: &str, shader: &GroundShader) -> Self {
        let device = &init.gpu.device;
        let standing = MeshPipeline::local(init, label, DrawState::NO_CULL);
        let standing_style = standing.style(device, &StyleUniform::new(&Material::DECK_DEFAULT, 1.0, [255; 4]));
        let standing_lines = shader.edged_lines(init, label, DrawState::SURFACE_NO_CULL);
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
    pub fn draw_flat(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>, shader: &GroundShader, at: (FrameSlot, TileIndex), bridges: Option<&TileBridges>, lines: [&LineMesh; 2], width: LineWidth) {
        if let Some(b) = bridges {
            self.draw_raised(pass, cx, shader, at, &b.shape, lines, width);
        }
    }

    /// One tile's bridges on the 3D terrain (the map pass), their lines at least `width` wide.
    pub fn draw_standing(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>, shader: &GroundShader, at: (FrameSlot, TileIndex), bridges: &StandingBridges, width: LineWidth) {
        if let Some((shape, [edges, lines], _)) = &bridges.drawn {
            self.draw_raised(pass, cx, shader, at, shape, [edges, lines], width);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_raised(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>, shader: &GroundShader, at: (FrameSlot, TileIndex), shape: &Shape, lines: [&LineMesh; 2], width: LineWidth) {
        self.standing.draw_local(pass, cx, at.0, &self.standing_style, shape);
        shader.draw_edged(pass, cx, &self.standing_lines, at, lines, width);
    }
}

#[cfg(test)]
mod tests {
    use rustradar_scene::bridges::{BridgeLine, Spans, metres_per_unit};
    use rustradar_scene::terrain::heights::GRID_SIDE;

    use super::*;
    use crate::io::fixture_tiles_dir;
    use crate::jobs::Cancel;
    use crate::layers::ground::city;
    use crate::layers::terrain::mesh;

    /// The lines of a tile's bridges worked out for a ground (once is enough), `None` where they stood
    /// right on it.
    fn settle(b: &mut StandingBridges, tile: TileIndex, ground: &Ground) -> Option<Vec<PathSegment>> {
        let (stood, _, [[_, lines], _]) = b.due(tile, ground)?();
        b.stood = Some(stood);
        assert!(b.due(tile, ground).is_none(), "{} is not settled", tile.id());
        Some(lines)
    }

    /// The fixtures' bridges round Zermatt, on the terrain there as it is drawn: none hangs down between
    /// its ends (the 29 m long one of 14/8546/5824 did by 14 m, 28 m on the terrain's own pixels).
    #[test]
    fn the_bridges_round_zermatt_do_not_sag() {
        let options = mesh::loader_options(&terrain_surface(&[]));
        let tiles = [[8545, 5824], [8546, 5824], [8545, 5825], [8546, 5825]].map(|[x, y]| TileIndex::new(x, y, 14));
        let held = |t: TileIndex, source: &str, ext: &str| std::fs::read(fixture_tiles_dir().join(format!("{source}/14/{}/{}.{ext}", t.x, t.y))).expect("a fixture");
        let terrain = tiles.map(|t| (t, mesh::decode(t, &held(t, "mapterhorn", "webp"), &Cancel::default(), &options).expect("decoded").expect("a mesh").heights));
        let ground = Ground::new(Heights::new(terrain));
        let mut lengths = Vec::new();
        for t in tiles {
            let decoded = city::decode(t, &held(t, "openfreemap", "pbf"), &Cancel::default()).expect("decoded").expect("some ground").0;
            for line in &decoded.structures.standing.lines {
                // (each alone, so that the segments drawn are its own, in a row)
                let one = Structures { standing: Bridges { lines: vec![line.clone()], ..decoded.structures.standing.clone() }, ..Structures::default() };
                let mut bridges = StandingBridges::new(&one, &decoded.bridge_edges, &decoded.bridge_lines).expect("a bridge");
                let drawn = settle(&mut bridges, t, &ground).expect("worked out");
                let Some((from, to)) = drawn.first().zip(drawn.last()).map(|(a, b)| (a.start[2], b.end[2])) else { continue };
                let mut along = vec![0.0];
                for s in &drawn {
                    along.push(along[along.len() - 1] + (s.end[0] - s.start[0]).hypot(s.end[1] - s.start[1]));
                }
                let long = along[along.len() - 1];
                let sag = drawn.iter().zip(&along).map(|(s, d)| from + (to - from) * d / long - s.start[2]).fold(0.0, f32::max);
                assert!(sag < 0.01, "{}: {sag} m from {from} to {to}", t.id());
                lengths.push(f64::from(long) * metres_per_unit(bridges::TileIndex { x: t.x, y: t.y, z: t.z }));
            }
        }
        assert!(lengths.len() > 15 && lengths.iter().any(|l| (28.0..29.0).contains(l)), "{lengths:?}");
    }

    /// Before any terrain is in, or where there is none, the ground is flat and hides nothing: no more of a bridge
    /// is under it than of the flat map's (the slab's top, a hair under the paint). On the terrain its feet are.
    #[test]
    fn nothing_of_a_bridge_shows_under_the_ground_without_terrain() {
        let t = TileIndex::new(8546, 5824, 14);
        let bytes = std::fs::read(fixture_tiles_dir().join(format!("openfreemap/14/{}/{}.pbf", t.x, t.y))).expect("a fixture");
        let decoded = city::decode(t, &bytes, &Cancel::default()).expect("decoded").expect("some ground").0;
        let deepest = |ground: &Ground| {
            let mut bridges = StandingBridges::new(&decoded.structures, &decoded.bridge_edges, &decoded.bridge_lines).expect("a bridge");
            let (_, structures, _) = bridges.due(t, ground).expect("to be worked out")();
            structures.vertices.iter().map(|v| v.position[2]).fold(f32::INFINITY, f32::min)
        };
        let flat = decoded.structures.vertices.iter().map(|v| v.position[2]).fold(f32::INFINITY, f32::min);
        assert_eq!(deepest(&Ground::default()), flat);
        let level = Ground::new(Heights::new([(t, Arc::new(HeightGrid::from_fn(GRID_SIDE, |_, _| 0.0)))]));
        assert!(deepest(&level) < -0.5);
    }

    /// A road bridge over the edge between two tiles, from 100 m up to 130 m over a valley: the same in
    /// both, whichever comes first, also where the ground at its far end is not drawn any more, and again
    /// when that comes finer.
    #[test]
    fn a_bridge_in_two_tiles_is_the_same_in_both() {
        let (west, east) = (TileIndex::new(8544, 5824, 14), TileIndex::new(8545, 5824, 14));
        let m = metres_per_unit(bridges::TileIndex { x: west.x, y: west.y, z: west.z });
        // (the tiles' lines end 64 of 4096 past their edge)
        let past = 1.0 + 64.0 / 4096.0;
        let tile = |from: f64, to: f64, road: [f64; 2]| {
            let line = [[from, 0.5], [to, 0.5]];
            let spans = Spans::new(&[(&line, 6.0)], &[&road.map(|u| [u, 0.5])], m, |p| !(0.0..=1.0).contains(&p[0]));
            let points = (0..=20).map(|k| f64::from(k) / 20.0 * (to - from)).map(|d| ([from + d, 0.5], Some((0, d * m)))).collect();
            let lines = vec![BridgeLine { points, paints: [([90, 90, 90, 0], 9.0), ([60, 60, 60, 0], 8.0)], width: 9.0, rail: false }];
            let bridges = Arc::new(Bridges { spans, lines });
            StandingBridges { bridges, near: None, right: None, stood: None, drawn: None, feet: Default::default(), rising: None }
        };
        let grid = |metres: fn(f64) -> f64| Arc::new(HeightGrid::from_fn(GRID_SIDE, move |u, _| metres(u)));
        let (banks, far) = (grid(|u| if u < 0.9 { 100.0 } else { 50.0 }), grid(|u| if u > 0.1 { 130.0 } else { 50.0 }));
        let ground = |tiles: &[(TileIndex, &Arc<HeightGrid>)]| Ground::new(Heights::new(tiles.iter().map(|&(t, g)| (t, Arc::clone(g)))));
        // how high the road is drawn at a place (tile units east), to a centimetre
        let at = |lines: &[PathSegment], u: f32| {
            let s = lines.iter().find(|s| s.start[0] <= u && u <= s.end[0]).expect("a road there");
            (f64::from(s.start[2] + (s.end[2] - s.start[2]) * (u - s.start[0]) / (s.end[0] - s.start[0])) * 100.0).round() / 100.0
        };
        let whole = ground(&[(west, &banks), (east, &far)]);
        // alone the first is level: its other end is not known
        let mut a = tile(0.9, past, [0.8, 0.9]);
        assert_eq!(at(&settle(&mut a, west, &whole).expect("worked out"), 1.0), 100.0);
        let mut b = tile(1.0 - past, 0.1, [0.1, 0.2]);
        assert_eq!(at(&settle(&mut b, east, &whole).expect("worked out"), 0.0), 115.0);
        assert_eq!(at(&settle(&mut a, west, &whole).expect("again, with its rest"), 1.0), 115.0);
        // the eastern tile goes out of view, and comes again from the cache or anew
        let half = ground(&[(west, &banks)]);
        assert!(settle(&mut a, west, &half).is_none() && settle(&mut b, east, &half).is_none(), "they stand as they stood");
        drop(b);
        let mut b = tile(1.0 - past, 0.1, [0.1, 0.2]);
        assert_eq!(at(&settle(&mut b, east, &half).expect("worked out"), 0.0), 115.0);
        assert!(settle(&mut a, west, &half).is_none() && settle(&mut a, west, &Ground::default()).is_none());
        // finer ground under its end there
        let finer = grid(|_| 134.0);
        let whole = ground(&[(west, &banks), (TileIndex::new(2 * east.x, 2 * east.y, 15), &finer), (TileIndex::new(2 * east.x, 2 * east.y + 1, 15), &finer)]);
        assert_eq!([(&mut a, west, 1.0), (&mut b, east, 0.0)].map(|(tile, t, edge)| at(&settle(tile, t, &whole).expect("again"), edge)), [117.0; 2]);
    }
}
