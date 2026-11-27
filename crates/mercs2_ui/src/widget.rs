//! The retained-mode **widget tree** behind the `Hud.*` Lua surface.
//!
//! Retail drives the HUD through a Scaleform GFx overlay; the `Hud.*` cfuncs are a retained-mode widget
//! API — you `Create*Widget` a node, set its location/color/visibility/anchoring, parent it into the
//! tree, and mutate its per-kind data (image texture, text string, sprite frame, …). The engine owns
//! this widget state; the renderer walks the tree each frame to draw it. This module is that owned
//! state model: a handle registry of [`Widget`] nodes with the full property set the Lua reads back, so
//! `Set*`→`Get*` round-trip for real (a HUD script that hides a widget actually hides it). The GFx
//! *rasterization* (drawing the tree) is a separate render pass; here we own the scene-graph state.

use std::collections::{BTreeMap, HashMap};

/// Widget node type (`Hud.Create*Widget`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WidgetKind {
    /// A plain container/group node (`CreateWidget`).
    Container,
    /// A textured quad (`CreateImageWidget`).
    Image,
    /// A text label (`CreateTextWidget`).
    Text,
    /// An animated sprite sheet (`CreateSpriteWidget`).
    Sprite,
    /// A Bink movie surface (`CreateMovieWidget`).
    Movie,
    /// An embedded Scaleform `.swf` (`CreateFlashWidget`).
    Flash,
    /// A minimap surface (`MinimapCreate`).
    Minimap,
}

/// `Image` widget data.
#[derive(Clone, Debug, Default)]
pub struct ImageData {
    pub texture: String,
    pub rotation: f32,
    /// `(u0, v0, u1, v1)` texture coordinates.
    pub tex_coords: [f32; 4],
    pub tiling: bool,
}

/// `Text` widget data.
#[derive(Clone, Debug)]
pub struct TextData {
    pub text: String,
    pub font: String,
    pub wrapping: bool,
    /// 0 = left, 1 = center, 2 = right (`SetTextJustification`).
    pub justification: u8,
    pub scale: f32,
}

impl Default for TextData {
    fn default() -> Self {
        TextData { text: String::new(), font: String::new(), wrapping: false, justification: 0, scale: 1.0 }
    }
}

/// `Sprite` widget data.
#[derive(Clone, Debug, Default)]
pub struct SpriteData {
    pub texture: String,
    pub texture_size: [f32; 2],
    pub frame_size: [f32; 2],
    pub frame: u32,
    pub animating: bool,
}

/// `Movie` widget data.
#[derive(Clone, Debug, Default)]
pub struct MovieData {
    pub file: String,
    pub playing: bool,
    pub frame: u32,
    /// The end-callback registered by `Hud.SetMovieEndCallback` (`0x005BC640`), as an **opaque id**.
    ///
    /// Retail stores a Lua ref, not a closure, and so do we — the `mlua::Function` and its context
    /// arguments are held by the binding layer and keyed on this id, which keeps `mercs2_ui` free of a
    /// Lua dependency. See [`WidgetTree::take_movie_end_fires`] for how it is dispatched.
    pub end_callback: Option<u32>,
    /// Whether this movie's end callback has already been queued, so a still-`playing` movie cannot
    /// fire it twice.
    pub end_fired: bool,
    /// `MovieWidget:Play(bLoop)`'s loop flag (`PlayMovie` `0x005BC330`, stored at `+0x144`).
    pub looping: bool,
}

/// `Flash` (Scaleform) widget data.
#[derive(Clone, Debug)]
pub struct FlashData {
    pub swf: String,
    pub play_speed: f32,
    pub playing: bool,
    /// FSCommand name → the retained callback `SetFlashCallback` registered for it, as an opaque id.
    pub callbacks: BTreeMap<String, u32>,
}

impl Default for FlashData {
    fn default() -> Self {
        FlashData { swf: String::new(), play_speed: 1.0, playing: true, callbacks: BTreeMap::new() }
    }
}

/// An argument a script hands a movie's ActionScript.
#[derive(Clone, Debug, PartialEq)]
pub enum FlashArg {
    Nil,
    Bool(bool),
    Number(f64),
    Text(String),
}

/// What `Widget:SetFullscreen(sType)` asked for: the scripts pass `true`, `"pan and scan"` or
/// `"Letterbox"`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fullscreen {
    Off,
    On,
    PanAndScan,
    Letterbox,
}

/// The widget a request names to mean the shell's movie, for an engine call that addresses it by role.
pub const SHELL_MOVIE: u64 = 0;

/// What a script asked of a movie. Queued in call order; the player that serves them lives in the
/// engine, so this crate stays free of it.
#[derive(Clone, Debug, PartialEq)]
pub enum FlashRequest {
    /// `SetFlashSwfFile(uId, sName, fCallback, tData)`; `None` unloads. `done` fires once the movie is up.
    Open { file: Option<String>, done: Option<u32> },
    /// `CallFlashScriptFunction(uId, sName, ...)`.
    Invoke { name: String, args: Vec<FlashArg> },
    /// `SendFlashInput(uId, nButton, sAction)`.
    Input { button: i64, action: FlashAction },
    /// `SendFlashLeftAnalogInput` / `SendFlashRightAnalogInput`.
    Analog { right: bool, x: f32, y: f32 },
    /// `RestartFlash(uId)`.
    Restart,
}

/// The third argument of `SendFlashInput`, by its first letter (`FUN_005BAC20`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlashAction {
    /// Anything but `h` or `r`; the scripts pass `"p"`.
    Press,
    Hold,
    Release,
}

/// `Minimap` widget data.
#[derive(Clone, Debug, Default)]
pub struct MinimapData {
    pub player_location: [f32; 2],
    pub focus_location: [f32; 2],
    pub rotation: f32,
    pub range: f32,
    pub radius: f32,
    pub owner: u64,
    /// Objective blips: id → world location.
    pub objectives: HashMap<u64, [f32; 3]>,
}

/// An in-flight `InterpolateWidget` animation.
///
/// **This is the spine of the game's whole GUI**, not a cosmetic tween. `MrxGuiBase`'s animation queue
/// (`Widget:AnimateToPoint` → `_HandleAnimationComplete`, `mrxguibase.lua:635-720`) drives every
/// widget move/fade by calling `_GuiInternal.InterpolateWidget(uId, nTime, …, _HandleAnimationComplete,
/// {self}, …)` and **continuing the chain from the completion callback**. If the callback never fires,
/// the queue stalls at its first entry and everything downstream of it — the cinematic fade-in that
/// starts the intro movie, and so the release of `STATE_WAITFORGAME` — never happens.
#[derive(Clone, Debug)]
pub struct WidgetAnim {
    /// Total duration in seconds, as the script requested it.
    pub duration: f32,
    /// Seconds still to run. Reaching `<= 0` snaps to the target and queues the callback.
    pub remaining: f32,
    /// Rect at the moment the animation was issued.
    pub from_location: [f32; 4],
    /// Rect to reach.
    pub to_location: [f32; 4],
    /// Colour at issue time, and the target.
    pub from_color: [f32; 4],
    pub to_color: [f32; 4],
    /// Completion callback, as an **opaque id** — retail stores a Lua ref, and so do we, which keeps
    /// this crate free of a Lua dependency. See [`WidgetTree::take_anim_completions`].
    pub on_complete: Option<u32>,
}

/// The sentinel the game passes for "leave this channel alone" in `InterpolateWidget`'s colour
/// arguments (`mrxguibase.lua:715` defaults each of R/G/B/Translucency to `-4096`).
pub const COLOR_UNCHANGED: f32 = -4096.0;

