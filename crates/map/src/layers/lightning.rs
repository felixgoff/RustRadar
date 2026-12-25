//! The last minutes' lightning, on the realistic map (`backend::lightning`): a short white flash now and
//! then wherever some was seen, up at the clouds' tops, by day fainter than at night. Until about zoom
//! [`GONE_ZOOM`]: the places are areas 7 km across, not where a bolt came down.

use std::sync::Arc;

use glam::DVec2;
use rustradar_core::geo::Basemap;
use rustradar_scene::camera::{WORLD_SIZE, lng_lat_to_world};
use rustradar_scene::clouds::CLOUD_HEIGHT_M;

use super::{DrawCx, Init, Layer, Pass, PrepareCx};
use crate::frame::FrameSlot;
use crate::pipelines::glow::{Glow, GlowStyle, Instance, Params, Sprites};

pub const GONE_ZOOM: f64 = 10.0;
/// Each place flashes once in so many seconds, in one of so many turns: the map is drawn again at
/// each turn, twice, not all the time.
const PERIOD_S: f64 = 12.0;
const TURNS: usize = 48;
const FLASH_S: f64 = 0.15;
/// No more places than this flash: of a stormier hour's, evenly some.
const MOST: usize = 1500;
const STYLE: GlowStyle = GlowStyle { day: 0.5, night: 1.0 };

/// Where there was lightning, `[lon, lat]`; none unless the map should show it.
#[derive(Debug, Clone, Default)]
pub struct Input(pub Option<Arc<[[f32; 2]]>>);

/// The flashes in a frame round the whole world.
fn flashes(places: &[[f32; 2]]) -> Vec<Instance> {
    places
        .iter()
        .step_by(places.len().div_ceil(MOST).max(1))
        .enumerate()
        .map(|(i, &[lon, lat])| {
            let [x, y] = lng_lat_to_world([lon.into(), lat.into()]).map(|v| v / WORLD_SIZE);
            // (neighbours in turns far apart)
            let turn = (i * 29) % TURNS;
            Instance::new([x as f32, (1.0 - y) as f32, CLOUD_HEIGHT_M as f32], [214, 224, 255], 5000.0, 3.0)
                .pixels(13.0, 60.0)
                .flashing(PERIOD_S, turn as f64 / TURNS as f64, FLASH_S / PERIOD_S)
        })
        .collect()
}

pub struct Lightning {
    glow: Glow,
    lights: Sprites,
    /// The places the lights are made from.
    of: Option<Arc<[[f32; 2]]>>,
    slot: Option<FrameSlot>,
}

impl Lightning {
    pub fn new(init: &Init<'_>, glow: Glow) -> Self {
        Lightning { lights: Sprites::new(&init.gpu.device, &glow, "lightning"), glow, of: None, slot: None }
    }
}

impl Layer for Lightning {
    fn name(&self) -> &'static str {
        "lightning"
    }

    fn prepare(&mut self, cx: &mut PrepareCx<'_>) {
        self.slot = None;
        let Some(places) = &cx.scene.lightning.0 else { return };
        if places.is_empty() || cx.scene.basemap != Basemap::Realistic || cx.view.view.zoom >= GONE_ZOOM {
            return;
        }
        if !self.of.as_ref().is_some_and(|of| Arc::ptr_eq(of, places)) {
            self.lights.write(&cx.gpu.device, &cx.gpu.queue, &flashes(places));
            self.of = Some(places.clone());
        }
        // (seen from space through no more air than the clouds are)
        self.lights.set_params(&cx.gpu.queue, &Params { reflect: 0.0, haze_density: 0.0, haze_aerial: 0.0, ..Params::new(&cx.look, cx.local_now_ms, &STYLE) });
        self.slot = Some(cx.frames.push(&cx.view.local(DVec2::new(0.0, WORLD_SIZE), WORLD_SIZE, 0.0)));
    }

    fn draw(&self, pass: &mut wgpu::RenderPass<'_>, cx: &DrawCx<'_>) {
        if let Some(slot) = self.slot.filter(|_| cx.pass == Pass::Map) {
            self.lights.draw(pass, &self.glow, cx, slot);
        }
    }

    fn next_frame_ms(&self, now_ms: f64) -> Option<f64> {
        // shortcut: also while the storms are out of the view; keep to those in it if it costs too much
        self.slot.and_then(|_| self.lights.next_frame_ms(now_ms))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flashes_are_where_the_lightning_was_and_not_too_many() {
        assert!(flashes(&[]).is_empty());
        let one = flashes(&[[0.0, 0.0]]);
        assert_eq!((one.len(), one[0].position), (1, [0.5, 0.5, 10_000.0]));
        let malmo = flashes(&[[13.0, 55.6]])[0].position;
        assert!((malmo[0] - 0.536).abs() < 1e-3 && (0.31..0.32).contains(&malmo[1]), "{malmo:?}");
        assert_eq!(flashes(&vec![[1.0, 1.0]; 20_000]).len(), 20_000usize.div_ceil(14));
    }
}
