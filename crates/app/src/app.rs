//! The window and the frame loop (plan 2.1–2.2; doc 07 §11.4, §11.7).
//!
//! [`run`] makes the tokio runtime, the event loop and the wake, starts the backend, and runs the
//! winit loop. [`Engine`] draws one frame, the same in the window and in the headless path:
//!
//! ```text
//! 1 clocks   local now; the feed clock from the motion model
//! 2 poll     the backend's events, every part's answers and due requests (state::AppState::poll)
//! 3 camera   the running transition, the follow lock (state::AppState::advance_camera)
//! 4 scene    when due (scene_builder::Pacer) the whole of it or what moves in it, whole when
//!            forced: scene_builder → SceneInput → MapRenderer
//! 5 ui       the egui pass, its actions applied
//! 6 render   the map's passes and the composite onto the surface, egui on top; submit
//! 7 schedule draw again at once while a transition, a gesture or an egui animation runs, else
//!            by the next scene refresh, egui's repaint delay or a state deadline
//! ```

use std::sync::Arc;
use std::sync::mpsc::{self, Sender};
use std::time::{Duration, Instant};

use rustradar_backend::{Backend, BackendEvent, Dirs, Wake};
use rustradar_core::geo::{Basemap, meters_per_pixel, middle, set_middle};
use rustradar_core::theme::Case;
use rustradar_map::renderer::{MapError, Retry};
use rustradar_map::{Gpu, MapRenderer};
use rustradar_scene::camera::ViewState;
use tokio::runtime::Handle;
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopBuilder};
#[cfg(target_os = "linux")]
use winit::platform::wayland::WindowAttributesExtWayland;
use winit::window::{Window, WindowAttributes, WindowId};

use crate::input::{self, KeyGate, MapInput};
use crate::native::Native;
use crate::requests::{self, Requests, WakeLatch};
use crate::scene_builder::{Pacer, Refresh, SceneBuilder};
use crate::state::dev::{Drawing, Frame};
use crate::state::pick::pick_at;
use crate::state::{Action, AppState, Clock};
use crate::ui::themed::{self, Themed};
use crate::ui::{dev_panel, hover_card, keys_dialog, map_error, shell, shortcuts, speed_legend, theme, toast, tooltip};
use crate::{Options, images, platform, tile_fetcher};

type Error = Box<dyn std::error::Error>;

/// What reaches the event loop from other threads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UserEvent {
    /// A request finished, a stream delivered, the backend has an event: draw a frame and poll.
    Wake,
    /// An update has taken over (the new version relaunched, or its installer started): close the
    /// app (P3).
    Exit,
}

/// The window's size before it is maximised (doc 07 §5.2, §11.7), CSS pixels.
pub const WINDOW_SIZE: [f64; 2] = [1440.0, 900.0];
/// The smallest the window may be made.
pub const WINDOW_MIN_SIZE: [f64; 2] = [900.0, 600.0];

/// The main window as the Tauri build opened it (doc 07 §11.7): titled `RustRadar`, 1440 × 900,
/// at least 900 × 600, maximised, and hidden until its first frame is drawn (no flash of an empty
/// window). `--size` sets the inner size instead of maximising.
pub fn window_attributes(options: &Options) -> WindowAttributes {
    let attributes = Window::default_attributes().with_title("RustRadar").with_visible(false);
    // A phone's window is its screen. iOS would make the UIWindow the size asked for (winit sets
    // its frame from `inner_size`), so a 1440 × 900 point window would put the desktop layout on
    // an iPhone; ask for no size there and on Android.
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let attributes = {
        let size = options.size.map_or(WINDOW_SIZE, |[w, h]| [f64::from(w), f64::from(h)]);
        attributes
            .with_inner_size(LogicalSize::new(size[0], size[1]))
            .with_min_inner_size(LogicalSize::new(WINDOW_MIN_SIZE[0], WINDOW_MIN_SIZE[1]))
            .with_maximized(options.size.is_none())
    };
    #[cfg(any(target_os = "ios", target_os = "android"))]
    let _ = options;
    // The app id the Linux packages' .desktop file names in StartupWMClass (platform/linux,
    // item P7): X11's WM_CLASS and Wayland's app_id are `rustradar`, the binary's name, as the
    // Tauri window's were.
    #[cfg(target_os = "linux")]
    let attributes = attributes.with_name("rustradar", "rustradar");
    // The title bar's and the taskbar's icon on Windows: the executable's own, icon group 32512 that
    // build.rs embeds (tauri-build's id, item P5), as the Tauri window showed it.
    #[cfg(target_os = "windows")]
    let attributes = {
        use winit::platform::windows::{IconExtWindows, WindowAttributesExtWindows};
        let icon = || winit::window::Icon::from_resource(32512, None).ok();
        attributes.with_window_icon(icon()).with_taskbar_icon(icon())
    };
    attributes
}

/// Starts the backend (`Backend::start`, doc 07 §10.1) in `dirs`, or explains in the log why the
/// app goes on without it (no folders, no HTTP client): the map still runs, without feeds.
pub fn start_backend(dirs: Option<Dirs>, rt: &Handle, events: Sender<BackendEvent>, wake: Wake) -> Option<Backend> {
    let Some(dirs) = dirs else {
        log::error!("this system names no cache or config folder: running without the backend");
        return None;
    };
    match Backend::start(dirs, rt.clone(), events, wake) {
        Ok(backend) => Some(backend),
        Err(e) => {
            log::error!("the backend did not start, running without it: {e}");
            None
        }
    }
}

/// What a frame leaves for the scheduler (plan 2.2 step 7).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Next {
    /// Draw again at once: a camera transition, a gesture or an egui animation runs.
    pub now: bool,
    /// Else draw again by this local time (Unix ms; infinite when nothing is due).
    pub at_ms: f64,
}

/// How often the picture is drawn at most for what moves by itself while the window is behind another
/// (a transition, a drag and the UI's animations are drawn as ever).
const BEHIND_FRAME_MS: f64 = 50.0;

