//! The Flash widgets: one [`Player`] per widget, driven by what the scripts queue on the widget tree.
//!
//! Retail's widget update (`FUN_0061C5B0`) flushes the queued button input, then the analog values,
//! then the held-key repeat, and the movie advances after it. The button table is `FUN_0061CAC0`, read
//! from its jump table at `0x0061CD50`: every button sends a key event, Press and Hold a key down and
//! Release a key up.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

use mercs2_formats::gfx_def::MovieDef;
use mercs2_gfx::avm::{FsCommandHook, Player, Value};
use mercs2_gfx::stage::{Item, Movie};
use mercs2_gfx::text::FontLib;
use mercs2_script::ScriptHost;
use mercs2_ui::{FlashAction, FlashArg, FlashRequest, WidgetTree};

use crate::gfx_pass::WadImages;
use crate::script_host::GameScriptHost;

/// `[0x00BBC7EC]`: how long an axis holds before its key repeats.
const REPEAT_DELAY: f32 = 0.25;
/// `[0x00B977F8]`: the analog magnitude that needs a zero sent after it.
const ANALOG_EPSILON: f32 = 0.0001;

/// The key of a button. Button 6 is the confirm button, `[0x00D1E50C]`, and button 8 the other face
/// button; the only write to that global is 6, so the swapped pair is not modelled.
fn key_of(button: i64) -> u32 {
    match button {
        1 => 0x26,
        2 => 0x28,
        3 => 0x25,
        4 => 0x27,
        5 => 0x24,
        6 => 0x0D,
        7 => 0x08,
        8 => 0x10,
        9 => 0x41,
        10 => 0x44,
        11 => 0x57,
        12 => 0x53,
        13 => 0x4C,
        14 => 0xDE,
        15 => 0x50,
        16 => 0xBA,
        17 => 0x51,
        19 => 0x45,
        20 => 0xDB,
        22 => 0x4F,
        _ => 0,
    }
}

/// The held axis of a button, and the way it pushes it.
fn axis_of(button: i64) -> Option<(usize, i32)> {
    match button {
        3 => Some((0, -1)),
        4 => Some((0, 1)),
        1 => Some((1, -1)),
        2 => Some((1, 1)),
        9 => Some((2, -1)),
        10 => Some((2, 1)),
        11 => Some((3, -1)),
        12 => Some((3, 1)),
        _ => None,
    }
}

/// The keys of an axis, by its direction: `FUN_0061C820`.
const AXIS_KEYS: [[u32; 2]; 4] = [[0x25, 0x27], [0x26, 0x28], [0x41, 0x44], [0x57, 0x53]];

#[derive(Default)]
struct Axis {
    value: i32,
    held: f32,
}

#[derive(Default)]
struct Analog {
    x: f32,
    y: f32,
    fresh: bool,
}

/// The failures of the movies' scripts so far, each distinct one as `(movie, message)`.
///
/// A script failure reaches no further than the script in the exe: `GASActionBuffer::Execute` (`0x0076AB40`) returns
/// nothing, the action queue (`0x007C8A10`) takes its next entry whatever the last one did, the widget update throws
/// `Advance`'s result away (`0x0061B6D5`) and then runs the PDA map's driver (`0x0061B6CB`), and it does not test
/// what its `Invoke`s answer (`0x0061C70D`, `0x0061C7FC`). So a failure is recorded here, printed the first time, and
/// the frame goes on.
#[derive(Clone, Default)]
struct MovieErrors(Rc<RefCell<BTreeSet<(String, String)>>>);

impl MovieErrors {
    fn note(&self, movie: &str, result: Result<(), String>) {
        let Err(message) = result else { return };
        if self.0.borrow_mut().insert((movie.to_string(), message.clone())) {
            println!("[flash] error in {movie}: {message}");
        }
    }

    fn list(&self) -> Vec<(String, String)> {
        self.0.borrow().iter().cloned().collect()
    }
}

/// `result`'s error joins the one `failed` holds, so that a frame finishes before it answers.
fn keep(failed: &mut Result<(), String>, result: Result<(), String>) {
    let Err(e) = result else { return };
    match failed {
        Ok(()) => *failed = Err(e),
        Err(first) => {
            first.push_str("; ");
            first.push_str(&e);
        }
    }
}

struct Live {
    /// The movie's file name, as its widget asked for it.
    name: String,
    errors: MovieErrors,
    def: Rc<MovieDef>,
    player: Player,
    axes: [Axis; 4],
    analog: [Analog; 2],
    /// The pointer the movie last saw, in stage pixels, and the left button.
    pointer: Option<([f32; 2], bool)>,
}

/// The window's pointer, as `FlashWidget::Update` (`0x0061B600`) hands every running movie each frame
/// through `NotifyMouseState`: where it is across the viewport, `0..1` each way, and the buttons, bit
/// 0 left. Only the left button acts unless a movie turns more on, which none of the shipped do.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Pointer {
    pub at: [f32; 2],
    pub buttons: u32,
}

impl Live {
    fn note(&self, result: Result<(), String>) {
        self.errors.note(&self.name, result);
    }

    /// An engine `Invoke` whose result the engine does not read.
    fn send(&mut self, name: &str, args: &[Value]) {
        let result = self.invoke(name, args);
        self.note(result);
    }

    fn notify_pointer(&mut self, pointer: Pointer) {
        let stage = [(self.def.stage[1] - self.def.stage[0]) as f32 / 20.0, (self.def.stage[3] - self.def.stage[2]) as f32 / 20.0];
        let at = [pointer.at[0] * stage[0], pointer.at[1] * stage[1]];
        let left = pointer.buttons & 1 != 0;
        let (was_at, was_left) = self.pointer.unwrap_or(([f32::NAN; 2], false));
        // The movie has this state now, whatever its handlers make of it: the next frame sends only what changes.
        self.pointer = Some((at, left));
        if at != was_at {
            let result = self.player.mouse_move(at[0], at[1]);
            self.note(result);
        }
        let result = match (was_left, left) {
            (false, true) => self.player.mouse_down(),
            (true, false) => self.player.mouse_up(),
            _ => Ok(()),
        };
        self.note(result);
    }

    fn button(&mut self, button: i64, action: FlashAction) {
        if let Some((index, way)) = axis_of(button) {
            let axis = &mut self.axes[index];
            match action {
                FlashAction::Press => {
                    axis.value = way;
                    axis.held = 0.0;
                }
                FlashAction::Release if axis.value == way => {
                    axis.value = 0;
                    axis.held = 0.0;
                }
                _ => {}
            }
        }
        let result = match action {
            FlashAction::Release => self.player.key_up(key_of(button)),
            _ => self.player.key_down(key_of(button), 0),
        };
        self.note(result);
    }

    /// Call `name` if the movie has it: every engine `Invoke` is guarded by `IsAvailable`.
    fn invoke(&mut self, name: &str, args: &[Value]) -> Result<(), String> {
        if self.player.available(name)? {
            self.player.invoke(name, args)?;
        }
        Ok(())
    }

    fn analog(&mut self) {
        for (index, name) in ["leftAnalog", "rightAnalog"].into_iter().enumerate() {
            let stick = &mut self.analog[index];
            if stick.fresh {
                stick.fresh = false;
            } else if stick.x.abs() > ANALOG_EPSILON || stick.y.abs() > ANALOG_EPSILON {
                stick.x = 0.0;
                stick.y = 0.0;
            } else {
                continue;
            }
            let args = [Value::Number(stick.x as f64), Value::Number(stick.y as f64)];
            self.send(name, &args);
        }
    }

    fn repeat(&mut self, dt: f32) {
        for (index, keys) in AXIS_KEYS.into_iter().enumerate() {
            let axis = &mut self.axes[index];
            if axis.value == 0 {
                continue;
            }
            if axis.held <= REPEAT_DELAY {
                axis.held += dt;
                continue;
            }
            let key = keys[(axis.value > 0) as usize];
            let result = self.player.key_up(key);
            self.note(result);
            let result = self.player.key_down(key, 0);
            self.note(result);
        }
    }

