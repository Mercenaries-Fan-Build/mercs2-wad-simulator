//! `Pg.LoadAsset`'s callback on the shipped scripts and archives ([`mercs2_engine::asset_requests`]).
//!
//! Game-gated: built by the `retail` feature, reads the retail `vz.wad` named by `MERCS2_GAME_DIR` or the
//! repo-root `.mercs2-local.toml`, and fails when there is none.
#![cfg(feature = "retail")]

use std::cell::RefCell;
use std::rc::Rc;

use mercs2_engine::asset::AssetSource;
use mercs2_engine::asset_requests;
use mercs2_engine::script_host::{level_script_host, pump_resident, GameScriptHost};
use mercs2_script::ScriptHost;

const DT: f32 = 1.0 / 30.0;

fn assets() -> AssetSource {
    let start = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let path = mercs2_formats::game_paths::vz_wad(start).expect("a retail vz.wad (MERCS2_GAME_DIR)");
    let path = path.to_str().expect("a UTF-8 path").to_string();
    AssetSource::discover(&path, &[]).unwrap_or_else(|e| panic!("{e}"))
}

struct Level {
    host: Rc<RefCell<GameScriptHost>>,
    sh: ScriptHost,
    /// The holds the installed verbs work on; `None` when the requests' callbacks are dropped.
    holds: Option<Rc<RefCell<AssetSource>>>,
}

/// A level host with the asset requests installed, or (`installed` false) with every callback kept from
/// `Pg.LoadAsset`, as the binding that only records the call does.

fn level(installed: bool) -> Level {
    let host = Rc::new(RefCell::new(GameScriptHost::new("vz")));
    // Widgets the scripts make need a display.
    host.borrow_mut().set_display([1280, 720]).expect("a display");
    let sh = level_script_host(host.clone(), assets()).unwrap_or_else(|e| panic!("{e}"));
    let holds = installed.then(|| Rc::new(RefCell::new(assets())));
    if let Some(holds) = &holds {
        asset_requests::install(sh.lua(), holds.clone()).expect("the verbs install");
    }
    // Every request the scripts make, as `name.type`.
    let pass = if installed { ", ..." } else { "" };
    sh.exec(
        &format!(
            r#"__asked = {{}}
               local fLoad = Pg.LoadAsset
               Pg.LoadAsset = function(sName, sType, ...) table.insert(__asked, sName .. "." .. sType); return fLoad(sName, sType{pass}) end"#
        ),
        "@asked",
    )
    .expect("the note installs");
    Level { host, sh, holds }
}

impl Level {
    /// Load the shipped scripts `names` and their DEPS, each at `_MODULES[<name in lower case>]`.
    fn load(&self, names: &[&str]) {
        for name in names {
            self.sh.load_module(name).unwrap_or_else(|e| panic!("{name}: {e:?}"));
        }
    }

    /// Script updates for `seconds`, the asset poll ahead of each.
    fn run(&self, seconds: f32) {
        for _ in 0..(seconds / DT).round() as usize {
            asset_requests::pump(self.sh.lua()).expect("the asset poll");
            pump_resident(&self.sh, &self.host, DT);
        }
    }

    fn asked(&self) -> String {
        self.sh.eval("return table.concat(__asked, ' ')").expect("the requests read back")
    }
}

/// `mrxbriefing.lua`'s `_FileLoaded` for the first contract's briefing with Mattias: what it loads before it
/// calls `_StartSpiel`.
fn open_briefing(l: &Level) {
    l.load(&["MrxBriefing", "MrxUtil", "WifBriefingData"]);
    l.sh.exec(
        r#"local B = _MODULES.mrxbriefing
           _MODULES.mrxutil.GetPrimaryCharacterName = function() return "Mattias" end
           B._sSelectedMission = "AllCon001"
           B._tBriefings = {AllCon001 = {tConfig = _MODULES.wifbriefingdata.AllCon001}}
           B._oStarter = {IsPmcStarter = function() return false end}
           -- This host streams no world and draws no movie: the two waits that need them end at once.
           Player.GetPrimaryCharacter = function() return nil end
           Player.GetSecondaryCharacter = function() return nil end
           B._AddFlashObject = function(_, _, fCallback, tData) _MODULES.mrxutil.CallWithOptionalArgs(fCallback, tData) end
           -- The port's `Sound.LoadTempBank` drops its callback, so the briefing's two VO banks would end at
           -- their 15 s timers; this answers at once and leaves the `Pg` waits alone under test.
           Sound.LoadTempBank = function(_, _, fCallback, tData) _MODULES.mrxutil.CallWithOptionalArgs(fCallback, tData) end
           __started = 0
           B._StartSpiel = function() __started = __started + 1 end
           B._FileLoaded(true)"#,
        "@briefing",
    )
    .expect("the briefing loads");
}