/// Everything that draws a frame: the state, the scene builders, the map, egui.
pub struct Engine {
    pub state: AppState,
    pub scene: SceneBuilder,
    pub pacer: Pacer,
    pub map: MapRenderer,
    pub input: MapInput,
    pub egui: egui::Context,
    egui_renderer: egui_wgpu::Renderer,
    /// The scale factor and basemap the last scene was built for.
    built_for: Option<(f64, Basemap)>,
    /// The error card's Retry asked for a new device after a loss ([`Self::take_rebuild`], B9).
    rebuild: bool,
    /// A rebuild was already asked for the loss the map has now: a second loss in a row waits
    /// for Retry with the card up (plan 2.2: the card shows only if the rebuilt map fails too).
    rebuilt_for_loss: bool,
    /// Whether [`Self::frame`] draws and submits its picture (the default). The headless path
    /// turns it off for the frames whose picture nobody reads while the map's work comes in (P1):
    /// such a frame still polls, builds the scene, runs egui (its textures kept) and prepares the
    /// map, so the layers take their tiles in as a drawn frame does, without the map pass that
    /// costs seconds on a software rasteriser.
    pub draw: bool,
    /// Another app is the active one: what moves by itself (the aircraft, the cars, the rain) is
    /// drawn every [`BEHIND_FRAME_MS`] at most.
    pub behind: bool,
    /// Whether the UI pass draws the shell and takes the page's keys (`ui::shell`, U6). The window
    /// turns it on; it is off by default, so the headless shots and the tests of the map draw the
    /// map alone, as they were written to (the error card and the map's tooltip are drawn either
    /// way).
    pub shell: bool,
    /// The platform's own interface, drawn over the window in the shell's place (`native`).
    pub native: Option<Native>,
    /// The theme drawn by egui where there is no native interface.
    themed: Themed,
    middle: Middle,
    /// The last frame's camera, and when it last moved, ms.
    camera: (rustradar_scene::camera::ViewState, f64),
    /// When the last frame asked for the next, and when one last came sooner (something arrived), ms.
    asked_ms: f64,
    arrived_ms: f64,
}

/// While tiles are due or their detail changes, every picture this long after some came or the camera
/// moved (one takes in only a few), ms.
const ARRIVING_MS: f64 = 10_000.0;

/// How fast the realistic water's swell runs (`lib/seen_ground.wgsl`), Mercator metres a second.
const SWELL_M_S: f64 = 16.4;

/// The map sharpens again this long after the camera stops, ms.
const SHARPEN_MS: f64 = 150.0;

/// How long the map takes into the open space of another arrangement of the panels, ms.
const MIDDLE_MS: f64 = 350.0;

/// The map's centre on its way into the open space beside the theme's panels.
#[derive(Default)]
struct Middle {
    /// What it was worked out for.
    of: Option<(Case, String)>,
    from: [f64; 2],
    to: [f64; 2],
    since_ms: f64,
    /// The theme's colour around the globe.
    space: [u8; 3],
}

impl Middle {
    /// Moves it for `state` at local time `now_ms`; returns whether it moved.
    fn step(&mut self, state: &AppState, now_ms: f64) -> bool {
        let of = (state.case(), state.persisted.settings.theme.to_string());
        if self.of.as_ref() != Some(&of) {
            // at once in a window just opened or resized
            let resized = self.of.as_ref().is_none_or(|(case, _)| case.size != of.0.size);
            self.of = Some(of);
            self.from = middle();
            self.to = state.map_middle();
            let [r, g, b, _] = state.look().space.0;
            self.space = [r, g, b];
            self.since_ms = if resized { f64::NEG_INFINITY } else { now_ms };
        }
        let left = (1.0 - (now_ms - self.since_ms) / MIDDLE_MS).clamp(0.0, 1.0).powi(3);
        set_middle([0, 1].map(|i| self.to[i] + (self.from[i] - self.to[i]) * left))
    }
}

impl Engine {
    /// An engine drawing onto surfaces of `surface_format` (prefer a non-sRGB one: the map's and
    /// egui's colours are gamma-space values).
    pub fn new(gpu: &Gpu, surface_format: wgpu::TextureFormat, mut state: AppState) -> Self {
        let egui = egui::Context::default();
        theme::apply(&egui);
        let themed = Themed::new(&egui);
        let map = MapRenderer::new(gpu, surface_format);
        let camera = (state.controller.view(), f64::NEG_INFINITY);
        // the ground under the camera with the terrain on: Mapterhorn's tiles through the map's
        // fetcher (whichever it is handed later) and worker pool (Z4)
        state.camera.set_ground_tiles(map.tiles().clone());
        Engine {
            state,
            scene: SceneBuilder::default(),
            pacer: Pacer::default(),
            map,
            input: MapInput::default(),
            // egui feathers its own edges; it draws after the map's MSAA resolve
            egui_renderer: egui_wgpu::Renderer::new(&gpu.device, surface_format, egui_wgpu::RendererOptions::default()),
            egui,
            built_for: None,
            rebuild: false,
            rebuilt_for_loss: false,
            draw: true,
            behind: false,
            shell: false,
            native: None,
            themed,
            middle: Middle::default(),
            camera,
            asked_ms: f64::NEG_INFINITY,
            arrived_ms: f64::NEG_INFINITY,
        }
    }

    /// Whether the window must open a new device and call [`Self::rebuild`] before it draws
    /// (B9), and takes the ask: at once when the map's device is lost (plan 2.2), once for that
    /// loss; again when the error card's Retry asks for one. The window asks before each frame.
    pub fn take_rebuild(&mut self) -> bool {
        match self.map.error() {
            Some(error) if error.lost && !self.rebuilt_for_loss => {
                self.rebuilt_for_loss = true;
                self.rebuild = true;
            }
            Some(_) => {}
            None => self.rebuilt_for_loss = false,
        }
        std::mem::take(&mut self.rebuild)
    }

    /// Remakes everything of the engine that lived on the old device on `gpu` (B9): the map
    /// ([`MapRenderer::rebuild`], which keeps its scene, camera and tiles) and egui's renderer, with
    /// a fresh egui context, since a context sends its font atlas whole only once. The window
    /// makes its `egui_winit::State` again on [`Self::egui`].
    pub fn rebuild(&mut self, gpu: &Gpu, surface_format: wgpu::TextureFormat) {
        self.map.rebuild(gpu, surface_format);
        self.egui_renderer = egui_wgpu::Renderer::new(&gpu.device, surface_format, egui_wgpu::RendererOptions::default());
        self.egui = egui::Context::default();
        theme::apply(&self.egui);
        self.themed = Themed::new(&self.egui);
        self.pacer.force();
    }

    /// The map's share of a window event (after egui has seen it): the controller's gestures unless
    /// egui wants the pointer. Returns whether to draw a frame.
    pub fn window_event(&mut self, event: &WindowEvent, scale_factor: f64, local_ms: f64) -> bool {
        let Some(event) = input::map_event(event, scale_factor) else { return false };
        // by where the pointer is now: egui's own verdict is from where it last heard of it
        let at = match event {
            input::MapEvent::Touch { phase: input::Phase::Started, at, .. } => Some(at),
            _ => self.input.pointer(),
        };
        let egui_wants_pointer = self.egui.egui_is_using_pointer() || at.is_some_and(|at| self.ui_at(at));
        let held = self.input.dragging();
        let draw = self.input.handle(event, egui_wants_pointer, &mut self.state.controller, local_ms);
        // a press the map took: what it is on, for the click that may follow (A9, `_onPointerDown`)
        if !held && self.input.dragging() {
            let at = match event {
                input::MapEvent::Touch { at, .. } => Some(at),
                _ => self.input.pointer(),
            };
            if let Some(at) = at {
                self.state.pick_press(self.map.scene(), at);
            }
        }
        match event {
            // (come into the window it needs its cursor)
            input::MapEvent::PointerMoved(to) => draw || at.is_none() || self.shows_mouse(to),
            _ => draw,
        }
    }

