//! The developers' panel's side of the state (`ui::dev_panel`): what the frames took, and what is
//! put on the map to test it. None of it is saved, and all of it goes with dev mode.

use std::collections::VecDeque;
use std::sync::Arc;

use rustradar_core::geo::Basemap;
use rustradar_core::launches::{Launch, Precision, Status};
use rustradar_core::settings::Mode;
use rustradar_core::sun::{local_sun, set_shift_ms, sun_direction};
use rustradar_core::weather::Sky;
use rustradar_scene::launch_pads;

use super::shortcuts::Open;
use super::trains::Trains;
use super::{AppState, Setting, theme};

/// The rockets to try: the name, and the length and width in metres.
pub const ROCKETS: [(&str, f64, f64); 6] = [
    ("Falcon 9", 70.0, 3.7),
    ("Falcon Heavy", 70.0, 12.2),
    ("Starship", 123.0, 9.0),
    ("Space Launch System", 98.0, 8.4),
    ("Ariane 62", 56.0, 5.4),
    ("Soyuz", 46.0, 2.7),
];
/// The launch pad at Cape Canaveral.
pub const CAPE: [f64; 2] = [-80.577, 28.562];
/// How long before its lift-off a test launch starts, s.
const COUNTDOWN_S: f64 = 10.0;
/// The version the test of the update notice offers.
const UPDATE: &str = "99.0.0";
const MINUTE_MS: f64 = 60_000.0;

/// A time of day where the map is looking.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sun {
    Rise,
    Noon,
    Set,
    Midnight,
}

/// What the panel's controls ask for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Ask {
    /// One of [`ROCKETS`], from `pad` or from the middle of the map.
    Launch { rocket: usize, pad: Option<[f64; 2]> },
    /// The launch at so many seconds after its lift-off.
    Skip(f64),
    EndLaunch,
    /// The realistic map's weather, over the setting.
    Weather(Option<Sky>),
    Storm(bool),
    Aurora(bool),
    /// The sun as at this time of today; `None`: as it is.
    Sun(Option<Sun>),
    /// The sun so many hours further on.
    SunBy(f64),
    DemoTrains(bool),
    UpdateNotice(bool),
    /// The map stops with an error, until Retry.
    MapError,
    EveryFrame(bool),
    /// Everything as it was.
    Reset,
}

/// What one frame took, ms.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Frame {
    pub at_ms: f64,
    /// The feeds, the camera and the pick; the scene; the interface; the map's drawing (what the
    /// processor does of it).
    pub state: f64,
    pub scene: f64,
    pub ui: f64,
    pub draw: f64,
}

/// What the engine says about the drawing.
#[derive(Debug, Clone, Default)]
pub struct Drawing {
    pub gpu: String,
    pub surface: [u32; 2],
    pub map: [u32; 2],
    pub scale: f64,
    pub samples: u32,
    pub layers: usize,
    /// The layers that wait for tiles or textures.
    pub pending: Vec<&'static str>,
}

#[derive(Debug, Default)]
pub struct Dev {
    /// The last second's frames, oldest first.
    pub frames: VecDeque<Frame>,
    pub drawing: Drawing,
    pub launches: Option<Arc<[Launch]>>,
    pub weather: Option<Sky>,
    pub storm: Option<Arc<[[f32; 2]]>>,
    pub aurora: Option<Arc<[u8]>>,
    /// The demo trains are on: the mode before them.
    pub demo: Option<Mode>,
    pub every_frame: bool,
    /// For the engine, which takes it.
    pub break_map: bool,
}

impl Dev {
    pub fn frame(&mut self, frame: Frame) {
        self.frames.push_back(frame);
        // (a clock set back leaves none of them behind)
        self.frames.retain(|f| (0.0..1000.0).contains(&(frame.at_ms - f.at_ms)));
    }
}

/// How far the sun must be moved, ms, to stand at `lat`, `lon` as `sun` says on the day of `now_ms`;
/// `None` where it does not rise or set that day.
fn shift_to(sun: Sun, now_ms: f64, lat: f64, lon: f64) -> Option<f64> {
    let up = |minute: usize| local_sun(sun_direction(now_ms + minute as f64 * MINUTE_MS), lat, lon)[2];
    let day = 0..24 * 60;
    let minute = match sun {
        Sun::Noon => day.max_by(|a, b| up(*a).total_cmp(&up(*b))),
        Sun::Midnight => day.min_by(|a, b| up(*a).total_cmp(&up(*b))),
        Sun::Rise => day.into_iter().find(|m| up(*m) < 0.0 && up(m + 1) >= 0.0),
        Sun::Set => day.into_iter().find(|m| up(*m) >= 0.0 && up(m + 1) < 0.0),
    };
    minute.map(|m| m as f64 * MINUTE_MS)
}

