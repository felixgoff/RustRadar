//! The aircraft's own lights on the realistic map: red, green and white navigation lights, white
//! wingtip strobes, red beacons, landing and taxi lights, drawn as glows (`pipelines::glow`) on
//! each aircraft drawn as a mesh, and the pool of light a low aircraft's landing lights throw on
//! the ground ahead of it (`shaders/lamp_pool.wgsl`, as the street lamps' pools).
//!
//! What lights an aircraft carries, where on its airframe and when they are on and flash is
//! `scene::aircraft_lights` ([`Group::lights`]: worked out once per airframe from its mesh;
//! [`Switches::of`] the motion model's phase): parked aircraft are dark. This part places them on
//! each aircraft as the meshes are placed (its orientation and scale, so a far aircraft drawn
//! bigger than life carries its lights at its wingtips), in a local Mercator frame anchored near
//! the view ([`Anchor`]), and draws them after the airframes, so an airframe in front of a light
//! hides it (the glows test the depth without writing it).
//!
//! **When**: on the realistic basemap only, for meshes at full depth (zoom 9 on: flattened
//! silhouettes further out carry none). The lights are on by day too, faint against it
//! ([`STYLE`]); the pools only as the sky darkens. The strobes and beacons flash on their own
//! clock and ask for frames while it is dark ([`Lights::next_frame_ms`]), no more often than
//! [`FLASH_FRAME_MS`].
//!
//! Instances are rebuilt in each `prepare` from the scene refresh's aircraft and written to the
//! GPU only when they change (so between refreshes nothing is uploaded), into buffers kept and
//! grown by doubling.

use glam::DVec3;
use rustradar_core::geo::Basemap;
use rustradar_scene::aircraft::{AircraftScene, Group, MeshInstance, instance_rotation};
use rustradar_scene::aircraft_lights::{self, Airframe, Kind, Light, Switches};
use rustradar_scene::camera::{lng_lat_to_world, mercator_units_per_meter};

use crate::frame::FrameSlot;
use crate::layers::street_lights::{POOL_SHADER, Pool};
use crate::layers::{DrawCx, Init, Pass, PrepareCx};
use crate::pipelines::glow::{self, Anchor, Glow, GlowStyle, Instance, Params, Sprites};
use crate::pipelines::{Desc, build_blended};
use crate::shaders;

/// How bright the lights are by day and at night: on by day too, faint against it.
pub const STYLE: GlowStyle = GlowStyle { day: 0.3, night: 1.0 };
/// The pools of light on the ground: at night only (and some of the blue hour).
pub const POOL_STYLE: GlowStyle = GlowStyle::NIGHT;
/// The lights ask for frames for their flashes no more often than every this many ms.
pub const FLASH_FRAME_MS: f64 = 33.0;
/// They ask for none while the sky is lighter than this ([`GlowStyle::lit`]): by day the frames
/// that come for other reasons show their faint flashes.
pub const FLASH_FRAMES_FROM_LIT: f64 = 0.3;
/// The anchor moves to the view's centre once it is this far from it, world units (about 20 km at
/// the equator).
pub const ANCHOR_REACH: f64 = 0.25;

/// How a kind of light glows: its colour, radius (metres, at life size), intensity, least and most
/// radius on the screen (CSS pixels), and whom it shows to: `None` all round, or the way along
/// the airframe (`[across, along]`: right and forward) towards which it shows and the cosine under
/// which it is out ([`Instance::split`], black away from it).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glowing {
    pub colour: [u8; 3],
    pub size_m: f64,
    pub intensity: f64,
    pub pixels: [f64; 2],
    pub aimed: Option<([f64; 2], f64)>,
}

