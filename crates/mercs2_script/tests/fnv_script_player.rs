//! Job script_player: `Player` bindings of the cinematic mode, the PDA map mode and the detach, against the exe's own
//! bytes. Each test reads the vectors file that `mercs2_probe fn-vectors` wrote for one exe function's spec
//! (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), calls the port's binding through the script host's Lua VM and compares
//! what the exe pushed, and whether it called into the engine, with what the binding did.
//!
//! Regenerate a file with `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --dump
//! <20261021_chris-jacobs-mid-mission.dmp> --out tests/fn_vectors/<va>.vec`.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// Every case of the file, all of which returned.
    pub fn all_returned(v: &Vectors) -> Vec<&Case> {
        assert!(!v.cases.is_empty(), "the vectors file has cases");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "every case must return");
        v.cases.iter().collect()
    }

    /// The little-endian word at byte `off` of a captured block.
    pub fn word_at(block: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(block[off..off + 4].try_into().expect("a word is 4 bytes"))
    }
}

use std::cell::RefCell;
use std::rc::Rc;

use mercs2_formats::fn_vectors::Case;
use mercs2_player::callbacks::CallbackSlot;
use mercs2_player::PlayerWorld;
use mercs2_script::{EngineHost, ScriptHost, SharedHost};
use support::word_at;

/// The host the bindings run over: only the required methods of the trait, the rest keep the trait's defaults.
#[derive(Default)]
struct TestHost {
    guids: Rc<RefCell<mercs2_core::GuidMap>>,
    world: Rc<RefCell<PlayerWorld>>,
}

impl EngineHost for TestHost {
    fn player_world(&mut self) -> Option<std::cell::RefMut<'_, PlayerWorld>> {
        Some(self.world.borrow_mut())
    }
    fn player_world_ref(&self) -> Option<std::cell::Ref<'_, PlayerWorld>> {
        Some(self.world.borrow())
    }
    fn pg_spawn_from_camera(&mut self, _: &mercs2_script::CameraSpawnArgs) -> Result<u64, String> {
        Err("Pg.SpawnFromCamera: this host models no camera".to_string())
    }
    fn pg_find_point_from_camera(&mut self, _: &mercs2_script::CameraPointArgs) -> Result<Option<[f32; 3]>, String> {
        Err("Pg.FindPointFromCamera: this host models no camera".to_string())
    }
    fn log(&mut self, _source: &str, _msg: &str) {}
    fn guids(&self) -> Rc<RefCell<mercs2_core::GuidMap>> {
        self.guids.clone()
    }
    fn object_activation_state(&self, guid: u64) -> Option<u8> {
        self.guids.borrow().state(u32::try_from(guid).ok()?)
    }
    fn object_has_ai_row(&self, _guid: u64) -> bool {
        false
    }
    fn object_ai_agent_live(&self, _guid: u64) -> bool {
        false
    }
    fn object_physics_owner_links(&self, _guid: u64) -> Option<usize> {
        None
    }
    fn object_hibernation_distance(&self, _guid: u64) -> f32 {
        -1.0
    }
    fn get_level_name(&self) -> String {
        "vz".into()
    }
    fn guid_by_name(&mut self, _name: &str) -> u64 {
        0
    }
    fn pg_spawn(&mut self, _spawn: &mercs2_script::SpawnArgs) -> Result<u64, String> {
        Ok(1)
    }
    fn object_set_name(&mut self, _guid: u64, _name: &str) {}
    fn object_set_position(&mut self, _guid: u64, _pos: [f32; 3]) {}
    fn object_set_yaw(&mut self, _guid: u64, _yaw: f32) {}
    fn teleport_hero(&mut self, _pos: [f32; 3]) {}
}

const KEY: u64 = 0x4000_1234;

/// A script host over a one-player world. `P` is that player's handle in Lua, `STRANGER` a handle no player holds.
fn host() -> (ScriptHost, Rc<RefCell<PlayerWorld>>) {
    let world = Rc::new(RefCell::new(PlayerWorld::single_player(KEY)));
    let host: SharedHost = Rc::new(RefCell::new(TestHost { world: world.clone(), ..TestHost::default() }));
    let sh = ScriptHost::bare().expect("bare host");
    sh.register_engine_reported(host).expect("register engine");
    for (name, guid) in [("P", KEY), ("STRANGER", KEY + 1)] {
        let make = sh.lua().create_function(move |_, ()| Ok(mercs2_script::Guid::from(guid))).expect("function");
        sh.lua().globals().set("MAKE", make).expect("global");
        sh.exec(&format!("{name} = MAKE()"), "setup").expect("handle");
    }
    sh.exec("F = function() end", "setup").expect("function");
    (sh, world)
}

