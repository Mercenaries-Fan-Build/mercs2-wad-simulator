//! The lane i2_script_04's Lua bindings against the exe's own bytes: each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for one exe function's spec (`tests/fn_vectors/<va>*.yaml` -> `.vec`: the exe's
//! machine code run in the emulator on the spec's cases), calls the port's binding through the script host's Lua VM,
//! and compares what the exe pushed and what it called with what the binding returned and called.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<name>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<name>.vec`.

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

    /// The calls the recording stubs received, as the vectors file's `calls` capture holds them: a `u32` count, then per
    /// call the stub's index and the return address, and per declared argument its word (no stub here records bytes).
    /// Each call is `(stub index, argument words)`.
    pub fn calls(block: &[u8], args_per_call: usize) -> Vec<(u32, Vec<u32>)> {
        let n = word_at(block, 0) as usize;
        let mut at = 4;
        let mut out = Vec::new();
        for _ in 0..n {
            let stub = word_at(block, at);
            at += 8;
            let mut words = Vec::new();
            for _ in 0..args_per_call {
                words.push(word_at(block, at));
                at += 4;
            }
            out.push((stub, words));
        }
        assert_eq!(at, block.len(), "the calls block holds exactly the calls it counts");
        out
    }
}

use std::cell::RefCell;
use std::rc::Rc;

use mercs2_formats::fn_vectors::Case;
use mercs2_script::{EngineHost, ScriptHost, SharedHost};

/// The `(guid, on)` pairs the host's `ai_enable` was asked for.
type Enabled = Rc<RefCell<Vec<(u64, bool)>>>;

/// The host the bindings read. Every method keeps the trait's default or the smoke host's trivial body except
/// `ai_enable`, which records what it was asked.
struct Recorder {
    guids: Rc<RefCell<mercs2_core::GuidMap>>,
    enabled: Rc<RefCell<Vec<(u64, bool)>>>,
}

impl EngineHost for Recorder {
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
    fn ai_enable(&mut self, guid: u64, on: bool) {
        self.enabled.borrow_mut().push((guid, on));
    }
}

/// A script host with the bindings installed, and the list its `ai_enable` calls go to.
fn bare_host() -> (ScriptHost, Enabled) {
    let enabled = Rc::new(RefCell::new(Vec::new()));
    let host: SharedHost = Rc::new(RefCell::new(Recorder { guids: Rc::default(), enabled: enabled.clone() }));
    let sh = ScriptHost::bare().expect("bare host");
    sh.register_engine_reported(host).expect("register engine");
    (sh, enabled)
}

/// Put a Lua value of the exe's type tag `tag` (the `lua_type` numbering of Lua 5.1: 0 nil, 1 boolean, 2 light userdata,
/// 3 number, 4 string, 5 table, 6 function, 8 thread) in the global `name`, whose value word was `word`.
fn set_arg(sh: &ScriptHost, name: &str, tag: u32, word: u32) {
    let lua = sh.lua();
    let g = lua.globals();
    match tag {
        0 => g.set(name, mercs2_script::mercs2_luac::rt::Value::Nil).expect("set nil"),
        1 => g.set(name, word != 0).expect("set boolean"),
        // a light userdata of any word, null included (a `Guid` of 0 reads back to Lua as nil)
        2 => g
            .set(name, mercs2_script::mercs2_luac::rt::Value::LightUserData(mercs2_script::mercs2_luac::rt::LightUserData(word as usize as *mut std::ffi::c_void)))
            .expect("set light userdata"),
        3 => g.set(name, 7.0f32).expect("set number"),
        4 => g.set(name, "text").expect("set string"),
        _ => sh
            .exec(
                match tag {
                    5 => format!("{name} = {{}}"),
                    6 => format!("{name} = print"),
                    8 => format!("{name} = coroutine.create(function() end)"),
                    other => panic!("the vectors use a type tag the test cannot build: {other}"),
                }
                .as_str(),
                "@set_arg",
            )
            .expect("set value"),
    }
}

