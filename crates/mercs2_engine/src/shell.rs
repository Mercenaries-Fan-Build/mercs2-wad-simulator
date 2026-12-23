//! The front end: the scripts `shell.wad` ships, over the Flash widgets.
//!
//! Retail boots the `shell` level into `ShellBootstrap`, which plays the intro movies and enters the
//! shell state; `MrxGuiShell` puts `shell.gfx` on a Flash widget and from there on the movie and the
//! scripts talk to each other. This is the engine's half of that conversation: the game states, the
//! controller events the GUI reads, and the frame order. Starting a game ends the session: retail
//! tears the shell's Lua VM down and boots the level on a new one.

use std::cell::RefCell;
use std::rc::Rc;

use mercs2_gfx::avm::Value;
use mercs2_script::{ScriptHost, SharedHost};

use crate::flash::{FlashDraw, FlashStage};
use crate::gfx_pass::WadImages;
use crate::movie::{MovieDraw, MovieStage};
use crate::scene::FrontLayer;
use crate::script_host::GameScriptHost;

/// How a controller event reaches the GUI: `FUN_004BD670` builds this table and adds it to the list
/// `MrxGuiBase.Run` works through, which hands it to the widget holding the control focus.
const GLUE: &str = r#"
function __shell_input(sKey, nButton)
  local tList = _MODULES.mrxguibase.GetEventListTable()
  tList[#tList + 1] = {EventType = "ControllerInput", [sKey] = nButton}
end
function __shell_character()
  return _MODULES.mrxguishellbootstrap.GetSelectedCharacter()
end
"#;

/// What the session asks of the game.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellExit {
    /// `Sys.StartSingleplayer`, the hero picked for it, and the level and master script the session
    /// had set (`Sys.SetLevelName` / `Sys.SetMasterScriptName`, the globals `FUN_006B3560` starts from).
    NewGame { character: Option<String>, level: String, master: String },
    /// The `LoadSaveGame` FSCommand.
    Load(std::path::PathBuf),
    /// `Sys.RequestGameState("Exiting")`.
    Quit,
}

/// A row of the load-game list, in the order of `addSaveGame`'s arguments (`FUN_00617390`).
#[derive(Clone, Debug)]
pub struct ShellSave {
    pub path: std::path::PathBuf,
    /// `hh:mm:ss | mm/dd/yyyy`.
    pub date: String,
    pub character: u8,
    pub cash: u32,
    pub fuel: u32,
    /// `hh:mm:ss`.
    pub play_time: String,
    pub contract: String,
}

/// The front end's state the exe keeps in globals for the whole process, so a leave's front end finds what the
/// first one left: the session holds it ([`GameScriptHost::shell_latches`]) and hands it on to the next one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShellLatches {
    /// `[0xCFE3A9]`, what `Sys.PlayIntroMovies` answers: the startup config's `PlayIntroMovies` until a game
    /// load clears it (`0x4BC6D0` step 1, `0x4BC744`).
    pub play_intro_movies: bool,
    /// `[0x1175A7C]`: the first load's wait is over. The startup config writes `[0xCFE3AA] == 0` there
    /// (`0x4C3170`); the shell update sets it after `[0xB97744]` seconds (`0x4B8E16`).
    pub first_load_done: bool,
    /// `[0x1175A6C]`: the pad that pressed start; below 0 the shell update looks for one (`0x4B8E55`). 0 in the
    /// image and in every capture; -1 only from the message box arms `0x615D34` / `0x616129`.
    pub start_pad: i32,
    /// `[0x1175FB8]`: the sign-in, 4 once the sign-in check `0x6154B0` ran (`0x61551F`, `0x615435`); 0 in the image.
    pub signin: u32,
    /// `[0x1175FBC]`: the push's tail sent `startShell` (`0x617307`); the unloading's enter clears it (`0x4BB045`).
    pub start_shell_sent: bool,
}

