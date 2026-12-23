//! Engine-level data-driven input: a reusable action/binding layer configured by an ini, covering
//! keyboard, mouse AND gamepad. The mapping is generic infrastructure (not game logic) — the game just
//! points it at a config file and queries [`Action`]s (or the analog [`Input::move_vec`]/
//! [`Input::look_delta`]); it never names raw keys or buttons.
//!
//! Bindings are read from the retail `Mercs2.ini` format:
//!  - `[Actions1]` + `[Actions2]` — primary + alternate keyboard/mouse binds.
//!  - `[Mouse]` — Sensitivity + InvertY.
//!  - `[Controller (XBOX 360 For Windows)]` — gamepad binds. Its `Button N` indices are the standard
//!    DirectInput enumeration of an Xbox pad (1=A,2=B,3=X,4=Y,5=LB,6=RB,7=Back,8=Start,9=L3,10=R3),
//!    which is exactly the layout `gilrs` normalises every controller to via SDL_GameControllerDB — so
//!    honouring this section works for any pad on Linux/SteamOS/Windows. `Left/Right Stick - Dir` →
//!    stick axes; `DPAD Dir` → d-pad; `Other Left Stick - L/R` → the triggers.
//!
//! Gamepad backend: [`gilrs`] (pure Rust; Linux evdev / Windows XInput+DInput; works on the Steam Deck).

use std::collections::{HashMap, HashSet};
use winit::keyboard::KeyCode;

/// Every player action the game can query (the full retail Mercs2 action set). Movement/look are also
/// available as analog via [`Input::move_vec`]/[`Input::look_delta`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Action {
    Forward,
    Backward,
    MoveLeft,
    MoveRight,
    PrimaryAttack,
    PrimarySwitch,
    Reload,
    SecondaryAttack,
    SecondarySwitch,
    MeleeAttack,
    Use,
    Jump,
    Crouch,
    Binoculars,
    Pda,
    LookUp,
    LookDown,
    LookLeft,
    LookRight,
    SelectUp,
    SelectDown,
    SelectRight,
    Walk,
    Sprint,
    Start,
    /// The menu actions 25..34, which the keyboard writes instead of the ini ones while a menu reads the pad
    /// (`0x4FA768`): fixed binds ([`MENU_KEYS`]), no ini key.
    MenuUp,
    MenuDown,
    MenuLeft,
    MenuRight,
    MenuAccept,
    MenuBack,
    MenuPda,
    MenuPageUp,
    MenuPageDown,
    MenuTab,
}

/// The menu actions 25..34 in order, each with its two keyboard binds as the engine holds them (`0x14A3700 + 8k`,
/// read in the mid-mission capture: no ini section names them) and the pad byte it writes (table T, `0xB9BCB0 + 4k`).
pub const MENU_KEYS: [(Action, [u16; 2], u8); 10] = [
    (Action::MenuUp, [0xC8, 0], 11),
    (Action::MenuDown, [0xD0, 0], 12),
    (Action::MenuLeft, [0xCB, 0], 9),
    (Action::MenuRight, [0xCD, 0], 10),
    (Action::MenuAccept, [crate::keys::ENTER, crate::keys::SPACE], 6),
    (Action::MenuBack, [crate::keys::ESCAPE, 0x101], 8),
    (Action::MenuPda, [0x32, 0], 24),
    (Action::MenuPageUp, [crate::keys::MWUP, 0xC9], 15),
    (Action::MenuPageDown, [crate::keys::MWDOWN, 0xD1], 16),
    (Action::MenuTab, [0x0F, 0], 20),
];

