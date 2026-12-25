//! Aircraft: shadows, landing gear and models (per group and part), their lights (the realistic
//! map's navigation lights, strobes, beacons and landing lights: [`lights`]), icon outlines and
//! icons, labels (doc 03 §4–7).
//!
//! The scene builder hands over each refresh's [`AircraftScene`] (item A3) in [`Input::scene`]. The
//! layer owns the one [`assets::AircraftAssets`] (item A2) every part draws with: made in `new`,
//! polled in `prepare` (an atlas uploads once it is transcoded), and pending while an atlas the
//! scene's icons need still transcodes (a scene without icons does not wait for them). Its parts draw in the order of doc 03 §3, rows 25–29: shadows ([`shadows`], A6), gear and
//! models ([`meshes`], A5), their lights ([`lights`]), icon outlines and icons ([`icons`], A4) and
//! their lights, labels (A7).

pub mod assets;
pub mod full;
pub mod icons;
pub mod labels;
pub mod lights;
pub mod meshes;
pub mod paint;
pub mod shadows;

use rustradar_scene::aircraft::AircraftScene;

use super::{DrawCx, Init, Layer, PrepareCx};

/// What the scene builder hands this layer (`SceneInput`'s field of the same name).
#[derive(Debug, Clone, Default)]
pub struct Input {
    /// This scene refresh's aircraft (`AircraftBuilder::build`): mesh groups with their gear,
    /// icons, label candidates. Empty when no aircraft are drawn.
    pub scene: AircraftScene,
    /// This scene refresh's aircraft labels (`aircraft_labels::Labeller::build`, item A7): empty
    /// when none are drawn.
    pub labels: labels::Input,
}

/// Rows 25–29: shadows, gear and models, icon outlines, icons, aircraft labels.
pub struct Aircraft {
    assets: assets::AircraftAssets,
    /// The models at full detail, for the aircraft right in front of the camera.
    full: full::Full,
    /// What those wear: paint, or their airline's colours with its logo and their windows.
    paint: paint::Paint,
    /// Row 25: every group's shadows, before any aircraft.
    shadows: shadows::Shadows,
    /// Row 26: every group's gear and airframes.
    meshes: meshes::Meshes,
    /// Their lights on the realistic map, after the airframes.
    lights: lights::Lights,
    /// Rows 27 and 28: icon outlines, icons.
    icons: icons::Icons,
    /// Row 29: aircraft labels.
    labels: labels::Labels,
    /// The apron floodlights' light, for the aircraft on a lit stand (the realistic map's).
    floodlit: Option<super::apron_lights::Floodlit>,
}

impl Aircraft {
    /// With a glow pipeline of its own for the lights (tests).
    pub fn new(init: &Init<'_>) -> Self {
        Self::with_glow(init, crate::pipelines::glow::Glow::new(init, "aircraft lights"))
    }

    /// Drawing the lights with `glow` (the map's one glow pipeline).
    pub fn with_glow(init: &Init<'_>, glow: crate::pipelines::glow::Glow) -> Self {
        Aircraft {
            assets: assets::AircraftAssets::new(init),
            full: full::Full::default(),
            paint: paint::Paint::new(init),
            shadows: shadows::Shadows::new(init),
            meshes: meshes::Meshes::new(init),
            lights: lights::Lights::with_glow(init, glow),
            icons: icons::Icons::new(init),
            labels: labels::Labels::new(init),
            floodlit: None,
        }
    }

    /// Lit on the aprons by the floodlights `floodlit` holds.
    pub fn floodlit_by(self, floodlit: super::apron_lights::Floodlit) -> Self {
        Aircraft { floodlit: Some(floodlit), ..self }
    }

    /// The aircraft labels drawn this frame.
    pub fn labels(&self) -> &[labels::Shown] {
        self.labels.shown()
    }

    /// The gear and airframes drawn this frame.
    pub fn meshes(&self) -> &meshes::Meshes {
        &self.meshes
    }

    /// The aircraft's lights drawn this frame.
    pub fn lights(&self) -> &lights::Lights {
        &self.lights
    }

    /// The meshes and atlases every part draws with.
    pub fn assets(&self) -> &assets::AircraftAssets {
        &self.assets
    }
}

impl Layer for Aircraft {
    fn name(&self) -> &'static str {
        "aircraft"
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
        self.assets.poll(cx.gpu);
        let scene = &cx.scene.aircraft.scene;
        self.shadows.prepare(cx, &self.assets, scene);
        let lit = self.floodlit.as_ref().map(|f| f.get()).unwrap_or_default();
        self.full.prepare(cx, scene);
        self.paint.prepare(cx, &self.full, scene);
        self.meshes.prepare(cx, &self.assets, &self.full, &self.paint, scene, &lit);
        self.lights.prepare(cx, scene);
        self.icons.prepare(cx, &self.assets, scene);
        self.labels.prepare(cx, &cx.scene.aircraft.labels);
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        self.shadows.draw(pass, cx, &self.assets);
        self.meshes.draw(pass, cx, &self.assets, &self.full, &self.paint);
        self.lights.draw(pass, cx);
        self.icons.draw(pass, cx);
        self.lights.draw_over_icons(pass, cx);
        self.labels.draw(pass, cx);
    }

    fn pending(&self) -> bool {
        self.icons.waiting(&self.assets) || self.full.pending() || self.paint.pending()
    }

    fn next_frame_ms(&self, now_ms: f64) -> Option<f64> {
        self.lights.next_frame_ms(now_ms)
    }
}