impl ShellLatches {
    /// The image's static values: `[0xCFE3A9]` 1, the others 0.
    pub const IMAGE: ShellLatches = ShellLatches { play_intro_movies: true, first_load_done: false, start_pad: 0, signin: 0, start_shell_sent: false };

    /// The process's values at boot: the image's under what the startup config wrote.
    pub fn at_boot(config: &crate::startup_config::StartupConfig) -> ShellLatches {
        ShellLatches {
            play_intro_movies: config.play_intro_movies(),
            first_load_done: config.byte(0x1175A7C).unwrap_or(0) != 0,
            start_pad: config.dword(0x1175A6C).map_or(0, |p| p as i32),
            signin: 0,
            start_shell_sent: false,
        }
    }
}

/// How far the movie's startup has gone. The order is retail's: `FUN_004B8D60` starts the movie on
/// the shell state's first frame and ignores the controller for its first four seconds; pressing
/// start runs the profile manager (`FUN_006154B0`, then `FUN_00635CF0`), whose last state, after two
/// seconds, lists the saves and calls `startShell` (`FUN_00616CC0`).
#[derive(Clone, Copy, Debug, PartialEq)]
enum Startup {
    WaitingForMovie,
    FirstLoad(f32),
    PressStart,
    SigningIn(f32),
    Running,
}

/// `[0x00B97744]`.
const FIRST_LOAD_SECONDS: f32 = 4.0;
/// `pm+0xA888 >= 2.0` at `0x00635F4F`.
const SIGNIN_SECONDS: f32 = 2.0;

/// The WADs the shell level mounts beside `vz_wad`, the last mounted first: retail mounts `Loading`,
/// `loading-patch`, `shell`, `shell-patch`, `extra`, `English`, `English-patch`, and the stack is
/// last-mounted-wins. A patch is optional; the three the shell cannot run without are not.
pub fn shell_wads(vz_wad: &str) -> Result<Vec<String>, String> {
    let dir = std::path::Path::new(vz_wad).parent().ok_or_else(|| format!("{vz_wad} has no folder"))?;
    let mut out = Vec::new();
    for (name, required) in [
        ("English-patch.wad", false),
        ("English.wad", true),
        ("extra.wad", false),
        ("shell-patch.wad", false),
        ("shell.wad", true),
        ("loading-patch.wad", false),
        ("Loading.wad", true),
    ] {
        let path = dir.join(name);
        if path.is_file() {
            out.push(path.to_string_lossy().into_owned());
        } else if required {
            return Err(format!("the shell needs {}", path.display()));
        }
    }
    Ok(out)
}

/// The WADs the engine's loading screen ([`crate::flash::LoadingScreen`]) reads beside `vz_wad`, the
/// last mounted first: `Loading.wad`, which holds its movie and the fonts, under its optional patch.
pub fn loading_wads(vz_wad: &str) -> Result<Vec<String>, String> {
    let dir = std::path::Path::new(vz_wad).parent().ok_or_else(|| format!("{vz_wad} has no folder"))?;
    let mut out = Vec::new();
    for (name, required) in [("loading-patch.wad", false), ("Loading.wad", true)] {
        let path = dir.join(name);
        if path.is_file() {
            out.push(path.to_string_lossy().into_owned());
        } else if required {
            return Err(format!("the loading screen needs {}", path.display()));
        }
    }
    Ok(out)
}

pub struct Shell {
    /// Shared with the movies' FSCommand handlers, which run Lua from inside a movie.
    script: Rc<ScriptHost>,
    host: Rc<RefCell<GameScriptHost>>,
    flash: FlashStage,
    movies: MovieStage,
    state: Option<String>,
    exit: Option<ShellExit>,
    startup: Startup,
    saves: Vec<ShellSave>,
    /// What the running `preoperation` is for: `saveCompleteContinue` hands it back.
    operation: String,
    audio: Rc<RefCell<crate::audio::AudioEngine>>,
    /// The controller buttons down now.
    held: std::collections::BTreeSet<i64>,
}