impl Action {
    /// The ini key name in `[Actions*]` / `[Controller …]`.
    fn ini_name(self) -> &'static str {
        match self {
            Action::Forward => "Forward",
            Action::Backward => "Backward",
            Action::MoveLeft => "MoveLeft",
            Action::MoveRight => "MoveRight",
            Action::PrimaryAttack => "PrimaryAttack",
            Action::PrimarySwitch => "PrimarySwitch",
            Action::Reload => "Reload",
            Action::SecondaryAttack => "SecondaryAttack",
            Action::SecondarySwitch => "SecondarySwitch",
            Action::MeleeAttack => "MeleeAttack",
            Action::Use => "Use",
            Action::Jump => "Jump",
            Action::Crouch => "Crouch",
            Action::Binoculars => "Binoculars",
            Action::Pda => "PDA",
            Action::LookUp => "LookUp",
            Action::LookDown => "LookDown",
            Action::LookLeft => "LookLeft",
            Action::LookRight => "LookRight",
            Action::SelectUp => "Up",
            Action::SelectDown => "Down",
            Action::SelectRight => "Right",
            Action::Walk => "Walk",
            Action::Sprint => "Sprint",
            Action::Start => "Start",
            Action::MenuUp => "MenuUp",
            Action::MenuDown => "MenuDown",
            Action::MenuLeft => "MenuLeft",
            Action::MenuRight => "MenuRight",
            Action::MenuAccept => "MenuAccept",
            Action::MenuBack => "MenuBack",
            Action::MenuPda => "MenuPda",
            Action::MenuPageUp => "MenuPageUp",
            Action::MenuPageDown => "MenuPageDown",
            Action::MenuTab => "MenuTab",
        }
    }
    /// The action the ini calls `name`, or a menu action by its name here.
    pub fn named(name: &str) -> Option<Action> {
        Action::ALL.into_iter().chain(MENU_KEYS.map(|(a, _, _)| a)).find(|a| a.ini_name() == name)
    }

    const ALL: [Action; 25] = [
        Action::Forward, Action::Backward, Action::MoveLeft, Action::MoveRight, Action::PrimaryAttack,
        Action::PrimarySwitch, Action::Reload, Action::SecondaryAttack, Action::SecondarySwitch,
        Action::MeleeAttack, Action::Use, Action::Jump, Action::Crouch, Action::Binoculars, Action::Pda,
        Action::LookUp, Action::LookDown, Action::LookLeft, Action::LookRight, Action::SelectUp,
        Action::SelectDown, Action::SelectRight, Action::Walk, Action::Sprint, Action::Start,
    ];
}

/// A keyboard/mouse binding: a [`crate::keys`] id.
#[derive(Clone, Copy, PartialEq)]
struct Bind(u16);

/// A gamepad binding (a button, or a stick axis past a threshold in one direction).
#[derive(Clone, Copy, PartialEq)]
enum GpBind {
    Button(gilrs::Button),
    AxisPos(gilrs::Axis),
    AxisNeg(gilrs::Axis),
}

/// Parsed `Mercs2.ini` bindings + mouse tuning.
pub struct Bindings {
    keys: HashMap<Action, Vec<Bind>>,
    pads: HashMap<Action, Vec<GpBind>>,
    pub invert_y: bool,
    /// Radians of look per pixel of mouse motion (from `[Mouse] Sensitivity`, 1–20).
    pub mouse_rad_per_px: f32,
    /// `[Mouse] Sensitivity` (1–20) × 0.02: the mouse device's `+0x14`, the input record's `pad+0x54`
    /// (`FUN_004FD740`).
    pub mouse_scale: f32,
    /// `[Joystick] Invert`: the look ring's drain negates the stick's pitch record (`0x70F3EE`).
    pub joy_invert: bool,
    /// `[Joystick] Sensitivity` (1–20) × 0.05 + 0.5: the pad record's `+0x33C` (`FUN_0082A960`), which
    /// `FUN_00829130` multiplies each stick direction by.
    pub joy_scale: f32,
}

impl Default for Bindings {
    /// Retail defaults (used if `Mercs2.ini` is missing/unreadable): the stock KB/mouse map + a standard
    /// Xbox gamepad layout.
    fn default() -> Self {
        let mut keys: HashMap<Action, Vec<Bind>> = HashMap::new();
        let mut k = |a: Action, s: &str| {
            if let Some(b) = parse_bind(s) {
                keys.entry(a).or_default().push(b);
            }
        };
        k(Action::Forward, "W");
        k(Action::Backward, "S");
        k(Action::MoveLeft, "A");
        k(Action::MoveRight, "D");
        k(Action::PrimaryAttack, "MOUSE1");
        k(Action::SecondaryAttack, "MOUSE2");
        k(Action::Reload, "R");
        k(Action::MeleeAttack, "F");
        k(Action::Use, "E");
        k(Action::Jump, "SPACE");
        k(Action::Crouch, "C");
        k(Action::Sprint, "LSHIFT");
        k(Action::Walk, "LCTRL");
        k(Action::LookUp, "I");
        k(Action::LookDown, "K");
        k(Action::LookLeft, "J");
        k(Action::LookRight, "L");
        // The exe's layout row 24 (`0x00B9BB98`, DIK 0x01): Start is Escape.
        k(Action::Start, "ESCAPE");
        Bindings {
            keys,
            pads: default_pad_map(),
            invert_y: false,
            mouse_rad_per_px: sensitivity_to_rad(crate::controls::MouseRecord::default().step as f32),
            mouse_scale: crate::controls::MouseRecord::default().scale(),
            joy_invert: false,
            joy_scale: crate::controls::joy_scale(10),
        }
    }
}

