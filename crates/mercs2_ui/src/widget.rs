//! The retained-mode **widget tree** behind the `Hud.*` Lua surface.
//!
//! Retail drives the HUD through a Scaleform GFx overlay; the `Hud.*` cfuncs are a retained-mode widget
//! API — you `Create*Widget` a node, set its location/color/visibility/anchoring, parent it into the
//! tree, and mutate its per-kind data (image texture, text string, sprite frame, …). The engine owns
//! this widget state; the renderer walks the tree each frame to draw it. This module is that owned
//! state model: a handle registry of [`Widget`] nodes with the full property set the Lua reads back, so
//! `Set*`→`Get*` round-trip for real (a HUD script that hides a widget actually hides it). The GFx
//! *rasterization* (drawing the tree) is a separate render pass; here we own the scene-graph state.

use std::collections::BTreeMap;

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
#[derive(Clone, Debug)]
pub struct ImageData {
    /// `+0x130`: the texture's name hash, as `0x006B8800` (`[0x0245984C]`, called by `SetImageTexture` `0x005B7110`)
    /// stores it; 0 is the nil texture.
    pub texture: u32,
    /// `+0x150`, in radians (`SetImageRotation` `0x005B7210` multiplies degrees by `[0x00BEAB18]`).
    pub rotation: f32,
    /// `+0x140..+0x14C`, `(u0, v0, u1, v1)`; (0, 0, 1, 1) from the ctor.
    pub tex_coords: [f32; 4],
    pub tiling: bool,
    /// `+0x180..+0x18C`: the texture-coordinate delta an interpolation still has to apply.
    pub uv_left: [f32; 4],
    /// `+0x160..+0x16C`: the texture coordinates' velocity per second.
    pub uv_velocity: [f32; 4],
    /// `+0x190`: the rotation an interpolation still has to apply, in radians.
    pub rotation_left: f32,
    /// `+0x170`: the rotation's velocity per second.
    pub rotation_velocity: f32,
    /// `+0x1B0`/`+0x1B4` (radians) with the flag byte `+0x1B8`: `SetImagePieSliceRender` (`0x005B7B60` ->
    /// `0x0061D800`) stores the two angles and sets the flag; the draw `0x0061E6B0` runs when the flag is set.
    pub pie: Option<[f32; 2]>,
}

impl Default for ImageData {
    fn default() -> Self {
        ImageData {
            texture: 0,
            rotation: 0.0,
            tex_coords: [0.0, 0.0, 1.0, 1.0],
            tiling: false,
            uv_left: [0.0; 4],
            uv_velocity: [0.0; 4],
            rotation_left: 0.0,
            rotation_velocity: 0.0,
            pie: None,
        }
    }
}

/// `[0x00DF6A8C]`: a full turn in radians.
const TWO_PI: f32 = f32::from_bits(0x40C9_0FDB);
/// `[0x00B98748]`: a rotation direction this small or smaller means no rotation interpolation.
const DIRECTION_EPS: f32 = f32::from_bits(0x3D4C_CCCD);

impl ImageData {
    /// The Image class's part of `InterpolateWidget` (`0x0061D440`): the texture coordinates move to `uv`
    /// and the rotation to `rotation` (radians) the way `direction` says (positive: increasing angle,
    /// negative: decreasing; magnitude at most [`DIRECTION_EPS`]: not at all), over `duration`.
    pub fn interpolate(&mut self, duration: f32, uv: [f32; 4], rotation: f32, direction: f32) {
        self.uv_left = std::array::from_fn(|i| uv[i] - self.tex_coords[i]);
        let inv = 1.0 / duration;
        self.uv_velocity = self.uv_left.map(|d| d * inv);
        if direction.abs() <= DIRECTION_EPS {
            self.rotation_left = 0.0;
            self.rotation_velocity = 0.0;
            return;
        }
        while self.rotation <= 0.0 {
            self.rotation += TWO_PI;
        }
        let mut target = rotation;
        while target <= 0.0 {
            target += TWO_PI;
        }
        let direction = if direction >= 0.0 { 1.0 } else { -1.0 };
        let mut delta = target - self.rotation;
        if direction >= 0.0 || delta <= 0.0 {
            if !(direction <= 0.0 || 0.0 <= delta) {
                delta += TWO_PI;
            }
        } else {
            delta -= TWO_PI;
        }
        self.rotation_left = delta;
        self.rotation_velocity = delta * inv;
    }

    /// The Image class's step (`0x0061D850`, after the base step): while running the coordinates and
    /// rotation move by velocity × `dt`; on the last step the remaining delta lands, each coordinate is
    /// clamped to 0..1, and the deltas and velocities are cleared.
    fn step(&mut self, dt: f32, ended: bool) {
        if ended {
            for i in 0..4 {
                let v = self.tex_coords[i] + self.uv_left[i];
                self.tex_coords[i] = if v >= 0.0 { if 1.0 < v { 1.0 } else { v } } else { 0.0 };
            }
            self.rotation += self.rotation_left;
            self.uv_left = [0.0; 4];
            self.uv_velocity = [0.0; 4];
            self.rotation_velocity = 0.0;
            self.rotation_left = 0.0;
            return;
        }
        for i in 0..4 {
            self.tex_coords[i] += self.uv_velocity[i] * dt;
        }
        self.rotation += self.rotation_velocity * dt;
        for i in 0..4 {
            self.uv_left[i] -= self.uv_velocity[i] * dt;
        }
        self.rotation_left -= self.rotation_velocity * dt;
    }
}

/// `Text` widget data.
#[derive(Clone, Debug)]
pub struct TextData {
    pub text: String,
    pub font: String,
    pub wrapping: bool,
    /// `+0x150`, as `SetTextJustification` (`0x005B83E0`) writes it: 0 = left, 1 = right, 2 = centre.
    pub justification: u8,
    pub scale: f32,
    /// `+0x148`: the viewport's height over the 480 design lines (`[slot+0x34]`, 1.875 in the 1600x900 capture), copied
    /// from the widget's slot by the Text class's own `+0x5C` (`0x00622940`) when it is fitted to the screen; 1.0 from
    /// the constructor (`0x0062239F`). It scales the draw only: the measures (`0x006226D0`, `0x00622800`) read `scale`.
    pub screen_scale: f32,
}

impl Default for TextData {
    fn default() -> Self {
        TextData { text: String::new(), font: String::new(), wrapping: false, justification: 0, scale: 1.0, screen_scale: 1.0 }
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
    /// `+0x150`, in radians: `SetImageRotation` takes a sprite too (`0x005B7210`).
    pub rotation: f32,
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
    /// Text the engine hands the movie with its name tokens expanded, as `0x5BC820` builds a blip's strings (`0x622DE0`).
    Named(String),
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
pub const SHELL_MOVIE: u64 = u64::MAX;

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

/// `[0xBBB99C]` = 0x3F000000, read from the unpacked exe (`ws-hudmap7g/h.txt`): the half the Minimap rect maths uses.
const MINIMAP_HALF: f32 = 0.5;

/// `Minimap` widget data.
#[derive(Clone, Debug)]
pub struct MinimapData {
    pub player_location: [f32; 2],
    /// `+0x170..+0x178`: the owner's position the update `0x620280` reads (`0x665AF0`); 0 until it reads one
    /// (the constructor, `0x61F995`).
    pub owner_position: [f32; 3],
    pub focus_location: [f32; 2],
    /// `+0x190..+0x198`: the focus `MinimapUpdate` (`0x5B8EE0`) stores; `focus_location` holds its x and z.
    pub focus: [f32; 3],
    /// `SetMinimapBorder` (`0x5B94C0`): the rim texture's name and size (`+0x1A4`, `+0x1AC`, `+0x1B0`).
    pub border: Option<(String, f32, f32)>,
    pub rotation: f32,
    pub range: f32,
    /// `+0x134`: what `minimapInitialize` is sent beside [`MINIMAP_BASE`]; [`MinimapData::set_range`] makes it.
    pub scale: f32,
    /// `+0x138`: `minimapInitialize` is due; the update clears it when it has sent.
    pub initialize_due: bool,
    pub radius: f32,
    /// `+0x158..+0x164`: the four numbers `MinimapCreate` ends with (world x min, x max, z min, z max).
    pub world: [f32; 4],
    pub owner: u64,
    /// `+0x7E4`, `+0x7E8` and the name table `+0x1DC`: the objectives `MinimapAddObjective` adds.
    pub objectives: crate::objectives::Objectives,
    /// `+0x7EC..`: the GPS route's points (x, z), filled from the back: the route is `route[route_start..]`.
    pub route: Box<[[f32; 2]; ROUTE_POINTS]>,
    /// `+0xFF0`: the route's first point; [`ROUTE_POINTS`] for no route. The route draw `0x621060` moves it on as the
    /// focus passes points, so it is a cell the draw may write.
    pub route_start: std::cell::Cell<usize>,
    /// `+0xFF4`: a point was added.
    pub route_changed: bool,
    /// `+0xFEC`: the draw passed the route's last point; the next update clears the owner's GPS (`0x6205A8`).
    pub route_arrived: std::cell::Cell<bool>,
    /// `+0x1004`: the route's dots' scroll, 0..1 (`0x620710`).
    pub route_scroll: f32,
}

/// The route's room: 0x100 points (`+0x7EC` to `+0xFEC`).
pub const ROUTE_POINTS: usize = 0x100;
/// `[0xBEAACC]` = 900: the squared distance at which a new point repeats the first one (`0x620AE0`) and at which the
/// draw takes a point as passed (`0x621227`).
pub const ROUTE_NEAR_SQ: f32 = 900.0;

/// The constructor `0x0061F8E0`: range `[0xBCDB94]` = 150 (`+0x19C`), scale `[0xBEB630]` = 173.333 (`+0x134`), due
/// (`+0x138`), radius `[0xB984AC]` = 50 (`+0x144`), rotation 0
/// (`+0x148`), owner position 0 (`+0x170..`); the focus, border and owner start empty.
impl Default for MinimapData {
    fn default() -> Self {
        MinimapData {
            player_location: [0.0; 2],
            owner_position: [0.0; 3],
            focus_location: [0.0; 2],
            focus: [0.0; 3],
            border: None,
            rotation: 0.0,
            range: 150.0,
            scale: 173.33333,
            initialize_due: true,
            radius: 50.0,
            world: [0.0; 4],
            owner: 0,
            objectives: crate::objectives::Objectives::default(),
            route: Box::new([[0.0; 2]; ROUTE_POINTS]),
            route_start: std::cell::Cell::new(ROUTE_POINTS),
            route_changed: false,
            route_arrived: std::cell::Cell::new(false),
            route_scroll: 0.0,
        }
    }
}

/// `[0xBEB638]` (`+0x130`, constructor `0x61F935`): the Minimap's size, the first number of `minimapInitialize`.
pub const MINIMAP_BASE: f32 = 260.0;

impl MinimapData {
    /// `MinimapSetRange` `0x5B92C0` (`0x5B9384`..`0x5B93AE`): the range, the scale `base / range * [0xB92870]` (100), and
    /// `minimapInitialize` is due at every call, changed or not.
    pub fn set_range(&mut self, range: f32) {
        self.range = range;
        self.scale = MINIMAP_BASE / range * 100.0;
        self.initialize_due = true;
    }

    /// The route's points, first to last.
    pub fn route_points(&self) -> &[[f32; 2]] {
        &self.route[self.route_start.get().min(ROUTE_POINTS)..]
    }

    /// `0x620AE0` (slot `[0x24501CC]`, never resolved in a capture; its moved first instruction is `mov ecx,[eax+0xFF0]`,
    /// as the `cmp ecx,0x100` at `0x620AE6` and the x360 twin `0x82388798` show): put `(x, z)` before the route's first
    /// point, unless it lies within 30 of it. A full route is first moved back by 8 points with the forward
    /// `rep movsd` of 0x1EE dwords at `0x620B3C` over the overlapping range, so points 8..0xFE become points 0..7
    /// repeated (point 0xFF kept), and the route starts again at 8.
    pub fn add_route_point(&mut self, x: f32, z: f32) {
        let start = self.route_start.get();
        if start < ROUTE_POINTS {
            let [fx, fz] = self.route[start];
            let (dx, dz) = (x - fx, z - fz);
            if dx * dx + dz * dz < ROUTE_NEAR_SQ {
                return;
            }
        }
        if start == 0 {
            for k in 0..0xF7 {
                self.route[k + 8] = self.route[k];
            }
            self.route_start.set(8);
        }
        let start = self.route_start.get() - 1;
        self.route_start.set(start);
        self.route[start] = [x, z];
        self.route_changed = true;
    }

    /// `0x620D80`: the route's length from the focus, `|dz| + |dx|` to the first point plus each leg's, summed in
    /// float; `[0xBEABB0]` (1e10) with no route.
    pub fn route_length(&self) -> f32 {
        let start = self.route_start.get();
        if start >= ROUTE_POINTS {
            return 1e10;
        }
        let first = self.route[start];
        let leg = |a: [f32; 2], b: [f32; 2]| f64::from((a[1] - b[1]).abs()) + f64::from((a[0] - b[0]).abs());
        let mut total = leg([self.focus[0], self.focus[2]], first) as f32;
        for w in self.route[start..].windows(2) {
            total = (leg(w[0], w[1]) + f64::from(total)) as f32;
        }
        total
    }

    /// `0x00621460`: a world point's offset from the focus, scaled by the radius over the range, turned by the
    /// rotation, and (with `pin`) put at `radius + 2` from the centre when outside the radius; whether it was outside.
    pub fn project(&self, f: &MinimapFrame, x: f32, z: f32, pin: bool) -> ([f32; 2], bool) {
        f.project(self.focus, self.range, self.rotation, x, z, pin)
    }

    /// The scroll step of `0x620710`: the dots move on by the frame's time and wrap below 1 (`x - floor(x)`,
    /// `0x407840`).
    pub fn scroll_route(&mut self, dt: f32) {
        let s = self.route_scroll + dt;
        self.route_scroll = if s > 1.0 { s - s.floor() } else { s };
    }

    /// `0x0061F860` (vtable `0xBBC968`, called by `0x0061F700`; `EDI` = the Minimap): the destructor's work on this
    /// data. The objectives go (`0x006209F0`, [`crate::objectives::Objectives::clear`]) and the route's first point
    /// is put back to `0x100` (`+0xFF0`, `0x0061F875`). The exe also clears the registry slot
    /// `[0xEDB218 + [+0x1C] * 4]` when `[+0x1C]` is at most 2 (`0x0061F8A3`; its only writer is `0x005B93C0`, no reader
    /// is known), drops two resource references through `0x00618A60` (hashes `0x59D0F617`, `0x6FD35750`) and deletes
    /// the object at `+0xFF8`; the port has none of these and logs the line below.
    pub fn destroy(&mut self) {
        self.objectives.clear();
        self.route_start.set(ROUTE_POINTS);
        println!("[unported] 0x0061F8A3 the Minimap registry slot [0xEDB218 + slot * 4] (written by 0x005B93C0), the two 0x00618A60 releases and the +0xFF8 object are not cleared");
    }
}

/// What [`MinimapData::project`] needs of the widget: the screen centre (`+0x13C`, `+0x140`; the corrected rect's
/// centre), the radius (half the authored width), the viewport slot's scale `[slot+0x34]` and the pixel aspect
/// `[[0xDFC2F8]+0x2BD0]`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MinimapFrame {
    pub centre: [f32; 2],
    pub radius: f32,
    pub scale: f32,
    pub aspect: f32,
}

impl MinimapFrame {
    /// [`MinimapData::project`] with the focus `+0x190`, range `+0x19C` and rotation `+0x148` given.
    pub fn project(&self, focus: [f32; 3], range: f32, rotation: f32, x: f32, z: f32, pin: bool) -> ([f32; 2], bool) {
        let k = self.radius / range;
        let (dx, dz) = ((focus[0] - x) * k, (focus[2] - z) * k);
        let step = ((-0.0f32 - rotation) * (8192.0 / std::f32::consts::TAU) + 0.5) as i32;
        let (s, co) = (sine_step(step), 0.0 - sine_step(step.wrapping_sub(2048)));
        let mut p = [s * dz + co * dx, co * dz - s * dx];
        let d2 = p[0] * p[0] + p[1] * p[1];
        let outside = d2 > self.radius * self.radius;
        if outside && pin {
            // `0x621552..0x621592`: `(r + 2) * (1 / sqrt(d2)) * p`, the root by x87 `fsqrt` stored as a float.
            let (reach, inv) = (self.radius + MINIMAP_SIGN_SIZE, 1.0 / d2.sqrt());
            p = [reach * inv * p[0], reach * inv * p[1]];
        }
        ([self.aspect * self.scale * p[0] + self.centre[0], self.scale * p[1] + self.centre[1]], outside)
    }
}

/// `[0xB92874]`: the owner sign's size and the extra reach of a point pinned to the rim (`0x00621567`).
pub const MINIMAP_SIGN_SIZE: f32 = 2.0;

/// The sine table at `0xCF2900`, 8192 steps to the turn (`0x006214DA`). INFERRED: the table is the exact sine of
/// its step; the exe fills it at start-up (`0x00823AE0`).
pub fn sine_step(i: i32) -> f32 {
    (f64::from(i & 0x1FFF) * std::f64::consts::TAU / 8192.0).sin() as f32
}

/// An in-flight `InterpolateWidget` animation.
///
/// **This is the spine of the game's whole GUI**, not a cosmetic tween. `MrxGuiBase`'s animation queue
/// (`Widget:AnimateToPoint` → `_HandleAnimationComplete`, `mrxguibase.lua:635-720`) drives every
/// widget move/fade by calling `_GuiInternal.InterpolateWidget(uId, nTime, …, _HandleAnimationComplete,
/// {self}, …)` and **continuing the chain from the completion callback**. If the callback never fires,
/// the queue stalls at its first entry and everything downstream of it — the cinematic fade-in that
/// starts the intro movie, and so the release of `STATE_WAITFORGAME` — never happens.
#[derive(Clone, Debug, PartialEq)]
pub struct WidgetAnim {
    /// `+0x84`: seconds still to run.
    pub remaining: f32,
    /// `+0x90..+0x9C`: the rect's velocity per second (`delta · (1 / duration)`, `0x006277B0`).
    pub rect_velocity: [f32; 4],
    /// `+0xA0..+0xAC`: the colour's velocity per second.
    pub color_velocity: [f32; 4],
    /// `+0xB0..+0xBC`: the rect delta still to apply.
    pub rect_left: [f32; 4],
    /// `+0xC0..+0xCC`: the colour delta still to apply.
    pub color_left: [f32; 4],
    /// `+0xD0`: the two-point form: only the top-left corner's delta is applied, the far corner moves with
    /// it, so the size is kept.
    pub keep_size: bool,
}

/// What one widget tick asks the script layer to run, in the exe's order (`0x00627170`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum WidgetCall {
    /// The interpolation finished this tick: call its completion callback (the retained id).
    Complete(u32),
    /// The widget's update callback, with the clock `dt` the tick ran on.
    Update(u32, f32),
}