/// The buttons whose hold skips movies, as `FUN_004C9740` tests them (`0x004C98AF`): 1, `0x14` and 6
/// ("selection").
const SKIP_BUTTONS: [i64; 3] = [1, 0x14, 6];

impl Shell {
    /// Boot the shell from `wads`, the last mounted first, with `saves` newest first. `data_file` is a
    /// file in the install's `data` folder: its `Movies` folder holds the movies, and `Mercs2.ini`
    /// beside the folder holds the options and whether this is a first run (when no movie skips).
    /// `latches` are the process's front-end globals ([`ShellLatches`]): the boot's, or those the play session left.
    pub fn open(wads: &[String], saves: Vec<ShellSave>, data_file: &str, latches: ShellLatches) -> Result<Shell, String> {
        let movies = movies_dir(data_file)?;
        let first_run = first_run(data_file)?;
        let mut flash = FlashStage::open(wads, "english")?;
        let options = crate::options::Options::load(data_file, flash.strings())?;
        let scripts = flash.images().take_scripts();
        let blocks = flash.images().script_blocks();
        let script = ScriptHost::with_module_source(move |hash| Ok(scripts.get(&hash).cloned()))
            .map_err(|e| format!("shell script host: {e}"))?;
        script.set_script_blocks(blocks).map_err(|e| format!("shell script blocks: {e:?}"))?;
        let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
        // Before any script runs: `Sound.OpenStreamFile` names its files relative to the game folder.
        let game_dir = crate::paths::game_dir_from(data_file).ok_or_else(|| format!("{data_file} is in no game folder, so stream files have nothing to resolve against"))?;
        host.borrow_mut().set_game_dir(game_dir);
        host.borrow_mut().set_shell_latches(latches);
        // Before any script runs: the display the widgets are placed on is the configured one.
        host.borrow_mut().set_display(crate::ini::back_buffer(data_file)?).map_err(|e| format!("shell display: {e}"))?;
        // Before any script runs: the intros start as `ShellBootstrap` loads.
        let movies = MovieStage::new(movies, host.borrow_mut().widgets(), first_run);
        host.borrow_mut().attach_options(options);
        let shared: SharedHost = host.clone();
        script.register_engine(shared).map_err(|e| format!("shell bindings: {e:?}"))?;
        script.exec(GLUE, "@shell_glue").map_err(|e| format!("shell glue: {e:?}"))?;
        // The engine queues `shellbootstrap` itself (pc-v10 `0x4C05E0`–`0x4C05EC`); the first script
        // update runs it and its DEPS closure.
        script.queue_script("shellbootstrap").map_err(|e| format!("ShellBootstrap: {e:?}"))?;
        let audio = host.borrow().audio();
        if !audio.borrow_mut().attach_output_device() {
            println!("[shell] no audio output device: the front end runs silent");
        }
        Ok(Shell {
            script: Rc::new(script),
            host,
            flash,
            movies,
            state: None,
            exit: None,
            startup: Startup::WaitingForMovie,
            saves,
            operation: String::new(),
            audio,
            held: std::collections::BTreeSet::new(),
        })
    }

    /// Read the banks the scripts asked for from the shell's WADs, which completes their loads
    /// (`FUN_00603110`): a soundbank brings its cue table with it.
    fn serve_banks(&mut self) -> Result<(), String> {
        let images = self.flash.images();
        self.audio.borrow_mut().serve_bank_requests(|ty, hash| images.sound_data(ty, hash))
    }

    fn call(&mut self, name: &str, args: &[Value]) -> Result<(), String> {
        self.flash.call_shell(&self.host, name, args)
    }

