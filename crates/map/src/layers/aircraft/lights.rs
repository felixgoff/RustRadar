//! The aircraft's own lights on the realistic map: red, green and white navigation lights, white
//! wingtip strobes, red beacons, landing and taxi lights, drawn as glows (`pipelines::glow`) on
//! each aircraft drawn as a mesh or a silhouette, and the light a low aircraft's landing lights
//! throw on the ground ahead of it, as a fan of pools (`shaders/lamp_pool.wgsl`, as the street
//! lamps' pools).
//!
//! What lights an aircraft carries, where on its airframe and when they are on and flash is
//! `scene::aircraft_lights` ([`Group::lights`], [`Icon::lights`]: worked out once per airframe from
//! its mesh; [`Switches::of`] the motion model's phase): parked aircraft are dark. This part
//! places them on each aircraft as the meshes are placed (its orientation and scale, so a far
//! aircraft drawn bigger than life carries its lights at its wingtips), in a local Mercator frame
//! anchored near the view ([`Anchor`]), and draws them after the airframes, so an airframe in
//! front of a light hides it (the glows test the depth without writing it).
//!
//! - **Which way**: the navigation lights show over their sectors ([`glow_of`]: red from the nose
//!   round the left side, green round the right, white about the tail), the landing lights glare
//!   at whoever they are aimed at, a wide dim glow round a narrow bright one ([`LANDING_GLARE`]).
//! - **Silhouettes**: a flat view's silhouettes ([`AircraftScene::icons`]) carry them too, at their
//!   drawn size and seen from above: those that show over a silhouette, all round ([`icon_glows`]),
//!   drawn over the silhouettes.
//! - **Pools**: on the ground, or aloft only over a runway's strip ([`aircraft_lights::over_runway`]:
//!   the ground under an approach may be water, which shows no pool).
//! - **When**: on the realistic basemap only, coming in as the meshes take their full depth (from
//!   about zoom 8, fully by zoom 9: [`fade`]). The lights are on by day too, faint against it
//!   ([`STYLE`]); the pools only as the sky darkens. The strobes and beacons flash on their own
//!   clock and ask for frames while it is dark and one flashes in the view
//!   ([`Lights::next_frame_ms`]), no more often than [`FLASH_FRAME_MS`].
//!
//! Instances are rebuilt in each `prepare` from the scene refresh's aircraft and written to the
//! GPU only when they change (so between refreshes nothing is uploaded), into buffers kept and
//! grown by doubling.

use std::sync::Arc;

use glam::{DVec2, DVec3};
use rustradar_core::geo::Basemap;
use rustradar_core::model::Runway;
use rustradar_core::num::clamp01;
use rustradar_scene::aircraft::{AircraftScene, Frame, Group, ICON_FILL, Icon, MeshInstance, instance_rotation};
use rustradar_scene::aircraft_lights::{self, Airframe, Kind, Light, Switches};
use rustradar_scene::airport_paint::RunwayQuad;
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
/// The lights ask for frames for their flashes no more often than every this many ms (the scene's
/// own pace close in: a strobe's 54 ms flash still lands on a frame).
pub const FLASH_FRAME_MS: f64 = 50.0;
/// They ask for none while the sky is lighter than this ([`GlowStyle::lit`]): by day the frames
/// that come for other reasons show their faint flashes.
pub const FLASH_FRAMES_FROM_LIT: f64 = 0.3;
/// ...nor for aircraft further than this outside the view, degrees.
pub const FLASH_VIEW_MARGIN: f64 = 0.01;
/// The anchor moves to the view's centre once it is this far from it, world units (about 20 km at
/// the equator).
pub const ANCHOR_REACH: f64 = 0.25;
/// The lights come in over this much of the meshes' depth (`scene::aircraft::depth_at`, here
/// unrounded): none on the flattened silhouettes far out, all from full depth ([`fade`]).
pub const FADE_DEPTH: [f64; 2] = [0.7, 1.0];

/// How a kind of light glows: its colour, radius (metres, at life size), intensity, least and most
/// radius on the screen (CSS pixels), and whom it shows to: `None` all round, or the way along
/// the airframe (`[across, along]`: right and forward) towards which it shows and the cosine under
/// which it is out ([`Instance::split`], black away from it; the cosine is of the angle between
/// that way and the way to the camera, so 0 from straight above).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Glowing {
    pub colour: [u8; 3],
    pub size_m: f64,
    pub intensity: f64,
    pub pixels: [f64; 2],
    pub aimed: Option<([f64; 2], f64)>,
}