/// A running update pass over the manager's update list (`0x006190B0`, the first loop).
struct UpdatePass {
    /// Index of the next list entry.
    next: usize,
    /// The caller's frame `dt` and the simulation `dt` `[0x01175A90]`.
    frame_dt: f32,
    sim_dt: f32,
    paused: bool,
}

/// Which widgets a `WidgetTree::update_pass_next` call visits and with what clock (`0x006190B0`): paused,
/// only widgets that ignore pause tick, on the frame `dt`; otherwise those widgets tick on the frame `dt`
/// and the rest on the simulation `dt`.
pub struct Clock {
    pub frame_dt: f32,
    pub sim_dt: f32,
    pub paused: bool,
}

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
    /// RGBA `+0x50..+0x5C` as floats `0..1` (the binders scale by 1/255 on the way in and 255 on the way
    /// out, `0x005B5560`); white/opaque from the ctor (`0x00626ED0`).
    pub color: [f32; 4],
    pub visible: bool,
    pub sleep: bool,
    pub ignores_pause: bool,
    pub highlightable: bool,
    /// `+0x6C`, the horizontal anchor: 0 left, 1 right, 2 centre (`SetWidgetAnchoring` `0x005B5E70`
    /// buckets its number: below −0.5 → 0, above 0.5 → 1, otherwise 2); 0 from the ctor (`0x00626DA0`).
    pub h_anchor: u32,
    /// `+0x70`, the vertical anchor: 3 top, 4 bottom, 2 centre; 3 from the ctor.
    pub v_anchor: u32,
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
    /// `+0x14`: the cursor hover test's result (`0x006270A0`).
    pub hovered: bool,
    /// `+0x63`: on the manager's draw list (vtable `+0x60` writes it, `+0x64` reads it).
    pub active: bool,
    /// `+0x64`: deactivation queued, taken at the next manager tick.
    pub deactivating: bool,
    /// `+0x65`: activation queued on the manager's pending list, taken at the next manager tick.
    pub activating: bool,
    /// `+0xD1`: `SetWidgetUseNewRescale`.
    pub use_new_rescale: bool,
    /// `+0xE0`: the widget is skipped by the update, draw and hover passes.
    pub no_update: bool,
    /// `+0xE4`: update references (an interpolation, an update callback, an animation); the widget is on
    /// the update list while it is non-zero, active, awake and not skipped (`0x00627BB0`, `0x00627CD0`).
    pub update_refs: i32,
    /// `+0xE8`: the widget is linked on the manager's update list.
    pub on_update_list: bool,
    pub image: Option<ImageData>,
    pub text: Option<TextData>,
    pub sprite: Option<SpriteData>,
    pub movie: Option<MovieData>,
    pub flash: Option<FlashData>,
    pub minimap: Option<MinimapData>,
    /// The in-flight `InterpolateWidget` animation (`+0x80` set), if any. See [`WidgetAnim`].
    pub anim: Option<WidgetAnim>,
    /// `+0xD8/+0xDC`: the completion callback of the last `InterpolateWidget`, as an opaque id; it is
    /// called in the tick in which the animation ends and cleared before the call.
    pub complete_callback: Option<u32>,
    /// `SetWidgetUpdateCallback`'s retained callback, as an opaque id; `nil` clears it (`0x005B6460`).
    pub update_callback: Option<u32>,
}

impl Widget {
    fn new(kind: WidgetKind) -> Self {
        Widget {
            kind,
            // The Flash ctor (`0x0061B0A0`) places itself at (0, 0, 100, 100); every other kind at 0.
            location: if matches!(kind, WidgetKind::Flash) { [0.0, 0.0, 100.0, 100.0] } else { [0.0; 4] },
            corrected_location: [0.0; 4],
            color: [1.0; 4],
            visible: true,
            sleep: false,
            // The Flash ctor sets `+0x62` (`0x0061B26B`).
            ignores_pause: matches!(kind, WidgetKind::Flash),
            highlightable: false,
            h_anchor: 0,
            v_anchor: 3,
            viewport: 0,
            fullscreen: Fullscreen::Off,
            use_resolution_correction: true,
            parent: None,
            relative_to_parent: false,
            children: Vec::new(),
            hovered: false,
            active: false,
            deactivating: false,
            activating: false,
            use_new_rescale: false,
            no_update: false,
            // Every Flash widget and the minimap in the new-game capture holds one update reference
            // (G1: 6 of 6 and 1 of 1); the ctors' increments are INFERRED from that.
            update_refs: i32::from(matches!(kind, WidgetKind::Flash | WidgetKind::Minimap)),
            on_update_list: false,
            image: matches!(kind, WidgetKind::Image).then(ImageData::default),
            text: matches!(kind, WidgetKind::Text).then(TextData::default),
            sprite: matches!(kind, WidgetKind::Sprite).then(SpriteData::default),
            movie: matches!(kind, WidgetKind::Movie).then(MovieData::default),
            flash: matches!(kind, WidgetKind::Flash).then(FlashData::default),
            minimap: matches!(kind, WidgetKind::Minimap).then(MinimapData::default),
            anim: None,
            complete_callback: None,
            update_callback: None,
        }
    }

    /// `0x0061AF90` (the slot `+0x24` of the widget vtables `0xBBC89C`, `0xBBC98C`, `0xBBCA0C`, `0xBBCA8C`,
    /// `0xBBCE8C`, `0xBBCF0C`): the corrected rect `+0x40..+0x4C` is stored as the four words behind the argument.
    pub fn set_corrected_location(&mut self, rect: [f32; 4]) {
        self.corrected_location = rect;
    }

    /// `0x006275B0` (a slot of the widget vtables `0xBBC824`, `0xBBC8A4`, `0xBBC994`, `0xBBCA14`, `0xBBCA94`,
    /// `0xBBCE94`, `0xBBCF14`): the authored rect's height set from the vertical anchor `+0x70`. A bottom anchor (4)
    /// keeps the bottom edge and moves the top to `y1 - h`; a top anchor (3) keeps the top and moves the bottom to
    /// `y0 + h`; a centre anchor (2) stores `h * 0.5 + (y1 + y0) * 0.5` in the top edge (`[0xBBB99C]` = 0.5);
    /// any other anchor writes nothing.
    pub fn set_height(&mut self, h: f32) {
        const HALF: f32 = 0.5;
        match self.v_anchor {
            4 => self.location[1] = self.location[3] - h,
            3 => self.location[3] = self.location[1] + h,
            2 => self.location[1] = h * HALF + (self.location[3] + self.location[1]) * HALF,
            _ => {}
        }
    }

    /// `0x00622550` (slot `+0x20` of the seven widget vtables `0xBBC820`, `0xBBC8A0`, `0xBBC990`, `0xBBCA10`,
    /// `0xBBCA90`, `0xBBCE90`, `0xBBCF10`): the authored rect's width set from the horizontal anchor `+0x6C`. A left
    /// anchor (0) keeps the left edge: `x1 = x0 + w`, and the exe then calls the vtable's `+0x70` slot (the rescale core
    /// `0x00627DA0` in the text vtable); the method returns `true` for that call. A right anchor (1) keeps the right
    /// edge: `x0 = x1 - w`. A centre anchor (2) takes the centre from `x0 * [0xB92874] * [0xBBB99C]` (2.0 and 0.5) and
    /// `w * 0.5` as the half width: `x0 = centre - half`, `x1 = half + centre`. Any other anchor writes nothing.
    pub fn set_width(&mut self, w: f32) -> bool {
        const TWO: f32 = 2.0;
        const HALF: f32 = 0.5;
        match self.h_anchor {
            0 => {
                self.location[2] = addss(self.location[0], w);
                true
            }
            1 => {
                self.location[0] = subss(self.location[2], w);
                false
            }
            2 => {
                let centre = mulss(mulss(self.location[0], TWO), HALF);
                let half = mulss(w, HALF);
                self.location[0] = subss(centre, half);
                self.location[2] = addss(half, centre);
                false
            }
            _ => false,
        }
    }
}