    fn step_startup(&mut self, dt: f32) -> Result<(), String> {
        match self.startup {
            Startup::WaitingForMovie => {
                let up = self.state.as_deref() == Some("Shell") && self.flash.has_shell(self.host.borrow_mut().widgets());
                if up {
                    for (name, value) in crate::flash::PLATFORM_CALLS {
                        self.call(name, &[Value::Str(value.into())])?;
                    }
                    // 0x4B8D9E: firstTimeLoad([0x1175A7C] == 0); with the first load over its wait is passed (0x4B8DC6)
                    let done = self.host.borrow().shell_latches().first_load_done;
                    self.call("firstTimeLoad", &[Value::Bool(!done)])?;
                    self.startup = if done { Startup::PressStart } else { Startup::FirstLoad(0.0) };
                }
            }
            Startup::FirstLoad(held) if held + dt >= FIRST_LOAD_SECONDS => {
                self.call("firstTimeLoad", &[Value::Bool(false)])?;
                self.latch(|l| l.first_load_done = true);
                self.startup = Startup::PressStart;
            }
            Startup::FirstLoad(held) => self.startup = Startup::FirstLoad(held + dt),
            Startup::PressStart => {
                if self.host.borrow_mut().widgets().take_signin() {
                    // 0x6154B0: the sign-in becomes 4 (0x61551F), disableSave(false), then 0x615330's EnableUsingFakeProfile
                    self.latch(|l| l.signin = 4);
                    self.call("disableSave", &[Value::Bool(false)])?;
                    self.call("EnableUsingFakeProfile", &[Value::Bool(false)])?;
                    self.startup = Startup::SigningIn(0.0);
                }
            }
            Startup::SigningIn(held) if held + dt >= SIGNIN_SECONDS => {
                // The profile manager's last sign-in state (0x635F4F): clearSaveGames(true), 0x6176F0's
                // ProfilesComplete(1), then the push 0x616CC0 (0x635FB0) and its tail
                self.call("clearSaveGames", &[Value::Bool(true)])?;
                self.call("ProfilesComplete", &[Value::Number(1.0)])?;
                let reply = self.host.borrow_mut().signin_profile_push().ok_or("the profile manager's push 0x616CC0: the shell's host holds no options")?;
                let strings = self.flash.strings();
                for (name, args) in reply.invokes {
                    let args = args.into_iter().map(|a| crate::flash::value_of(a, &strings)).collect::<Result<Vec<_>, _>>()?;
                    self.call(name, &args)?;
                }
                for line in reply.unported {
                    println!("[unported] {line}");
                }
                self.push_tail()?;
                self.startup = Startup::Running;
            }
            Startup::SigningIn(held) => self.startup = Startup::SigningIn(held + dt),
            Startup::Running => {}
        }
        Ok(())
    }

    /// The process globals as the front end leaves them for the session it starts.
    pub fn latches(&self) -> ShellLatches {
        self.host.borrow().shell_latches()
    }

    fn latch(&self, f: impl FnOnce(&mut ShellLatches)) {
        let mut l = self.host.borrow().shell_latches();
        f(&mut l);
        self.host.borrow_mut().set_shell_latches(l);
    }

    /// The push's tail `0x6172C1..0x617386` on the front end. `[0x1175FE4]` is 0 in every capture, so the save list
    /// `0x617390` (native `0x4F1446`) runs: a row per save. `startShell(true)` goes when `[0x1175FBC]` is clear and
    /// `[[0x1175CDC]+0x61]` is set, which the mount of the `shell` level sets (`0x4BFABB`); it sets `[0x1175FBC]`.
    /// `autoContinue`'s arm needs `[0x1175A73]`, which the image holds 0 and whose two writers store 0 (`0x6139B9`,
    /// `0x617371`), so it is never taken.
    fn push_tail(&mut self) -> Result<(), String> {
        for (index, save) in self.saves.clone().into_iter().enumerate() {
            self.call(
                "addSaveGame",
                &[
                    Value::Number(index as f64 + 1.0),
                    Value::Str(save.date.into()),
                    Value::Number(save.character as f64),
                    Value::Number(save.cash as f64),
                    Value::Number(save.fuel as f64),
                    Value::Str(save.play_time.into()),
                    Value::Str(save.contract.into()),
                    Value::Bool(false),
                    Value::Number(0.0),
                    Value::Bool(false),
                ],
            )?;
        }
        if !self.host.borrow().shell_latches().start_shell_sent {
            self.latch(|l| l.start_shell_sent = true);
            self.call("startShell", &[Value::Bool(true)])?;
            println!("[unported] 0x0061731C the push's tail: on startShell's answer, [0x1175FDF] and 0x630E30([0x1176018]) choose 0x614050(1, 0) (slot 0x245EA98) (owner: profile and saves); nothing runs");
        }
        Ok(())
    }