/// The green navigation light's aim (`[across, along]`): 65° right of the nose (the red's
/// mirrored)...
pub const NAV_AIM: [f64; 2] = [0.906_308, 0.422_618];
/// ...out where the cosine to its aim is under this: its sector the real one's, from the nose to
/// 110° round its own side, give or take some 20° (a cosine about its aim cannot hold the real
/// sector's shape: this one reaches a little past the nose and short of 110° at the horizon), and
/// most of it from straight above (the cosine 0); none from behind nor from the other side.
pub const NAV_SIDE_COS: f64 = -0.05;
/// The white tail light: out where the cosine to straight behind is under this (about 75° either
/// side of the tail; none from abeam).
pub const NAV_TAIL_COS: f64 = 0.15;

/// Each kind of light as a glow.
pub fn glow_of(kind: Kind) -> Glowing {
    let glowing = |colour, size_m, intensity, pixels, aimed| Glowing { colour, size_m, intensity, pixels, aimed };
    let [across, along] = NAV_AIM;
    match kind {
        Kind::NavRed => glowing([255, 38, 26], 1.8, 1.5, [2.8, 12.0], Some(([-across, along], NAV_SIDE_COS))),
        Kind::NavGreen => glowing([40, 255, 125], 1.8, 1.4, [2.8, 12.0], Some(([across, along], NAV_SIDE_COS))),
        Kind::NavWhite => glowing([255, 248, 236], 1.5, 1.1, [2.4, 10.0], Some(([0.0, -1.0], NAV_TAIL_COS))),
        Kind::Strobe => glowing([238, 246, 255], 4.5, 3.0, [5.0, 32.0], None),
        Kind::Beacon => glowing([255, 40, 20], 2.4, 2.2, [3.4, 18.0], None),
        // (the wide glow; head-on the glare adds to it)
        Kind::Landing => glowing([255, 244, 214], 6.0, 1.3, [4.5, 24.0], Some(([0.0, 1.0], 0.15))),
        Kind::Taxi => glowing([255, 238, 206], 4.0, 1.8, [3.0, 22.0], Some(([0.0, 1.0], 0.2))),
    }
}

/// A landing light's glare, over its wide glow: big and bright, seen within some 35° of its beam,
/// so an aircraft on final glares at a camera ahead of it and only glows from aside.
pub const LANDING_GLARE: Glowing = Glowing { colour: [255, 246, 228], size_m: 9.0, intensity: 2.4, pixels: [6.0, 44.0], aimed: Some(([0.0, 1.0], 0.8)) };

/// The lamp itself of a light aimed ahead (seen from any way, small and dim): its radius
/// (metres), intensity and least and most pixels.
pub const LAMP_CORE: (f64, f64, [f64; 2]) = (1.0, 0.9, [1.8, 6.0]);
/// A silhouette's lights are at least this many times their kind's least pixels (a flat view's
/// silhouettes are some 20 pixels long: a light of a pixel or two would be lost on them).
pub const ICON_LEAST_PX: f64 = 1.5;
/// A silhouette's lights stand this many of its drawn metres over it (it writes its depth: the
/// lights in its plane would be hidden by it), under a pixel's shift on the screen.
pub const ICON_LIFT_M: f64 = 3.0;
/// The pools' colour and strength at full night (the scene's pool strength times this).
pub const POOL_COLOUR: [u8; 3] = [255, 236, 204];
pub const POOL_STRENGTH: f64 = 0.55;

/// How much of the lights shows at `zoom`: none below [`FADE_DEPTH`]'s first of the meshes'
/// depth, all from its second.
pub fn fade(zoom: f64) -> f64 {
    let depth = clamp01((zoom - 6.0) / 3.0);
    let t = clamp01((depth - FADE_DEPTH[0]) / (FADE_DEPTH[1] - FADE_DEPTH[0]));
    t * t * (3.0 - 2.0 * t)
}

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
    let aimed = |glowing: Glowing| {
        let Glowing { colour, size_m, intensity, pixels: [min, max], aimed } = glowing;
        let glow = Instance::new(position, colour, size_m * grow, intensity).pixels(min, max);
        match aimed {
            Some(([across, along], boundary)) => {
                let [right, nose] = axes;
                glow.split([0, 0, 0], [right[0] * across + nose[0] * along, right[1] * across + nose[1] * along], boundary)
            }
            None => glow,
        }
    };
    let mut glow = aimed(glow_of(light.kind));
    if matches!(light.kind, Kind::Landing | Kind::Taxi) {
        let (size, intensity, [min, max]) = LAMP_CORE;
        out.push(Instance::new(position, glow_of(light.kind).colour, size * grow, intensity).pixels(min, max));
    }
    if light.kind == Kind::Landing {
        out.push(aimed(LANDING_GLARE));
    }
    if let Some(f) = light.flash {
        glow = glow.flashing(f.period_s, f.phase, f.duty);
    }
    out.push(glow);
}