    /// Whether one of egui's areas is at `at` (not egui's root background, which spans the whole
    /// window under the map's UI).
    fn ui_at(&self, [x, y]: [f64; 2]) -> bool {
        self.egui.layer_id_at(egui::pos2(x as f32, y as f32)).is_some_and(|layer| layer.order != egui::Order::Background)
    }

    /// Whether the mouse moved to `at` changes the picture: something of the UI or of the map's is or
    /// was under it.
    fn shows_mouse(&self, at: [f64; 2]) -> bool {
        if self.ui_at(at) || self.egui.egui_wants_pointer_input() {
            return true;
        }
        let covered = self.native.as_ref().is_some_and(|n| n.covered);
        let (view, size) = (self.state.controller.view(), self.state.controller.size());
        !covered && !self.input.dragging() && (self.state.pick.hovering() || pick_at(self.map.scene(), &view, size, at).is_some())
    }

    /// One frame onto `surface` (`surface_size` device pixels, `scale_factor` of them per CSS
    /// pixel) at the local time `local_ms`, egui's events in `raw_input`. Returns egui's platform
    /// output (cursor, clipboard, links) and when to draw next.
    pub fn frame(
        &mut self,
        gpu: &Gpu,
        surface: &wgpu::TextureView,
        surface_size: [u32; 2],
        scale_factor: f64,
        mut raw_input: egui::RawInput,
        local_ms: f64,
    ) -> (egui::PlatformOutput, Next) {
        // (a timer may be a little early)
        if local_ms + 5.0 < self.asked_ms {
            self.arrived_ms = local_ms;
        }
        // the native interface's taps since the last frame, drawn by this one
        if self.native.as_mut().is_some_and(|n| n.take_commands(&mut self.state, local_ms)) {
            self.pacer.force();
        }
        let started = Instant::now();
        // 2 poll
        let mut wants = self.state.poll(local_ms);
        // 3 camera: on a canvas of the surface's size in CSS pixels
        let size = [f64::from(surface_size[0].max(1)) / scale_factor, f64::from(surface_size[1].max(1)) / scale_factor];
        if self.state.controller.size() != size {
            self.state.controller.set_size(size);
            self.pacer.force();
        }
        // the map in the open space beside the panels
        let gliding = self.shell && self.middle.step(&self.state, local_ms);
        wants.scene |= gliding;
        // the click and double click whose 300 ms are up, before the camera moves (B8)
        self.input.update(&mut self.state.controller, local_ms);
        // following a train or ship: flown to, then kept in the middle where it was last drawn
        let vehicle = self.scene.vehicle_at(&self.state);
        self.state.follow_vehicle(vehicle, local_ms);
        self.state.aim_at_rocket(|pad| self.map.scene().stands_on.at(pad), local_ms);
        let (_, camera_wants) = self.state.advance_camera(local_ms);
        wants.merge(camera_wants);
        // hover and clicks against the scene the map draws, before the scene refresh (A9): a new
        // highlight or selection refreshes it now
        let pointer = self.input.pointer().filter(|&at| !self.ui_at(at) && !self.native.as_ref().is_some_and(|n| n.covered));
        let clicks = self.input.take_clicks();
        let picked = self.state.pick_frame(self.map.scene(), pointer, self.input.dragging(), &clicks, local_ms);
        wants.merge(picked);

        let polled = Instant::now();
        // 4 scene: on its waits, or whole now when something changed
        let view = self.state.controller.view();
        let built_for = (scale_factor, self.state.basemap());
        if wants.scene || self.built_for != Some(built_for) {
            self.pacer.force();
        }
        self.map.set_camera(view, size);
        // on the Mac the realistic map is less sharp while the camera moves, but not all along a ride
        if self.camera.0 != view {
            let riding = self.state.controller.locked() && !self.state.controller.is_dragging();
            self.camera = (view, if riding { self.camera.1 } else { local_ms });
        }
        let moving = cfg!(target_os = "macos") && local_ms - self.camera.1 < SHARPEN_MS;
        self.map.set_moving(moving);
        if self.map.needs_refresh() {
            self.pacer.force();
        }
        let waits = self.scene.waits(&view, self.state.locked_steady(local_ms));
        if let Some(refresh) = self.pacer.due(local_ms, waits) {
            let clocks = self.state.clocks(local_ms);
            let mut scene = match refresh {
                Refresh::Whole => self.scene.build(&mut self.state, clocks, scale_factor),
                Refresh::Vehicles => self.scene.step(&mut self.state, clocks),
            };
            if self.shell {
                scene.space = self.middle.space;
            }
            self.map.update(scene);
            self.built_for = Some(built_for);
        }

        let built = Instant::now();
        // 5 ui
        if self.state.shortcuts.dev_open() {
            self.state.dev.drawing = Drawing {
                gpu: gpu.describe(),
                surface: surface_size,
                map: self.map.target().size(),
                scale: scale_factor,
                samples: self.map.samples(),
                layers: self.map.layer_names().len(),
                pending: self.map.pending_layers(),
            };
        }
        // egui draws twice more after any input: of the mouse alone it hears only over its own areas
        if let Some(at) = self.input.pointer()
            && raw_input.events.iter().all(|e| matches!(e, egui::Event::PointerMoved(_)))
        {
            raw_input.events.clear();
            let to = egui::pos2(at[0] as f32, at[1] as f32);
            if (self.ui_at(at) || self.egui.egui_wants_pointer_input()) && self.egui.pointer_latest_pos() != Some(to) {
                raw_input.events.push(egui::Event::PointerMoved(to));
            }
        }
        let mut actions = Vec::new();
        let adapter = gpu.adapter.get_info();
        let map = &mut self.map;
        let mut retry = None;
        let draw_shell = self.shell;
        let native = self.native.is_some();
        // the hovered aircraft's card with the shell (U18), read before the pass: reading the
        // hover loader's cache refreshes its recency
        let card = if draw_shell { self.state.hover_card(local_ms) } else { None };
        let picked_at = if draw_shell && self.state.layout().panels.iter().any(|p| p.at.beside.is_some()) {
            let clocks = self.state.clocks(local_ms);
            self.scene.picked_at(&mut self.state, clocks)
        } else {
            None
        };
        let themed = &mut self.themed;
        themed.at = picked_at;
        let mut output = self.egui.run_ui(raw_input, |ui| {
            if draw_shell && native {
                native_pass(ui, &self.state, local_ms, &mut actions);
            } else if draw_shell {
                ui_pass(ui, &self.state, themed, local_ms, &mut actions);
            }
            // the native interface says all this itself
            if native {
                return;
            }
            // deck's tooltip at the pointer, over the map and under the panels (T8)
            tooltip::ui(ui.ctx(), self.state.pick.tooltip());
            // the hover card by the pointer over an aircraft, over the map and under the panels
            // (with the shell only: the headless shots and the map's tests draw the map alone)
            hover_card::ui(ui.ctx(), card.as_ref());
            // over everything else: the card while an error stops the map (B9)
            retry = map_error::ui(ui.ctx(), map, Some(&adapter));
        });
        if draw_shell && !native {
            themed::recolour(&mut output.shapes, &self.state.look());
        }
        let mut applied = false;
        for action in actions {
            applied |= self.state.apply(action, local_ms);
        }
        // what an action changed is drawn by the next frame, at once (U6)
        if applied {
            self.pacer.force();
        }
        if self.native.as_mut().is_some_and(|n| std::mem::take(&mut n.retry_map)) && self.map.error().is_some() {
            retry = Some(self.map.retry());
        }
        // after a lost device the card's Retry asks the window for a new one (B9)
        if retry == Some(Retry::Rebuild) {
            self.rebuild = true;
        }
        let native_at = self.native.as_mut().map(|n| {
            if shell::take_focus_search(&self.egui) {
                n.focus_search();
            }
            let error = self.map.error().map(|e| (e.message.clone(), map_error::details(&e, Some(&adapter))));
            n.show(&self.state, local_ms, card.as_ref(), picked_at, error)
        });
        // what may take the keys as of this pass (B8; the keys dialog and the help turn the map's
        // shortcuts off: U6), and deck's cursor over the map (a pointing hand over anything
        // pickable: A9)
        let typing = self.egui.text_edit_focused();
        let shortcuts_off = self.state.shortcuts.shortcuts_off();
        self.input.set_key_gate(KeyGate { typing, ui_focused: self.egui.egui_wants_keyboard_input(), shortcuts_off });
        let mut platform_output = output.platform_output;
        self.input.set_cursor(&self.egui, &mut platform_output, &self.state.controller, self.state.pick.hovering());

        if std::mem::take(&mut self.state.dev.break_map) {
            self.map.report_error(MapError::new("A test from the developers' panel", "Nothing is wrong: Retry starts the map again."));
        }

        // 6 render
        let drawn = Instant::now();
        let repaint_delay = output.viewport_output.get(&egui::ViewportId::ROOT).map_or(Duration::MAX, |v| v.repaint_delay);
        self.render(gpu, surface, surface_size, output.shapes, output.textures_delta, output.pixels_per_point, local_ms);

        let ms = |from: Instant, to: Instant| (to - from).as_secs_f64() * 1000.0;
        self.state.dev.frame(Frame { at_ms: local_ms, state: ms(started, polled), scene: ms(polled, built), ui: ms(built, drawn), draw: ms(drawn, Instant::now()) });

        // 7 schedule
        let view = self.state.controller.view();
        let waits = self.scene.waits(&view, self.state.locked_steady(local_ms));
        let mut at_ms = self.pacer.next_due_ms(waits);
        if let Some(t) = wants.wake_at {
            at_ms = at_ms.min(t);
        }
        at_ms = at_ms.min(native_at.unwrap_or(f64::INFINITY));
        // the map sharp again
        if moving {
            at_ms = at_ms.min(self.camera.1 + SHARPEN_MS);
        }
        // a click or double click waiting out its 300 ms (B8)
        at_ms = at_ms.min(self.input.next_due_ms());
        if repaint_delay != Duration::MAX {
            at_ms = at_ms.min(local_ms + repaint_delay.as_secs_f64() * 1000.0);
        }
        // a layer's lights flashing: a frame at each flash's edge, steadily through a sweep
        if let Some(t) = self.map.next_frame_ms(local_ms) {
            at_ms = at_ms.min(t);
        }
        if self.map.pending() {
            // tiles and textures on their way: their answers wake the loop too, but look again soon
            let arriving = local_ms - self.arrived_ms.max(self.camera.1) < ARRIVING_MS;
            at_ms = at_ms.min(if arriving { local_ms } else { local_ms + 50.0 });
        }
        // the realistic map's water: a picture for each half pixel its swell runs, 20 a second at most
        if self.state.basemap() == Basemap::Realistic {
            at_ms = at_ms.min(local_ms + (500.0 * meters_per_pixel(view.zoom, 0.0) / SWELL_M_S).max(50.0));
        }
        // every frame while the rain falls (R11) or the camera moves by itself (onto the ground under it)
        if self.map.animating() || gliding || self.camera.1 == local_ms || (self.state.dev.every_frame && self.state.shortcuts.dev_open()) {
            at_ms = local_ms;
        }
        if self.behind {
            at_ms = at_ms.max(local_ms + BEHIND_FRAME_MS);
        }
        // Retry cleared the error: the map draws again in the next frame
        let retried = retry == Some(Retry::Redraw);
        let now = self.state.controller.in_transition() || self.state.controller.is_dragging() || repaint_delay.is_zero() || retried || self.rebuild;
        self.asked_ms = if now { local_ms } else { at_ms };
        (platform_output, Next { now, at_ms })
    }

