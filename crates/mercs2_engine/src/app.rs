//! The engine-owned application shell: one winit event loop + a `Game` hook trait.
//!
//! Both boots run on this one loop — `game_world::run_game_world` (dev free-fly, as `FreeFlyGame`) and
//! `mercs2_game::world::Mercs2Game` (the TPS game). This module is the single home for their
//! window/cursor/mouse/`LayerStack`/frame clock/loading/render machinery: the
//! engine owns the window, event loop, raw input plumbing, `Time`, the `LayerStack`, the background-load
//! polling + loading-screen render, the shared `World`, and the per-frame render; a `Game` implementor
//! supplies only POLICY (its config, its loaded data type, camera, sim, menu/HUD) through the hooks.
//!
//! Boundary rule (`docs/modernization/pangea_engine_alignment.md`): mechanism → engine; selection /
//! content / tunables → game. `Game::setup` generalizes `run_game_world`'s one-shot `populate` closure;
//! the per-frame stanzas become `update` / `master_update` / `render_prep` / `ui`. Anything whose *type*
//! is game-specific — the loaded world data, an optional `StreamingWorld`, the asset handles — is owned
//! by the `Game` (via the associated `LoadData` type and its own fields), so the engine loop stays fully
//! generic over both the free-fly and TPS boots.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::sync::Arc;

use mercs2_core::frame::{LayerStack, LAYER_GAME};
use mercs2_core::glam::Mat4;
use mercs2_core::glam::Vec3;
use mercs2_core::{Time, World};
use winit::application::ApplicationHandler;
use winit::event::{DeviceEvent, DeviceId, ElementState, Event, KeyEvent, MouseButton, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop};
use winit::keyboard::{KeyCode, PhysicalKey};
use winit::window::{CursorGrabMode, Window, WindowId};

use crate::input::{Bindings, Gamepad, Input};
use crate::render::LoadProgress;
use crate::scene::{Scene, SurfaceError};

/// The loading layer sits one below the game layer (the recovered 0→4 climb, `FUN_004c15e0`): the
/// background loader runs while it is active, then loader-completion raises the target to `LAYER_GAME`.
const LAYER_LOADING: usize = LAYER_GAME - 1;
/// The shell-menu (frontend) layer sits one below loading: a boot with a menu starts here, renders its
/// menu each frame, and raises the target to loading once the player picks a save.
const LAYER_MENU: usize = LAYER_GAME - 2;

/// What the shell menu wants the engine loop to do after a frame on the menu layer.
pub enum MenuOutcome {
    /// Keep showing the menu (the game rendered it this frame).
    Stay,
    /// A save was picked — the game has stored its selection; the engine spawns the loader and climbs.
    StartLoad,
    /// Quit the game; the reason is the one line the loop prints (`[app] quit: …`).
    Exit(&'static str),
}

/// What a game asks the engine loop to do after a play frame ([`Game::leave`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Leave {
    /// The play session has ended for the front end (the `shell` state after `unloading`): the world goes and the
    /// menu layer runs the front end again.
    FrontEnd,
}

/// The line every exit of the loop prints, naming why the game ended.
fn quit(reason: &str) {
    println!("[app] quit: {reason}");
}

/// What a [`Game::settle`] call left of this frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Settle {
    /// More to do; the engine draws the loading screen.
    Loading,
    /// More to do, and the game drew and presented this frame itself (a movie its scripts play
    /// during the load).
    Drawn,
    /// The world is up: play starts this frame.
    Done,
}

/// Static configuration the engine reads ONCE, before it opens the window. Replaces the positional
/// argument sprawl of `run_scene_world_loading` and the inline fog/sun/plate setup: the game declares
/// *what* world it wants; the engine performs the *how* of standing it up.
pub struct GameConfig {
    /// Window title bar text.
    pub title: String,
    /// Initial inner size, logical pixels.
    pub size: (f64, f64),
    /// Grab + hide the cursor on boot (world play); leave free while a menu is up.
    pub grab_cursor: bool,
    /// Directional key light (`azimuth`, `elevation`); `None` = no outdoor sun (interior).
    pub sun: Option<(f32, f32)>,
    /// The atmosphere the first frames draw with ([`crate::scene::Scene::set_atmosphere`]). `None`
    /// leaves the scene without one (no sky, no haze) until the game sets the live look.
    pub atmosphere: Option<mercs2_formats::atmosphere::Atmosphere>,
    /// Path to the base `vz.wad`. The engine reads its siblings in the game's data folder: the
    /// `shell.wad` loading plate and `shader3.bin`, whose pixel shaders decide what each material
    /// texture slot binds ([`crate::render::pixel_samplers`]).
    pub vz_wad: String,
    /// Number of load stages for the progress bar.
    pub load_stages: u32,
    /// The action→key/pad binding table (data-driven from `Mercs2.ini`). `Bindings::default()` is fine
    /// for boots that read raw keys (the dev free-fly cam).
    pub bindings: Bindings,
    /// A diagnostic: every frame is drawn into an offscreen target the size of `Mercs2.ini`'s
    /// `[Render] ScrW`×`ScrH` (retail's back buffer, defaults 1024×768 as `FUN_00753280` reads them),
    /// through the same passes and shaders; the window stays hidden, the cursor is never grabbed, the
    /// app takes no Dock icon and no focus, and each frame waits for the GPU so its work time can be
    /// measured ([`Game::finished`] ends the run).
    pub offscreen: bool,
}

/// The camera a `Game::update` produces for this frame. `pos` is exposed so a game that owns streaming
/// can step it around the camera; `view` + near/far drive `Scene::set_view`.
#[derive(Clone, Copy)]
pub struct Camera {
    pub view: Mat4,
    pub pos: Vec3,
    pub projection: CameraProjection,
}

/// How a [`Camera`]'s view is projected.
#[derive(Clone, Copy)]
pub enum CameraProjection {
    /// The game's camera: the per-view record `FUN_00858F30` builds the projection from
    /// ([`crate::projection`]).
    Record(crate::projection::ViewRecord),
    /// A tool's camera with no record: near, far, and `Some(degrees)` of horizontal field of view or
    /// `None` for the scene's fixed one.
    Perspective { near: f32, far: f32, horizontal_fov: Option<f32> },
}