impl Bindings {
    /// The section of the pad retail's own install writes for an Xbox 360 pad, which boots without a
    /// pad attached read.
    pub const XBOX_360_SECTION: &'static str = "Controller (XBOX 360 For Windows)";

    /// Load from a `Mercs2.ini` path, the pad's binds from section `pad` (a pad's name); falls back to
    /// [`Bindings::default`] on any problem.
    pub fn load(path: &std::path::Path, pad: &str) -> Bindings {
        let Ok(text) = std::fs::read_to_string(path) else {
            eprintln!("[input] Mercs2.ini not found at {} — using retail defaults", path.display());
            return Bindings::default();
        };
        let mut keys: HashMap<Action, Vec<Bind>> = HashMap::new();
        for sect in ["Actions1", "Actions2"] {
            for a in Action::ALL {
                if let Some(b) = crate::ini::find(&text, sect, a.ini_name()).and_then(parse_bind) {
                    keys.entry(a).or_default().push(b);
                }
            }
        }
        // Gamepad: honour the pad's section (DInput indices == gilrs' normalised Xbox layout); else
        // fall back to the standard layout so a pad always works.
        let mut pads: HashMap<Action, Vec<GpBind>> = HashMap::new();
        for a in Action::ALL {
            if let Some(b) = crate::ini::find(&text, pad, a.ini_name()).and_then(parse_gp_bind) {
                pads.entry(a).or_default().push(b);
            }
        }
        if pads.is_empty() {
            pads = default_pad_map();
        }
        // `FUN_004FD740`: `InvertY` default 0; `Sensitivity` default 10, kept in 1..20. `[Joystick] Invert`
        // (`FUN_00753280`): default 0. Each is `GetPrivateProfileIntA`'s dword.
        let int = |section: &str, key: &str, default: i64| crate::ini::find(&text, section, key).map_or(default, crate::ini::profile_int);
        let mouse = crate::controls::MouseRecord::from_ini(&text);
        let (invert_y, sens) = (mouse.invert_y, mouse.step as f32);
        let joy_invert = int("Joystick", "Invert", 0) != 0;
        if keys.is_empty() {
            eprintln!("[input] Mercs2.ini had no [Actions*] binds — using retail defaults");
            return Bindings::default();
        }
        // A missing Start key takes the exe's layout bind, Escape (`0x00B9BB98` row 24, DIK 0x01). The joystick
        // reader defaults an unnamed key to the layout (`controls_doc_additions.md:37`); that the keyboard reader
        // does the same is INFERRED from the shared layout table.
        keys.entry(Action::Start).or_insert_with(|| vec![Bind(crate::keys::ESCAPE)]);
        println!(
            "[input] Mercs2.ini loaded: {} kb/mouse actions, {} gamepad actions, sensitivity {sens}, invertY {invert_y}, joystick invert {joy_invert}",
            keys.len(), pads.len()
        );
        Bindings {
            keys,
            pads,
            invert_y,
            mouse_rad_per_px: sensitivity_to_rad(sens),
            mouse_scale: mouse.scale(),
            joy_invert,
            joy_scale: crate::controls::joy_scale(int("Joystick", "Sensitivity", 10).clamp(1, 20) as i32),
        }
    }
}

/// Standard Xbox gamepad layout (fallback when the ini has no controller section). Left stick = move,
/// right stick = look, plus a sensible full-action button map.
fn default_pad_map() -> HashMap<Action, Vec<GpBind>> {
    use gilrs::{Axis, Button};
    let mut m: HashMap<Action, Vec<GpBind>> = HashMap::new();
    let mut p = |a: Action, b: GpBind| m.entry(a).or_default().push(b);
    p(Action::Forward, GpBind::AxisPos(Axis::LeftStickY));
    p(Action::Backward, GpBind::AxisNeg(Axis::LeftStickY));
    p(Action::MoveRight, GpBind::AxisPos(Axis::LeftStickX));
    p(Action::MoveLeft, GpBind::AxisNeg(Axis::LeftStickX));
    p(Action::LookUp, GpBind::AxisPos(Axis::RightStickY));
    p(Action::LookDown, GpBind::AxisNeg(Axis::RightStickY));
    p(Action::LookRight, GpBind::AxisPos(Axis::RightStickX));
    p(Action::LookLeft, GpBind::AxisNeg(Axis::RightStickX));
    p(Action::PrimaryAttack, GpBind::Button(Button::RightTrigger2));
    p(Action::SecondaryAttack, GpBind::Button(Button::LeftTrigger2));
    p(Action::PrimarySwitch, GpBind::Button(Button::RightTrigger));
    p(Action::SecondarySwitch, GpBind::Button(Button::LeftTrigger));
    p(Action::Jump, GpBind::Button(Button::South));
    p(Action::MeleeAttack, GpBind::Button(Button::East));
    p(Action::Reload, GpBind::Button(Button::West));
    p(Action::Use, GpBind::Button(Button::North));
    p(Action::Sprint, GpBind::Button(Button::LeftThumb));
    p(Action::Binoculars, GpBind::Button(Button::RightThumb));
    p(Action::Pda, GpBind::Button(Button::Select));
    p(Action::Start, GpBind::Button(Button::Start));
    p(Action::SelectUp, GpBind::Button(Button::DPadUp));
    p(Action::SelectDown, GpBind::Button(Button::DPadDown));
    p(Action::SelectRight, GpBind::Button(Button::DPadRight));
    p(Action::Crouch, GpBind::Button(Button::DPadLeft));
    m
}