/// The glows of a silhouette's lights, seen from above: each all round at its drawn place (the
/// silhouette `grow` times life size, turned to its heading), only those that show over it from
/// above: the navigation lights, the strobes and the top beacon (the landing and taxi lights and
/// the belly's beacon would be under it); into `out`. Whether any flashes.
pub fn icon_glows(icon: &Icon, frame: &Frame, anchor: &Anchor, scratch: &mut Vec<Light>, out: &mut Vec<Instance>) -> bool {
    let Some((airframe, spots)) = &icon.lights else { return false };
    let switches = Switches::of(&icon.pose);
    if !(switches.nav || switches.strobes || switches.beacon) {
        return false;
    }
    scratch.clear();
    aircraft_lights::lights(spots, *airframe, switches, icon.id, scratch);
    let [lon, lat, h] = icon.position;
    let centre = anchor.local([lon, lat], h).map(f64::from);
    let k = mercator_units_per_meter(lat) / Anchor::SCALE;
    let grow = if icon.size_m > 0.0 { (icon.size_px / ICON_FILL * frame.mpp / icon.size_m).max(1.0) } else { 1.0 };
    let (sin, cos) = icon.pose.heading.to_radians().sin_cos();
    let (right, nose) = ([cos, -sin], [sin, cos]);
    let mut flashes = false;
    for light in scratch.iter() {
        if matches!(light.kind, Kind::Taxi | Kind::Landing) || light.at == spots.beacon_belly {
            continue;
        }
        let [x, y, z] = light.at.map(|v| v * grow);
        let z = z.max(0.0) + ICON_LIFT_M * grow;
        let position = [(centre[0] + (x * right[0] + y * nose[0]) * k) as f32, (centre[1] - (x * right[1] + y * nose[1]) * k) as f32, (centre[2] + z) as f32];
        let Glowing { colour, size_m, intensity, pixels: [min, max], .. } = glow_of(light.kind);
        let least = min * ICON_LEAST_PX;
        let mut glow = Instance::new(position, colour, size_m * grow, intensity).pixels(least, max.max(least));
        if let Some(f) = light.flash {
            glow = glow.flashing(f.period_s, f.phase, f.duty);
            flashes = true;
        }
        out.push(glow);
    }
    flashes
}

/// This refresh's lights, as instances, and what they were built with.
#[derive(Debug, Default)]
pub struct Built {
    /// The glows on the meshes, and on the silhouettes.
    pub glows: Vec<Instance>,
    pub icon_glows: Vec<Instance>,
    pub pools: Vec<Pool>,
    /// Where the aircraft whose lights flash are, `[lon, lat]`.
    pub flashers: Vec<[f64; 2]>,
    scratch: Vec<Light>,
}

