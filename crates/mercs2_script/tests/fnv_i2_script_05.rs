//! Lane i2_script_05: Lua bindings and helpers against the exe's own bytes. Each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for one exe function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), calls the
//! port's item and compares what the exe pushed or wrote with what the port returned, bit for bit.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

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

    /// The cases that returned, and how many did not: the exe's `fault`, `limit`, `left` and `badstack` rows.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    /// The little-endian word at byte `off` of a captured block.
    pub fn word_at(block: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(block[off..off + 4].try_into().expect("a word is 4 bytes"))
    }
}

use std::cell::RefCell;
use std::rc::Rc;

use mercs2_script::mercs2_luac::rt::{LightUserData, Value};
use mercs2_script::{EngineHost, ScriptHost, SharedHost};

/// The host the bindings run over: only the required methods of the trait, the rest keep the trait's defaults.
#[derive(Default)]
struct TestHost {
    guids: Rc<RefCell<mercs2_core::GuidMap>>,
    /// The net client slots in use, and what was sent to them (slot, message block).
    slots_in_use: Vec<bool>,
    sent: Vec<(u8, [u8; 8])>,
    /// The player world the `Player` bindings read and write.
    world: Rc<RefCell<mercs2_player::PlayerWorld>>,
}

impl EngineHost for TestHost {
    fn player_world(&mut self) -> Option<std::cell::RefMut<'_, mercs2_player::PlayerWorld>> {
        Some(self.world.borrow_mut())
    }
    fn player_world_ref(&self) -> Option<std::cell::Ref<'_, mercs2_player::PlayerWorld>> {
        Some(self.world.borrow())
    }
    fn net_client_slot_in_use(&self, slot: u8) -> bool {
        self.slots_in_use.get(usize::from(slot)).copied().unwrap_or(false)
    }
    fn net_client_send(&mut self, slot: u8, message: [u8; 8]) {
        self.sent.push((slot, message));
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

/// A script host with the bindings installed over the test host.
fn bare_host() -> ScriptHost {
    bare_host_over(Rc::default())
}

/// The same over a player world the test holds.
fn bare_host_over(world: Rc<RefCell<mercs2_player::PlayerWorld>>) -> ScriptHost {
    let host: SharedHost = Rc::new(RefCell::new(TestHost { world, ..TestHost::default() }));
    let sh = ScriptHost::bare().expect("bare host");
    sh.register_engine_reported(host).expect("register engine");
    sh
}

/// `0x005E5830` (`FUN_005e5830`, 124 bytes), `Sys.TimeStampGetElapsed`: a userdata or light-userdata argument holding
/// `{ticks, counter pointer}` answers `(float)(counter - ticks) * [0xF800AC]` as one number; any other argument answers
/// no value. The port holds a stamp as the table `Sys.MainTimeStamp` returns and its counter as the script clock
/// (`drive_clock`): a row with a stamp drives the clock to the exe's counter word, takes the stamp at the exe's ticks word
/// and compares the pushed float. A row whose argument is no stamp passes the port a value of the exe's tag that is no
/// stamp; a light userdata holding NULL (`jz` 0x5E5874) is passed as a NULL light userdata.
///
/// NOT compared with the port: the rows whose stamp has a NULL counter pointer (`jz` 0x5E587B, the exe pushes 0.0). The
/// port's stamp names one of its two clock counters and holds no pointer, so it has no such state; on those rows only the
/// exe's answer is asserted.
#[test]
fn fn_005e5830_time_stamp_get_elapsed() {
    let text = include_str!("fn_vectors/005e5830.vec");
    let v = support::load(text, "0x005e5830");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let sh = bare_host();
    let null = Value::LightUserData(LightUserData(std::ptr::null_mut()));
    sh.lua().globals().set("NULL_STAMP", null).expect("set the NULL light userdata");
    let (mut pushed, mut none, mut null_pointer, mut null_counter) = (0, 0, 0, 0);
    for c in ok {
        // inputs: L, stk, ud, cnt; outputs: eax, L, stk. A NULL `ud` or `cnt` buffer is empty.
        let (stk_in, ud, cnt) = (&c.inputs[1], &c.inputs[2], &c.inputs[3]);
        let tag = support::word_at(stk_in, 0x44);
        let val = support::word_at(stk_in, 0x40);
        let eax = support::word_at(&c.outputs[0], 0);
        let (top_in, top_out) = (support::word_at(&c.inputs[0], 8), support::word_at(&c.outputs[1], 8));
        if eax == 1 {
            assert_eq!(top_out, top_in + 8, "one value pushed, case {}", c.index);
            assert_eq!(support::word_at(&c.outputs[2], 0x4c), 3, "LUA_TNUMBER tag, case {}", c.index);
            let off = if tag == 7 { 0x18 } else { 0 };
            let ticks = support::word_at(ud, off);
            let counter_ptr = support::word_at(ud, off + 4);
            if counter_ptr == 0 {
                assert_ne!(ticks, 0, "the case's ticks tell this branch from `counter - ticks` = 0, case {}", c.index);
                assert_eq!(support::word_at(&c.outputs[2], 0x48), 0, "the exe pushes 0.0, case {}", c.index);
                null_counter += 1;
                continue;
            }
            let counter = support::word_at(cnt, 0);
            sh.drive_clock(ticks, 0);
            sh.exec("STAMP = Sys.MainTimeStamp()", "stamp").expect("stamp");
            sh.drive_clock(counter, 0);
            let n: f64 = sh.eval("return select('#', Sys.TimeStampGetElapsed(STAMP))").expect("eval");
            assert_eq!(n, 1.0, "one value, case {}", c.index);
            let port: f64 = sh.eval("return Sys.TimeStampGetElapsed(STAMP)").expect("eval");
            assert_eq!((port as f32).to_bits(), support::word_at(&c.outputs[2], 0x48), "the pushed float, case {}", c.index);
            pushed += 1;
        } else {
            assert_eq!(eax, 0, "the exe returns 0 values, case {}", c.index);
            assert_eq!(top_out, top_in, "nothing pushed, case {}", c.index);
            let arg = match tag {
                0 => "nil",
                1 => "true",
                3 => "5",
                4 => "'x'",
                6 => "print",
                2 if val == 0 => {
                    null_pointer += 1;
                    "NULL_STAMP"
                }
                _ => "{}",
            };
            let n: f64 = sh.eval(&format!("return select('#', Sys.TimeStampGetElapsed({arg}))")).expect("eval");
            assert_eq!(n, 0.0, "no value for a non-stamp, case {}", c.index);
            none += 1;
        }
    }
    assert!(pushed > 0 && none > 0, "both exits are covered: {pushed} pushed, {none} none");
    assert_eq!((null_pointer, null_counter), (1, 2), "the rows of the two NULL branches");
}

/// `0x005E5830` with no argument (`jnc` 0x5E5842: the nil constant, tag 0): no value, and the stack is left as it was,
/// though its base slot holds a stamp. The port's binding answers no value either.
#[test]
fn fn_005e5830_noarg_time_stamp_get_elapsed() {
    let text = include_str!("fn_vectors/005e5830_noarg.vec");
    let v = support::load(text, "0x005e5830");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let sh = bare_host();
    for c in ok {
        // inputs: L, stk, ud, cnt; outputs: eax, L, stk.
        assert_eq!(support::word_at(&c.outputs[0], 0), 0, "the exe returns 0 values, case {}", c.index);
        assert_eq!(c.outputs[1], c.inputs[0], "the lua_State is not written, case {}", c.index);
        assert_eq!(c.outputs[2], c.inputs[1], "nothing is pushed, case {}", c.index);
        let n: f64 = sh.eval("return select('#', Sys.TimeStampGetElapsed())").expect("eval");
        assert_eq!(n, 0.0, "the binding returns no value, case {}", c.index);
    }
}

/// `0x005E41C0` (`FUN_005e41c0`, 55 bytes), `Sound.RestoreUserMusic`: calls the user-music singleton's vtable slot `+0x48`
/// (`0x6C8210`, a lone `ret`) and returns no value (`eax` 0). The port's binding returns no value either. The spec's state
/// is the singleton after its constructor `0x830640` (guard set, vtable `0xBE1D48`); the guard-clear first-call path is not run.
#[test]
fn fn_005e41c0_restore_user_music_returns_nothing() {
    let text = include_str!("fn_vectors/005e41c0.vec");
    let v = support::load(text, "0x005e41c0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let sh = bare_host();
    for c in ok {
        assert_eq!(support::word_at(&c.outputs[0], 0), 0, "the exe returns 0 values, case {}", c.index);
        let n: f64 = sh.eval("return select('#', Sound.RestoreUserMusic())").expect("eval");
        assert_eq!(n, 0.0, "the binding returns no value, case {}", c.index);
    }
}

/// `0x00700AB0` (`FUN_00700ab0`, 85 bytes): for each of the 64 net client slots in use, the slot's virtual `+0x14` is called
/// with an 8-byte message whose byte at `+4` is the slot index. The spec's slot flags (`+0x10` of each 0x18-byte slot from
/// `+0x11164`) are the port host's `net_client_slot_in_use`; the stub records the exe's calls (`# stub:` layout: a count, then
/// per call the stub index, the return address, the `this` word and the message word and its 8 bytes), and the port's
/// `net_send_to_clients` must send the same messages in the same order.
#[test]
fn fn_00700ab0_net_send_to_clients() {
    let text = include_str!("fn_vectors/00700ab0.vec");
    let v = support::load(text, "0x00700ab0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let (mut total, mut skipped) = (0, 0);
    for c in ok {
        let net = &c.inputs[0];
        let mut host = TestHost { slots_in_use: (0..64).map(|i| support::word_at(net, 0x11174 + 0x18 * i) != 0).collect(), ..TestHost::default() };
        mercs2_script::net_send_to_clients(&mut host);
        let calls = &c.outputs[0];
        let count = support::word_at(calls, 0) as usize;
        assert_eq!(calls.len(), 4 + 24 * count, "the recorded calls' layout, case {}", c.index);
        let exe: Vec<[u8; 8]> = (0..count).map(|k| calls[4 + 24 * k + 16..4 + 24 * k + 24].try_into().expect("8 bytes")).collect();
        let port: Vec<[u8; 8]> = host.sent.iter().map(|(_, m)| *m).collect();
        assert_eq!(port, exe, "the messages sent, in order, case {}", c.index);
        total += count;
        skipped += 64 - count;
    }
    assert!(total > 0 && skipped > 0, "both the in-use and the skipped slot are covered: {total} sent, {skipped} skipped");
}

/// The Lua source of one argument the spec's stack slot holds: `tag` 3 a number (the slot's f32), 4 the string the spec's
/// `str` buffer holds, 0 nil, 1 a boolean, 5 a table.
fn lua_arg(tag: u32, value: u32) -> String {
    match tag {
        0 => "nil".to_string(),
        1 => "true".to_string(),
        3 => {
            let f = f32::from_bits(value);
            if f.is_nan() {
                "(0/0)".to_string()
            } else if f.is_infinite() {
                if f < 0.0 { "(-1/0)".to_string() } else { "(1/0)".to_string() }
            } else {
                format!("{:?}", f64::from(f))
            }
        }
        4 => "'abc'".to_string(),
        _ => "{}".to_string(),
    }
}

/// `0x005E3290` (`FUN_005e3290`, 545 bytes), `Sound.DefineReverbPreset`: reads argument 1 as a number, argument 2 as a
/// name, arguments 3..17 as numbers and keeps none; answers nothing after a good read and one nil after a bad one. The
/// spec's stack slots become the port binding's arguments (tag 3 a number, 4 the string `abc`, 0 nil, 1 a boolean, 5 a
/// table). The row where argument 2 is a number is not in the file (it ends `left` at an import, see the spec).
#[test]
fn fn_005e3290_define_reverb_preset_reads_and_discards() {
    let text = include_str!("fn_vectors/005e3290.vec");
    let v = support::load(text, "0x005e3290");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let sh = bare_host();
    let (mut nothing, mut nil) = (0, 0);
    for c in ok {
        let stk = &c.inputs[3];
        let args: Vec<String> = (0..17).map(|i| lua_arg(support::word_at(stk, 0x44 + 8 * i), support::word_at(stk, 0x40 + 8 * i))).collect();
        let call = format!("Sound.DefineReverbPreset({})", args.join(","));
        let n: f64 = sh.eval(&format!("return select('#', {call})")).expect("eval");
        let eax = support::word_at(&c.outputs[0], 0);
        let (top_in, top_out) = (support::word_at(&c.inputs[0], 8), support::word_at(&c.outputs[1], 8));
        if eax == 0 {
            assert_eq!(top_out, top_in, "nothing pushed, case {}", c.index);
            assert_eq!(n, 0.0, "no value after a good read, case {}", c.index);
            nothing += 1;
        } else {
            assert_eq!(eax, 1, "the exe returns one value, case {}", c.index);
            assert_eq!(top_out, top_in + 8, "one value pushed, case {}", c.index);
            assert_eq!(support::word_at(&c.outputs[2], 0xc8 + 4), 0, "LUA_TNIL tag, case {}", c.index);
            assert_eq!(n, 1.0, "one value after a bad read, case {}", c.index);
            let is_nil: bool = sh.eval(&format!("return {call} == nil")).expect("eval");
            assert!(is_nil, "the value is nil, case {}", c.index);
            nil += 1;
        }
    }
    assert!(nothing > 0 && nil > 0, "both exits are covered: {nothing} good, {nil} bad");
}

/// The Lua source of one `Player.SetSurvivalMode` argument the spec's stack slot holds: `tag` 0 nil, 1 a boolean (true for a
/// non-zero word), 2 the player's handle, 3 a number, 5 a table.
fn survival_arg(tag: u32, value: u32) -> String {
    match tag {
        0 => "nil".to_string(),
        1 => (value != 0).to_string(),
        2 => "MAKEGUID()".to_string(),
        3 => "5".to_string(),
        _ => "{}".to_string(),
    }
}

/// The exe's calls of the stub `0x6A2340` (`setmode`) in a row's recorded calls: `(on, secondary)` bytes. The layout is a
/// count, then per call the stub index, the return address and the stub's argument words: `lookup` two, `setmode` three.
fn setmode_calls(calls: &[u8]) -> Vec<(u8, u8)> {
    let count = support::word_at(calls, 0) as usize;
    let mut at = 4;
    let mut out = Vec::new();
    for _ in 0..count {
        match support::word_at(calls, at) {
            0 => at += 8 + 8,
            _ => {
                out.push((support::word_at(calls, at + 12) as u8, support::word_at(calls, at + 16) as u8));
                at += 8 + 12;
            }
        }
    }
    assert_eq!(at, calls.len(), "the recorded calls' layout");
    out
}

/// The rows of one `Player.SetSurvivalMode` vectors file against the port's binding: the stack's slots become the call's
/// arguments, the port's player is the one the stubbed lookup answers (`resolves`) or a handle no player holds.
fn survival_rows(text: &str, resolves: bool) {
    let v = support::load(text, "0x005dc3b0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let key = 0x4000_1234u64;
    let (mut called, mut nilled, mut trued) = (0, 0, 0);
    for c in ok {
        let stk = &c.inputs[2];
        let (t1, t2, t3) = (support::word_at(stk, 0x44), support::word_at(stk, 0x4c), support::word_at(stk, 0x54));
        let (v2, v3) = (support::word_at(stk, 0x48), support::word_at(stk, 0x50));
        let world = Rc::new(RefCell::new(mercs2_player::PlayerWorld::single_player(key)));
        let sh = bare_host_over(world.clone());
        let handle = if resolves { key } else { key + 1 };
        let make = sh.lua().create_function(move |_, ()| Ok(mercs2_script::Guid::from(handle))).expect("function");
        sh.lua().globals().set("MAKEGUID", make).expect("global");
        let calls = setmode_calls(&c.outputs[3]);
        // A player the exe calls `0x6A2340` for starts in the other state, so the port's change is visible.
        let (on_start, sec_start) = match calls.first() {
            Some(&(on, sec)) => (on == 0, sec == 0),
            None => (true, true),
        };
        {
            let mut w = world.borrow_mut();
            let p = w.roster.by_guid_mut(key).expect("the player");
            p.survival.enabled = on_start;
            p.survival.secondary = sec_start;
        }
        let call = format!("Player.SetSurvivalMode({},{},{})", survival_arg(t1, 0), survival_arg(t2, v2), survival_arg(t3, v3));
        let n: f64 = sh.eval(&format!("return select('#', {call})")).expect("eval");
        assert_eq!(n, 1.0, "one value either way, case {}", c.index);
        assert_eq!(support::word_at(&c.outputs[0], 0), 1, "the exe returns one value, case {}", c.index);
        let (top_in, top_out) = (support::word_at(&c.inputs[0], 8), support::word_at(&c.outputs[1], 8));
        assert_eq!(top_out, top_in + 8, "one value pushed, case {}", c.index);
        let (word, tag) = (support::word_at(&c.outputs[2], 0x58), support::word_at(&c.outputs[2], 0x5c));
        let (state, secondary) = {
            let w = world.borrow();
            let p = w.roster.by_guid(key).expect("the player");
            (p.survival.enabled, p.survival.secondary)
        };
        if let Some(&(on, sec)) = calls.first() {
            assert_eq!((tag, word), (1, 1), "true pushed after the engine call, case {}", c.index);
            let is_true: bool = sh.eval(&format!("return {call} == true")).expect("eval");
            assert!(is_true, "the binding answers true, case {}", c.index);
            assert_eq!((state, secondary), (on != 0, sec != 0), "the player's survival pair, case {}", c.index);
            called += 1;
            trued += 1;
        } else {
            assert_eq!(tag, 0, "nil pushed, case {}", c.index);
            let is_nil: bool = sh.eval(&format!("return {call} == nil")).expect("eval");
            assert!(is_nil, "the binding answers nil, case {}", c.index);
            assert_eq!((state, secondary), (true, true), "the player's survival pair is untouched, case {}", c.index);
            nilled += 1;
        }
    }
    assert!(if resolves { called > 0 && nilled > 0 && trued > 0 } else { called == 0 && nilled > 0 }, "branches covered: {called} called, {nilled} nil");
}

/// `0x005DC3B0` (`FUN_005dc3b0`, 312 bytes), `Player.SetSurvivalMode(player, on[, secondary])`, where the pool lookup finds the
/// player: the engine call `0x6A2340(on, secondary, player)` happens exactly where the port changes the player's
/// `survival` pair, and `true` is answered; a bad argument answers nil. The port does not run `0x6A2340`'s callback.
#[test]
fn fn_005dc3b0_set_survival_mode_player_resolves() {
    survival_rows(include_str!("fn_vectors/005dc3b0.vec"), true);
}

/// The same function where the lookup finds no row: nil, no engine call, the player untouched.
#[test]
fn fn_005dc3b0_set_survival_mode_player_does_not_resolve() {
    survival_rows(include_str!("fn_vectors/005dc3b0_nores.vec"), false);
}

/// The pools of one `0x5F3990` scenario as the port's world answers them, and every question the port asks, in order:
/// `(0 sphere | 1 circle | 2 line-region pool | 3 class lookup, the key or the word asked with)`.
struct PoolWorld {
    sphere: Option<f32>,
    circle: Option<f32>,
    row: Option<u32>,
    record_kind: Option<u16>,
    asked: RefCell<Vec<(u8, u32)>>,
}

impl mercs2_script::boundary::BoundaryWorld for PoolWorld {
    fn transform(&self, _guid: u64) -> Option<[f32; 3]> {
        None
    }
    fn roster_slot(&self, _slot: u32) -> Option<mercs2_script::boundary::RosterSlot> {
        None
    }
    fn region_shape(&self, region: u64) -> Option<mercs2_formats::lineregion::LineShape> {
        self.asked.borrow_mut().push((3, region as u32));
        self.record_kind.map(|kind| mercs2_formats::lineregion::LineShape::place(kind, &[[0.0, 0.0], [1.0, 0.0], [1.0, 1.0]], 0.0, 0.0))
    }
    fn sphere_radius(&self, region: u64) -> Option<f32> {
        self.asked.borrow_mut().push((0, region as u32));
        self.sphere
    }
    fn circle_radius(&self, region: u64) -> Option<f32> {
        self.asked.borrow_mut().push((1, region as u32));
        self.circle
    }
    fn line_region_row(&self, region: u64) -> Option<u32> {
        self.asked.borrow_mut().push((2, region as u32));
        self.row
    }
}

/// The exe's questions in a row's recorded calls, in the same terms: a `row` call (stub 0) asks the pool at its `ecx`, a `rec`
/// call (stub 1) the class lookup with the word of its 8-byte local; the `kind` call (stub 2) is counted.
fn pool_calls(calls: &[u8]) -> (Vec<(u8, u32)>, usize) {
    let count = support::word_at(calls, 0) as usize;
    let (mut at, mut asked, mut kinds) = (4, Vec::new(), 0);
    for _ in 0..count {
        match support::word_at(calls, at) {
            0 => {
                let pool = match support::word_at(calls, at + 8) {
                    0x017b_da38 => 0,
                    0x017b_dc18 => 1,
                    0x017b_dc68 => 2,
                    other => panic!("an unknown pool {other:#x}"),
                };
                asked.push((pool, support::word_at(calls, at + 12)));
                at += 16;
            }
            1 => {
                assert_eq!(support::word_at(calls, at + 16), 0x6310_807f, "the class tag of the lookup");
                asked.push((3, support::word_at(calls, at + 12)));
                at += 20;
            }
            _ => {
                kinds += 1;
                at += 12;
            }
        }
    }
    assert_eq!(at, calls.len(), "the recorded calls' layout");
    (asked, kinds)
}

/// One `0x5F3990` scenario's rows against `region_shape_choice`: the answer (`al`), the mode byte, the word at `+0x28` and the
/// questions asked of the pools, in order, all as the exe's run.
fn pool_rows(text: &str, world: impl Fn() -> PoolWorld, kind_calls: usize) {
    use mercs2_script::boundary::region_shape_choice;
    let v = support::load(text, "0x005f3990");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    for c in ok {
        let key = support::word_at(&c.inputs[0], 0x20);
        let w = world();
        let port = region_shape_choice(&w, u64::from(key));
        let (asked, kinds) = pool_calls(&c.outputs[3]);
        assert_eq!(*w.asked.borrow(), asked, "the pools asked, in order, case {}", c.index);
        assert_eq!(kinds, kind_calls, "the kind test's calls, case {}", c.index);
        let al = support::word_at(&c.outputs[0], 0) as u8;
        match port {
            Some(choice) => {
                assert_eq!(al, 1, "the exe answers 1, case {}", c.index);
                assert_eq!(u32::from(choice.mode), u32::from(c.outputs[2][0]), "the mode byte, case {}", c.index);
                assert_eq!(choice.word_28, support::word_at(&c.outputs[1], 0x28), "the word at +0x28, case {}", c.index);
            }
            None => {
                assert_eq!(al, 0, "the exe answers 0, case {}", c.index);
                assert_eq!(support::word_at(&c.outputs[1], 0x28), 0xAAAA_AAAA, "+0x28 untouched, case {}", c.index);
                assert_eq!(c.outputs[2], vec![0xCD; 4], "the mode byte untouched, case {}", c.index);
            }
        }
    }
}

fn pools(sphere: Option<f32>, circle: Option<f32>, row: Option<u32>, record_kind: Option<u16>) -> PoolWorld {
    PoolWorld { sphere, circle, row, record_kind, asked: RefCell::new(Vec::new()) }
}

/// `0x005F3990` (`FUN_005f3990`, 165 bytes), the shape choice of the `Event.Boundary` parse, scenario 1: the sphere pool has the row
/// (2.0): mode 1, `+0x28` = 4.0.
#[test]
fn fn_005f3990_region_shape_choice_sphere() {
    pool_rows(include_str!("fn_vectors/005f3990_s1.vec"), || pools(Some(2.0), None, None, None), 0);
}

/// Scenario 2: the circle pool has the row (`0x39AEC33E`): mode 2.
#[test]
fn fn_005f3990_region_shape_choice_circle() {
    pool_rows(include_str!("fn_vectors/005f3990_s2.vec"), || pools(None, Some(f32::from_bits(0x39AE_C33E)), None, None), 0);
}

/// Scenario 3: a line-region row whose class lookup finds a record of kind 2 and the kind test passes: mode 3.
#[test]
fn fn_005f3990_region_shape_choice_line_region() {
    pool_rows(include_str!("fn_vectors/005f3990_s3.vec"), || pools(None, None, Some(0x39AE_C33E), Some(2)), 1);
}

/// Scenario 4: a line-region row with no record: mode 0, the row word kept.
#[test]
fn fn_005f3990_region_shape_choice_line_region_without_record() {
    pool_rows(include_str!("fn_vectors/005f3990_s4.vec"), || pools(None, None, Some(0x39AE_C33E), None), 0);
}

/// Scenario 5: a line-region row whose record is of another kind: mode 0.
#[test]
fn fn_005f3990_region_shape_choice_line_region_wrong_kind() {
    pool_rows(include_str!("fn_vectors/005f3990_s5.vec"), || pools(None, None, Some(0x39AE_C33E), Some(1)), 1);
}

/// Scenario 6: no pool has the row: no choice, nothing written.
#[test]
fn fn_005f3990_region_shape_choice_none() {
    pool_rows(include_str!("fn_vectors/005f3990_s6.vec"), || pools(None, None, None, None), 0);
}