    /// Step 6: the map's passes and egui's onto `surface`, submitted.
    #[allow(clippy::too_many_arguments)]
    fn render(
        &mut self,
        gpu: &Gpu,
        surface: &wgpu::TextureView,
        surface_size: [u32; 2],
        shapes: Vec<egui::epaint::ClippedShape>,
        mut textures: egui::TexturesDelta,
        pixels_per_point: f32,
        local_ms: f64,
    ) {
        let (device, queue) = (&gpu.device, &gpu.queue);
        if !self.draw {
            // an undrawn frame (headless, P1): egui's textures and the map's uploads only, the
            // uploads sent at once rather than piling up for the next drawn frame
            for (id, deltas) in textures.set.drain() {
                for delta in &deltas {
                    self.egui_renderer.update_texture(device, queue, id, delta);
                }
            }
            self.map.prepare(gpu, local_ms);
            queue.submit(std::iter::empty::<wgpu::CommandBuffer>());
            for id in textures.free.drain() {
                self.egui_renderer.free_texture(&id);
            }
            return;
        }
        let primitives = self.egui.tessellate(shapes, pixels_per_point);
        let screen = egui_wgpu::ScreenDescriptor { size_in_pixels: surface_size, pixels_per_point };
        // TexturesDelta asserts on drop that both lists were drained
        for (id, deltas) in textures.set.drain() {
            for delta in &deltas {
                self.egui_renderer.update_texture(device, queue, id, delta);
            }
        }
        self.map.prepare(gpu, local_ms);
        let mut encoder = device.create_command_encoder(&wgpu::CommandEncoderDescriptor { label: Some("frame") });
        // egui's own command buffers go first (spike pitfall 5)
        let mut commands = self.egui_renderer.update_buffers(device, queue, &mut encoder, &primitives, &screen);
        self.map.draw(gpu, &mut encoder, surface, surface_size);
        if !primitives.is_empty() {
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("ui"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: surface,
                        depth_slice: None,
                        resolve_target: None,
                        ops: wgpu::Operations { load: wgpu::LoadOp::Load, store: wgpu::StoreOp::Store },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            self.egui_renderer.render(&mut pass, &primitives, &screen);
        }
        commands.push(encoder.finish());
        queue.submit(commands);
        for id in textures.free.drain() {
            self.egui_renderer.free_texture(&id);
        }
    }
}

/// The UI pass: what egui draws over the map (the shell and the page's keys, U6) at local time
/// `local_ms`, and the actions it asks for.
fn ui_pass(ui: &mut egui::Ui, state: &AppState, themed: &mut Themed, local_ms: f64, actions: &mut Vec<Action>) {
    // the page's keys and the theme's panels
    let sheet_height = themed.ui(ui.ctx(), state, local_ms, actions);
    // the speed map's legend along the bottom of the map, under the panels (T4's data)
    speed_legend::ui(ui.ctx(), state, sheet_height);
    // the update offer at the bottom left, over the panels (U20)
    toast::ui(ui.ctx(), state);
    // the modal dialogs over everything: the shortcuts' help and the keys (U17)
    shortcuts::ui(ui.ctx(), state, actions);
    keys_dialog::ui(ui.ctx(), state, actions);
    // the developers' panel, right, over the rest in dev mode (U20)
    dev_panel::ui(ui.ctx(), state, local_ms, actions);
}

/// The UI pass under a native interface (`native`): the page's keys, and the developers' panel.
fn native_pass(ui: &mut egui::Ui, state: &AppState, local_ms: f64, actions: &mut Vec<Action>) {
    shell::keys(ui.ctx(), state, actions);
    dev_panel::ui(ui.ctx(), state, local_ms, actions);
}

/// The window's native view, as a platform's interface draws over it: iOS's `UIView`, macOS's
/// `NSView`, Windows's `HWND`; null elsewhere.
fn native_view(window: &Window) -> *mut std::ffi::c_void {
    use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match window.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::UiKit(h)) => h.ui_view.as_ptr(),
        Ok(RawWindowHandle::AppKit(h)) => h.ns_view.as_ptr(),
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get() as *mut std::ffi::c_void,
        _ => std::ptr::null_mut(),
    }
}