impl Built {
    /// The glows and pools of every lit aircraft of `scene` in the frame of `anchor` (all cleared
    /// first); `ground` is the height of the ground under a point; `runways` the runways a pool
    /// aloft shows over.
    pub fn build(&mut self, scene: &AircraftScene, anchor: &Anchor, ground: impl Fn([f64; 2]) -> f64, runways: &[RunwayQuad]) {
        self.glows.clear();
        self.icon_glows.clear();
        self.pools.clear();
        self.flashers.clear();
        for group in &scene.groups {
            let Some(spots) = &group.lights else { continue };
            let airframe = Airframe::of(group.kind);
            for m in &group.instances {
                let switches = Switches::of(&m.pose);
                if !switches.any() {
                    continue;
                }
                self.scratch.clear();
                aircraft_lights::lights(spots, airframe, switches, m.id, &mut self.scratch);
                let [lon, lat, h] = m.position;
                if self.scratch.iter().any(|l| l.flash.is_some()) {
                    self.flashers.push([lon, lat]);
                }
                let centre = anchor.local([lon, lat], h).map(f64::from);
                let k = mercator_units_per_meter(lat) / Anchor::SCALE;
                let rotation = instance_rotation(m.orientation, m.scale);
                let axes = ground_axes(&rotation);
                let grow = enlarged(group, m);
                for light in self.scratch.iter() {
                    glows(light, &rotation, axes, centre, k, grow, &mut self.glows);
                }
                let height_m = m.pose.alt_ft.max(0.0) * 0.3048;
                let aloft = height_m > aircraft_lights::POOL_GROUNDED_M;
                let nose = axes[1];
                let world = DVec2::from(lng_lat_to_world([lon, lat]));
                let world_k = mercator_units_per_meter(lat);
                let mut under = None;
                for pool in aircraft_lights::pools(spots.length * m.scale[1], height_m, switches).into_iter().flatten() {
                    // (aloft, over a runway only: world y runs north)
                    let over = if aloft { aircraft_lights::over_runway(runways, world + DVec2::new(nose[0], nose[1]) * pool.ahead_m * world_k) } else { 1.0 };
                    let strength = POOL_STRENGTH * pool.strength * over;
                    if strength < 1e-3 {
                        continue;
                    }
                    let at = [centre[0] + nose[0] * pool.ahead_m * k, centre[1] - nose[1] * pool.ahead_m * k];
                    let under = *under.get_or_insert_with(|| ground([lon, lat]));
                    let [r, g, b] = POOL_COLOUR;
                    self.pools.push(Pool {
                        position: [at[0] as f32, at[1] as f32, under as f32],
                        radius: (pool.half[1] * k) as f32,
                        along: [(nose[0] * pool.half[0] * k) as f32, (-nose[1] * pool.half[0] * k) as f32],
                        colour: [r, g, b, 255],
                        strength: strength as f32,
                        radius_m: pool.half[1] as f32,
                    });
                }
            }
        }
        for icon in &scene.icons {
            if icon_glows(icon, &scene.frame, anchor, &mut self.scratch, &mut self.icon_glows) {
                self.flashers.push([icon.position[0], icon.position[1]]);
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
    icon_sprites: Sprites,
    pool_params: Sprites,
    pool_pipeline: wgpu::RenderPipeline,
    pools: PoolBuffer,
    anchor: Option<Anchor>,
    slot: Option<FrameSlot>,
    /// How dark it is for them this frame ([`GlowStyle::lit`]).
    lit: f64,
    /// Whether an aircraft whose lights flash is in the view this frame.
    flashing_seen: bool,
    /// This frame's instances, and those on the GPU.
    built: Built,
    written: Vec<Instance>,
    icons_written: Vec<Instance>,
    pools_written: Vec<Pool>,
    /// The runways the pools aloft show over, and what they were made from.
    runways: (Option<Arc<Vec<Runway>>>, Vec<RunwayQuad>),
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
            icon_sprites: Sprites::new(device, &glow, "aircraft silhouettes' lights"),
            pool_params: Sprites::new(device, &glow, "aircraft lights' pools"),
            glow,
            pool_pipeline,
            pools: PoolBuffer { buffer: PoolBuffer::allocate(device, 16), capacity: 16, count: 0 },
            anchor: None,
            slot: None,
            lit: 0.0,
            flashing_seen: false,
            built: Built::default(),
            written: Vec::new(),
            icons_written: Vec::new(),
            pools_written: Vec::new(),
            runways: (None, Vec::new()),
        }
    }

    /// Once a frame: the lights of `scene`'s aircraft.
    pub fn prepare(&mut self, cx: &mut PrepareCx<'_>, scene: &AircraftScene) {
        self.slot = None;
        let fade = fade(scene.frame.zoom);
        let on = cx.scene.basemap == Basemap::Realistic
            && fade > 0.0
            && (scene.groups.iter().any(|g| g.lights.is_some()) || scene.icons.iter().any(|i| i.lights.is_some()));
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
            self.icons_written.clear();
            self.pools_written.clear();
        }
        let Some(anchor) = self.anchor else { return };
        let runways = &cx.scene.airport_paint.runways;
        if self.runways.0.as_ref().is_none_or(|r| !Arc::ptr_eq(r, runways)) {
            self.runways = (Some(runways.clone()), runways.iter().filter_map(RunwayQuad::of).collect());
        }
        let ground = &cx.scene.stands_on;
        self.built.build(scene, &anchor, |p| ground.at(p), &self.runways.1);
        let (device, queue) = (&cx.gpu.device, &cx.gpu.queue);
        if self.built.glows != self.written {
            self.sprites.write(device, queue, &self.built.glows);
            std::mem::swap(&mut self.built.glows, &mut self.written);
        }
        if self.built.icon_glows != self.icons_written {
            self.icon_sprites.write(device, queue, &self.built.icon_glows);
            std::mem::swap(&mut self.built.icon_glows, &mut self.icons_written);
        }
        if self.built.pools != self.pools_written {
            self.pools.write(device, queue, &self.built.pools);
            std::mem::swap(&mut self.built.pools, &mut self.pools_written);
        }
        let [west, south, east, north] = cx.view.viewport.bounds(0.0);
        let m = FLASH_VIEW_MARGIN;
        self.flashing_seen = self.built.flashers.iter().any(|&[lon, lat]| {
            (lat >= south - m && lat <= north + m) && [0.0, 360.0, -360.0].iter().any(|s| lon + s >= west - m && lon + s <= east + m)
        });
        self.lit = GlowStyle::lit(&cx.look);
        let faded = |style: &GlowStyle| {
            let mut params = Params::new(&cx.look, cx.local_now_ms, style);
            params.gain *= fade as f32;
            params
        };
        let lights = faded(&STYLE);
        self.sprites.set_params(queue, &lights);
        self.icon_sprites.set_params(queue, &lights);
        self.pool_params.set_params(queue, &faded(&POOL_STYLE));
        self.slot = Some(cx.frames.push(&anchor.frame(cx.view)));
    }