    /// `FUN_0061C440`, after a load and after a restart.
    fn setup(&mut self, language: usize) {
        // Retail makes these before the first advance as well, while `SHELL.gfx` defines neither yet.
        self.send("confirmButtonReversed", &[Value::Bool(confirm_button_reversed(PLATFORM))]);
        self.send("setTerritory", &[Value::Str(territory(language).into())]);
    }
}

/// `[0x00D1E50C]`: the platform id, 6 in the exe's data and written 6 by `0x4F6A48`, the one write to it.
const PLATFORM: u32 = 6;

/// `FUN_0061C440` (`0x61C45F`): `confirmButtonReversed` is `[0xD1E50C] == 8`, the platform, not the language.
pub fn confirm_button_reversed(platform: u32) -> bool {
    platform == 8
}

/// `FUN_0061C440`'s `switch` on `*[0x1176018]`, the language index (`0xCF281C`'s order): `setTerritory`'s string
/// from the table at `0xBBC794`, `SP IT FR GR` for 1..=4, `RU` for 8 and `EN` for every other index.
pub fn territory(language: usize) -> &'static str {
    match language {
        1 => "SP",
        2 => "IT",
        3 => "FR",
        4 => "GR",
        8 => "RU",
        _ => "EN",
    }
}

/// `FUN_0060E9C0`: the base font file by language index: `fonts_ru` for 8 (Franklin Gothic Medium, hash
/// `0xAD3108BF`), `fonts_enext` for every other (Gunplay, `0x6C2B27D6`).
pub fn font_movie(language: usize) -> &'static str {
    if language == 8 {
        "fonts_ru"
    } else {
        "fonts_enext"
    }
}

/// The script host the movies' FSCommand handlers live in.
pub type Host = Rc<RefCell<GameScriptHost>>;

pub(crate) fn value_of(arg: FlashArg, strings: &HashMap<u32, String>) -> Result<Value, String> {
    Ok(match arg {
        FlashArg::Nil => Value::Undefined,
        FlashArg::Bool(b) => Value::Bool(b),
        FlashArg::Number(n) => Value::Number(n),
        FlashArg::Text(t) => Value::Str(t.into()),
        FlashArg::Named(t) => Value::Str(name_text(&t, strings)?.into()),
    })
}

/// `s` with its name tokens expanded from the language table (`0x622DE0`).
fn name_text(s: &str, strings: &HashMap<u32, String>) -> Result<String, String> {
    use crate::widget_pass::NameKey;
    crate::widget_pass::expand_names_by(s, &mut |key| {
        let hash = match key {
            NameKey::Name(name) => mercs2_formats::hash::pandemic_hash_m2(name),
            NameKey::Hash(hash) => hash,
        };
        Ok(strings.get(&hash).cloned())
    })
}

/// Whether a movie file is the shell's, the one `SHELL_MOVIE` requests reach.
fn is_shell_movie(file: &str) -> bool {
    file.to_ascii_lowercase().starts_with("shell")
}

/// The FSCommand handler of `widget`'s movie: as GFx calls the engine's handler inside the action
/// (`FUN_0060DE80` → the Lua function `SetFlashEventHandler` registered), the handler runs at once,
/// and the functions it has the engine call in this movie (`LTIAudioSFXVolume` for `audioEnter`, …)
/// run before the movie's next action. The audio page needs that order: its first frame places the
/// sliders from the values `audioEnter` sets in the frame before it.
fn fscommand_hook(host: &Host, script: &Rc<ScriptHost>, strings: &Rc<HashMap<u32, String>>, widget: u64, name: &str, errors: &MovieErrors) -> FsCommandHook {
    let (host, script, strings) = (host.clone(), script.clone(), strings.clone());
    let (movie, errors, is_shell) = (name.to_string(), errors.clone(), is_shell_movie(name));
    Rc::new(move |command: &str, argument: &str| {
        // `0x61C250` answers these two by their hash and returns before the scripts' handlers (`0x61C2A2`, `0x61C32E`).
        let callback = match mercs2_formats::hash::pandemic_hash_m2(command) {
            // `destinationMarker`
            0xB0AE_7455 => {
                host.borrow_mut().set_gps_target(argument);
                None
            }
            // `removeDestinationMarker`
            0xCC97_306D => {
                let player = host.borrow().pda_player();
                if let Some(player) = player {
                    host.borrow_mut().clear_gps_target(player);
                }
                None
            }
            _ => host.borrow().widgets_ref().get(widget).and_then(|w| w.flash.as_ref()?.callbacks.get(command).copied()),
        };
        if let Some(callback) = callback {
            // The handler answers nothing to the interpreter (`0x0076DD06` calls it and takes the next action), so
            // its failure does not end the movie's script.
            errors.note(&movie, script.fire_flash_now(callback, Some(argument.to_string())).map_err(|e| format!("the {command} handler: {e:?}")));
        }
        let invokes = host.borrow_mut().widgets().take_flash_invokes(widget, is_shell);
        let mut out = Vec::new();
        for (name, args) in invokes {
            match args.into_iter().map(|a| value_of(a, &strings)).collect::<Result<Vec<_>, String>>() {
                Ok(args) => out.push((name, args)),
                Err(e) => errors.note(&movie, Err(format!("{name}: {e}"))),
            }
        }
        Ok(out)
    })
}

/// One movie to draw this frame.
pub struct FlashDraw {
    pub def: Rc<MovieDef>,
    pub items: Vec<Item>,
    /// Where the stage lands: `[left, top, right, bottom]`, fractions of the target.
    pub place: [f32; 4],
    /// The turn of the stage about its centre, radians: `-rotation` of the Minimap widget that owns the movie
    /// (`0x620F00`, matrix `0x61B420`), 0 for any other movie.
    pub angle: f32,
}

/// Every live Flash widget, and what their movies read.
pub struct FlashStage {
    assets: WadImages,
    /// The language's index in the exe's table (`*[0x1176018]`, `0xCF281C`).
    language: usize,
    fonts: Rc<FontLib>,
    strings: Rc<HashMap<u32, String>>,
    defs: HashMap<String, Rc<MovieDef>>,
    movies: BTreeMap<u64, Live>,
    /// The FSCommands the engine answers itself, by `FUN_0060DE80` and `FUN_00614540`.
    commands: Vec<(u64, String, String)>,
    /// This advance's commands for the profile manager's message box ([`MESSAGE_COMMANDS`]).
    messages: Vec<(String, String)>,
    /// The movies' playing cues by name, for their `Sound.Stop`.
    cues: HashMap<String, crate::audio::CueHandle>,
    /// `0x00EDB0B0`: the preoperation that waits for its answer during play.
    pending_operation: Option<String>,
    /// Where each widget's movie last drew in play, to log a movie once per place.
    placed: BTreeMap<u64, [f32; 4]>,
    /// What each Minimap widget's update (`0x620280`) has sent its movie.
    minimaps: BTreeMap<u64, MinimapSend>,
    /// The turn each Minimap's movie (by the movie widget) is drawn with, from the widget's `+0x148` (`0x620F00`).
    turns: BTreeMap<u64, f32>,
    errors: MovieErrors,
    /// The widgets whose movie's scripts failed while it opened: the port holds no movie for them.
    unopened: BTreeSet<u64>,
}

/// `[+0x1010]`, `[+0x1014]`, `[+0x100c]` and `[+0x1000]` of the Minimap widget (whether `minimapInitialize` is due,
/// `+0x138`, is in [`MinimapData`](crate::widgets::MinimapData)): whether what is not ported has been named in the log,
/// the last point sent to `currentLocation`, the draws left before the next send, and the tether's clock.
struct MinimapSend {
    named: bool,
    last: [f32; 2],
    wait: i32,
    tether_clock: f32,
}