/// Opens the window and runs until it is closed.
pub fn run(options: Options) -> Result<(), Error> {
    run_with(EventLoop::<UserEvent>::with_user_event(), options)
}

/// Like [`run`], for platforms that set the event loop up first (Android).
pub fn run_with(mut builder: EventLoopBuilder<UserEvent>, options: Options) -> Result<(), Error> {
    // the runtime before the event loop, kept for the process's lifetime (plan 2.1)
    let rt = requests::runtime()?;
    // the keys inside the WinUI interface
    #[cfg(windows)]
    winit::platform::windows::EventLoopBuilderExtWindows::with_msg_hook(&mut builder, crate::native::windows::message);
    let event_loop = builder.build()?;
    let latch = WakeLatch::default();
    let proxy = event_loop.create_proxy();
    let wake = latch.wake_with(move || proxy.send_event(UserEvent::Wake).is_ok());
    // the activity for the phone glue (logcat, folders, insets, keyboard, back), before the
    // folders are read
    #[cfg(target_os = "android")]
    platform::android::init(winit::platform::android::EventLoopExtAndroid::android_app(&event_loop), wake.clone());
    let (events, events_rx) = mpsc::channel();
    // Android's update notice reaches the toast through the backend's queue (P4)
    #[cfg(target_os = "android")]
    let notice = rustradar_backend::Notifier::new(events.clone(), wake.clone());
    // the desktop's update watch reaches the toast through the same queue (P3)
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    let update_notice = rustradar_backend::Notifier::new(events.clone(), wake.clone());
    let backend = start_backend(platform::dirs(), rt.handle(), events, wake.clone());
    // Android: the latest release's APK looked for now and every hour (P4)
    #[cfg(target_os = "android")]
    crate::update::android::start(backend.as_ref(), notice);
    // the desktop's update: the launch's check (the main window waits for it; a splash while an
    // update installs), the hourly watch, and the app closed once an update takes over (P3)
    let launch = crate::update::splash::Launch::start(options.updated, rt.handle(), wake.clone());
    #[cfg(not(any(target_os = "android", target_os = "ios")))]
    {
        let exit = event_loop.create_proxy();
        crate::update::install::on_exit(move || {
            let _ = exit.send_event(UserEvent::Exit);
        });
        crate::update::install::start_watch(rt.handle(), update_notice);
    }
    let requests = Requests::new(rt.handle().clone(), wake);
    let view = options.view.unwrap_or(ViewState::INITIAL);
    let mut state = AppState::new(options.startup(), backend, Some(requests), Some(events_rx), view, WINDOW_SIZE);
    // --set: settings for this run only, none saved (F3)
    crate::cli::seed(&mut state, &options.set);
    // times without a zone in the system's (today: the browser's); shots keep UTC (item F1)
    state.viewer_clocks = rustradar_core::time::Clocks::new(&platform::time_zone());
    // a version an earlier activity of this process found (the toast's `pending_update`; P4)
    #[cfg(target_os = "android")]
    {
        state.update_ready = crate::update::android::pending_update();
    }
    let clock = options.now_ms.map_or_else(Clock::system, Clock::starting_at);
    event_loop.set_control_flow(ControlFlow::Wait);
    let mut app = App { options, clock, latch, state: Some(state), view: None, next: None, error: None, launch };
    event_loop.run_app(&mut app)?;
    app.error.map_or(Ok(()), Err)
}

struct App {
    options: Options,
    clock: Clock,
    latch: WakeLatch,
    /// The state until the window (and its engine) exists.
    state: Option<AppState>,
    view: Option<View>,
    /// What the last frame asked for.
    next: Option<Next>,
    /// Why start-up failed, reported once the loop has exited.
    error: Option<Error>,
    /// The launch's update check and its splash while they hold the main window back (P3).
    launch: Option<crate::update::splash::Launch>,
}

/// Everything tied to the window.
struct View {
    window: Arc<Window>,
    gpu: Gpu,
    /// `None` while suspended: Android takes the native window away then.
    surface: Option<wgpu::Surface<'static>>,
    config: wgpu::SurfaceConfiguration,
    engine: Engine,
    egui_input: egui_winit::State,
}