/// A single widget node.
#[derive(Clone, Debug)]
pub struct Widget {
    pub kind: WidgetKind,
    /// The widget's screen **rect**, `[x1, y1, x2, y2]` — not a point. The game's
    /// `MrxGui.Widget:SetLocation(x1, y1, x2, y2)` passes four coordinates and
    /// `Widget:GetLocation()` destructures four back (`mrxguibase.lua:746/759`); returning fewer
    /// makes callers like `MrxGuiLoadScreen.InitSaveIcon` compute on a nil.
    pub location: [f32; 4],
    /// The corrected rect `+0x40..+0x4C`, same `[x1, y1, x2, y2]` layout: a cache, written by the rescale
    /// core `0x00627DA0` when a trigger runs (see [`WidgetTree::set_rect`]) or by
    /// `SetWidgetCorrectedLocation` (`0x005B53C0` → vtable `+0x24`). Nothing recomputes it on read.
    pub corrected_location: [f32; 4],
    /// RGBA in the caller's domain (the game passes D3DCOLOR-style `0..255`); default white/opaque.
    pub color: [f32; 4],
    pub visible: bool,
    pub sleep: bool,
    pub ignores_pause: bool,
    pub highlightable: bool,
    /// `SetWidgetAnchoring(uId, h, v)`: each −1 left/top, 0 centre, 1 right/bottom
    /// (`Widget:SetAnchoring`, `mrxguibase.lua:792`); a new widget is left/top (ctor `0x00626DA0`).
    pub anchoring: [i32; 2],
    pub viewport: i32,
    pub fullscreen: Fullscreen,
    /// `SetWidgetUseResolutionCorrection` (`+0x60`), on for a new widget: an anchored edge sits where
    /// it sits in the 640×480 frame scaled onto its parent, rather than at its raw coordinate.
    pub use_resolution_correction: bool,
    pub parent: Option<u64>,
    /// `+0x61`: the rescale core places this widget in its parent's frame (`0x00627DE1`). Set exactly
    /// when a parent is set (the Xbox 360 twin of `AddWidgetChild`, `0x8238EB20`, stores `parent != 0`
    /// beside the parent) and cleared by `RemoveAllWidgetChildren` (`0x00627B70`).
    pub relative_to_parent: bool,
    /// Children in the order they were added (the parent's `+0xF0` list appends).
    pub children: Vec<u64>,
    /// Draw order (higher = front); `PushWidgetToFront/Back` restamp it.
    pub z: i32,
    pub image: Option<ImageData>,
    pub text: Option<TextData>,
    pub sprite: Option<SpriteData>,
    pub movie: Option<MovieData>,
    pub flash: Option<FlashData>,
    pub minimap: Option<MinimapData>,
    /// The in-flight `InterpolateWidget` animation, if any. See [`WidgetAnim`].
    pub anim: Option<WidgetAnim>,
    /// `SetWidgetUpdateCallback`'s retained callback, as an opaque id; `nil` clears it (`0x005B6460`).
    pub update_callback: Option<u32>,
}

impl Widget {
    fn new(kind: WidgetKind, z: i32) -> Self {
        Widget {
            kind,
            // The Flash ctor (`0x0061B0A0`) places itself at (0, 0, 100, 100); every other kind at 0.
            location: if matches!(kind, WidgetKind::Flash) { [0.0, 0.0, 100.0, 100.0] } else { [0.0; 4] },
            corrected_location: [0.0; 4],
            color: [255.0, 255.0, 255.0, 255.0],
            visible: true,
            sleep: false,
            ignores_pause: false,
            highlightable: false,
            anchoring: [-1, -1],
            viewport: 0,
            fullscreen: Fullscreen::Off,
            use_resolution_correction: true,
            parent: None,
            relative_to_parent: false,
            children: Vec::new(),
            z,
            image: matches!(kind, WidgetKind::Image).then(ImageData::default),
            text: matches!(kind, WidgetKind::Text).then(TextData::default),
            sprite: matches!(kind, WidgetKind::Sprite).then(SpriteData::default),
            movie: matches!(kind, WidgetKind::Movie).then(MovieData::default),
            flash: matches!(kind, WidgetKind::Flash).then(FlashData::default),
            minimap: matches!(kind, WidgetKind::Minimap).then(MinimapData::default),
            anim: None,
            update_callback: None,
        }
    }
}

/// What the rescale core `0x00627DA0` reads, in the exe's encodings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RescaleInputs {
    /// The viewport's size `[vp+0x28]`, `[vp+0x2C]` converted to f32 (`cvtsi2ss`, `0x00627DE5`), with
    /// `vp = [0x00DFC2F8] + widget+0x1C · 0xE80`. `None` when the widget's viewport index `+0x1C` is
    /// negative.
    pub viewport: Option<[f32; 2]>,
    /// `[[0x00DFC2F8]+0x2BD0]`.
    pub aspect: f32,
    /// The authored rect `+0x30..+0x3C`, `[x0, y0, x1, y1]`.
    pub rect: [f32; 4],
    /// `+0x68`: 0 anchored, 2 letterbox, 3 the `'p'` mode; any other value takes the whole viewport.
    pub mode: u32,
    /// `+0x6C`: 0 left, 1 right, 2 centre; any other value keeps the authored x.
    pub h_anchor: u32,
    /// `+0x70`: 3 top, 4 bottom, 2 centre; any other value keeps the authored y.
    pub v_anchor: u32,
    /// `+0x60`.
    pub resolution_correction: bool,
    /// The parent's rects through its vtable `+0x1C` (`+0x30`) and `+0x20` (`+0x40`), when the widget's
    /// `+0x61` is set and it has a parent `+0xEC` (`0x00627DE1`, `0x00627E14`); otherwise `None`.
    pub parent_frames: Option<([f32; 4], [f32; 4])>,
}

/// `[0x00BEA95C]`, the vertical unit's scale (1/480 as an f32).
const K480: f32 = f32::from_bits(0x3B08_8889);
/// `[0x00BEAC58]` / `[0x00BEAAC8]`: the 640×480 design frame.
const DESIGN_W: f32 = 640.0;
const DESIGN_H: f32 = 480.0;
/// `[0x00BEAE54]`: the letterbox content height over width.
const LETTERBOX: f32 = 0.5625;