/// Each kind of light as a glow.
pub fn glow_of(kind: Kind) -> Glowing {
    let glowing = |colour, size_m, intensity, pixels, aimed| Glowing { colour, size_m, intensity, pixels, aimed };
    match kind {
        Kind::NavRed => glowing([255, 38, 26], 1.8, 1.5, [2.8, 12.0], Some(([-1.0, 0.0], -0.75))),
        Kind::NavGreen => glowing([40, 255, 125], 1.8, 1.4, [2.8, 12.0], Some(([1.0, 0.0], -0.75))),
        Kind::NavWhite => glowing([255, 248, 236], 1.5, 1.1, [2.4, 10.0], Some(([0.0, -1.0], -0.6))),
        Kind::Strobe => glowing([238, 246, 255], 4.5, 3.0, [5.0, 32.0], None),
        Kind::Beacon => glowing([255, 40, 20], 2.4, 2.2, [3.4, 18.0], None),
        Kind::Landing => glowing([255, 244, 214], 7.0, 3.0, [5.5, 40.0], Some(([0.0, 1.0], 0.15))),
        Kind::Taxi => glowing([255, 238, 206], 4.0, 1.8, [3.0, 22.0], Some(([0.0, 1.0], 0.2))),
    }
}

/// The lamp itself of a light aimed ahead (seen from any way, small and dim): its radius
/// (metres), intensity and least and most pixels.
pub const LAMP_CORE: (f64, f64, [f64; 2]) = (1.0, 0.9, [1.8, 6.0]);
/// The pools' colour and strength at full night (the scene's pool strength times this).
pub const POOL_COLOUR: [u8; 3] = [255, 236, 204];
pub const POOL_STRENGTH: f64 = 0.55;

/// An aircraft's frame along the ground: east, north metres of its right and its nose.
fn ground_axes(rotation: &glam::DMat3) -> [[f64; 2]; 2] {
    let flat = |v: DVec3| {
        let l = v.x.hypot(v.y);
        if l > 1e-9 { [v.x / l, v.y / l] } else { [0.0, 1.0] }
    };
    [flat(rotation.x_axis), flat(rotation.y_axis)]
}

/// How many times life size `m` (of `group`) is drawn (1 close in, more where the size floor
/// holds it up).
fn enlarged(group: &Group, m: &MeshInstance) -> f64 {
    if m.size_m > 0.0 { (m.scale[0] * group.divisor() / m.size_m).max(1.0) } else { 1.0 }
}

/// The glows of `light` on the aircraft `m` of `group` (drawn `grow` times life size), placed at
/// `centre` (its local position) with `rotation` (model metres to east, north, up metres) and `k`
/// local units a metre, into `out`.
fn glows(light: &Light, rotation: &glam::DMat3, axes: [[f64; 2]; 2], centre: [f64; 3], k: f64, grow: f64, out: &mut Vec<Instance>) {
    let o = *rotation * DVec3::from_array(light.at);
    let position = [(centre[0] + o.x * k) as f32, (centre[1] - o.y * k) as f32, (centre[2] + o.z) as f32];
    let Glowing { colour, size_m, intensity, pixels: [min, max], aimed } = glow_of(light.kind);
    let mut glow = Instance::new(position, colour, size_m * grow, intensity).pixels(min, max);
    if let Some(([across, along], boundary)) = aimed {
        let [right, nose] = axes;
        let toward = [right[0] * across + nose[0] * along, right[1] * across + nose[1] * along];
        glow = glow.split([0, 0, 0], toward, boundary);
        if matches!(light.kind, Kind::Landing | Kind::Taxi) {
            let (size, intensity, [min, max]) = LAMP_CORE;
            out.push(Instance::new(position, colour, size * grow, intensity).pixels(min, max));
        }
    }
    if let Some(f) = light.flash {
        glow = glow.flashing(f.period_s, f.phase, f.duty);
    }
    out.push(glow);
}