/// The Lua source of the argument a stack slot holds: the exe's tag and value word.
fn lua_arg(tag: u32, value: u32, handle: &str) -> String {
    match tag {
        0 => "nil".to_string(),
        1 => (value != 0).to_string(),
        2 => handle.to_string(),
        3 => format!("{:?}", f64::from(f32::from_bits(value))),
        6 => "F".to_string(),
        _ => "{}".to_string(),
    }
}

/// The arguments on the exe's stack of one case: `L` is the first input (base `+0xC`, top `+8`), `stk` the third, the first
/// argument at `+0x40`. The handle argument becomes `handle`.
fn lua_args(c: &Case, handle: &str) -> String {
    let count = (word_at(&c.inputs[0], 8) - word_at(&c.inputs[0], 12)) as usize / 8;
    assert!(count <= 3, "case {}: the specs give at most three arguments", c.index);
    let stk = &c.inputs[2];
    (0..count).map(|i| lua_arg(word_at(stk, 0x44 + 8 * i), word_at(stk, 0x40 + 8 * i), handle)).collect::<Vec<_>>().join(",")
}

/// What the exe pushed: the `(value, tag)` pair at the top the call came with, or `None` when it returned no value.
fn pushed(c: &Case) -> Option<(u32, u32)> {
    let (top_in, top_out) = (word_at(&c.inputs[0], 8), word_at(&c.outputs[1], 8));
    if word_at(&c.outputs[0], 0) == 0 {
        assert_eq!(top_out, top_in, "case {}: nothing pushed", c.index);
        return None;
    }
    assert_eq!(word_at(&c.outputs[0], 0), 1, "case {}: one value", c.index);
    assert_eq!(top_out, top_in + 8, "case {}: one value pushed", c.index);
    let at = (top_in - word_at(&c.inputs[0], 12)) as usize + 0x40;
    Some((word_at(&c.outputs[2], at), word_at(&c.outputs[2], at + 4)))
}

/// The calls a row recorded, as `(stub index, argument words)`; `arity[i]` is stub `i`'s argument count.
fn calls(block: &[u8], arity: &[usize]) -> Vec<(u32, Vec<u32>)> {
    let count = word_at(block, 0) as usize;
    assert!(count <= 8, "a binding makes few calls");
    let mut at = 4;
    let mut out = Vec::new();
    for _ in 0..count {
        let stub = word_at(block, at);
        let n = arity[stub as usize];
        out.push((stub, (0..n).map(|i| word_at(block, at + 8 + 4 * i)).collect()));
        at += 8 + 4 * n;
    }
    assert_eq!(at, block.len(), "the recorded calls' layout");
    out
}

/// Call `name(args)` on the port and check it answers what the exe pushed.
fn same_answer(sh: &ScriptHost, name: &str, args: &str, exe: Option<(u32, u32)>, case: u32) {
    let call = format!("Player.{name}({args})");
    let got: String = sh
        .eval(&format!("local function f(...) return select('#', ...) .. ':' .. tostring((...)) end return f({call})"))
        .unwrap_or_else(|e| panic!("case {case}: {call}: {e}"));
    let want = match exe {
        None => "0:nil".to_string(),
        Some((_, 0)) => "1:nil".to_string(),
        Some((word, 1)) => format!("1:{}", word != 0),
        other => panic!("case {case}: an answer of an unexpected tag {other:?}"),
    };
    assert_eq!(got, want, "case {case}: {call}");
}

/// The rows of one cfunc vectors file whose only engine effect is a callback: the port answers as the exe does.
fn answers(text: &str, function: &str, name: &str, resolves: bool) {
    let v = support::load(text, function);
    let (mut trued, mut nilled) = (0, 0);
    for c in support::all_returned(&v) {
        let (sh, _world) = host();
        let exe = pushed(c);
        same_answer(&sh, name, &lua_args(c, if resolves { "P" } else { "STRANGER" }), exe, c.index);
        match exe {
            Some((_, 1)) => trued += 1,
            _ => nilled += 1,
        }
    }
    assert!(trued + nilled == v.cases.len() && (trued > 0 || nilled > 0));
}