/// Everything a hook may touch this frame, lent by the engine per phase.
///
/// `world` is the shared HANDLE (`&Rc<RefCell<World>>`), never a live outstanding borrow: hooks take
/// their own narrow `world.borrow()/borrow_mut()` and drop it before the next statement. This lets a
/// `Game` keep its own `Rc<RefCell<World>>` clone (e.g. inside its script host) without ever colliding
/// with an engine-held borrow. Do NOT change the hooks to take `&mut World` — a live `&mut World` across
/// a re-borrowing hook reintroduces the "already borrowed" panic against that clone.
pub struct Ctx<'a> {
    pub world: &'a Rc<RefCell<World>>,
    /// The scope the scene keeps `world`'s entities under (`scene::WorldScope`): every per-entity
    /// scene call for this world passes it.
    pub scope: crate::scene::WorldScope,
    pub scene: &'a mut Scene,
    pub input: &'a Input<'a>,
    /// Keys that transitioned to pressed THIS frame (rising edges) — for menu nav.
    pub pressed: &'a std::collections::HashSet<KeyCode>,
    /// Keys that went back up THIS frame.
    pub released: &'a std::collections::HashSet<KeyCode>,
    /// The free cursor on the menu layer, in window pixels.
    pub cursor: [f32; 2],
    /// Whether the mouse wheel turned away from the user (up) and toward them (down) THIS frame.
    pub wheel_up: bool,
    pub wheel_down: bool,
    /// This frame's selected-source mouse delta in pixels (dual-source raw/absolute already resolved).
    /// The game applies its own sensitivity/inversion.
    pub mouse_delta: (f32, f32),
    /// The frame clock: `time.dt` the sim dt `[0x1175A90]` the master update's systems take.
    pub time: &'a Time,
    pub window: &'a Window,
    /// The frame dt `[0xD26394]` (`time.frame_dt`): the frame's time before the time scale and the pause.
    pub dt: f32,
}

/// A game is content + per-frame policy over the engine's generic loop. The engine calls `setup` once
/// on load completion, `settle` each loading frame after it until it answers true, then each frame
/// the frame clock's step, `master_update` → `update` (the first play frame: `update` first) → `render_prep` → `ui`
/// → render.
pub trait Game {
    /// The game-specific result of the background load (e.g. `StreamingWorldData` or `WorldData`). Owned
    /// by the game; the engine only ferries it from the loader thread to `setup`.
    type LoadData: Send + 'static;

    /// Declared once, before the window opens.
    fn config(&self) -> GameConfig;

    /// Does this boot begin on the shell-menu layer (default: no — load immediately)? A menu boot shows
    /// `menu` each frame until it returns `StartLoad`.
    fn starts_at_menu(&self) -> bool {
        false
    }

    /// Called each frame while on the menu layer: the game handles nav (via `ctx.pressed` +
    /// `ctx.input`), draws + renders its shell, and returns whether to stay / start loading / quit. On
    /// `StartLoad` the game has stored its save selection so `spawn_loader` knows what to load. Only
    /// invoked when `starts_at_menu` is true; the default is unused.
    fn menu(&mut self, _ctx: &mut Ctx) -> MenuOutcome {
        MenuOutcome::StartLoad
    }

    /// Spawn the background loader thread and return the channel its result lands on. The engine polls
    /// it while on the loading layer, rendering the plate/spinner off `progress`. For a menu boot it is
    /// called on `StartLoad`, so it may read a selection the game stored during `menu`.
    fn spawn_loader(&self, progress: Arc<LoadProgress>) -> Receiver<Result<Self::LoadData, String>>;

    /// The world finished loading — realize the loaded `data` into the live World/Scene (base terrain,
    /// player, PMC interior, mission objects, lights, and — for a streaming boot — build the game's own
    /// `StreamingWorld`). Generalizes `run_game_world`'s one-shot `populate` closure.
    fn setup(&mut self, ctx: &mut Ctx, data: Self::LoadData);

    /// Called once a frame after `setup`, on the loading layer, until it answers [`Settle::Done`]: the
    /// part of standing the world up that the game spreads over frames (its scripts' boot, the first
    /// streaming around the player). A call returns within a frame's time. The default has nothing to
    /// spread.
    fn settle(&mut self, _ctx: &mut Ctx) -> Settle {
        Settle::Done
    }

    /// Once per rendered frame, after the master update: drain input onto the camera rig +
    /// player look, run locomotion / streaming step, and return the view.
    fn update(&mut self, ctx: &mut Ctx) -> Camera;

    /// The master update `0x4C14F0`, once a frame on the frame's sim dt `ctx.time.dt` (0 while paused).
    fn master_update(&mut self, ctx: &mut Ctx);

    /// The pause byte `[0x1175A8D]` the frame's step reads: set, the sim dt is 0. The default never pauses.
    fn pause_byte(&self) -> bool {
        false
    }

    /// The time scale `[[0x1175CDC]+0x3C]` the frame's step multiplies the sim dt by. The default is 1.
    fn time_scale(&self) -> f32 {
        1.0
    }

    /// After the master update: drain game→engine per-frame FX/render intents. Default no-op.
    fn render_prep(&mut self, _ctx: &mut Ctx) {}

    /// The 2D pass over the engine `ui` overlay (shell menu + HUD). Default no-op.
    fn ui(&mut self, _ctx: &mut Ctx) {}

    /// Whether this frame shows the loading screen in place of the world (a game raises it while it
    /// moves the player somewhere that has to stream in). The frame's hooks have run either way.
    fn loading_screen(&self) -> bool {
        false
    }

    /// Draw and present a loading frame, if the game has a loading screen of its own; false leaves
    /// the frame to the engine's plate, bar and spinner. Called for every loading frame the game did
    /// not draw otherwise: while the loader thread runs, after a [`Settle::Loading`], and in play
    /// while [`Self::loading_screen`] says so.
    fn draw_loading(&mut self, _ctx: &mut Ctx) -> bool {
        false
    }

    /// Binds the game read again since the last frame (the options' remap page saved new ones), for
    /// the engine's [`Input`] from now on.
    fn take_bindings(&mut self) -> Option<Bindings> {
        None
    }

    /// A diagnostic run's own frame time, seconds, in place of the clock's: the frames of a picture series are one step
    /// apart however long its pictures take to write. `None` (the default) is the clock.
    fn frame_dt(&self) -> Option<f32> {
        None
    }

    /// Whether the run is over: checked before every frame, the engine leaves the loop when it
    /// answers true. The default runs until the window closes.
    fn finished(&self) -> bool {
        false
    }

    /// Asked after every play frame: `Some` leaves play ([`Leave`]). A game that answers
    /// [`Leave::FrontEnd`] has made its front end ready for [`Game::menu`].
    fn leave(&mut self, _ctx: &mut Ctx) -> Option<Leave> {
        None
    }
}

/// What an offscreen run ([`GameConfig::offscreen`]) measures of its play frames, printed every
/// [`Self::FRAMES`] frames: the work of a frame (hooks, draw and the GPU's completion), the draws and
/// the triangles the scene submitted, and the shadow pass's ([`crate::scene::FrameStats`]).
struct FrameWork {
    frames: u32,
    work: f32,
    worst: f32,
    draws: u64,
    triangles: u64,
    shadow_draws: u64,
    shadow_triangles: u64,
    shadow_tiny_dropped: u64,
    /// Seconds summed over the frames, by the frame's stages in [`Self::STAGES`] order.
    stage: [f32; 6],
    /// The longest a single frame spent in each stage.
    stage_worst: [f32; 6],
}

