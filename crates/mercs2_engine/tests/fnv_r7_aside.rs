//! The run-out fade of a person (`mercs2_engine::alpha_anim`), against the exe's bytes. The vectors files were made by
//! `mercs2_probe fn-vectors` from the specs beside them (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`): the exe's code runs in
//! the emulator on each spec's cases and its stubs log the calls the code makes.
//!
//! `00469200`: one step of a record. The port's step makes the same calls, in the same order, with the same arguments
//! (the render object's `set_alpha`, the delete queue, the list's removal), the render object's alpha and the record's
//! bytes after the step are the exe's. The delete chain (`0x469269..0x4692DE`) is ported (`alpha_anim.rs`), but these vectors do not compare its stubs
//! (`0x6B2EC0`..`0x6CF4E0`, `0x471D40`, `0x5CDC00`): their exe-run vectors are open (round 6, F2).
//! `00596BD0`: the run-out record, its step with dt 0 and its insert into the list.
//! `005CDD40`: Object.FadeOut. Its three Lua readers are replaced in the image by the spec's code (the spec says so): what
//! the vectors pin is FadeOut's own code after the reads, its record, its step and its insert.

use mercs2_engine::alpha_anim::{fade_out, run_out, step_record, FadeHost, FadeList, FadeRecord};
use mercs2_formats::fn_vectors::{Case, End, Vectors};

/// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

/// Parse a vectors file and check it is for `function` and for the image above.
fn load(text: &str, function: &str) -> Vectors {
    let v = Vectors::parse(text).expect("vectors file parses");
    assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
    assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
    v
}

/// The cases that returned, and how many did not.
fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
    let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
    let other = v.cases.len() - ok.len();
    (ok, other)
}

/// The little-endian word at the start of `b`.
fn word(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

/// Whether the exe's float bits `exe` and the port's `port` agree. Bit for bit, with one exception: the NaN an invalid
/// operation gives (`Inf - Inf`, `0 * Inf`) is `0xFFC00000` on x86, which the exe gives, and `0x7FC00000` on the arm64
/// machine the tests run on. So that pair compares equal and nothing else is loosened (the lane's rule, `same_f32` in
/// `mercs2_ai/src/fn_vectors_support.rs`).
fn same_f32(exe: u32, port: f32) -> bool {
    exe == port.to_bits() || (exe == 0xFFC0_0000 && port.to_bits() == 0x7FC0_0000)
}

/// The exe's 20 bytes of a record and the port's record: the four floats by [`same_f32`], the flag byte exact, and the
/// three padding bytes zero.
fn same_record(exe: &[u8], port: &FadeRecord) -> bool {
    let w = |o: usize| word(&exe[o..]);
    same_f32(w(0), port.rate)
        && same_f32(w(4), port.zero)
        && same_f32(w(8), port.scale)
        && same_f32(w(12), port.rem)
        && exe[16] == port.flag
        && exe[17..20] == [0, 0, 0]
}

/// A call the step makes on the outside, in the exe's terms.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Ev {
    /// `0x649C60` on the key (the port's `set_alpha`).
    Render(u32),
    /// `0x4F30D0` with `{key, 0, 0, 0, 0}`.
    Queue(u32),
    /// `0x5E0580` on the key (the list's remove, made after a record that is over).
    Remove(u32),
    /// `0x6CF4E0` on the key (the placed object's removal, from the delete chain).
    PlacedRemove(u32),
}

/// The port's side of the host: the events in order, the alpha the render object took, and whether a render object exists.
#[derive(Default)]
struct Host {
    events: Vec<Ev>,
    alpha: Option<f32>,
    object: bool,
}

impl FadeHost for Host {
    fn set_alpha(&mut self, key: u32, alpha: f32) -> bool {
        self.events.push(Ev::Render(key));
        if self.object {
            self.alpha = Some(alpha);
        }
        self.object
    }
    fn queue_delete(&mut self, key: u32) {
        self.events.push(Ev::Queue(key));
    }
    /// The vectors' keys are not placed objects: no placed row answers (`0x6B2EC0`, `0x6CF4A0`) and no player row
    /// (`0x6CD820`, `0x6CD880`), so the delete chain queues the key alone.
    fn placed_nibble(&mut self, _: u32) -> bool {
        false
    }
    fn placed_bit4(&mut self, _: u32) -> bool {
        false
    }
    fn player(&mut self, _: u32) -> bool {
        false
    }
    fn remove_placed(&mut self, key: u32) {
        self.events.push(Ev::PlacedRemove(key));
    }
}

/// `00469200`: every returned row. The exe's render, queue and list-remove calls are the port's events; the alpha the render
/// object holds and the record's bytes after the step are the exe's.
#[test]
fn fn_00469200_step() {
    let v = load(include_str!("fn_vectors/00469200.vec"), "0x00469200");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (118, 0));
    for c in ok {
        let key = c.input_u32(1);
        let dt = c.input_f32(2);
        let mut rec = FadeRecord::from_bytes(c.inputs[3].as_slice().try_into().expect("20-byte record"));
        let mut host = Host { object: true, ..Host::default() };
        let over = step_record(&mut rec, key, dt, &mut host);
        if over {
            host.events.push(Ev::Remove(key));
        }

        let calls = v.calls(c.index as usize, 0).expect("calls decode");
        let mut exe = Vec::new();
        for call in &calls {
            match call.stub.as_str() {
                "render" => exe.push(Ev::Render(call.args[0].word)),
                "queue" => exe.push(Ev::Queue(word(&call.args[0].bytes))),
                "list_remove" => exe.push(Ev::Remove(call.args[0].word)),
                _ => {}
            }
        }
        assert_eq!(host.events, exe, "case {}: the render, queue and remove calls", c.index);

        match host.alpha {
            Some(a) => assert!(same_f32(c.output_u32(1), a), "case {}: the render object's alpha", c.index),
            None => assert_eq!(c.output_u32(1), 0, "case {}: no render object, no alpha written", c.index),
        }
        assert!(same_record(&c.outputs[2], &rec), "case {}: the record after the step", c.index);
    }
}