/// `0x006A22B0` (body `0x2475740`): the mode at `+0x1B4` is made only by "on" with none; "off", and "on" with one, leave
/// none. The port's `cinematic_depth` is non-zero exactly where the exe's word is, after the same starting state. The exe
/// writes no other word of the player, and calls what that change needs: enter `0x006A0570` for a mode made, release
/// `0x006A05B0` with the old mode for one released, then `0x006A1BE0`; nothing where there is no change.
#[test]
fn fn_006a22b0_cinematic_mode_on_while_on_releases_it() {
    let v = support::load(include_str!("fn_vectors/006a22b0.vec"), "0x006a22b0");
    let (mut released_by_on, mut made) = (0, 0);
    let mut players = std::collections::BTreeSet::new();
    for c in support::all_returned(&v) {
        // inputs: player, on, flag, a, b; outputs: player, calls.
        let mode = word_at(&c.inputs[0], 0x1b4);
        let existed = mode != 0;
        let on = word_at(&c.inputs[1], 0) as u8 != 0;
        let exists = word_at(&c.outputs[0], 0x1b4) != 0;
        let (sh, world) = host();
        world.borrow_mut().roster.by_guid_mut(KEY).expect("the player").cinematic_depth = i32::from(existed);
        sh.exec(&format!("Player.SetCinematicMode(P, {on})"), "case").expect("call");
        let port: bool = sh.eval("return Player.InCinematicMode(P)").expect("eval");
        assert_eq!(port, exists, "case {}: existed {existed}, on {on}", c.index);

        let mut others = c.outputs[0].clone();
        others[0x1b4..0x1b8].copy_from_slice(&c.inputs[0][0x1b4..0x1b8]);
        assert_eq!(others, c.inputs[0], "case {}: no other word of the player is written", c.index);

        let mut got = calls(&c.outputs[1], &[1, 2, 1]);
        for (_, args) in &mut got {
            players.insert(args.remove(0));
        }
        let want = match (existed, port) {
            (false, true) => vec![(0, vec![]), (2, vec![])],
            (true, false) => vec![(1, vec![mode]), (2, vec![])],
            _ => vec![],
        };
        assert_eq!(got, want, "case {}: the engine calls", c.index);

        released_by_on += usize::from(on && existed && !exists);
        made += usize::from(!existed && exists);
    }
    assert_eq!(players.len(), 1, "every call gets the one player");
    assert!(released_by_on > 0 && made > 0, "both sides of the toggle are reached");
}

/// The rows of one `0x005DBEE0` file: the answer, whether `0x006A22B0` runs, and the flag it gets.
fn cinematic_rows(text: &str, resolves: bool) {
    let v = support::load(text, "0x005dbee0");
    let (mut called, mut not_called) = (0, 0);
    for c in support::all_returned(&v) {
        let handle = if resolves { "P" } else { "STRANGER" };
        let args = lua_args(c, handle);
        let exe_calls = calls(&c.outputs[3], &[2, 5]);
        let engine = exe_calls.iter().find(|(stub, _)| *stub == 1).map(|(_, a)| a[0] as u8 != 0);
        let (sh, world) = host();
        // With the engine call, start with no mode: it then exists exactly when the flag is true (from the mode existing,
        // both flags release it). Without the call, start with one: a call with either flag would release it.
        let start = engine.is_none();
        world.borrow_mut().roster.by_guid_mut(KEY).expect("the player").cinematic_depth = i32::from(start);
        same_answer(&sh, "SetCinematicMode", &args, pushed(c), c.index);
        let after = world.borrow().roster.by_guid(KEY).expect("the player").cinematic_depth;
        match engine {
            Some(on) => {
                assert_eq!(after != 0, on, "case {}: the flag given to 0x006A22B0", c.index);
                called += 1;
            }
            None => {
                assert_eq!(after != 0, start, "case {}: nothing is changed", c.index);
                not_called += 1;
            }
        }
    }
    assert!(if resolves { called > 0 && not_called > 0 } else { called == 0 && not_called > 0 });
}

/// `0x005DBEE0`, `Player.SetCinematicMode`, the player resolves: true and `0x006A22B0` with the flag argument 2 gives
/// (nil false, unreadable true); a first argument that is no handle answers one nil.
#[test]
fn fn_005dbee0_set_cinematic_mode_player_resolves() {
    cinematic_rows(include_str!("fn_vectors/005dbee0.vec"), true);
}