/// Live gamepad state via gilrs. Owns the gilrs context; poll [`Gamepad::update`] once per frame.
pub struct Gamepad {
    gilrs: Option<gilrs::Gilrs>,
    active: Option<gilrs::GamepadId>,
}

impl Default for Gamepad {
    fn default() -> Self {
        Self::new()
    }
}

impl Gamepad {
    pub fn new() -> Self {
        match gilrs::Gilrs::new() {
            Ok(g) => {
                let active = g.gamepads().next().map(|(id, _)| id);
                if active.is_some() {
                    println!("[input] gamepad detected");
                }
                Gamepad { gilrs: Some(g), active }
            }
            Err(e) => {
                eprintln!("[input] gamepad backend unavailable: {e:?}");
                Gamepad { gilrs: None, active: None }
            }
        }
    }

    /// A gamepad that is never read: every button is up and every axis at rest, whatever is plugged in. An offscreen
    /// run ([`crate::app::GameConfig::offscreen`]) takes this one: its input comes from the rig driving it, and a
    /// controller that happens to be connected to the machine must not steer a test (a pad left on Bluetooth walked
    /// the hero out of a boat in scene plays on 2026-12-22).
    pub fn none() -> Self {
        Gamepad { gilrs: None, active: None }
    }

    /// Pump gilrs events (connect/disconnect) and keep an active pad selected. Call once per frame.
    pub fn update(&mut self) {
        let Some(g) = self.gilrs.as_mut() else { return };
        let mut active = self.active;
        while let Some(ev) = g.next_event() {
            match ev.event {
                gilrs::EventType::Connected => active = Some(ev.id),
                gilrs::EventType::Disconnected if active == Some(ev.id) => active = None,
                _ => {}
            }
        }
        if active.is_none() {
            active = g.gamepads().next().map(|(id, _)| id);
        }
        self.active = active;
    }

    pub fn connected(&self) -> bool {
        self.active.is_some()
    }

    /// The pads connected, in the backend's order: each named as the OS names it.
    pub fn pads(&self) -> Vec<crate::controls::Pad> {
        let Some(g) = self.gilrs.as_ref() else { return Vec::new() };
        g.gamepads()
            .map(|(_, pad)| crate::controls::Pad {
                name: pad.os_name().to_string(),
                vendor: pad.vendor_id().unwrap_or(0),
                product: pad.product_id().unwrap_or(0),
            })
            .collect()
    }

    /// The first pad's inputs held, as retail's joystick vocabulary indices (`crate::controls::PAD_NAMES`),
    /// listed as `FUN_0082A2A0` reads an XInput pad: the sticks, then the buttons and triggers, at most 6.
    /// A stick counts past its dead zone (40 of 255, `+0x344`); a trigger above 16.
    pub fn retail_inputs(&self) -> Vec<u8> {
        use gilrs::{Axis, Button};
        const MOST: usize = 6;
        let Some((_, pad)) = self.gilrs.as_ref().and_then(|g| g.gamepads().next()) else { return Vec::new() };
        // The XInput thumb value, its magnitude's high byte, through the dead zone's rescale.
        let past = |value: f32, negative: bool| -> bool { crate::vehicle::controls::stick_byte(thumb_byte(value, negative)) != 0 };
        let trigger = |b: Button| pad.button_data(b).is_some_and(|d| (d.value() * 255.0) as u8 > 0x10);
        let mut out = Vec::new();
        for (axis, low, high) in [(Axis::LeftStickX, 0, 1), (Axis::LeftStickY, 2, 3), (Axis::RightStickX, 4, 5), (Axis::RightStickY, 6, 7)] {
            let v = pad.value(axis);
            if past(v, true) {
                out.push(low);
            }
            if past(v, false) {
                out.push(high);
            }
        }
        let held = [
            (Button::North, 0x17),
            (Button::South, 0x14),
            (Button::West, 0x16),
            (Button::East, 0x15),
            (Button::LeftTrigger2, crate::controls::PAD_LEFT_TRIGGER),
            (Button::LeftTrigger, 0x18),
            (Button::LeftThumb, 0x1C),
            (Button::RightTrigger2, crate::controls::PAD_RIGHT_TRIGGER),
            (Button::RightTrigger, 0x19),
            (Button::RightThumb, 0x1D),
            (Button::Start, 0x1B),
            (Button::Select, 0x1A),
            (Button::DPadUp, 0x13),
            (Button::DPadRight, 0x11),
            (Button::DPadDown, 0x12),
            (Button::DPadLeft, 0x10),
        ];
        for (button, input) in held {
            let down = match button {
                Button::LeftTrigger2 | Button::RightTrigger2 => trigger(button),
                _ => pad.is_pressed(button),
            };
            if down {
                out.push(input);
            }
        }
        out.truncate(MOST);
        out
    }