/// The glows and pools of every lit aircraft of `scene` in the frame of `anchor`, into `glows`
/// and `pools` (cleared first); `ground` is the height of the ground under a point; `scratch` is
/// reused for each aircraft's lights.
pub fn build(scene: &AircraftScene, anchor: &Anchor, ground: impl Fn([f64; 2]) -> f64, glows_out: &mut Vec<Instance>, pools: &mut Vec<Pool>, scratch: &mut Vec<Light>) {
    glows_out.clear();
    pools.clear();
    for group in &scene.groups {
        let Some(spots) = &group.lights else { continue };
        let airframe = Airframe::of(group.kind);
        for m in &group.instances {
            let switches = Switches::of(&m.pose);
            if !switches.any() {
                continue;
            }
            scratch.clear();
            aircraft_lights::lights(spots, airframe, switches, m.id, scratch);
            let [lon, lat, h] = m.position;
            let centre = anchor.local([lon, lat], h).map(f64::from);
            let k = mercator_units_per_meter(lat) / Anchor::SCALE;
            let rotation = instance_rotation(m.orientation, m.scale);
            let axes = ground_axes(&rotation);
            let grow = enlarged(group, m);
            for light in scratch.iter() {
                glows(light, &rotation, axes, centre, k, grow, glows_out);
            }
            let height_m = m.pose.alt_ft.max(0.0) * 0.3048;
            if let Some(pool) = aircraft_lights::pool(spots.length * m.scale[1], height_m, switches) {
                let nose = axes[1];
                let under = ground([lon, lat]);
                let at = [centre[0] + nose[0] * pool.ahead_m * k, centre[1] - nose[1] * pool.ahead_m * k];
                let [r, g, b] = POOL_COLOUR;
                pools.push(Pool {
                    position: [at[0] as f32, at[1] as f32, under as f32],
                    radius: (pool.half[1] * k) as f32,
                    along: [(nose[0] * pool.half[0] * k) as f32, (-nose[1] * pool.half[0] * k) as f32],
                    colour: [r, g, b, 255],
                    strength: (POOL_STRENGTH * pool.strength) as f32,
                    radius_m: pool.half[1] as f32,
                });
            }
        }
    }
}

/// The pools' instances on the GPU, the buffer grown by doubling.
struct PoolBuffer {
    buffer: wgpu::Buffer,
    capacity: usize,
    count: u32,
}

impl PoolBuffer {
    fn allocate(device: &wgpu::Device, capacity: usize) -> wgpu::Buffer {
        device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("aircraft lights' pools"),
            size: (capacity * size_of::<Pool>()) as u64,
            usage: wgpu::BufferUsages::VERTEX | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        })
    }

    fn write(&mut self, device: &wgpu::Device, queue: &wgpu::Queue, pools: &[Pool]) {
        if pools.len() > self.capacity {
            self.capacity = pools.len().next_power_of_two();
            self.buffer = Self::allocate(device, self.capacity);
        }
        if !pools.is_empty() {
            queue.write_buffer(&self.buffer, 0, bytemuck::cast_slice(pools));
        }
        self.count = pools.len() as u32;
    }
}

/// The aircraft's lights and their pools.
pub struct Lights {
    glow: Glow,
    sprites: Sprites,
    pool_params: Sprites,
    pool_pipeline: wgpu::RenderPipeline,
    pools: PoolBuffer,
    anchor: Option<Anchor>,
    slot: Option<FrameSlot>,
    /// How dark it is for them this frame ([`GlowStyle::lit`]).
    lit: f64,
    /// This frame's instances, and those on the GPU.
    glows: Vec<Instance>,
    written: Vec<Instance>,
    pool_list: Vec<Pool>,
    pools_written: Vec<Pool>,
    scratch: Vec<Light>,
}