    /// The pools, then the lights on the meshes (map pass only), after the airframes.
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

    /// The silhouettes' lights, over them (map pass only).
    pub fn draw_over_icons(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        let Some(slot) = self.slot else { return };
        if cx.pass == Pass::Map {
            self.icon_sprites.draw(pass, &self.glow, cx, slot);
        }
    }

    /// When a strobe or beacon next flashes on or off after `now_ms`, while it is dark (none by
    /// day) and one of the aircraft whose lights flash is in the view, at most every
    /// [`FLASH_FRAME_MS`].
    pub fn next_frame_ms(&self, now_ms: f64) -> Option<f64> {
        self.slot?;
        if self.lit < FLASH_FRAMES_FROM_LIT || !self.flashing_seen {
            return None;
        }
        [&self.sprites, &self.icon_sprites].iter().filter_map(|s| s.next_frame_ms(now_ms)).reduce(f64::min).map(|t| t.max(now_ms + FLASH_FRAME_MS))
    }

    /// How many glows (on the meshes and the silhouettes) and pools are drawn.
    pub fn counts(&self) -> (u32, u32) {
        if self.slot.is_none() {
            return (0, 0);
        }
        (self.sprites.count() + self.icon_sprites.count(), self.pools.count)
    }

    /// How bright the glows and the pools are this frame ([`Params::gain`]; 0 while none are
    /// drawn).
    pub fn gains(&self) -> (f32, f32) {
        if self.slot.is_none() {
            return (0.0, 0.0);
        }
        (self.sprites.gain(), self.pool_params.gain())
    }