    /// The active pad's input bound by `bind` as a pad byte, as `FUN_00829130` writes it: a stick
    /// direction's magnitude through the rescaled dead zone, a button 0 or 255, a trigger its value
    /// above `0x10`.
    fn pad_byte(&self, bind: &GpBind, joy_scale: f32) -> u8 {
        let Some(pad) = self.gilrs.as_ref().zip(self.active).map(|(g, id)| g.gamepad(id)) else { return 0 };
        match bind {
            GpBind::AxisPos(a) => crate::vehicle::controls::stick_byte_scaled(thumb_byte(pad.value(*a), false), joy_scale),
            GpBind::AxisNeg(a) => crate::vehicle::controls::stick_byte_scaled(thumb_byte(pad.value(*a), true), joy_scale),
            GpBind::Button(b @ (gilrs::Button::LeftTrigger2 | gilrs::Button::RightTrigger2)) => {
                let v = pad.button_data(*b).map_or(0, |d| (d.value() * 255.0) as u8);
                if v > 0x10 {
                    v
                } else {
                    0
                }
            }
            GpBind::Button(b) => {
                if pad.is_pressed(*b) {
                    0xFF
                } else {
                    0
                }
            }
        }
    }

    fn pressed(&self, b: gilrs::Button) -> bool {
        match (self.gilrs.as_ref(), self.active) {
            (Some(g), Some(id)) => g.gamepad(id).is_pressed(b),
            _ => false,
        }
    }

    /// Deadzoned axis value in [-1,1].
    fn axis(&self, a: gilrs::Axis) -> f32 {
        let v = match (self.gilrs.as_ref(), self.active) {
            (Some(g), Some(id)) => g.gamepad(id).value(a),
            _ => 0.0,
        };
        if v.abs() < 0.15 {
            0.0
        } else {
            v
        }
    }
}

/// Live input snapshot: the held keyboard keys + mouse buttons + gamepad this frame. Game code queries
/// actions through this and never names raw keys/buttons.
pub struct Input<'a> {
    pub bindings: &'a Bindings,
    pub keys: &'a HashSet<KeyCode>,
    pub mouse: &'a HashSet<winit::event::MouseButton>,
    pub gamepad: &'a Gamepad,
    /// Actions a diagnostic run holds (`mercs2_game`'s `--hold`), read as if a bound key were down.
    pub scripted: &'a [Action],
}