    /// Answer the commands that are the engine's own.
    fn answer(&mut self, command: &str, argument: &str) -> Result<(), String> {
        match command {
            // `FUN_00614540`. There is no service to reach, so the answer is the movie's own offline
            // branch: `LTIChoseOnline(2)`, then on to the game.
            "onlineLTIIsConnected" => self.call("LTIProfileOnlinePlay", &[Value::Number(2.0)]),
            // `FUN_00616A90`: `"<operation>,<name>"`, and `preopComplete(true, name)` lets it go on. Before
            // the player has pressed start it does nothing: the movie sends one on its way there.
            "preoperation" if matches!(self.startup, Startup::WaitingForMovie | Startup::FirstLoad(_) | Startup::PressStart) => Ok(()),
            "preoperation" => {
                let name = crate::flash::preoperation_name(argument).to_string();
                self.operation = name.clone();
                self.call("preopComplete", &[Value::Bool(true), Value::Str(name.into())])
            }
            // The profile holds nothing here that a later session reads, so it is saved at once.
            "onlineSaveProfile" => {
                let name = self.operation.clone();
                self.call("saveCompleteContinue", &[Value::Str(name.into())])
            }
            // `0x0060DE80`: a positive number is a row of the list; anything else is the newest.
            "LoadSaveGame" => {
                let row: i64 = argument.trim().parse().map_err(|e| format!("LoadSaveGame({argument}): {e}"))?;
                let index = if row > 0 { row as usize - 1 } else { 0 };
                let save = self.saves.get(index).ok_or_else(|| format!("LoadSaveGame({argument}): {} saves are listed", self.saves.len()))?;
                self.exit = Some(ShellExit::Load(save.path.clone()));
                Ok(())
            }
            "DeleteSaveGame" => Err(format!("DeleteSaveGame({argument}): deleting a save from the menu is not implemented")),
            other => Err(format!("{other} has no engine answer")),
        }
    }