/// The rescale core `0x00627DA0` (`Widget::CorrectForResolution`, base vtable `+0x70`): the screen rect
/// the widget stores through its vtable `+0x24` into `+0x40..+0x4C`. Every f32 operation is the exe's,
/// in its order (`0x00627DA0..0x00628209`), so the result is bit-exact on finite values (G2a,
/// [`GATES.md`](https://github.com/Mercenaries-Fan-Build/notes-on-the-released-game/blob/main/docs/reverse_engineer/hud_pda/GATES.md)).
pub fn rescale(i: &RescaleInputs) -> [f32; 4] {
    let Some([w, h]) = i.viewport else {
        // `0x00627DB3`: a negative viewport index stores (0, 0, 100, 100) (`[0x00B92870]` = 100.0).
        return [0.0, 0.0, 100.0, 100.0];
    };
    let aspect = i.aspect;
    let (a, b) = i.parent_frames.unwrap_or(([0.0, 0.0, DESIGN_W, DESIGN_H], [0.0, 0.0, w, h]));
    // `0x00627F03..0x00627F19`.
    let sx = (b[2] - b[0]) / (a[2] - a[0]);
    let sy = (b[3] - b[1]) / (a[3] - a[1]);
    let [x0, y0, x1, y1] = i.rect;
    match i.mode {
        0 => {}
        2 => {
            // `0x00627FE2`.
            let t = 1.0 / aspect * w * LETTERBOX * 0.5;
            let mid = h * 0.5;
            return [0.0, mid - t, w, t + mid];
        }
        3 => {
            // `0x00627F73`: each edge clamped outward to the viewport; an unordered compare keeps the
            // computed value (`jbe` / `ja` on `comiss`).
            let half_w = w * 0.5;
            let half_span = aspect * w * 0.5;
            let mut left = half_w - half_span;
            if left > 0.0 {
                left = 0.0;
            }
            let half_h = h * 0.5;
            let mut top = half_h - half_h;
            if top > 0.0 {
                top = 0.0;
            }
            let span = half_span + half_w;
            let right = if w > span { w } else { span };
            let height = half_h + half_h;
            let bottom = if h > height { h } else { height };
            return [left, top, right, bottom];
        }
        _ => return [0.0, 0.0, w, h],
    }
    // Mode 0, the anchor path `0x0062801D`.
    let unit = h * K480;
    let width = (x1 - x0) * aspect * unit;
    let height = (y1 - y0) * unit;
    let c = i.resolution_correction;
    let (out_x0, out_x1) = match i.h_anchor {
        0 => {
            let l = if c { (x0 - a[0]) * sx + b[0] } else { x0 };
            (l, width + l)
        }
        1 => {
            let r = if c { w - (((DESIGN_W - x1) - (DESIGN_W - a[2])) * sx + (w - b[2])) } else { x1 };
            (r - width, r)
        }
        2 => {
            let mut m = (x1 + x0) * 0.5;
            if c {
                m = (m - (a[2] + a[0]) * 0.5) * sx + (b[2] + b[0]) * 0.5;
            }
            let half = width * 0.5;
            (m - half, half + m)
        }
        _ => (x0, x1),
    };
    let (out_y0, out_y1) = match i.v_anchor {
        2 => {
            let mut m = (y1 + y0) * 0.5;
            if c {
                m = (m - (a[1] + a[3]) * 0.5) * sy + (b[1] + b[3]) * 0.5;
            }
            let half = height * 0.5;
            (m - half, half + m)
        }
        3 => {
            let t = if c { (y0 - a[1]) * sy + b[1] } else { y0 };
            (t, height + t)
        }
        4 => {
            let bot = if c { h - (((DESIGN_H - y1) - (DESIGN_H - a[3])) * sy + (h - b[3])) } else { y1 };
            (bot - height, bot)
        }
        _ => (y0, y1),
    };
    [out_x0, out_y0, out_x1, out_y1]
}

/// A widget's [`Fullscreen`] and anchors in the exe's encodings (`+0x68`, `+0x6C`, `+0x70`).
fn retail_modes(w: &Widget) -> (u32, u32, u32) {
    let mode = match w.fullscreen {
        Fullscreen::Off => 0,
        Fullscreen::On => 1,
        Fullscreen::Letterbox => 2,
        Fullscreen::PanAndScan => 3,
    };
    let h = match w.anchoring[0] {
        -1 => 0,
        1 => 1,
        _ => 2,
    };
    let v = match w.anchoring[1] {
        -1 => 3,
        1 => 4,
        _ => 2,
    };
    (mode, h, v)
}

/// One viewport slot of the render-view object `[0x00DFC2F8]` (`view + i·0xE80`): the rect
/// `[slot+0x20]`, `[slot+0x24]`, `[slot+0x28]`, `[slot+0x2C]` as integers (`0x00609F78`). The rescale
/// core reads the last two as the viewport's size (`0x00627DE5`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ViewportSlot {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

/// What the HUD reads from the render-view object `[0x00DFC2F8]` (`0x017CFAF0`): the slots, the slot
/// the screen-size check reads (`[view+0x2B92]`), and the aspect `[view+0x2BD0]` (display aspect over
/// content aspect, 1.0 unless a script sets a screen ratio).
#[derive(Clone, Debug, PartialEq)]
pub struct ViewportTable {
    pub slots: Vec<ViewportSlot>,
    pub primary: u16,
    pub aspect: f32,
}

/// The parameter bag `0x00609F78` queues for the scripts when the primary slot's size differs from the
/// manager's stored one: `NewScreenWidth`, `NewScreenHeight`, `NewPixelWidth`, `NewPixelHeight`,
/// `NewScreenPositionX`, `NewScreenPositionY` (strings `0x00BBBC58..0x00BBBCAC`), as f32.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScreenEvent {
    pub screen_width: f32,
    pub screen_height: f32,
    /// `[0x00B9B664]` = 1.0 in both pixel fields.
    pub pixel_width: f32,
    pub pixel_height: f32,
    pub position_x: f32,
    pub position_y: f32,
}

/// A widget operation the tree cannot carry out as the exe does.
#[derive(Clone, Debug, PartialEq)]
pub enum WidgetError {
    /// No handle: the exe's binders return nil for an unknown id.
    NoSuchWidget(u64),
    /// A trigger ran before [`WidgetTree::set_viewports`]: the exe's table `[0x00DFC2F8]` exists from
    /// start-up, and the host must say what it holds before any script can move a widget.
    NoViewports,
    /// The widget's viewport index `+0x1C` names a slot the host's table does not have.
    ViewportOutOfRange { widget: u64, index: i32, slots: usize },
    /// The table names a different number of viewports than the one the tree holds. The exe answers
    /// with the `+0x5C` loop over the widget list (`0x00609F52`, in `0x00609EC0`), which needs the
    /// activation list.
    ViewportCountChanged { from: usize, to: usize },
    /// The table's primary slot index is not one of its slots.
    PrimaryViewportMissing { primary: u16, slots: usize },
    /// The widget's class overrides the operation with code this tree does not carry.
    Unported { widget: u64, kind: WidgetKind, what: &'static str },
}

impl std::fmt::Display for WidgetError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WidgetError::NoSuchWidget(w) => write!(f, "no widget {w}"),
            WidgetError::NoViewports => write!(f, "a widget was placed before the host gave the tree its viewport table"),
            WidgetError::ViewportOutOfRange { widget, index, slots } => {
                write!(f, "widget {widget} is on viewport {index}, the host's table has {slots} slots")
            }
            WidgetError::ViewportCountChanged { from, to } => {
                write!(f, "the viewport count changed from {from} to {to}: the +0x5C loop of 0x00609F52 is not ported")
            }
            WidgetError::PrimaryViewportMissing { primary, slots } => {
                write!(f, "the table's primary viewport {primary} is not one of its {slots} slots")
            }
            WidgetError::Unported { widget, kind, what } => write!(f, "widget {widget} ({kind:?}): {what}"),
        }
    }
}

impl std::error::Error for WidgetError {}

/// The HUD widget registry — the retained-mode scene graph the `Hud.*` surface drives and the renderer
/// walks. Handles are stable, non-zero, unique.
#[derive(Default)]
pub struct WidgetTree {
    /// Ordered by handle, i.e. creation order. The movie and animation ticks walk this map to queue
    /// completion callbacks, so a hash map here dispatched them in a different order every run.
    widgets: BTreeMap<u64, Widget>,
    next: u64,
    z_top: i32,
    /// Monotonic id source for retained callbacks. Never reused, so a stale id from a deleted widget
    /// can never be mistaken for a live registration.
    next_callback: u32,
    /// Movie end-callback ids whose movie has finished, awaiting dispatch by the script layer.
    pending_movie_ends: Vec<u32>,
    /// Animation completion ids awaiting dispatch by the script layer.
    pending_anim_completions: Vec<u32>,
    /// What scripts asked of Flash widgets, in call order, for the engine's player.
    flash_requests: Vec<(u64, FlashRequest)>,
    /// Flash callbacks to run, with the FSCommand's argument when there is one.
    flash_fires: Vec<(u32, Option<String>)>,
    /// `Gui.DoSigninCheck` was called and the engine has not picked it up.
    signin: bool,
    /// An engine player plays the movie widgets; see [`Self::attach_movie_player`].
    movie_player: bool,
    /// The viewport table the rescale core reads; `None` until the host gives it.
    viewports: Option<ViewportTable>,
    /// `[[mgr+0x60]+4]`, `[[mgr+0x60]+8]`: the screen size the manager last saw.
    screen_size: Option<[f32; 2]>,
    /// The parameter bags `0x00609F78` queued, awaiting the scripts.
    screen_events: Vec<ScreenEvent>,
}