fn pending(l: &Level) -> (i64, i64) {
    l.sh.eval("return __started, _MODULES.mrxbriefing._nLoadPending or 0").expect("the briefing's counter reads")
}

#[test]
fn without_the_callback_a_briefing_never_reaches_its_spiel() {
    let l = level(false);
    open_briefing(&l);
    let asked = l.asked();
    println!("[proof] asked: {asked}");
    for seconds in [1.0, 20.0, 40.0] {
        l.run(seconds);
        let (started, left) = pending(&l);
        println!("[proof] after {seconds} more seconds: _StartSpiel calls {started}, _nLoadPending {left}");
        assert_eq!(started, 0);
    }
    let faces = asked.split(' ').filter(|a| a.ends_with(".facefxanimationset")).count();
    let anims = asked.split(' ').filter(|a| a.ends_with(".animation")).count();
    let (_, left) = pending(&l);
    println!("[proof] {faces} face sets and {anims} animations asked, {left} still waited for");
    assert!(faces > 0 && anims > 0);
    // The face sets and the clips have no 15 s timer behind them: each is still waited for.
    assert_eq!(left, (faces + anims) as i64);
}

#[test]
fn with_the_callback_the_briefing_reaches_its_spiel_on_the_next_update() {
    let l = level(true);
    open_briefing(&l);
    assert_eq!(pending(&l).0, 0, "no callback runs inside the requests");
    l.run(DT);
    println!("[proof] after one update: (_StartSpiel calls, _nLoadPending) {:?}", pending(&l));
    assert_eq!(pending(&l), (1, 0), "asked: {}", l.asked());
    l.run(20.0);
    assert_eq!(pending(&l), (1, 0));
}

#[test]
fn a_boss_starters_face_set_finishes_its_load() {
    let l = level(true);
    l.load(&["MrxStarter", "MrxUtil"]);
    l.sh.exec(
        r#"__loaded = 0
           local o = {sFaceFxSet = "OIL_Job_Briefing_McKinney", IsBoss = function() return false end}
           local S = _MODULES.mrxstarter
           setmetatable(o, {__index = S})
           S.Load(o, function() __loaded = __loaded + 1 end)"#,
        "@starter",
    )
    .expect("the starter loads");
    l.run(DT);
    let loaded: i64 = l.sh.eval("return __loaded").expect("reads");
    assert_eq!(loaded, 1, "asked: {}", l.asked());
}