    /// This frame's glows (as written): on the meshes, then on the silhouettes.
    pub fn glows(&self) -> impl Iterator<Item = &Instance> {
        let shown = self.slot.is_some();
        self.written.iter().chain(&self.icons_written).filter(move |_| shown)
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

    /// The glows and pools of `scene`, anchored at its first aircraft, on flat ground with no
    /// runway.
    fn built(scene: &AircraftScene) -> (Anchor, Vec<Instance>, Vec<Pool>) {
        let [lon, lat, _] = scene.groups[0].instances[0].position;
        let anchor = Anchor::at([lon, lat]);
        let mut built = Built::default();
        built.build(scene, &anchor, |_| 0.0, &[]);
        (anchor, built.glows, built.pools)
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
        // (each wingtip's light aimed out its side and forward, to the middle of its sector from
        // the nose round: no longer straight out to the side as this first pinned)
        let [across, along] = NAV_AIM.map(|v| v as f32);
        let near = |a: f32, b: f32| (a - b).abs() < 1e-3;
        assert!(near(red[0].beam[1], across) && near(red[0].beam[0], along), "{:?}", red[0].beam);
        assert!(near(green[0].beam[1], -across) && near(green[0].beam[0], along), "{:?}", green[0].beam);
        assert!(white[0].beam[0] < -0.99, "{:?}", white[0].beam);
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
        // rolling north: a fan of pools ahead (north) of it from its nose out, each longer than
        // wide, on the ground (this pinned one pool detached ahead of the nose before the fan)
        let rolling = scene(&VIEW, [240.0, 160.0], 0.0, 0.0, Phase::LandingRoll);
        let (anchor, glows, pools) = built(&rolling);
        assert!(glows.len() > 10);
        assert_eq!(pools.len(), aircraft_lights::BEAM_POOLS.len());
        let half_length = 0.5 * rolling.groups[0].lights.unwrap().length;
        for (i, p) in pools.iter().enumerate() {
            let [e, n] = metres(&anchor, p.position);
            let along = metres(&anchor, [p.along[0], p.along[1], 0.0]);
            assert!(e.abs() < 0.5 && n > half_length && along[0].abs() < 0.5 && f64::from(p.radius_m) < along[1], "{e} {n} {along:?}");
            assert_eq!(p.position[2], 0.0);
            if i == 0 {
                assert!((n - along[1] - half_length).abs() < 0.5, "the first from the nose: {n} {along:?}");
            }
        }
        // aloft (20 m up, on final): over the water short of a runway none; the same aircraft on
        // the ground lights it
        let low = scene(&VIEW, [240.0, 160.0], 20.0, 0.0, Phase::Approach);
        let (_, _, pools) = built(&low);
        assert!(pools.is_empty(), "{pools:?}");
    }

    #[test]
    fn the_navigation_lights_show_over_their_sectors_and_the_landing_lights_glare_ahead() {
        // flying north: from behind, red and green are out and white shows; from ahead right
        // (60°) red is out and green shows; from abeam the tail light is out; from above, red and
        // green show
        let flying = scene(&VIEW, [240.0, 160.0], 200.0, 0.0, Phase::Approach);
        let (_, glows, _) = built(&flying);
        let one = |kind: Kind| *of(&glows, glow_of(kind).colour).into_iter().find(|g| g.beam[3] == glow::BEAM_SPLIT).expect("an aimed glow");
        let shows = |g: &Instance, to_camera: DVec3| {
            let colour = g.colour.map(|c| f64::from(c) / 255.0);
            let (seen, shown) = twin::seen([colour[0], colour[1], colour[2]], [0.0; 3], g.beam.map(f64::from), to_camera.normalize());
            shown * seen.iter().copied().fold(0.0, f64::max) / colour[..3].iter().copied().fold(0.0, f64::max)
        };
        let from = |bearing: f64, elevation: f64| {
            let (b, e) = (bearing.to_radians(), elevation.to_radians());
            DVec3::new(b.sin() * e.cos(), b.cos() * e.cos(), e.sin())
        };
        let (red, green, white) = (one(Kind::NavRed), one(Kind::NavGreen), one(Kind::NavWhite));
        for elevation in [0.0, 15.0, 30.0, 45.0] {
            let behind = from(180.0, elevation);
            assert!(shows(&red, behind) < 0.1 && shows(&green, behind) < 0.1, "from behind at {elevation}°");
            assert_eq!(shows(&white, behind), 1.0);
            let ahead_right = from(60.0, elevation);
            assert_eq!((shows(&red, ahead_right), shows(&green, ahead_right)), (0.0, 1.0), "ahead right at {elevation}°");
            let ahead_left = from(-60.0, elevation);
            assert_eq!((shows(&red, ahead_left), shows(&green, ahead_left)), (1.0, 0.0), "ahead left at {elevation}°");
            for side in [90.0, -90.0] {
                assert_eq!(shows(&white, from(side, elevation)), 0.0, "abeam at {elevation}°");
            }
            // dead ahead both wingtips show, the tail light not
            let ahead = from(0.0, elevation);
            assert!(shows(&red, ahead) == 1.0 && shows(&green, ahead) == 1.0 && shows(&white, ahead) == 0.0);
        }
        let above = DVec3::Z;
        assert!(shows(&red, above) > 0.7 && shows(&green, above) > 0.7, "{} {}", shows(&red, above), shows(&green, above));
        // the landing lights: head-on the glare over the wide glow; 60° off only the wide glow;
        // from behind neither
        let landing: Vec<&Instance> = glows.iter().filter(|g| g.beam[3] == glow::BEAM_SPLIT && g.beam[1] > 0.99 && [glow_of(Kind::Landing).colour, LANDING_GLARE.colour].iter().any(|c| g.colour[..3] == *c)).collect();
        assert_eq!(landing.len(), 4, "a wide glow and a glare at each");
        let brightness = |to: DVec3| landing.iter().map(|g| f64::from(g.intensity) * shows(g, to)).sum::<f64>();
        let (head_on, aside, behind) = (brightness(from(0.0, 5.0)), brightness(from(60.0, 5.0)), brightness(from(180.0, 5.0)));
        assert!(head_on > 2.5 * aside && aside > 0.0 && behind == 0.0, "{head_on} {aside} {behind}");
    }

    #[test]
    fn the_lights_come_in_with_the_meshes_depth() {
        assert_eq!(fade(8.0), 0.0);
        assert_eq!(fade(9.0), 1.0);
        assert_eq!(fade(16.0), 1.0);
        let mid = fade(8.55);
        assert!(mid > 0.2 && mid < 0.8, "{mid}");
        assert!((0..100).all(|i| fade(8.0 + f64::from(i) * 0.011) <= fade(8.0 + f64::from(i + 1) * 0.011)));
    }

    /// What the lights drew in a frame: how many glows and pools, and how bright each.
    #[derive(Debug, Clone, Copy, Default)]
    struct Seen {
        counts: (u32, u32),
        gains: (f32, f32),
    }

    /// The aircraft layer, noting what its lights drew.
    struct Only {
        aircraft: Aircraft,
        seen: Rc<Cell<Seen>>,
    }

    impl Layer for Only {
        fn name(&self) -> &'static str {
            "aircraft lights only"
        }

        fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
            self.aircraft.prepare(cx);
            let lights = self.aircraft.lights();
            self.seen.set(Seen { counts: lights.counts(), gains: lights.gains() });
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
        let (image, seen, next) = shoot_seen(gpu, &VIEW, scene, basemap, now);
        (image, seen.counts, next)
    }