/// The NaN an SSE scalar arithmetic instruction (`ADDSS`, `SUBSS`, `MULSS`) with destination `dest` and source `src`
/// gives: when either operand is a NaN, the first operand if it is one and otherwise the second, with the top
/// mantissa bit set (a signalling NaN becomes quiet); `None` when neither is. Intel's manual, table 4-7.
fn sse_nan(dest: f32, src: f32) -> Option<f32> {
    const QUIET: u32 = 0x0040_0000;
    let pick = if dest.is_nan() { dest } else if src.is_nan() { src } else { return None };
    Some(f32::from_bits(pick.to_bits() | QUIET))
}

/// `ADDSS dest, src`.
fn addss(dest: f32, src: f32) -> f32 {
    sse_nan(dest, src).unwrap_or(dest + src)
}

/// `SUBSS dest, src`.
fn subss(dest: f32, src: f32) -> f32 {
    sse_nan(dest, src).unwrap_or(dest - src)
}

/// `MULSS dest, src`.
fn mulss(dest: f32, src: f32) -> f32 {
    sse_nan(dest, src).unwrap_or(dest * src)
}

/// The word at `i` of a zero-terminated 16-bit string held as a slice; past the slice's end it reads as the
/// terminator.
fn wide_at(s: &[u16], i: usize) -> u16 {
    s.get(i).copied().unwrap_or(0)
}

/// `0x00626D00` (`ECX` = the string): the number of 16-bit units before the first zero.
pub fn wide_len(s: &[u16]) -> usize {
    let mut n = 0;
    while wide_at(s, n) != 0 {
        n += 1;
    }
    n
}

/// `0x00626C50` (`ESI` = the 16-bit string, `EDI` = the destination): the low byte of each unit is stored, at most
/// 511 of them (a length of 512 or more is cut to `0x1FF`), then a zero byte. A null source stores nothing
/// (`None`); otherwise the bytes before the terminator, whose count is the length the exe leaves in `EAX`.
pub fn wide_to_narrow(src: Option<&[u16]>) -> Option<Vec<u8>> {
    let s = src?;
    let n = wide_len(s).min(0x1FF);
    Some(s.iter().take(n).map(|&c| c as u8).collect())
}

/// `0x00626CA0` (`EAX` = the unit limit, `EDX` = the byte string, the stack argument = the destination): the bytes
/// of `src` before its zero, as 16-bit units, at most `limit - 1` of them (`-1` for no limit), then a zero unit.
/// Returns the count (`EAX`); a null source returns 0 and stores nothing. A limit of 0 or below (other than `-1`)
/// makes the exe store its terminator one unit before the destination; this stores nothing for it.
pub fn narrow_to_wide(limit: i32, src: Option<&[u8]>, dest: &mut [u16]) -> i32 {
    let Some(s) = src else { return 0 };
    let mut n = s.iter().position(|&b| b == 0).unwrap_or(s.len()) as i32;
    let limit = if limit == -1 { n + 1 } else { limit };
    if limit <= n {
        n = limit - 1;
    }
    for (d, &b) in dest.iter_mut().zip(s).take(n.max(0) as usize) {
        *d = u16::from(b);
    }
    if n >= 0 {
        if let Some(d) = dest.get_mut(n as usize) {
            *d = 0;
        }
    }
    n
}

/// `0x00626D20` (`ECX` = the source, `EAX` = the destination, the stack argument = the unit count): `count` units
/// are stored; the source is copied up to and including its first zero and the rest of the count is zero. A count of
/// 0 or below stores nothing.
pub fn wide_copy_padded(dest: &mut [u16], src: &[u16], count: i32) {
    let mut ended = false;
    for i in 0..count.max(0) as usize {
        let c = if ended { 0 } else { wide_at(src, i) };
        if c == 0 {
            ended = true;
        }
        if let Some(d) = dest.get_mut(i) {
            *d = c;
        }
    }
}

/// `0x00626D60` (`ESI`, `EDI` = the two strings): whether the two zero-terminated 16-bit strings are equal. A null
/// string is never equal.
pub fn wide_eq(a: Option<&[u16]>, b: Option<&[u16]>) -> bool {
    let (Some(a), Some(b)) = (a, b) else { return false };
    let mut i = 0;
    if wide_at(a, 0) != 0 {
        loop {
            let c = wide_at(b, i);
            if c == 0 {
                break;
            }
            if wide_at(a, i) != c {
                return false;
            }
            i += 1;
            if wide_at(a, i) == 0 {
                break;
            }
        }
    }
    wide_at(a, i) == wide_at(b, i)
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
            // `0x00627FA2..0x00627FAF`: the exe subtracts `h * 0.5` from `h * 0.5` (both read from the
            // viewport height), so the top edge is +0.0 for a finite height; `subss` on an infinity
            // gives the default NaN `0xFFC00000`, on a NaN the quieted operand. The `comiss` clamp
            // at `0x00627FB3` keeps a NaN and cannot raise +0.0.
            let top = if half_h.is_finite() {
                0.0
            } else if half_h.is_nan() {
                f32::from_bits(half_h.to_bits() | 0x0040_0000)
            } else {
                f32::from_bits(0xFFC0_0000)
            };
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
    (mode, w.h_anchor, w.v_anchor)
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
/// content aspect, 1.0 unless a script sets a screen ratio), and `[view+0x2BC4]`, which `0x00618030` copies
/// into the manager's state block every frame (1 in the new-game capture).
#[derive(Clone, Debug, PartialEq)]
pub struct ViewportTable {
    pub slots: Vec<ViewportSlot>,
    pub primary: u16,
    pub aspect: f32,
    pub layout: u32,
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
            WidgetError::PrimaryViewportMissing { primary, slots } => {
                write!(f, "the table's primary viewport {primary} is not one of its {slots} slots")
            }
            WidgetError::Unported { widget, kind, what } => write!(f, "widget {widget} ({kind:?}): {what}"),
        }
    }
}

impl std::error::Error for WidgetError {}

/// The manager's slot array (`[mgr+0x44]`, capacity `[mgr+0x4C]`, append index `[mgr+0x48]`): a widget id
/// is the index of its slot. A new widget takes the first free slot (`0x005B4E80`); when none is free the
/// array grows by `0x80` slots and the new widget takes the first of them (the x360 twin of the grow
/// path, `FUN_82381488`: capacity `+= 0x80`, append index = the old capacity). Slots are reused.
struct Slots {
    cells: Vec<Option<Widget>>,
    append: usize,
}

/// The ctor's capacity (`0x00618C63`).
const INITIAL_SLOTS: usize = 0x80;

impl Default for Slots {
    fn default() -> Self {
        Slots { cells: (0..INITIAL_SLOTS).map(|_| None).collect(), append: 0 }
    }
}

impl Slots {
    fn alloc(&mut self, widget: Widget) -> u64 {
        let id = match self.cells.iter().position(Option::is_none) {
            Some(i) => i,
            None => {
                let old = self.cells.len();
                self.cells.extend((0..INITIAL_SLOTS).map(|_| None));
                self.append = old;
                self.append
            }
        };
        self.cells[id] = Some(widget);
        id as u64
    }

    /// The binders' lookup (`0x005B6F2B`, `0x005B6C0B`, ...) accepts an id up to and including the
    /// capacity `[mgr+0x4C]`; the id equal to the capacity reads one slot past the array `[mgr+0x44]`,
    /// which retail does silently (retail-defect catalog #2). The port stops there.
    fn check_past_end(&self, id: u64) {
        assert!(
            id != self.cells.len() as u64,
            "widget id {id} equals the slot capacity: the exe's id check (jg [mgr+0x4C], e.g. 0x005B6C1E) lets it through and reads past the slot array (retail-defect catalog #2)"
        );
    }

    fn get(&self, id: &u64) -> Option<&Widget> {
        self.check_past_end(*id);
        self.cells.get(usize::try_from(*id).ok()?)?.as_ref()
    }

    fn get_mut(&mut self, id: &u64) -> Option<&mut Widget> {
        self.check_past_end(*id);
        self.cells.get_mut(usize::try_from(*id).ok()?)?.as_mut()
    }

    fn remove(&mut self, id: &u64) -> Option<Widget> {
        self.cells.get_mut(usize::try_from(*id).ok()?)?.take()
    }

    fn values_mut(&mut self) -> impl Iterator<Item = &mut Widget> {
        self.cells.iter_mut().flatten()
    }

    fn iter(&self) -> impl Iterator<Item = (u64, &Widget)> {
        self.cells.iter().enumerate().filter_map(|(i, w)| Some((i as u64, w.as_ref()?)))
    }

    fn len(&self) -> usize {
        self.cells.iter().flatten().count()
    }

    fn is_empty(&self) -> bool {
        self.len() == 0
    }

    fn contains_key(&self, id: &u64) -> bool {
        self.get(id).is_some()
    }
}

/// The HUD widget registry — the retained-mode scene graph the `Hud.*` surface drives and the renderer
/// walks. A handle is the widget's slot index in the manager's array, as in the exe: slots are reused, so
/// the handle of a deleted widget can name a later one.
#[derive(Default)]
pub struct WidgetTree {
    /// The manager's slot array; walked in slot order.
    widgets: Slots,
    /// The manager's draw list `[mgr+0x00]`, in activation order (`0x006190B0` appends at the tail,
    /// `PushWidgetToFront/Back` relink).
    active: Vec<u64>,
    /// The pending-activation queue `[mgr+0x10]`.
    pending: Vec<u64>,
    /// The update list `[mgr+0x20]`, in the order widgets joined it.
    update_list: Vec<u64>,
    /// The staging list `[mgr+0x30]` that takes joiners while an update pass runs (`[mgr+0x40]`).
    update_staging: Vec<u64>,
    /// `[mgr+0x40]`: an update pass is running.
    in_update_pass: bool,
    /// `[mgr+0x41]`: a deactivation was requested; the next tick scans the draw list for it.
    deactivation_requested: bool,
    /// The running update pass, if any.
    pass: Option<UpdatePass>,
    /// Monotonic id source for retained callbacks. Never reused, so a stale id from a deleted widget
    /// can never be mistaken for a live registration.
    next_callback: u32,
    /// Movie end-callback ids whose movie has finished, awaiting dispatch by the script layer.
    pending_movie_ends: Vec<u32>,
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
    /// `[[mgr+0x60]+0]`: the viewport count the manager last saw (the state block is zero until the
    /// first look: the capture's block holds 2, 1600.0, 900.0, 1).
    viewport_count: usize,
    /// `[mgr+8]`: the `[view+0x2BC4]` value the manager last ran the `+0x5C` loop for.
    layout_seen: u32,
    /// The empty parameter bags `0x00609EC0` queued on a viewport-count change, awaiting the scripts.
    viewport_count_bags: u32,
    /// The PDA map's blip store `0x17BB288` and its driver's state.
    pda_map: crate::pda_map::PdaMap,
}

impl WidgetTree {
    pub fn new() -> Self {
        WidgetTree::default()
    }

    /// The PDA map's blip store.
    pub fn pda_map(&mut self) -> &mut crate::pda_map::PdaMap {
        &mut self.pda_map
    }