impl FrameWork {
    const FRAMES: u32 = 60;
    const STAGES: [&'static str; 6] = ["master_update", "update", "render_prep", "ui", "render", "wait_idle"];

    fn new() -> FrameWork {
        FrameWork { frames: 0, work: 0.0, worst: 0.0, draws: 0, triangles: 0, shadow_draws: 0, shadow_triangles: 0, shadow_tiny_dropped: 0, stage: [0.0; 6], stage_worst: [0.0; 6] }
    }

    fn frame(&mut self, work: f32, stats: crate::scene::FrameStats, stages: [f32; 6]) {
        self.frames += 1;
        self.work += work;
        for (i, s) in stages.iter().enumerate() {
            self.stage[i] += s;
            self.stage_worst[i] = self.stage_worst[i].max(*s);
        }
        self.worst = self.worst.max(work);
        self.draws += u64::from(stats.draws);
        self.triangles += stats.triangles;
        self.shadow_draws += u64::from(stats.shadow_draws);
        self.shadow_triangles += stats.shadow_triangles;
        self.shadow_tiny_dropped += stats.shadow_tiny_dropped;
        if self.frames == Self::FRAMES {
            let n = self.frames as f32;
            println!(
                "[offscreen] {} play frames: work {:.2} ms mean, {:.2} ms worst; {:.0} draws and {:.0} triangles a frame; shadow {:.0} draws and {:.0} triangles, {:.0} TINY triangles casting nothing",
                self.frames,
                self.work * 1000.0 / n,
                self.worst * 1000.0,
                self.draws as f32 / n,
                self.triangles as f32 / n,
                self.shadow_draws as f32 / n,
                self.shadow_triangles as f32 / n,
                self.shadow_tiny_dropped as f32 / n
            );
            let stages: Vec<String> = Self::STAGES
                .iter()
                .enumerate()
                .map(|(i, name)| format!("{name} {:.2}/{:.2}", self.stage[i] * 1000.0 / n, self.stage_worst[i] * 1000.0))
                .collect();
            println!("[offscreen] stages, ms mean/worst: {}", stages.join(", "));
            *self = FrameWork::new();
        }
    }
}

/// The frame-rate meter in the window's top-left corner, on every layer: frames a second, the mean
/// frame time and the longest frame, over each half second.
struct FpsMeter {
    since: std::time::Instant,
    frames: u32,
    worst: f32,
    text: String,
}

impl FpsMeter {
    const WINDOW_SECONDS: f32 = 0.5;

    fn new(now: std::time::Instant) -> FpsMeter {
        FpsMeter { since: now, frames: 0, worst: 0.0, text: "-- fps".into() }
    }

    /// Count a frame that came `interval` seconds after the last.
    fn frame(&mut self, now: std::time::Instant, interval: f32) {
        self.frames += 1;
        self.worst = self.worst.max(interval);
        let elapsed = (now - self.since).as_secs_f32();
        if elapsed >= Self::WINDOW_SECONDS {
            let frames = self.frames as f32;
            self.text = format!("{:.0} fps  {:.1} ms  worst {:.1} ms", frames / elapsed, elapsed * 1000.0 / frames, self.worst * 1000.0);
            *self = FpsMeter { since: now, frames: 0, worst: 0.0, text: std::mem::take(&mut self.text) };
        }
    }

    /// Stage the meter on this frame's overlay, which every layer's render draws.
    fn stage(&self, scene: &mut Scene) {
        let scale = 2.0 * scene.window.scale_factor() as f32;
        let pad = 3.0 * scale;
        let width = crate::ui::UiPass::text_width(&self.text, scale);
        scene.ui_rect(0.0, 0.0, width + 2.0 * pad, 8.0 * scale + 2.0 * pad, [0.0, 0.0, 0.0, 0.6]);
        scene.ui_text(pad, pad, scale, [1.0, 1.0, 1.0, 1.0], &self.text);
    }
}

/// Which window source the look's mouse motion is read from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum MouseSource {
    /// Fewer than [`MouseMotion::SANE_EVENTS`] raw deltas so far: the cursor's motion is used.
    Undecided,
    /// Raw device deltas (`DeviceEvent::MouseMotion`), as retail reads the DirectInput mouse's
    /// relative counts (`0x82BD30`) and never the cursor.
    Raw,
    /// A raw event carried an absolute coordinate (a host that streams them through raw input):
    /// the cursor's motion from the window centre, the cursor recentred after each event.
    Cursor,
}

/// The mouse motion between game frames, from the raw deltas and the cursor's offsets from the
/// window centre, resolved to one look delta a frame by [`Self::take`].
#[derive(Debug)]
struct MouseMotion {
    source: MouseSource,
    sane_events: u32,
    cursor: (f32, f32),
    raw: (f32, f32),
    /// Whether the cursor was last put at the window centre. From a grab until the first cursor
    /// event after it the cursor is wherever it was when grabbed, and that event's offset from the
    /// centre is not motion.
    centred: bool,
    /// The grab is `CursorGrabMode::Locked`: the OS holds the cursor still and reports raw deltas
    /// only, so the cursor is no source and is never recentred. On macOS winit's
    /// `set_cursor_position` ends with `associate_mouse_and_mouse_cursor_position(true)`
    /// (winit 0.30.13 `platform_impl/macos/window_delegate.rs`), which releases that lock.
    locked: bool,
}

impl MouseMotion {
    /// Raw deltas this many nonzero, sane events in become the source.
    const SANE_EVENTS: u32 = 10;
    /// A raw delta past this on either axis is an absolute coordinate.
    const ABSOLUTE: f32 = 2000.0;

    fn new() -> Self {
        MouseMotion { source: MouseSource::Undecided, sane_events: 0, cursor: (0.0, 0.0), raw: (0.0, 0.0), centred: false, locked: false }
    }

    /// The cursor was grabbed where it stood: its next offset from the centre is not motion.
    /// `locked` is [`grab_cursor`]'s answer; a locked cursor makes the raw deltas the source.
    fn grabbed(&mut self, locked: bool) {
        self.centred = false;
        self.locked = locked;
        if locked {
            self.source = MouseSource::Raw;
        }
    }

    /// The cursor moved to `position` in a window centred at `centre`. Returns whether the caller
    /// puts it back at the centre: never while the grab is locked.
    fn cursor_moved(&mut self, position: (f64, f64), centre: (f64, f64)) -> bool {
        if self.locked {
            return false;
        }
        if self.centred && self.source != MouseSource::Raw {
            self.cursor.0 += (position.0 - centre.0) as f32;
            self.cursor.1 += (position.1 - centre.1) as f32;
        }
        self.centred = true;
        true
    }

    /// A raw delta. Returns true when it is the absolute coordinate that turns the cursor into the
    /// source; a locked cursor reports deltas only.
    fn raw_motion(&mut self, delta: (f64, f64)) -> bool {
        let (dx, dy) = (delta.0 as f32, delta.1 as f32);
        if self.source == MouseSource::Cursor {
            return false;
        }
        if !self.locked && (dx.abs() > Self::ABSOLUTE || dy.abs() > Self::ABSOLUTE) {
            self.source = MouseSource::Cursor;
            return true;
        }
        self.raw.0 += dx;
        self.raw.1 += dy;
        if self.source == MouseSource::Undecided && (dx != 0.0 || dy != 0.0) {
            self.sane_events += 1;
            if self.sane_events >= Self::SANE_EVENTS {
                self.source = MouseSource::Raw;
            }
        }
        false
    }