impl Default for MinimapSend {
    /// The constructor `0x61F720` (`0x61F925`, `0x61F948`, `0x61F963`, `0x61F98E`): the last point is
    /// `[0xBEAC90]`, `[0xBEB634]` (999999, -999999), so the first update sends.
    fn default() -> Self {
        MinimapSend { named: false, last: [999999.0, -999999.0], wait: 0, tether_clock: 0.0 }
    }
}

/// `[0xBEAD10]`, `[0xB9B724]`: what the update adds to the focus before `currentLocation` (`0x6204C0`).
const MINIMAP_OFFSET: [f32; 2] = [35.0, 40.0];
/// `[0xB97744]`: the squared distance the focus must move from the last point sent.
const MINIMAP_MOVE_SQ: f32 = 4.0;

/// `FUN_0061C060`'s three sends: the platform (`0xBBC764`); the region, `US` while `[0xCFFBD3]` is set (1 in
/// the captures; the install's registry key, which a copied data folder does not have); the territory by
/// language, English's `EN`.
pub const PLATFORM_CALLS: [(&str, &str); 3] = [("setPlatform", "PC"), ("setRegion", "US"), ("setTerritory", "EN")];

/// The operations `FUN_00616A90` tells apart by their hash (`0x616B54..0x616B95`).
const OP_LOAD: u32 = 0xE092_4DF9;
const OP_SAVE: u32 = 0x1833_F446;
const OP_DELETE: u32 = 0xB6D1_A320;

/// The name `preopComplete` is told: what follows the first comma, else nothing (`0x616AB2..0x616B05`).
pub fn preoperation_name(argument: &str) -> &str {
    argument.split_once(',').map_or("", |(_, name)| name)
}

/// The commands `0x60DE80` hands to the profile manager's message box during play: the six of `0x6168F0` by
/// hash, and `messageButton` (`0xB7E232DE`, `0x615A10`).
const MESSAGE_COMMANDS: [u32; 7] = [0x716F_2D21, 0x23A6_816A, 0xAE49_2F15, 0xCBEC_E190, 0xCFAD_7513, 0xF5D6_45DC, 0xB7E2_32DE];
const MESSAGE_BUTTON: u32 = 0xB7E2_32DE;

/// The commands [`FlashStage::take_commands`] hands over.
const ENGINE_COMMANDS: [&str; 8] = [
    "onlineLTIIsConnected",
    "preoperation",
    "onlineSaveProfile",
    "LoadSaveGame",
    "DeleteSaveGame",
    "Sound.Play",
    "Sound.Loop",
    "Sound.Stop",
];

impl FlashStage {
    /// `wads` in lookup order, the last mounted first. Every language but Russian reads `fonts_enext`
    /// (`FUN_0060E9C0`).
    pub fn open(wads: &[String], language: &str) -> Result<FlashStage, String> {
        Self::with_assets(WadImages::open(wads)?, language)
    }

    /// The stage of a running level: `wads` are its mounted archives ([`WadImages::open_stack`]).
    pub fn open_play(wads: &[String], language: &str) -> Result<FlashStage, String> {
        Self::with_assets(WadImages::open_stack(wads)?, language)
    }

    fn with_assets(mut assets: WadImages, language: &str) -> Result<FlashStage, String> {
        let index = crate::startup_config::LANGUAGES
            .iter()
            .position(|l| l.eq_ignore_ascii_case(language))
            .ok_or_else(|| format!("{language:?} is not one of the exe's languages (0xCF281C)"))?;
        let strings = Rc::new(assets.strings(language)?);
        let fonts = Rc::new(FontLib::from_movie(&read_movie(&mut assets, font_movie(index))?)?);
        Ok(FlashStage { assets, language: index, fonts, strings, defs: HashMap::new(), movies: BTreeMap::new(), commands: Vec::new(), messages: Vec::new(), cues: HashMap::new(), pending_operation: None, placed: BTreeMap::new(), minimaps: BTreeMap::new(), turns: BTreeMap::new(), errors: MovieErrors::default(), unopened: BTreeSet::new() })
    }

    /// `FUN_00620280`'s sends to the movie of each Minimap widget: the first movie child of its parent
    /// (`0x6216C0`) gets `minimapInitialize(+0x130, +0x134)` whenever it is due (`0x620410`, `0x62042A`), then `currentLocation(focus + offset)` whenever the
    /// focus has moved past the threshold and the draws since the last send have run out (`0x6204C0`), and once a
    /// second the co-op tether (`0x621700`). Then the objectives' update and the merge (`0x620710`).
    fn drive_minimaps(&mut self, host: &Host, dt: f32) -> Result<(), String> {
        let sends: Vec<(u64, u64, [f32; 2], f32)> = {
            let host = host.borrow();
            let tree = host.widgets_ref();
            tree.iter()
                .filter_map(|(id, w)| {
                    let m = w.minimap.as_ref()?;
                    let flash = tree.children(w.parent?).into_iter().find(|c| self.movies.contains_key(c))?;
                    Some((id, flash, m.focus_location, m.rotation))
                })
                .collect()
        };
        // `0x620298..0x6202CE`: an owner whose position is read puts it at `+0x170..`.
        {
            let mut host = host.borrow_mut();
            let owners: Vec<(u64, u64)> = host.widgets_ref().iter().filter_map(|(id, w)| w.minimap.as_ref().filter(|m| m.owner != 0).map(|m| (id, m.owner))).collect();
            for (id, owner) in owners {
                if let Some(at) = host.minimap_owner_position(owner) {
                    if let Some(m) = host.widgets().get_mut(id).and_then(|w| w.minimap.as_mut()) {
                        m.owner_position = at;
                    }
                }
            }
        }
        for (id, flash, focus, rotation) in sends {
            // `0x620F00` (called from the update at `0x620575`): the movie turns by `0 - [+0x148]` (`0x61B420`).
            self.turns.insert(flash, -rotation);
            let init = host.borrow_mut().widgets().get_mut(id).and_then(|w| w.minimap.as_mut()).and_then(|m| std::mem::take(&mut m.initialize_due).then_some(m.scale));
            let state = self.minimaps.entry(id).or_default();
            let live = self.movies.get_mut(&flash).ok_or("the minimap's movie vanished")?;
            if let Some(scale) = init {
                live.send("minimapInitialize", &[crate::widgets::MINIMAP_BASE, scale].map(|n| Value::Number(n as f64)));
            }
            let point = [focus[0] + MINIMAP_OFFSET[0], focus[1] + MINIMAP_OFFSET[1]];
            let (dx, dy) = (state.last[0] - point[0], state.last[1] - point[1]);
            if state.wait < 1 && MINIMAP_MOVE_SQ < dx * dx + dy * dy {
                state.wait = 2;
                state.last = point;
                live.send("currentLocation", &point.map(|n| Value::Number(n as f64)));
            }
            // `0x620544`: `+0x1000` gathers the frame times; past 1 it restarts and `0x621700` runs. With one player
            // (`0x6CDAC0`) that sends `tetherLocation` only to hide a tether shown before (`+0xFFC`, `0x621803`), which
            // only the co-op path shows.
            state.tether_clock += dt;
            if state.tether_clock > 1.0 {
                state.tether_clock = 0.0;
                let players = host.borrow().player().roster.current_players();
                if players > 1 && !std::mem::replace(&mut state.named, true) {
                    println!("[unported] 0x0062173E Minimap widget {id}: with {players} players the co-op tether (players 0 and 1's midpoint, the partner record +0x180 and its state +0x5C that 0x6202D8 finds) is not sent (owner: Net stream)");
                }
            }
            // The owner's sign draw (`0x61FC90`, `0x61FEAC`) takes one off after each send's frame.
            state.wait -= 1;
        }
        let ids: Vec<(u64, u64)> = host.borrow().widgets_ref().iter().filter_map(|(id, w)| w.minimap.as_ref().map(|m| (id, m.owner))).collect();
        for (id, owner) in ids {
            // `0x0062057A`: each drawn objective is placed (`0x00620620`) and its animations step (`0x0061F490`).
            {
                let mut h = host.borrow_mut();
                let guids: Vec<u64> = h.widgets_ref().get(id).and_then(|w| w.minimap.as_ref()).map(|m| m.objectives.active.iter().map(|o| o.guid).filter(|&g| g != 0).collect()).unwrap_or_default();
                let places: HashMap<u64, Option<([f32; 3], f32)>> = guids.into_iter().map(|g| (g, mercs2_script::EngineHost::minimap_objective_place(&*h, g))).collect();
                h.widgets().minimap_objectives(id, |o, project| o.update(dt, &|g| places.get(&g).copied().flatten(), project));
            }
            // `0x62059F`: the route's end passed in the last draw clears the owner's GPS (`0x6A0FB0`).
            let arrived = host.borrow_mut().widgets().get_mut(id).and_then(|w| w.minimap.as_mut()).is_some_and(|m| m.route_arrived.replace(false));
            if arrived && host.borrow().player().roster.by_guid(owner).is_some() {
                host.borrow_mut().clear_gps_target(owner);
            }
            // `0x620710` (vtable `0xBBC968` + 0xC), after the update: the pending objectives join the drawn ones, the
            // removed ones leave, and the route's dots scroll.
            if let Some(m) = host.borrow_mut().widgets().get_mut(id).and_then(|w| w.minimap.as_mut()) {
                m.objectives.merge();
                m.scroll_route(dt);
            }
        }
        Ok(())
    }