/// `0x005DBEE0` for a handle no player holds: one nil, nothing done.
#[test]
fn fn_005dbee0_nores_set_cinematic_mode_player_does_not_resolve() {
    cinematic_rows(include_str!("fn_vectors/005dbee0_nores.vec"), false);
}

/// The rows of one `0x005DB780` file: the answer, and map mode engaged or torn down exactly where `0x006A1EC0` runs.
fn map_mode_rows(text: &str, resolves: bool) {
    let v = support::load(text, "0x005db780");
    let (mut called, mut not_called) = (0, 0);
    for c in support::all_returned(&v) {
        let args = lua_args(c, if resolves { "P" } else { "STRANGER" });
        let exe_calls = calls(&c.outputs[3], &[2, 7]);
        let engine = exe_calls.iter().find(|(stub, _)| *stub == 1).map(|(_, a)| a[0] as u8 != 0);
        let (sh, world) = host();
        let start = engine == Some(false);
        {
            // The mode is on exactly while its object exists (`[player+0x1A8] != 0`), and `0x006A1EC0` tears down only an
            // object that exists (`0x006A1FB9`): a started mode is given both.
            let mut w = world.borrow_mut();
            let p = w.roster.by_guid_mut(KEY).expect("the player");
            p.pda_map.exists = start;
            p.pda_map.active = start;
        }
        // The exe's third argument here is a boolean, which its vector reader does not read (the centre stays the
        // default); the port is given the two arguments it reads.
        let args: Vec<&str> = args.split(',').take(2).collect();
        same_answer(&sh, "SetPDAMapMode", &args.join(","), pushed(c), c.index);
        let after = world.borrow().roster.by_guid(KEY).expect("the player").pda_map.active;
        match engine {
            Some(on) => {
                assert_eq!(after, on, "case {}: engaged or torn down", c.index);
                called += 1;
            }
            None => {
                assert_eq!(after, start, "case {}: nothing is changed", c.index);
                not_called += 1;
            }
        }
    }
    assert!(if resolves { called > 0 && not_called > 0 } else { called == 0 && not_called > 0 });
}

/// `0x005DB780`, `Player.SetPDAMapMode`, the player resolves.
#[test]
fn fn_005db780_set_pda_map_mode_player_resolves() {
    map_mode_rows(include_str!("fn_vectors/005db780.vec"), true);
}

/// `0x005DB780` for a handle no player holds: one nil, nothing done.
#[test]
fn fn_005db780_nores_set_pda_map_mode_player_does_not_resolve() {
    map_mode_rows(include_str!("fn_vectors/005db780_nores.vec"), false);
}

/// `0x005DB1E0`, `Player.SetPDAMapModeCallback`, on a player with no map-mode object: the exe answers true. The port
/// answers the same; whether it stores is not compared (it stores, the exe does not without the object).
#[test]
fn fn_005db1e0_set_pda_map_mode_callback_answer() {
    answers(include_str!("fn_vectors/005db1e0.vec"), "0x005db1e0", "SetPDAMapModeCallback", true);
}

/// `0x005DB1E0` when the function reader `0x005A0560` answers 0: one nil, and nothing is registered.
#[test]
fn fn_005db1e0_noref_set_pda_map_mode_callback_without_a_function() {
    let v = support::load(include_str!("fn_vectors/005db1e0_noref.vec"), "0x005db1e0");
    for c in support::all_returned(&v) {
        let (sh, world) = host();
        let args = lua_args(c, "P");
        assert!(!args.ends_with('F'), "case {}: the third argument is no function: {args}", c.index);
        same_answer(&sh, "SetPDAMapModeCallback", &args, pushed(c), c.index);
        assert_eq!(world.borrow().callbacks.bound_count(), 0, "case {}", c.index);
    }
}

/// `0x005DB340`, `Player.SetPDAMapModeCancelCallback`: the answers.
#[test]
fn fn_005db340_set_pda_map_mode_cancel_callback_answer() {
    answers(include_str!("fn_vectors/005db340.vec"), "0x005db340", "SetPDAMapModeCancelCallback", true);
}

/// `0x005DB470`, `Player.RequestPDAMapModeExit`, on a player with no map-mode object: true, or one nil for no handle.
#[test]
fn fn_005db470_request_pda_map_mode_exit_answer() {
    answers(include_str!("fn_vectors/005db470.vec"), "0x005db470", "RequestPDAMapModeExit", true);
}