impl Input<'_> {
    /// Keyboard/mouse only (no gamepad) — for digital movement / keyboard look so analog sticks aren't
    /// double-counted.
    pub fn kb_held(&self, a: Action) -> bool {
        let down = |id: u16| {
            id != crate::keys::NULL
                && (self.keys.iter().any(|&k| crate::keys::of_key(k) == Some(id)) || self.mouse.iter().any(|&m| crate::keys::of_mouse(m) == Some(id)))
        };
        if let Some((_, binds, _)) = MENU_KEYS.iter().find(|(m, _, _)| *m == a) {
            return self.scripted.contains(&a) || binds.iter().any(|&id| down(id));
        }
        self.scripted.contains(&a) || self.bindings.keys.get(&a).is_some_and(|bs| bs.iter().any(|&Bind(id)| down(id)))
    }

    fn gp_held(&self, a: Action) -> bool {
        self.bindings.pads.get(&a).is_some_and(|bs| {
            bs.iter().any(|b| match b {
                GpBind::Button(btn) => self.gamepad.pressed(*btn),
                GpBind::AxisPos(ax) => self.gamepad.axis(*ax) > 0.5,
                GpBind::AxisNeg(ax) => self.gamepad.axis(*ax) < -0.5,
            })
        })
    }

    /// Is the action active on any device this frame?
    pub fn held(&self, a: Action) -> bool {
        self.kb_held(a) || self.gp_held(a)
    }

    /// Planar move intent: `.0` = strafe (−left … +right), `.1` = forward (−back … +forward), in a unit
    /// disk. Combines digital WASD (±1) with the analog left stick.
    pub fn move_vec(&self) -> (f32, f32) {
        let mut x = self.kb_held(Action::MoveRight) as i32 as f32 - self.kb_held(Action::MoveLeft) as i32 as f32;
        let mut y = self.kb_held(Action::Forward) as i32 as f32 - self.kb_held(Action::Backward) as i32 as f32;
        x += self.gamepad.axis(gilrs::Axis::LeftStickX);
        y += self.gamepad.axis(gilrs::Axis::LeftStickY);
        let mag = (x * x + y * y).sqrt();
        if mag > 1.0 {
            (x / mag, y / mag)
        } else {
            (x, y)
        }
    }

    /// This frame's input record (`FUN_004FB270`): each action's pad byte from the gamepad inputs its
    /// binds name, the keyboard's held actions ORed in at 255, the mouse's `motion` in pixels (x right,
    /// y down as the window reports it; the record's y is negated unless `[Mouse] InvertY`) with its
    /// sensitivity, and the held / pressed / released bits against `previous_held`. `mask` is the
    /// state's (`0` while `Player.SetInputEnabled(false)`); `keys_on` false clears the keyboard's flags
    /// with it. `menu` is `[0xED4574]+0x18` set: the keyboard then writes the menu actions 25..34
    /// ([`MENU_KEYS`], `0x4FA76D..0x4FA778`) and none of the ini ones, so `pad+0x58+k` stays clear.
    pub fn record(&self, mask: u64, keys_on: bool, motion: (f32, f32), previous_held: u32, menu: bool) -> crate::vehicle::controls::InputRecord {
        use crate::vehicle::controls::{InputRecord, ACTION_PAD, PAD_LEN};
        let mut device = [0u8; PAD_LEN];
        let mut keys = [false; 25];
        for (k, a) in Action::ALL.into_iter().enumerate() {
            let byte = self.bindings.pads.get(&a).map_or(0, |bs| bs.iter().map(|b| self.gamepad.pad_byte(b, self.bindings.joy_scale)).max().unwrap_or(0));
            let slot = &mut device[ACTION_PAD[k] as usize];
            *slot = (*slot).max(byte);
            keys[k] = keys_on && !menu && self.kb_held(a);
        }
        if menu && keys_on {
            for (a, _, pad) in MENU_KEYS {
                if self.kb_held(a) {
                    device[pad as usize] = 0xFF;
                }
            }
        }
        let y = if self.bindings.invert_y { motion.1 } else { -motion.1 };
        InputRecord::new(device, keys, [motion.0, y], self.bindings.mouse_scale, mask, previous_held)
    }

    /// Right-stick look delta this frame: `(yaw+, pitch+)` in radians (already dt-scaled). Keyboard look
    /// keys and the mouse are handled by the caller separately.
    pub fn look_delta(&self, dt: f32) -> (f32, f32) {
        const GAMEPAD_LOOK: f32 = 2.6; // rad/s at full deflection
        let yaw = self.gamepad.axis(gilrs::Axis::RightStickX) * GAMEPAD_LOOK * dt;
        let pitch = self.gamepad.axis(gilrs::Axis::RightStickY) * GAMEPAD_LOOK * dt;
        (yaw, pitch)
    }
}

// ---------------------------------------------------------------------------
//   Parsing
// ---------------------------------------------------------------------------

/// `[Mouse] Sensitivity` (1–20, default 10) → radians of look per pixel (the stand-in look path in
/// `mercs2_game`'s `world.rs`; the exe's own use is [`sensitivity_to_scale`]). 9 maps to 0.0008 rad/px.
fn sensitivity_to_rad(s: f32) -> f32 {
    0.0008 * (s.clamp(1.0, 20.0) / 9.0)
}

/// An XInput thumb `value` (−1 … 1) as the gamepad writer reads one direction of it: the magnitude's
/// high byte on that side, 0 on the other.
fn thumb_byte(value: f32, negative: bool) -> u8 {
    let raw = (value * 32767.0).round().clamp(-32768.0, 32767.0) as i32;
    if negative {
        if raw >= 0 {
            return 0;
        }
        ((-1 - raw) >> 7) as u8
    } else {
        if raw <= 0 {
            return 0;
        }
        (raw >> 7) as u8
    }
}

/// Parse a keyboard/mouse ini token (`W`, `SPACE`, `LSHIFT`, `MOUSE1`) by retail's key table;
/// `NULL` and a name the table lacks bind nothing, as `FUN_004FB6B0` reads them.
fn parse_bind(s: &str) -> Option<Bind> {
    crate::keys::id(s.trim()).filter(|&id| id != crate::keys::NULL).map(Bind)
}