/// Lightning in some 25 km around `centre`: each place flashes about every two minutes.
fn storm([lon, lat]: [f64; 2]) -> Arc<[[f32; 2]]> {
    const PLACES: usize = 400;
    const RADIUS_DEG: f64 = 0.22;
    (0..PLACES)
        .map(|n| {
            // a sunflower's seeds: evenly over the disc
            let (turn, out) = (n as f64 * 2.399_963, RADIUS_DEG * (n as f64 / PLACES as f64).sqrt());
            [(lon + out * turn.cos() / lat.to_radians().cos().max(0.1)) as f32, (lat + out * turn.sin()) as f32]
        })
        .collect()
}

/// Strong lights in a ring around each pole, as the feed has them: a row a degree, from the south.
fn aurora() -> Arc<[u8]> {
    let [w, h] = rustradar_backend::aurora::SIZE;
    (0..w * h).map(|i| (100.0 * (-(((i / w) as f64 - 90.0).abs() - 67.0).powi(2) / 60.0).exp()) as u8).collect()
}

impl AppState {
    /// The developers' panel is on offer.
    pub fn dev_mode(&self) -> bool {
        cfg!(debug_assertions) || self.persisted.settings.dev_mode
    }

    /// How much of the window the developers' panel takes from the interface, px: at its right, or
    /// at its bottom in a window too narrow for both.
    pub fn dev_inset(&self) -> [f64; 2] {
        let [w, h] = self.controller.size();
        if !(self.dev_mode() && self.shortcuts.dev_open()) {
            [0.0, 0.0]
        } else if w >= theme::DEV_BESIDE {
            [theme::DEV_WIDTH, 0.0]
        } else {
            [0.0, (h / 2.0).round()]
        }
    }

    /// The launches the realistic map shows: the panel's test, else the real ones under today's sky,
    /// each on its pad where that is known better than the list has it.
    pub fn launches_shown(&self) -> Option<Arc<[Launch]>> {
        let live = self.dev.weather.unwrap_or(self.persisted.settings.sky) == Sky::Live;
        let list = self.dev.launches.as_ref().or_else(|| self.launches.list().filter(|_| live))?;
        Some(list.iter().map(|l| Launch { pad: launch_pads::at(l.pad).map_or(l.pad, |p| p.at), ..l.clone() }).collect())
    }

    pub fn set_dev_mode(&mut self, on: bool, now_ms: f64) -> bool {
        if !self.set_setting(Setting::DevMode(on)) {
            return false;
        }
        rustradar_backend::devlog::set_dev_mode(on);
        self.set_open(Open::Dev, on);
        if !on {
            self.dev_ask(Ask::Reset, now_ms);
        }
        true
    }

    pub fn dev_ask(&mut self, ask: Ask, now_ms: f64) -> bool {
        let view = self.controller.view();
        let here = [view.longitude, view.latitude];
        match ask {
            Ask::Launch { rocket, pad } => {
                let (rocket, length_m, diameter_m) = ROCKETS[rocket.min(ROCKETS.len() - 1)];
                // (only the realistic map has rockets)
                self.set_basemap(Basemap::Realistic, now_ms);
                if let Some([lon, lat]) = pad {
                    self.controller.fly_to(lon, lat, Some(13.0), now_ms);
                }
                self.dev.launches = Some(Arc::new([Launch {
                    name: format!("{rocket} | Test launch"),
                    rocket: rocket.into(),
                    net_ms: now_ms + COUNTDOWN_S * 1000.0,
                    precision: Precision::Minute,
                    status: Status::Go,
                    pad: pad.unwrap_or(here),
                    length_m,
                    diameter_m,
                    orbit: "LEO".into(),
                }]));
            }
            Ask::Skip(s) => {
                let Some(launch) = self.dev.launches.as_ref().map(|l| l[0].clone()) else { return false };
                self.dev.launches = Some(Arc::new([Launch { net_ms: now_ms - s * 1000.0, ..launch }]));
            }
            Ask::EndLaunch => self.dev.launches = None,
            Ask::Weather(sky) => self.dev.weather = sky,
            Ask::Storm(on) => self.dev.storm = on.then(|| storm(here)),
            Ask::Aurora(on) => self.dev.aurora = on.then(aurora),
            Ask::Sun(sun) => {
                set_shift_ms(0.0);
                if let Some(shift) = sun.and_then(|s| shift_to(s, now_ms, view.latitude, view.longitude)) {
                    set_shift_ms(shift);
                }
            }
            Ask::SunBy(hours) => set_shift_ms(rustradar_core::sun::shift_ms() + hours * 60.0 * MINUTE_MS),
            Ask::DemoTrains(true) if self.dev.demo.is_none() => {
                self.select_train(None, now_ms);
                self.trains = Trains::demo();
                self.dev.demo = Some(std::mem::replace(&mut self.persisted.settings.mode, Mode::Trains));
            }
            Ask::DemoTrains(false) => {
                if let Some(mode) = self.dev.demo.take() {
                    self.select_train(None, now_ms);
                    self.trains = Trains::default();
                    self.persisted.settings.mode = mode;
                }
            }
            Ask::DemoTrains(true) => return false,
            Ask::UpdateNotice(on) => {
                // (never in the place of a real one)
                if self.update_ready.as_deref().is_none_or(|v| v == UPDATE) {
                    self.update_ready = on.then(|| UPDATE.into());
                }
            }
            Ask::MapError => self.dev.break_map = true,
            Ask::EveryFrame(on) => self.dev.every_frame = on,
            Ask::Reset => {
                self.dev_ask(Ask::DemoTrains(false), now_ms);
                self.dev_ask(Ask::UpdateNotice(false), now_ms);
                set_shift_ms(0.0);
                self.dev = Dev { drawing: std::mem::take(&mut self.dev.drawing), ..Dev::default() };
            }
        }
        true
    }