impl View {
    fn new(event_loop: &ActiveEventLoop, options: &Options, state: AppState) -> Result<Self, Error> {
        let window = Arc::new(event_loop.create_window(window_attributes(options))?);
        // the GL backend needs the display connection up front (Wayland above all)
        let instance = wgpu::Instance::new(wgpu::InstanceDescriptor::new_with_display_handle_from_env(Box::new(
            event_loop.owned_display_handle(),
        )));
        let surface = instance.create_surface(window.clone())?;
        let gpu = Gpu::for_surface(instance, &surface)?;
        let size = window.inner_size();
        let mut config = surface
            .get_default_config(&gpu.adapter, size.width.max(1), size.height.max(1))
            .ok_or("the graphics adapter cannot present to this window")?;
        // a gamma-space format keeps the CSS colours and egui's blending exact (plan 1.4.1)
        let formats = surface.get_capabilities(&gpu.adapter).formats;
        config.format = formats.iter().copied().find(|f| !f.is_srgb()).unwrap_or(config.format);
        // HDR on Apple's screens, in the same gamma-space values going on past 1 (extended sRGB)
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        if surface.get_capabilities(&gpu.adapter).color_spaces(wgpu::TextureFormat::Rgba16Float).contains(wgpu::SurfaceColorSpaces::EXTENDED_SRGB) {
            config.format = wgpu::TextureFormat::Rgba16Float;
            config.color_space = wgpu::SurfaceColorSpace::ExtendedSrgb;
        }
        config.present_mode = wgpu::PresentMode::AutoVsync;
        surface.configure(&gpu.device, &config);
        let mut engine = Engine::new(&gpu, config.format, state);
        // the window draws the UI over the map (U6)
        engine.shell = true;
        // or the platform's own interface does, where there is one
        engine.native = engine.state.requests.as_ref().map(|r| r.wake()).and_then(|wake| Native::attach(native_view(&window), wake, toast::toast(&engine.egui)));
        engine.state.themes.windows = cfg!(windows) && engine.native.is_some();
        // the map's tiles: the --fixture folder's, else the network through the backend's cache (T1)
        tile_fetcher::connect(&mut engine.map, &engine.state);
        // remote pictures (photos, logos) through the backend's picture cache (U18)
        images::connect(&engine.egui, &engine.state);
        // the desktop's update toast: Restart installs the downloaded version and relaunches (P3)
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        crate::update::install::connect(&engine.egui);
        // Android's update toast: Download opens the newer release's APK (P4)
        #[cfg(target_os = "android")]
        crate::update::android::connect(&engine.egui);
        // wgpu's errors and a lost device stop the map with the error card, not the app (B9)
        engine.map.catch_errors(&gpu, engine.state.requests.as_ref().map(|r| r.wake()));
        let egui_input = egui_winit::State::new(
            engine.egui.clone(),
            egui::ViewportId::ROOT,
            &window,
            Some(window.scale_factor() as f32),
            window.theme(),
            Some(gpu.device.limits().max_texture_dimension_2d as usize),
        );
        log::info!("{}, {:?}, map MSAA x{}", gpu.describe(), config.format, engine.map.samples());
        Ok(View { window, gpu, surface: Some(surface), config, engine, egui_input })
    }

    fn resize(&mut self, width: u32, height: u32) {
        // a zero-sized surface (a minimised window) is invalid: keep the old one until it grows back
        if width == 0 || height == 0 {
            return;
        }
        self.config.width = width;
        self.config.height = height;
        if let Some(surface) = &self.surface {
            surface.configure(&self.gpu.device, &self.config);
        }
    }

    /// Draws a frame of `clock`'s time and presents it. `None` when there was nothing to draw onto
    /// (suspended, occluded, a surface being remade).
    fn redraw(&mut self, clock: Clock) -> Option<Next> {
        // the map's device lost: a new one before drawing (B9)
        if self.engine.take_rebuild() {
            self.rebuild();
        }
        let surface = self.surface.as_ref()?;
        let frame = match surface.get_current_texture() {
            wgpu::CurrentSurfaceTexture::Success(frame) | wgpu::CurrentSurfaceTexture::Suboptimal(frame) => frame,
            wgpu::CurrentSurfaceTexture::Outdated | wgpu::CurrentSurfaceTexture::Lost => {
                surface.configure(&self.gpu.device, &self.config);
                self.window.request_redraw();
                return None;
            }
            wgpu::CurrentSurfaceTexture::Timeout | wgpu::CurrentSurfaceTexture::Occluded => return None,
            wgpu::CurrentSurfaceTexture::Validation => {
                log::error!("surface texture validation error");
                return None;
            }
        };
        // read only now: the wait for the screen's next image differs from picture to picture
        let local_ms = clock.now_ms();
        let target = frame.texture.create_view(&Default::default());
        #[cfg_attr(not(target_os = "android"), allow(unused_mut))]
        let mut input = self.egui_input.take_egui_input(&self.window);
        // Android: the safe area and the soft keyboard's edits; whether back was pressed
        #[cfg(target_os = "android")]
        let back = crate::platform::android::before_frame(&self.engine.egui, &mut input, self.window.scale_factor() as f32);
        // how bright the screen goes now (it follows its brightness and the light in the room)
        #[cfg(target_os = "macos")]
        self.engine.map.set_headroom(surface.display_hdr_info(&self.gpu.adapter).headroom.and_then(|h| h.current).unwrap_or(1.0));
        #[cfg(target_os = "ios")]
        self.engine.map.set_headroom(crate::native::headroom());
        let size = [self.config.width, self.config.height];
        self.engine.behind = !(self.window.has_focus() || crate::platform::active());
        let (platform, next) = self.engine.frame(&self.gpu, &target, size, self.window.scale_factor(), input, local_ms);
        #[cfg(target_os = "android")]
        {
            // the focused text field mirrored to the keyboard; back closes the top card, else leaves
            crate::platform::android::after_frame(&self.engine.egui, &platform);
            if back && !self.engine.state.apply(Action::CloseTop, local_ms) {
                crate::platform::android::leave();
            }
        }
        self.egui_input.handle_platform_output(&self.window, platform);
        self.window.pre_present_notify();
        self.gpu.queue.present(frame);
        Some(next)
    }

    /// A new device for the map after the old one was lost (B9; plan 2.2): the adapter and device
    /// opened again on the window's surface, the surface configured on them, the engine's GPU parts
    /// and egui's window state made again. If no device opens, the map stays stopped with the card
    /// (its Retry tries again).
    fn rebuild(&mut self) {
        let Some(surface) = &self.surface else { return };
        match Gpu::for_surface(self.gpu.instance.clone(), surface) {
            Ok(gpu) => {
                surface.configure(&gpu.device, &self.config);
                self.engine.rebuild(&gpu, self.config.format);
                // the new egui context needs the picture loader again (U18)
                images::connect(&self.engine.egui, &self.engine.state);
                // and the update toast its Restart (P3) or Download (P4)
                #[cfg(not(any(target_os = "android", target_os = "ios")))]
                crate::update::install::connect(&self.engine.egui);
                #[cfg(target_os = "android")]
                crate::update::android::connect(&self.engine.egui);
                self.egui_input = egui_winit::State::new(
                    self.engine.egui.clone(),
                    egui::ViewportId::ROOT,
                    &self.window,
                    Some(self.window.scale_factor() as f32),
                    self.window.theme(),
                    Some(gpu.device.limits().max_texture_dimension_2d as usize),
                );
                log::info!("the map has a new device: {}", gpu.describe());
                self.gpu = gpu;
            }
            // the lost device's error stays: the card's Retry asks again
            Err(e) => log::error!("no new graphics device for the map: {e}"),
        }
        self.window.request_redraw();
    }
}