    /// `[+0x1D8]` of a Flash widget: the hash of its movie's name as [`movie_def`] finds the movie.
    fn swf_hash(&self, host: &Host, widget: u64) -> Option<u32> {
        let host = host.borrow();
        let swf = &host.widgets_ref().get(widget)?.flash.as_ref()?.swf;
        let file = swf.rsplit(['/', '\\']).next().unwrap_or(swf);
        Some(mercs2_formats::hash::pandemic_hash_m2(file.rsplit_once('.').map_or(file, |(stem, _)| stem)))
    }

    /// The widget showing the shell's movie.
    fn shell_widget(&self, tree: &WidgetTree) -> Option<u64> {
        self.movies.keys().copied().find(|id| tree.get(*id).and_then(|w| w.flash.as_ref()).is_some_and(|f| is_shell_movie(&f.swf)))
    }

    /// Whether the shell's movie is up.
    pub fn has_shell(&self, tree: &WidgetTree) -> bool {
        self.shell_widget(tree).is_some()
    }

    /// Call a function of the shell's movie, if it has one, as the engine's `Invoke` does.
    pub fn call_shell(&mut self, host: &Host, name: &str, args: &[Value]) -> Result<(), String> {
        let id = self.shell_widget(host.borrow().widgets_ref()).ok_or_else(|| format!("{name}: the shell's movie is not up"))?;
        self.movies.get_mut(&id).ok_or("the shell's movie vanished")?.send(name, args);
        Ok(())
    }

    /// Every distinct failure of a movie's scripts since the stage opened, as `(movie, message)`. The frame it
    /// happened in went on, so [`Self::advance`] does not return it.
    pub fn movie_errors(&self) -> Vec<(String, String)> {
        self.errors.list()
    }

    /// The FSCommands this frame that are the engine's to answer, each with the widget whose movie sent it.
    pub fn take_commands(&mut self) -> Vec<(u64, String, String)> {
        std::mem::take(&mut self.commands)
    }

    /// The movies' sound FSCommands, which `FUN_0061C250` plays by the hash of their argument.
    pub fn sound(&mut self, host: &Host, command: &str, cue: &str) {
        let audio = host.borrow().audio();
        let mut audio = audio.borrow_mut();
        match command {
            "Sound.Stop" => {
                if let Some(handle) = self.cues.remove(cue) {
                    audio.stop_sound(handle);
                }
            }
            _ => {
                // A refused cue is recorded by the engine (`AudioEngine::unplayed`).
                let hash = audio.cue_hash(cue);
                if let Ok(handle) = audio.cue_sound(hash, None) {
                    self.cues.insert(cue.to_string(), handle);
                }
            }
        }
    }

    /// Answer the engine's commands of the movies during play: the sounds, and `preoperation`.
    pub fn answer_play_commands(&mut self, host: &Host) -> Result<(), String> {
        let mut failed = Ok(());
        for (widget, command, argument) in self.take_commands() {
            match command.as_str() {
                c if c.starts_with("Sound.") => self.sound(host, c, &argument),
                "preoperation" => keep(&mut failed, self.preoperation(widget, &argument)),
                other => println!("[unported] {other}({argument}) from the movie of widget {widget}: its engine answer during play (0x0060DE80 / 0x00614540, owner: profile and saves)"),
            }
        }
        for (command, argument) in std::mem::take(&mut self.messages) {
            let mut host = host.borrow_mut();
            let taken = if mercs2_formats::hash::pandemic_hash_m2(&command) == MESSAGE_BUTTON { host.message_button(&argument) } else { host.message_command(&command, &argument) };
            if !taken {
                println!("[unported] 0x0060E209 {command}({argument}): no box took it; 0x614540's answer (owner: profile and saves)");
            }
        }
        failed
    }

    /// `FUN_00616A90` during play: a second operation while one is pending is dropped; `load`, `delete`
    /// and `save` complete at once (`0x616610(1)`, the save device not busy: `[[0xED565C]+0x3FE05]` is 0 in
    /// all five captures, `b2_dr_savebusy.txt`; `save`'s `0x616760` tests that byte first); any
    /// other operation stays pending. The answer goes to the widget the profile manager holds (`+0xA884`),
    /// the pause menu's (`0x636280`), which sent it.
    fn preoperation(&mut self, widget: u64, argument: &str) -> Result<(), String> {
        if self.pending_operation.is_some() {
            return Ok(());
        }
        let operation = argument.split_once(',').map_or(argument, |(op, _)| op);
        let name = preoperation_name(argument).to_string();
        match mercs2_formats::hash::pandemic_hash_m2(operation) {
            OP_LOAD | OP_DELETE | OP_SAVE => {
                // `0x616692..0x6166C5`: `overwriteGame` is answered as `saveGame`.
                let name = if name == "overwriteGame" { "saveGame".to_string() } else { name };
                let live = self.movies.get_mut(&widget).ok_or_else(|| format!("preoperation({argument}): widget {widget} holds no movie"))?;
                live.send("preopComplete", &[Value::Bool(true), Value::Str(name.into())]);
            }
            _ => self.pending_operation = Some(argument.to_string()),
        }
        Ok(())
    }

    pub fn images(&mut self) -> &mut WadImages {
        &mut self.assets
    }

    /// The string table the movies' `[0x…]` keys read from.
    pub fn strings(&self) -> Rc<HashMap<u32, String>> {
        self.strings.clone()
    }

    /// The outer error is the file's: it is not there or does not read. The inner one is the movie's scripts'
    /// failing in its first frame, which leaves the port with no player.
    fn open_movie(&mut self, name: &str) -> Result<Result<Live, String>, String> {
        let def = movie_def(&mut self.assets, &mut self.defs, name)?;
        let mut movie = Movie::new(def.clone())?;
        movie.font_lib = Some(self.fonts.clone());
        movie.strings = Some(self.strings.clone());
        let errors = self.errors.clone();
        Ok(Player::new(movie).map(|player| Live { name: name.to_string(), errors, def, player, axes: Default::default(), analog: Default::default(), pointer: None }))
    }