    /// The motion since the last call, from the source in use; both accumulations restart.
    fn take(&mut self) -> (f32, f32) {
        let delta = if self.source == MouseSource::Raw { self.raw } else { self.cursor };
        self.cursor = (0.0, 0.0);
        self.raw = (0.0, 0.0);
        delta
    }
}

/// A winit [`ApplicationHandler`] over one event closure, for [`EventLoop::run_app`]. winit 0.30 opens
/// windows only on the running loop, so `start` runs at the first `resumed`: it opens the window, builds
/// everything that needs it, and returns the closure every later window event, device event and
/// `AboutToWait` is handed to as an [`Event`]. Desktop platforms resume once, at launch; no window
/// exists before it, so nothing reaches the closure before `start` has built it. Once the closure has
/// called `exit`, nothing more reaches it: winit 0.30 still delivers the events already queued (on
/// macOS a further `RedrawRequested`), and a frame run after the exit repeats work the exiting frame
/// finished (`--shell-shot` captured and reported twice).
pub struct LoopApp<S, H> {
    start: Option<S>,
    handler: Option<H>,
}

impl<S, H> LoopApp<S, H>
where
    S: FnOnce(&ActiveEventLoop) -> H,
    H: FnMut(Event<()>, &ActiveEventLoop),
{
    pub fn new(start: S) -> Self {
        LoopApp { start: Some(start), handler: None }
    }

    fn handle(&mut self, event: Event<()>, event_loop: &ActiveEventLoop) {
        if event_loop.exiting() {
            return;
        }
        if let Some(handler) = self.handler.as_mut() {
            handler(event, event_loop);
        }
    }
}

impl<S, H> ApplicationHandler for LoopApp<S, H>
where
    S: FnOnce(&ActiveEventLoop) -> H,
    H: FnMut(Event<()>, &ActiveEventLoop),
{
    fn resumed(&mut self, event_loop: &ActiveEventLoop) {
        if let Some(start) = self.start.take() {
            self.handler = Some(start(event_loop));
        }
    }

    fn window_event(&mut self, event_loop: &ActiveEventLoop, window_id: WindowId, event: WindowEvent) {
        self.handle(Event::WindowEvent { window_id, event }, event_loop);
    }

    fn device_event(&mut self, event_loop: &ActiveEventLoop, device_id: DeviceId, event: DeviceEvent) {
        self.handle(Event::DeviceEvent { device_id, event }, event_loop);
    }

    fn about_to_wait(&mut self, event_loop: &ActiveEventLoop) {
        self.handle(Event::AboutToWait, event_loop);
    }
}

/// The single engine-owned event loop. Opens the window from `game.config()`, drives the background
/// loader + loading screen, and once the world is realized runs the frame spine, calling the
/// game's hooks. This is the one home for the window/cursor/mouse/`LayerStack`/`Time`/render machinery
/// that `run_game_world` and `run_scene_world_loading` each used to duplicate.
///
/// A world load that fails (or a loader thread that dies) ends the loop with `Err` naming the cause; the
/// caller turns it into a non-zero exit.
pub async fn run<G: Game + 'static>(game: G) -> Result<(), String> {
    let cfg = game.config();
    let event_loop = event_loop(cfg.offscreen);
    let failure: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    let failed = failure.clone();
    let mut app = LoopApp::new(move |event_loop: &ActiveEventLoop| open(game, cfg, event_loop, failed));
    event_loop.run_app(&mut app).expect("event loop run");
    let failure = failure.borrow_mut().take();
    failure.map_or(Ok(()), Err)
}

/// What the loader thread's channel holds.
#[derive(Debug, PartialEq)]
enum LoaderPoll<T> {
    /// No answer yet (or no loader spawned).
    Pending,
    Data(T),
    /// The loader answered with an error, or its thread ended without answering.
    Failed(String),
}

/// Polls the loader's channel once.
fn poll_loader<T>(rx: Option<&Receiver<Result<T, String>>>) -> LoaderPoll<T> {
    match rx.map(|rx| rx.try_recv()) {
        None | Some(Err(std::sync::mpsc::TryRecvError::Empty)) => LoaderPoll::Pending,
        Some(Err(std::sync::mpsc::TryRecvError::Disconnected)) => LoaderPoll::Failed("loader thread died".to_string()),
        Some(Ok(Err(e))) => LoaderPoll::Failed(format!("load failed: {e}")),
        Some(Ok(Ok(data))) => LoaderPoll::Data(data),
    }
}

/// The event loop. An offscreen run's app is an accessory on macOS (no Dock icon, no menu bar) and
/// does not take the focus from the app the user is in.
fn event_loop(offscreen: bool) -> EventLoop<()> {
    let mut builder = EventLoop::builder();
    #[cfg(target_os = "macos")]
    if offscreen {
        use winit::platform::macos::{ActivationPolicy, EventLoopBuilderExtMacOS};
        builder.with_activation_policy(ActivationPolicy::Accessory).with_activate_ignoring_other_apps(false);
    }
    #[cfg(not(target_os = "macos"))]
    let _ = offscreen;
    builder.build().expect("event loop")
}