impl WidgetTree {
    pub fn new() -> Self {
        WidgetTree { widgets: BTreeMap::new(), next: 1, z_top: 0, ..Default::default() }
    }

    /// Queue a script's request of a Flash widget for the engine's player.
    pub fn request_flash(&mut self, handle: u64, request: FlashRequest) {
        self.flash_requests.push((handle, request));
    }

    /// Drain the requests, in call order.
    pub fn take_flash_requests(&mut self) -> Vec<(u64, FlashRequest)> {
        std::mem::take(&mut self.flash_requests)
    }

    /// Take the `Invoke`s queued for one movie (by widget, or by [`SHELL_MOVIE`] when `is_shell`), in
    /// order, as `(function, arguments)`; every other request stays queued.
    pub fn take_flash_invokes(&mut self, widget: u64, is_shell: bool) -> Vec<(String, Vec<FlashArg>)> {
        let mut taken = Vec::new();
        let mut kept = Vec::new();
        for (target, request) in std::mem::take(&mut self.flash_requests) {
            match request {
                FlashRequest::Invoke { name, args } if target == widget || (is_shell && target == SHELL_MOVIE) => taken.push((name, args)),
                request => kept.push((target, request)),
            }
        }
        self.flash_requests = kept;
        taken
    }

    /// An engine movie player now plays the movie widgets: [`Self::tick_movies`] stops ending them, and
    /// the player calls [`Self::movie_finished`] when one runs out.
    pub fn attach_movie_player(&mut self) {
        self.movie_player = true;
    }

    /// A playing, unlooped movie ran out of frames: it stops and its end callback is queued once.
    pub fn movie_finished(&mut self, handle: u64) {
        let Some(m) = self.widgets.get_mut(&handle).and_then(|w| w.movie.as_mut()) else { return };
        m.playing = false;
        if !m.end_fired {
            m.end_fired = true;
            if let Some(id) = m.end_callback {
                self.pending_movie_ends.push(id);
            }
        }
    }

    /// The movie widgets, by handle.
    pub fn movies(&self) -> impl Iterator<Item = (u64, &MovieData)> {
        self.widgets.iter().filter_map(|(id, w)| Some((*id, w.movie.as_ref()?)))
    }

    /// `Gui.DoSigninCheck`: the player pressed start.
    pub fn request_signin(&mut self) {
        self.signin = true;
    }

    /// Whether a sign-in was asked for since the last look.
    pub fn take_signin(&mut self) -> bool {
        std::mem::take(&mut self.signin)
    }

    /// Queue a Flash callback for the script layer.
    pub fn fire_flash(&mut self, callback: u32, param: Option<String>) {
        self.flash_fires.push((callback, param));
    }

    /// Drain the Flash callbacks awaiting dispatch.
    pub fn take_flash_fires(&mut self) -> Vec<(u32, Option<String>)> {
        std::mem::take(&mut self.flash_fires)
    }

    /// Where a widget lands on a `screen` of `[W, H]` pixels: the rescale core `0x00627DA0`, as
    /// `CorrectWidgetForResolution` runs it. `aspect` is the display aspect over the content aspect
    /// (`[[0xDFC2F8]+0x2BD0]`, 1.0 unless a script sets a screen ratio). A widget with a parent is placed
    /// in its parent's rect; one without, in the 640×480 virtual screen mapped onto the whole screen.
    /// Give the tree the viewport table the HUD reads (`[0x00DFC2F8]`). Required before any trigger runs.
    ///
    /// The first table is the manager's initial state. A later one is what `SetResolution` `0x007490E0`
    /// leaves in the view followed by `0x00609F78`: the primary slot's right and bottom edges are
    /// compared with the size the manager stored and, when either differs, a [`ScreenEvent`] is queued
    /// and the size stored. No widget is recomputed (the exe's `+0x5C` loops run on a viewport-count
    /// change, `0x00609F52`, which this returns as an error, and on a change of `[view+0x2BC4]`,
    /// `0x00609922`, which the table does not carry).
    pub fn set_viewports(&mut self, table: ViewportTable) -> Result<(), WidgetError> {
        let primary = *table
            .slots
            .get(table.primary as usize)
            .ok_or(WidgetError::PrimaryViewportMissing { primary: table.primary, slots: table.slots.len() })?;
        if let Some(old) = &self.viewports {
            if old.slots.len() != table.slots.len() {
                return Err(WidgetError::ViewportCountChanged { from: old.slots.len(), to: table.slots.len() });
            }
        }
        let size = [primary.right as f32, primary.bottom as f32];
        if let Some(stored) = self.screen_size {
            if stored != size {
                self.screen_events.push(ScreenEvent {
                    screen_width: size[0],
                    screen_height: size[1],
                    pixel_width: 1.0,
                    pixel_height: 1.0,
                    position_x: primary.left as f32,
                    position_y: primary.top as f32,
                });
            }
        }
        self.screen_size = Some(size);
        self.viewports = Some(table);
        Ok(())
    }

    /// Drain the screen-size events `0x00609F78` queued, in order.
    pub fn take_screen_events(&mut self) -> Vec<ScreenEvent> {
        std::mem::take(&mut self.screen_events)
    }

    /// The viewport table the host gave, if any.
    pub fn viewports(&self) -> Option<&ViewportTable> {
        self.viewports.as_ref()
    }

    /// Vtable `+0x70`, the rescale core `0x00627DA0`: recompute the widget's corrected rect from its
    /// authored rect, modes and anchors, its viewport slot, and (with `+0x61` set) its parent's authored
    /// and cached corrected rects (`0x00627DE1`, `0x00627E14`), and store it in the cache (vtable `+0x24`).
    fn rescale_widget(&mut self, handle: u64) -> Result<(), WidgetError> {
        let w = self.widgets.get(&handle).ok_or(WidgetError::NoSuchWidget(handle))?;
        let table = self.viewports.as_ref().ok_or(WidgetError::NoViewports)?;
        let viewport = if w.viewport < 0 {
            None
        } else {
            let slot = table.slots.get(w.viewport as usize).ok_or(WidgetError::ViewportOutOfRange {
                widget: handle,
                index: w.viewport,
                slots: table.slots.len(),
            })?;
            Some([slot.right as f32, slot.bottom as f32])
        };
        let parent_frames = match (w.relative_to_parent, w.parent) {
            (true, Some(p)) => {
                let parent = self.widgets.get(&p).ok_or(WidgetError::NoSuchWidget(p))?;
                Some((parent.location, parent.corrected_location))
            }
            _ => None,
        };
        let (mode, h_anchor, v_anchor) = retail_modes(w);
        let corrected = rescale(&RescaleInputs {
            viewport,
            aspect: table.aspect,
            rect: w.location,
            mode,
            h_anchor,
            v_anchor,
            resolution_correction: w.use_resolution_correction,
            parent_frames,
        });
        self.widgets.get_mut(&handle).ok_or(WidgetError::NoSuchWidget(handle))?.corrected_location = corrected;
        Ok(())
    }

    /// Vtable `+0x5C` (`CorrectWidgetForResolution` `0x005B6D70`, and what a mode change or an activation
    /// calls): the rescale core on this widget alone.
    pub fn correct_for_resolution(&mut self, handle: u64) -> Result<(), WidgetError> {
        self.rescale_widget(handle)
    }

    /// The children of `handle` that follow it when it moves by `delta`: the ones with
    /// `+0x60` (resolution correction) set (`0x006272E8`, `0x006273C0`), each as its authored corner plus
    /// the delta, in the parent's list order.
    fn followers(&self, handle: u64, delta: [f32; 2]) -> Result<Vec<(u64, [f32; 2])>, WidgetError> {
        let parent = self.widgets.get(&handle).ok_or(WidgetError::NoSuchWidget(handle))?;
        let mut out = Vec::new();
        for &c in &parent.children {
            let child = self.widgets.get(&c).ok_or(WidgetError::NoSuchWidget(c))?;
            if child.use_resolution_correction {
                out.push((c, [child.location[0] + delta[0], child.location[1] + delta[1]]));
            }
        }
        Ok(out)
    }