    /// A movie opened for `widget`, with the scripts' FSCommand handlers wired into its player; `None` when its
    /// scripts failed as it opened, which is recorded.
    fn open_live(&mut self, host: &Host, script: &Rc<ScriptHost>, widget: u64, file: &str) -> Result<Option<Live>, String> {
        let mut live = match self.open_movie(file)? {
            Ok(live) => live,
            Err(e) => {
                self.errors.note(file, Err(e));
                return Ok(None);
            }
        };
        live.player.fscommand_hook = Some(fscommand_hook(host, script, &self.strings, widget, file, &self.errors));
        live.setup(self.language);
        Ok(Some(live))
    }

    /// Serve one script request. The host is only borrowed between movie calls: a movie's FSCommand
    /// runs its Lua handler from inside the movie, and that handler reaches the host itself.
    fn serve(&mut self, host: &Host, script: &Rc<ScriptHost>, widget: u64, request: FlashRequest) -> Result<(), String> {
        let widget = match widget {
            // The funnel's shell finder `0x609940` also keeps the profile manager's widget.
            mercs2_ui::SHELL_MOVIE => {
                let found = self.shell_widget(host.borrow().widgets_ref());
                host.borrow_mut().profile_finder(found);
                found.ok_or_else(|| format!("no shell movie for {request:?}"))?
            }
            other => other,
        };
        match request {
            FlashRequest::Open { file: None, .. } => {
                self.movies.remove(&widget);
                self.unopened.remove(&widget);
            }
            FlashRequest::Open { file: Some(file), done } => {
                self.unopened.remove(&widget);
                let Some(live) = self.open_live(host, script, widget, &file)? else {
                    self.movies.remove(&widget);
                    self.unopened.insert(widget);
                    return Ok(());
                };
                self.movies.insert(widget, live);
                if let Some(done) = done {
                    host.borrow_mut().widgets().fire_flash(done, None);
                }
            }
            FlashRequest::Restart => {
                let name = host.borrow().widgets_ref().get(widget).and_then(|w| w.flash.as_ref()).map(|f| f.swf.clone()).unwrap_or_default();
                if self.movies.contains_key(&widget) {
                    if let Some(live) = self.open_live(host, script, widget, &name)? {
                        self.movies.insert(widget, live);
                    }
                }
            }
            // Its failure is recorded, and the port has nothing to hand the request to.
            _ if self.unopened.contains(&widget) => {}
            request => {
                let live = self.movies.get_mut(&widget).ok_or_else(|| format!("a script drove flash widget {widget}, which holds no movie: {request:?}"))?;
                match request {
                    FlashRequest::Invoke { name, args } => {
                        let args = args.into_iter().map(|a| value_of(a, &self.strings)).collect::<Result<Vec<Value>, String>>()?;
                        live.send(&name, &args);
                    }
                    FlashRequest::Input { button, action } => live.button(button, action),
                    FlashRequest::Analog { right, x, y } => live.analog[right as usize] = Analog { x, y, fresh: true },
                    FlashRequest::Open { .. } | FlashRequest::Restart => unreachable!("matched above"),
                }
            }
        }
        Ok(())
    }

    /// Serve the scripts' requests and step the movies. A movie's FSCommand reaches the handler a
    /// script registered for it while the movie runs (see [`fscommand_hook`]); the ones the engine
    /// answers itself are kept for [`Self::take_commands`].
    ///
    /// A movie's script failure ends nothing outside that movie ([`Self::movie_errors`]). An error returned here is
    /// the engine's own (a movie file that does not read, a request for a widget with no movie), and it is
    /// returned after the whole frame has run.
    pub fn advance(&mut self, host: &Host, script: &Rc<ScriptHost>, dt: f32, pointer: Pointer) -> Result<(), String> {
        // Play answers them after each advance; the shell has its own boxes.
        self.messages.clear();
        let mut failed = Ok(());
        let requests = host.borrow_mut().widgets().take_flash_requests();
        for (widget, request) in requests {
            keep(&mut failed, self.serve(host, script, widget, request));
        }
        let movies = &mut self.movies;
        let gps = crate::gps::update(host, dt, &mut |widget, name, args| {
            if let Some(live) = movies.get_mut(&widget) {
                live.send(name, args);
            }
            Ok(())
        });
        keep(&mut failed, gps);
        keep(&mut failed, self.drive_minimaps(host, dt));
        let ids: Vec<u64> = self.movies.keys().copied().collect();
        for id in ids {
            let state = host.borrow().widgets_ref().get(id).and_then(|w| Some((w.visible, w.flash.as_ref()?.playing, w.flash.as_ref()?.play_speed)));
            let Some((visible, playing, speed)) = state else {
                self.movies.remove(&id);
                continue;
            };
            let live = self.movies.get_mut(&id).ok_or("a movie vanished mid-frame")?;
            live.notify_pointer(pointer);
            live.analog();
            live.repeat(dt);
            if playing && visible {
                let (assets, defs) = (&mut self.assets, &mut self.defs);
                let result = live.player.advance_with((dt * speed) as f64 * 1000.0, &mut |url| movie_def(assets, defs, url));
                live.note(result);
            }
            // `0x61B6CB`: after the `topbar` movie's advance, the PDA map's driver, on the registered widget's movie.
            if self.swf_hash(host, id) == Some(crate::pda_map::TOPBAR) {
                let registered = host.borrow().widgets_ref().pda_map_ref().widget;
                let strings = self.strings.clone();
                let mut text = |name: &str| name_text(name, &strings);
                match registered.and_then(|w| self.movies.get_mut(&w)) {
                    Some(map) => {
                        let result = crate::pda_map::drive(host, Some(&mut map.player), &mut text);
                        map.note(result);
                    }
                    None => keep(&mut failed, crate::pda_map::drive(host, None, &mut text)),
                }
            }
            let live = self.movies.get_mut(&id).ok_or("a movie vanished mid-frame")?;
            for line in std::mem::take(&mut live.player.traces) {
                println!("[flash] {line}");
            }
            for (command, argument) in std::mem::take(&mut live.player.fscommands) {
                println!("[flash] fscommand {command}({argument})");
                if ENGINE_COMMANDS.contains(&command.as_str()) {
                    self.commands.push((id, command, argument));
                } else if MESSAGE_COMMANDS.contains(&mercs2_formats::hash::pandemic_hash_m2(&command)) {
                    self.messages.push((command, argument));
                }
            }
        }
        failed
    }

    /// Call `name` in every live movie; says which had it.
    pub fn call_all(&mut self, name: &str, args: &[f64]) -> Result<String, String> {
        let args: Vec<Value> = args.iter().map(|n| Value::Number(*n)).collect();
        let mut out = String::new();
        for (id, live) in &mut self.movies {
            let found = live.player.available(name)?;
            out.push_str(&format!("{id}:{found} "));
            live.invoke(name, &args)?;
        }
        Ok(out)
    }

    /// Read `path` in every live movie, for a probe.
    pub fn get_all(&mut self, path: &str) -> Result<String, String> {
        let mut out = String::new();
        for (id, live) in &mut self.movies {
            out.push_str(&format!("{id}:{:?} ", live.player.get_variable(path)?));
        }
        Ok(out)
    }

    /// A line per live movie, then a line per failure of a movie's scripts, for a probe.
    pub fn describe(&self, tree: &WidgetTree) -> Vec<String> {
        self.movies
            .iter()
            .map(|(id, live)| {
                let frame = live.player.movie.clip(live.player.movie.root).map(|c| c.frame);
                format!("widget {id}: frame {frame:?} shown {} playing {:?}", tree.shown(*id), tree.get(*id).and_then(|w| w.flash.as_ref()).map(|f| f.playing))
            })
            .chain(self.movie_errors().into_iter().map(|(movie, message)| format!("error in {movie}: {message}")))
            .collect()
    }