/// [`run`]'s start, on the running loop: opens the window, stands the scene and the loader up, and
/// returns the frame handler.
fn open<G: Game + 'static>(
    mut game: G,
    cfg: GameConfig,
    event_loop: &ActiveEventLoop,
    failure: Rc<RefCell<Option<String>>>,
) -> impl FnMut(Event<()>, &ActiveEventLoop) {
    /// Grabs and hides the cursor. Returns whether the grab is `CursorGrabMode::Locked`
    /// ([`MouseMotion::grabbed`]).
    fn grab_cursor(window: &Window) -> bool {
        let locked = match window.set_cursor_grab(CursorGrabMode::Confined) {
            Ok(()) => false,
            Err(_) => match window.set_cursor_grab(CursorGrabMode::Locked) {
                Ok(()) => true,
                Err(e) => {
                    eprintln!("[app] cursor grab unavailable ({e}); arrow keys still steer");
                    false
                }
            },
        };
        window.set_cursor_visible(false);
        println!("[app] cursor grab: {}", if locked { "locked (raw deltas, no recentre)" } else { "confined (recentred)" });
        locked
    }

    let starts_at_menu = game.starts_at_menu();
    let offscreen = cfg.offscreen;

    let window = Arc::new(
        event_loop
            .create_window(
                Window::default_attributes()
                    .with_title(cfg.title.clone())
                    .with_inner_size(winit::dpi::LogicalSize::new(cfg.size.0, cfg.size.1))
                    .with_visible(!offscreen),
            )
            .expect("window"),
    );
    // A menu boot keeps the cursor free/visible until a save is picked; grab happens on `StartLoad`.
    let locked_at_open = cfg.grab_cursor && !starts_at_menu && !offscreen && grab_cursor(&window);

    let mut scene = pollster::block_on(Scene::new(window.clone()));
    if offscreen {
        let size = crate::ini::back_buffer(&cfg.vz_wad).unwrap_or_else(|e| {
            eprintln!("[app] {e}");
            std::process::exit(1);
        });
        scene.draw_offscreen(size);
        println!("[app] offscreen: {}x{}, window hidden, input not grabbed", size[0], size[1]);
    }
    // `[Render] SkyDetail`, read as the ini reader does (`FUN_00753280`: default 2, low byte kept below 3, else 2).
    let sky_detail = crate::ini::int(&cfg.vz_wad, "Render", "SkyDetail").and_then(|v| scene.set_sky_detail(crate::ini::detail_level(v.unwrap_or(2))));
    if let Err(e) = sky_detail {
        eprintln!("[app] {e}");
        std::process::exit(1);
    }
    if let Some((az, el)) = cfg.sun {
        scene.set_sun(az, el);
    }
    if let Some(atmos) = cfg.atmosphere.clone() {
        scene.set_atmosphere(atmos);
    }
    match crate::wad::shell_loading_plate(&cfg.vz_wad) {
        Ok(td) => scene.set_loading_art(&td),
        Err(e) => eprintln!("[app] loading art unavailable ({e}); spinner only"),
    }
    scene.set_pixel_samplers(
        crate::render::pixel_samplers(std::path::Path::new(&cfg.vz_wad)).unwrap_or_else(|e| panic!("[app] {e}")),
    );
    // The tone map's grain texture, the shipped `global_noise` (`0x46BEAF`).
    let grain = crate::wad::open(&cfg.vz_wad)
        .and_then(|mut w| crate::wad::extract_texture_hires(&mut w, crate::post::grain_map_hash()))
        .and_then(|td| scene.set_grain_map(&td));
    if let Err(e) = grain {
        eprintln!("[app] global_noise: {e}");
        std::process::exit(1);
    }

    // The lamp flares' texture, the shipped `radial_flare` (a FlareObject row's hash 0, `0xBAAC68`).
    let flare = crate::wad::open(&cfg.vz_wad)
        .and_then(|mut w| crate::wad::extract_texture_hires(&mut w, crate::flare::radial_flare_hash()))
        .and_then(|td| scene.set_flare_map(&td));
    if let Err(e) = flare {
        eprintln!("[app] radial_flare: {e}: the lamp flares are not drawn");
    }

    // The device's present interval from `[Render] PresentImmediate` (`FUN_00755380`); an offscreen run presents nothing.
    if !offscreen {
        let presented = crate::ini::present_immediate(&cfg.vz_wad).and_then(|immediate| scene.set_present_immediate(immediate));
        if let Err(e) = presented {
            eprintln!("[app] [Render] PresentImmediate: {e}");
            std::process::exit(1);
        }
    }

    let progress = Arc::new(LoadProgress::new(cfg.load_stages));
    // A menu boot defers the loader until the player picks a save (`StartLoad`); a direct boot starts it
    // now. `None` = not yet spawned.
    let mut rx: Option<Receiver<Result<G::LoadData, String>>> =
        (!starts_at_menu).then(|| game.spawn_loader(progress.clone()));

    // The ECS World is the single source of truth, a shared single-threaded handle so a game's script
    // host can hold its own clone (see `Ctx`).
    let world = Rc::new(RefCell::new(World::new()));
    let mut scope = crate::scene::WorldScope::new();

    let mut bindings = cfg.bindings;
    let grab_on_load = cfg.grab_cursor && !offscreen;
    let mut work = FrameWork::new();
    // An offscreen run reads no controller: what is plugged into the machine is not part of a test.
    let mut gamepad = if offscreen {
        println!("[app] offscreen: the gamepad is not read");
        Gamepad::none()
    } else {
        Gamepad::new()
    };
    let mut held: std::collections::HashSet<KeyCode> = std::collections::HashSet::new();
    let mut prev_held: std::collections::HashSet<KeyCode> = std::collections::HashSet::new();
    let mut mouse_btns: std::collections::HashSet<MouseButton> = std::collections::HashSet::new();

    // The timer on the `[framerate]` settings the startup config selects (`0x4F4DB0`); it runs from the first
    // frame (`0x4F5BC0`; every capture, menus included, holds `[0x1175D2A]` = 1).
    let frame_rate = crate::startup_config::StartupConfig::for_wad(&cfg.vz_wad, None).map(|c| c.frame_rate()).unwrap_or_else(|e| {
        eprintln!("[app] the startup config: {e}");
        std::process::exit(1);
    });
    let mut time = Time::new(frame_rate);
    time.start();
    let mut flip_request_reported = false;
    // The game state's vsync answer (its vtable `+0x18`), which the frame cap posts with the flip (`0x4F5B0A`): the
    // shell (`0xDCBB8C`) and loading (`0xDCBB10`) states answer 1 (`0x772570`), ingame (`0xDCBC00`) and pause
    // (`0xDCBAFC`) 0 (`0x4F2900`). A frame that asked for it waits for the display's next refresh before the next one.
    let mut vsync_wanted = true;
    let refresh_rate = crate::ini::refresh_rate(&cfg.vz_wad).unwrap_or_else(|e| {
        eprintln!("[app] {e}");
        std::process::exit(1);
    });
    let refresh_period = std::time::Duration::from_secs_f64(1.0 / f64::from(refresh_rate));
    // `[0xDFDCC4]`, `[0xB9B700]`.
    const KEEP_AWAKE_SECONDS: f32 = 5.0;
    let mut keep_awake = KEEP_AWAKE_SECONDS;
    let mut keep_awake_reported = false;
    let mut master_unported_reported = false;
    let mut layers = LayerStack::at(if starts_at_menu { LAYER_MENU } else { LAYER_LOADING });
    // Whether `setup` has run and `settle` has not yet answered true.
    let mut settling = false;

    let mut load_start = std::time::Instant::now();
    let mut bar_shown = 0.0f32;
    let mut bar_last_t = 0.0f32;
    let mut last = std::time::Instant::now();
    // `--frame-times <seconds,seconds,...|@file>` on an offscreen run: each frame's measured time is the next of
    // these, repeating (a file holds them separated by commas or white space).
    let frame_times: Vec<f32> = {
        let args: Vec<String> = std::env::args().collect();
        match args.iter().position(|a| a == "--frame-times") {
            Some(at) => {
                let arg = args.get(at + 1).unwrap_or_else(|| panic!("--frame-times takes <seconds,seconds,...> or @<file>"));
                let text = match arg.strip_prefix('@') {
                    Some(path) => std::fs::read_to_string(path).unwrap_or_else(|e| panic!("--frame-times {path}: {e}")),
                    None => arg.clone(),
                };
                let times: Vec<f32> = text
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .filter(|s| !s.is_empty())
                    .map(|s| s.parse::<f32>().unwrap_or_else(|e| panic!("--frame-times {s:?}: {e}")))
                    .collect();
                if times.is_empty() {
                    panic!("--frame-times {arg}: no frame time");
                }
                times
            }
            None => Vec::new(),
        }
    };
    let mut frame_number = 0usize;
    let mut first_game_frame = true;
    let mut fps = FpsMeter::new(last);
    // The look's mouse motion from both window sources (`MouseMotion`).
    let mut mouse = MouseMotion::new();
    mouse.grabbed(locked_at_open);
    // Where the free cursor is on the menu layer, in window pixels.
    let mut cursor = [0.0f32; 2];
    // The wheel's turns since the last frame: (up, down).
    let mut wheel = (false, false);

    let frame =
        move |event: Event<()>, elwt: &ActiveEventLoop| match event {
            Event::WindowEvent { window_id, event } if window_id == scene.window.id() => match event {
                WindowEvent::CloseRequested => {
                    quit("window close requested");
                    elwt.exit();
                }
                WindowEvent::KeyboardInput {
                    event: KeyEvent { physical_key: PhysicalKey::Code(code), state, .. },
                    ..
                } => match (code, state) {
                    (c, ElementState::Pressed) => {
                        held.insert(c);
                    }
                    (c, ElementState::Released) => {
                        held.remove(&c);
                    }
                },
                WindowEvent::MouseInput { button, state, .. } => match state {
                    ElementState::Pressed => {
                        mouse_btns.insert(button);
                    }
                    ElementState::Released => {
                        mouse_btns.remove(&button);
                    }
                },
                WindowEvent::MouseWheel { delta, .. } => {
                    let y = match delta {
                        winit::event::MouseScrollDelta::LineDelta(_, y) => y as f64,
                        winit::event::MouseScrollDelta::PixelDelta(p) => p.y,
                    };
                    wheel.0 |= y > 0.0;
                    wheel.1 |= y < 0.0;
                }
                WindowEvent::Resized(size) => scene.resize(size),
                WindowEvent::CursorMoved { position, .. } => {
                    // On the menu layer the cursor stays free/visible — no look-accumulate, no recentre.
                    if layers.active() == LAYER_MENU {
                        cursor = [position.x as f32, position.y as f32];
                        return;
                    }
                    let (cx, cy) = (scene.size.width as f64 / 2.0, scene.size.height as f64 / 2.0);
                    if mouse.cursor_moved((position.x, position.y), (cx, cy)) {
                        let _ = scene.window.set_cursor_position(winit::dpi::PhysicalPosition::new(cx, cy));
                    }
                }
                WindowEvent::RedrawRequested => {
                    if game.finished() {
                        quit("game finished (an offscreen run ends once its last world-shot is written)");
                        elwt.exit();
                        return;
                    }
                    let now = std::time::Instant::now();
                    let interval = (now - last).as_secs_f32();
                    // RunFrame's step (`0x4C16E0`) on the frame before's time `[0x1176048]`, start to start: in the
                    // original's front end its steps add up to the wall clock (`integrator/flashclock/mem.tsv`).
                    // A diagnostic run's own frame times stand for it.
                    let mut input = interval;
                    if offscreen && !frame_times.is_empty() {
                        input = frame_times[frame_number % frame_times.len()];
                        frame_number += 1;
                    }
                    let own_dt = game.frame_dt();
                    if let Some(dt) = own_dt {
                        input = dt;
                    }
                    // The state flag (`0x4C1708`) is read only in a networked session, which a single-player game's
                    // session never is (`[0xDFBD75]` = 0, `0x6CECF0`).
                    time.timescale = game.time_scale();
                    time.frame_step(input, game.pause_byte(), true);
                    // RunFrame's keep-awake clock `[0xDFDCC4]` (`0x630F3D..0x630F5F`): at 0 or under, `0x630EA0`.
                    keep_awake -= time.dt;
                    if keep_awake.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
                        keep_awake = KEEP_AWAKE_SECONDS;
                        if !std::mem::replace(&mut keep_awake_reported, true) {
                            println!("[unported] 0x00630EA0 the keep-awake key: every {KEEP_AWAKE_SECONDS} s of sim time the exe sends Windows one input record (the import called at 0x630EE2); the port sends none");
                        }
                    }
                    // The master update `0x4C14F0`: its counters, then `0x84AE70` and the layer stack below.
                    time.master_tick();
                    if !std::mem::replace(&mut master_unported_reported, true) {
                        println!("[unported] 0x0084AE70 the memory alert level (the heap thresholds of [pcwin_Memory], timed on the master update's milliseconds [0x11765CC]): owner the allocator; not run");
                        println!("[unported] 0x006B4A70 the master update's tail (0x4C1550 at 0x4C1540): the debug bits [0xD8A3AC]/[0xD8A3C0]/[0xD8A3EC] calls 0x4B72D0, 0x4B7460, 0x4B1120, 0x872D30 and 0x4C2520; not run");
                    }
                    let real_dt = time.frame_dt;
                    // The state's vsync answer for this frame's flip: the shell and loading states (the menu and loading
                    // layers, and a play frame under the loading screen) answer 1, ingame and pause 0.
                    vsync_wanted = layers.active() != LAYER_GAME || game.loading_screen();
                    scene.set_frame_dt(own_dt);
                    last = now;
                    fps.frame(now, interval);
                    fps.stage(&mut scene);
                    // Rising key edges this frame (menu nav) + poll the gamepad up front so
                    // both the menu and the game layers see fresh input.
                    let pressed: std::collections::HashSet<KeyCode> = held.difference(&prev_held).copied().collect();
                    let released: std::collections::HashSet<KeyCode> = prev_held.difference(&held).copied().collect();
                    prev_held = held.clone();
                    let (wheel_up, wheel_down) = std::mem::take(&mut wheel);
                    gamepad.update();

                    // MENU layer: the shell owns the frame — nav + draw + render live in the game. On
                    // StartLoad, spawn the loader (reading the game's stored selection), grab the cursor,
                    // reset the loading clock, and climb.
                    if layers.active() == LAYER_MENU {
                        let outcome = {
                            let input = Input { bindings: &bindings, keys: &held, mouse: &mouse_btns, gamepad: &gamepad, scripted: &[] };
                            let mut ctx = Ctx { world: &world, scope, scene: &mut scene, input: &input, pressed: &pressed, released: &released, cursor, wheel_up, wheel_down, mouse_delta: (0.0, 0.0), time: &time, window: &window, dt: real_dt };
                            game.menu(&mut ctx)
                        };
                        if let Some(read) = game.take_bindings() {
                            bindings = read;
                        }
                        match outcome {
                            MenuOutcome::Stay => return,
                            MenuOutcome::Exit(reason) => {
                                quit(reason);
                                elwt.exit();
                                return;
                            }
                            MenuOutcome::StartLoad => {
                                rx = Some(game.spawn_loader(progress.clone()));
                                if grab_on_load {
                                    mouse.grabbed(grab_cursor(&window));
                                }
                                load_start = std::time::Instant::now();
                                // Actually LEAVE the menu layer this frame — `set_target` alone only moves
                                // the target, so without climbing here `active()` stays LAYER_MENU and the
                                // menu block re-runs forever (the loader completes but the LOADING poll +
                                // GAME realize below never run — the world loads yet the screen stays on
                                // the shell). Advance to LOADING so next frame drives the loading screen.
                                layers.set_target(LAYER_LOADING);
                                while !layers.settled() {
                                    let _ = layers.advance();
                                }
                                return;
                            }
                        }
                    }

                    // LOADING layer: poll the background loader and realize the world exactly once on its
                    // completion, then let the game settle it over as many frames as it asks for; the
                    // target rises when it has.
                    if layers.active() == LAYER_LOADING {
                        let loaded = if settling {
                            None
                        } else {
                            match poll_loader(rx.as_ref()) {
                                LoaderPoll::Pending => None,
                                LoaderPoll::Failed(why) => {
                                    eprintln!("[app] {why}");
                                    *failure.borrow_mut() = Some(why);
                                    elwt.exit();
                                    return;
                                }
                                LoaderPoll::Data(data) => Some(data),
                            }
                        };
                        if loaded.is_some() || settling {
                            let input = Input { bindings: &bindings, keys: &held, mouse: &mouse_btns, gamepad: &gamepad, scripted: &[] };
                            let mut ctx = Ctx { world: &world, scope, scene: &mut scene, input: &input, pressed: &pressed, released: &released, cursor, wheel_up, wheel_down, mouse_delta: (0.0, 0.0), time: &time, window: &window, dt: real_dt };
                            if let Some(data) = loaded {
                                // The loader has answered; its channel is not polled again.
                                rx = None;
                                game.setup(&mut ctx, data);
                            }
                            match game.settle(&mut ctx) {
                                Settle::Loading => settling = true,
                                Settle::Drawn => {
                                    settling = true;
                                    return;
                                }
                                Settle::Done => {
                                    settling = false;
                                    layers.set_target(LAYER_GAME);
                                }
                            }
                        }
                    }
                    while !layers.settled() {
                        let _ = layers.advance();
                    }

                    // While still loading, draw the game's loading screen or render the plate/spinner,
                    // and stop here.
                    if layers.active() != LAYER_GAME {
                        // Mouse motion before the game layer is not look input: it is dropped here,
                        // not carried into the first game frame.
                        mouse.take();
                        let own = {
                            let input = Input { bindings: &bindings, keys: &held, mouse: &mouse_btns, gamepad: &gamepad, scripted: &[] };
                            let mut ctx = Ctx { world: &world, scope, scene: &mut scene, input: &input, pressed: &pressed, released: &released, cursor, wheel_up, wheel_down, mouse_delta: (0.0, 0.0), time: &time, window: &window, dt: real_dt };
                            game.draw_loading(&mut ctx)
                        };
                        if own {
                            return;
                        }
                        let t = load_start.elapsed().as_secs_f32();
                        let dt = (t - bar_last_t).max(0.0);
                        bar_last_t = t;
                        bar_shown += (progress.fraction() - bar_shown) * (1.0 - (-6.0 * dt).exp());
                        match scene.render_loading(t, bar_shown) {
                            Ok(()) => {}
                            Err(SurfaceError::Lost | SurfaceError::Outdated) => scene.resize(scene.size),
                            Err(SurfaceError::Occluded) => {}
                            Err(e) => eprintln!("surface error: {e:?}"),
                        }
                        return;
                    }

                    // GAME layer: the game hooks, the master update once a frame (`0x630FAC`/`0x630FC2`).
                    let mouse_delta = mouse.take();

                    let input = Input { bindings: &bindings, keys: &held, mouse: &mouse_btns, gamepad: &gamepad, scripted: &[] };
                    let mut ctx = Ctx { world: &world, scope, scene: &mut scene, input: &input, pressed: &pressed, released: &released, cursor, wheel_up, wheel_down, mouse_delta, time: &time, window: &window, dt: real_dt };
                    // Retail's frame order (`FUN_004C9740`): the physics step (`0x4036F0`) runs before the
                    // vehicle-control pump (`0x532F80`) and the camera, which read the bodies the step moved;
                    // the inputs the frame reads act on the next frame's step. The first play frame has no camera
                    // built yet for the step's population anchors, so it builds one first.
                    let mut stages = [0.0f32; 6];
                    let cam = if first_game_frame {
                        first_game_frame = false;
                        let t = std::time::Instant::now();
                        let cam = game.update(&mut ctx);
                        stages[1] = t.elapsed().as_secs_f32();
                        let t = std::time::Instant::now();
                        game.master_update(&mut ctx);
                        stages[0] = t.elapsed().as_secs_f32();
                        cam
                    } else {
                        let t = std::time::Instant::now();
                        game.master_update(&mut ctx);
                        stages[0] = t.elapsed().as_secs_f32();
                        let t = std::time::Instant::now();
                        let cam = game.update(&mut ctx);
                        stages[1] = t.elapsed().as_secs_f32();
                        cam
                    };
                    let t = std::time::Instant::now();
                    game.render_prep(&mut ctx);
                    stages[2] = t.elapsed().as_secs_f32();
                    let t = std::time::Instant::now();
                    game.ui(&mut ctx);
                    stages[3] = t.elapsed().as_secs_f32();

                    if game.loading_screen() && game.draw_loading(&mut ctx) {
                        return;
                    }
                    match cam.projection {
                        CameraProjection::Record(record) => scene.set_view_record(cam.view, record),
                        CameraProjection::Perspective { near, far, horizontal_fov } => {
                            scene.set_view(cam.view, near, far);
                            if let Some(fov) = horizontal_fov {
                                scene.set_view_horizontal_fov(fov);
                            }
                        }
                    }
                    let t = std::time::Instant::now();
                    let drawn = if game.loading_screen() {
                        scene.render_loading(load_start.elapsed().as_secs_f32(), 1.0)
                    } else {
                        scene.render(scope, &world.borrow())
                    };
                    stages[4] = t.elapsed().as_secs_f32();
                    match drawn {
                        Ok(()) => {}
                        Err(SurfaceError::Lost | SurfaceError::Outdated) => scene.resize(scene.size),
                        Err(SurfaceError::Occluded) => {}
                        Err(e) => eprintln!("surface error: {e:?}"),
                    }
                    if offscreen && !game.loading_screen() {
                        let t = std::time::Instant::now();
                        scene.wait_idle().unwrap_or_else(|e| panic!("[app] offscreen: {e}"));
                        stages[5] = t.elapsed().as_secs_f32();
                        // With no present, the wait for the GPU stands in the window for the driver's throttle that a
                        // presented frame's next render calls meet (retail's window holds it: sum dt / wall 0.981).
                        work.frame(now.elapsed().as_secs_f32(), scene.frame_stats(), stages);
                    }
                    // The play session's end: the world and its GPU content go, the next play is a new world, and the
                    // menu layer runs the front end the game has made ready.
                    let leave = {
                        let input = Input { bindings: &bindings, keys: &held, mouse: &mouse_btns, gamepad: &gamepad, scripted: &[] };
                        let mut ctx = Ctx { world: &world, scope, scene: &mut scene, input: &input, pressed: &pressed, released: &released, cursor, wheel_up, wheel_down, mouse_delta: (0.0, 0.0), time: &time, window: &window, dt: real_dt };
                        game.leave(&mut ctx)
                    };
                    if leave == Some(Leave::FrontEnd) {
                        println!("[app] leave: the play session ended; the front end runs");
                        scene.clear_world(scope);
                        *world.borrow_mut() = World::new();
                        scope = crate::scene::WorldScope::new();
                        first_game_frame = true;
                        settling = false;
                        rx = None;
                        if grab_on_load {
                            if let Err(e) = window.set_cursor_grab(CursorGrabMode::None) {
                                eprintln!("[app] cursor release refused ({e})");
                            }
                            window.set_cursor_visible(true);
                            mouse.grabbed(false);
                        }
                        layers.set_target(LAYER_MENU);
                        while !layers.settled() {
                            let _ = layers.advance();
                        }
                    }
                }
                _ => {}
            },
            Event::DeviceEvent { event: DeviceEvent::MouseMotion { delta }, .. } => {
                if mouse.raw_motion(delta) {
                    eprintln!("[app] absolute-coordinate raw input detected -> cursor-recentre mode");
                }
            }
            Event::AboutToWait => {
                // The frame cap `0x4F59A0` spins only in mode 1 (`0x4F5A54..0x4F5AD7`); in modes 0 and 2 it posts the
                // flip with the game state's vsync answer (`0x4F5B0A`). A frame whose state asked for vsync is followed
                // at the display's next refresh (`[Render] RefreshRate`); otherwise the next frame starts at once.
                if !std::mem::replace(&mut flip_request_reported, true) {
                    println!("[unported] 0x004F5B0A the flip request's reader: the render view's +0x34 (0x8528B0) keeps the vsync answer at +0x2D10 and its reader is not read; the port waits one [Render] RefreshRate period after a frame that asked for vsync (INFERRED from the answer's name)");
                }
                let next = last + refresh_period;
                if vsync_wanted && std::time::Instant::now() < next {
                    elwt.set_control_flow(ControlFlow::WaitUntil(next));
                } else {
                    scene.window.request_redraw();
                }
            }
            _ => {}
        };
    frame
}