/// `0x005DB5A0`, `Player.RequestPDAMapModeCancel`: true, or one nil for no handle.
#[test]
fn fn_005db5a0_request_pda_map_mode_cancel_answer() {
    answers(include_str!("fn_vectors/005db5a0.vec"), "0x005db5a0", "RequestPDAMapModeCancel", true);
}

/// The rows of a cfunc file whose function reader `0x005A0560` answers 0: one nil, and nothing is registered.
fn without_a_function(text: &str, function: &str, name: &str) {
    let v = support::load(text, function);
    for c in support::all_returned(&v) {
        let (sh, world) = host();
        world.borrow_mut().roster.by_guid_mut(KEY).expect("the player").pda_map.active = true;
        let args = lua_args(c, "P");
        assert!(!args.ends_with('F'), "case {}: argument 2 is no function: {args}", c.index);
        same_answer(&sh, name, &args, pushed(c), c.index);
        assert_eq!(world.borrow().callbacks.bound_count(), 0, "case {}", c.index);
        assert!(world.borrow().roster.by_guid(KEY).expect("the player").pda_map.active, "case {}", c.index);
    }
}

/// `0x005DB340` without a function.
#[test]
fn fn_005db340_noref_set_pda_map_mode_cancel_callback_without_a_function() {
    without_a_function(include_str!("fn_vectors/005db340_noref.vec"), "0x005db340", "SetPDAMapModeCancelCallback");
}

/// `0x005DB470` without a function: the mode is not closed.
#[test]
fn fn_005db470_noref_request_pda_map_mode_exit_without_a_function() {
    without_a_function(include_str!("fn_vectors/005db470_noref.vec"), "0x005db470", "RequestPDAMapModeExit");
}

/// What the callback setters and the two requests leave behind on the port, which the answers above do not show. The
/// boolean picks the pair the exe stores to (`+0x30` for false, `+0x38` for true, `0x005DB2F2..0x005DB2FD`), the cancel
/// pair is `+0x40` (`0x005DB42E`), and the exit request stores into the `+0x38` pair (`0x005DB55E`). The port fires the
/// stored callback at the request; the exe sets a flag (`+0x48`, `+0x49`) the mode's update reads.
#[test]
fn callback_slots_and_requests() {
    let pda = |world: &Rc<RefCell<PlayerWorld>>| world.borrow().roster.by_guid(KEY).expect("the player").pda_map.active;
    for (flag, want, other) in [
        ("true", CallbackSlot::PdaMapMode(0), CallbackSlot::PdaMapModeUpdate(0)),
        ("false", CallbackSlot::PdaMapModeUpdate(0), CallbackSlot::PdaMapMode(0)),
    ] {
        let (sh, world) = host();
        sh.exec(&format!("Player.SetPDAMapModeCallback(P, {flag}, F)"), "set").expect("set");
        let w = world.borrow();
        assert!(w.callbacks.bound_to(want).is_some(), "{flag}");
        assert!(w.callbacks.bound_to(other).is_none(), "{flag}");
    }

    let (sh, world) = host();
    sh.exec("Player.SetPDAMapMode(P, true) Player.SetPDAMapModeCancelCallback(P, F) Player.RequestPDAMapModeCancel(P)", "cancel")
        .expect("cancel");
    assert!(!pda(&world), "the cancel request closed the mode");
    let id = world.borrow().callbacks.bound_to(CallbackSlot::PdaMapModeCancel(0)).expect("bound");
    let fired: Vec<_> = world.borrow_mut().callbacks.take_fires().iter().map(|f| f.id).collect();
    assert_eq!(fired, vec![id]);

    let (sh, world) = host();
    sh.exec("Player.SetPDAMapMode(P, true) Player.RequestPDAMapModeExit(P, F)", "exit").expect("exit");
    assert!(!pda(&world), "the exit request closed the mode");
    let id = world.borrow().callbacks.bound_to(CallbackSlot::PdaMapMode(0)).expect("bound");
    let fired: Vec<_> = world.borrow_mut().callbacks.take_fires().iter().map(|f| f.id).collect();
    assert_eq!(fired, vec![id]);
}

/// Give slots 0 and 1 a record with a character, and call `DetachFromCharacter(args)`; answers the slots detached.
fn detach(sh: &ScriptHost, world: &Rc<RefCell<PlayerWorld>>, args: &str, exe: Option<(u32, u32)>, case: u32) -> Vec<u32> {
    {
        let mut w = world.borrow_mut();
        w.roster.create(1, || KEY + 2);
        for slot in 0..2 {
            let guid = w.roster.get(slot).expect("record").guid;
            w.roster.by_guid_mut(guid).expect("record").character = 100 + u64::from(slot);
        }
    }
    same_answer(sh, "DetachFromCharacter", args, exe, case);
    let w = world.borrow();
    (0..2).filter(|&slot| w.roster.get(slot).expect("record").character == 0).collect()
}