    /// Vtable `+0x14`, `Move` `0x00627270`: the authored rect moves by `to - corner` on all four sides,
    /// the rescale core runs, and with `recurse` each following child is moved to its corner plus the
    /// same delta (recursively).
    pub fn move_to(&mut self, handle: u64, to: [f32; 2], recurse: bool) -> Result<(), WidgetError> {
        let w = self.widgets.get_mut(&handle).ok_or(WidgetError::NoSuchWidget(handle))?;
        let delta = [to[0] - w.location[0], to[1] - w.location[1]];
        w.location = [w.location[0] + delta[0], w.location[1] + delta[1], w.location[2] + delta[0], w.location[3] + delta[1]];
        self.rescale_widget(handle)?;
        if recurse {
            for (child, pos) in self.followers(handle, delta)? {
                self.move_to(child, pos, true)?;
            }
        }
        Ok(())
    }

    /// Vtable `+0x10`, `SetRect` `0x00627360` (the Text and Minimap classes override it, `0x006224E0` and
    /// `0x0061FA70`): the authored rect is replaced, the rescale core runs, and with `recurse` each
    /// following child is moved by the shift of the rect's corner.
    pub fn set_rect(&mut self, handle: u64, rect: [f32; 4], recurse: bool) -> Result<(), WidgetError> {
        let w = self.widgets.get_mut(&handle).ok_or(WidgetError::NoSuchWidget(handle))?;
        if w.kind == WidgetKind::Minimap {
            return Err(WidgetError::Unported { widget: handle, kind: w.kind, what: "SetRect is the Minimap override 0x0061FA70, which recentres the widget and sets its radius" });
        }
        let delta = [rect[0] - w.location[0], rect[1] - w.location[1]];
        w.location = rect;
        self.rescale_widget(handle)?;
        if recurse {
            for (child, pos) in self.followers(handle, delta)? {
                self.move_to(child, pos, true)?;
            }
        }
        Ok(())
    }

    /// `SetWidgetAnchoring` (`0x005B5E70`) after it has bucketed its numbers: an axis that was given is
    /// stored and, when either was, both are stored and the rescale core runs (`0x005B5FBE`). Values as
    /// [`Widget::anchoring`] holds them (−1 left/top, 0 centre, 1 right/bottom).
    pub fn set_anchoring(&mut self, handle: u64, h: Option<i32>, v: Option<i32>) -> Result<(), WidgetError> {
        let w = self.widgets.get_mut(&handle).ok_or(WidgetError::NoSuchWidget(handle))?;
        if h.is_none() && v.is_none() {
            return Ok(());
        }
        if let Some(h) = h {
            w.anchoring[0] = h;
        }
        if let Some(v) = v {
            w.anchoring[1] = v;
        }
        self.rescale_widget(handle)
    }

    /// `SetWidgetFullscreen` (`0x005B6BC0`): the mode is stored and vtable `+0x5C` runs (`0x005B6C82`,
    /// `0x005B6CEF`, `0x005B6D0D`, `0x005B6D36`).
    pub fn set_fullscreen(&mut self, handle: u64, mode: Fullscreen) -> Result<(), WidgetError> {
        self.widgets.get_mut(&handle).ok_or(WidgetError::NoSuchWidget(handle))?.fullscreen = mode;
        self.rescale_widget(handle)
    }

    /// `_GuiInternal.SetWidgetVisible` (`0x005B5850` → the widget's `+0x54`, `0x00627700`): the flag is
    /// set on the widget and on every widget below it, so hiding a parent hides its subtree and
    /// showing a child afterwards shows that child alone (`mrxguicinematic.lua`
    /// `_ActivateCinematicState` hides the cinematic widget, then shows its movie).
    pub fn set_visible(&mut self, handle: u64, visible: bool) {
        let mut todo = vec![handle];
        while let Some(id) = todo.pop() {
            if let Some(w) = self.widgets.get_mut(&id) {
                w.visible = visible;
                todo.extend(w.children.iter().copied());
            }
        }
    }

    /// Whether a widget draws: its own flag, whatever its ancestors' are. The draw pass (`0x00619760`)
    /// walks the manager's flat list and tests each widget's own flag (`0x0061982A`).
    pub fn shown(&self, handle: u64) -> bool {
        self.widgets.get(&handle).is_some_and(|w| w.visible)
    }

    /// The update callbacks of every widget that is awake, in creation order.
    pub fn update_callbacks(&self) -> Vec<u32> {
        self.widgets.values().filter(|w| !w.sleep).filter_map(|w| w.update_callback).collect()
    }

    /// Mint an opaque callback id for the script layer to associate with a retained Lua function.
    pub fn mint_callback(&mut self) -> u32 {
        self.next_callback += 1;
        self.next_callback
    }

    /// `Hud.SetMovieEndCallback(uId, fCallback, tData)` — `0x005BC640`.
    ///
    /// Returns `false` if `handle` is not a movie widget. Re-registering replaces, and clears any
    /// already-fired latch so the next play can complete again.
    pub fn set_movie_end_callback(&mut self, handle: u64, callback: Option<u32>) -> bool {
        let Some(m) = self.widgets.get_mut(&handle).and_then(|w| w.movie.as_mut()) else {
            return false;
        };
        m.end_callback = callback;
        m.end_fired = false;
        true
    }

    /// Advance movie playback one frame and queue the end callback of any movie that finished.
    ///
    /// **Headless completion model, and it is a deliberate choice.** There is no Bink decoder here, so
    /// a movie has no frame count to play out. Rather than stall forever — which is what a
    /// never-completing movie does to the game's state machine, since `MrxGuiCinematic`'s end callback
    /// is what releases `STATE_WAITFORGAME` — a playing movie completes on the tick after it starts.
    /// Observably: the cinematic is skipped and gameplay resumes, which is the same outcome as a player
    /// skipping it.
    ///
    /// The frame counter still advances so `Hud.GetMovieCurrentFrameNumber` moves rather than sitting
    /// at 0. A host with an engine movie player attached ([`Self::attach_movie_player`]) plays them
    /// for real instead, and this does nothing.
    pub fn tick_movies(&mut self) {
        if self.movie_player {
            return;
        }
        for w in self.widgets.values_mut() {
            let Some(m) = w.movie.as_mut() else { continue };
            if !m.playing {
                continue;
            }
            m.frame += 1;
            if !m.end_fired {
                m.end_fired = true;
                m.playing = false;
                if let Some(id) = m.end_callback {
                    self.pending_movie_ends.push(id);
                }
            }
        }
    }