    /// One frame: the game states the scripts asked for, their timers and callbacks, the GUI's events,
    /// then the movies.
    /// `screen` is the surface in pixels: the viewport the widgets are placed on is set to it first.
    pub fn tick(&mut self, dt: f32, pointer: crate::flash::Pointer, screen: [f32; 2]) -> Result<Option<ShellExit>, String> {
        self.host.borrow_mut().set_display([screen[0] as u32, screen[1] as u32]).map_err(|e| format!("shell display: {e}"))?;
        let shared: SharedHost = self.host.clone();
        let states = self.host.borrow_mut().take_pending_game_states();
        for state in states {
            if state == "Exiting" {
                self.exit = Some(ShellExit::Quit);
            }
            if let Some(previous) = self.state.replace(state.clone()) {
                self.change(&previous, "Exit")?;
            }
            self.change(&state, "Enter")?;
        }
        self.serve_banks()?;
        // `FUN_005A1890`: the queued `dynamic_import`s are answered before the event pump.
        self.script.pump_scripts().map_err(|e| format!("script update: {e:?}"))?;
        self.script.pump_events(dt).map_err(|e| format!("event pump: {e:?}"))?;
        self.script.pump_callbacks(&shared, dt).map_err(|e| format!("callback pump: {e:?}"))?;
        self.script.exec("_MODULES.mrxguibase.Run()", "@shell_run").map_err(|e| format!("MrxGuiBase.Run: {e:?}"))?;
        self.flash.advance(&self.host, &self.script, dt, pointer)?;
        // `FUN_004C9740`, every frame: button 1, 20 or 6 held skips the movies (`FUN_00709740`).
        if SKIP_BUTTONS.iter().any(|b| self.held.contains(b)) {
            self.movies.skip(self.host.borrow_mut().widgets());
        }
        self.movies.advance(self.host.borrow_mut().widgets())?;
        self.step_startup(dt)?;
        for (_, command, argument) in self.flash.take_commands() {
            if command.starts_with("Sound.") {
                self.flash.sound(&self.host, &command, &argument);
            } else {
                self.answer(&command, &argument)?;
            }
        }
        self.host.borrow().update_sound_emitters(dt);
        {
            let mut audio = self.audio.borrow_mut();
            audio.tick(dt);
            audio.pump(dt);
        }
        if self.exit.is_none() && self.host.borrow().singleplayer_started() {
            let character = self.script.eval::<Option<String>>("return __shell_character()").map_err(|e| format!("the picked hero: {e:?}"))?;
            let host = self.host.borrow();
            let (level, master) = (mercs2_script::EngineHost::get_level_name(&*host), mercs2_script::EngineHost::sys_master_script_name(&*host));
            self.exit = Some(ShellExit::NewGame { character, level, master });
        }
        Ok(self.exit.clone())
    }

    fn change(&self, state: &str, action: &str) -> Result<(), String> {
        self.script.fire_state_change(state, action).map_err(|e| format!("GameStateChange({state}, {action}): {e:?}"))?;
        // The GUI names the state from its hash (`0x5F0750`): `Sys.RequestGameState("attract")` reaches the widgets
        // as `Attract`. A state it does not name reaches them with the phase alone, as in play.
        let mut args = Vec::new();
        match crate::script_host::gui_state_name(state) {
            Some(name) => args.push(mercs2_script::GuiArg::Str(name.to_string())),
            None => crate::script_host::lua_error(format_args!("GuiGameStateChange: the GUI names no state {state} (0x5F0750 -> 0x4B2A50); its handlers get the phase alone")),
        }
        args.push(mercs2_script::GuiArg::Str(action.to_string()));
        self.script.fire_gui_event(mercs2_script::GuiEvent::GameStateChange, None, &args).map(|_| ()).map_err(|e| format!("GuiGameStateChange({state}, {action}): {e:?}"))
    }

    /// A controller button went down or up.
    pub fn button(&mut self, button: i64, down: bool) -> Result<(), String> {
        // The engine reads held buttons whatever the scripts are doing (the movie skip, in `tick`).
        if down {
            self.held.insert(button);
        } else {
            self.held.remove(&button);
        }
        if matches!(self.startup, Startup::WaitingForMovie | Startup::FirstLoad(_)) {
            return Ok(());
        }
        let key = if down { "ButtonPress" } else { "ButtonReleased" };
        self.script.exec(&format!("__shell_input(\"{key}\", {button})"), "@shell_input").map_err(|e| format!("controller input: {e:?}"))
    }

    /// A key or mouse button went down, by its id in retail's key table. While a rebind on the remap
    /// page waits, it takes the key (`FUN_004FA570`) and says so: the key then goes nowhere else.
    pub fn key_down(&mut self, key: u16) -> Result<bool, String> {
        let mut host = self.host.borrow_mut();
        if !host.capturing_key() {
            return Ok(false);
        }
        host.key_down(key)?;
        Ok(true)
    }

    /// The pads connected, first the one the control pages edit, each with its `Mercs2.ini` section.
    pub fn attach_pads(&mut self, pads: &[crate::controls::Pad]) -> Result<(), String> {
        self.host.borrow_mut().attach_pads(pads)
    }