/// Parse a gamepad ini token from the `[Controller (XBOX 360 …)]` section.
fn parse_gp_bind(s: &str) -> Option<GpBind> {
    use gilrs::{Axis, Button};
    let s = s.trim();
    let up = s.to_ascii_uppercase();
    // Sticks: "Left Stick - Up" etc.
    if let Some(dir) = up.strip_prefix("LEFT STICK - ") {
        return match dir {
            "UP" => Some(GpBind::AxisPos(Axis::LeftStickY)),
            "DOWN" => Some(GpBind::AxisNeg(Axis::LeftStickY)),
            "RIGHT" => Some(GpBind::AxisPos(Axis::LeftStickX)),
            "LEFT" => Some(GpBind::AxisNeg(Axis::LeftStickX)),
            _ => None,
        };
    }
    if let Some(dir) = up.strip_prefix("RIGHT STICK - ") {
        return match dir {
            "UP" => Some(GpBind::AxisPos(Axis::RightStickY)),
            "DOWN" => Some(GpBind::AxisNeg(Axis::RightStickY)),
            "RIGHT" => Some(GpBind::AxisPos(Axis::RightStickX)),
            "LEFT" => Some(GpBind::AxisNeg(Axis::RightStickX)),
            _ => None,
        };
    }
    // Triggers are exposed as a shared axis in DInput; the ini calls them "Other Left Stick - L/R".
    if up == "OTHER LEFT STICK - RIGHT" {
        return Some(GpBind::Button(Button::RightTrigger2));
    }
    if up == "OTHER LEFT STICK - LEFT" {
        return Some(GpBind::Button(Button::LeftTrigger2));
    }
    if let Some(dir) = up.strip_prefix("DPAD ") {
        return match dir {
            "UP" => Some(GpBind::Button(Button::DPadUp)),
            "DOWN" => Some(GpBind::Button(Button::DPadDown)),
            "LEFT" => Some(GpBind::Button(Button::DPadLeft)),
            "RIGHT" => Some(GpBind::Button(Button::DPadRight)),
            _ => None,
        };
    }
    if let Some(n) = up.strip_prefix("BUTTON ") {
        // Standard DInput index of an Xbox pad == gilrs' normalised layout.
        return match n.trim().parse::<u8>().ok()? {
            1 => Some(GpBind::Button(Button::South)),
            2 => Some(GpBind::Button(Button::East)),
            3 => Some(GpBind::Button(Button::West)),
            4 => Some(GpBind::Button(Button::North)),
            5 => Some(GpBind::Button(Button::LeftTrigger)),
            6 => Some(GpBind::Button(Button::RightTrigger)),
            7 => Some(GpBind::Button(Button::Select)),
            8 => Some(GpBind::Button(Button::Start)),
            9 => Some(GpBind::Button(Button::LeftThumb)),
            10 => Some(GpBind::Button(Button::RightThumb)),
            11 => Some(GpBind::Button(Button::Mode)),
            _ => None,
        };
    }
    None
}

/// Locate `Mercs2.ini` next to the game install (sibling of the `data/` dir that holds `vz.wad`).
pub fn find_mercs2_ini() -> Option<std::path::PathBuf> {
    let vz = crate::wad::resolve_vz_wad(None)?;
    let p = std::path::Path::new(&vz).parent()?.parent()?.join("Mercs2.ini");
    p.exists().then_some(p)
}

#[cfg(test)]
mod ini_tests {
    use super::*;