/// The arguments and order of the callbacks for assets the shipped scripts name, and of their release.
#[test]
fn shipped_assets_call_back_with_their_arguments_in_table_order() {
    let l = level(true);
    let pairs = [
        ("Mercs2Globals", "sounddb"),
        ("Global_Job_Briefing_Mattias", "facefxanimationset"),
        ("all_starter03_job_briefing_idle", "animation"),
        ("player_mattias_job_briefing_spiel_fb", "animation"),
        ("vz_hum_solano", "facefxactor"),
        ("global_weapon_ak47", "model"),
        ("no_such_asset", "animation"),
    ];
    l.sh.exec("__got = {}", "@got").unwrap();
    for (name, ty) in pairs {
        l.sh.exec(
            &format!(
                r#"Pg.LoadAsset("{name}", "{ty}", function(a, b, sName, sType, bOk)
                     table.insert(__got, a .. b .. " " .. sName .. "." .. sType .. " " .. tostring(bOk))
                   end, {{"x", "y"}})"#
            ),
            "@load",
        )
        .unwrap();
    }
    l.run(DT);
    let got: String = l.sh.eval("return table.concat(__got, '\\n')").unwrap();
    let want: Vec<String> = pairs
        .iter()
        .map(|(n, t)| format!("xy {n}.{t} {}", *n != "no_such_asset"))
        .collect();
    assert_eq!(got, want.join("\n"));

    // The release: a hold at priority 3 goes, and the callback says whether any is left.
    let holds = l.holds.as_ref().unwrap();
    let (ty, name) = (
        mercs2_formats::hash::pandemic_hash_m2("animation"),
        mercs2_formats::hash::pandemic_hash_m2("all_starter03_job_briefing_idle"),
    );
    assert_eq!(holds.borrow().held_asset(ty, name), [0, 0, 0, 1]);
    l.sh.exec(
        r#"__got = {}
           local function done(sName, sType, bOk) table.insert(__got, sName .. " " .. tostring(bOk)) end
           Pg.LoadAsset("all_starter03_job_briefing_idle", "animation")
           Pg.UnloadAsset("all_starter03_job_briefing_idle", "animation", done)
           Pg.UnloadAsset("global_weapon_ak47", "model", done)"#,
        "@unload",
    )
    .unwrap();
    l.run(DT);
    let got: String = l.sh.eval("return table.concat(__got, '\\n')").unwrap();
    assert_eq!(got, "all_starter03_job_briefing_idle false\nglobal_weapon_ak47 true");
    assert_eq!(holds.borrow().held_asset(ty, name), [0, 0, 0, 1]);
}

/// A request of the other op cancels a waiting one inside itself; a callback may request again, and a
/// request into a later slot completes in the same poll.
#[test]
fn the_table_cancels_the_other_op_and_runs_requests_its_callbacks_make() {
    let l = level(true);
    l.sh.exec(
        r#"__got = {}
           local function note(s) table.insert(__got, s) end
           Pg.LoadAsset("global_weapon_ak47", "model", function(n, t, ok) note("load " .. tostring(ok)) end)
           Pg.UnloadAsset("global_weapon_ak47", "model", function(n, t, ok) note("unload " .. tostring(ok)) end)
           note("returned")
           Pg.LoadAsset("vz_hum_solano", "facefxactor", function()
             note("first")
             Pg.LoadAsset("global_weapon_ak47", "model", function() note("nested in slot 0") end)
             Pg.LoadAsset("Mercs2Globals", "sounddb", function() note("nested in a later slot") end)
           end)"#,
        "@cancel",
    )
    .unwrap();
    let got = |l: &Level| -> String { l.sh.eval("return table.concat(__got, ', ')").unwrap() };
    // One poll at a time, not a whole script update.
    let poll = || asset_requests::pump(l.sh.lua()).expect("the asset poll");
    assert_eq!(got(&l), "load false, returned");
    poll();
    // Slot 0 holds the unload, slot 1 the actor. The actor's callback runs after slot 0 is free: its
    // first request takes slot 0, already passed, and its second takes slot 1, already passed, so both
    // wait for the next poll.
    assert_eq!(got(&l), "load false, returned, unload true, first");
    poll();
    assert_eq!(got(&l), "load false, returned, unload true, first, nested in slot 0, nested in a later slot");
}

/// The front end's table callback ducks the master volume when the resident boot asked for it
/// (`mrxsoundbootstrap.lua`'s `SetDuckOnGlobalTableLoad(true)`); the next state exit unducks it.
#[test]
fn the_sound_table_callback_ducks_until_the_next_state_exit() {
    let l = level(true);
    l.load(&["MrxSoundCategories"]);
    l.sh.exec(
        r#"local C = _MODULES.mrxsoundcategories
           C.SetDuckOnGlobalTableLoad(true)
           Pg.LoadAsset("Mercs2Globals", "sounddb", C._DuckGlobalTable)"#,
        "@duck",
    )
    .unwrap();
    let volume = || l.host.borrow().audio().borrow().categories.master_volume();
    let before = volume();
    l.run(1.0);
    let ducked = volume();
    l.sh.exec("local C = _MODULES.mrxsoundcategories C.DuckMasterVolume(0.5) C.UnduckMasterVolume(0.5)", "@state").unwrap();
    l.run(1.0);
    println!("[duck] master {before} -> {ducked} -> {}", volume());
    assert_eq!((ducked, volume()), (0.0, 1.0));
}