    /// This frame's inputs held on the first pad, by joystick vocabulary index (`FUN_004FB270`).
    pub fn pad_frame(&mut self, held: &[u8]) -> Result<(), String> {
        self.host.borrow_mut().pad_frame(held)
    }

    /// Call a function of every live movie, as the engine's `Invoke` does, for a probe.
    pub fn call_movies(&mut self, name: &str, args: &[f64]) -> Result<String, String> {
        self.flash.call_all(name, args)
    }

    /// The display's modes `(width, height, refresh Hz)` in the order it reports them, and the
    /// adapter, which the video pages step through and pick presets by.
    pub fn attach_display(&mut self, modes: &[(u32, u32, u32)], device: crate::options::Device) -> Result<(), String> {
        self.host.borrow_mut().attach_display(modes, device)
    }

    /// The display changes the option pages asked for since the last call.
    pub fn take_display_effects(&mut self) -> Vec<crate::options::Effect> {
        self.host.borrow_mut().take_display_effects()
    }

    /// Read a value by path in every live movie, for a probe.
    pub fn get_movies(&mut self, path: &str) -> Result<String, String> {
        self.flash.get_all(path)
    }

    /// Every distinct failure of the movies' scripts, as `(movie, message)`, for a probe or a test:
    /// [`Self::tick`] does not return them.
    pub fn movie_errors(&self) -> Vec<(String, String)> {
        self.flash.movie_errors()
    }

    /// The game state and the live movies, for a probe.
    pub fn describe(&mut self) -> Vec<String> {
        let mut out = vec![format!("state {:?}", self.state)];
        out.extend(self.flash.describe(self.host.borrow_mut().widgets()));
        out
    }

    /// What to draw this frame: the Flash and Bink movies, the images the Flash ones read, and the
    /// order to draw them in, by their widgets' z.
    pub fn draws(&mut self) -> Result<FrontEnd<'_>, String> {
        let tree = self.host.borrow();
        let tree = tree.widgets_ref();
        let flash = self.flash.draws(tree)?;
        let movies = self.movies.draws(tree);
        let mut order: Vec<(i32, FrontLayer)> = flash.iter().enumerate().map(|(i, (z, _))| (*z, FrontLayer::Flash(i))).collect();
        order.extend(movies.iter().enumerate().map(|(i, (z, _))| (*z, FrontLayer::Movie(i))));
        order.sort_by_key(|(z, _)| *z);
        Ok(FrontEnd {
            flash: flash.into_iter().map(|(_, d)| d).collect(),
            movies: movies.into_iter().map(|(_, d)| d).collect(),
            layers: order.into_iter().map(|(_, l)| l).collect(),
            images: self.flash.images(),
        })
    }
}

/// A frame of the front end, ready for [`crate::scene::Scene::prepare_front_end`].
pub struct FrontEnd<'a> {
    pub flash: Vec<FlashDraw>,
    pub movies: Vec<MovieDraw<'a>>,
    pub layers: Vec<FrontLayer>,
    pub images: &'a mut WadImages,
}

/// Whether this is the game's first run: `[Render] FirstRun` of the install's `Mercs2.ini` (beside the
/// `data` folder that holds `vz_wad`), which retail reads once at `0x00753331` with default 1 into the
/// option record ([`crate::options::Record::first_run_done`]).
pub fn first_run(vz_wad: &str) -> Result<bool, String> {
    Ok(!crate::options::Record::load(vz_wad)?.first_run_done)
}

/// The install's `data\Movies` beside `vz_wad`.
pub fn movies_dir(vz_wad: &str) -> Result<std::path::PathBuf, String> {
    let dir = std::path::Path::new(vz_wad).parent().ok_or_else(|| format!("{vz_wad} has no folder"))?.join("Movies");
    if dir.is_dir() {
        Ok(dir)
    } else {
        Err(format!("no movie folder {}", dir.display()))
    }

}