    /// The movies on screen, each with the rank its widget draws at ([`WidgetTree::draw_rank`]); a widget
    /// that is not on the draw list is not drawn.
    pub fn draws(&mut self, tree: &WidgetTree) -> Result<Vec<(i32, FlashDraw)>, String> {
        let mut out = Vec::new();
        for (id, live) in self.movies.iter_mut() {
            let Some(rank) = tree.draw_rank(*id) else { continue };
            if tree.shown(*id) {
                for draw in level_draws(live, crate::gfx_pass::FULL_TARGET, self.turns.get(id).copied().unwrap_or(0.0))? {
                    out.push((rank, draw));
                }
            }
        }
        Ok(out)
    }

    /// The movies the widget pass draws during play, in its draw order, each laid over its widget's
    /// corrected rect (`+0x40..+0x4C`, pixels of a `screen`-sized target) as the widget pass hands the
    /// rect to the movie (INFERRED: the GFx viewport is the widget's rect). A widget the pass skips
    /// ([`WidgetTree::draw_items`]) is not drawn.
    pub fn draws_in_play(&mut self, tree: &WidgetTree, viewports: i32, screen: [f32; 2]) -> Result<Vec<FlashDraw>, String> {
        let mut out = Vec::new();
        for viewport in 0..viewports {
            for item in tree.draw_items(viewport) {
                let Some(live) = self.movies.get_mut(&item.handle) else { continue };
                let [x1, y1, x2, y2] = item.rect;
                let place = [x1 / screen[0], y1 / screen[1], x2 / screen[0], y2 / screen[1]];
                if self.placed.insert(item.handle, place) != Some(place) {
                    let name = tree.get(item.handle).and_then(|w| w.flash.as_ref()).map(|f| f.swf.as_str()).unwrap_or_default();
                    println!("[flash] widget {} {name} drawn at {:?} of {}x{}", item.handle, item.rect, screen[0], screen[1]);
                }
                out.extend(level_draws(live, place, self.turns.get(&item.handle).copied().unwrap_or(0.0))?);
            }
        }
        Ok(out)
    }

    /// The movies' names, by widget, for the log: which Flash widgets play opened.
    pub fn open_names(&self, tree: &WidgetTree) -> Vec<(u64, String)> {
        self.movies.keys().map(|id| (*id, tree.get(*id).and_then(|w| w.flash.as_ref()).map(|f| f.swf.clone()).unwrap_or_default())).collect()
    }
}

/// The engine's loading screen: the movie `loadingscreen_standalone` in a Flash widget the app owns,
/// outside the scripts' widgets (`0x0060AFA0`, shown by the `loading` game state's enter).
///
/// It plays its wipe at four times its speed; the movie's `wipeComplete` slows it to its own and
/// starts the skull spinning (`skullSpin(true)`, `0x0060B1C0`). [`Self::global_exit`]
/// (`Gui.OnGlobalExit`, `0x0060B290`) has it fade out at four times its speed again, and the movie's
/// `close` ends it: the app destroys the widget on its next tick. The `loading` state's update also
/// destroys it, once, when the load has run two seconds and the movie has not said `wipeComplete`
/// (`0x004B9B30`). The two hint widgets retail draws with it after two seconds are not here.
pub struct LoadingScreen {
    live: Live,
    speed: f32,
    closed: bool,
    wiped: bool,
    /// The `loading` state's clock (`+0xC`), until its one look at [`LOADING_WIPE_LIMIT`] or the global exit.
    loading: Option<f32>,
}

/// `[0x00B97744]`: the loading screen's play speed while it wipes in and while it fades out.
const LOADING_FAST: f32 = 4.0;
/// `[0x00B92874]`: the seconds of loading after which a movie that has not wiped in is destroyed (`0x004B9B0E`).
const LOADING_WIPE_LIMIT: f32 = 2.0;

impl LoadingScreen {
    /// The movie's name (`0x00BBBD70`).
    pub const MOVIE: &'static str = "loadingscreen_standalone";

    /// Step the movie by `dt` seconds and answer its events.
    pub fn advance(&mut self, dt: f32) -> Result<(), String> {
        if self.closed {
            return Ok(());
        }
        // A script that fails ends neither the commands the movie sent before it nor the screen.
        let result = self.live.player.advance((dt * self.speed) as f64 * 1000.0);
        self.live.note(result);
        for line in std::mem::take(&mut self.live.player.traces) {
            println!("[flash] {line}");
        }
        for (command, _) in std::mem::take(&mut self.live.player.fscommands) {
            match command.as_str() {
                "wipeComplete" => {
                    self.wiped = true;
                    self.speed = 1.0;
                    self.live.send("skullSpin", &[Value::Bool(true)]);
                }
                "close" => self.closed = true,
                _ => {}
            }
        }
        if let Some(time) = self.loading {
            let time = time + dt;
            self.loading = Some(time);
            if time > LOADING_WIPE_LIMIT {
                self.loading = None;
                if !self.wiped && !self.closed {
                    println!("[loading screen] 0x004B9B30 no wipeComplete after {LOADING_WIPE_LIMIT} s of loading: the screen is destroyed");
                    self.closed = true;
                }
            }
        }
        Ok(())
    }

    /// `Gui.OnGlobalExit`: fade the screen out, if it is still there.
    pub fn global_exit(&mut self) -> Result<(), String> {
        self.loading = None;
        if !self.closed {
            self.speed = LOADING_FAST;
            self.live.send("fadeOut", &[Value::Bool(true)]);
        }
        Ok(())
    }

    /// Whether the screen is gone: the movie said `close`, or never wiped in.
    pub fn closed(&self) -> bool {
        self.closed
    }

    /// The movie as it stands, to draw over the whole screen; nothing once it is gone.
    pub fn draw(&mut self) -> Result<FlashDraw, String> {
        let items = if self.closed { Vec::new() } else { self.live.player.movie.draw()? };
        Ok(FlashDraw { def: self.live.def.clone(), items, place: crate::gfx_pass::FULL_TARGET, angle: 0.0 })
    }
}

impl FlashStage {
    /// Open the engine's loading screen from this stage's WADs, with its fonts and strings.
    pub fn loading_screen(&mut self) -> Result<LoadingScreen, String> {
        let mut live = self.open_movie(LoadingScreen::MOVIE)??;
        live.setup(self.language);
        Ok(LoadingScreen { live, speed: LOADING_FAST, closed: false, wiped: false, loading: Some(0.0) })
    }
}

/// What a widget's movie draws this frame: each loaded level, lowest first, over `place`. Every level
/// draws in `_level0`'s stage pixels (INFERRED: GFx renders all levels through the root's viewport), so
/// a level whose own stage differs gets a place scaled to keep its pixels on `_level0`'s.
fn level_draws(live: &mut Live, place: [f32; 4], angle: f32) -> Result<Vec<FlashDraw>, String> {
    let size = |d: &MovieDef| [(d.stage[1] - d.stage[0]) as f32, (d.stage[3] - d.stage[2]) as f32];
    let base = size(&live.def);
    let mut out = Vec::new();
    for level in live.player.movie.level_numbers() {
        let def = live.player.movie.level_def(level).ok_or("a loaded level lost its movie")?;
        let own = size(&def);
        let [l, t, r, b] = place;
        let place = if own == base || base[0] <= 0.0 || base[1] <= 0.0 {
            place
        } else {
            [l, t, l + (r - l) * own[0] / base[0], t + (b - t) * own[1] / base[1]]
        };
        out.push(FlashDraw { def, items: live.player.movie.draw_level(level)?, place, angle });
    }
    Ok(out)
}