    /// Drain the movie end-callbacks awaiting dispatch. The script layer invokes the retained Lua
    /// functions these ids key.
    pub fn take_movie_end_fires(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.pending_movie_ends)
    }

    /// `Hud.InterpolateWidget(uId, nTime, x1, y1, x2, y2, r, g, b, a, fComplete, tData, …)` — start an
    /// animation toward a rect and/or colour, with `on_complete` fired when it finishes.
    ///
    /// A colour channel of [`COLOR_UNCHANGED`] (`-4096`) holds its current value, which is the default
    /// `MrxGuiBase` passes for every channel it does not mean to touch. A `None` rect coordinate
    /// likewise holds — `_HandleAnimationComplete` passes `nil` for `x2`/`y2` when the animation point
    /// maintains the widget's dimensions.
    ///
    /// A zero (or negative) duration completes on the **next tick** rather than instantly: completing
    /// inside the setter would re-enter Lua from a binding, and the animation queue in `mrxguibase.lua`
    /// is explicitly written against a deferred completion.
    ///
    /// Returns `false` if the handle is unknown.
    #[allow(clippy::too_many_arguments)]
    pub fn interpolate(
        &mut self,
        handle: u64,
        duration: f32,
        to_location: [Option<f32>; 4],
        to_color: [f32; 4],
        on_complete: Option<u32>,
    ) -> bool {
        let Some(w) = self.widgets.get_mut(&handle) else { return false };
        let from_location = w.location;
        let from_color = w.color;
        let mut target_loc = from_location;
        for (i, v) in to_location.iter().enumerate() {
            if let Some(v) = v {
                target_loc[i] = *v;
            }
        }
        let mut target_col = from_color;
        for (i, v) in to_color.iter().enumerate() {
            if *v != COLOR_UNCHANGED {
                target_col[i] = *v;
            }
        }
        w.anim = Some(WidgetAnim {
            duration: duration.max(0.0),
            remaining: duration.max(0.0),
            from_location,
            to_location: target_loc,
            from_color,
            to_color: target_col,
            on_complete,
        });
        true
    }

    /// Advance every in-flight animation by `dt`, applying the interpolated values, and queue the
    /// completion callback of each animation that finished.
    ///
    /// Completions are **queued, not invoked** — the script layer drains them via
    /// [`take_anim_completions`](Self::take_anim_completions), so a callback that starts the next
    /// animation in the queue does so on the following tick rather than recursing inside this loop.
    pub fn tick_animations(&mut self, dt: f32) {
        for w in self.widgets.values_mut() {
            let Some(a) = w.anim.as_mut() else { continue };
            a.remaining -= dt;
            if a.remaining > 0.0 && a.duration > 0.0 {
                // Linear blend. Retail's easing curve is not recovered; linear is the honest stand-in
                // and the endpoints — which is all the script observes via GetLocation — are exact.
                let t = 1.0 - (a.remaining / a.duration).clamp(0.0, 1.0);
                for i in 0..4 {
                    w.location[i] = a.from_location[i] + (a.to_location[i] - a.from_location[i]) * t;
                    w.color[i] = a.from_color[i] + (a.to_color[i] - a.from_color[i]) * t;
                }
                continue;
            }
            // Finished: snap to the target exactly, then release the callback.
            w.location = a.to_location;
            w.color = a.to_color;
            let done = a.on_complete;
            w.anim = None;
            if let Some(id) = done {
                self.pending_anim_completions.push(id);
            }
        }
    }

    /// Drain the animation completions awaiting dispatch.
    pub fn take_anim_completions(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.pending_anim_completions)
    }

    /// Number of live widgets.
    pub fn len(&self) -> usize {
        self.widgets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.widgets.is_empty()
    }

    /// `Hud.Create*Widget` — mint a widget of `kind`, returning its handle (top of the draw order).
    pub fn create(&mut self, kind: WidgetKind) -> u64 {
        let handle = self.next;
        self.next += 1;
        self.z_top += 1;
        self.widgets.insert(handle, Widget::new(kind, self.z_top));
        handle
    }

    /// `Hud.DeleteWidget` — remove a widget and detach it from its parent + orphan its children.
    pub fn delete(&mut self, handle: u64) {
        if let Some(w) = self.widgets.remove(&handle) {
            if let Some(p) = w.parent {
                if let Some(parent) = self.widgets.get_mut(&p) {
                    parent.children.retain(|&c| c != handle);
                }
            }
            for c in w.children {
                if let Some(child) = self.widgets.get_mut(&c) {
                    child.parent = None;
                    child.relative_to_parent = false;
                }
            }
        }
    }

    pub fn get(&self, handle: u64) -> Option<&Widget> {
        self.widgets.get(&handle)
    }

    pub fn get_mut(&mut self, handle: u64) -> Option<&mut Widget> {
        self.widgets.get_mut(&handle)
    }

    /// `AddWidgetChild` — parent `child` under `parent` (moving it out of any previous parent).
    pub fn add_child(&mut self, parent: u64, child: u64) {
        if parent == child || !self.widgets.contains_key(&parent) || !self.widgets.contains_key(&child) {
            return;
        }
        // Detach from old parent.
        if let Some(old) = self.widgets.get(&child).and_then(|c| c.parent) {
            if let Some(op) = self.widgets.get_mut(&old) {
                op.children.retain(|&c| c != child);
            }
        }
        let c = self.widgets.get_mut(&child).unwrap();
        c.parent = Some(parent);
        c.relative_to_parent = true;
        let siblings = &mut self.widgets.get_mut(&parent).unwrap().children;
        if !siblings.contains(&child) {
            siblings.push(child);
        }
    }

    /// `RemoveWidgetChild` — unparent `child` from `parent`.
    pub fn remove_child(&mut self, parent: u64, child: u64) {
        if let Some(p) = self.widgets.get_mut(&parent) {
            p.children.retain(|&c| c != child);
        }
        if let Some(c) = self.widgets.get_mut(&child) {
            if c.parent == Some(parent) {
                c.parent = None;
                c.relative_to_parent = false;
            }
        }
    }

    /// `RemoveAllWidgetChildren`.
    pub fn remove_all_children(&mut self, parent: u64) {
        let kids = self.widgets.get(&parent).map(|p| p.children.clone()).unwrap_or_default();
        for c in &kids {
            if let Some(child) = self.widgets.get_mut(c) {
                child.parent = None;
                child.relative_to_parent = false;
            }
        }
        if let Some(p) = self.widgets.get_mut(&parent) {
            p.children.clear();
        }
    }

    /// `GetWidgetChildren`.
    pub fn children(&self, parent: u64) -> Vec<u64> {
        self.widgets.get(&parent).map(|p| p.children.clone()).unwrap_or_default()
    }

    /// `PushWidgetToFront` — restamp to the top of the draw order.
    pub fn push_to_front(&mut self, handle: u64) {
        self.z_top += 1;
        let z = self.z_top;
        if let Some(w) = self.widgets.get_mut(&handle) {
            w.z = z;
        }
    }

    /// `PushWidgetToBack` — restamp below everything.
    pub fn push_to_back(&mut self, handle: u64) {
        let min = self.widgets.values().map(|w| w.z).min().unwrap_or(0);
        if let Some(w) = self.widgets.get_mut(&handle) {
            w.z = min - 1;
        }
    }

    /// Live widget handles ordered back-to-front (draw order) — the renderer's walk order.
    pub fn draw_order(&self) -> Vec<u64> {
        let mut ids: Vec<u64> = self.widgets.keys().copied().collect();
        ids.sort_by_key(|id| self.widgets[id].z);
        ids
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn create_set_get_roundtrip() {
        let mut t = WidgetTree::new();
        let w = t.create(WidgetKind::Text);
        assert_ne!(w, 0);
        // Text data present + settable.
        let td = t.get_mut(w).unwrap().text.as_mut().unwrap();
        td.text = "OBJECTIVE".into();
        assert_eq!(t.get(w).unwrap().text.as_ref().unwrap().text, "OBJECTIVE");
        // visibility roundtrips
        t.get_mut(w).unwrap().visible = false;
        assert!(!t.get(w).unwrap().visible);
    }

    /// Visibility is set down the subtree and tested on the widget alone: a child shown after its
    /// parent was hidden draws, and showing a parent shows a child hidden before it.
    #[test]
    fn visibility_is_set_on_the_subtree_and_read_on_the_widget() {
        let mut t = WidgetTree::new();
        let root = t.create(WidgetKind::Container);
        let back = t.create(WidgetKind::Image);
        let movie = t.create(WidgetKind::Movie);
        let nested = t.create(WidgetKind::Text);
        t.add_child(root, back);
        t.add_child(root, movie);
        t.add_child(movie, nested);
        t.set_visible(root, false);
        assert!(![root, back, movie, nested].iter().any(|w| t.shown(*w)));
        t.set_visible(movie, true);
        assert!(t.shown(movie) && t.shown(nested), "the child and what is below it");
        assert!(!t.shown(root) && !t.shown(back), "nothing above or beside it");
        t.set_visible(back, false);
        t.set_visible(root, true);
        assert!(t.shown(back), "showing the parent shows a child hidden before");
    }

    #[test]
    fn parenting_and_deletion() {
        let mut t = WidgetTree::new();
        let root = t.create(WidgetKind::Container);
        let a = t.create(WidgetKind::Image);
        let b = t.create(WidgetKind::Image);
        t.add_child(root, a);
        t.add_child(root, b);
        assert_eq!(t.children(root), vec![a, b]);
        assert_eq!(t.get(a).unwrap().parent, Some(root));

        // Deleting the parent orphans the children.
        t.delete(root);
        assert!(t.get(root).is_none());
        assert_eq!(t.get(a).unwrap().parent, None);

        // Re-parent then remove.
        let root2 = t.create(WidgetKind::Container);
        t.add_child(root2, a);
        t.remove_child(root2, a);
        assert!(t.children(root2).is_empty());
    }

    #[test]
    fn z_order_front_back() {
        let mut t = WidgetTree::new();
        let a = t.create(WidgetKind::Image);
        let b = t.create(WidgetKind::Image);
        // b created after a ⇒ b in front.
        assert_eq!(t.draw_order(), vec![a, b]);
        t.push_to_front(a);
        assert_eq!(t.draw_order(), vec![b, a]);
        t.push_to_back(a);
        assert_eq!(*t.draw_order().first().unwrap(), a);
    }

    /// An animation interpolates toward its target and **fires its completion exactly once**, at the
    /// end. This is the property `MrxGuiBase`'s animation queue is built on: it chains the next
    /// animation from the completion callback, so a completion that never arrives stalls the whole GUI,
    /// and one that arrives twice double-advances the queue.
    #[test]
    fn an_animation_interpolates_then_completes_once() {
        let mut t = WidgetTree::new();
        let w = t.create(WidgetKind::Container);
        let cb = t.mint_callback();
        assert!(t.interpolate(w, 1.0, [Some(100.0), Some(0.0), None, None], [COLOR_UNCHANGED; 4], Some(cb)));

        t.tick_animations(0.5);
        let mid = t.get(w).unwrap().location[0];
        assert!((mid - 50.0).abs() < 1e-3, "halfway through, halfway there; got {mid}");
        assert!(t.take_anim_completions().is_empty(), "not finished yet");

        t.tick_animations(0.5);
        assert_eq!(t.get(w).unwrap().location[0], 100.0, "snaps exactly to the target");
        assert_eq!(t.take_anim_completions(), vec![cb], "fires on completion");

        t.tick_animations(1.0);
        assert!(t.take_anim_completions().is_empty(), "and never again");
    }

    /// A colour channel of [`COLOR_UNCHANGED`] holds — that sentinel is what `MrxGuiBase` passes for
    /// every channel an animation point does not mean to touch, so treating it as a target would fade
    /// every widget to −4096.
    #[test]
    fn the_color_sentinel_holds_a_channel() {
        let mut t = WidgetTree::new();
        let w = t.create(WidgetKind::Container);
        t.get_mut(w).unwrap().color = [10.0, 20.0, 30.0, 40.0];
        // Animate only alpha to 0; RGB must survive.
        t.interpolate(w, 0.0, [None; 4], [COLOR_UNCHANGED, COLOR_UNCHANGED, COLOR_UNCHANGED, 0.0], None);
        t.tick_animations(0.1);
        assert_eq!(t.get(w).unwrap().color, [10.0, 20.0, 30.0, 0.0]);
    }

    /// A zero-duration animation completes on the **next tick**, not inside the setter — completing
    /// synchronously would re-enter Lua from inside a binding.
    #[test]
    fn a_zero_duration_animation_completes_on_the_next_tick() {
        let mut t = WidgetTree::new();
        let w = t.create(WidgetKind::Container);
        let cb = t.mint_callback();
        t.interpolate(w, 0.0, [Some(5.0), None, None, None], [COLOR_UNCHANGED; 4], Some(cb));
        assert!(t.take_anim_completions().is_empty(), "nothing fires during the call itself");
        t.tick_animations(1.0 / 60.0);
        assert_eq!(t.take_anim_completions(), vec![cb]);
        assert_eq!(t.get(w).unwrap().location[0], 5.0);
    }

    /// A playing movie completes and fires its end callback once; `StopMovie` is an explicit cancel and
    /// must **not** produce the same completion signal as watching it through.
    #[test]
    fn a_movie_fires_its_end_callback_once_and_stop_cancels() {
        let mut t = WidgetTree::new();
        let m = t.create(WidgetKind::Movie);
        let cb = t.mint_callback();
        assert!(t.set_movie_end_callback(m, Some(cb)));

        // Not playing yet: nothing happens.
        t.tick_movies();
        assert!(t.take_movie_end_fires().is_empty());

        t.get_mut(m).unwrap().movie.as_mut().unwrap().playing = true;
        t.tick_movies();
        assert_eq!(t.take_movie_end_fires(), vec![cb]);
        t.tick_movies();
        assert!(t.take_movie_end_fires().is_empty(), "exactly once");

        // Replay, then cancel before the tick: no completion.
        {
            let mv = t.get_mut(m).unwrap().movie.as_mut().unwrap();
            mv.playing = true;
            mv.end_fired = false;
        }
        {
            let mv = t.get_mut(m).unwrap().movie.as_mut().unwrap();
            mv.playing = false;
            mv.end_fired = true; // what StopMovie does
        }
        t.tick_movies();
        assert!(t.take_movie_end_fires().is_empty(), "a stopped movie does not report completion");
    }

    /// The shell's movie pane: a child of a pan-and-scan fullscreen widget, at x 243.33..640, anchored
    /// right and centre. At 1600×900 retail puts it at (856.25, 0, 1600, 900).
    #[test]
    fn the_shell_movie_pane_lands_where_retail_puts_it() {
        let mut t = WidgetTree::new();
        t.set_viewports(table(1600, 900)).unwrap();
        let shell = t.create(WidgetKind::Container);
        let movie = t.create(WidgetKind::Movie);
        t.add_child(shell, movie);
        t.set_rect(shell, [0.0, 0.0, 640.0, 480.0], true).unwrap();
        t.set_fullscreen(shell, Fullscreen::PanAndScan).unwrap();
        t.set_rect(movie, [640.0 - 396.6667, 0.0, 640.0, 480.0], true).unwrap();
        t.set_anchoring(movie, Some(1), Some(0)).unwrap();
        let rect = t.get(movie).unwrap().corrected_location;
        for (got, want) in rect.iter().zip([856.25, 0.0, 1600.0, 900.0]) {
            assert!((got - want).abs() < 0.01, "{rect:?}");
        }
    }

    fn table(w: i32, h: i32) -> ViewportTable {
        ViewportTable { slots: vec![ViewportSlot { left: 0, top: 0, right: w, bottom: h }], primary: 0, aspect: 1.0 }
    }

    /// A display-size change after the first table does what `0x00609F78` does and no more: one
    /// [`ScreenEvent`] with the six fields, the stored size replaced, and no widget's rect touched. The
    /// same size queues nothing; a different viewport count is the `+0x5C` loop's case and fails.
    #[test]
    fn a_size_change_queues_the_event_and_recomputes_nothing() {
        let mut t = placed();
        let w = t.create(WidgetKind::Image);
        t.get_mut(w).unwrap().location = [0.0, 0.0, 640.0, 480.0];
        t.correct_for_resolution(w).unwrap();
        let before = t.get(w).unwrap().corrected_location;
        t.set_viewports(table(1600, 900)).unwrap();
        assert!(t.take_screen_events().is_empty(), "the first table and an equal one queue nothing");
        t.set_viewports(table(1280, 720)).unwrap();
        assert_eq!(
            t.take_screen_events(),
            vec![ScreenEvent { screen_width: 1280.0, screen_height: 720.0, pixel_width: 1.0, pixel_height: 1.0, position_x: 0.0, position_y: 0.0 }]
        );
        assert_eq!(t.get(w).unwrap().corrected_location, before, "no widget is recomputed");
        t.correct_for_resolution(w).unwrap();
        near(t.get(w).unwrap().corrected_location, [0.0, 0.0, 960.0, 720.0]);
        let mut two = table(1280, 720);
        two.slots.push(two.slots[0]);
        assert_eq!(t.set_viewports(two), Err(WidgetError::ViewportCountChanged { from: 1, to: 2 }));
        let mut bad = table(1280, 720);
        bad.primary = 4;
        assert_eq!(t.set_viewports(bad), Err(WidgetError::PrimaryViewportMissing { primary: 4, slots: 1 }));
    }

    fn placed() -> WidgetTree {
        let mut t = WidgetTree::new();
        t.set_viewports(table(1600, 900)).unwrap();
        t
    }

    fn near(got: [f32; 4], want: [f32; 4]) {
        for (g, w) in got.iter().zip(want) {
            assert!((g - w).abs() < 1e-3, "{got:?} != {want:?}");
        }
    }

    /// A trigger before the host gave the tree its viewport table fails, and a widget on a slot the table
    /// lacks fails; neither stores a rect.
    #[test]
    fn a_trigger_needs_the_viewport_table() {
        let mut t = WidgetTree::new();
        let w = t.create(WidgetKind::Container);
        assert_eq!(t.set_rect(w, [0.0, 0.0, 640.0, 480.0], true), Err(WidgetError::NoViewports));
        assert_eq!(t.correct_for_resolution(w), Err(WidgetError::NoViewports));
        t.set_viewports(table(1600, 900)).unwrap();
        t.get_mut(w).unwrap().viewport = 3;
        assert_eq!(t.correct_for_resolution(w), Err(WidgetError::ViewportOutOfRange { widget: w, index: 3, slots: 1 }));
        assert_eq!(t.correct_for_resolution(999), Err(WidgetError::NoSuchWidget(999)));
    }

    /// The corrected rect is a cache: only the triggers write it (`0x00627360`, `0x00627270`,
    /// `0x005B5FBE`, vtable `+0x5C`); a write of the authored rect, the mode or the correction flag does
    /// not, and a negative viewport stores (0, 0, 100, 100) (`0x00627DB3`).
    #[test]
    fn the_corrected_rect_is_a_cache_written_by_the_triggers() {
        let mut t = placed();
        let w = t.create(WidgetKind::Image);
        assert_eq!(t.get(w).unwrap().corrected_location, [0.0; 4]);
        t.get_mut(w).unwrap().location = [0.0, 0.0, 640.0, 480.0];
        assert_eq!(t.get(w).unwrap().corrected_location, [0.0; 4], "the plain write is not a trigger");
        t.correct_for_resolution(w).unwrap();
        near(t.get(w).unwrap().corrected_location, [0.0, 0.0, 1200.0, 900.0]);
        t.get_mut(w).unwrap().location = [64.0, 48.0, 704.0, 528.0];
        t.get_mut(w).unwrap().use_resolution_correction = false;
        near(t.get(w).unwrap().corrected_location, [0.0, 0.0, 1200.0, 900.0]);
        t.get_mut(w).unwrap().viewport = -1;
        t.correct_for_resolution(w).unwrap();
        assert_eq!(t.get(w).unwrap().corrected_location, [0.0, 0.0, 100.0, 100.0]);
    }

    /// `SetWidgetAnchoring` with neither axis given stores and recomputes nothing; with one it stores
    /// that axis and recomputes.
    #[test]
    fn anchoring_recomputes_only_when_an_axis_is_given() {
        let mut t = placed();
        let w = t.create(WidgetKind::Image);
        t.get_mut(w).unwrap().location = [0.0, 0.0, 320.0, 240.0];
        t.set_anchoring(w, None, None).unwrap();
        assert_eq!(t.get(w).unwrap().corrected_location, [0.0; 4]);
        t.set_anchoring(w, Some(1), None).unwrap();
        assert_eq!(t.get(w).unwrap().anchoring, [1, -1]);
        near(t.get(w).unwrap().corrected_location, [200.0, 0.0, 800.0, 450.0]);
    }

    /// `Move` shifts the authored rect and the children that have `+0x60` set, each by the same delta and
    /// each through its own core; a child with `+0x60` clear stays where it was. `SetRect` shifts them by
    /// the corner's delta.
    #[test]
    fn moving_a_widget_moves_the_children_that_follow() {
        let mut t = placed();
        let root = t.create(WidgetKind::Container);
        let follows = t.create(WidgetKind::Image);
        let stays = t.create(WidgetKind::Image);
        t.add_child(root, follows);
        t.add_child(root, stays);
        t.set_rect(root, [0.0, 0.0, 640.0, 480.0], true).unwrap();
        t.set_rect(follows, [10.0, 20.0, 110.0, 120.0], true).unwrap();
        t.set_rect(stays, [10.0, 20.0, 110.0, 120.0], true).unwrap();
        t.get_mut(stays).unwrap().use_resolution_correction = false;
        t.move_to(root, [100.0, 50.0], true).unwrap();
        assert_eq!(t.get(root).unwrap().location, [100.0, 50.0, 740.0, 530.0]);
        assert_eq!(t.get(follows).unwrap().location, [110.0, 70.0, 210.0, 170.0]);
        assert_eq!(t.get(stays).unwrap().location, [10.0, 20.0, 110.0, 120.0]);
        t.set_rect(root, [150.0, 60.0, 800.0, 540.0], true).unwrap();
        assert_eq!(t.get(follows).unwrap().location, [160.0, 80.0, 260.0, 180.0]);
        t.move_to(root, [0.0, 0.0], false).unwrap();
        assert_eq!(t.get(follows).unwrap().location, [160.0, 80.0, 260.0, 180.0], "no recursion without the flag");
    }

    /// A child is placed in its parent's authored and cached rects only while `+0x61` is set, which
    /// adding to a parent sets and removing clears; the parent's cache is read as it stands.
    #[test]
    fn a_child_uses_the_parents_cache_only_while_relative() {
        let mut t = placed();
        let parent = t.create(WidgetKind::Container);
        let child = t.create(WidgetKind::Image);
        assert!(!t.get(child).unwrap().relative_to_parent);
        t.add_child(parent, child);
        assert!(t.get(child).unwrap().relative_to_parent);
        t.get_mut(parent).unwrap().location = [0.0, 0.0, 640.0, 480.0];
        t.get_mut(parent).unwrap().corrected_location = [100.0, 100.0, 420.0, 340.0];
        t.get_mut(child).unwrap().location = [320.0, 240.0, 640.0, 480.0];
        t.correct_for_resolution(child).unwrap();
        near(t.get(child).unwrap().corrected_location, [260.0, 220.0, 860.0, 670.0]);
        t.remove_all_children(parent);
        assert!(!t.get(child).unwrap().relative_to_parent);
        t.correct_for_resolution(child).unwrap();
        near(t.get(child).unwrap().corrected_location, [800.0, 450.0, 1400.0, 900.0]);
    }

    /// A callback registered against a non-movie widget is rejected rather than silently accepted, so a
    /// script that targets the wrong handle finds out.
    #[test]
    fn a_movie_callback_needs_a_movie_widget() {
        let mut t = WidgetTree::new();
        let c = t.create(WidgetKind::Container);
        let cb = t.mint_callback();
        assert!(!t.set_movie_end_callback(c, Some(cb)));
    }
}