/// `0x005A8AE0` (`FUN_005a8ae0`, 291 bytes), `Ai.Enable(guid, on)`: the first argument must be a light userdata and the
/// second nil (false) or a boolean, else nothing is called and false is pushed; otherwise the agent lookup `0x58F5D0` is
/// asked for the guid and the agent's byte `+0x7CC` is set to the flag, and true is pushed. The three vectors files below are the
/// exe with two, one and no argument on the Lua stack. The port's `ai_enable(guid, on)` stands for the lookup and the byte:
/// the exe's recorded stub call must be matched by one `ai_enable` with the same guid word and the flag the exe wrote.
///
/// Not compared: the value pushed once the lookup was called (the exe pushes whether it answered an agent; the host call
/// has no such answer, and the port pushes nothing there), and a full userdata (tag 7) as the guid. On those rows the call
/// and its arguments are compared; on the refused rows the pushed `false` is.
fn check_enable_file(text: &str, nargs: usize, file: &str) {
    let v = support::load(text, "0x005a8ae0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return, {file}");
    assert!(!ok.is_empty(), "the vectors file has cases, {file}");
    let (sh, enabled) = bare_host();
    for c in ok {
        check_enable_case(&sh, &enabled, c, nargs, file);
    }
}

/// `Ai.Enable` with two arguments (`005a8ae0_n2`): every tag combination of the guid and the flag.
#[test]
fn fn_005a8ae0_n2_ai_enable() {
    check_enable_file(include_str!("fn_vectors/005a8ae0_n2.vec"), 2, "n2");
}

/// `Ai.Enable` with one argument (`005a8ae0_n1`): refused.
#[test]
fn fn_005a8ae0_n1_ai_enable() {
    check_enable_file(include_str!("fn_vectors/005a8ae0_n1.vec"), 1, "n1");
}

/// `Ai.Enable` with no argument (`005a8ae0_n0`): refused.
#[test]
fn fn_005a8ae0_n0_ai_enable() {
    check_enable_file(include_str!("fn_vectors/005a8ae0_n0.vec"), 0, "n0");
}

/// One row of `0x5A8AE0`: inputs are `L, ci, stk, mgr`; outputs `eax, L, stk, the agent's flag byte, calls`.
fn check_enable_case(sh: &ScriptHost, enabled: &Enabled, c: &Case, nargs: usize, file: &str) {
    let (l_in, stk_in) = (&c.inputs[0], &c.inputs[2]);
    let (l_out, stk_out, flag, calls) = (&c.outputs[1], &c.outputs[2], c.outputs[3][0], &c.outputs[4]);
    let ctx = format!("{file} case {}", c.index);
    assert_eq!(support::word_at(&c.outputs[0], 0), 1, "the exe returns 1, {ctx}");
    // the exe pushed one boolean after the arguments
    let top_in = support::word_at(l_in, 8);
    assert_eq!(support::word_at(l_out, 8), top_in + 8, "one value pushed, {ctx}");
    assert_eq!(support::word_at(stk_out, nargs * 8 + 4), 1, "the pushed value is a boolean, {ctx}");
    let pushed = support::word_at(stk_out, nargs * 8) != 0;

    let calls = support::calls(calls, 2);
    assert!(calls.len() <= 1, "the exe asks the lookup at most once, {ctx}");
    if let Some((stub, words)) = calls.first() {
        assert_eq!(*stub, 0, "the stub is the lookup, {ctx}");
        assert_eq!(words[0], 0x1234_5678, "the lookup's first argument is the manager word the spec set, {ctx}");
    }

    enabled.borrow_mut().clear();
    let a = |i: usize| (support::word_at(stk_in, i * 8 + 4), support::word_at(stk_in, i * 8));
    let call = match nargs {
        0 => "return Ai.Enable()".to_string(),
        1 => {
            set_arg(sh, "__a", a(0).0, a(0).1);
            "return Ai.Enable(__a)".to_string()
        }
        _ => {
            set_arg(sh, "__a", a(0).0, a(0).1);
            set_arg(sh, "__b", a(1).0, a(1).1);
            "return Ai.Enable(__a, __b)".to_string()
        }
    };
    let count: f64 = sh.eval(&format!("return select('#', (function() {call} end)())")).expect("count");
    let seen = enabled.borrow().clone();
    if calls.is_empty() {
        assert_eq!(count, 1.0, "the binding returns one value, {ctx}");
        let port: bool = sh.eval(&call).expect("call");
        assert_eq!(port, pushed, "the pushed boolean, {ctx}");
    } else {
        // the pushed value is left out: it is the lookup's answer, which the host does not give
        assert_eq!(count, 0.0, "the binding returns nothing where the exe pushes the lookup's answer, {ctx}");
    }

    match calls.first() {
        Some((_, words)) => {
            // the byte at +0x7CC is the flag the exe wrote (the spec poked 0xEE there first)
            assert!(flag == 0 || flag == 1, "the exe wrote a flag, {ctx}");
            assert_eq!(seen, vec![(u64::from(words[1]), flag == 1)], "the host is asked the same, {ctx}");
        }
        None => assert!(seen.is_empty(), "the exe called nothing, so the port asks the host nothing, {ctx}"),
    }
}