#[cfg(test)]
mod tests {
    use super::{poll_loader, LoaderPoll, MouseMotion, MouseSource};

    const CENTRE: (f64, f64) = (640.0, 360.0);

    /// A loader that answers with an error, or ends without answering, is a failure the run reports;
    /// an unanswered one is pending, and data passes through.
    #[test]
    fn a_failed_world_load_is_reported_as_a_failure() {
        let (tx, rx) = std::sync::mpsc::channel::<Result<u32, String>>();
        assert_eq!(poll_loader(Some(&rx)), LoaderPoll::Pending);
        assert_eq!(poll_loader::<u32>(None), LoaderPoll::Pending);
        tx.send(Err("CameraCarPresetLink: no preset".to_string())).unwrap();
        assert_eq!(poll_loader(Some(&rx)), LoaderPoll::Failed("load failed: CameraCarPresetLink: no preset".to_string()));
        tx.send(Ok(7)).unwrap();
        assert_eq!(poll_loader(Some(&rx)), LoaderPoll::Data(7));
        drop(tx);
        assert_eq!(poll_loader(Some(&rx)), LoaderPoll::Failed("loader thread died".to_string()));
    }

    /// Raw deltas until raw is the source.
    fn latch_raw(m: &mut MouseMotion) {
        for _ in 0..MouseMotion::SANE_EVENTS {
            assert!(!m.raw_motion((1.0, 0.0)));
        }
        assert_eq!(m.source, MouseSource::Raw);
        m.take();
    }