/// `00596BD0`: every returned row. The record the step sees and the record the list takes are the exe's 20 bytes, with
/// the key and dt 0 the exe passed; the list keeps the key.
#[test]
fn fn_00596bd0_run_out() {
    let v = load(include_str!("fn_vectors/00596bd0.vec"), "0x00596bd0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (29, 0));
    for c in ok {
        let guid = c.input_u32(0);
        let mut list = FadeList::new();
        let mut host = Host::default();
        run_out(&mut list, &mut host, guid);

        let calls = v.calls(c.index as usize, 0).expect("calls decode");
        let step = calls.iter().find(|x| x.stub == "step").expect("the step is called");
        let insert = calls.iter().find(|x| x.stub == "insert").expect("the insert is called");
        assert_eq!(step.args[1].word, guid, "case {}: the step's key", c.index);
        assert_eq!(step.args[2].word, 0.0f32.to_bits(), "case {}: the step's dt", c.index);
        assert_eq!(insert.args[0].word, guid, "case {}: the insert's key", c.index);

        let rec = list.get(guid).expect("the list holds the key");
        assert_eq!(step.args[0].bytes.as_slice(), rec.to_bytes().as_slice(), "case {}: the record the step sees", c.index);
        assert_eq!(insert.args[1].bytes.as_slice(), rec.to_bytes().as_slice(), "case {}: the record the list takes", c.index);
        assert_eq!(list.len(), 1, "case {}: one record", c.index);
        assert_eq!(host.alpha, None, "case {}: no render object in this spec's case", c.index);
        assert_eq!(host.events, vec![Ev::Render(guid)], "case {}: the step's render call", c.index);
    }
}

/// `005CDD40` (Object.FadeOut): every returned case. The guid, the duration and the flag are the spec's reader answers. A
/// case whose guid and duration reads answer makes the record the exe makes ({`1/duration` above 1e-4 else 0, 0.0, 1.0,
/// duration, flag}), one step with dt 0 and the insert under the guid, and the Lua result `true`. A case whose read fails
/// makes no record and writes the result's value 0 (the exe's error path). The Lua top moves up one value in every case.
#[test]
fn fn_005cdd40_fade_out() {
    let v = load(include_str!("fn_vectors/005cdd40.vec"), "0x005cdd40");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (38, 0));
    for c in ok {
        let guid = c.input_u32(3);
        let duration = c.input_f32(5);
        let guid_read = c.input_u32(4) != 0;
        let duration_read = c.input_u32(6) != 0;
        // The flag reader writes a byte (0 or 1) and answers with its success; FadeOut reads the byte only on a positive answer.
        let flag_read = c.input_u32(8) != 0;
        let flag = flag_read && (c.input_u32(7) as u8) != 0;

        let calls = v.calls(c.index as usize, 0).expect("calls decode");
        let stub = |name: &str| calls.iter().filter(|x| x.stub == name).collect::<Vec<_>>();
        let (stack, l) = (&c.outputs[2], &c.outputs[3]);
        assert_eq!(c.output_u32(1), 1, "case {}: FadeOut returns 1", c.index);
        assert_eq!(word(&l[8..]), 0x011A_5410, "case {}: the Lua top moved up one value", c.index);
        assert_eq!(stub("lua_result").len(), 1, "case {}: the result is made once", c.index);

        if !(guid_read && duration_read) {
            assert!(stub("step").is_empty() && stub("insert").is_empty(), "case {}: a failed read makes no record", c.index);
            assert_eq!(word(&stack[12..]), 0, "case {}: the failed read's result value is 0", c.index);
            continue;
        }
        assert_eq!((word(&stack[8..]), word(&stack[12..])), (1, 1), "case {}: the result is true", c.index);

        let mut list = FadeList::new();
        let mut host = Host::default();
        fade_out(&mut list, &mut host, guid, duration, flag);

        let step = stub("step");
        let insert = stub("insert");
        assert_eq!((step.len(), insert.len()), (1, 1), "case {}: one step and one insert", c.index);
        assert_eq!(step[0].args[1].word, guid, "case {}: the step's key", c.index);
        assert_eq!(step[0].args[2].word, 0.0f32.to_bits(), "case {}: the step's dt", c.index);
        assert_eq!(insert[0].args[2].word, guid, "case {}: the insert's key", c.index);

        let rec = list.get(guid).expect("the list holds the key");
        assert_eq!(step[0].args[0].bytes.as_slice(), rec.to_bytes().as_slice(), "case {}: the record the step sees", c.index);
        assert_eq!(insert[0].args[0].bytes.as_slice(), rec.to_bytes().as_slice(), "case {}: the record the list takes", c.index);
        assert_eq!(list.len(), 1, "case {}: one record", c.index);
    }
}
