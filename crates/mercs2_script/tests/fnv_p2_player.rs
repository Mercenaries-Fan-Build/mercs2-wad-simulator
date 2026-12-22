//! The lane p2_player's Lua bindings against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for one exe function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's
//! machine code run in the emulator on the spec's cases), calls the port's binding through the script host's Lua VM,
//! and compares what the exe pushed with what the binding returned, bit for bit.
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

use std::cell::{Ref, RefCell, RefMut};
use std::rc::Rc;

use mercs2_formats::fn_vectors::Case;
use mercs2_player::PlayerWorld;
use mercs2_script::{EngineHost, ScriptHost, SharedHost};

/// The host the bindings read: the player world (the profile the fuel binding reads). Every other method keeps the
/// trait's default or is the smoke host's trivial body, which the getters never reach.
struct PlayerHost {
    guids: Rc<RefCell<mercs2_core::GuidMap>>,
    world: Rc<RefCell<PlayerWorld>>,
}

impl EngineHost for PlayerHost {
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
    fn player_world(&mut self) -> Option<RefMut<'_, PlayerWorld>> {
        Some(self.world.borrow_mut())
    }
    fn player_world_ref(&self) -> Option<Ref<'_, PlayerWorld>> {
        Some(self.world.borrow())
    }
}

/// A script host with the bindings installed over a player world the test can change.
fn bare_host() -> (ScriptHost, Rc<RefCell<PlayerWorld>>) {
    let world = Rc::new(RefCell::new(PlayerWorld::default()));
    let host: SharedHost = Rc::new(RefCell::new(PlayerHost { guids: Rc::default(), world: world.clone() }));
    let sh = ScriptHost::bare().expect("bare host");
    sh.register_engine_reported(host).expect("register engine");
    (sh, world)
}

/// The parts every getter's exe block shares (`FUN_005DDF90`'s spec: the lua_State block at `L`, the value pushed at
/// the frame's stack buffer `stk`, which the spec's `top` pointer holds at offset 0x40). Checks the exe returned 1 with
/// one value pushed (the top moved by 8 and the value's tag is 3, LUA_TNUMBER) and returns the pushed float's bits.
///
/// The frame block `ci` the stack check raises is not compared: it is the C API's own call-frame bookkeeping, and the
/// port's Lua VM keeps no such block. The spec's refusal path (no push) is not reached: see the spec files.
fn pushed_float(c: &Case) -> u32 {
    let (l_in, l_out, stk) = (&c.inputs[0], &c.outputs[1], &c.outputs[3]);
    assert_eq!(support::word_at(&c.outputs[0], 0), 1, "the exe returns 1, case {}", c.index);
    let (top_in, base_in) = (support::word_at(l_in, 8), support::word_at(l_in, 12));
    assert_eq!(top_in.wrapping_sub(base_in), 0x40, "the spec's top is stk+0x40, case {}", c.index);
    assert_eq!(support::word_at(l_out, 8), top_in + 8, "one value pushed, case {}", c.index);
    assert_eq!(support::word_at(stk, 0x44), 3, "LUA_TNUMBER tag, case {}", c.index);
    support::word_at(stk, 0x40)
}

/// `0x005DDF90` (`FUN_005ddf90`, 56 bytes), `Player.GetMaximumLocalPlayers`: pushes the float at `[0xB92874]` (2.0). The
/// port's binding (`mercs2_script` bindings/player.rs, over `mercs2_player::MAX_LOCAL_PLAYERS_CONST`) is called from the
/// Lua VM and its result is compared with the pushed float.
#[test]
fn fn_005ddf90_get_maximum_local_players() {
    let text = include_str!("fn_vectors/005ddf90.vec");
    let v = support::load(text, "0x005ddf90");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let (sh, _world) = bare_host();
    let count: f64 = sh.eval("return select('#', Player.GetMaximumLocalPlayers())").expect("eval");
    assert_eq!(count, 1.0, "the binding returns one value");
    let port: f64 = sh.eval("return Player.GetMaximumLocalPlayers()").expect("eval");
    for c in ok {
        assert_eq!((port as f32).to_bits(), pushed_float(c), "the pushed float, case {}", c.index);
    }
}

/// `0x005DDFD0` (`FUN_005ddfd0`, 56 bytes), `Player.GetCurrentLocalPlayers`: pushes the float at `[0xB9B664]` (1.0).
#[test]
fn fn_005ddfd0_get_current_local_players() {
    let text = include_str!("fn_vectors/005ddfd0.vec");
    let v = support::load(text, "0x005ddfd0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let (sh, _world) = bare_host();
    let count: f64 = sh.eval("return select('#', Player.GetCurrentLocalPlayers())").expect("eval");
    assert_eq!(count, 1.0, "the binding returns one value");
    let port: f64 = sh.eval("return Player.GetCurrentLocalPlayers()").expect("eval");
    for c in ok {
        assert_eq!((port as f32).to_bits(), pushed_float(c), "the pushed float, case {}", c.index);
    }
}

/// `0x005DDA60` (`FUN_005dda60`, 61 bytes), `Player.GetMaximumPlayers`: pushes the live global `DAT_017C0DD0` as a
/// float. The spec pokes 2 there, the value the exe's init writer (0x6B30A8) stores. The port's binding pushes the
/// constant `REPORTED_MAX_PLAYERS` (2): it agrees while nothing else writes the global. The one writer read is at
/// 0x6B30A8; a scan of every writer was not run here.
#[test]
fn fn_005dda60_get_maximum_players() {
    let text = include_str!("fn_vectors/005dda60.vec");
    let v = support::load(text, "0x005dda60");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let (sh, _world) = bare_host();
    let count: f64 = sh.eval("return select('#', Player.GetMaximumPlayers())").expect("eval");
    assert_eq!(count, 1.0, "the binding returns one value");
    let port: f64 = sh.eval("return Player.GetMaximumPlayers()").expect("eval");
    for c in ok {
        assert_eq!((port as f32).to_bits(), pushed_float(c), "the pushed float, case {}", c.index);
    }
}

/// `0x005DF6E0` (`FUN_005df6e0`, 63 bytes), `Player.GetFuelCapacity`: reads the profile singleton at `[0x01176054]` and
/// pushes its word at `+0x30C` as a float. The spec's `prof` block is that profile; the test sets the port's
/// `PlayerProfile::fuel_capacity` to the same word and compares the binding's result with the pushed float.
#[test]
fn fn_005df6e0_get_fuel_capacity() {
    let text = include_str!("fn_vectors/005df6e0.vec");
    let v = support::load(text, "0x005df6e0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let (sh, world) = bare_host();
    for c in ok {
        // `inputs` are the spec's arguments in order, without the `out` and `global` ones: L, ci, stk, prof.
        let prof = &c.inputs[3];
        world.borrow_mut().profile.fuel_capacity = support::word_at(prof, 0x30C) as i32;
        let count: f64 = sh.eval("return select('#', Player.GetFuelCapacity())").expect("eval");
        assert_eq!(count, 1.0, "the binding returns one value, case {}", c.index);
        let port: f64 = sh.eval("return Player.GetFuelCapacity()").expect("eval");
        assert_eq!((port as f32).to_bits(), pushed_float(c), "the pushed float, case {}", c.index);
    }
}