impl App {
    fn redraw(&mut self) {
        let Some(view) = &mut self.view else { return };
        self.next = view.redraw(self.clock);
        if self.next.is_none() {
            view.engine.state.take_streams(self.clock.now_ms());
        }
    }

    /// The launch's update (P3): the splash opened or updated, the main window shown once there
    /// is nothing to install, the app closed once the new version has been started.
    fn step_launch(&mut self, event_loop: &ActiveEventLoop) {
        let now = self.clock.now_ms();
        let (Some(launch), view) = (&mut self.launch, &mut self.view) else { return };
        match launch.poll(event_loop, view.as_ref().map(|v| &v.gpu)) {
            // while the check holds the window back its first data is asked for, and read as it comes
            // (that moment sets the aircraft's clock); none once there is an update to install
            crate::update::splash::Step::Wait => {
                if let Some(view) = view
                    && launch.shown().is_none()
                    && view.engine.state.poll(now).scene
                {
                    view.engine.pacer.force();
                }
            }
            crate::update::splash::Step::Open => {
                self.launch = None;
                if let Some(view) = &self.view {
                    view.window.set_visible(true);
                    view.window.focus_window();
                    view.window.request_redraw();
                }
            }
            crate::update::splash::Step::Exit => event_loop.exit(),
        }
    }

    /// Writes a settings change still waiting for its 500 ms, and waits for the disk.
    fn flush_settings(&mut self) {
        let state = match (&mut self.view, &mut self.state) {
            (Some(view), _) => &mut view.engine.state,
            (None, Some(state)) => state,
            (None, None) => return,
        };
        state.settings.flush(&state.persisted);
    }
}

impl ApplicationHandler<UserEvent> for App {
    fn new_events(&mut self, _event_loop: &ActiveEventLoop, cause: StartCause) {
        // (the launch's splash keeps its own pace; the main window waits for it, P3)
        if let (StartCause::ResumeTimeReached { .. }, Some(view), None) = (cause, &self.view, &self.launch) {
            view.window.request_redraw();
        }
    }

    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        match &mut self.view {
            None => {
                let Some(state) = self.state.take() else { return };
                match View::new(event_loop, &self.options, state) {
                    Ok(view) => {
                        self.view = Some(view);
                        // the first frame now, then show the window: a hidden window gets no redraw
                        // request on every platform
                        self.redraw();
                        // unless the launch's update check holds it back (P3)
                        if let Some(view) = &self.view
                            && self.launch.is_none()
                        {
                            view.window.set_visible(true);
                            view.window.request_redraw();
                        }
                        self.step_launch(event_loop);
                    }
                    Err(e) => {
                        self.error = Some(e);
                        event_loop.exit();
                    }
                }
            }
            // back from the background: the window has a new native surface
            Some(view) if view.surface.is_none() => match view.gpu.instance.create_surface(view.window.clone()) {
                Ok(surface) => {
                    surface.configure(&view.gpu.device, &view.config);
                    view.surface = Some(surface);
                    view.window.request_redraw();
                }
                Err(e) => log::error!("cannot remake the window surface: {e}"),
            },
            Some(_) => {}
        }
    }

    fn user_event(&mut self, event_loop: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Wake => {
                // taken before the frame polls, so a wake raised meanwhile is sent again
                self.latch.reset();
                // the launch's update first: the main window draws once it is shown (P3)
                self.step_launch(event_loop);
                if let Some(view) = &self.view
                    && self.launch.is_none()
                {
                    view.window.request_redraw();
                }
            }
            UserEvent::Exit => event_loop.exit(),
        }
    }

    fn suspended(&mut self, _event_loop: &ActiveEventLoop) {
        // a phone may end the app in the background: the settings not yet written go now (U5)
        self.flush_settings();
        // Android destroys the native window here and the surface must go before it does; the
        // desktop never suspends and iOS keeps its view
        if cfg!(target_os = "android")
            && let Some(view) = &mut self.view
        {
            view.surface = None;
        }
    }

    fn exiting(&mut self, _event_loop: &ActiveEventLoop) {
        // the window closed or the system ends the app: the settings not yet written go now (U5)
        self.flush_settings();
        // (some systems end the app here, without coming back to `main`)
        #[cfg(not(any(target_os = "android", target_os = "ios")))]
        if self.error.is_none() {
            crate::crash::finished();
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, id: WindowId, event: WindowEvent) {
        // the update's splash takes its own window's events (P3)
        if let (Some(launch), Some(view)) = (&mut self.launch, &self.view)
            && launch.window_event(&view.gpu, id, &event)
        {
            return;
        }
        let now = self.clock.now_ms();
        let Some(view) = &mut self.view else { return };
        // egui sees every event first
        let response = view.egui_input.on_window_event(&view.window, &event);
        // (it asks for one after every picture too, without end, and after every move of the mouse)
        if response.repaint && !matches!(event, WindowEvent::RedrawRequested | WindowEvent::CursorMoved { .. }) {
            view.window.request_redraw();
        }
        match &event {
            WindowEvent::CloseRequested => {
                event_loop.exit();
                return;
            }
            WindowEvent::Resized(size) => {
                view.resize(size.width, size.height);
                view.window.request_redraw();
            }
            WindowEvent::RedrawRequested => {
                self.redraw();
                return;
            }
            _ => {}
        }
        if view.engine.window_event(&event, view.window.scale_factor(), now) {
            view.window.request_redraw();
        }
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        // while the launch's update check holds the main window back, only the splash moves (P3)
        self.step_launch(event_loop);
        if let Some(launch) = &self.launch {
            launch.about_to_wait(event_loop);
            return;
        }
        let Some(view) = &self.view else { return };
        let now = self.clock.now_ms();
        match self.next {
            Some(next) if next.now || next.at_ms <= now => {
                // continuous: each frame waits for the display (vsync), so this is paced
                event_loop.set_control_flow(ControlFlow::Wait);
                view.window.request_redraw();
            }
            Some(next) if next.at_ms.is_finite() => {
                let wait = Duration::from_secs_f64(((next.at_ms - now) / 1000.0).max(0.0));
                event_loop.set_control_flow(ControlFlow::WaitUntil(Instant::now() + wait));
            }
            Some(_) => event_loop.set_control_flow(ControlFlow::Wait),
            // nothing was drawn (occluded, suspended): look again in a while
            None => event_loop.set_control_flow(ControlFlow::WaitUntil(Instant::now() + Duration::from_millis(250))),
        }
    }
}

#[cfg(test)]
mod tests {
    use rustradar_core::geo::Basemap;
    use rustradar_core::weather::Sky;
    use rustradar_map::io::{DirTiles, FetchRequest, FetchResult, TileFetcher};
    use winit::dpi::Size;

    use super::*;
    use crate::headless;
    use crate::state::Startup;