    /// Where the cursor stood at the grab is not motion: before raw takes over, the first cursor
    /// event after a grab adds nothing; once raw is the source, no cursor event reaches the delta.
    #[test]
    fn the_grab_offset_never_reaches_the_look() {
        let mut m = MouseMotion::new();
        m.grabbed(false);
        assert!(m.cursor_moved((168.0, 310.0), CENTRE));
        assert_eq!(m.take(), (0.0, 0.0));
        assert!(m.cursor_moved((643.0, 359.0), CENTRE));
        assert_eq!(m.take(), (3.0, -1.0));

        let mut m = MouseMotion::new();
        m.grabbed(false);
        m.cursor_moved((168.0, 310.0), CENTRE);
        latch_raw(&mut m);
        m.grabbed(false);
        m.cursor_moved((168.0, 310.0), CENTRE);
        m.raw_motion((2.0, -1.0));
        m.cursor_moved((650.0, 360.0), CENTRE);
        assert_eq!(m.take(), (2.0, -1.0));
    }

    /// A locked cursor is never recentred and never a source: the raw deltas are the motion from
    /// the first event, the cursor's offsets add nothing, and a large delta is still a delta.
    #[test]
    fn a_locked_cursor_reads_raw_deltas_and_is_never_recentred() {
        let mut m = MouseMotion::new();
        m.grabbed(true);
        assert_eq!(m.source, MouseSource::Raw);
        assert!(!m.cursor_moved((168.0, 310.0), CENTRE));
        assert!(!m.cursor_moved((168.0, 310.0), CENTRE));
        assert_eq!(m.take(), (0.0, 0.0));
        assert!(!m.raw_motion((5.0, -2.0)));
        assert!(!m.cursor_moved((168.0, 310.0), CENTRE));
        assert_eq!(m.take(), (5.0, -2.0));
        assert!(!m.raw_motion((2500.0, 0.0)));
        assert_eq!(m.source, MouseSource::Raw);
        assert_eq!(m.take(), (2500.0, 0.0));
    }