/// The movie a file name opens, as the engine's GFx file opener `0x60D930` finds it: the name past its
/// last `/` or `\`, less its extension, is the asset name (hashed, `0x824270`). Read once, then kept.
fn movie_def(assets: &mut WadImages, defs: &mut HashMap<String, Rc<MovieDef>>, name: &str) -> Result<Rc<MovieDef>, String> {
    let file = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let stem = file.rsplit_once('.').map_or(file, |(stem, _)| stem).to_ascii_lowercase();
    if let Some(def) = defs.get(&stem) {
        return Ok(def.clone());
    }
    let def = Rc::new(read_movie(assets, &stem)?);
    defs.insert(stem, def.clone());
    Ok(def)
}

fn read_movie(assets: &mut WadImages, stem: &str) -> Result<MovieDef, String> {
    let bytes = assets.movie(stem)?;
    MovieDef::read(&bytes).map_err(|e| format!("{stem}: {e}"))
}

/// One movie's script failing reaches that script and nothing else of the frame. The movies are made here; the
/// stage they run on reads its fonts and strings from the game's data.
#[cfg(all(test, feature = "retail"))]
mod movie_failures {
    use super::*;
    use mercs2_formats::gfx_def::{Control, Timeline};
    use mercs2_ui::WidgetKind;

    /// A jump to itself: the player's action budget ends it, and no opcode the player lacks is needed.
    const RUNAWAY: [u8; 5] = [0x99, 2, 0, 0xFB, 0xFF];
    const BUDGET: &str = "a script ran past the action budget";
    /// One step of a 30 frames a second movie, in seconds.
    const STEP: f32 = 0.04;

    fn fscommand(command: &str, argument: &str) -> Vec<u8> {
        let body = [format!("FSCommand:{command}").as_bytes(), &[0], argument.as_bytes(), &[0]].concat();
        let mut code = vec![0x83];
        code.extend((body.len() as u16).to_le_bytes());
        code.extend(body);
        code
    }

    /// `function <name>() { <body> }`.
    fn function(name: &str, body: &[u8]) -> Vec<u8> {
        let head = [name.as_bytes(), &[0, 0, 0], &(body.len() as u16).to_le_bytes()].concat();
        let mut code = vec![0x9B];
        code.extend((head.len() as u16).to_le_bytes());
        code.extend(head);
        code.extend(body);
        code
    }

    struct Scene {
        stage: FlashStage,
        host: Host,
        script: Rc<ScriptHost>,
    }

    impl Scene {
        fn new() -> Scene {
            let vz = mercs2_formats::game_paths::local_config_vz_wad(&std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"));
            let vz = vz.to_str().expect("a UTF-8 path").to_string();
            let wads = crate::shell::shell_wads(&vz).expect("the shell's WADs");
            Scene {
                stage: FlashStage::open(&wads, "english").expect("the stage"),
                host: Rc::new(RefCell::new(GameScriptHost::new("vz"))),
                script: Rc::new(ScriptHost::bare().expect("a script host")),
            }
        }

        /// A widget asking for a movie whose frames run `frames`.
        fn open(&mut self, name: &str, frames: [Vec<u8>; 3]) -> u64 {
            let mut def = MovieDef { stage: [0, 25600, 0, 14400], frame_rate: 30.0, ..MovieDef::default() };
            let frames = frames.into_iter().map(|code| if code.is_empty() { vec![] } else { vec![Control::Action(code)] }).collect();
            def.timeline = Timeline { declared_frames: 3, frames, ..Timeline::default() };
            self.stage.defs.insert(name.to_string(), Rc::new(def));
            let mut host = self.host.borrow_mut();
            let widget = host.widgets().create(WidgetKind::Flash);
            host.widgets().request_flash(widget, FlashRequest::Open { file: Some(format!("{name}.swf")), done: None });
            host.widgets().get_mut(widget).and_then(|w| w.flash.as_mut()).expect("a flash widget").swf = format!("{name}.swf");
            widget
        }

        fn ask(&mut self, widget: u64, request: FlashRequest) {
            self.host.borrow_mut().widgets().request_flash(widget, request);
        }

        fn advance(&mut self) -> Result<(), String> {
            self.stage.advance(&self.host, &self.script, STEP, Pointer::default())
        }

        fn frame(&self, widget: u64) -> u16 {
            let movie = &self.stage.movies[&widget].player.movie;
            movie.clip(movie.root).expect("a root").frame
        }

        /// The PDA map placing blips on a movie that is not there: its driver, when it runs, goes back to waiting.
        fn arm_the_map(&mut self) {
            let mut host = self.host.borrow_mut();
            let holds_no_movie = host.widgets().create(WidgetKind::Flash);
            let map = host.widgets().pda_map();
            map.register(holds_no_movie);
            map.state = 2;
        }

        fn map_state(&self) -> u32 {
            self.host.borrow().widgets_ref().pda_map_ref().state
        }

        fn commands(&mut self) -> Vec<(u64, String, String)> {
            self.stage.take_commands()
        }
    }

    /// The movie's second and third frames send `command` and then fail.
    fn failing() -> [Vec<u8>; 3] {
        let frame = [fscommand("Sound.Play", "before"), RUNAWAY.to_vec()].concat();
        [vec![], frame.clone(), frame]
    }

    fn healthy() -> [Vec<u8>; 3] {
        [vec![], fscommand("Sound.Play", "after"), vec![]]
    }

    fn sound(widget: u64, cue: &str) -> (u64, String, String) {
        (widget, "Sound.Play".to_string(), cue.to_string())
    }

    #[test]
    fn a_failing_movie_leaves_the_rest_of_the_frame_to_run() {
        let mut scene = Scene::new();
        let broken = scene.open("broken", failing());
        let topbar = scene.open("topbar", healthy());
        assert!(broken < topbar, "the failing movie steps first");
        scene.arm_the_map();
        scene.advance().expect("a script's failure is not the frame's");
        assert_eq!(scene.frame(topbar), 1, "the second movie advanced");
        assert_eq!(scene.commands(), [sound(broken, "before"), sound(topbar, "after")], "both movies' commands are served");
        assert_eq!(scene.map_state(), 1, "the map driver ran");
        let once = vec![("broken.swf".to_string(), BUDGET.to_string())];
        assert_eq!(scene.stage.movie_errors(), once);
        scene.advance().expect("nor on the next frame");
        assert_eq!(scene.frame(broken), 2, "the failing movie goes on stepping");
        assert_eq!(scene.commands(), [sound(broken, "before")]);
        assert_eq!(scene.stage.movie_errors(), once, "a failure that repeats is recorded once");
        let described = scene.stage.describe(scene.host.borrow().widgets_ref());
        assert!(described.contains(&format!("error in broken.swf: {BUDGET}")), "{described:?}");
    }

    #[test]
    fn the_map_driver_runs_after_a_topbar_that_failed() {
        let mut scene = Scene::new();
        let topbar = scene.open("topbar", failing());
        scene.arm_the_map();
        scene.advance().expect("a script's failure is not the frame's");
        assert_eq!(scene.commands(), [sound(topbar, "before")]);
        assert_eq!(scene.map_state(), 1, "the map driver ran");
    }

    #[test]
    fn a_failing_call_leaves_the_later_requests() {
        let mut scene = Scene::new();
        let broken = scene.open("broken", [function("f", &RUNAWAY), vec![], vec![]]);
        let good = scene.open("good", [function("g", &fscommand("Sound.Play", "asked")), vec![], vec![]]);
        scene.ask(broken, FlashRequest::Invoke { name: "f".into(), args: vec![] });
        scene.ask(good, FlashRequest::Invoke { name: "g".into(), args: vec![] });
        // The calls run as the requests are served, before the movies step.
        scene.advance().expect("a script's failure is not the frame's");
        assert_eq!(scene.stage.movies[&good].player.fscommands, [], "drained by the frame");
        assert_eq!(scene.commands(), [sound(good, "asked")]);
        assert_eq!(scene.stage.movie_errors(), [("broken.swf".to_string(), BUDGET.to_string())]);
    }

