//! The game-session object's and the pose packers' functions (`0x6D0000..0x6D1620`) against the exe's own bytes: each test
//! reads the vectors files that `mercs2_probe fn-vectors` wrote for the function's specs (`tests/fn_vectors/<va>[_variant].yaml`
//! -> `.vec`), feeds the same inputs to the port's own item and compares every captured output and every call the exe made
//! to the stubs that stand for what the port does not have (the channels' and states' vtable slots, `0x6D2DD0`, `0x6D30F0`).
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<name>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<name>.vec`
//! (`006d1620` also takes `--dump <the mid-mission dump>`: it runs msvcr80's `floor`).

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

    /// Every case, after checking that all of them returned and that there are `rows` of them.
    pub fn all_returned(v: &Vectors, rows: usize) -> Vec<&Case> {
        assert_eq!(v.cases.len(), rows, "the number of rows in the vectors file");
        for c in &v.cases {
            assert_eq!(c.end, End::Returned, "case {} returned", c.index);
        }
        v.cases.iter().collect()
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// One call a recording stub saw (the layout `mercs2_probe`'s `fn_vectors` module doc gives for the `calls` output).
    pub struct Call {
        pub stub: u32,
        pub words: Vec<u32>,
        pub bytes: Vec<Vec<u8>>,
    }

    /// Decode a `calls` output. `layout[stub]` lists each argument's byte count (0 = a word only).
    pub fn calls(out: &[u8], layout: &[&[usize]]) -> Vec<Call> {
        let n = word(out, 0) as usize;
        let mut at = 4;
        let mut v = Vec::with_capacity(n);
        for _ in 0..n {
            let stub = word(out, at);
            at += 8;
            let mut words = Vec::new();
            let mut bytes = Vec::new();
            for &len in layout[stub as usize] {
                words.push(word(out, at));
                at += 4;
                bytes.push(out[at..at + len].to_vec());
                at += len;
            }
            v.push(Call { stub, words, bytes });
        }
        assert_eq!(at, out.len(), "the calls output is decoded to its end");
        v
    }

    /// The exe's AL: `eax`'s low byte, which is 0 or 1 for these functions.
    pub fn al(eax: &[u8]) -> bool {
        assert!(eax[0] <= 1, "AL is a bool");
        eax[0] == 1
    }
}

use mercs2_net::game_session::{
    copy_player_record, pose_defaults, pose_position_pack, pose_reset, pose_velocity_pack, sort_by_key_descending, GameSession,
    PoseHost, PoseRecord, SessionChannel, SessionLinks, SessionState, StateListener, StateMachine, PLAYER_RECORD_LEN,
    POSE_RECORD_LEN,
};
use std::cell::RefCell;
use std::rc::Rc;
use support::{al, all_returned, calls, load, word};

/// The x87 rule of BRIEF_LANE.md: the processor quiets a signalling NaN at `fld m32`, the harness's emulator keeps its bits.
/// On a row whose float input is a signalling NaN only, every NaN float output gets its top mantissa bit set on both sides.
fn quiet_if_nan(bits: u32) -> u32 {
    if (bits & 0x7F80_0000) == 0x7F80_0000 && (bits & 0x007F_FFFF) != 0 {
        bits | 0x0040_0000
    } else {
        bits
    }
}

fn is_snan(bits: u32) -> bool {
    (bits & 0x7F80_0000) == 0x7F80_0000 && (bits & 0x007F_FFFF) != 0 && (bits & 0x0040_0000) == 0
}

/// `0x6D0000`: the 0x74-byte per-player record copy.
#[test]
fn fn_006d0000_player_record_copy() {
    const INT_WORDS: [usize; 8] = [0x00, 0x04, 0x14, 0x24, 0x34, 0x44, 0x54, 0x64];
    let v = load(include_str!("fn_vectors/006d0000.vec"), "0x006d0000");
    let rows = all_returned(&v, 43);
    let mut snan_rows = 0;
    for c in rows {
        let src: [u8; PLAYER_RECORD_LEN] = c.inputs[1].clone().try_into().expect("the source is 0x74 bytes");
        let mut dst = [0xCDu8; PLAYER_RECORD_LEN];
        copy_player_record(&mut dst, &src);
        let mut exe = c.outputs[0].clone();
        let snan = (0..PLAYER_RECORD_LEN).step_by(4).any(|at| !INT_WORDS.contains(&at) && is_snan(word(&src, at)));
        if snan {
            snan_rows += 1;
            let mut got = dst;
            for at in (0..PLAYER_RECORD_LEN).step_by(4) {
                if !INT_WORDS.contains(&at) {
                    let g = quiet_if_nan(word(&got, at));
                    got[at..at + 4].copy_from_slice(&g.to_le_bytes());
                    let e = quiet_if_nan(word(&exe, at));
                    exe[at..at + 4].copy_from_slice(&e.to_le_bytes());
                }
            }
            assert_eq!(got.to_vec(), exe, "case {}: the copy on a signalling-NaN row", c.index);
        } else {
            assert_eq!(dst.to_vec(), exe, "case {}: the copy", c.index);
        }
    }
    assert!(snan_rows > 0, "the vectors hold signalling-NaN rows");
}

/// A recording channel: one per `this` object of the spec; answers come from the variant's lists in call order.
#[derive(Default)]
struct Script {
    ready: Vec<bool>,
    open: Vec<bool>,
    ri: usize,
    oi: usize,
    /// `(stub, id, index)`: stub 0 = ready, 1 = open.
    log: Vec<(u32, u32, u32)>,
}

struct Chan {
    id: u32,
    script: Rc<RefCell<Script>>,
}

impl SessionChannel for Chan {
    fn ready(&mut self) -> bool {
        let mut s = self.script.borrow_mut();
        let a = s.ready[s.ri];
        s.ri += 1;
        s.log.push((0, self.id, 0));
        a
    }

    fn open(&mut self, index: i32) -> bool {
        let mut s = self.script.borrow_mut();
        let a = s.open[s.oi];
        s.oi += 1;
        s.log.push((1, self.id, index as u32));
        a
    }
}

/// The exe's calls to the two channel stubs as `(stub, id, index)`; `id` is the word at `+4` of the `this` bytes.
fn exe_channel_calls(out: &[u8]) -> Vec<(u32, u32, u32)> {
    calls(out, &[&[8], &[8, 0]])
        .iter()
        .map(|k| (k.stub, word(&k.bytes[0], 4), if k.stub == 1 { k.words[1] } else { 0 }))
        .collect()
}

/// A session built from a row's inputs: `sess` (session bytes), `links`, `chp` (primary), `chq` (per-player).
fn build_session(sess: &[u8], links: &[u8], chp: &[u8], chq: &[u8], script: &Rc<RefCell<Script>>) -> GameSession {
    let links_obj = if word(sess, 0x40) == 0 {
        None
    } else {
        let chan = |ptr: u32, obj: &[u8]| -> Option<Box<dyn SessionChannel>> {
            if ptr == 0 {
                None
            } else {
                Some(Box::new(Chan { id: word(obj, 4), script: script.clone() }))
            }
        };
        Some(SessionLinks { per_player: chan(word(links, 0x24), chq), primary: chan(word(links, 0x28), chp) })
    };
    GameSession {
        state: word(sess, 0xC) as i32,
        player_count: word(sess, 0x10) as i32,
        links: links_obj,
        machine: StateMachine { current: -1, states: Vec::new(), listener: None },
    }
}

struct Variant {
    text: &'static str,
    ready: &'static [bool],
    open: &'static [bool],
    rows: usize,
}

/// `0x6D06F0` (`edx` = session, `ecx` = index) in the five variants of the channels' answers.
#[test]
fn fn_006d06f0_slot_open() {
    let variants = [
        Variant { text: include_str!("fn_vectors/006d06f0_all_true.vec"), ready: &[true, true], open: &[true, true], rows: 70 },
        Variant { text: include_str!("fn_vectors/006d06f0_r1f.vec"), ready: &[false, true], open: &[true, true], rows: 70 },
        Variant { text: include_str!("fn_vectors/006d06f0_r2f.vec"), ready: &[true, false], open: &[true, true], rows: 70 },
        Variant { text: include_str!("fn_vectors/006d06f0_o1f.vec"), ready: &[true, true], open: &[false, true], rows: 70 },
        Variant { text: include_str!("fn_vectors/006d06f0_o2f.vec"), ready: &[true, true], open: &[true, false], rows: 70 },
    ];
    let (mut trues, mut falses, mut calls_seen) = (0, 0, 0);
    let (mut null_links, mut null_prim, mut null_per) = (0, 0, 0);
    let mut states_seen = [false; 5];
    for var in &variants {
        let v = load(var.text, "0x006d06f0");
        for c in all_returned(&v, var.rows) {
            let script = Rc::new(RefCell::new(Script {
                ready: var.ready.to_vec(),
                open: var.open.to_vec(),
                ..Script::default()
            }));
            let mut s = build_session(&c.inputs[0], &c.inputs[2], &c.inputs[3], &c.inputs[4], &script);
            let got = s.slot_open(c.input_u32(1) as i32);
            assert_eq!(got, al(&c.outputs[0]), "case {}: the result", c.index);
            assert_eq!(c.outputs[1], c.inputs[0], "case {}: the session is not written", c.index);
            assert_eq!(script.borrow().log, exe_channel_calls(&c.outputs[2]), "case {}: the channel calls, in order", c.index);
            if got {
                trues += 1;
            } else {
                falses += 1;
            }
            calls_seen += script.borrow().log.len();
            if word(&c.inputs[0], 0x40) == 0 {
                null_links += 1;
            } else if c.inputs[3].is_empty() {
                null_prim += 1;
            } else if c.inputs[4].is_empty() {
                null_per += 1;
            }
            if let Some(slot) = states_seen.get_mut(word(&c.inputs[0], 0xC) as usize) {
                *slot = true;
            }
        }
    }
    assert!(trues > 0 && falses > 0 && calls_seen > 0);
    assert_eq!(states_seen, [true; 5], "states 0..4 were all run");
    assert!(null_links > 0 && null_prim > 0 && null_per > 0, "NULL links, primary and per-player channels were run");
}

/// `0x6D07B0` (`esi` = session): the primary channel ready and opened for 0.
#[test]
fn fn_006d07b0_primary_open() {
    let variants = [
        Variant { text: include_str!("fn_vectors/006d07b0_all_true.vec"), ready: &[true], open: &[true], rows: 10 },
        Variant { text: include_str!("fn_vectors/006d07b0_r1f.vec"), ready: &[false], open: &[true], rows: 10 },
        Variant { text: include_str!("fn_vectors/006d07b0_o1f.vec"), ready: &[true], open: &[false], rows: 10 },
    ];
    let (mut trues, mut falses, mut null_links, mut null_prim) = (0, 0, 0, 0);
    for var in &variants {
        let v = load(var.text, "0x006d07b0");
        for c in all_returned(&v, var.rows) {
            let script = Rc::new(RefCell::new(Script {
                ready: var.ready.to_vec(),
                open: var.open.to_vec(),
                ..Script::default()
            }));
            let mut s = build_session(&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.inputs[3], &script);
            let got = s.primary_open();
            assert_eq!(got, al(&c.outputs[0]), "case {}: the result", c.index);
            assert_eq!(c.outputs[1], c.inputs[0], "case {}: the session is not written", c.index);
            assert_eq!(script.borrow().log, exe_channel_calls(&c.outputs[2]), "case {}: the channel calls, in order", c.index);
            if got {
                trues += 1;
            } else {
                falses += 1;
            }
            if word(&c.inputs[0], 0x40) == 0 {
                null_links += 1;
            } else if word(&c.inputs[1], 0x28) == 0 {
                null_prim += 1;
            }
        }
    }
    assert!(trues > 0 && falses > 0 && null_links > 0 && null_prim > 0);
}

/// `0x6D0860` (`esi` = session, one stacked index): the per-player channel ready and opened for the index.
#[test]
fn fn_006d0860_per_player_open() {
    let variants = [
        Variant { text: include_str!("fn_vectors/006d0860_all_true.vec"), ready: &[true], open: &[true], rows: 18 },
        Variant { text: include_str!("fn_vectors/006d0860_r1f.vec"), ready: &[false], open: &[true], rows: 18 },
        Variant { text: include_str!("fn_vectors/006d0860_o1f.vec"), ready: &[true], open: &[false], rows: 18 },
    ];
    let (mut trues, mut falses, mut null_links, mut null_per) = (0, 0, 0, 0);
    for var in &variants {
        let v = load(var.text, "0x006d0860");
        for c in all_returned(&v, var.rows) {
            let script = Rc::new(RefCell::new(Script {
                ready: var.ready.to_vec(),
                open: var.open.to_vec(),
                ..Script::default()
            }));
            let mut s = build_session(&c.inputs[0], &c.inputs[2], &c.inputs[3], &c.inputs[4], &script);
            let got = s.per_player_open(c.input_u32(1) as i32);
            assert_eq!(got, al(&c.outputs[0]), "case {}: the result", c.index);
            assert_eq!(c.outputs[1], c.inputs[0], "case {}: the session is not written", c.index);
            assert_eq!(script.borrow().log, exe_channel_calls(&c.outputs[2]), "case {}: the channel calls, in order", c.index);
            if got {
                trues += 1;
            } else {
                falses += 1;
            }
            if word(&c.inputs[0], 0x40) == 0 {
                null_links += 1;
            } else if word(&c.inputs[2], 0x24) == 0 {
                null_per += 1;
            }
        }
    }
    assert!(trues > 0 && falses > 0 && null_links > 0 && null_per > 0);
}

/// `(stub, id, from, to)`: stub 0 = enter, 1 = leave, 2 = changed.
type StateLog = Rc<RefCell<Vec<(u32, u32, u32, u32)>>>;

struct StateObj {
    id: u32,
    log: StateLog,
}

impl SessionState for StateObj {
    fn enter(&mut self) {
        self.log.borrow_mut().push((0, self.id, 0, 0));
    }

    fn leave(&mut self) {
        self.log.borrow_mut().push((1, self.id, 0, 0));
    }
}

struct Listener {
    id: u32,
    log: StateLog,
}

impl StateListener for Listener {
    fn changed(&mut self, from: i32, to: i32) {
        self.log.borrow_mut().push((2, self.id, from as u32, to as u32));
    }
}

/// `0x6D0810` (`eax` = session): the state machine moves to state 3.
#[test]
fn fn_006d0810_enter_state_3() {
    let v = load(include_str!("fn_vectors/006d0810.vec"), "0x006d0810");
    let mut previous_seen = [false; 5];
    for c in all_returned(&v, 5) {
        let sess = &c.inputs[0];
        let log = Rc::new(RefCell::new(Vec::new()));
        let states: Vec<Box<dyn SessionState>> = (0..4)
            .map(|i| Box::new(StateObj { id: word(&c.inputs[1 + i], 4), log: log.clone() }) as Box<dyn SessionState>)
            .collect();
        assert_eq!(states.len(), 4);
        let mut s = GameSession {
            state: 0,
            player_count: 0,
            links: None,
            machine: StateMachine {
                current: word(sess, 0x160) as i32,
                states,
                listener: Some(Box::new(Listener { id: word(&c.inputs[5], 4), log: log.clone() })),
            },
        };
        let from = s.machine.current;
        s.enter_state_3();
        let mut out = sess.clone();
        out[0x160..0x164].copy_from_slice(&(s.machine.current as u32).to_le_bytes());
        assert_eq!(out, c.outputs[0], "case {}: the table's current state", c.index);
        // Stubs: 0 enter, 1 leave, 2 changed (this, table, from, to).
        let exe: Vec<(u32, u32, u32, u32)> = calls(&c.outputs[1], &[&[8], &[8], &[8, 0, 0, 0]])
            .iter()
            .map(|k| match k.stub {
                2 => (2, word(&k.bytes[0], 4), k.words[2], k.words[3]),
                s => (s, word(&k.bytes[0], 4), 0, 0),
            })
            .collect();
        assert_eq!(*log.borrow(), exe, "case {}: the state and listener calls, in order", c.index);
        if let Some(slot) = previous_seen.get_mut((from + 1) as usize) {
            *slot = true;
        }
    }
    assert_eq!(previous_seen, [true; 5], "previous states -1..3 were all run");
}

/// `0x6D08B0` (`ecx` = count, `esi` = the array of pointers to keyed records).
#[test]
fn fn_006d08b0_sort_by_key_descending() {
    let v = load(include_str!("fn_vectors/006d08b0.vec"), "0x006d08b0");
    let (mut sorted_rows, mut tie_rows, mut swap_rows) = (0, 0, 0);
    for c in all_returned(&v, 311) {
        let arr = &c.inputs[0];
        let count = c.input_u32(1) as i32;
        let keys: Vec<f32> = (0..6).map(|i| f32::from_bits(word(&c.inputs[2 + i], 8))).collect();
        let addr: Vec<u32> = (0..6).map(|i| word(arr, 4 * i)).collect();
        let mut items: Vec<usize> = (0..6).collect();
        let swaps = sort_by_key_descending(&mut items, count, |i| keys[*i]);
        assert_eq!(swaps as u32, c.output_u32(0), "case {}: the swap count", c.index);
        let exe_order: Vec<usize> = (0..6)
            .map(|i| addr.iter().position(|a| *a == word(&c.outputs[1], 4 * i)).expect("an output pointer is an input one"))
            .collect();
        assert_eq!(items, exe_order, "case {}: the order", c.index);
        if swaps > 0 {
            swap_rows += 1;
        }
        let n = count.clamp(0, 6) as usize;
        if n > 1 && (1..n).any(|i| keys[exe_order[i]] == keys[exe_order[i - 1]]) {
            tie_rows += 1;
        }
        if n > 1 && (1..n).all(|i| keys[exe_order[i - 1]] >= keys[exe_order[i]]) {
            sorted_rows += 1;
        }
    }
    assert!(swap_rows > 0 && tie_rows > 0 && sorted_rows > 0);
}

/// The test host: records every packer call as `(stub, v bits, destination offset)`.
struct Host {
    base: usize,
    calls: Vec<(u32, [u32; 3], usize)>,
}

impl Host {
    fn new(base: usize) -> Host {
        Host { base, calls: Vec::new() }
    }
}

fn bits(v: [f32; 3]) -> [u32; 3] {
    [v[0].to_bits(), v[1].to_bits(), v[2].to_bits()]
}

impl PoseHost for Host {
    fn pack_position(&mut self, delta: [f32; 3], dest: &mut [u8]) {
        self.calls.push((0, bits(delta), dest.as_ptr() as usize - self.base));
    }

    fn pack_velocity(&mut self, v: [f32; 3], dest: &mut [u8]) {
        self.calls.push((1, bits(v), dest.as_ptr() as usize - self.base));
    }
}

fn f3(b: &[u8]) -> [f32; 3] {
    [f32::from_bits(word(b, 0)), f32::from_bits(word(b, 4)), f32::from_bits(word(b, 8))]
}

/// `0x6D09E0` (`eax` = a, `ecx` = b, `esi` = destination).
#[test]
fn fn_006d09e0_range_test_and_packer_call_only() {
    let v = load(include_str!("fn_vectors/006d09e0.vec"), "0x006d09e0");
    let (mut packed, mut refused, mut nan_packed) = (0, 0, 0);
    for c in all_returned(&v, 75) {
        let (a, b) = (f3(&c.inputs[0]), f3(&c.inputs[1]));
        let mut dest = [0u8; 8];
        let mut host = Host::new(dest.as_ptr() as usize);
        let got = pose_position_pack(&mut host, &a, &b, &mut dest);
        assert_eq!(got, al(&c.outputs[0]), "case {}: the result", c.index);
        let exe: Vec<(u32, [u32; 3], usize)> = calls(&c.outputs[1], &[&[12, 0]])
            .iter()
            .map(|k| (k.stub, bits(f3(&k.bytes[0])), 0))
            .collect();
        assert_eq!(host.calls, exe, "case {}: the pack call and its three floats", c.index);
        if got {
            packed += 1;
            if host.calls[0].1.iter().any(|w| f32::from_bits(*w).is_nan()) {
                nan_packed += 1;
            }
        } else {
            refused += 1;
        }
    }
    assert!(packed > 0 && refused > 0 && nan_packed > 0);
}

/// `0x6D0AD0` (`eax` = destination, one stacked pointer to the three floats).
#[test]
fn fn_006d0ad0_packer_call_only() {
    let v = load(include_str!("fn_vectors/006d0ad0.vec"), "0x006d0ad0");
    for c in all_returned(&v, 14) {
        let vec3 = f3(&c.inputs[1]);
        let mut dest = [0u8; 8];
        let mut host = Host::new(dest.as_ptr() as usize);
        pose_velocity_pack(&mut host, &vec3, &mut dest);
        assert_eq!(c.outputs[0], c.inputs[0], "case {}: the destination is not written", c.index);
        let exe: Vec<(u32, [u32; 3], usize)> = calls(&c.outputs[1], &[&[12, 0]])
            .iter()
            .map(|k| (1, bits(f3(&k.bytes[0])), 0))
            .collect();
        assert_eq!(host.calls, exe, "case {}: the velocity pack call and its three floats", c.index);
    }
}

/// The calls of a record function as `(stub, v bits, the 16 bytes behind the destination pointer)`: the exe's stubs record
/// those bytes, which are the input record's bytes from the destination's offset on.
fn exe_record_calls(out: &[u8]) -> Vec<(u32, [u32; 3], Vec<u8>)> {
    calls(out, &[&[12, 16], &[12, 16]]).iter().map(|k| (k.stub, bits(f3(&k.bytes[0])), k.bytes[1].clone())).collect()
}

fn record_of(rec: &[u8]) -> PoseRecord {
    PoseRecord { bytes: rec[..POSE_RECORD_LEN].try_into().expect("the record input holds the record's bytes") }
}

/// Runs `run` on every row's record and compares the record, the bytes past it and the packer calls.
/// Packer calls from index `late_from` on run after the function's own writes to the record (the exe's stubs read the
/// destination bytes at the call), so their destination bytes come from the output record.
fn check_record_function(
    text: &str,
    function: &str,
    rows: usize,
    late_from: usize,
    run: impl Fn(&mut Host, &mut PoseRecord),
) {
    let v = load(text, function);
    for c in all_returned(&v, rows) {
        let input = &c.inputs[0];
        let mut rec = record_of(input);
        let mut host = Host::new(rec.bytes.as_ptr() as usize);
        run(&mut host, &mut rec);
        assert_eq!(rec.bytes.to_vec(), c.outputs[0][..POSE_RECORD_LEN].to_vec(), "case {}: the record", c.index);
        assert_eq!(input[POSE_RECORD_LEN..], c.outputs[0][POSE_RECORD_LEN..], "case {}: bytes past the record", c.index);
        // The port's destination is a slice of the record; the exe's is the 16 bytes behind its pointer in the input record.
        let exe = exe_record_calls(&c.outputs[1]);
        assert_eq!(host.calls.len(), exe.len(), "case {}: the number of packer calls", c.index);
        for (n, (h, e)) in host.calls.iter().zip(&exe).enumerate() {
            assert_eq!((h.0, h.1), (e.0, e.1), "case {}: packer and vector", c.index);
            let at_call = if n < late_from { input } else { &c.outputs[0] };
            assert_eq!(at_call[h.2..h.2 + 16], e.2[..], "case {}: the destination's bytes", c.index);
        }
    }
}

/// `0x6D0B60` (`eax` = the record).
#[test]
fn fn_006d0b60_record_flag_and_packer_calls_only() {
    check_record_function(include_str!("fn_vectors/006d0b60.vec"), "0x006d0b60", 22, 2, |h, r| pose_reset(h, r));
}

/// `0x6D1620` (`eax` = the record).
#[test]
fn fn_006d1620_record_bytes_and_packer_calls_only() {
    check_record_function(include_str!("fn_vectors/006d1620.vec"), "0x006d1620", 22, 2, |h, r| pose_defaults(h, r));
}