    /// The aircraft layer alone over nothing, seen from `view`: the image, what its lights drew
    /// and when the map asks for its next frame.
    fn shoot_seen(gpu: &Gpu, view: &ViewState, scene: AircraftScene, basemap: Basemap, now: f64) -> (Image, Seen, Option<f64>) {
        let mut renderer = MapRenderer::new(gpu, FORMAT);
        let init = renderer.init(gpu);
        let seen = Rc::new(Cell::new(Seen::default()));
        renderer.add_layer(Box::new(Only { aircraft: Aircraft::new(&init), seen: seen.clone() }));
        let mut input = SceneInput::new(*view, SIZE, SCALE, basemap);
        input.feed_now_ms = now;
        input.local_now_ms = now;
        input.aircraft.scene = scene;
        input.sky = crate::layers::sky::Input { shown: false, weather: Some(PRESETS.sunny), daylight: true };
        let image = render_with(gpu, &mut renderer, &input, SCALE).expect("rendered");
        (image, seen.get(), renderer.next_frame_ms(now))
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

    /// 2026-12-20 14:20 UTC: 15:20 in Stockholm, about the end of the blue hour.
    const DUSK: f64 = 1_797_776_400_000.0;

    /// The light (the sum of the channels, 0 to 765 a pixel) in the rectangle `[x0, y0, x1, y1]`.
    fn light_in(image: &Image, [x0, y0, x1, y1]: [usize; 4]) -> u64 {
        let w = image.width as usize;
        (y0..y1).flat_map(|y| (x0..x1).map(move |x| (y * w + x) * 4)).map(|i| image.rgba[i..i + 3].iter().map(|&c| u64::from(c)).sum::<u64>()).sum()
    }

    #[test]
    fn the_pools_light_the_ground_at_night_less_at_dusk_and_not_by_day() {
        let Some(gpu) = gpu() else { return };
        // rolling north (away from the camera, south of it): the light on the ground ahead, up the
        // screen from its nose
        let rolling = || scene(&VIEW, [240.0, 200.0], 0.0, 0.0, Phase::TakeoffRoll);
        // (the light ahead of its nose, less the background's over as much of the screen beside it)
        let (ahead, beside) = ([215, 40, 265, 150], [20, 40, 70, 150]);
        // the blue hour: the first time that afternoon the pools are on but not full
        let sky = crate::layers::sky::Input { shown: false, weather: Some(PRESETS.sunny), daylight: true };
        let pool_gain = |now: f64| POOL_STYLE.gain(&crate::look::frame_look(&sky, &VIEW, SIZE, now));
        let dusk = (0..120).map(|i| DUSK - 3_600_000.0 + f64::from(i) * 60_000.0).find(|&t| (0.3..0.7).contains(&pool_gain(t))).expect("a blue hour");
        let mut seen_at = Vec::new();
        for (name, now) in [("night", NIGHT), ("dusk", dusk), ("day", NOON)] {
            let (image, seen, _) = shoot_seen(&gpu, &VIEW, rolling(), Basemap::Realistic, now);
            save(&image, &format!("b7-aircraft-pools-{name}.png"));
            let light = light_in(&image, ahead).saturating_sub(light_in(&image, beside));
            eprintln!("{name}: {seen:?}, light ahead {light}");
            assert_eq!(seen.counts.1 as usize, aircraft_lights::BEAM_POOLS.len());
            seen_at.push((seen.gains.1, light));
        }
        let [(night, night_light), (dusk, dusk_light), (day, day_light)] = seen_at[..] else { unreachable!() };
        assert_eq!((night, day), (1.0, 0.0), "the pools at full strength at night, none by day");
        assert!(dusk > 0.2 && dusk < 0.8 && dusk_light > day_light && dusk_light < night_light, "dusk {dusk}: {dusk_light}");
        assert!(night_light > 100_000 && day_light < night_light / 20, "night {night_light}, day {day_light}");
    }

    #[test]
    fn a_flat_view_s_silhouettes_carry_their_lights_and_far_out_none_show() {
        let Some(gpu) = gpu() else { return };
        // straight down at zoom 10 the aircraft are silhouettes: an A320 on approach heading east
        let flat = ViewState { zoom: 10.0, pitch: 0.0, ..VIEW };
        let silhouette = |view: &ViewState| {
            let viewport = viewport_for(view, SIZE);
            let [lon, lat] = viewport.unproject([240.0, 160.0], 0.0);
            let flight = LiveFlight { id: 7, lat: lat as f32, lon: lon as f32, alt: 2000, track: 90, typecode: "A320".into(), icon: "A320".into(), ..Default::default() };
            let inputs = Inputs { view: *view, size: SIZE, exaggeration: 1.0, show_aircraft: true, labelling: false, selected: None, follow: false, hovered: None };
            let pose = |f: &LiveFlight| Pose { lon: f32_as_js(f.lon), lat: f32_as_js(f.lat), alt_ft: 2000.0, heading: 90.0, track: 90.0, pitch: 0.0, bank: 0.0, gear: 1.0, phase: Phase::Approach };
            let scene = AircraftBuilder::new().build(&inputs, published(), &[flight], pose, |_| DEFAULT_LIVERY);
            assert_eq!((scene.mesh_count(), scene.icons.len()), (0, 1));
            assert!(scene.icons[0].lights.is_some());
            scene
        };
        let (image, seen, next) = shoot_seen(&gpu, &flat, silhouette(&flat), Basemap::Realistic, NIGHT);
        save(&image, "b7-aircraft-lights-silhouette.png");
        eprintln!("silhouette: {seen:?}");
        assert!(seen.counts.0 >= 8, "{seen:?}");
        assert!(next.is_some(), "its flashes in the view ask for frames");
        // heading east: red on its left (north, up the screen), green on its right (south)
        let (w, h) = (image.width as usize, image.height as usize);
        let (mut red_y, mut green_y, mut red_n, mut green_n) = (0.0, 0.0, 0.0, 0.0);
        for y in 0..h {
            for x in 0..w {
                let p = &image.rgba[(y * w + x) * 4..(y * w + x) * 4 + 3];
                let [r, g, b] = [p[0], p[1], p[2]].map(i32::from);
                if r > g + 50 && r > b + 50 {
                    red_y += y as f64;
                    red_n += 1.0;
                }
                if g > r + 50 && g > b + 30 {
                    green_y += y as f64;
                    green_n += 1.0;
                }
            }
        }
        assert!(red_n >= 3.0 && green_n >= 3.0, "red {red_n}, green {green_n}");
        assert!(red_y / red_n < green_y / green_n, "red above green: {} {}", red_y / red_n, green_y / green_n);
        // far out (zoom 7.5) the silhouettes carry none
        let far = ViewState { zoom: 7.5, ..flat };
        let (_, seen, next) = shoot_seen(&gpu, &far, silhouette(&far), Basemap::Realistic, NIGHT);
        assert_eq!((seen.counts, next), ((0, 0), None));
    }

    #[test]
    fn only_aircraft_in_the_view_ask_for_their_flashes_frames() {
        let Some(gpu) = gpu() else { return };
        // some 2 km east of the view: built, drawn off the screen, but waking nothing
        let away = scene(&VIEW, [2200.0, 160.0], 200.0, 90.0, Phase::Approach);
        let (_, seen, next) = shoot_seen(&gpu, &VIEW, away, Basemap::Realistic, NIGHT);
        assert!(seen.counts.0 > 0, "{seen:?}");
        assert_eq!(next, None);
    }
}