    /// `0x0061C5B0` sends each stick with its own `Invoke` and tests neither.
    #[test]
    fn a_failing_stick_leaves_the_other_stick() {
        let mut scene = Scene::new();
        let both = [function("leftAnalog", &RUNAWAY), function("rightAnalog", &fscommand("Sound.Play", "right"))].concat();
        let movie = scene.open("sticks", [both, vec![], vec![]]);
        scene.ask(movie, FlashRequest::Analog { right: false, x: 0.5, y: 0.0 });
        scene.ask(movie, FlashRequest::Analog { right: true, x: 0.5, y: 0.0 });
        scene.advance().expect("a script's failure is not the frame's");
        assert_eq!(scene.commands(), [sound(movie, "right")]);
        assert_eq!(scene.stage.movie_errors(), [("sticks.swf".to_string(), BUDGET.to_string())]);
    }

    #[test]
    fn a_movie_that_fails_as_it_opens_leaves_the_others_open() {
        let mut scene = Scene::new();
        let broken = scene.open("broken", [RUNAWAY.to_vec(), vec![], vec![]]);
        let good = scene.open("good", healthy());
        scene.ask(broken, FlashRequest::Invoke { name: "f".into(), args: vec![] });
        scene.advance().expect("a script's failure is not the frame's, nor is a request the lost movie cannot take");
        assert!(!scene.stage.movies.contains_key(&broken), "the player cannot be made");
        assert_eq!(scene.frame(good), 1);
        assert_eq!(scene.commands(), [sound(good, "after")]);
        assert_eq!(scene.stage.movie_errors(), [("broken.swf".to_string(), BUDGET.to_string())]);
    }

    #[test]
    fn a_file_that_does_not_read_is_answered_after_the_frame() {
        let mut scene = Scene::new();
        {
            let mut host = scene.host.borrow_mut();
            let widget = host.widgets().create(WidgetKind::Flash);
            host.widgets().request_flash(widget, FlashRequest::Open { file: Some("no_such_movie.swf".into()), done: None });
        }
        let good = scene.open("good", healthy());
        assert!(scene.advance().is_err(), "the engine's own error comes back");
        assert_eq!(scene.frame(good), 1, "after the frame ran");
        assert_eq!(scene.commands(), [sound(good, "after")]);
    }

    /// The stage the game makes its loading screen from.
    fn loading_stage() -> FlashStage {
        let vz = mercs2_formats::game_paths::local_config_vz_wad(&std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))).unwrap_or_else(|e| panic!("{e}"));
        let wads = crate::shell::loading_wads(vz.to_str().expect("a UTF-8 path")).expect("the loading screen's WADs");
        FlashStage::open(&wads, "english").expect("the stage")
    }

    /// The shipped movie must wipe in before the loading state's two seconds are up and reach its `close` with no
    /// script failing, whether the load is long or over at once, at the frame times the game runs at.
    #[test]
    fn the_shipped_loading_movie_closes_with_no_script_failing() {
        for (loading_frames, dt) in [(0, STEP), (600, STEP), (600, 1.0 / 60.0), (600, 1.0 / 30.0), (100, 0.1)] {
            let mut stage = loading_stage();
            let mut loading = stage.loading_screen().expect("the loading screen");
            for _ in 0..loading_frames {
                loading.advance(dt).expect("a frame of the load");
            }
            assert!(!loading.closed(), "it stays up until the global exit, {loading_frames} frames of {dt}");
            loading.global_exit().expect("the fade out");
            let closed = (0..600).any(|_| {
                loading.advance(dt).expect("a frame of the fade");
                loading.closed()
            });
            assert!(closed, "it never said close after {loading_frames} frames of load of {dt}");
            assert_eq!(stage.movie_errors(), []);
        }
    }

    /// `0x004B9B0E..0x004B9B30`: past two seconds of loading, a movie that has not said `wipeComplete` is destroyed.
    #[test]
    fn a_movie_that_never_wipes_in_is_destroyed_after_two_seconds_of_loading() {
        let movie = || {
            let mut stage = loading_stage();
            let code = RUNAWAY.to_vec();
            let mut def = MovieDef { stage: [0, 25600, 0, 14400], frame_rate: 30.0, ..MovieDef::default() };
            def.timeline = Timeline { declared_frames: 2, frames: vec![vec![], vec![Control::Action(code)]], ..Timeline::default() };
            stage.defs.insert(LoadingScreen::MOVIE.to_string(), Rc::new(def));
            stage.loading_screen().expect("the loading screen")
        };
        let mut loading = movie();
        for _ in 0..3 {
            loading.advance(0.5).expect("a frame of the load");
        }
        loading.advance(0.5).expect("two seconds exactly");
        assert!(!loading.closed(), "the exe's test is past two seconds, not at them");
        loading.advance(0.5).expect("past them");
        assert!(loading.closed());
        assert!(loading.draw().expect("a draw").items.is_empty());

        // The global exit leaves the loading state, and its clock with it.
        let mut left = movie();
        left.global_exit().expect("the fade out");
        for _ in 0..10 {
            left.advance(0.5).expect("a frame of the fade");
        }
        assert!(!left.closed());
    }

    #[test]
    fn a_failing_loading_movie_still_takes_down_the_screen_it_closed() {
        let mut stage = loading_stage();
        let code = [fscommand("close", ""), RUNAWAY.to_vec()].concat();
        let mut def = MovieDef { stage: [0, 25600, 0, 14400], frame_rate: 30.0, ..MovieDef::default() };
        def.timeline = Timeline { declared_frames: 2, frames: vec![vec![], vec![Control::Action(code)]], ..Timeline::default() };
        stage.defs.insert(LoadingScreen::MOVIE.to_string(), Rc::new(def));
        let mut loading = stage.loading_screen().expect("the loading screen");
        loading.advance(STEP).expect("a script's failure is not the screen's");
        assert!(loading.closed());
        assert_eq!(stage.movie_errors(), [(LoadingScreen::MOVIE.to_string(), BUDGET.to_string())]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_button_table_is_the_jump_table() {
        assert_eq!(key_of(2), 0x28, "pad down is the down arrow");
        assert_eq!(key_of(6), 0x0D, "the confirm button is return");
        assert_eq!(key_of(18), 0, "a button with no key sends key 0");
        assert_eq!(axis_of(5), None, "only the pad and the stick hold an axis");
        assert_eq!(AXIS_KEYS[axis_of(2).unwrap().0][1], key_of(2));
        assert_eq!(AXIS_KEYS[axis_of(9).unwrap().0][0], key_of(9));
    }

    /// `FUN_0061C440`: the bytes at `0xBBC794..0xBBC7AB` are `SP IT FR GR RU EN` (read), picked by the
    /// language index 1, 2, 3, 4, 8 and the rest; the confirm button is swapped only on platform 8.
    #[test]
    fn the_territory_and_the_confirm_button_follow_the_exe() {
        let by_name = |name: &str| crate::startup_config::LANGUAGES.iter().position(|l| *l == name).map(territory);
        assert_eq!(
            ["english", "spanish", "italian", "french", "german", "japanese", "english_uk", "allcaps", "russian"].map(|n| by_name(n).unwrap()),
            ["EN", "SP", "IT", "FR", "GR", "EN", "EN", "EN", "RU"]
        );
        assert_eq!(territory(9), "EN");
        assert!(!confirm_button_reversed(PLATFORM));
        assert!(confirm_button_reversed(8));
    }

    /// `FUN_0060E9C0`: index 8 reads `fonts_ru`, every other `fonts_enext`.
    #[test]
    fn the_font_movie_follows_the_language_index() {
        assert_eq!(font_movie(8), "fonts_ru");
        assert!((0..8).all(|i| font_movie(i) == "fonts_enext"));
    }
}