impl Lights {
    /// Drawing its glows with `glow` (the map's one glow pipeline).
    pub fn with_glow(init: &Init<'_>, glow: Glow) -> Self {
        let device = &init.gpu.device;
        let module = shaders::module(device, "aircraft lights' pools", POOL_SHADER);
        let pool_pipeline = build_blended(
            init,
            &Desc {
                label: "aircraft lights' pools",
                module: &module,
                vertex_entry: "vs",
                fragment_entry: "fs",
                buffers: &[Some(Pool::LAYOUT)],
                topology: wgpu::PrimitiveTopology::TriangleStrip,
                state: glow::STATE,
                groups: &[glow.params_layout()],
            },
            glow::color_target(init.color_format),
        );
        Lights {
            sprites: Sprites::new(device, &glow, "aircraft lights"),
            pool_params: Sprites::new(device, &glow, "aircraft lights' pools"),
            glow,
            pool_pipeline,
            pools: PoolBuffer { buffer: PoolBuffer::allocate(device, 16), capacity: 16, count: 0 },
            anchor: None,
            slot: None,
            lit: 0.0,
            glows: Vec::new(),
            written: Vec::new(),
            pool_list: Vec::new(),
            pools_written: Vec::new(),
            scratch: Vec::new(),
        }
    }

    /// Once a frame: the lights of `scene`'s aircraft.
    pub fn prepare(&mut self, cx: &mut PrepareCx<'_>, scene: &AircraftScene) {
        self.slot = None;
        let on = cx.scene.basemap == Basemap::Realistic && scene.frame.depth >= 1.0 && scene.groups.iter().any(|g| g.lights.is_some());
        if !on {
            return;
        }
        // (the anchor near the view, moved when the view has gone far from it: everything is
        // written again then)
        let centre = lng_lat_to_world([cx.view.view.longitude, cx.view.view.latitude]);
        let far = self.anchor.is_none_or(|a| (a.world.x - centre[0]).abs().max((a.world.y - centre[1]).abs()) > ANCHOR_REACH);
        if far {
            self.anchor = Some(Anchor::at([cx.view.view.longitude, cx.view.view.latitude]));
            self.written.clear();
            self.pools_written.clear();
        }
        let Some(anchor) = self.anchor else { return };
        let ground = &cx.scene.stands_on;
        build(scene, &anchor, |p| ground.at(p), &mut self.glows, &mut self.pool_list, &mut self.scratch);
        let (device, queue) = (&cx.gpu.device, &cx.gpu.queue);
        if self.glows != self.written {
            self.sprites.write(device, queue, &self.glows);
            std::mem::swap(&mut self.glows, &mut self.written);
        }
        if self.pool_list != self.pools_written {
            self.pools.write(device, queue, &self.pool_list);
            std::mem::swap(&mut self.pool_list, &mut self.pools_written);
        }
        self.lit = GlowStyle::lit(&cx.look);
        self.sprites.set_params(queue, &Params::new(&cx.look, cx.local_now_ms, &STYLE));
        self.pool_params.set_params(queue, &Params::new(&cx.look, cx.local_now_ms, &POOL_STYLE));
        self.slot = Some(cx.frames.push(&anchor.frame(cx.view)));
    }

