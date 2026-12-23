//! Job script_sys: the `Sys`, `Sound` and `String` cfuncs of the exe, run against the port's bindings. Each test reads the vectors
//! file that `mercs2_probe fn-vectors` wrote for one exe function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), calls the
//! port's binding and compares what the exe pushed or wrote with what the port returned, bit for bit.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`
//! (a spec that names `libraries:` also takes `--dump <memory dump>`).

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

use mercs2_script::{EngineHost, ScriptHost, SharedHost};

/// What the bindings asked of the host, and the state the host answers from; the test keeps a handle on it.
#[derive(Default)]
struct Probe {
    level: String,
    master: String,
    tutorials: bool,
    set_tutorials: Vec<bool>,
    save_version: Vec<i64>,
    viewports: Vec<i64>,
    time_scale: Vec<f32>,
    asset_max: Vec<i64>,
    asset_answer: bool,
    stop_all: u32,
}

/// The host the bindings run over: only the required methods of the trait, the rest keep the trait's defaults.
#[derive(Default)]
struct TestHost {
    guids: Rc<RefCell<mercs2_core::GuidMap>>,
    probe: Rc<RefCell<Probe>>,
}

impl EngineHost for TestHost {
    fn sys_set_level_name(&mut self, name: &str) {
        self.probe.borrow_mut().level = name.to_string();
    }
    fn sys_master_script_name(&self) -> String {
        self.probe.borrow().master.clone()
    }
    fn sys_tutorials_enabled(&self) -> bool {
        self.probe.borrow().tutorials
    }
    fn sys_set_tutorials_enabled(&mut self, on: bool) {
        self.probe.borrow_mut().set_tutorials.push(on);
    }
    fn sys_set_lua_save_version(&mut self, version: i64) {
        self.probe.borrow_mut().save_version.push(version);
    }
    fn sys_set_viewports(&mut self, n: i64) {
        self.probe.borrow_mut().viewports.push(n);
    }
    fn sys_set_time_scale(&mut self, scale: f32) {
        self.probe.borrow_mut().time_scale.push(scale);
    }
    fn sys_set_asset_request_max(&mut self, n: i64) -> bool {
        let mut p = self.probe.borrow_mut();
        p.asset_max.push(n);
        p.asset_answer
    }
    fn sound_stop_all(&mut self) {
        self.probe.borrow_mut().stop_all += 1;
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
        self.probe.borrow().level.clone()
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

/// A script host with the bindings installed over the test host, and the probe that host reports to.
fn probed_host() -> (ScriptHost, Rc<RefCell<Probe>>) {
    let probe: Rc<RefCell<Probe>> = Rc::default();
    let host: SharedHost = Rc::new(RefCell::new(TestHost { probe: probe.clone(), ..TestHost::default() }));
    let sh = ScriptHost::bare().expect("bare host");
    sh.register_engine_reported(host).expect("register engine");
    (sh, probe)
}

/// A script host with the bindings installed over the test host.
fn bare_host() -> ScriptHost {
    probed_host().0
}

/// `0x005E5700` (`FUN_005e5700`, 62 bytes), `Sys.MainTime`: `(float)([[0xDCBAE4]] - [0xDCBAE0]) * [0xF800AC]` pushed as one
/// number, where `[0xDCBAE4]` points at the main tick counter `[0xDCBAD4]` and `[0xDCBAE0]` is 0. The port's clock holds the
/// counter word (`drive_clock`). A row whose counter pointer is NULL (the exe pushes 0.0) has no port state and is not compared.
#[test]
fn fn_005e5700_main_time() {
    let text = include_str!("fn_vectors/005e5700.vec");
    let v = support::load(text, "0x005e5700");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let sh = bare_host();
    let (mut compared, mut null_pointer) = (0, 0);
    for c in ok {
        // inputs: L, stk, clk, ptr; outputs: eax, L, stk.
        assert_eq!(support::word_at(&c.outputs[0], 0), 1, "one value pushed, case {}", c.index);
        assert_eq!(support::word_at(&c.outputs[2], 0x44), 3, "LUA_TNUMBER tag, case {}", c.index);
        if support::word_at(&c.inputs[3], 0) == 0 {
            null_pointer += 1;
            continue;
        }
        sh.drive_clock(support::word_at(&c.inputs[2], 0), 0);
        let port: f64 = sh.eval("return Sys.MainTime()").expect("eval");
        assert_eq!((port as f32).to_bits(), support::word_at(&c.outputs[2], 0x40), "the pushed float, case {}", c.index);
        compared += 1;
    }
    assert!(compared > 0 && null_pointer == 1, "{compared} compared, {null_pointer} with a NULL counter pointer");
}

/// The counter's tick word of a stamp table, from the two exact halves in slots 3 and 4.
fn stamp_word(sh: &ScriptHost, name: &str) -> u32 {
    let hi: f64 = sh.eval(&format!("return {name}[3]")).expect("high half");
    let lo: f64 = sh.eval(&format!("return {name}[4]")).expect("low half");
    ((hi as u32) << 16) | lo as u32
}

/// `0x005E5780` (`FUN_005e5780`) `Sys.MainTimeStamp` and `0x005E57B0` (`FUN_005e57b0`) `Sys.RealTimeStamp`: one 8-byte userdata
/// `{counter word, counter address}` pushed, the counter being `[0xDCBAD4]` (main) or `[0xDCBAE8]` (real). The port holds a stamp
/// as a table (the VM models no full userdata): slot 2 says which counter (0 main, 1 real), slots 3 and 4 are the exact halves of
/// the tick word. The test compares the tick word, the counter, and that one value is pushed.
fn stamp_rows(file: &str, function: &str, call: &str, real: bool, address: u32) {
    let v = support::load(file, function);
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let sh = bare_host();
    for c in ok {
        // inputs: L, cib, stk, main, gs, clk; outputs: eax, L, stk, mem (the userdata block), main.
        assert_eq!(support::word_at(&c.outputs[0], 0), 1, "one value, case {}", c.index);
        assert_eq!(support::word_at(&c.outputs[2], 4), 7, "full userdata tag, case {}", c.index);
        let udata = &c.outputs[3];
        let (ticks, counter) = (support::word_at(udata, 0x18), support::word_at(udata, 0x1C));
        assert_eq!(counter, address, "the counter's address, case {}", c.index);
        assert_eq!(ticks, support::word_at(&c.inputs[5], 0), "the counter's word, case {}", c.index);
        if real {
            sh.drive_clock(0, ticks);
        } else {
            sh.drive_clock(ticks, 0);
        }
        let n: f64 = sh.eval(&format!("return select('#', {call}())")).expect("eval");
        assert_eq!(n, 1.0, "one value, case {}", c.index);
        sh.exec(&format!("STAMP = {call}()"), "stamp").expect("stamp");
        assert_eq!(stamp_word(&sh, "STAMP"), ticks, "the stamp's tick word, case {}", c.index);
        let which: f64 = sh.eval("return STAMP[2]").expect("counter");
        assert_eq!(which, if real { 1.0 } else { 0.0 }, "the counter it reads, case {}", c.index);
    }
}

#[test]
fn fn_005e5780_main_time_stamp() {
    stamp_rows(include_str!("fn_vectors/005e5780.vec"), "0x005e5780", "Sys.MainTimeStamp", false, 0x00DC_BAD4);
}

#[test]
fn fn_005e57b0_real_time_stamp() {
    stamp_rows(include_str!("fn_vectors/005e57b0.vec"), "0x005e57b0", "Sys.RealTimeStamp", true, 0x00DC_BAE8);
}

/// `0x005E57E0` (`FUN_005e57e0`, 79 bytes), `Sys.TimeStampMark`: a userdata or light-userdata argument holding
/// `{ticks, counter pointer}` has its tick word set to the counter's word; any other argument changes nothing; no value
/// in every case. The port's stamp is the table `Sys.MainTimeStamp` returns (the tick word in slots 3 and 4): a row with a
/// stamp takes it at the exe's tick word, drives the clock to the counter's word and compares the word after the mark.
/// A light userdata holding NULL is passed as a NULL light userdata.
#[test]
fn fn_005e57e0_time_stamp_mark() {
    use mercs2_script::mercs2_luac::rt::{LightUserData, Value};
    let text = include_str!("fn_vectors/005e57e0.vec");
    let v = support::load(text, "0x005e57e0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let sh = bare_host();
    let null = Value::LightUserData(LightUserData(std::ptr::null_mut()));
    sh.lua().globals().set("NULL_STAMP", null).expect("set the NULL light userdata");
    let (mut marked, mut untouched, mut null_pointer) = (0, 0, 0);
    for c in ok {
        // inputs: L, stk, ud, cnt; outputs: eax, L, ud, stk.
        let (stk_in, ud_in, cnt) = (&c.inputs[1], &c.inputs[2], &c.inputs[3]);
        let (tag, val) = (support::word_at(stk_in, 0x44), support::word_at(stk_in, 0x40));
        assert_eq!(support::word_at(&c.outputs[0], 0), 0, "the exe returns 0 values, case {}", c.index);
        let off = if tag == 7 { 0x18 } else { 0 };
        let is_stamp = (tag == 7 || tag == 2) && val != 0;
        if is_stamp {
            let ticks_before = support::word_at(ud_in, off);
            let counter = support::word_at(cnt, 0);
            sh.drive_clock(ticks_before, 0);
            sh.exec("STAMP = Sys.MainTimeStamp()", "stamp").expect("stamp");
            sh.drive_clock(counter, 0);
            let n: f64 = sh.eval("return select('#', Sys.TimeStampMark(STAMP))").expect("eval");
            assert_eq!(n, 0.0, "no value, case {}", c.index);
            assert_eq!(stamp_word(&sh, "STAMP"), support::word_at(&c.outputs[2], off), "the tick word after the mark, case {}", c.index);
            marked += 1;
        } else {
            // The NULL-pointer row has no `ud` buffer, so there is nothing for the exe to have written.
            assert_eq!(&c.outputs[2], ud_in, "nothing written, case {}", c.index);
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
            let n: f64 = sh.eval(&format!("return select('#', Sys.TimeStampMark({arg}))")).expect("eval");
            assert_eq!(n, 0.0, "no value, case {}", c.index);
            untouched += 1;
        }
    }
    assert!(marked > 0 && untouched > 0, "both exits are covered: {marked} marked, {untouched} untouched");
    assert_eq!(null_pointer, 1, "the row of the NULL-pointer branch");
}

/// The position of the input named `name` in a vectors file's `args` header (`L:in80,cib:heap32,...`).
fn arg_index(v: &mercs2_formats::fn_vectors::Vectors, name: &str) -> usize {
    let args = v.header("args").expect("args header");
    args.split(',').position(|a| a.split(':').next() == Some(name)).unwrap_or_else(|| panic!("no input {name} in {args}"))
}

/// The Lua source of the value in stack slot `i` of a captured `stk` block (value word at `8 * i`, tag word at `8 * i + 4`):
/// tag 3 the f32 number, 4 the string of the TString block `sa` (length at `+0xC`, bytes at `+0x10`), 0 nil, 1 a boolean,
/// 2 a light userdata of the value word, 5 a table, 6 a function, 7 a table (the VM models no full userdata).
fn slot_src(stk: &[u8], i: usize, sa: Option<&[u8]>) -> String {
    let (word, tag) = (support::word_at(stk, 8 * i), support::word_at(stk, 8 * i + 4));
    match tag {
        0 => "nil".to_string(),
        1 => (word != 0).to_string(),
        2 => light_src(word),
        3 => {
            let f = f32::from_bits(word);
            if f.is_nan() {
                "(0/0)".to_string()
            } else if f.is_infinite() {
                if f < 0.0 { "(-1/0)".to_string() } else { "(1/0)".to_string() }
            } else {
                format!("{:?}", f64::from(f))
            }
        }
        // A string whose text the spec never reads (a refused slot): any text will do.
        4 if sa.is_none() => "'x'".to_string(),
        4 => {
            let sa = sa.expect("a string row needs its TString block");
            let len = support::word_at(sa, 0xC) as usize;
            if len == 0 {
                "''".to_string()
            } else {
                let bytes: Vec<String> = sa[0x10..0x10 + len].iter().map(|b| b.to_string()).collect();
                format!("string.char({})", bytes.join(","))
            }
        }
        6 => "print".to_string(),
        _ => "{}".to_string(),
    }
}

/// The Lua source of a light userdata with value word `word`: `Sys.StringToGuid` of its hex text, and the empty string's hash for 0.
fn light_src(word: u32) -> String {
    if word == 0 {
        "String.GetHash('')".to_string()
    } else {
        format!("Sys.StringToGuid('0x{word:08x}')")
    }
}

/// The C string at the start of `block`: its bytes up to the first NUL.
fn c_string(block: &[u8]) -> Vec<u8> {
    block.iter().copied().take_while(|&b| b != 0).collect()
}

/// What a Lua call answered, as the exe's one pushed slot: `None` for no value, else the Lua value.
fn call_values(sh: &ScriptHost, call: &str) -> Vec<mercs2_luac::rt::Value> {
    let values: mercs2_luac::rt::MultiValue = sh.eval(&format!("return {call}")).expect("eval");
    values.into_iter().collect()
}

/// The exe's answer pushed at slot `i` of `stk` after a return of `eax` values: the tag word and the value word, or none.
fn pushed(eax: u32, stk_out: &[u8], i: usize) -> Option<(u32, u32)> {
    (eax == 1).then(|| (support::word_at(stk_out, 8 * i + 4), support::word_at(stk_out, 8 * i)))
}

/// Check one Lua answer against the exe's pushed slot: nil (tag 0), a boolean (tag 1), or a light userdata (tag 2).
fn same_answer(port: &[mercs2_luac::rt::Value], exe: Option<(u32, u32)>, what: &str) {
    use mercs2_luac::rt::Value;
    match exe {
        None => assert!(port.is_empty(), "{what}: the exe returns no value"),
        Some((0, _)) => assert!(matches!(port, [Value::Nil]), "{what}: the exe pushes one nil, the port answered {}", port.len()),
        Some((1, word)) => assert!(matches!(port, [Value::Boolean(b)] if *b == (word != 0)), "{what}: the exe pushes the boolean {word}"),
        Some((2, word)) => assert!(matches!(port, [Value::LightUserData(ud)] if ud.0 as usize as u32 == word), "{what}: the exe pushes the light userdata {word:#x}"),
        Some((tag, _)) => panic!("{what}: unexpected tag {tag}"),
    }
}

/// `0x005E6040` (`FUN_005e6040`, 42 bytes), `Sys.TutorialsEnabled`: the boolean `[[0x1175D3C] + 0x10] != 0`, always pushed.
#[test]
fn fn_005e6040_tutorials_enabled() {
    let text = include_str!("fn_vectors/005e6040.vec");
    let v = support::load(text, "0x005e6040");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    let (sh, probe) = probed_host();
    let (mut on, mut off) = (0, 0);
    for c in ok {
        // inputs: L, stk, cfg, cfgp; outputs: eax, L, stk.
        let flag = c.inputs[2][0x10] != 0;
        probe.borrow_mut().tutorials = flag;
        same_answer(&call_values(&sh, "Sys.TutorialsEnabled()"), pushed(support::word_at(&c.outputs[0], 0), &c.outputs[2], 8), "TutorialsEnabled");
        assert_eq!(support::word_at(&c.outputs[2], 0x40), u32::from(flag), "the exe's word, case {}", c.index);
        if flag { on += 1 } else { off += 1 }
    }
    assert!(on > 0 && off > 0, "{on} on, {off} off");
}

/// The arguments of one row of a one-argument binding spec (L, ci, stk first), as Lua source: the stack's slot 0.
fn one_arg(c: &mercs2_formats::fn_vectors::Case, stk: usize) -> String {
    slot_src(&c.inputs[stk], 0, None)
}

/// `0x005E6120` (`FUN_005e6120`, 84 bytes), `Sys.SetLuaSaveVersion`: argument 1 a number (truncated by `cvttss2si`) is stored in
/// `[0x117604C]` and nothing is answered; any other argument, or none, answers one nil and stores nothing.
fn save_version_rows(text: &str, none: bool) {
    let v = support::load(text, "0x005e6120");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    let (sh, probe) = probed_host();
    let (mut stored, mut refused) = (0, 0);
    for c in ok {
        // inputs: L, ci, stk, ver; outputs: eax, L, stk, ver.
        probe.borrow_mut().save_version.clear();
        let call = if none { "Sys.SetLuaSaveVersion()".to_string() } else { format!("Sys.SetLuaSaveVersion({})", one_arg(c, 2)) };
        let eax = support::word_at(&c.outputs[0], 0);
        let port = call_values(&sh, &call);
        let slot = if none { 0 } else { 1 };
        if eax == 1 {
            same_answer(&port, pushed(eax, &c.outputs[2], slot), &call);
            assert!(probe.borrow().save_version.is_empty(), "nothing stored, case {}", c.index);
            refused += 1;
        } else {
            assert!(port.is_empty(), "no value, case {}", c.index);
            let stored_word = support::word_at(&c.outputs[3], 0) as i32;
            assert_eq!(probe.borrow().save_version, vec![i64::from(stored_word)], "the stored word, case {}", c.index);
            stored += 1;
        }
    }
    assert!(if none { refused == 1 } else { stored > 0 && refused > 0 }, "{stored} stored, {refused} refused");
}

#[test]
fn fn_005e6120_set_lua_save_version() {
    save_version_rows(include_str!("fn_vectors/005e6120.vec"), false);
}

#[test]
fn fn_005e6120_set_lua_save_version_no_argument() {
    save_version_rows(include_str!("fn_vectors/005e6120_n0.vec"), true);
}

/// `0x005E4DA0` (`FUN_005e4da0`, 194 bytes), `Sys.SetNumberOfViewports`: an integer argument in 1..=4 is stored in `[0xD289F8]`,
/// `0x85D5D0`/`0x85A740` run, and `true` is answered; any other number, another type, or no argument answers one nil.
fn viewports_rows(text: &str, none: bool) {
    let v = support::load(text, "0x005e4da0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    let (sh, probe) = probed_host();
    let (mut set, mut refused) = (0, 0);
    for c in ok {
        // inputs: L, ci, stk, vp, obj; outputs: eax, L, stk, vp, calls (a count, then the recorded calls of the one stub).
        probe.borrow_mut().viewports.clear();
        let call = if none { "Sys.SetNumberOfViewports()".to_string() } else { format!("Sys.SetNumberOfViewports({})", one_arg(c, 2)) };
        let eax = support::word_at(&c.outputs[0], 0);
        assert_eq!(eax, 1, "one value, case {}", c.index);
        let exe = pushed(eax, &c.outputs[2], if none { 0 } else { 1 });
        let port = call_values(&sh, &call);
        same_answer(&port, exe, &call);
        let calls = support::word_at(&c.outputs[4], 0);
        if matches!(exe, Some((1, _))) {
            assert_eq!(calls, 1, "0x85A740 called once, case {}", c.index);
            assert_eq!(probe.borrow().viewports, vec![i64::from(support::word_at(&c.outputs[3], 0))], "the stored count, case {}", c.index);
            set += 1;
        } else {
            assert_eq!(calls, 0, "0x85A740 not called, case {}", c.index);
            assert!(probe.borrow().viewports.is_empty(), "nothing stored, case {}", c.index);
            refused += 1;
        }
    }
    assert!(if none { refused == 1 } else { set > 0 && refused > 0 }, "{set} set, {refused} refused");
}

#[test]
fn fn_005e4da0_set_number_of_viewports() {
    viewports_rows(include_str!("fn_vectors/005e4da0.vec"), false);
}

#[test]
fn fn_005e4da0_set_number_of_viewports_no_argument() {
    viewports_rows(include_str!("fn_vectors/005e4da0_n0.vec"), true);
}

/// `0x005E4E70` (`FUN_005e4e70`, 244 bytes), `Sys.SetTimeScale`, the argument read and the answer: argument 1 a number is read as an
/// f32 and `true` is answered; any other argument, or none, answers one nil and acts on nothing. The clamp to 0..1, the floors and the
/// flag bit (`[[0x1175CDC] + 0x3C]`, `+0x40`) are the host's `sys_set_time_scale` and are not compared here: the host is handed the
/// number the exe read.
fn time_scale_rows(text: &str, none: bool) {
    let v = support::load(text, "0x005e4e70");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    let (sh, probe) = probed_host();
    let (mut set, mut refused) = (0, 0);
    for c in ok {
        // inputs: L, ci, stk, ts, tsp; outputs: eax, L, stk, ts.
        probe.borrow_mut().time_scale.clear();
        let call = if none { "Sys.SetTimeScale()".to_string() } else { format!("Sys.SetTimeScale({})", one_arg(c, 2)) };
        let eax = support::word_at(&c.outputs[0], 0);
        assert_eq!(eax, 1, "one value, case {}", c.index);
        let exe = pushed(eax, &c.outputs[2], if none { 0 } else { 1 });
        let port = call_values(&sh, &call);
        same_answer(&port, exe, &call);
        if matches!(exe, Some((1, _))) {
            let arg = f32::from_bits(support::word_at(&c.inputs[2], 0));
            let got = probe.borrow().time_scale.clone();
            assert_eq!(got.len(), 1, "the host is told once, case {}", c.index);
            assert!(got[0].to_bits() == arg.to_bits() || (got[0].is_nan() && arg.is_nan()), "the number read, case {}", c.index);
            set += 1;
        } else {
            assert!(probe.borrow().time_scale.is_empty(), "the host is not told, case {}", c.index);
            refused += 1;
        }
    }
    assert!(if none { refused == 1 } else { set > 0 && refused > 0 }, "{set} set, {refused} refused");
}

#[test]
fn fn_005e4e70_set_time_scale_argument_and_answer() {
    time_scale_rows(include_str!("fn_vectors/005e4e70.vec"), false);
}

#[test]
fn fn_005e4e70_set_time_scale_no_argument() {
    time_scale_rows(include_str!("fn_vectors/005e4e70_n0.vec"), true);
}

/// `0x005E5310` (`FUN_005e5310`, 147 bytes), `Sys.SetAssetRequestMax`: argument 1 a number, truncated to an integer, goes to the
/// save manager's resize `0x5A22E0` and its answer is pushed as a boolean; any other argument, or none, answers one nil.
fn asset_max_rows(text: &str, none: bool, answer: bool) {
    let v = support::load(text, "0x005e5310");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    let (sh, probe) = probed_host();
    probe.borrow_mut().asset_answer = answer;
    let (mut set, mut refused) = (0, 0);
    for c in ok {
        // inputs: L, ci, stk, mgr; outputs: eax, L, stk, calls (a count, then per call the stub index, the return address, the words).
        probe.borrow_mut().asset_max.clear();
        let call = if none { "Sys.SetAssetRequestMax()".to_string() } else { format!("Sys.SetAssetRequestMax({})", one_arg(c, 2)) };
        let eax = support::word_at(&c.outputs[0], 0);
        assert_eq!(eax, 1, "one value, case {}", c.index);
        let exe = pushed(eax, &c.outputs[2], if none { 0 } else { 1 });
        same_answer(&call_values(&sh, &call), exe, &call);
        let calls = &c.outputs[3];
        if matches!(exe, Some((1, _))) {
            assert_eq!(support::word_at(calls, 0), 1, "0x5A22E0 called once, case {}", c.index);
            let n = support::word_at(calls, 12) as i32;
            assert_eq!(probe.borrow().asset_max, vec![i64::from(n)], "the size passed, case {}", c.index);
            set += 1;
        } else {
            assert_eq!(support::word_at(calls, 0), 0, "0x5A22E0 not called, case {}", c.index);
            assert!(probe.borrow().asset_max.is_empty(), "nothing passed, case {}", c.index);
            refused += 1;
        }
    }
    assert!(if none { refused == 1 } else { set > 0 }, "{set} set, {refused} refused");
}

#[test]
fn fn_005e5310_set_asset_request_max() {
    asset_max_rows(include_str!("fn_vectors/005e5310.vec"), false, true);
}

#[test]
fn fn_005e5310_set_asset_request_max_answers_false() {
    asset_max_rows(include_str!("fn_vectors/005e5310_f.vec"), false, false);
}

#[test]
fn fn_005e5310_set_asset_request_max_no_argument() {
    asset_max_rows(include_str!("fn_vectors/005e5310_n0.vec"), true, true);
}

/// `0x005E4FF0` (`FUN_005e4ff0`) `Sys.GetLevelName` and `0x005E5050` (`FUN_005e5050`) `Sys.GetMasterScriptName`: the name buffer's
/// text as a Lua string, or one nil when its first byte is 0. The pushed string object is in the exe's allocation (`mem`): its
/// length at `+0xC`, its bytes at `+0x10`.
fn name_rows(text: &str, function: &str, call: &str, master: bool) {
    let v = support::load(text, function);
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    let name_at = arg_index(&v, "name");
    let (sh, probe) = probed_host();
    let (mut strings, mut nils) = (0, 0);
    for c in ok {
        // inputs: ..., name; outputs: eax, L, stk, mem.
        let buffer = c_string(&c.inputs[name_at]);
        let text = String::from_utf8(buffer.clone()).expect("the cases are ASCII");
        if master {
            probe.borrow_mut().master = text;
        } else {
            probe.borrow_mut().level = text;
        }
        assert_eq!(support::word_at(&c.outputs[0], 0), 1, "one value, case {}", c.index);
        let tag = support::word_at(&c.outputs[2], 0x44);
        let port = call_values(&sh, call);
        if tag == 0 {
            assert!(buffer.is_empty(), "nil only for an empty buffer, case {}", c.index);
            assert!(matches!(port.as_slice(), [mercs2_luac::rt::Value::Nil]), "one nil, case {}", c.index);
            nils += 1;
        } else {
            assert_eq!(tag, 4, "a string, case {}", c.index);
            let mem = &c.outputs[3];
            let len = support::word_at(mem, 0xC) as usize;
            let exe = &mem[0x10..0x10 + len];
            assert_eq!(exe, buffer.as_slice(), "the exe's string is the buffer, case {}", c.index);
            match port.as_slice() {
                [mercs2_luac::rt::Value::String(s)] => assert_eq!(s.as_bytes().as_slice(), exe, "the string, case {}", c.index),
                other => panic!("case {}: expected one string, got {} values", c.index, other.len()),
            }
            strings += 1;
        }
    }
    assert!(strings > 0 && nils > 0, "{strings} strings, {nils} nils");
}

#[test]
fn fn_005e4ff0_get_level_name() {
    name_rows(include_str!("fn_vectors/005e4ff0.vec"), "0x005e4ff0", "Sys.GetLevelName()", false);
}

#[test]
fn fn_005e5050_get_master_script_name() {
    name_rows(include_str!("fn_vectors/005e5050.vec"), "0x005e5050", "Sys.GetMasterScriptName()", true);
}

/// `0x005E50B0` (`FUN_005e50b0`, 110 bytes), `Sys.SetLevelName`: argument 1 (a string, or a number as its text) is copied over the
/// level-name buffer; any other argument leaves it. The answer is `true` when the buffer's first byte is then non-zero, else one nil.
/// The exe's buffer after the call, read as a C string, is the host's level name.
fn set_level_rows(text: &str, kind: &str) {
    let v = support::load(text, "0x005e50b0");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    let name_at = arg_index(&v, "name");
    let stk_at = arg_index(&v, "stk");
    let sa_at = if kind == "str" { Some(arg_index(&v, "sa")) } else { None };
    let (sh, probe) = probed_host();
    let (mut named, mut empty) = (0, 0);
    for c in ok {
        // outputs: eax, L, stk, name.
        probe.borrow_mut().level = String::from_utf8(c_string(&c.inputs[name_at])).expect("ASCII");
        let call = match kind {
            "n0" => "Sys.SetLevelName()".to_string(),
            "str" => format!("Sys.SetLevelName({})", slot_src(&c.inputs[stk_at], 0, sa_at.map(|i| c.inputs[i].as_slice()))),
            _ => format!("Sys.SetLevelName({})", slot_src(&c.inputs[stk_at], 0, None)),
        };
        let port = call_values(&sh, &call);
        let slot = if kind == "n0" { 0 } else { 1 };
        let eax = support::word_at(&c.outputs[0], 0);
        assert_eq!(eax, 1, "one value, case {}", c.index);
        let exe = pushed(eax, &c.outputs[2], slot);
        same_answer(&port, exe, &call);
        let after = c_string(&c.outputs[3]);
        assert_eq!(probe.borrow().level.as_bytes().split(|&b| b == 0).next().unwrap_or(&[]), after.as_slice(), "the level name, case {}", c.index);
        if after.is_empty() { empty += 1 } else { named += 1 }
    }
    assert!(named > 0 && empty > 0, "{named} named, {empty} empty");
}

#[test]
fn fn_005e50b0_set_level_name() {
    set_level_rows(include_str!("fn_vectors/005e50b0.vec"), "str");
}

#[test]
fn fn_005e50b0_set_level_name_number_and_other_types() {
    set_level_rows(include_str!("fn_vectors/005e50b0_num.vec"), "num");
}

#[test]
fn fn_005e50b0_set_level_name_no_argument() {
    set_level_rows(include_str!("fn_vectors/005e50b0_n0.vec"), "n0");
}

/// `0x005E4910` (`FUN_005e4910`, 291 bytes), `Sys.StringToGuid`: the text (a string, or a number as its text) read as a 32-bit handle
/// word and pushed as a light userdata; a word of 0, any other argument or none pushes one nil.
fn string_to_guid_rows(text: &str, kind: &str) {
    let v = support::load(text, "0x005e4910");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    let stk_at = arg_index(&v, "stk");
    let sa_at = if kind == "str" { Some(arg_index(&v, "sa")) } else { None };
    let sh = bare_host();
    let (mut words, mut nils) = (0, 0);
    for c in ok {
        // outputs: eax, L, stk.
        let call = match kind {
            "n0" => "Sys.StringToGuid()".to_string(),
            _ => format!("Sys.StringToGuid({})", slot_src(&c.inputs[stk_at], 0, sa_at.map(|i| c.inputs[i].as_slice()))),
        };
        let eax = support::word_at(&c.outputs[0], 0);
        assert_eq!(eax, 1, "one value, case {}", c.index);
        let exe = pushed(eax, &c.outputs[2], if kind == "n0" { 0 } else { 1 });
        same_answer(&call_values(&sh, &call), exe, &call);
        if matches!(exe, Some((2, _))) { words += 1 } else { nils += 1 }
    }
    assert!(if kind == "n0" { nils == 1 } else { words > 0 && nils > 0 }, "{words} words, {nils} nils");
}

#[test]
fn fn_005e4910_string_to_guid() {
    string_to_guid_rows(include_str!("fn_vectors/005e4910.vec"), "str");
}

#[test]
fn fn_005e4910_string_to_guid_number_and_other_types() {
    string_to_guid_rows(include_str!("fn_vectors/005e4910_num.vec"), "num");
}

#[test]
fn fn_005e4910_string_to_guid_no_argument() {
    string_to_guid_rows(include_str!("fn_vectors/005e4910_n0.vec"), "n0");
}

/// `0x005E4A40` (`FUN_005e4a40`, 173 bytes), `Sys.GuidToString`: a light userdata (tag 2) answers `sprintf("0x%08X", word)`; any other
/// argument, or none, answers one nil. A full userdata (tag 7) would answer the address of its data: the port holds none, so no row has
/// one.
fn guid_to_string_rows(text: &str, kind: &str) {
    let v = support::load(text, "0x005e4a40");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    let stk_at = arg_index(&v, "stk");
    let sh = bare_host();
    let (mut texts, mut nils) = (0, 0);
    for c in ok {
        // inputs: ..., stk, ...; outputs: eax, L, stk, mem.
        let eax = support::word_at(&c.outputs[0], 0);
        assert_eq!(eax, 1, "one value, case {}", c.index);
        let stk = &c.inputs[stk_at];
        let arg = if kind == "n0" { String::new() } else { slot_src(stk, 0, None) };
        let call = format!("Sys.GuidToString({arg})");
        let slot = if kind == "n0" { 0 } else { 1 };
        let tag = support::word_at(&c.outputs[2], 8 * slot + 4);
        let port = call_values(&sh, &call);
        if tag == 0 {
            assert!(matches!(port.as_slice(), [mercs2_luac::rt::Value::Nil]), "one nil, case {}", c.index);
            nils += 1;
        } else {
            assert_eq!(tag, 4, "a string, case {}", c.index);
            let mem = &c.outputs[3];
            let len = support::word_at(mem, 0xC) as usize;
            let exe = &mem[0x10..0x10 + len];
            match port.as_slice() {
                [mercs2_luac::rt::Value::String(s)] => assert_eq!(s.as_bytes().as_slice(), exe, "the text, case {}", c.index),
                other => panic!("case {}: expected one string, got {} values", c.index, other.len()),
            }
            texts += 1;
        }
    }
    assert!(if kind == "n0" { nils == 1 } else { texts > 0 && nils > 0 }, "{texts} texts, {nils} nils");
}

#[test]
fn fn_005e4a40_guid_to_string() {
    guid_to_string_rows(include_str!("fn_vectors/005e4a40.vec"), "light");
}

#[test]
fn fn_005e4a40_guid_to_string_no_argument() {
    guid_to_string_rows(include_str!("fn_vectors/005e4a40_n0.vec"), "n0");
}

/// `0x005E4340` (`FUN_005e4340`, 288 bytes), `String.GetHash`: argument 1 a string (or a number as its text), argument 2 `true` to
/// hash the text without its first and last byte; the hash is pushed as a light userdata (a hash of 0 too); a stripped text of under 3
/// bytes, an argument that is no text, or no argument pushes one nil.
fn get_hash_rows(text: &str, kind: &str) {
    let v = support::load(text, "0x005e4340");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    let stk_at = arg_index(&v, "stk");
    let sa_at = if kind == "two" { Some(arg_index(&v, "sa")) } else { None };
    let sh = bare_host();
    let (mut hashes, mut nils) = (0, 0);
    for c in ok {
        // outputs: eax, L, stk.
        let stk = &c.inputs[stk_at];
        let first = slot_src(stk, 0, sa_at.map(|i| c.inputs[i].as_slice()));
        let call = match kind {
            "n0" => "String.GetHash()".to_string(),
            "two" => format!("String.GetHash({first}, {})", slot_src(stk, 1, None)),
            _ => format!("String.GetHash({first})"),
        };
        let eax = support::word_at(&c.outputs[0], 0);
        assert_eq!(eax, 1, "one value, case {}", c.index);
        let slot = match kind { "two" => 2, "n0" => 0, _ => 1 };
        let exe = pushed(eax, &c.outputs[2], slot);
        same_answer(&call_values(&sh, &call), exe, &call);
        if matches!(exe, Some((2, _))) { hashes += 1 } else { nils += 1 }
    }
    assert!(if kind == "n0" { nils == 1 } else { hashes > 0 && nils > 0 }, "{hashes} hashes, {nils} nils");
}

#[test]
fn fn_005e4340_get_hash() {
    get_hash_rows(include_str!("fn_vectors/005e4340.vec"), "two");
}

#[test]
fn fn_005e4340_get_hash_number_and_other_types() {
    get_hash_rows(include_str!("fn_vectors/005e4340_t1.vec"), "one");
}

#[test]
fn fn_005e4340_get_hash_no_argument() {
    get_hash_rows(include_str!("fn_vectors/005e4340_n0.vec"), "n0");
}

/// `0x005E4180` (`FUN_005e4180`, 55 bytes), `Sound.OverrideUserMusic`: calls the user-music singleton's vtable slot `+0x44`
/// (`0x6C8210`, a lone `ret`) and returns no value (`eax` 0). The port's binding returns no value either. The spec's state is the
/// singleton after its constructor `0x830640` (guard set, vtable `0xBE1D48`); the guard-clear first-call path is not run.
#[test]
fn fn_005e4180_override_user_music_returns_nothing() {
    let text = include_str!("fn_vectors/005e4180.vec");
    let v = support::load(text, "0x005e4180");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    assert!(!ok.is_empty(), "the vectors file has cases");
    let sh = bare_host();
    for c in ok {
        assert_eq!(support::word_at(&c.outputs[0], 0), 0, "the exe returns 0 values, case {}", c.index);
        assert!(call_values(&sh, "Sound.OverrideUserMusic()").is_empty(), "no value, case {}", c.index);
    }
}

/// `0x005E4200` (`FUN_005e4200`, 50 bytes), `Sound.StopAndFlushAllSounds`: with `[0xDF67F4]` set the exe stops the audio engine's
/// category (`0x6034B0`, arguments the category word, 0.0, 1) and flushes it (`0x82FBF0`, argument 1); with it clear nothing. No
/// value either way. The port's binding tells the host once per call (the host holds the running flag); a row with the flag set
/// compares the two recorded calls' arguments with what the binding stands for, a row with it clear compares only "no value".
#[test]
fn fn_005e4200_stop_and_flush_all_sounds_flag_set_rows() {
    let text = include_str!("fn_vectors/005e4200.vec");
    let v = support::load(text, "0x005e4200");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    let running_at = arg_index(&v, "running");
    let (sh, probe) = probed_host();
    let (mut running, mut idle) = (0, 0);
    for c in ok {
        // outputs: eax, calls (a count, then per call: stub index, return address, the argument words).
        assert_eq!(support::word_at(&c.outputs[0], 0), 0, "no value, case {}", c.index);
        let calls = &c.outputs[1];
        probe.borrow_mut().stop_all = 0;
        assert!(call_values(&sh, "Sound.StopAndFlushAllSounds()").is_empty(), "no value, case {}", c.index);
        if c.inputs[running_at][0] != 0 {
            assert_eq!(support::word_at(calls, 0), 2, "the two calls, case {}", c.index);
            // The first call: stub 0 (`stop_category`), its return address, then its words (category, fade, flush).
            assert_eq!(support::word_at(calls, 4), 0, "the category stop first, case {}", c.index);
            assert_eq!(support::word_at(calls, 16), 0.0f32.to_bits(), "stopped with a fade of 0.0, case {}", c.index);
            assert_eq!(support::word_at(calls, 20), 1, "flushing, case {}", c.index);
            // The second: stub 1 (`flush`), its return address, then (object, wait).
            assert_eq!(support::word_at(calls, 24), 1, "the flush second, case {}", c.index);
            assert_eq!(support::word_at(calls, 36), 1, "waiting, case {}", c.index);
            assert_eq!(probe.borrow().stop_all, 1, "the host is told once, case {}", c.index);
            running += 1;
        } else {
            assert_eq!(support::word_at(calls, 0), 0, "no calls, case {}", c.index);
            idle += 1;
        }
    }
    assert!(running > 0 && idle > 0, "{running} running, {idle} idle");
}

/// `0x005E6070` (`FUN_005e6070`, 120 bytes), `Sys.SetTutorialsEnabled`, the rows that END AT THE REFUSAL: argument 1 that is neither a
/// boolean nor nil, or no argument, answers one nil and sets nothing. The rows that reach the settings setter `0x634A30` are not run.
fn tutorials_refusal_rows(text: &str, none: bool) {
    let v = support::load(text, "0x005e6070");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case must return");
    let (sh, probe) = probed_host();
    for c in ok {
        // inputs: L, ci, stk; outputs: eax, L, stk.
        let call = if none { "Sys.SetTutorialsEnabled()".to_string() } else { format!("Sys.SetTutorialsEnabled({})", one_arg(c, 2)) };
        let eax = support::word_at(&c.outputs[0], 0);
        assert_eq!(eax, 1, "one value, case {}", c.index);
        same_answer(&call_values(&sh, &call), pushed(eax, &c.outputs[2], if none { 0 } else { 1 }), &call);
        assert!(probe.borrow().set_tutorials.is_empty(), "nothing set, case {}", c.index);
    }
}

#[test]
fn fn_005e6070_set_tutorials_enabled_refused_argument_rows() {
    tutorials_refusal_rows(include_str!("fn_vectors/005e6070.vec"), false);
}

#[test]
fn fn_005e6070_set_tutorials_enabled_no_argument() {
    tutorials_refusal_rows(include_str!("fn_vectors/005e6070_n0.vec"), true);
}