    fn load(text: &str) -> Bindings {
        static CALLS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("mercs2_input_ini_{}_{}", std::process::id(), n));
        std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        let path = dir.join("Mercs2.ini");
        std::fs::write(&path, text).unwrap_or_else(|e| panic!("{e}"));
        let b = Bindings::load(&path, Bindings::XBOX_360_SECTION);
        std::fs::remove_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
        b
    }

    const KEYS: &str = "[Actions1]\nForward=W\n";

    /// `FUN_004FD740` (`0x4FD7DF`): `[Mouse] Sensitivity` default 10, kept in 1..20, x 0.02; `InvertY`
    /// default 0.
    #[test]
    fn mouse_values_follow_the_exe_reader() {
        let b = load(&format!("{KEYS}[Mouse]\nInvertY=1\nSensitivity=19\n"));
        assert!(b.invert_y);
        assert_eq!(b.mouse_scale, 19.0 * 0.02);
        assert_eq!(load(&format!("{KEYS}[Mouse]\nSensitivity=99\n")).mouse_scale, 20.0 * 0.02);
        assert_eq!(load(&format!("{KEYS}[Mouse]\nSensitivity=-4\n")).mouse_scale, 1.0 * 0.02);
        assert_eq!(load(&format!("{KEYS}[Mouse]\nSensitivity=abc\n")).mouse_scale, 1.0 * 0.02);
        let none = load(&format!("{KEYS}[Mouse]\n"));
        assert_eq!(none.mouse_scale, 10.0 * 0.02);
        assert!(!none.invert_y);
    }

    /// `FUN_0082A960`: `[Joystick] Sensitivity` n (default 10, 1..20) → n × 0.05 + 0.5, the pad record's
    /// `+0x33C`; `FUN_00829130` multiplies each stick direction's dead-zoned byte by it (clamped at 255).
    #[test]
    fn joystick_sensitivity_scales_the_stick_bytes() {
        use crate::vehicle::controls::stick_byte_scaled;
        assert_eq!(load(KEYS).joy_scale, 10.0 * 0.05 + 0.5);
        assert_eq!(load(&format!("{KEYS}[Joystick]\nSensitivity=20\n")).joy_scale, 20.0 * 0.05 + 0.5);
        assert_eq!(load(&format!("{KEYS}[Joystick]\nSensitivity=99\n")).joy_scale, 20.0 * 0.05 + 0.5);
        assert_eq!(load(&format!("{KEYS}[Joystick]\nSensitivity=0\n")).joy_scale, 1.0 * 0.05 + 0.5);
        // Raw 135 through the dead zone 40: (135-40)/(255-40)*255 = 112.67 -> 112; x 1.0 = 112.
        assert_eq!(stick_byte_scaled(135, 1.0), 112);
        // x 1.5 = 168; x 0.55 = 61.6 -> 61; x 2.0 = 224; the top of the range, 255 x 1.5, is 255.
        assert_eq!(stick_byte_scaled(135, 1.5), 168);
        assert_eq!(stick_byte_scaled(135, 0.55), 61);
        assert_eq!(stick_byte_scaled(255, 1.5), 255);
        // Under the dead zone the byte stays 0 at any scale.
        assert_eq!(stick_byte_scaled(39, 1.5), 0);
    }

    /// `[Joystick] Invert` (`0x753893`): default 0, any non-zero dword is set.
    #[test]
    fn joystick_invert_is_a_nonzero_test() {
        assert!(load(&format!("{KEYS}[Joystick]\nInvert=2\n")).joy_invert);
        assert!(!load(&format!("{KEYS}[Joystick]\nInvert=0\n")).joy_invert);
        assert!(!load(&format!("{KEYS}")).joy_invert);
    }

    /// Retail binds Tab to `PrimarySwitch` (`Mercs2.ini` `[Actions1]`: `PrimarySwitch=TAB`), and no default bind
    /// uses Tab: the input path gives Tab no camera action.
    #[test]
    fn tab_is_the_ini_primary_switch_and_unbound_by_default() {
        let tab = crate::keys::of_key(KeyCode::Tab).unwrap_or_else(|| panic!("the Tab key has no binding id"));
        let ini = load("[Actions1]\nPrimarySwitch=TAB\n");
        assert!(ini.keys.get(&Action::PrimarySwitch).is_some_and(|bs| bs.iter().any(|&Bind(id)| id == tab)));
        assert!(Bindings::default().keys.values().flatten().all(|&Bind(id)| id != tab));
    }

    /// The exe's keyboard layout row 24 is Start, bound to Escape (DIK 0x01, `0x00B9BB98`); Start is the action
    /// that retail's pause rides (`onfoot_findings.md` table T). An ini that names no Start key keeps Escape, and
    /// the default is the same bind.
    #[test]
    fn start_is_escape_where_the_ini_names_no_start_key() {
        let esc = crate::keys::of_key(KeyCode::Escape).unwrap_or_else(|| panic!("the Escape key has no binding id"));
        let ids = |b: &Bindings| b.keys.get(&Action::Start).map(|bs| bs.iter().map(|&Bind(id)| id).collect::<Vec<_>>());
        assert_eq!(ids(&Bindings::default()), Some(vec![esc]));
        assert_eq!(ids(&load(KEYS)), Some(vec![esc]));
    }

    /// An ini that names a Start key replaces the Escape default.
    #[test]
    fn an_ini_start_key_replaces_the_escape_default() {
        let space = crate::keys::of_key(KeyCode::Space).unwrap_or_else(|| panic!("the Space key has no binding id"));
        let b = load("[Actions1]\nStart=SPACE\n");
        assert!(b.keys.get(&Action::Start).is_some_and(|bs| bs.iter().map(|&Bind(id)| id).eq([space])));
    }
}