    /// The pools, then the lights (map pass only), after the airframes.
    pub fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        let Some(slot) = self.slot else { return };
        if cx.pass != Pass::Map {
            return;
        }
        if self.pools.count > 0 && self.pool_params.gain() > 0.0 {
            pass.set_pipeline(&self.pool_pipeline);
            pass.set_bind_group(glow::PARAMS_GROUP, self.pool_params.params_group(), &[]);
            cx.bind_frame(pass, slot);
            pass.set_vertex_buffer(0, self.pools.buffer.slice(..u64::from(self.pools.count) * size_of::<Pool>() as u64));
            pass.draw(0..glow::QUAD_VERTICES, 0..self.pools.count);
        }
        self.sprites.draw(pass, &self.glow, cx, slot);
    }

    /// When a strobe or beacon next flashes on or off after `now_ms`, while it is dark (none by
    /// day), at most every [`FLASH_FRAME_MS`].
    pub fn next_frame_ms(&self, now_ms: f64) -> Option<f64> {
        self.slot?;
        if self.lit < FLASH_FRAMES_FROM_LIT {
            return None;
        }
        self.sprites.next_frame_ms(now_ms).map(|t| t.max(now_ms + FLASH_FRAME_MS))
    }

    /// How many glows and pools are drawn.
    pub fn counts(&self) -> (u32, u32) {
        if self.slot.is_none() {
            return (0, 0);
        }
        (self.sprites.count(), self.pools.count)
    }

    /// This frame's glows (as written).
    pub fn glows(&self) -> &[Instance] {
        if self.slot.is_none() { &[] } else { &self.written }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use rustradar_core::liveries::DEFAULT_LIVERY;
    use rustradar_core::weather::PRESETS;
    use rustradar_core::model::{LiveFlight, f32_as_js};
    use rustradar_core::motion::aircraft::{Phase, Pose};
    use rustradar_scene::aircraft::{AircraftBuilder, Inputs};
    use rustradar_scene::aircraft_lights::{BEACONS, CYCLE_S, STROBES};
    use rustradar_scene::camera::{ViewState, viewport_for, world_to_lng_lat};

    use super::*;
    use crate::gpu::Gpu;
    use crate::gpu::testing::gpu;
    use crate::headless::{FORMAT, Image, render_with};
    use crate::layers::Layer;
    use crate::layers::aircraft::Aircraft;
    use crate::layers::aircraft::assets::published;
    use crate::pipelines::glow::twin;
    use crate::renderer::{MapRenderer, SceneInput};

    /// 2026-12-20 21:00 UTC: 22:00 in Stockholm.
    const NIGHT: f64 = 1_797_800_400_000.0;
    /// 2026-06-21 10:00 UTC: noon in Stockholm.
    const NOON: f64 = 1_782_036_000_000.0;
    const SIZE: [f64; 2] = [480.0, 320.0];
    const SCALE: f64 = 1.0;
    /// Close over Arlanda, looking north, tilted.
    const VIEW: ViewState = ViewState { longitude: 17.9186, latitude: 59.6519, zoom: 16.0, bearing: 0.0, pitch: 35.0, position: None };

    /// An A320 at the canvas point `xy` (CSS px), `height` metres up, flying `heading`, in `phase`.
    fn scene(view: &ViewState, xy: [f64; 2], height: f64, heading: f64, phase: Phase) -> AircraftScene {
        let viewport = viewport_for(view, SIZE);
        let [lon, lat] = viewport.unproject(xy, 0.0);
        let flight = LiveFlight { id: 7, lat: lat as f32, lon: lon as f32, alt: (height / 0.3048) as i32, track: heading as i32, on_ground: height == 0.0, typecode: "A320".into(), icon: "A320".into(), ..Default::default() };
        let inputs = Inputs { view: *view, size: SIZE, exaggeration: 1.0, show_aircraft: true, labelling: false, selected: None, follow: false, hovered: None };
        let pose = |f: &LiveFlight| Pose { lon: f32_as_js(f.lon), lat: f32_as_js(f.lat), alt_ft: height / 0.3048, heading, track: heading, pitch: 0.0, bank: 0.0, gear: 1.0, phase };
        let scene = AircraftBuilder::new().build(&inputs, published(), &[flight], pose, |_| DEFAULT_LIVERY);
        assert_eq!(scene.mesh_count(), 1);
        scene
    }

    /// The glows and pools of `scene`, anchored at its first aircraft, on flat ground.
    fn built(scene: &AircraftScene) -> (Anchor, Vec<Instance>, Vec<Pool>) {
        let [lon, lat, _] = scene.groups[0].instances[0].position;
        let anchor = Anchor::at([lon, lat]);
        let (mut glows, mut pools) = (Vec::new(), Vec::new());
        build(scene, &anchor, |_| 0.0, &mut glows, &mut pools, &mut Vec::new());
        (anchor, glows, pools)
    }

    /// East and north metres of `p` (a local position) from the anchor.
    fn metres(anchor: &Anchor, p: [f32; 3]) -> [f64; 2] {
        let lat = world_to_lng_lat([anchor.world.x, anchor.world.y])[1];
        let k = mercator_units_per_meter(lat) / Anchor::SCALE;
        [f64::from(p[0]) / k, -f64::from(p[1]) / k]
    }

    /// The glows of `colour` (a kind's, as [`glow_of`] gives it).
    fn of(glows: &[Instance], colour: [u8; 3]) -> Vec<&Instance> {
        glows.iter().filter(|g| g.colour[..3] == colour).collect()
    }

    #[test]
    fn the_glows_flash_as_the_scenes_timing_table() {
        // every strobe and beacon flash, as the glow pipeline runs it (`twin::flash`), is on
        // exactly when the scene's table says, for aircraft on any of their offsets
        for id in [1, 2, 3, 99, 4242] {
            let offset = rustradar_scene::aircraft_lights::phase_of(id);
            for (start, duty) in STROBES.into_iter().chain(BEACONS) {
                let f = rustradar_scene::aircraft_lights::flash(start, duty, offset);
                let glow = Instance::new([0.0; 3], [255; 3], 1.0, 1.0).flashing(f.period_s, f.phase, f.duty);
                assert!((f64::from(glow.flash[0]) - CYCLE_S).abs() < 1e-6, "the cycle divides the clock's hour");
                for i in 0..2400 {
                    let t = 1234.0 + i as f64 * 0.001;
                    let gpu = twin::flash(t, glow.flash.map(f64::from)) > 0.5;
                    let table = rustradar_scene::aircraft_lights::lit(&f, t);
                    // (the two may differ only right at an edge, in f32)
                    let u = (t / CYCLE_S + f.phase).rem_euclid(1.0);
                    let edge = [0.0, 1.0, duty].iter().any(|e| (u - e).abs() < 1e-4);
                    assert!(gpu == table || edge, "id {id} flash at {start}, t {t}: glow {gpu}, table {table}");
                }
            }
        }
    }

    #[test]
    fn a_flying_aircraft_carries_its_lights_at_its_wingtips_tail_and_nose() {
        // heading east: the right wing (green) to the south, the left (red) to the north, the tail
        // light to the west, the landing lights aimed east
        let scene = scene(&VIEW, [240.0, 160.0], 200.0, 90.0, Phase::Approach);
        let (anchor, glows, pools) = built(&scene);
        let spots = scene.groups[0].lights.expect("an A320's lights");
        let half_span = spots.wingtip[0];
        let red = of(&glows, glow_of(Kind::NavRed).colour);
        let green = of(&glows, glow_of(Kind::NavGreen).colour);
        let white = of(&glows, glow_of(Kind::NavWhite).colour);
        assert_eq!((red.len(), green.len(), white.len()), (1, 1, 1));
        let [re, rn] = metres(&anchor, red[0].position);
        let [ge, gn] = metres(&anchor, green[0].position);
        let [we, wn] = metres(&anchor, white[0].position);
        assert!((rn - half_span).abs() < 0.5 && (gn + half_span).abs() < 0.5, "red {rn} north, green {gn}: {half_span} m out");
        assert!((re - ge).abs() < 0.1 && re < 0.0, "both wingtips a little behind the middle: {re} {ge}");
        assert!(we < -15.0 && wn.abs() < 0.1, "the tail light behind: {we} {wn}");
        // at its height (the wingtips by the wing's own height in the model)
        let h = scene.groups[0].instances[0].position[2];
        assert!((f64::from(red[0].position[2]) - h - spots.wingtip[2]).abs() < 0.1);
        // red seen from its left (north), green from its right (south), white from behind
        assert!(red[0].beam[1] > 0.99 && green[0].beam[1] < -0.99 && white[0].beam[0] < -0.99, "{:?} {:?} {:?}", red[0].beam, green[0].beam, white[0].beam);
        // two strobe flashes at each wingtip, two beacons, two landing lights aimed east (each
        // with its lamp) and the taxi light
        let flashing = glows.iter().filter(|g| g.flashes()).count();
        assert_eq!(flashing, 6);
        let landing = of(&glows, glow_of(Kind::Landing).colour);
        assert_eq!(landing.iter().filter(|g| g.beam[3] == glow::BEAM_SPLIT).count(), 2);
        assert!(landing.iter().filter(|g| g.beam[3] == glow::BEAM_SPLIT).all(|g| g.beam[0] > 0.99));
        // 200 m up: too high for a pool on the ground
        assert!(pools.is_empty());
    }

    #[test]
    fn parked_aircraft_are_dark_and_rolling_ones_light_the_ground_ahead() {
        let parked = scene(&VIEW, [240.0, 160.0], 0.0, 0.0, Phase::Parked);
        let (_, glows, pools) = built(&parked);
        assert!(glows.is_empty() && pools.is_empty());
        // rolling north: a pool ahead (north) of it, longer than wide, on the ground
        let rolling = scene(&VIEW, [240.0, 160.0], 0.0, 0.0, Phase::LandingRoll);
        let (anchor, glows, pools) = built(&rolling);
        assert!(glows.len() > 10);
        assert_eq!(pools.len(), 1);
        let p = pools[0];
        let [e, n] = metres(&anchor, p.position);
        assert!(n > 37.0 / 2.0 + 20.0 && e.abs() < 0.5, "ahead: {e} {n}");
        assert_eq!(p.position[2], 0.0);
        let along = metres(&anchor, [p.along[0], p.along[1], 0.0]);
        assert!(along[1] > 30.0 && along[0].abs() < 0.5 && f64::from(p.radius_m) < along[1], "{along:?}");
    }

    /// The aircraft layer, noting how many glows and pools its lights drew.
    struct Only {
        aircraft: Aircraft,
        counts: Rc<Cell<(u32, u32)>>,
    }

    impl Layer for Only {
        fn name(&self) -> &'static str {
            "aircraft lights only"
        }

        fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
            self.aircraft.prepare(cx);
            self.counts.set(self.aircraft.lights().counts());
        }

        fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
            self.aircraft.draw(pass, cx);
        }

        fn pending(&self) -> bool {
            self.aircraft.pending()
        }

        fn next_frame_ms(&self, now_ms: f64) -> Option<f64> {
            self.aircraft.next_frame_ms(now_ms)
        }
    }

    /// The aircraft layer alone over nothing, for `scene` on `basemap` at `now`: the image, the
    /// counts of glows and pools, and when the map asks for its next frame.
    fn shoot_next(gpu: &Gpu, scene: AircraftScene, basemap: Basemap, now: f64) -> (Image, (u32, u32), Option<f64>) {
        let mut renderer = MapRenderer::new(gpu, FORMAT);
        let init = renderer.init(gpu);
        let counts = Rc::new(Cell::new((0, 0)));
        renderer.add_layer(Box::new(Only { aircraft: Aircraft::new(&init), counts: counts.clone() }));
        let mut input = SceneInput::new(VIEW, SIZE, SCALE, basemap);
        input.feed_now_ms = now;
        input.local_now_ms = now;
        input.aircraft.scene = scene;
        input.sky = crate::layers::sky::Input { shown: false, weather: Some(PRESETS.sunny), daylight: true };
        let image = render_with(gpu, &mut renderer, &input, SCALE).expect("rendered");
        (image, counts.get(), renderer.next_frame_ms(now))
    }

    fn shoot(gpu: &Gpu, scene: AircraftScene, basemap: Basemap, now: f64) -> (Image, (u32, u32)) {
        let (image, counts, _) = shoot_next(gpu, scene, basemap, now);
        (image, counts)
    }

    fn save(image: &Image, name: &str) {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/shots");
        std::fs::create_dir_all(&dir).expect("shot folder");
        image.save_png(&dir.join(name)).expect("png");
    }

    /// How many pixels are clearly red and clearly green (`[red, green]`) in the image's left and
    /// right halves.
    fn tints(image: &Image) -> [[f64; 2]; 2] {
        let mut out = [[0.0; 2]; 2];
        let (w, h) = (image.width as usize, image.height as usize);
        for y in 0..h {
            for x in 0..w {
                let p = &image.rgba[(y * w + x) * 4..(y * w + x) * 4 + 3];
                let [r, g, b] = [p[0], p[1], p[2]].map(i32::from);
                let side = usize::from(x >= w / 2);
                if r > g + 50 && r > b + 50 {
                    out[side][0] += 1.0;
                }
                if g > r + 50 && g > b + 30 {
                    out[side][1] += 1.0;
                }
            }
        }
        out
    }

    #[test]
    fn at_night_on_the_realistic_map_an_approaching_aircraft_shows_red_left_and_green_right() {
        let Some(gpu) = gpu() else { return };
        // flying towards the camera (south): its right wing (green) on the screen's left
        let approaching = || scene(&VIEW, [240.0, 170.0], 60.0, 180.0, Phase::Approach);
        let (night, counts, next) = shoot_next(&gpu, approaching(), Basemap::Realistic, NIGHT);
        // its flashes ask for frames at night, not too often
        let next = next.expect("a frame for the next flash");
        assert!((NIGHT + FLASH_FRAME_MS..=NIGHT + CYCLE_S * 1000.0).contains(&next), "{}", next - NIGHT);
        save(&night, "b7-aircraft-lights-night.png");
        assert!(counts.0 > 10, "{counts:?}");
        // (the red beacons on its centreline show on both halves)
        let [left, right] = tints(&night);
        eprintln!("night: left (red, green) {left:?}, right {right:?}");
        assert!(left[1] >= 4.0 && right[0] > left[0] + 4.0, "green left {left:?}, red right {right:?}");
        assert!(right[1] == 0.0, "no green right of the middle: {right:?}");
        // the landing lights glare towards the camera: some pixels near white
        let bright = night.rgba.chunks_exact(4).filter(|p| p[0] > 230 && p[1] > 220 && p[2] > 190).count();
        assert!(bright > 20, "{bright} bright pixels");
        // by day they show, fainter
        let (day, _, next) = shoot_next(&gpu, approaching(), Basemap::Realistic, NOON);
        assert_eq!(next, None, "by day the flashes wake nothing");
        save(&day, "b7-aircraft-lights-day.png");
        let [dl, dr] = tints(&day);
        eprintln!("day: left (red, green) {dl:?}, right {dr:?}");
        assert!(dl[1] + dr[0] < left[1] + right[0], "day {dl:?} {dr:?}");
        // its strobes flash: at a moment one of their flashes is on, more near-white pixels than
        // at one all are off (the landing lights the same in both)
        let white = |image: &Image| image.rgba.chunks_exact(4).filter(|p| p[0] > 200 && p[1] > 200 && p[2] > 200).count();
        let at = |share: f64| {
            let offset = rustradar_scene::aircraft_lights::phase_of(7);
            let base = glow::seconds(NIGHT);
            let want = (share + offset) * CYCLE_S;
            NIGHT + (want - base).rem_euclid(CYCLE_S) * 1000.0
        };
        let (on, _) = shoot(&gpu, approaching(), Basemap::Realistic, at(STROBES[0].0 + 0.5 * STROBES[0].1));
        let (off, _) = shoot(&gpu, approaching(), Basemap::Realistic, at(0.35));
        save(&on, "b7-aircraft-lights-strobe.png");
        eprintln!("strobe on: {} white pixels, off: {}", white(&on), white(&off));
        assert!(white(&on) > white(&off) + 20, "strobe on: {} white pixels, off: {}", white(&on), white(&off));
        // the other maps draw none
        let (_, dark) = shoot(&gpu, approaching(), Basemap::Dark, NIGHT);
        assert_eq!(dark, (0, 0));
    }
}
