//! The realistic map's painted airport surfaces: every paved runway near the view drawn as
//! asphalt or concrete with its ICAO / FAA markings (threshold stripes, designators, centreline,
//! touchdown zone and aiming point, edges, displaced thresholds), X-Plane's painted lines where the
//! airport's bundle has them (`SceneInput::airport_osm`), the taxiways' yellow centrelines and the hold-short bars where they meet a runway's strip. The geometry is
//! `scene::airport_paint`'s (one quad a runway, a quad a taxi segment, a quad a hold-short bar),
//! the painting `shaders/airport_paint.wgsl`'s, all procedural.
//!
//! **When**: on the realistic basemap with its ground shown, from zoom [`MIN_ZOOM`], for what the
//! scene builder hands over ([`Input`]: OurAirports' runways and the loaded OSM taxi lines of the
//! airports in view). Drawn right after the ground, over its OSM runway and taxiway lines (the
//! same height, no depth written: painted in layer order, so no z-fighting), under the buildings,
//! trees and aircraft; on the 3D terrain draped into its covers as the ground is.

use std::sync::Arc;

use rustradar_core::geo::Basemap;
use rustradar_core::model::{AirportFeature, Runway, TaxiLine};
use rustradar_scene::airport_paint::{PaintMesh, PaintVertex, build};
use rustradar_scene::geom::path::LocalMercator;

use super::terrain::cover::DrawnArea;
use super::{DrawCx, Drape, Init, Layer, PrepareCx, note_drawn_area};
use crate::frame::FrameSlot;
use crate::look::LightUniform;
use crate::pipelines::fill::Mesh;
use crate::pipelines::{Desc, build as build_pipeline};
use crate::shaders;
use crate::state::DrawState;

/// `shaders/airport_paint.wgsl`.
pub const SHADER: &str = include_str!("../shaders/airport_paint.wgsl");

/// Painted from this zoom on (markings are a pixel or two wide there).
pub const MIN_ZOOM: f64 = 12.0;

/// What the scene builder hands over (`SceneInput::airport_paint`): the runways and taxi lines of
/// the airports in view. A new `Arc` makes the paint again.
#[derive(Debug, Clone, Default)]
pub struct Input {
    pub runways: Arc<Vec<Runway>>,
    pub taxi_lines: Arc<Vec<TaxiLine>>,
}

const LAYOUT: wgpu::VertexBufferLayout<'static> = wgpu::VertexBufferLayout {
    array_stride: size_of::<PaintVertex>() as u64,
    step_mode: wgpu::VertexStepMode::Vertex,
    attributes: &wgpu::vertex_attr_array![0 => Float32x2, 1 => Float32x2, 2 => Float32x2, 3 => Float32x4, 4 => Uint32x2],
};

/// The runways, lines and airport bundles a mesh was made from.
type Built = (Arc<Vec<Runway>>, Arc<Vec<TaxiLine>>, Arc<Vec<AirportFeature>>);

/// The paint: its pipeline and light, and the mesh of the last input.
pub struct AirportPaint {
    light: LightUniform,
    pipeline: wgpu::RenderPipeline,
    mesh: Mesh<PaintVertex>,
    local: LocalMercator,
    /// The input the mesh was made from.
    built: Option<Built>,
    /// Where it draws into the terrain's covers (while drawn).
    area: Option<DrawnArea>,
    slot: Option<FrameSlot>,
}

impl AirportPaint {
    pub fn new(init: &Init<'_>) -> Self {
        let device = &init.gpu.device;
        let module = shaders::module(device, "airport paint", SHADER);
        let light = LightUniform::new(device);
        let pipeline = build_pipeline(
            init,
            &Desc {
                label: "airport paint",
                module: &module,
                vertex_entry: "vs_paint",
                fragment_entry: "fs_paint",
                buffers: &[Some(LAYOUT)],
                topology: wgpu::PrimitiveTopology::TriangleList,
                state: DrawState::SURFACE_NO_CULL,
                groups: &[light.layout()],
            },
        );
        AirportPaint {
            light,
            pipeline,
            mesh: Mesh::new(device, "airport paint", &[], &[]),
            local: LocalMercator::new(glam::DVec2::ZERO, 1.0),
            built: None,
            area: None,
            slot: None,
        }
    }

    /// Triangles drawn this frame (tests).
    pub fn triangles(&self) -> u32 {
        if self.slot.is_some() { self.mesh.index_count() / 3 } else { 0 }
    }
}

fn area_of(mesh: &PaintMesh) -> Option<DrawnArea> {
    mesh.bounds.and_then(|b| DrawnArea::round(b, 2.0))
}