    #[test]
    fn the_window_opens_as_the_tauri_one_did() {
        let a = window_attributes(&Options::default());
        assert_eq!(a.title, "RustRadar");
        assert_eq!(a.inner_size, Some(Size::Logical(LogicalSize::new(1440.0, 900.0))));
        assert_eq!(a.min_inner_size, Some(Size::Logical(LogicalSize::new(900.0, 600.0))));
        assert!(a.maximized);
        assert!(!a.visible, "hidden until the first frame");
        let sized = window_attributes(&Options { size: Some([1100, 720]), ..Default::default() });
        assert_eq!(sized.inner_size, Some(Size::Logical(LogicalSize::new(1100.0, 720.0))));
        assert!(!sized.maximized);
        assert!(!sized.visible);
    }

    /// Over Stockholm's streets at noon the cars ask for 30 frames a second, the rain for every one
    /// the display shows; behind another window both get 20.
    #[test]
    fn behind_another_window_what_moves_is_drawn_less_often() {
        let Ok(gpu) = Gpu::headless() else {
            println!("skipped: no graphics adapter");
            return;
        };
        let view = ViewState { latitude: 59.3293, longitude: 18.0686, zoom: 15.5, pitch: 60.0, bearing: 20.0, position: None };
        let startup = Startup { basemap: Some(Basemap::Realistic), ..Default::default() };
        let mut engine = Engine::new(&gpu, headless::FORMAT, AppState::new(startup, None, None, None, view, [800.0, 500.0]));
        engine.map.set_tiles(Arc::new(DirTiles::fixtures()), None);
        engine.draw = false;
        let target = headless::Offscreen::new(&gpu, [800, 500]);
        let mut now = 1_782_036_000_000.0;
        // (each frame a second on: the scene is refreshed in every one)
        let mut wait = |behind: bool, sky: Sky| {
            engine.behind = behind;
            engine.state.persisted.settings.sky = sky;
            let tried = Instant::now();
            loop {
                now += 1000.0;
                let (_, next) = engine.frame(&gpu, target.view(), [800, 500], 1.0, egui::RawInput::default(), now);
                if !engine.map.pending() && !next.now {
                    return next.at_ms - now;
                }
                assert!(tried.elapsed() < Duration::from_secs(300), "still loading: {:?}", engine.map.pending_layers());
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let cars = wait(false, Sky::Sunny);
        assert!(cars > 0.0 && cars < 40.0, "the cars in front: {cars}");
        assert_eq!(wait(true, Sky::Sunny), BEHIND_FRAME_MS, "the cars behind");
        assert_eq!(wait(false, Sky::Rain), 0.0, "the rain in front");
        assert_eq!(wait(true, Sky::Rain), BEHIND_FRAME_MS, "the rain behind");
    }

    /// A map with nothing on it is drawn four times a second, a mouse moving over it draws nothing,
    /// and a change is in the very next picture.
    #[test]
    fn a_map_where_nothing_moves_rests_until_something_changes() {
        let Ok(gpu) = Gpu::headless() else {
            println!("skipped: no graphics adapter");
            return;
        };
        let view = ViewState { latitude: 56.2, longitude: 14.2, zoom: 11.0, pitch: 0.0, bearing: 0.0, position: None };
        let startup = Startup { basemap: Some(Basemap::Dark), ..Default::default() };
        let mut engine = Engine::new(&gpu, headless::FORMAT, AppState::new(startup, None, None, None, view, [800.0, 500.0]));
        engine.map.set_tiles(Arc::new(DirTiles::fixtures()), None);
        engine.draw = false;
        let target = headless::Offscreen::new(&gpu, [810, 500]);
        let frame = |engine: &mut Engine, width: u32, mouse: Option<f32>, now: f64| {
            let events = mouse.map(|x| egui::Event::PointerMoved(egui::pos2(x, 200.0))).into_iter().collect();
            let (_, next) = engine.frame(&gpu, target.view(), [width, 500], 1.0, egui::RawInput { events, ..Default::default() }, now);
            (next, engine.map.scene().local_now_ms == now)
        };
        let mut now = 1_782_036_000_000.0;
        let tried = Instant::now();
        while frame(&mut engine, 800, None, now).0 != (Next { now: false, at_ms: now + 250.0 }) || engine.map.pending() {
            assert!(tried.elapsed() < Duration::from_secs(300), "no rest: {:?}", engine.map.pending_layers());
            std::thread::sleep(Duration::from_millis(5));
            now += 1000.0;
        }

        let to = |x: f64| WindowEvent::CursorMoved { device_id: winit::event::DeviceId::dummy(), position: winit::dpi::PhysicalPosition::new(x, 200.0) };
        assert!(engine.window_event(&to(300.0), 1.0, now), "come into the window it gets its cursor");
        assert!(!frame(&mut engine, 800, Some(300.0), now + 1.0).0.now, "and egui no picture more");
        for x in 301..400 {
            assert!(!engine.window_event(&to(x.into()), 1.0, now + 2.0), "{x}");
        }
        assert_eq!(frame(&mut engine, 800, Some(399.0), now + 3.0), (Next { now: false, at_ms: now + 250.0 }, false));

        engine.state.persisted.settings.labels ^= true;
        assert!(frame(&mut engine, 800, None, now + 4.0).1, "a setting");
        engine.state.persisted.settings.basemap = Basemap::Satellite;
        assert!(frame(&mut engine, 800, None, now + 5.0).1, "the basemap");
        assert!(frame(&mut engine, 810, None, now + 6.0).1, "the window's size");
        engine.pacer.force();
        assert!(frame(&mut engine, 810, None, now + 7.0).1, "whatever forces it");
        assert!(!frame(&mut engine, 810, None, now + 8.0).1, "once");

        // tiles on their way: a look again soon, but every picture for ten seconds after some came (it is
        // woken before the time it asked for) or the camera moved
        struct Silent;
        impl TileFetcher for Silent {
            fn fetch(&self, _: FetchRequest) -> mpsc::Receiver<FetchResult> {
                let (answer, asked) = mpsc::channel();
                std::mem::forget(answer);
                asked
            }
        }
        engine.map.set_tiles(Arc::new(Silent), None);
        for (at, zoom, wait) in [
            (10_100.0, 11.0, 50.0),
            (10_110.0, 11.0, 0.0),
            (20_100.0, 11.0, 0.0),
            (20_110.0, 11.0, 50.0),
            (30_000.0, 11.5, 0.0),
            (39_990.0, 11.5, 0.0),
            (40_000.0, 11.5, 50.0),
        ] {
            engine.state.controller.set_view(ViewState { zoom, ..view });
            assert_eq!(frame(&mut engine, 810, None, now + at).0, Next { now: false, at_ms: now + at + wait }, "{at}");
        }
    }

    #[test]
    fn without_folders_the_app_goes_on_without_the_backend() {
        let rt = requests::runtime().expect("runtime");
        let (tx, _rx) = mpsc::channel();
        assert!(start_backend(None, rt.handle(), tx, requests::no_wake()).is_none());
    }
}
