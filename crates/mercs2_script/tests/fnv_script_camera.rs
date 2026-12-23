//! Job script_camera: the `Camera` cfuncs and three `Graphics` cfuncs of the exe, run against the port's bindings. Each
//! test reads the vectors files `mercs2_probe fn-vectors` wrote (`tests/fn_vectors/<va>*.yaml` -> `.vec`), calls the
//! port's binding with the arguments of each row's stack and compares what the exe answered, and what it handed to the
//! camera, with what the port answered and handed to the host. The whole message bytes are compared in
//! `bindings/camera_fx.rs` (`mod fn_vectors_script_camera`).
//!
//! Where the exe finds a camera and answers true, the port answers nothing: it has no camera lookup.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors <spec> --image <mercs2_unpacked.exe> --dump <mid-mission dump> --out <vec>`.

use std::cell::RefCell;
use std::rc::Rc;

use mercs2_formats::fn_vectors::{Case, End, Vectors};
use mercs2_script::mercs2_luac::rt::{Function, LightUserData, MultiValue, Table, Value};
use mercs2_script::{EngineHost, ScriptHost, SharedHost};

/// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

/// `[0xDF5B54]`.
const RAD_PER_DEG: u32 = 0x3C8E_FA35;

/// The host calls the bindings made: the method and its arguments' bits.
type Log = Rc<RefCell<Vec<(&'static str, Vec<u32>)>>>;

#[derive(Default)]
struct TestHost {
    guids: Rc<RefCell<mercs2_core::GuidMap>>,
    log: Log,
    live: mercs2_core::RenderSettings,
}

impl EngineHost for TestHost {
    fn camera_set_yaw(&mut self, yaw: f32) {
        self.log.borrow_mut().push(("yaw", vec![yaw.to_bits()]));
    }
    fn camera_set_pitch(&mut self, pitch: f32) {
        self.log.borrow_mut().push(("pitch", vec![pitch.to_bits()]));
    }
    fn camera_set_fov(&mut self, fov: f32) {
        self.log.borrow_mut().push(("fov", vec![fov.to_bits()]));
    }
    fn camera_set_position(&mut self, p: [f32; 3]) {
        self.log.borrow_mut().push(("position", p.map(f32::to_bits).to_vec()));
    }
    fn camera_set_lookat(&mut self, p: [f32; 3]) {
        self.log.borrow_mut().push(("lookat", p.map(f32::to_bits).to_vec()));
    }
    fn camera_set_blending(&mut self, on: bool) {
        self.log.borrow_mut().push(("blending", vec![u32::from(on)]));
    }
    fn camera_follow(&mut self, guid: u64) {
        self.log.borrow_mut().push(("follow", vec![guid as u32]));
    }
    fn camera_hold(&mut self, on: bool) {
        self.log.borrow_mut().push(("hold", vec![u32::from(on)]));
    }
    fn camera_set_shot(&mut self, shot: &str) {
        self.log.borrow_mut().push(("shot", shot.bytes().map(u32::from).collect()));
    }
    fn camera_shake(&mut self, _shake: &str, _target: u64, _amplitude: f32, _time: f32) -> bool {
        self.log.borrow_mut().push(("shake", Vec::new()));
        true
    }
    fn render_state(&mut self) -> Option<&mut mercs2_core::RenderSettings> {
        self.log.borrow_mut().push(("render_state", Vec::new()));
        Some(&mut self.live)
    }
    fn render_state_ref(&self) -> Option<&mercs2_core::RenderSettings> {
        Some(&self.live)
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
    fn object_activation_state(&self, _guid: u64) -> Option<u8> {
        None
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
        String::new()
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

fn probed_host() -> (ScriptHost, Log) {
    let host = TestHost::default();
    let log = host.log.clone();
    let shared: SharedHost = Rc::new(RefCell::new(host));
    let sh = ScriptHost::bare().expect("bare host");
    sh.register_engine_reported(shared).expect("register engine");
    (sh, log)
}

fn word(b: &[u8], off: usize) -> u32 {
    u32::from_le_bytes(b[off..off + 4].try_into().expect("a word is 4 bytes"))
}

fn cases(text: &str, function: &str) -> Vec<Case> {
    let v = Vectors::parse(text).expect("vectors file parses");
    assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
    assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
    assert!(!v.cases.is_empty());
    assert!(v.cases.iter().all(|c| c.end == End::Returned), "every case returns");
    v.cases
}

/// The `n` arguments in the captured stack input (input 2): value word at `0x40 + 8i`, tag word after it.
fn lua_args(sh: &ScriptHost, c: &Case, n: usize) -> MultiValue {
    let stk = &c.inputs[2];
    MultiValue::from_vec(
        (0..n)
            .map(|i| {
                let (v, tag) = (word(stk, 0x40 + 8 * i), word(stk, 0x44 + 8 * i));
                match tag {
                    0 => Value::Nil,
                    1 => Value::Boolean(v != 0),
                    2 => Value::LightUserData(LightUserData(v as usize as *mut _)),
                    3 => Value::Number(f32::from_bits(v)),
                    4 => Value::String(sh.lua().create_string("bone_chest").expect("string")),
                    5 => Value::Table(sh.lua().create_table().expect("table")),
                    t => panic!("case {}: unexpected tag {t}", c.index),
                }
            })
            .collect(),
    )
}

/// Call `table.name` with the case's arguments and compare the answer with the exe's: `eax` values (output 0) and the
/// slot above the arguments in the captured stack (output 1). Returns the exe's `(tag, value)`, when it pushed one.
fn call(sh: &ScriptHost, table: &str, name: &str, c: &Case, n: usize) -> Option<(u32, u32)> {
    let f: Function = sh.lua().globals().get::<Table>(table).expect("table").get(name).expect("binding");
    let port: Vec<Value> = f.call::<MultiValue>(lua_args(sh, c, n)).expect("call").into_iter().collect();
    let eax = word(&c.outputs[0], 0);
    let what = format!("{table}.{name} case {}", c.index);
    if eax == 0 {
        assert!(port.is_empty(), "{what}: the exe returns no value, the port {port:?}");
        return None;
    }
    assert_eq!(eax, 1, "{what}");
    let (tag, value) = (word(&c.outputs[1], 0x44 + 8 * n), word(&c.outputs[1], 0x40 + 8 * n));
    match (tag, value) {
        (0, _) => assert!(matches!(port[..], [Value::Nil]), "{what}: one nil, the port {port:?}"),
        (1, 0) => assert!(matches!(port[..], [Value::Boolean(false)]), "{what}: false, the port {port:?}"),
        // The camera was found: the port cannot tell, and pushes nothing.
        (1, _) => assert!(port.is_empty(), "{what}: the port answers nothing, not {port:?}"),
        (3, bits) => assert!(matches!(port[..], [Value::Number(x)] if x.to_bits() == bits), "{what}: the number {bits:#x}, the port {port:?}"),
        _ => panic!("{what}: unexpected tag {tag}"),
    }
    Some((tag, value))
}

fn took(log: &Log) -> Vec<(&'static str, Vec<u32>)> {
    std::mem::take(&mut *log.borrow_mut())
}

/// The calls of a block captured from stubs: each `(stub, argument words)`, stub `i` taking `arity[i]` words and, for the
/// message stub, its 36 bytes (9 words) after them.
fn calls(block: &[u8], arity: &[usize]) -> Vec<(u32, Vec<u32>)> {
    let n = word(block, 0);
    assert!(n <= 4, "{n} calls");
    let mut off = 4;
    (0..n)
        .map(|_| {
            let stub = word(block, off);
            off += 8;
            let args = (0..arity[stub as usize]).map(|i| word(block, off + 4 * i)).collect();
            off += 4 * arity[stub as usize];
            (stub, args)
        })
        .collect()
}

/// `SetYaw`, `SetPitch`, `SetFOV`: the answer, and the number the exe posts against the number the host gets. `radians`
/// says whether the host takes the posted value or the number in degrees.
fn number_setter(text: &str, function: &str, name: &str, method: &'static str, hash: u32, radians: bool, expect: (usize, usize)) {
    let (sh, log) = probed_host();
    let (mut posted, mut refused) = (0, 0);
    for c in cases(text, function) {
        // inputs: L, ci, stk; outputs: eax, stk, calls.
        let exe = calls(&c.outputs[2], &[3]);
        call(&sh, "Camera", name, &c, 2);
        let port = took(&log);
        match exe.first() {
            Some((_, words)) => {
                assert_eq!(words[1], hash, "the message, case {}", c.index);
                assert_eq!(words[0], word(&c.inputs[2], 0x40), "the handle, case {}", c.index);
                let degrees = word(&c.inputs[2], 0x48);
                assert_eq!(words[2], (f32::from_bits(degrees) * f32::from_bits(RAD_PER_DEG)).to_bits(), "the exe's value, case {}", c.index);
                let want = if radians { words[2] } else { degrees };
                assert_eq!(port, vec![(method, vec![want])], "case {}", c.index);
                posted += 1;
            }
            None => {
                assert!(port.is_empty(), "case {}: no host call", c.index);
                refused += 1;
            }
        }
    }
    assert_eq!((posted, refused), expect);
}

#[test]
fn fn_005aef10_set_yaw() {
    number_setter(include_str!("fn_vectors/005aef10.vec"), "0x005aef10", "SetYaw", "yaw", 0xC5F0_69BC, true, (7, 4));
}

#[test]
fn fn_005af190_set_pitch() {
    number_setter(include_str!("fn_vectors/005af190.vec"), "0x005af190", "SetPitch", "pitch", 0xDD8F_BBCF, true, (5, 2));
}

#[test]
fn fn_005af470_set_fov() {
    number_setter(include_str!("fn_vectors/005af470.vec"), "0x005af470", "SetFOV", "fov", 0x7CF3_F748, false, (4, 2));
}

#[test]
fn fn_005af230_stop_blending() {
    let (sh, log) = probed_host();
    let mut posted = 0;
    for c in cases(include_str!("fn_vectors/005af230.vec"), "0x005af230") {
        let exe = calls(&c.outputs[2], &[3]);
        call(&sh, "Camera", "StopBlending", &c, 1);
        let port = took(&log);
        match exe.first() {
            Some((_, words)) => {
                assert_eq!((words[1], words[2]), (0x8564_2DCE, 0), "case {}", c.index);
                assert_eq!(port, vec![("blending", vec![0])], "case {}", c.index);
                posted += 1;
            }
            None => assert!(port.is_empty(), "case {}", c.index),
        }
    }
    assert_eq!(posted, 2);
}

/// Rows where the exe posts nothing (nil or false answers): the port's answer is the same and it calls nothing.
fn refusals(text: &str, function: &str, name: &str, n: usize, rows: usize) {
    let (sh, log) = probed_host();
    let list = cases(text, function);
    assert_eq!(list.len(), rows);
    for c in list {
        let answer = call(&sh, "Camera", name, &c, n).expect("the exe pushes a value");
        assert!(answer.0 == 0 || answer == (1, 0), "case {}: nil or false", c.index);
        assert!(took(&log).is_empty(), "case {}: no host call", c.index);
    }
}

#[test]
fn fn_005aef10_set_yaw_null_camera() {
    refusals(include_str!("fn_vectors/005aef10_null.vec"), "0x005aef10", "SetYaw", 2, 1);
}

#[test]
fn fn_005aed70_get_yaw_nil_answers() {
    refusals(include_str!("fn_vectors/005aed70.vec"), "0x005aed70", "GetYaw", 1, 4);
}

#[test]
fn fn_005aefb0_get_pitch_nil_answers() {
    refusals(include_str!("fn_vectors/005aefb0.vec"), "0x005aefb0", "GetPitch", 1, 4);
}

#[test]
fn fn_005af510_get_fov_nil_answers() {
    refusals(include_str!("fn_vectors/005af510.vec"), "0x005af510", "GetFOV", 1, 4);
}

/// A getter on a handle the port cannot look up pushes nothing.
#[test]
fn getters_push_nothing_for_a_handle() {
    let (sh, _) = probed_host();
    sh.lua().globals().set("H", Value::LightUserData(LightUserData(0x1234 as *mut _))).expect("handle");
    for name in ["GetYaw", "GetPitch", "GetFOV"] {
        let n: f64 = sh.eval(&format!("return select('#', Camera.{name}(H))")).expect("eval");
        assert_eq!(n, 0.0, "{name}");
    }
}

/// The exe's nine message words to the host call the port owes, if it has a method for them.
type Hand = fn(&[u32]) -> Option<(&'static str, Vec<u32>)>;

/// The message cfuncs: the answer, and the host call the message's words ask for, on calls of `n` arguments.
fn message_setter(text: &str, function: &str, name: &str, n: usize, hand: Hand, rows: (usize, usize)) {
    let (sh, log) = probed_host();
    let (mut posted, mut refused) = (0, 0);
    for c in cases(text, function) {
        // Stubs: `send` (this, message word, 36 bytes) and `kind` (this). Outputs: eax, stk, calls.
        let exe = calls(&c.outputs[2], &[11, 1]);
        call(&sh, "Camera", name, &c, n);
        let port = took(&log);
        match exe.iter().find(|(stub, _)| *stub == 0) {
            Some((_, words)) => {
                assert_eq!(port, hand(&words[2..]).into_iter().collect::<Vec<_>>(), "case {}", c.index);
                posted += 1;
            }
            None => {
                assert!(port.is_empty(), "case {}: no host call", c.index);
                refused += 1;
            }
        }
    }
    assert_eq!((posted, refused), rows);
}

fn hand_position(m: &[u32]) -> Option<(&'static str, Vec<u32>)> {
    (m[0] == 0).then(|| ("position", m[5..8].to_vec()))
}

fn hand_look_at(m: &[u32]) -> Option<(&'static str, Vec<u32>)> {
    (m[0] == 0 && m[3] == 0).then(|| ("lookat", m[5..8].to_vec()))
}

fn hand_hold(m: &[u32]) -> Option<(&'static str, Vec<u32>)> {
    (m[3] == m[4]).then(|| ("hold", vec![u32::from(m[3] != 0)]))
}

#[test]
fn fn_005af5e0_set_position() {
    message_setter(include_str!("fn_vectors/005af5e0.vec"), "0x005af5e0", "SetPosition", 5, hand_position, (3, 1));
    message_setter(include_str!("fn_vectors/005af5e0_obj.vec"), "0x005af5e0", "SetPosition", 4, hand_position, (4, 0));
    refusals(include_str!("fn_vectors/005af5e0_null.vec"), "0x005af5e0", "SetPosition", 4, 1);
}

#[test]
fn fn_005af7d0_set_look_at() {
    message_setter(include_str!("fn_vectors/005af7d0.vec"), "0x005af7d0", "SetLookAt", 6, hand_look_at, (5, 1));
    message_setter(include_str!("fn_vectors/005af7d0_obj.vec"), "0x005af7d0", "SetLookAt", 4, hand_look_at, (4, 0));
    refusals(include_str!("fn_vectors/005af7d0_null.vec"), "0x005af7d0", "SetLookAt", 4, 1);
}

#[test]
fn fn_005afa00_hold() {
    message_setter(include_str!("fn_vectors/005afa00.vec"), "0x005afa00", "Hold", 4, hand_hold, (7, 1));
    message_setter(include_str!("fn_vectors/005afa00_n1.vec"), "0x005afa00", "Hold", 1, hand_hold, (1, 0));
    message_setter(include_str!("fn_vectors/005afa00_n2.vec"), "0x005afa00", "Hold", 2, hand_hold, (3, 0));
    refusals(include_str!("fn_vectors/005afa00_null.vec"), "0x005afa00", "Hold", 2, 1);
}

#[test]
fn fn_005afb90_follow() {
    message_setter(include_str!("fn_vectors/005afb90.vec"), "0x005afb90", "Follow", 3, |m| Some(("follow", vec![m[0]])), (3, 2));
    refusals(include_str!("fn_vectors/005afb90_n1.vec"), "0x005afb90", "Follow", 1, 1);
    refusals(include_str!("fn_vectors/005afb90_null.vec"), "0x005afb90", "Follow", 2, 1);
}

#[test]
fn fn_005afd60_blend() {
    message_setter(include_str!("fn_vectors/005afd60.vec"), "0x005afd60", "Blend", 3, |_| Some(("blending", vec![1])), (2, 2));
    refusals(include_str!("fn_vectors/005afd60_null.vec"), "0x005afd60", "Blend", 2, 1);
}

#[test]
fn fn_005afee0_set_shot() {
    let (sh, log) = probed_host();
    let mut stored = 0;
    for c in cases(include_str!("fn_vectors/005afee0.vec"), "0x005afee0") {
        // Stubs: `kind` (this) and `shot` (name, base, target, camera).
        let exe = calls(&c.outputs[2], &[1, 4]);
        call(&sh, "Camera", "SetShot", &c, 5);
        let port = took(&log);
        if exe.iter().any(|(stub, _)| *stub == 1) {
            assert_eq!(port, vec![("shot", "bone_chest".bytes().map(u32::from).collect())], "case {}", c.index);
            stored += 1;
        } else {
            assert!(port.is_empty(), "case {}: no host call", c.index);
        }
    }
    assert_eq!(stored, 2);
    refusals(include_str!("fn_vectors/005afee0_null.vec"), "0x005afee0", "SetShot", 4, 1);
}

/// `0x005B03B0`: nothing for three numbers, one nil otherwise, and no gamma stored.
#[test]
fn fn_005b03b0_set_gamma() {
    let (sh, log) = probed_host();
    let (mut read, mut refused) = (0, 0);
    for c in cases(include_str!("fn_vectors/005b03b0.vec"), "0x005b03b0") {
        match call(&sh, "Graphics", "SetGamma", &c, 3) {
            None => read += 1,
            Some(_) => refused += 1,
        }
        assert!(took(&log).is_empty(), "case {}: the host's render state is not asked for", c.index);
    }
    assert_eq!((read, refused), (2, 3));
}

/// The renderer's `+0x2BC0` as the port holds it, through the getter.
fn shadow_base(sh: &ScriptHost) -> u32 {
    let v: f32 = sh.eval("return Graphics.GetShadowBaseDistance()").expect("eval");
    v.to_bits()
}

#[test]
fn fn_005b0470_set_shadow_base_distance() {
    let (sh, _) = probed_host();
    let (mut stored, mut refused) = (0, 0);
    for c in cases(include_str!("fn_vectors/005b0470.vec"), "0x005b0470") {
        // inputs: L, ci, stk, rp, r; outputs: eax, stk, r.
        sh.exec("Graphics.SetShadowBaseDistance(10)", "preset").expect("preset");
        match call(&sh, "Graphics", "SetShadowBaseDistance", &c, 1) {
            None => stored += 1,
            Some(_) => refused += 1,
        }
        assert_eq!(shadow_base(&sh), word(&c.outputs[2], 0x2BC0), "the stored word, case {}", c.index);
    }
    assert_eq!((stored, refused), (3, 2));
}

#[test]
fn fn_005b04d0_get_shadow_base_distance() {
    let (sh, _) = probed_host();
    let list = cases(include_str!("fn_vectors/005b04d0.vec"), "0x005b04d0");
    assert_eq!(list.len(), 4);
    for c in list {
        // inputs: L, ci, stk, rp, r.
        let base = f32::from_bits(word(&c.inputs[4], 0x2BC0));
        sh.lua().globals().set("BASE", base).expect("base");
        sh.exec("Graphics.SetShadowBaseDistance(BASE)", "preset").expect("preset");
        let answer = call(&sh, "Graphics", "GetShadowBaseDistance", &c, 0);
        assert_eq!(answer, Some((3, base.to_bits())), "case {}", c.index);
    }
}

/// The shipped calls that raised an error: with the nil camera the port's `Player.GetCamera` gives, each answers one
/// nil and calls nothing, so the script goes on. `Shake` still shakes.
#[test]
fn shipped_calls_with_no_camera() {
    let (sh, log) = probed_host();
    sh.lua().globals().set("H", Value::LightUserData(LightUserData(0x1234 as *mut _))).expect("handle");
    for call in [
        "Camera.SetYaw(nil, 0)",
        "Camera.SetPitch(nil, 0.302)",
        "Camera.GetYaw(nil)",
        "Camera.SetLookAt(nil, H, 'bone_chest')",
        "Camera.SetPosition(nil, 1, 2, 3, true)",
        "Camera.Blend(nil, 1)",
        "Camera.Hold(nil, true, false)",
        "Camera.SetShot(nil, 'name', H, H, true)",
        "Camera.StopBlending(nil)",
    ] {
        let answer: MultiValue = sh.eval(&format!("return {call}")).expect(call);
        assert!(matches!(answer.into_iter().collect::<Vec<_>>()[..], [Value::Nil]), "{call}: one nil");
    }
    assert!(took(&log).is_empty());
    sh.exec("Camera.Shake(nil, 'ShakeCameraMedium', H, 6, 5)", "shake").expect("shake");
    assert_eq!(took(&log), vec![("shake", Vec::new())]);
}