    pub fn pda_map_ref(&self) -> &crate::pda_map::PdaMap {
        &self.pda_map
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
        self.widgets.iter().filter_map(|(id, w)| Some((id, w.movie.as_ref()?)))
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
    /// The manager's per-frame look at the view, in the order of the exe. When the slot count differs from
    /// the one the state block holds (zero before the first look) it is stored, an empty parameter bag is
    /// queued and vtable `+0x5C` runs on every widget of the draw list (`0x00609F52`, in `0x00609EC0`). The
    /// primary slot's right and bottom edges are then compared with the size the manager stored (the
    /// check `SetResolution` `0x007490E0` runs through `0x00609F78`) and, when either differs, a
    /// [`ScreenEvent`] is queued and the size stored; no widget is recomputed for it. Last, `[view+0x2BC4]`
    /// is compared with the value the manager kept at `[mgr+8]`; a difference stores it and runs `+0x5C`
    /// on the draw list again (`0x00609922`).
    pub fn set_viewports(&mut self, table: ViewportTable) -> Result<(), WidgetError> {
        let primary = *table
            .slots
            .get(table.primary as usize)
            .ok_or(WidgetError::PrimaryViewportMissing { primary: table.primary, slots: table.slots.len() })?;
        let count_changed = self.viewport_count != table.slots.len();
        let layout_changed = self.layout_seen != table.layout;
        self.viewport_count = table.slots.len();
        self.layout_seen = table.layout;
        if count_changed {
            self.viewport_count_bags += 1;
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
        for changed in [count_changed, layout_changed] {
            if changed {
                for handle in self.active.clone() {
                    self.rescale_widget(handle)?;
                }
            }
        }
        Ok(())
    }

    /// Drain the empty parameter bags `0x00609EC0` queued on viewport-count changes: how many there were.
    pub fn take_viewport_count_bags(&mut self) -> u32 {
        std::mem::take(&mut self.viewport_count_bags)
    }

    /// Drain the screen-size events `0x00609F78` queued, in order.
    pub fn take_screen_events(&mut self) -> Vec<ScreenEvent> {
        std::mem::take(&mut self.screen_events)
    }

    /// The viewport table the host gave, if any.
    pub fn viewports(&self) -> Option<&ViewportTable> {
        self.viewports.as_ref()
    }

    /// `[[mgr+0x60]+4]`, `[[mgr+0x60]+8]`: the screen size the widget pass's context holds (1920, 1080 in the
    /// original's rig, `ws-pda5/p5_dump_gui.txt`).
    pub fn screen_size(&self) -> Option<[f32; 2]> {
        self.screen_size
    }

    /// A Minimap widget's [`MinimapFrame`]; `None` for no such widget, no viewport slot, or a rect with no size.
    pub fn minimap_frame(&self, handle: u64) -> Option<MinimapFrame> {
        let w = self.widgets.get(&handle)?;
        w.minimap.as_ref()?;
        let scale = self.viewport_scale(w.viewport)?;
        if w.location[2].partial_cmp(&w.location[0]) != Some(std::cmp::Ordering::Greater) {
            return None;
        }
        let r = w.corrected_location;
        Some(MinimapFrame {
            centre: [(r[0] + r[2]) * 0.5, (r[1] + r[3]) * 0.5],
            radius: (w.location[2] - w.location[0]) * 0.5,
            scale,
            aspect: self.viewports.as_ref().map_or(1.0, |t| t.aspect),
        })
    }

    /// `[slot+0x34]` of the viewport slot: its height over the 480 design lines (`0x00622940` copies the same
    /// number into a Text widget). `None` for no slot, as a widget with no viewport has none.
    pub fn viewport_scale(&self, viewport: i32) -> Option<f32> {
        let slot = self.viewports.as_ref()?.slots.get(usize::try_from(viewport).ok()?)?;
        Some(slot.bottom as f32 * K480)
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
        let w = self.widgets.get_mut(&handle).ok_or(WidgetError::NoSuchWidget(handle))?;
        w.set_corrected_location(corrected);
        // `0x00622940..0x00622957`: a Text widget in a viewport takes the slot's scale; without one it keeps its own.
        if let (Some(t), Some([_, h])) = (w.text.as_mut(), viewport) {
            t.screen_scale = h * K480;
        }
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
        let w = self.widgets.get(&handle).ok_or(WidgetError::NoSuchWidget(handle))?;
        if w.kind == WidgetKind::Minimap {
            return self.minimap_set_rect(handle, rect);
        }
        self.set_rect_base(handle, rect, recurse)
    }

    /// `0x00627360`, the base `SetRect` (the Minimap override reaches it directly, `0x0061FC58`).
    fn set_rect_base(&mut self, handle: u64, rect: [f32; 4], recurse: bool) -> Result<(), WidgetError> {
        let w = self.widgets.get_mut(&handle).ok_or(WidgetError::NoSuchWidget(handle))?;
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

    /// The Minimap's `GetRect` (vtable `+0x1C`): the authored rect, left, top, right, bottom.
    fn minimap_rect(&self, handle: u64) -> Result<[f32; 4], WidgetError> {
        Ok(self.widgets.get(&handle).ok_or(WidgetError::NoSuchWidget(handle))?.location)
    }

    /// The recentre `0x0061FB60(x, y)`: `h = (right - left) * [0xBBB99C]` (0.5), then `Move` (`0x00627270`, with
    /// followers) takes the top left corner to `(x - h, y - h)`, so `(x, y)` is the centre.
    pub fn minimap_recentre(&mut self, handle: u64, x: f32, y: f32) -> Result<(), WidgetError> {
        let r = self.minimap_rect(handle)?;
        let h = (r[2] - r[0]) * MINIMAP_HALF;
        self.move_to(handle, [x - h, y - h], true)
    }

    /// `SetMinimapRadius` `0x0061FBD0(r)`: the centre is `((left + right) * 0.5, (top + bottom) * 0.5)` and the base
    /// `SetRect` (`0x00627360`, with followers) takes the rect to the centre +- `r`. (The exe then calls a pure math
    /// function on `r * [0xB92B58]` (`0x00407840`) whose result nothing keeps, and stamps `+0x1D8` with the frame
    /// counter + 15; no draw here reads the stamp.)
    pub fn minimap_set_radius(&mut self, handle: u64, radius: f32) -> Result<(), WidgetError> {
        let r = self.minimap_rect(handle)?;
        let cx = (r[0] + r[2]) * MINIMAP_HALF;
        let cy = (r[1] + r[3]) * MINIMAP_HALF;
        self.set_rect_base(handle, [cx - radius, cy - radius, cx + radius, cy + radius], true)?;
        if let Some(m) = self.widgets.get_mut(&handle).and_then(|w| w.minimap.as_mut()) {
            m.radius = radius;
        }
        Ok(())
    }

    /// The Minimap `SetRect` override `0x0061FA70(rect)`: `m = max(width, height)`, recentre on the rect's centre
    /// (`0x0061FB60`, using the widget's current width for `h`), then `SetMinimapRadius(m * 0.5)`.
    fn minimap_set_rect(&mut self, handle: u64, rect: [f32; 4]) -> Result<(), WidgetError> {
        let cx = (rect[0] + rect[2]) * MINIMAP_HALF;
        let cy = (rect[1] + rect[3]) * MINIMAP_HALF;
        let (w, h) = (rect[2] - rect[0], rect[3] - rect[1]);
        let m = if w > h { w } else { h };
        self.minimap_recentre(handle, cx, cy)?;
        self.minimap_set_radius(handle, m * MINIMAP_HALF)
    }

    /// `_GuiInternal.MinimapCreate`'s widget constructor `0x0061F720(x, y, radius, texture, 4 numbers)`: recentre on
    /// `(x, y)` (`0x00627270`), `SetMinimapRadius(radius)`, and the four world bounds to `+0x158..+0x164`.
    pub fn minimap_construct(&mut self, handle: u64, x: f32, y: f32, radius: f32, world: [f32; 4]) -> Result<(), WidgetError> {
        self.minimap_recentre(handle, x, y)?;
        self.minimap_set_radius(handle, radius)?;
        if let Some(m) = self.widgets.get_mut(&handle).and_then(|w| w.minimap.as_mut()) {
            m.world = world;
        }
        Ok(())
    }

    /// The Minimap `handle`'s objectives with what placing one needs: the screen point of a world `(x, z)` (pinned or
    /// not) through its frame. Without a frame (no viewport slot, a rect with no size) the point is the origin; only
    /// the draw reads it, and the draw needs the frame. `None` for a widget that is not a Minimap.
    pub fn minimap_objectives<R>(&mut self, handle: u64, f: impl FnOnce(&mut crate::objectives::Objectives, &dyn Fn(f32, f32, bool) -> [f32; 2]) -> R) -> Option<R> {
        let frame = self.minimap_frame(handle);
        let m = self.widgets.get_mut(&handle)?.minimap.as_mut()?;
        let (focus, range, rotation) = (m.focus, m.range, m.rotation);
        let project = move |x: f32, z: f32, pin: bool| frame.map_or([0.0; 2], |fr| fr.project(focus, range, rotation, x, z, pin).0);
        Some(f(&mut m.objectives, &project))
    }

    /// `SetWidgetUseNewRescale` (`0x005B6EE0` → `0x00627C00`): the flag `+0xD1` is written on the widget and,
    /// recursively, on every widget of its child list `+0xF0`, in list order. Nothing is recomputed.
    pub fn set_use_new_rescale(&mut self, handle: u64, on: bool) {
        let Some(w) = self.widgets.get_mut(&handle) else { return };
        w.use_new_rescale = on;
        for child in w.children.clone() {
            self.set_use_new_rescale(child, on);
        }
    }

    /// `SetWidgetAnchoring` (`0x005B5E70`) after it has bucketed its numbers: when either axis was given,
    /// both are stored (an absent axis keeps its value) and the rescale core runs (`0x005B5FBE`). Values
    /// in the exe's encodings, [`Widget::h_anchor`] and [`Widget::v_anchor`].
    pub fn set_anchoring(&mut self, handle: u64, h: Option<u32>, v: Option<u32>) -> Result<(), WidgetError> {
        let w = self.widgets.get_mut(&handle).ok_or(WidgetError::NoSuchWidget(handle))?;
        if h.is_none() && v.is_none() {
            return Ok(());
        }
        if let Some(h) = h {
            w.h_anchor = h;
        }
        if let Some(v) = v {
            w.v_anchor = v;
        }
        self.rescale_widget(handle)
    }

    /// `SetWidgetFullscreen` (`0x005B6BC0`) with a mode letter (`0x005B6CE6`, `0x005B6D05`, `0x005B6D1F`,
    /// `0x005B6D26`): a mode the widget already has does nothing; otherwise it is stored and vtable `+0x5C`
    /// runs.
    pub fn set_fullscreen(&mut self, handle: u64, mode: Fullscreen) -> Result<(), WidgetError> {
        let w = self.widgets.get_mut(&handle).ok_or(WidgetError::NoSuchWidget(handle))?;
        if w.fullscreen == mode {
            return Ok(());
        }
        w.fullscreen = mode;
        self.rescale_widget(handle)
    }

    /// `SetWidgetFullscreen` (`0x005B6BC0`) with a boolean (`0x005B6C68..0x005B6C8D`): when the widget's
    /// mode being non-zero already agrees with `on` nothing happens (a widget in mode 2 or 3 stays there
    /// for `true`); otherwise the mode becomes 1 or 0 and vtable `+0x5C` runs.
    pub fn set_fullscreen_flag(&mut self, handle: u64, on: bool) -> Result<(), WidgetError> {
        let w = self.widgets.get_mut(&handle).ok_or(WidgetError::NoSuchWidget(handle))?;
        if (w.fullscreen != Fullscreen::Off) == on {
            return Ok(());
        }
        w.fullscreen = if on { Fullscreen::On } else { Fullscreen::Off };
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

    /// `Hud.InterpolateWidget` setup, `0x006277B0` (the binder `0x005B60F0` reads the arguments):
    /// `target` is the rect to reach (`x2`/`y2` zero in the two-point form, where `keep_size` is set and
    /// only the top-left delta is applied), `color` the colour to reach in `0..1` (a negative channel is
    /// left alone: zero velocity and zero delta). The velocities are `delta · (1 / duration)`; a
    /// duration of zero gives an infinite velocity and the whole delta lands on the first step. A first
    /// interpolation takes an update reference (`+0xE4`, the exe's `0x024B8610`: INFERRED to be the
    /// counterpart of the decrement `0x00627CD0` when it ends). A callback still waiting from an earlier
    /// call is replaced without being called.
    ///
    /// Returns `false` if the handle is unknown.
    pub fn interpolate(&mut self, handle: u64, duration: f32, target: [f32; 4], color: [f32; 4], keep_size: bool, on_complete: Option<u32>) -> bool {
        let Some(w) = self.widgets.get_mut(&handle) else { return false };
        let first = w.anim.is_none();
        let inv = 1.0 / duration;
        let rect_left: [f32; 4] = std::array::from_fn(|i| target[i] - w.location[i]);
        let mut color_left: [f32; 4] = std::array::from_fn(|i| color[i] - w.color[i]);
        let mut color_velocity: [f32; 4] = std::array::from_fn(|i| (color[i] - w.color[i]) * inv);
        for i in 0..4 {
            if color[i] < 0.0 {
                color_velocity[i] = 0.0;
                color_left[i] = 0.0;
            }
        }
        w.anim = Some(WidgetAnim {
            remaining: duration,
            rect_velocity: std::array::from_fn(|i| rect_left[i] * inv),
            color_velocity,
            rect_left,
            color_left,
            keep_size,
        });
        w.complete_callback = on_complete;
        if first {
            self.add_update_ref(handle, 1);
        }
        true
    }

    /// `SetWidgetUpdateCallback` (`0x005B6460`; the x360 twin `0x8231DDA0` shows the reference counting): a
    /// first callback takes an update reference, clearing the last one releases it, replacing keeps it.
    /// Returns `false` for an unknown handle.
    pub fn set_update_callback(&mut self, handle: u64, callback: Option<u32>) -> bool {
        let Some(w) = self.widgets.get_mut(&handle) else { return false };
        let by = match (w.update_callback.is_some(), callback.is_some()) {
            (false, true) => 1,
            (true, false) => -1,
            _ => 0,
        };
        w.update_callback = callback;
        self.add_update_ref(handle, by);
        true
    }

    /// `SetWidgetSleep`: stores the flag and, on a wake, links the widget back onto the update list when it
    /// holds an update reference (the same qualification as `0x0060A1A0`). INFERRED: the exe's sleep setter
    /// (PC `0x005B5C10` calls its object's vtable `+0x68`, body not read) must do this too, since a widget
    /// put to sleep is dropped from the update list by the pass (`update_pass_end`) and an interpolation
    /// started after the wake would otherwise never tick. Returns `false` for an unknown handle.
    pub fn set_sleep(&mut self, handle: u64, sleep: bool) -> bool {
        let Some(w) = self.widgets.get_mut(&handle) else { return false };
        w.sleep = sleep;
        if !sleep {
            self.link_for_update(handle);
        }
        true
    }

    /// An update reference taken or released (`+0xE4`, `0x00627730`/`0x00627CD0`): the widget joins the
    /// update list when it has one and is active, awake and not skipped (`0x0060A1A0`).
    fn add_update_ref(&mut self, handle: u64, by: i32) {
        let Some(w) = self.widgets.get_mut(&handle) else { return };
        w.update_refs += by;
        self.link_for_update(handle);
    }

    /// The tests in front of the link call `0x0060A1A0` (`0x00627BB7..0x00627BE7`, `0x00627D50..0x00627D82`): an
    /// update reference held (`+0xE4`), on the draw list (vtable `+0x64`, `+0x63`), not skipped (`+0xE0`), awake
    /// (vtable `+0x6C`, `+0x21`) and not being deactivated (`+0x64`).
    fn qualifies_for_update(w: &Widget) -> bool {
        w.update_refs != 0 && w.active && !w.no_update && !w.sleep && !w.deactivating
    }

    /// `0x00627D50` (the shared tail `0x00618D50`, `0x00618DFA` and `0x00618CF0` call): the deactivation byte
    /// `+0x64` is stored and the widget is linked on the update list when it still qualifies. Returns `false` for
    /// an unknown handle.
    pub fn set_deactivating(&mut self, handle: u64, on: bool) -> bool {
        let Some(w) = self.widgets.get_mut(&handle) else { return false };
        w.deactivating = on;
        self.link_for_update(handle);
        true
    }

    /// `0x00627C40` (called by the delete `0x00618D50` at `0x00618DAB`): the skipped byte `+0xE0` is set. The
    /// tests the exe runs behind the store read it back as set, so no link follows. Returns `false` for an
    /// unknown handle.
    pub fn mark_skipped(&mut self, handle: u64) -> bool {
        let Some(w) = self.widgets.get_mut(&handle) else { return false };
        w.no_update = true;
        true
    }

    /// `0x0060A1A0` behind its tests (`0x00627BB0`): link the widget on the update list (the staging list
    /// during a pass) when it qualifies and is not on it.
    fn link_for_update(&mut self, handle: u64) {
        let Some(w) = self.widgets.get_mut(&handle) else { return };
        if Self::qualifies_for_update(w) && !w.on_update_list {
            w.on_update_list = true;
            if self.in_update_pass {
                self.update_staging.push(handle);
            } else {
                self.update_list.push(handle);
            }
        }
    }

    /// The widget's own update, `0x00627170`: an interpolation steps (`0x00628210`); when it ends this tick
    /// its update reference is dropped and its completion callback is the first call; then the update
    /// callback.
    fn tick_widget(&mut self, handle: u64, dt: f32) -> Result<Vec<WidgetCall>, WidgetError> {
        let mut calls = Vec::new();
        let Some(w) = self.widgets.get(&handle) else { return Ok(calls) };
        if w.no_update {
            return Ok(calls);
        }
        if let Some(mut a) = w.anim.clone() {
            let before = a.remaining;
            a.remaining = before - dt;
            let f = !a.keep_size;
            if before - dt <= 0.0 {
                a.remaining = 0.0;
                let (rect, color) = (a.rect_left, a.color_left);
                self.widgets.get_mut(&handle).ok_or(WidgetError::NoSuchWidget(handle))?.anim = None;
                self.shift_rect(handle, rect, f)?;
                self.add_color(handle, color);
                if let Some(image) = self.widgets.get_mut(&handle).and_then(|w| w.image.as_mut()) {
                    image.step(dt, true);
                }
                self.add_update_ref(handle, -1);
                if let Some(id) = self.widgets.get_mut(&handle).and_then(|w| w.complete_callback.take()) {
                    calls.push(WidgetCall::Complete(id));
                }
            } else {
                let rect: [f32; 4] = std::array::from_fn(|i| a.rect_velocity[i] * dt);
                let color: [f32; 4] = std::array::from_fn(|i| a.color_velocity[i] * dt);
                self.shift_rect(handle, rect, f)?;
                self.add_color(handle, color);
                for i in 0..4 {
                    a.rect_left[i] -= a.rect_velocity[i] * dt;
                    a.color_left[i] -= a.color_velocity[i] * dt;
                }
                if let Some(w) = self.widgets.get_mut(&handle) {
                    w.anim = Some(a);
                    if let Some(image) = w.image.as_mut() {
                        image.step(dt, false);
                    }
                }
            }
        }
        if let Some(id) = self.widgets.get(&handle).and_then(|w| w.update_callback) {
            calls.push(WidgetCall::Update(id, dt));
        }
        Ok(calls)
    }

    /// Vtable `+0x18`, `0x00627430`, with the arguments the interpolation step passes (`1, 1, f, f`, `f` =
    /// the two-point form is not in force): the rect moves by `delta` (with `f` clear only the top-left
    /// delta, taken by both corners), through SetRect without recursion, then every child that has `+0x60`
    /// set is moved by the same delta.
    fn shift_rect(&mut self, handle: u64, delta: [f32; 4], full: bool) -> Result<(), WidgetError> {
        let w = self.widgets.get(&handle).ok_or(WidgetError::NoSuchWidget(handle))?;
        let d = if full { delta } else { [delta[0], delta[1], delta[0], delta[1]] };
        let old = w.location;
        let rect: [f32; 4] = std::array::from_fn(|i| old[i] + d[i]);
        self.set_rect(handle, rect, false)?;
        let new = self.widgets.get(&handle).ok_or(WidgetError::NoSuchWidget(handle))?.location;
        for c in self.widgets.get(&handle).ok_or(WidgetError::NoSuchWidget(handle))?.children.clone() {
            let child = self.widgets.get(&c).ok_or(WidgetError::NoSuchWidget(c))?;
            if child.use_resolution_correction {
                if child.use_new_rescale {
                    self.rescale_relative(c, old, new)?;
                } else {
                    self.shift_rect(c, delta, full)?;
                }
            }
        }
        Ok(())
    }

    /// Vtable `+0x78`, `0x00628460` (the base class's): the widget's rect follows its parent's change from
    /// `old` to `new`. Each axis scales by the new parent extent over the old; the size is the widget's
    /// own size times that scale; the horizontal anchor `+0x6C` keeps the left edge (0), the right edge
    /// measured from 640 (1) or the centre (2) at the scaled position, the vertical anchor `+0x70` the top
    /// edge (3), the bottom edge measured from 480 (4) or sits at the new parent's centre (2). The result
    /// goes through SetRect without recursion, then every child of the widget follows the same way with the
    /// widget's old rect and the computed one. The Text and Minimap classes have their own SetRect, as
    /// in [`Self::set_rect`].
    fn rescale_relative(&mut self, handle: u64, old: [f32; 4], new: [f32; 4]) -> Result<(), WidgetError> {
        let w = self.widgets.get(&handle).ok_or(WidgetError::NoSuchWidget(handle))?;
        let loc = w.location;
        let (h_anchor, v_anchor, kind) = (w.h_anchor, w.v_anchor, w.kind);
        // The x87 divides in extended precision and rounds once on the store.
        let sx = ((f64::from(new[2]) - f64::from(new[0])) / (f64::from(old[2]) - f64::from(old[0]))) as f32;
        let sy = ((f64::from(new[3]) - f64::from(new[1])) / (f64::from(old[3]) - f64::from(old[1]))) as f32;
        let width = ((f64::from(loc[2]) - f64::from(loc[0])) * f64::from(sx)) as f32;
        let height = ((f64::from(loc[3]) - f64::from(loc[1])) * f64::from(sy)) as f32;
        // 0x00628460 writes the four rect slots on its stack only through the anchor cases: an anchor
        // outside the handled range leaves its two slots as stack garbage and the routine carries on.
        // The port uses 0 for those slots (retail defect catalog #24).
        let mut out = [0.0f32; 4];
        match h_anchor {
            0 => {
                out[0] = (loc[0] - old[0]) * sx + new[0];
                out[2] = out[0] + width;
            }
            1 => {
                let r = 640.0 - (((640.0 - loc[2]) - (640.0 - old[2])) * sx + (640.0 - new[2]));
                out[0] = r - width;
                out[2] = r;
            }
            2 => {
                let mid = (f64::from(loc[2] - loc[0]) * 0.5 + f64::from(loc[0])) as f32;
                let c = (mid - (old[0] + old[2]) * 0.5) * sx + (new[2] + new[0]) * 0.5;
                out[0] = c - width * 0.5;
                out[2] = width * 0.5 + c;
            }
            _ => {}
        }
        match v_anchor {
            3 => {
                out[1] = (loc[1] - old[1]) * sy + new[1];
                out[3] = out[1] + height;
            }
            4 => {
                let b = 480.0 - (((480.0 - loc[3]) - (480.0 - old[3])) * sy + (480.0 - new[3]));
                out[1] = b - height;
                out[3] = b;
            }
            2 => {
                let c = (new[3] + new[1]) * 0.5;
                out[1] = c - height * 0.5;
                out[3] = height * 0.5 + c;
            }
            _ => {}
        }
        self.set_rect(handle, out, false)?;
        for c in self.widgets.get(&handle).ok_or(WidgetError::NoSuchWidget(handle))?.children.clone() {
            self.rescale_relative(c, loc, out)?;
        }
        Ok(())
    }

    /// Vtable `+0x50`, `0x00627690`: add `delta` to the widget's colour and to every descendant's, with
    /// no clamp.
    fn add_color(&mut self, handle: u64, delta: [f32; 4]) {
        let Some(w) = self.widgets.get_mut(&handle) else { return };
        for (c, d) in w.color.iter_mut().zip(delta) {
            *c += d;
        }
        for c in w.children.clone() {
            self.add_color(c, delta);
        }
    }

    /// Vtable `+0x48`, `0x00627620` (`SetWidgetColor` `0x005B5560`): each channel is stored when it is
    /// not negative (a negative channel leaves the old value); with `propagate` the same array goes to
    /// every child, recursively.
    pub fn set_color(&mut self, handle: u64, rgba: [f32; 4], propagate: bool) -> Result<(), WidgetError> {
        let w = self.widgets.get_mut(&handle).ok_or(WidgetError::NoSuchWidget(handle))?;
        for (c, &v) in w.color.iter_mut().zip(rgba.iter()) {
            if v >= 0.0 {
                *c = v;
            }
        }
        if propagate {
            for c in w.children.clone() {
                self.set_color(c, rgba, true)?;
            }
        }
        Ok(())
    }

    /// Start of the manager's update pass (`0x006190B0`, the loop over the update list): the widgets are
    /// then visited one at a time with [`Self::update_pass_next`], so a callback the script layer runs
    /// between two of them sees the first one's effects.
    pub fn update_pass_begin(&mut self, clock: Clock) {
        self.in_update_pass = true;
        self.pass = Some(UpdatePass { next: 0, frame_dt: clock.frame_dt, sim_dt: clock.sim_dt, paused: clock.paused });
    }

    /// The next widget of the pass that ticks, with the calls its tick makes in order; `None` when the
    /// list is exhausted. The clock follows `0x006190CC..0x00619151`.
    pub fn update_pass_next(&mut self) -> Result<Option<Vec<WidgetCall>>, WidgetError> {
        loop {
            let Some(pass) = self.pass.as_mut() else { return Ok(None) };
            let Some(&handle) = self.update_list.get(pass.next) else { return Ok(None) };
            pass.next += 1;
            let (frame_dt, sim_dt, paused) = (pass.frame_dt, pass.sim_dt, pass.paused);
            let Some(w) = self.widgets.get(&handle) else { continue };
            if w.no_update || w.deactivating {
                continue;
            }
            let dt = if paused {
                if !w.ignores_pause || w.sleep {
                    continue;
                }
                frame_dt
            } else {
                if w.sleep {
                    continue;
                }
                if w.ignores_pause { frame_dt } else { sim_dt }
            };
            return self.tick_widget(handle, dt).map(Some);
        }
    }

    /// The rest of the manager's tick after the update pass (`0x006190B0`): joiners staged during the pass
    /// merge into the update list; widgets that no longer qualify leave it; a requested deactivation takes
    /// the draw list's deactivating widgets off it; the pending activations are appended to the draw list in
    /// queue order and become active.
    pub fn update_pass_end(&mut self) {
        self.pass = None;
        self.in_update_pass = false;
        let staged = std::mem::take(&mut self.update_staging);
        self.update_list.extend(staged);
        // Widgets that no longer qualify leave the update list (`+0xE8` cleared).
        let mut keep = Vec::with_capacity(self.update_list.len());
        for h in std::mem::take(&mut self.update_list) {
            match self.widgets.get_mut(&h) {
                Some(w) if w.update_refs != 0 && w.active && !w.no_update && !w.sleep && !w.deactivating => keep.push(h),
                Some(w) => w.on_update_list = false,
                None => {}
            }
        }
        self.update_list = keep;
        if self.deactivation_requested {
            let doomed: Vec<u64> = self.active.iter().copied().filter(|h| self.widgets.get(h).is_some_and(|w| w.deactivating)).collect();
            for h in doomed {
                self.active.retain(|a| *a != h);
                if let Some(w) = self.widgets.get_mut(&h) {
                    w.active = false;
                    w.deactivating = false;
                }
            }
            self.deactivation_requested = false;
        }
        for h in std::mem::take(&mut self.pending) {
            let Some(w) = self.widgets.get_mut(&h) else { continue };
            if w.deactivating {
                w.active = false;
                w.deactivating = false;
                w.activating = false;
                continue;
            }
            w.activating = false;
            w.active = true;
            self.active.push(h);
            self.link_for_update(h);
        }
    }

    /// `ActivateWidget(id, on)`, `0x005B5B50` → `0x00618DD0`. Activating a widget that is neither active
    /// nor pending runs the rescale core on it (vtable `+0x5C`), clears a pending deactivation and queues
    /// it for the next tick (`+0x65`); deactivating one that is active or pending marks it for removal at
    /// the next tick (`+0x64`).
    pub fn activate(&mut self, handle: u64, on: bool) -> Result<(), WidgetError> {
        let w = self.widgets.get(&handle).ok_or(WidgetError::NoSuchWidget(handle))?;
        if on {
            if !w.active && !w.activating {
                self.rescale_widget(handle)?;
                let w = self.widgets.get_mut(&handle).ok_or(WidgetError::NoSuchWidget(handle))?;
                w.deactivating = false;
                w.activating = true;
                self.pending.push(handle);
            }
        } else if w.active || w.activating {
            self.deactivation_requested = true;
            self.widgets.get_mut(&handle).ok_or(WidgetError::NoSuchWidget(handle))?.deactivating = true;
        }
        Ok(())
    }

    /// Number of live widgets.
    pub fn len(&self) -> usize {
        self.widgets.len()
    }

    pub fn is_empty(&self) -> bool {
        self.widgets.is_empty()
    }

    /// `Hud.Create*Widget` (`0x005B4E80` and its six siblings): the widget takes the first free slot and
    /// its slot index is the id. It is on no list, so nothing draws or ticks it until it is activated.
    pub fn create(&mut self, kind: WidgetKind) -> u64 {
        self.widgets.alloc(Widget::new(kind))
    }

    /// The slot array's capacity `[mgr+0x4C]` and append index `[mgr+0x48]`.
    pub fn slot_capacity(&self) -> (usize, usize) {
        (self.widgets.cells.len(), self.widgets.append)
    }

    /// Every live widget in slot order, with its slot index.
    pub fn iter(&self) -> impl Iterator<Item = (u64, &Widget)> {
        self.widgets.iter()
    }

    /// The manager's draw list `[mgr+0x00]`: slot ids in list order, the order the widget pass walks
    /// (`0x00619760`).
    pub fn active_list(&self) -> &[u64] {
        &self.active
    }

    /// The pending-activation queue `[mgr+0x10]`, in order.
    pub fn pending_list(&self) -> &[u64] {
        &self.pending
    }

    /// The update list `[mgr+0x20]`, in the order its widgets joined it.
    pub fn update_list(&self) -> &[u64] {
        &self.update_list
    }

    /// `0x00618CF0` (`EDI` = the manager, the stack argument the widget; the binder `0x005BA430` calls it): the slot
    /// release. A widget the manager's slot holds that is on the draw list (vtable `+0x64`, `+0x63`) or queued for
    /// activation (`+0x65`) gets `0x00627D50(1)`, the deactivation byte set, with the request byte `[mgr+0x41]` set
    /// before it; then the slot `[mgr+0x44][id]` is cleared, the widget's id `+0x18` becomes -1 and `[mgr+0x41]` is
    /// set again. The widget is returned and is off the slot array; the lists still name its handle. The next tick
    /// drops its pending and update-list entries, but its draw-list entry stays: the tick's deactivation scan looks
    /// the widget up by handle and finds none, so a later widget that takes the slot is named there too
    /// (`0x00618D50` does not call this one; it marks the widget skipped,
    /// `0x00627C40`, and deactivates it). `None` for a handle no slot holds. The exe's id check lets an id beyond the
    /// capacity or below 0 through to the same clearing store, out of the array; no slot of the port has such an id.
    pub fn release_slot(&mut self, handle: u64) -> Option<Widget> {
        let w = self.widgets.get(&handle)?;
        if w.active || w.activating {
            self.deactivation_requested = true;
            self.set_deactivating(handle, true);
        }
        let released = self.widgets.remove(&handle);
        self.deactivation_requested = true;
        released
    }

    /// `Hud.DeleteWidget` (`FUN_00618D50`): the widget leaves every list and its slot is cleared, so its id
    /// can name a later widget. The exe keeps the object on the lists with `+0xE0` set until the next tick
    /// frees it; the passes skip such a widget, so taking it off at once is the same to every reader.
    /// Its parent forgets it and its children are orphaned.
    pub fn delete(&mut self, handle: u64) {
        if self.widgets.get(&handle).is_some() {
            self.deactivation_requested = true;
        }
        self.active.retain(|h| *h != handle);
        self.pending.retain(|h| *h != handle);
        if let Some(i) = self.update_list.iter().position(|h| *h == handle) {
            self.update_list.remove(i);
            if let Some(p) = self.pass.as_mut() {
                if i < p.next {
                    p.next -= 1;
                }
            }
        }
        self.update_staging.retain(|h| *h != handle);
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

    /// `PushWidgetToFront` (`0x005B5D90` → `0x00618E90`): a widget that is not deactivating moves to the
    /// tail of the draw list when it is active, or to the tail of the pending queue when it is pending;
    /// then each child is pushed the same way, in child order.
    pub fn push_to_front(&mut self, handle: u64) {
        self.relink(handle, true);
    }

    /// `PushWidgetToBack` (`0x005B5E00` → `0x00618FB0`): as [`Self::push_to_front`] but to the head of the
    /// list; each child then goes to the head in turn, so the children are drawn before their parent.
    pub fn push_to_back(&mut self, handle: u64) {
        self.relink(handle, false);
    }

    fn relink(&mut self, handle: u64, front: bool) {
        let Some(w) = self.widgets.get(&handle) else { return };
        let (active, pending, deactivating, children) = (w.active, w.activating, w.deactivating, w.children.clone());
        if !deactivating {
            let list = if active {
                Some(&mut self.active)
            } else if pending {
                Some(&mut self.pending)
            } else {
                None
            };
            if let Some(list) = list {
                list.retain(|h| *h != handle);
                if front {
                    list.push(handle);
                } else {
                    list.insert(0, handle);
                }
            }
        }
        for c in children {
            self.relink(c, front);
        }
    }

    /// The widgets in draw order, back to front: the manager's draw list.
    pub fn draw_order(&self) -> Vec<u64> {
        self.active.clone()
    }

    /// Where the widget pass draws a widget, as a sort key: its place in the draw list, with every Flash
    /// widget after every other one (the pass draws the Flash widgets it deferred once the list is done,
    /// `0x00619ACB`). `None` for a widget that is not on the draw list: nothing draws it.
    pub fn draw_rank(&self, handle: u64) -> Option<i32> {
        let place = self.active.iter().position(|h| *h == handle)?;
        let flash = self.widgets.get(&handle)?.kind == WidgetKind::Flash;
        Some((place + if flash { self.active.len() } else { 0 }) as i32)
    }

    /// What the widget pass (`FUN_00619760`, `0x0061980B..0x00619B30`) draws on `viewport`, in draw order:
    /// every widget on the draw list whose viewport is `viewport` and that is visible, has a colour alpha
    /// above 0, is not a plain container (tag 0), is awake, is not skipped (`+0xE0`) and is not being
    /// deactivated (`+0x64`). Flash widgets are the pass's deferred list and go last, in list order, as
    /// [`Self::draw_rank`] ranks them. A widget the pass draws is a [`DrawItem`] of its kind.
    ///
    /// Image and Sprite widgets whose rect is degenerate (`x1 >= x2` or `y1 >= y2`) issue no quad (Q4 of
    /// `gui_widgets/README.md`); the rect is the corrected one `+0x40..+0x4C`. INFERRED: Text uses the
    /// same corrected rect; its draw (`0x00622380` class) is not read here.
    pub fn draw_items(&self, viewport: i32) -> Vec<DrawItem> {
        let mut ranked: Vec<(i32, DrawItem)> = Vec::new();
        for &handle in &self.active {
            let Some(w) = self.widgets.get(&handle) else { continue };
            if w.viewport != viewport
                || !w.visible
                || !(w.color[3] > 0.0)
                || w.kind == WidgetKind::Container
                || w.sleep
                || w.no_update
                || w.deactivating
            {
                continue;
            }
            let rect = w.corrected_location;
            if matches!(w.kind, WidgetKind::Image | WidgetKind::Sprite) && (rect[0] >= rect[2] || rect[1] >= rect[3]) {
                continue;
            }
            let Some(rank) = self.draw_rank(handle) else { continue };
            ranked.push((rank, DrawItem { handle, kind: w.kind, rect, color: w.color }));
        }
        ranked.sort_by_key(|(rank, _)| *rank);
        ranked.into_iter().map(|(_, item)| item).collect()
    }
}

/// One widget the widget pass draws: see [`WidgetTree::draw_items`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DrawItem {
    pub handle: u64,
    pub kind: WidgetKind,
    /// The corrected rect `[x1, y1, x2, y2]`.
    pub rect: [f32; 4],
    /// The widget's own RGBA, 0..1.
    pub color: [f32; 4],
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Mode 3 (`0x00627F73`): the exe's top edge is `h*0.5 - h*0.5`, +0.0 for a finite height, the
    /// default NaN for an infinite one; left/right/bottom follow the aspect span.
    #[test]
    fn rescale_mode3_top_edge_is_the_exes_zero() {
        let inputs = |h: f32| RescaleInputs {
            viewport: Some([1280.0, h]),
            aspect: 2.0,
            rect: [0.0; 4],
            mode: 3,
            h_anchor: 0,
            v_anchor: 0,
            resolution_correction: false,
            parent_frames: None,
        };
        let r = rescale(&inputs(720.0));
        assert_eq!(r[1].to_bits(), 0, "top is +0.0");
        assert_eq!(r[0], -640.0, "left = 640 - 1280, clamped only when above 0");
        assert_eq!(r[2], 1920.0, "right = 1280 + 640");
        assert_eq!(r[3], 720.0, "bottom = max(h, h)");
        assert_eq!(rescale(&inputs(f32::INFINITY))[1].to_bits(), 0xFFC0_0000, "inf - inf");
    }

    #[test]
    fn create_set_get_roundtrip() {
        let mut t = WidgetTree::new();
        let w = t.create(WidgetKind::Text);
        assert_eq!(w, 0, "the first widget takes slot 0 (0x005B4E80)");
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

    /// A new widget is on no list; activation queues it, and the next tick appends it to the draw list.
    /// `PushWidgetToFront/Back` relink the list, and each child follows its parent (`0x00618E90`,
    /// `0x00618FB0`), so a back push leaves the children ahead of their parent in the list.
    #[test]
    fn the_draw_list_is_the_activation_order_and_the_pushes_relink_it() {
        let mut t = placed();
        let ws: Vec<u64> = (0..4).map(|_| t.create(WidgetKind::Image)).collect();
        assert_eq!(ws, vec![0, 1, 2, 3], "ids are slot indices");
        assert!(t.draw_order().is_empty(), "creation does not activate");
        for w in [ws[2], ws[0], ws[3]] {
            t.activate(w, true).unwrap();
        }
        assert!(t.draw_order().is_empty(), "activation is taken at the next tick");
        assert_eq!(t.pending_list(), [ws[2], ws[0], ws[3]]);
        t.update_pass_begin(clock());
        assert_eq!(t.update_pass_next().unwrap(), None);
        t.update_pass_end();
        assert_eq!(t.draw_order(), vec![ws[2], ws[0], ws[3]]);
        assert!(t.get(ws[2]).unwrap().active && !t.get(ws[1]).unwrap().active);
        t.push_to_front(ws[2]);
        assert_eq!(t.draw_order(), vec![ws[0], ws[3], ws[2]]);
        t.push_to_back(ws[3]);
        assert_eq!(t.draw_order(), vec![ws[3], ws[0], ws[2]]);
        // A child follows its parent on a back push, each to the head in turn.
        t.add_child(ws[2], ws[0]);
        t.add_child(ws[2], ws[3]);
        t.push_to_back(ws[2]);
        assert_eq!(t.draw_order(), vec![ws[3], ws[0], ws[2]]);
        // Deactivation is taken at the tick too; a deleted widget's slot is reused.
        t.activate(ws[0], false).unwrap();
        assert_eq!(t.draw_order().len(), 3);
        t.update_pass_begin(clock());
        t.update_pass_end();
        assert_eq!(t.draw_order(), vec![ws[3], ws[2]]);
        t.delete(ws[1]);
        assert_eq!(t.create(WidgetKind::Text), ws[1], "the first free slot");
    }

    fn clock() -> Clock {
        Clock { frame_dt: 0.1, sim_dt: 0.1, paused: false }
    }

    /// The slot array starts at `0x80` slots; a widget past them grows it by `0x80` and the append
    /// index becomes the old capacity (`FUN_82381488`, the x360 twin of the grow thunk
    /// `0x00619C00`; captures: capacity 384 with append index 256, and 512).
    #[test]
    fn the_slot_array_grows_by_0x80() {
        let mut t = WidgetTree::new();
        assert_eq!(t.slot_capacity(), (0x80, 0));
        for i in 0..0x80 {
            assert_eq!(t.create(WidgetKind::Container), i);
        }
        assert_eq!(t.create(WidgetKind::Container), 0x80);
        assert_eq!(t.slot_capacity(), (0x100, 0x80));
        for _ in 0x81..0x101 {
            t.create(WidgetKind::Container);
        }
        assert_eq!(t.slot_capacity(), (0x180, 0x100));
    }

    /// The widget pass draws, in list order, only visible, non-container, non-transparent widgets on its
    /// viewport with a non-degenerate image rect, and every Flash widget after all of them (`0x0061980B`,
    /// `0x00619ACB`).
    #[test]
    fn the_widget_pass_picks_and_orders_what_it_draws() {
        let mut t = placed();
        let flash = t.create(WidgetKind::Flash);
        let container = t.create(WidgetKind::Container);
        let image = t.create(WidgetKind::Image);
        let degenerate = t.create(WidgetKind::Image);
        let clear = t.create(WidgetKind::Text);
        let other_vp = t.create(WidgetKind::Text);
        let text = t.create(WidgetKind::Text);
        for h in [flash, container, image, degenerate, clear, other_vp, text] {
            t.activate(h, true).unwrap();
        }
        t.update_pass_begin(clock());
        t.update_pass_end();
        for h in [image, text, flash] {
            t.get_mut(h).unwrap().corrected_location = [10.0, 20.0, 30.0, 40.0];
        }
        t.get_mut(degenerate).unwrap().corrected_location = [10.0, 20.0, 10.0, 40.0];
        t.get_mut(clear).unwrap().color[3] = 0.0;
        t.get_mut(other_vp).unwrap().viewport = 1;
        t.get_mut(image).unwrap().color = [0.5, 0.25, 1.0, 0.75];
        let items = t.draw_items(0);
        let got: Vec<u64> = items.iter().map(|i| i.handle).collect();
        assert_eq!(got, [image, text, flash]);
        assert_eq!(items[0].rect, [10.0, 20.0, 30.0, 40.0]);
        assert_eq!(items[0].color, [0.5, 0.25, 1.0, 0.75]);
        t.get_mut(text).unwrap().visible = false;
        let got: Vec<u64> = t.draw_items(0).iter().map(|i| i.handle).collect();
        assert_eq!(got, [image, flash]);
    }

    /// An interpolation moves the rect and colour by velocity × dt each tick, additively, and its completion
    /// callback is the first call of the tick in which it ends, once (`0x00628210`, `0x00627170`). This is
    /// the property `MrxGuiBase`'s animation queue is built on: it chains the next animation from the
    /// completion callback.
    #[test]
    fn an_animation_steps_by_velocity_then_completes_once() {
        let mut t = placed();
        let w = t.create(WidgetKind::Container);
        t.activate(w, true).unwrap();
        t.update_pass_begin(clock());
        t.update_pass_end();
        let cb = t.mint_callback();
        assert!(t.interpolate(w, 1.0, [100.0, 0.0, 0.0, 0.0], [-16.0; 4], true, Some(cb)));
        assert_eq!(t.update_list(), [w], "the interpolation takes an update reference");

        let run = |t: &mut WidgetTree, dt: f32| {
            t.update_pass_begin(Clock { frame_dt: dt, sim_dt: dt, paused: false });
            let mut calls = Vec::new();
            while let Some(c) = t.update_pass_next().unwrap() {
                calls.extend(c);
            }
            t.update_pass_end();
            calls
        };
        assert!(run(&mut t, 0.5).is_empty());
        let mid = t.get(w).unwrap().location[0];
        assert!((mid - 50.0).abs() < 1e-3, "halfway through, halfway there; got {mid}");
        assert_eq!(run(&mut t, 0.5), vec![WidgetCall::Complete(cb)], "the end step lands the rest and fires");
        assert_eq!(t.get(w).unwrap().location[0], 100.0, "the remaining delta lands exactly");
        assert!(t.update_list().is_empty(), "the reference is dropped");
        assert!(run(&mut t, 1.0).is_empty(), "and never again");
    }

    /// A widget put to sleep mid-tween leaves the update list, and a wake puts it back, so the tween finishes
    /// and its completion fires (`SetWidgetSleep`; the tutorial's info-line tween is the case in the port).
    #[test]
    fn a_woken_widget_resumes_its_interpolation_and_completes() {
        let mut t = placed();
        let w = t.create(WidgetKind::Container);
        t.activate(w, true).unwrap();
        t.update_pass_begin(clock());
        t.update_pass_end();
        let cb = t.mint_callback();
        assert!(t.interpolate(w, 1.0, [100.0, 0.0, 0.0, 0.0], [-16.0; 4], true, Some(cb)));
        let run = |t: &mut WidgetTree, dt: f32| {
            t.update_pass_begin(Clock { frame_dt: dt, sim_dt: dt, paused: false });
            let mut calls = Vec::new();
            while let Some(c) = t.update_pass_next().unwrap() {
                calls.extend(c);
            }
            t.update_pass_end();
            calls
        };
        assert!(run(&mut t, 0.25).is_empty());
        assert!(t.set_sleep(w, true));
        assert!(run(&mut t, 0.25).is_empty());
        assert!(t.update_list().is_empty(), "a sleeping widget is dropped from the update list");
        let stalled = t.get(w).unwrap().location[0];
        assert!(run(&mut t, 0.25).is_empty());
        assert_eq!(t.get(w).unwrap().location[0], stalled, "a sleeping widget does not tween");
        assert!(t.set_sleep(w, false));
        assert_eq!(t.update_list(), [w], "a wake links the widget back while it holds its reference");
        assert_eq!(run(&mut t, 1.0), vec![WidgetCall::Complete(cb)], "the remaining tween lands and fires");
        assert_eq!(t.get(w).unwrap().location[0], 100.0);
    }

    /// A negative colour target leaves its channel alone, and colour reaches the children by addition: a
    /// child that started elsewhere keeps its offset (`0x00627690`).
    #[test]
    fn a_negative_color_target_holds_a_channel_and_color_adds_down_the_tree() {
        let mut t = placed();
        let w = t.create(WidgetKind::Container);
        let child = t.create(WidgetKind::Container);
        t.add_child(w, child);
        t.get_mut(w).unwrap().color = [0.1, 0.2, 0.3, 0.4];
        t.get_mut(child).unwrap().color = [0.5, 0.5, 0.5, 0.5];
        t.activate(w, true).unwrap();
        t.update_pass_begin(clock());
        t.update_pass_end();
        t.interpolate(w, 0.0, [0.0; 4], [-16.0, -16.0, -16.0, 0.0], true, None);
        t.update_pass_begin(clock());
        while t.update_pass_next().unwrap().is_some() {}
        t.update_pass_end();
        assert_eq!(t.get(w).unwrap().color, [0.1, 0.2, 0.3, 0.0]);
        let a = t.get(child).unwrap().color[3];
        assert!((a - 0.1).abs() < 1e-6, "the child's alpha fell by the parent's delta, not to its target; got {a}");
    }

    /// `SetWidgetColor`: a negative channel is left, a given one is stored, and the array goes down the
    /// subtree when asked (`0x00627620`).
    #[test]
    fn set_color_skips_negative_channels_and_propagates() {
        let mut t = placed();
        let w = t.create(WidgetKind::Container);
        let child = t.create(WidgetKind::Container);
        t.add_child(w, child);
        t.set_color(w, [-1.0, -1.0, -1.0, 0.25], true).unwrap();
        assert_eq!(t.get(w).unwrap().color, [1.0, 1.0, 1.0, 0.25]);
        assert_eq!(t.get(child).unwrap().color, [1.0, 1.0, 1.0, 0.25]);
        t.set_color(w, [0.0, 0.5, -1.0, -1.0], false).unwrap();
        assert_eq!(t.get(w).unwrap().color, [0.0, 0.5, 1.0, 0.25]);
        assert_eq!(t.get(child).unwrap().color, [1.0, 1.0, 1.0, 0.25]);
    }

    /// A widget on the update list ticks on the simulation clock unless it ignores pause, which ticks on the
    /// frame clock; paused, only the ignoring ones tick (`0x006190CC..0x00619151`).
    #[test]
    fn the_update_clock_follows_pause() {
        let mut t = placed();
        let (a, b) = (t.create(WidgetKind::Container), t.create(WidgetKind::Container));
        t.get_mut(b).unwrap().ignores_pause = true;
        for w in [a, b] {
            t.activate(w, true).unwrap();
        }
        t.update_pass_begin(clock());
        t.update_pass_end();
        for w in [a, b] {
            assert!(t.set_update_callback(w, Some(7)));
        }
        let calls = |t: &mut WidgetTree, paused: bool| {
            t.update_pass_begin(Clock { frame_dt: 0.5, sim_dt: 0.25, paused });
            let mut out = Vec::new();
            while let Some(c) = t.update_pass_next().unwrap() {
                out.extend(c);
            }
            t.update_pass_end();
            out
        };
        assert_eq!(calls(&mut t, false), vec![WidgetCall::Update(7, 0.25), WidgetCall::Update(7, 0.5)]);
        assert_eq!(calls(&mut t, true), vec![WidgetCall::Update(7, 0.5)]);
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

    /// `0x620AE0`: points go before the first; a full route is moved back by the forward `rep movsd`, which repeats
    /// its first 8 points over 8..0xFE.
    #[test]
    fn a_full_route_moves_back_by_a_forward_copy() {
        let mut m = MinimapData::default();
        for i in 0..ROUTE_POINTS {
            m.add_route_point(i as f32 * 100.0, 0.0);
        }
        assert_eq!(m.route_start.get(), 0);
        assert_eq!(m.route_points()[0], [25500.0, 0.0], "the last added is first");
        m.add_route_point(-50.0, 0.0);
        assert_eq!(m.route_start.get(), 7);
        assert_eq!(m.route[7], [-50.0, 0.0]);
        for k in 8..0xFF {
            assert_eq!(m.route[k], m.route[8 + (k - 8) % 8], "point {k} repeats the first 8");
        }
        assert_eq!(m.route[0xFF], [0.0, 0.0], "point 0xFF is kept");
        m.add_route_point(-60.0, 0.0);
        assert_eq!(m.route_start.get(), 7, "a point within 30 of the first is not added");
    }

    /// `MinimapSetRange` `0x5B92C0`: 260 / range * 100, sent again at every call.
    #[test]
    fn a_minimap_range_scales_the_movie_and_is_sent_again() {
        let mut m = MinimapData::default();
        assert!(m.initialize_due);
        m.initialize_due = false;
        m.set_range(150.0);
        assert!(m.initialize_due && (m.scale - MinimapData::default().scale).abs() < 1e-3);
        m.set_range(400.0);
        assert_eq!((m.range, m.scale), (400.0, 65.0));
    }

    /// `MinimapCreate(x1 + r, y1 + r, r, ...)` for the HUD layout's Minimap (`mrxguibase.lua:1727`): the
    /// constructor `0x61F720` recentres and sets the radius, so the rect is the centre +- r.
    #[test]
    fn a_minimap_construct_lays_out_centre_plus_minus_radius() {
        let mut t = WidgetTree::new();
        t.set_viewports(table(1600, 900)).unwrap();
        let m = t.create(WidgetKind::Minimap);
        t.minimap_construct(m, 534.0, 386.0, 50.0, [-512.0, 512.0, -512.0, 512.0]).unwrap();
        assert_eq!(t.get(m).unwrap().location, [484.0, 336.0, 584.0, 436.0]);
        assert_eq!(t.get(m).unwrap().minimap.as_ref().unwrap().radius, 50.0);
        assert_eq!(t.get(m).unwrap().minimap.as_ref().unwrap().world, [-512.0, 512.0, -512.0, 512.0]);
    }

    /// `0x61FB60`: `(x, y)` is the centre, `h = width * 0.5`; `0x61FBD0(r)` keeps the centre.
    #[test]
    fn a_minimap_recentre_and_radius_keep_their_centres() {
        let mut t = WidgetTree::new();
        t.set_viewports(table(1600, 900)).unwrap();
        let m = t.create(WidgetKind::Minimap);
        t.minimap_construct(m, 100.0, 100.0, 20.0, [0.0; 4]).unwrap();
        t.minimap_recentre(m, 300.0, 200.0).unwrap();
        assert_eq!(t.get(m).unwrap().location, [280.0, 180.0, 320.0, 220.0]);
        t.minimap_set_radius(m, 10.0).unwrap();
        assert_eq!(t.get(m).unwrap().location, [290.0, 190.0, 310.0, 210.0]);
    }

    /// `0x61FA70`: the rect's centre becomes the widget's centre and `max(width, height) * 0.5` its radius.
    #[test]
    fn a_minimap_set_rect_takes_the_centre_and_the_longer_side() {
        let mut t = WidgetTree::new();
        t.set_viewports(table(1600, 900)).unwrap();
        let m = t.create(WidgetKind::Minimap);
        t.set_rect(m, [484.0, 336.0, 584.0, 416.0], true).unwrap();
        assert_eq!(t.get(m).unwrap().location, [484.0, 326.0, 584.0, 426.0]);
        assert_eq!(t.get(m).unwrap().minimap.as_ref().unwrap().radius, 50.0);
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
        t.set_anchoring(movie, Some(1), Some(2)).unwrap();
        let rect = t.get(movie).unwrap().corrected_location;
        for (got, want) in rect.iter().zip([856.25, 0.0, 1600.0, 900.0]) {
            assert!((got - want).abs() < 0.01, "{rect:?}");
        }
    }

    /// `0x00622940`: a Text widget fitted to a 1600x900 viewport takes 1.875 (`0x3FF00001`, `[slot+0x34]` of the new-game
    /// capture) as its second scale; its own scale, which the measures read, is untouched.
    #[test]
    fn a_text_widget_takes_the_viewports_line_scale() {
        let mut t = WidgetTree::new();
        t.set_viewports(table(1600, 900)).unwrap();
        let w = t.create(WidgetKind::Text);
        t.set_rect(w, [512.0, 57.0, 547.0, 74.0], true).unwrap();
        t.correct_for_resolution(w).unwrap();
        let text = t.get(w).unwrap().text.as_ref().unwrap();
        assert_eq!((text.scale, text.screen_scale.to_bits()), (1.0, 0x3FF0_0001));
    }

    fn table(w: i32, h: i32) -> ViewportTable {
        ViewportTable { slots: vec![ViewportSlot { left: 0, top: 0, right: w, bottom: h }], primary: 0, aspect: 1.0, layout: 0 }
    }

    /// A display-size change after the first table does what `0x00609F78` does and no more: one
    /// [`ScreenEvent`] with the six fields, the stored size replaced, and no widget's rect touched. The
    /// same size queues nothing.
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
        let mut bad = table(1280, 720);
        bad.primary = 4;
        assert_eq!(t.set_viewports(bad), Err(WidgetError::PrimaryViewportMissing { primary: 4, slots: 1 }));
    }

    /// `0x00609F52` and `0x00609922`: a change of the viewport count queues one empty bag and runs `+0x5C`
    /// on every widget of the draw list; so does a change of the view's `+0x2BC4` value; the same table
    /// again does neither. The state block starts at zero, so the first look at a table with one slot is a
    /// count change.
    #[test]
    fn a_count_or_layout_change_recomputes_the_draw_list() {
        let mut t = placed();
        assert_eq!(t.take_viewport_count_bags(), 1);
        let w = t.create(WidgetKind::Image);
        t.get_mut(w).unwrap().location = [0.0, 0.0, 640.0, 480.0];
        t.activate(w, true).unwrap();
        t.update_pass_end();
        assert_eq!(t.active_list(), &[w]);
        t.get_mut(w).unwrap().corrected_location = [0.0; 4];
        t.set_viewports(table(1600, 900)).unwrap();
        assert_eq!(t.take_viewport_count_bags(), 0);
        assert_eq!(t.get(w).unwrap().corrected_location, [0.0; 4], "an equal table recomputes nothing");
        let mut two = table(1600, 900);
        two.slots.push(two.slots[0]);
        t.set_viewports(two.clone()).unwrap();
        assert_eq!(t.take_viewport_count_bags(), 1);
        near(t.get(w).unwrap().corrected_location, [0.0, 0.0, 1200.0, 900.0]);
        t.get_mut(w).unwrap().corrected_location = [0.0; 4];
        two.layout = 1;
        t.set_viewports(two.clone()).unwrap();
        assert_eq!(t.take_viewport_count_bags(), 0, "a layout change queues no bag");
        near(t.get(w).unwrap().corrected_location, [0.0, 0.0, 1200.0, 900.0]);
        t.get_mut(w).unwrap().corrected_location = [0.0; 4];
        t.set_viewports(two).unwrap();
        assert_eq!(t.get(w).unwrap().corrected_location, [0.0; 4]);
    }

    /// `0x00628460` by hand: the parent goes from (0, 0, 100, 100) to (0, 0, 200, 300), so x scales by 2 and
    /// y by 3. A child at (10, 10, 50, 50) is 80 by 120 afterwards. Left/top keeps its distance from the
    /// parent's corner scaled: (20, 30, 100, 150). Right/bottom keeps it from 640 / 480: the far edges are
    /// 640 - ((590 - 540) * 2 + 440) = 100 and 480 - ((430 - 380) * 3 + 180) = 150, the same rect. Centre
    /// puts the horizontal centre at (30 - 50) * 2 + 100 = 60 and the vertical one at the new parent's 150.
    /// A grandchild follows the child's old and new rects.
    #[test]
    fn a_new_rescale_child_follows_its_parents_change() {
        let mut t = placed();
        let (p, c, g) = (t.create(WidgetKind::Container), t.create(WidgetKind::Container), t.create(WidgetKind::Container));
        t.add_child(p, c);
        t.add_child(c, g);
        t.get_mut(c).unwrap().location = [10.0, 10.0, 50.0, 50.0];
        t.get_mut(g).unwrap().location = [20.0, 20.0, 30.0, 30.0];
        t.rescale_relative(c, [0.0, 0.0, 100.0, 100.0], [0.0, 0.0, 200.0, 300.0]).unwrap();
        assert_eq!(t.get(c).unwrap().location, [20.0, 30.0, 100.0, 150.0]);
        // The grandchild goes from the child's old rect (10, 10, 50, 50) to (20, 30, 100, 150): x scale 2,
        // y scale 3; its 10 by 10 becomes 20 by 30 at ((20 - 10) * 2 + 20, (20 - 10) * 3 + 30).
        assert_eq!(t.get(g).unwrap().location, [40.0, 60.0, 60.0, 90.0]);
        t.get_mut(c).unwrap().location = [10.0, 10.0, 50.0, 50.0];
        t.get_mut(c).unwrap().h_anchor = 1;
        t.get_mut(c).unwrap().v_anchor = 4;
        t.rescale_relative(c, [0.0, 0.0, 100.0, 100.0], [0.0, 0.0, 200.0, 300.0]).unwrap();
        assert_eq!(t.get(c).unwrap().location, [20.0, 30.0, 100.0, 150.0]);
        t.get_mut(c).unwrap().location = [10.0, 10.0, 50.0, 50.0];
        t.get_mut(c).unwrap().h_anchor = 2;
        t.get_mut(c).unwrap().v_anchor = 2;
        t.rescale_relative(c, [0.0, 0.0, 100.0, 100.0], [0.0, 0.0, 200.0, 300.0]).unwrap();
        // Horizontal: the centre 30 sits (30 - 50) * 2 + 100 = 60 in the new parent, 80 wide: (20, 100).
        // Vertical: centred on the new parent's 150, 120 high: (90, 210).
        assert_eq!(t.get(c).unwrap().location, [20.0, 90.0, 100.0, 210.0]);
    }

    /// An anchor outside the handled range leaves its two stack slots unwritten in `0x00628460`; the port
    /// uses 0 (catalog #24), and the other axis is computed as usual.
    #[test]
    fn an_anchor_outside_the_range_leaves_zero_slots() {
        let mut t = placed();
        let (p, c) = (t.create(WidgetKind::Container), t.create(WidgetKind::Container));
        t.add_child(p, c);
        t.get_mut(c).unwrap().location = [10.0, 10.0, 50.0, 50.0];
        t.get_mut(c).unwrap().h_anchor = 9;
        t.get_mut(c).unwrap().v_anchor = 3;
        t.rescale_relative(c, [0.0, 0.0, 100.0, 100.0], [0.0, 0.0, 200.0, 300.0]).unwrap();
        assert_eq!(t.get(c).unwrap().location, [0.0, 30.0, 0.0, 150.0]);
        t.get_mut(c).unwrap().location = [10.0, 10.0, 50.0, 50.0];
        t.get_mut(c).unwrap().h_anchor = 0;
        t.get_mut(c).unwrap().v_anchor = 9;
        t.rescale_relative(c, [0.0, 0.0, 100.0, 100.0], [0.0, 0.0, 200.0, 300.0]).unwrap();
        assert_eq!(t.get(c).unwrap().location, [20.0, 0.0, 100.0, 0.0]);
    }

    #[test]
    #[should_panic(expected = "retail-defect catalog #2")]
    fn an_id_equal_to_the_capacity_stops_the_port() {
        let t = placed();
        let _ = t.get(0x80);
    }

    /// `0x00627C00`: the `+0xD1` flag goes down the whole child subtree and nothing is recomputed.
    #[test]
    fn use_new_rescale_goes_down_the_subtree() {
        let mut t = placed();
        let (a, b, c, other) = (t.create(WidgetKind::Container), t.create(WidgetKind::Container), t.create(WidgetKind::Image), t.create(WidgetKind::Image));
        t.add_child(a, b);
        t.add_child(b, c);
        t.set_use_new_rescale(a, true);
        assert!([a, b, c].iter().all(|h| t.get(*h).unwrap().use_new_rescale));
        assert!(!t.get(other).unwrap().use_new_rescale);
        t.set_use_new_rescale(b, false);
        assert!(t.get(a).unwrap().use_new_rescale && !t.get(b).unwrap().use_new_rescale && !t.get(c).unwrap().use_new_rescale);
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
        assert_eq!((t.get(w).unwrap().h_anchor, t.get(w).unwrap().v_anchor), (1, 3));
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

/// Lane w1_59_ui: the exe's own machine code (pc-v10) for this file's private items, run on the vectors
/// `mercs2_probe fn-vectors` wrote from `tests/fn_vectors/<va>.yaml`. The public items are in
/// `tests/fnv_w1_59_ui.rs`.
#[cfg(test)]
mod fn_vectors {
    use super::{WidgetKind, WidgetTree};
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The little-endian word at byte `off` of a captured buffer.
    fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The four colour channels `+0x50..+0x5C` of a widget object, as the exe's bytes hold them.
    fn colour_words(b: &[u8]) -> [u32; 4] {
        [word(b, 0x50), word(b, 0x54), word(b, 0x58), word(b, 0x5C)]
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    fn is_signalling(bits: u32) -> bool {
        (bits & 0x7F80_0000) == 0x7F80_0000 && (bits & 0x007F_FFFF) != 0 && (bits & 0x0040_0000) == 0
    }

    /// The signalling-NaN rule (main, 2026-12-21): the harness keeps a signalling NaN's bits through `fld`, and a
    /// real x87 quiets it at the load (Intel's manual, INFERRED here; the port follows the processor). On a row
    /// with a signalling-NaN input, both sides get the top mantissa bit set on their NaN outputs before comparing.
    fn quieten(bits: u32) -> u32 {
        if f32::from_bits(bits).is_nan() {
            bits | 0x0040_0000
        } else {
            bits
        }
    }

    /// One output word against the port's, bit for bit; on a signalling-NaN row, NaN outputs are quietened first.
    fn same_bits(snan_row: bool, exe: u32, port: u32) -> bool {
        if snan_row {
            quieten(exe) == quieten(port)
        } else {
            exe == port
        }
    }

    /// The children the exe's list reaches: `child1`, `child2`, `child3` in input order (inputs 6, 7, 8), stopped
    /// at the first NULL input, as the list's null item stops the exe's loop.
    fn reached_children(c: &Case) -> Vec<usize> {
        [6usize, 7, 8].into_iter().take_while(|&i| !c.inputs[i].is_empty()).collect()
    }

    /// Every byte of `output` outside `written` is the byte the object held on entry: the exe's function writes
    /// nothing else (read from its instructions), so a captured byte that differs is not what the exe produced.
    fn assert_untouched(case: u32, what: &str, input: &[u8], output: &[u8], written: std::ops::Range<usize>) {
        assert_eq!(input.len(), output.len(), "case {case} {what}: the object's size");
        for (i, (a, b)) in input.iter().zip(output).enumerate() {
            if !written.contains(&i) {
                assert_eq!(a, b, "case {case} {what}: byte {i:#x} outside the written range");
            }
        }
    }

    /// `0x00627690`, the Add-colour core (`WidgetTree::add_color`, vtable `+0x50`): adds the delta to the widget's
    /// colour and to each reached child's, with no clamp, through the same delta pointer.
    #[test]
    fn fn_00627690_add_color() {
        let text = include_str!("../tests/fn_vectors/00627690.vec");
        let v = load(text, "0x00627690");
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        assert_eq!(ok.len(), v.cases.len(), "every row of the vectors returns");
        assert_eq!(ok.len(), 20, "five deltas on each of four list structures");
        for c in ok {
            let delta_words: Vec<u32> = (0..4).map(|k| word(&c.inputs[1], 4 * k)).collect();
            let snan_row = delta_words.iter().any(|&w| is_signalling(w));
            let delta = [0, 1, 2, 3].map(|k| f32::from_bits(delta_words[k]));
            let kids = reached_children(c);
            let mut tree = WidgetTree::new();
            let parent = tree.create(WidgetKind::Container);
            let handles: Vec<u64> = kids.iter().map(|_| tree.create(WidgetKind::Container)).collect();
            for &h in &handles {
                tree.add_child(parent, h);
            }
            let start = |b: &[u8]| colour_words(b).map(f32::from_bits);
            tree.get_mut(parent).expect("parent").color = start(&c.inputs[0]);
            for (&i, &h) in kids.iter().zip(&handles) {
                tree.get_mut(h).expect("child").color = start(&c.inputs[i]);
            }
            tree.add_color(parent, delta);
            assert_untouched(c.index, "parent", &c.inputs[0], &c.outputs[0], 0x50..0x60);
            for (n, &i) in kids.iter().enumerate() {
                assert_untouched(c.index, "child", &c.inputs[i], &c.outputs[1 + n], 0x50..0x60);
            }
            let exe_parent = colour_words(&c.outputs[0]);
            let port_parent = tree.get(parent).expect("parent").color;
            for ch in 0..4 {
                assert!(
                    same_bits(snan_row, exe_parent[ch], port_parent[ch].to_bits()),
                    "case {} parent channel {ch}: exe {:#010x} port {:#010x}",
                    c.index,
                    exe_parent[ch],
                    port_parent[ch].to_bits()
                );
            }
            for (n, &h) in handles.iter().enumerate() {
                let exe_kid = colour_words(&c.outputs[1 + n]);
                let port_kid = tree.get(h).expect("child").color;
                for ch in 0..4 {
                    assert!(
                        same_bits(snan_row, exe_kid[ch], port_kid[ch].to_bits()),
                        "case {} child {} channel {ch}: exe {:#010x} port {:#010x}",
                        c.index,
                        n + 1,
                        exe_kid[ch],
                        port_kid[ch].to_bits()
                    );
                }
            }
        }
    }
}