impl Layer for AirportPaint {
    fn name(&self) -> &'static str {
        "airport-paint"
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
        let scene = cx.scene;
        let input = &scene.airport_paint;
        let features = &scene.airport_osm.features;
        let shown = scene.ground.shown && scene.basemap == Basemap::Realistic && scene.view.zoom >= MIN_ZOOM && !(input.runways.is_empty() && input.taxi_lines.is_empty());
        let fresh = self.built.as_ref().is_some_and(|(r, t, f)| Arc::ptr_eq(r, &input.runways) && Arc::ptr_eq(t, &input.taxi_lines) && Arc::ptr_eq(f, features));
        if shown && !fresh {
            let made = build(&input.runways, &input.taxi_lines, features);
            self.mesh = Mesh::new(&cx.gpu.device, "airport paint", &made.vertices, &made.indices);
            self.local = made.local;
            self.built = Some((input.runways.clone(), input.taxi_lines.clone(), features.clone()));
            // the covers it was in, and those it is in now, are drawn again
            if let Some(was) = self.area.take() {
                note_drawn_area(was);
            }
            self.area = area_of(&made);
            if let Some(now) = self.area {
                note_drawn_area(now);
            }
        }
        if !shown {
            if self.slot.take().is_some()
                && let Some(was) = self.area
            {
                note_drawn_area(was);
            }
            return;
        }
        if self.slot.is_none()
            && fresh
            && let Some(now) = self.area
        {
            note_drawn_area(now);
        }
        self.light.prepare(cx);
        self.slot = Some(cx.frames.push(&cx.view.local(self.local.anchor, self.local.scale, 0.0)));
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        let Some(slot) = self.slot else { return };
        if !cx.pass.draws(self.drape()) || self.mesh.index_count() == 0 {
            return;
        }
        pass.set_pipeline(&self.pipeline);
        self.light.bind(pass);
        cx.bind_frame(pass, slot);
        self.mesh.draw(pass);
    }

    fn drape(&self) -> Drape {
        Drape::Cover
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use rustradar_core::model::{RunwayEnd, TaxiKind};
    use rustradar_core::weather::PRESETS;
    use rustradar_scene::airport_paint::RunwayQuad;
    use rustradar_scene::camera::{ViewState, world_to_lng_lat};

    use super::*;
    use crate::frame::ViewFrame;
    use crate::gpu::testing::gpu;
    use crate::headless::{FORMAT, Image, render_with};
    use crate::io::DirTiles;
    use crate::layers::{earth, ground, sky};
    use crate::renderer::{MapRenderer, SceneInput};

    /// 2026-06-21 10:00 UTC: noon in Stockholm.
    const MIDSUMMER: f64 = 1_782_036_000_000.0;
    const SIZE: [f64; 2] = [1100.0, 720.0];

    fn shots_dir() -> PathBuf {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/shots");
        std::fs::create_dir_all(&dir).expect("the shot folder");
        dir
    }

    fn end(ident: &str, lat: f64, lon: f64, displaced_ft: f64) -> RunwayEnd {
        RunwayEnd { ident: ident.into(), lat, lon, elevation_ft: None, displaced_ft, lights: None }
    }

    /// Arlanda's three runways as OurAirports has them, 01R's threshold displaced 300 m for the
    /// shot's sake.
    fn essa() -> Vec<Runway> {
        let r = |a: RunwayEnd, b: RunwayEnd, ft: f64| Runway { length_ft: Some(ft), width_ft: Some(148.0), surface: "ASP".into(), ends: [a, b], lighted: None };
        vec![
            r(end("01L", 59.637298583984375, 17.91320037841797, 0.0), end("19R", 59.66640090942383, 17.923799514770508, 0.0), 10830.0),
            r(end("01R", 59.626399993896484, 17.950700759887695, 1000.0), end("19L", 59.64849853515625, 17.95870018005371, 0.0), 8201.0),
            r(end("08", 59.65840148925781, 17.936100006103516, 0.0), end("26", 59.66389846801758, 17.97920036315918, 0.0), 8202.0),
        ]
    }

    /// A point `along` metres from 01L's end and `right` of its centreline, `[lon, lat]`.
    fn on_01l(along: f64, right: f64) -> [f64; 2] {
        on(0, along, right)
    }

    /// A point `along` metres from runway `i`'s first end and `right` of its centreline.
    fn on(i: usize, along: f64, right: f64) -> [f64; 2] {
        let q = RunwayQuad::of(&essa()[i]).expect("paved");
        let w = q.ends[0] + q.along * along + q.right * right;
        world_to_lng_lat([w.x, w.y])
    }

    /// Two taxiways into 01L from the east, one along it.
    fn taxi_lines() -> Vec<TaxiLine> {
        let line = |pts: &[(f64, f64)]| TaxiLine { kind: TaxiKind::Taxiway, r#ref: None, points: pts.iter().map(|&(a, r)| on_01l(a, r)).collect() };
        vec![line(&[(150.0, 0.0), (150.0, 120.0), (300.0, 180.0)]), line(&[(300.0, 180.0), (1500.0, 180.0), (1650.0, 0.0)]), line(&[(900.0, 180.0), (950.0, 0.0)])]
    }

    fn scene(view: ViewState, painted: bool) -> SceneInput {
        let mut scene = SceneInput::new(view, SIZE, 1.0, Basemap::Realistic);
        scene.local_now_ms = MIDSUMMER;
        scene.feed_now_ms = MIDSUMMER;
        scene.earth = earth::Input::SHOWN;
        scene.sky = sky::Input { shown: true, weather: Some(PRESETS.sunny), daylight: true };
        scene.ground = ground::Input::SHOWN;
        if painted {
            scene.airport_paint = Input { runways: Arc::new(essa()), taxi_lines: Arc::new(taxi_lines()) };
        }
        scene
    }

    fn shot(view: ViewState, painted: bool, name: &str) -> Option<Image> {
        let gpu = gpu()?;
        let mut renderer = MapRenderer::new(&gpu, FORMAT);
        renderer.set_tiles(Arc::new(DirTiles::fixtures()), None);
        let image = render_with(&gpu, &mut renderer, &scene(view, painted), 1.0).expect("rendered");
        image.save_png(&shots_dir().join(name)).expect("png");
        Some(image)
    }

    fn luma(image: &Image, [x, y]: [f64; 2]) -> f64 {
        let p = image.pixel(x as u32, y as u32);
        0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2])
    }

    /// From straight above 01L's threshold: white threshold stripes alternate with the asphalt
    /// across it, the centreline is dashed along it, and none of it is there unpainted.
    #[test]
    fn essa_01l_has_threshold_stripes_and_a_dashed_centreline() {
        let [lon, lat] = on_01l(200.0, 0.0);
        let view = ViewState { latitude: lat, longitude: lon, zoom: 16.0, pitch: 0.0, bearing: 10.4, position: None };
        let Some(before) = shot(view, false, "airport-paint-essa-before.png") else { return };
        let after = shot(view, true, "airport-paint-essa.png").expect("a GPU");
        let frame = ViewFrame::new(&view, SIZE, 1.0, 0.0);
        let px = |p: [f64; 2]| {
            let xy = frame.viewport.project([p[0], p[1], 0.0]);
            [xy[0], xy[1]]
        };
        // across the stripes, 21 m in: runs of white and of asphalt
        let across: Vec<f64> = (-200..=200).map(|i| luma(&after, px(on_01l(21.0, f64::from(i) * 0.1)))).collect();
        let white = across.iter().filter(|l| **l > 170.0).count();
        let dark = across.iter().filter(|l| **l < 120.0).count();
        let edges = across.windows(2).filter(|w| (w[0] > 140.0) != (w[1] > 140.0)).count();
        assert!(white > 100 && dark > 100, "white {white}, dark {dark}: {across:?}");
        assert!(edges >= 2 * 10, "{edges} edges across the stripes");
        // along the centreline from 150 m to 400 m: dashes, about 30 m in every 50
        let along: Vec<f64> = (0..250).map(|i| luma(&after, px(on_01l(150.0 + f64::from(i), 0.0)))).collect();
        let lit = along.iter().filter(|l| **l > 140.0).count() as f64 / along.len() as f64;
        let dashes = along.windows(2).filter(|w| w[0] <= 140.0 && w[1] > 140.0).count();
        assert!((0.4..0.8).contains(&lit), "{lit} of the centreline white");
        assert!((4..=6).contains(&dashes), "{dashes} dashes in 250 m");
        // unpainted, the threshold is plain
        let plain: Vec<f64> = (-200..=200).map(|i| luma(&before, px(on_01l(21.0, f64::from(i) * 0.1)))).collect();
        assert!(plain.windows(2).filter(|w| (w[0] > 120.0) != (w[1] > 120.0)).count() < 4, "{plain:?}");
    }

    /// Shots to look at: the designator close up, Arlanda pitched (V4), the displaced threshold
    /// and a taxiway's hold-short bars.
    #[test]
    fn essa_shots() {
        let [lon, lat] = on_01l(90.0, 0.0);
        let close = ViewState { latitude: lat, longitude: lon, zoom: 18.0, pitch: 0.0, bearing: 10.4, position: None };
        let Some(_) = shot(close, true, "airport-paint-essa-designator.png") else { return };
        let v4 = ViewState { latitude: 59.6519, longitude: 17.9186, zoom: 13.5, pitch: 45.0, bearing: 30.0, position: None };
        shot(v4, false, "airport-paint-essa-v4-before.png");
        shot(v4, true, "airport-paint-essa-v4.png");
        let [lon, lat] = on_01l(250.0, 0.0);
        let oblique = ViewState { latitude: lat, longitude: lon, zoom: 15.8, pitch: 60.0, bearing: 25.0, position: None };
        shot(oblique, true, "airport-paint-essa-oblique.png");
        let [lon, lat] = on(1, 250.0, 0.0);
        let displaced = ViewState { latitude: lat, longitude: lon, zoom: 16.8, pitch: 50.0, bearing: 10.4, position: None };
        shot(displaced, true, "airport-paint-essa-displaced.png");
        let [lon, lat] = on_01l(1630.0, 60.0);
        let hold = ViewState { latitude: lat, longitude: lon, zoom: 18.5, pitch: 0.0, bearing: 10.4, position: None };
        shot(hold, true, "airport-paint-essa-hold.png");
    }
}