    /// Raw motion is taken once a frame: what arrives between two takes is in the second, frames
    /// with no motion give nothing, and nothing is carried over or repeated.
    #[test]
    fn raw_motion_is_taken_once_per_frame() {
        let mut m = MouseMotion::new();
        latch_raw(&mut m);
        m.raw_motion((3.0, 1.0));
        assert_eq!(m.take(), (3.0, 1.0));
        assert_eq!(m.take(), (0.0, 0.0));
        m.raw_motion((2.0, 0.0));
        m.raw_motion((2.0, -4.0));
        assert_eq!(m.take(), (4.0, -4.0));
        assert_eq!(m.take(), (0.0, 0.0));
    }

    /// A raw event carrying an absolute coordinate turns the cursor into the source for good: the
    /// cursor's offsets from the centre are the motion, and later raw events add nothing.
    #[test]
    fn an_absolute_raw_stream_falls_back_to_the_cursor() {
        let mut m = MouseMotion::new();
        m.cursor_moved((640.0, 360.0), CENTRE);
        assert!(m.raw_motion((10444.0, 128250.0)));
        assert_eq!(m.source, MouseSource::Cursor);
        m.cursor_moved((652.0, 355.0), CENTRE);
        assert!(!m.raw_motion((10450.0, 128250.0)));
        m.cursor_moved((637.0, 360.0), CENTRE);
        assert_eq!(m.take(), (9.0, -5.0));
        assert!(!m.raw_motion((1.0, 1.0)));
        assert_eq!(m.take(), (0.0, 0.0));
    }
}