/// `0x005DE5D0`, `Player.DetachFromCharacter`: one nil always; the slot the exe looks up with `0x006CDAF0` is the slot
/// the port detaches, and an argument `0x0059F820` does not read detaches none.
#[test]
fn fn_005de5d0_detach_from_character() {
    let v = support::load(include_str!("fn_vectors/005de5d0.vec"), "0x005de5d0");
    let (mut detached, mut none) = (0, 0);
    for c in support::all_returned(&v) {
        let exe_calls = calls(&c.outputs[3], &[1, 2]);
        let slot = exe_calls.iter().find(|(stub, _)| *stub == 0).map(|(_, a)| a[0]);
        let (sh, world) = host();
        let got = detach(&sh, &world, &lua_args(c, "P"), pushed(c), c.index);
        match slot {
            Some(slot) => {
                assert_eq!(got, vec![slot], "case {}", c.index);
                detached += 1;
            }
            None => {
                assert!(got.is_empty(), "case {}: nothing detached", c.index);
                none += 1;
            }
        }
    }
    assert!(detached > 0 && none > 0);
}

/// `0x005DE5D0` with no argument: one nil, and no slot is detached.
#[test]
fn fn_005de5d0_n0_detach_from_character_without_an_argument() {
    let v = support::load(include_str!("fn_vectors/005de5d0_n0.vec"), "0x005de5d0");
    for c in support::all_returned(&v) {
        assert!(calls(&c.outputs[3], &[1, 2]).is_empty(), "case {}: the exe calls nothing", c.index);
        let (sh, world) = host();
        assert!(detach(&sh, &world, "", pushed(c), c.index).is_empty(), "case {}", c.index);
    }
}

/// The shipped call shapes, which the specs' three stack slots do not hold: the hijack's `(player, true, true)`
/// (`mrxactionhijack.lua:914`), the briefing's five arguments (`mrxbriefing.lua:2683`), the satellite designator's nine
/// (`mrxsupportdesignatorsatellite.lua:77`) and two callbacks with a context table (`:78`, `:80`), and the exit request
/// (`mrxguisatellite.lua:609`) while the mode is active. Each answers true and registers or changes what it names. A
/// numeric string is a slot to `0x0059F820` (tag 4, `0x0059F861`).
#[test]
fn shipped_call_shapes() {
    let (sh, world) = host();
    let is_true = |call: &str| {
        let got: bool = sh.eval(&format!("return {call} == true")).unwrap_or_else(|e| panic!("{call}: {e}"));
        assert!(got, "{call}");
    };
    is_true("Player.SetCinematicMode(P, true, true)");
    is_true("Player.SetCinematicMode(P, false)");
    is_true("Player.SetCinematicMode(P, true, 'Bone_Attach_Root', 0, true)");
    assert_eq!(world.borrow().roster.by_guid(KEY).expect("the player").cinematic_depth, 1);
    is_true("Player.SetPDAMapMode(P, true, 10, 25, -5, 120, 3, 7, true)");
    let map = world.borrow().roster.by_guid(KEY).expect("the player").pda_map;
    assert_eq!((map.active, map.centre, map.radius, map.zoom_below, map.zoom_above, map.minigame), (true, [10.0, 25.0, -5.0], 120.0, 3.0, 7.0, true));
    is_true("Player.SetPDAMapModeCallback(P, true, F, {1})");
    is_true("Player.SetPDAMapModeCancelCallback(P, F, {1})");
    is_true("Player.RequestPDAMapModeExit(P, F, {1})");
    {
        let w = world.borrow();
        assert!(w.callbacks.bound_to(CallbackSlot::PdaMapMode(0)).is_some());
        assert!(w.callbacks.bound_to(CallbackSlot::PdaMapModeCancel(0)).is_some());
        assert!(!w.roster.by_guid(KEY).expect("the player").pda_map.active, "the exit request closed the mode");
    }
    is_true("Player.RequestPDAMapModeCancel(P)");
    is_true("Player.SetPDAMapMode(P, false)");
    let (sh, world) = host();
    assert_eq!(detach(&sh, &world, "'1'", Some((0, 0)), 0), vec![1]);
}