    /// The test of the update notice is on.
    pub fn dev_update(&self) -> bool {
        self.update_ready.as_deref() == Some(UPDATE)
    }
}

#[cfg(test)]
mod tests {
    use rustradar_scene::camera::ViewState;

    use super::*;
    use crate::scene_builder::SceneBuilder;
    use crate::state::{Action, Startup};

    /// 2026-06-21 10:00 UTC.
    const NOW: f64 = 1_782_036_000_000.0;

    #[test]
    fn dev_mode_puts_tests_on_the_map_and_takes_them_with_it() {
        let view = ViewState { longitude: 18.0, latitude: 59.3, zoom: 11.0, ..ViewState::INITIAL };
        let mut s = AppState::new(Startup::default(), None, None, None, view, [1440.0, 900.0]);
        assert!(s.apply(Action::Set(Setting::DevMode(true)), NOW));
        assert!(s.shortcuts.dev_open(), "the panel opens");
        assert_eq!(s.dev_inset(), [theme::DEV_WIDTH, 0.0]);
        // chosen weather hides the real sky's things, never the tests
        for ask in [Ask::Launch { rocket: 0, pad: None }, Ask::Weather(Some(Sky::Rain)), Ask::Storm(true), Ask::Aurora(true), Ask::DemoTrains(true), Ask::UpdateNotice(true), Ask::Sun(Some(Sun::Midnight))] {
            assert!(s.apply(Action::Dev(ask), NOW), "{ask:?}");
        }
        assert!(s.apply(Action::Dev(Ask::Skip(150.0)), NOW));
        let scene = SceneBuilder::default().build(&mut s, crate::state::Clocks { local_ms: NOW, feed_ms: NOW }, 1.0);
        let launch = scene.launches.0.expect("a launch")[0].clone();
        assert_eq!((launch.pad, launch.net_ms), ([18.0, 59.3], NOW - 150_000.0));
        assert!(scene.sky.weather.is_some() && scene.lightning.0.is_some());
        let oval = scene.aurora.0.expect("the lights");
        assert_eq!((oval[(90 + 67) * 360], oval[90 * 360]), (100, 0));
        assert!(sun_direction(NOW)[0] < 0.0, "night at 0° E at ten in the morning");
        assert_eq!((s.persisted.settings.mode, s.dev_update(), s.persisted.settings.sky), (Mode::Trains, true, Sky::Live));

        assert!(s.apply(Action::Set(Setting::DevMode(false)), NOW));
        assert!(!s.shortcuts.dev_open() && s.dev.launches.is_none() && s.dev.storm.is_none() && !s.dev_update());
        assert_eq!((s.persisted.settings.mode, rustradar_core::sun::shift_ms()), (Mode::Aircraft, 0.0));
        assert!(!s.apply(Action::Open(Open::Dev, false), NOW));
    }

    #[test]
    fn the_sun_goes_where_it_is_sent() {
        let up = |sun, lat| shift_to(sun, NOW, lat, 18.0).map(|ms| local_sun(sun_direction(NOW + ms), lat, 18.0)[2]);
        assert!(up(Sun::Rise, 59.3).expect("it rises").abs() < 0.01 && up(Sun::Set, 59.3).expect("it sets").abs() < 0.01);
        assert!(up(Sun::Noon, 59.3).expect("noon") > 0.8 && up(Sun::Midnight, 59.3).expect("midnight") < -0.1);
        assert_eq!(up(Sun::Set, 80.0), None, "the midnight sun");
    }

    #[test]
    fn a_seconds_frames_are_kept() {
        let mut dev = Dev::default();
        (0..100).for_each(|n| dev.frame(Frame { at_ms: f64::from(n) * 20.0, ..Frame::default() }));
        assert_eq!(dev.frames.len(), 50);
    }
}
