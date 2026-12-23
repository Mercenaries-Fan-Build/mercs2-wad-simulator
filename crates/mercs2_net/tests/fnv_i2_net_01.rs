//! The network manager's small exe functions (`0x6C8xxx` / `0x6C9xxx`, the static object `0x14CF228`) against the exe's
//! own bytes: each test reads the vectors file that `mercs2_probe fn-vectors` wrote for the function's spec
//! (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the same inputs to the port's own item and compares every captured
//! output.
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

    /// The cases that returned, and how many did not.
    pub fn returned(v: &Vectors) -> (Vec<&Case>, usize) {
        let ok: Vec<&Case> = v.cases.iter().filter(|c| c.end == End::Returned).collect();
        let other = v.cases.len() - ok.len();
        (ok, other)
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// One call a recording stub saw: the stub's index, its argument words and the bytes behind each argument that
    /// declares them (the layout `mercs2_probe`'s `fn_vectors` module doc gives for the `calls` output: `u32 count`, then
    /// per call `u32 stub index, u32 return address`, then per argument `u32 word` and, with `bytes: N`, N bytes).
    pub struct Call {
        pub stub: u32,
        pub words: Vec<u32>,
        pub bytes: Vec<Vec<u8>>,
    }

    /// Decode a `calls` output. `layout[stub]` lists each argument's byte count (0 = a word only).
    pub fn calls(out: &[u8], layout: &[&[usize]]) -> Vec<Call> {
        let n = word(out, 0) as usize;
        assert!(n <= (out.len() - 4) / 8, "{n} calls do not fit a calls output of {} bytes", out.len());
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
}

use mercs2_net::session::{Connection, RECORD_SIZE, Session};
use support::{calls, load, returned, word};

/// The static network manager object.
const MANAGER: u32 = 0x014C_F228;

/// `0x6C96C0` (`eax` = the manager): `[0xDFBD74]`, `[0x17C0BC8]` == 1, `+0x158`, the transport at `+0x144`, its `+0x9` and
/// `[[+0x3C]+0x24]` == 2. The exe's answer is `AL` (0 or 1).
#[test]
fn fn_006c96c0_connected() {
    let v = load(include_str!("fn_vectors/006c96c0.vec"), "0x006c96c0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (138, 0));
    let mut seen = [0usize; 2];
    for c in ok {
        let net = c.inputs[3][0] != 0;
        let mode = word(&c.inputs[4], 0);
        let mut s = Session::new();
        s.net_mode = mode;
        s.enabled = c.inputs[5][0] != 0;
        if word(&c.inputs[6], 0) != 0 {
            s.connection = Some(Connection { up: c.inputs[1][9] != 0, state: word(&c.inputs[2], 0x24) });
        }
        let al = (c.output_u32(0) & 0xFF) as u8;
        assert_eq!(u8::from(s.connected(net)), al, "case {}", c.index);
        seen[usize::from(al)] += 1;
    }
    assert!(seen[0] > 0 && seen[1] > 0, "both answers occur: {seen:?}");
}

/// `0x6C9700` (`ecx` = the manager): the same chain as `0x6C96C0`, then `AL` = the byte at `+0xF189` (any value; the port's
/// answer is a bool, so a non-zero byte is `true`).
#[test]
fn fn_006c9700_online() {
    let v = load(include_str!("fn_vectors/006c9700.vec"), "0x006c9700");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (155, 0));
    let mut online = 0;
    for c in ok {
        let net = c.inputs[3][0] != 0;
        let mode = word(&c.inputs[4], 0);
        let srv = c.inputs[7][0];
        let mut s = Session::new();
        s.enabled = c.inputs[5][0] != 0;
        s.server_online = srv != 0;
        s.net_mode = mode;
        if word(&c.inputs[6], 0) != 0 {
            s.connection = Some(Connection { up: c.inputs[1][9] != 0, state: word(&c.inputs[2], 0x24) });
        }
        let al = (c.output_u32(0) & 0xFF) as u8;
        let want_al = if s.connected(net) { srv } else { 0 };
        assert_eq!(al, want_al, "case {} the exe's AL is the +0xF189 byte once connected, else 0", c.index);
        assert_eq!(s.online(net), al != 0, "case {}", c.index);
        online += usize::from(al != 0);
    }
    assert!(online > 0, "some case is online");
}

/// `0x6C8C60`, the static constructor: the manager as the port models it after the reset it calls (`+0x158` = 1, the record
/// count at `+0x1C4` = 0, player 2's name the 64 bytes at `+0xF0E5` cleared by a memset of 0) and `eax` = the manager. The
/// vtable words and the flag byte the exe writes are the file's, not the port's: it has no object that holds them.
#[test]
fn fn_006c8c60_new() {
    let v = load(include_str!("fn_vectors/006c8c60.vec"), "0x006c8c60");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (5, 0));
    // outputs: 0 eax, 1 [0x14CF228], 2 [0x14CF22C], 3 [0x14CF238], 4 [0x14CF23C..+12], 5 +0x158, 6 +0x1C4, 7 calls
    for c in ok {
        let mut s = Session::new();
        assert_eq!(c.output_u32(0), MANAGER, "case {} returns the static manager", c.index);
        assert_eq!(u8::from(s.enabled), c.outputs[5][0], "case {} +0x158", c.index);
        assert_eq!(s.records.len() as u32, word(&c.outputs[6], 0), "case {} +0x1C4", c.index);
        let memsets = calls(&c.outputs[7], &[&[0, 0, 0]]);
        let name = memsets.iter().find(|m| m.words[0] == MANAGER + 0xF0E5).expect("the reset clears player 2's name");
        assert_eq!((name.words[1], name.words[2]), (0, 64), "case {} memset of the name", c.index);
        assert!(s.player2_name.is_empty(), "case {} player 2's name", c.index);
        // the constructor calls the reset: a manager the port has dirtied comes back to the same state
        s.enabled = c.inputs[1][0] == 0;
        s.player2_name = "x".into();
        s.records.push([1; RECORD_SIZE]);
        s.reset();
        assert_eq!(u8::from(s.enabled), c.outputs[5][0], "case {} reset +0x158", c.index);
        assert_eq!(s.records.len() as u32, word(&c.outputs[6], 0), "case {} reset +0x1C4", c.index);
        assert!(s.player2_name.is_empty(), "case {} reset name", c.index);
    }
}

// OPEN 0x6C8A20: the port's `Session::reset` leaves `connection` (+0x144) and `server_online` (+0xF189) as they were. The exe's
// reset stores 0 to +0x144 (0x6C8A4A) and 0 to +0xF189 (0x6C8B30). A manager with `connection = Some(..)` and
// `server_online = true`, after `reset()`: the exe has no transport and `0x6C9700` answers 0; the port still answers
// `online()` true. Not asserted here: `reset` has no vectors file of its own, so a test of it needs its own spec.

/// `0x6C95E0` (`edx` = the manager, the name on the stack): the address of the last record whose NUL-terminated name equals
/// the argument, or 0; none for a count of 0 or less. The cases hold names of up to seven characters, each followed by a NUL
/// inside its record; a record with no NUL (the exe reads on into the next record, and past the last one into memory the
/// port does not hold) is not covered. The port cannot hold a negative count, so the count of -1 case is the port's empty
/// list.
#[test]
fn fn_006c95e0_find_record() {
    const RECS: u32 = MANAGER + 0x1C8;
    let v = load(include_str!("fn_vectors/006c95e0.vec"), "0x006c95e0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (158, 0));
    let (mut none, mut some, mut last_of_many) = (0, 0, 0);
    for c in ok {
        let count = word(&c.inputs[2], 0) as i32;
        let mut s = Session::new();
        if count > 0 {
            assert!(count as usize <= c.inputs[3].len() / RECORD_SIZE, "case {}: {count} records are not in the input", c.index);
            for r in 0..count as usize {
                let mut rec = [0u8; RECORD_SIZE];
                rec.copy_from_slice(&c.inputs[3][r * RECORD_SIZE..(r + 1) * RECORD_SIZE]);
                s.records.push(rec);
            }
        }
        let want = c.output_u32(0);
        let got = s.find_record(&c.inputs[1]).map_or(0, |i| RECS + (i * RECORD_SIZE) as u32);
        assert_eq!(got, want, "case {} count {count}", c.index);
        if want == 0 {
            none += 1;
        } else {
            some += 1;
            if want > RECS && s.records.iter().filter(|r| r[..4] == s.records[((want - RECS) as usize) / RECORD_SIZE][..4]).count() > 1 {
                last_of_many += 1;
            }
        }
    }
    assert!(none > 0 && some > 0 && last_of_many > 0, "none {none} some {some} last-of-many {last_of_many}");
}

/// `0x6C8DE0` (`ecx` = the manager): `+0x158` = `[0x17C0BC0] != 0`; with the flag set and `[0x17C0BC8]` == 1 it calls
/// `0x6C8EE0` (`esi` = the manager) and posts the event `0x44` through `0x4BDE40` (both recorded stubs); the port returns
/// whether the exe makes those two calls.
#[test]
fn fn_006c8de0_refresh_enabled() {
    let v = load(include_str!("fn_vectors/006c8de0.vec"), "0x006c8de0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (51, 0));
    let (mut went, mut stayed) = (0, 0);
    for c in ok {
        let (flag, mode) = (word(&c.inputs[1], 0), word(&c.inputs[2], 0));
        let mut s = Session::new();
        s.enabled = c.inputs[3][0] != 0;
        s.net_mode = mode;
        let goes_on = s.refresh_enabled(flag);
        assert_eq!(u8::from(s.enabled), c.outputs[0][0], "case {} +0x158", c.index);
        let seen = calls(&c.outputs[1], &[&[0], &[4]]);
        if goes_on {
            went += 1;
            assert_eq!(seen.len(), 2, "case {} calls", c.index);
            assert_eq!((seen[0].stub, seen[0].words[0]), (0, MANAGER), "case {} 0x6C8EE0 with esi = the manager", c.index);
            assert_eq!(seen[1].stub, 1, "case {} 0x4BDE40", c.index);
            assert_eq!(seen[1].bytes[0], 0x44u32.to_le_bytes(), "case {} the event's type", c.index);
        } else {
            stayed += 1;
            assert!(seen.is_empty(), "case {} no call", c.index);
        }
    }
    assert!(went > 0 && stayed > 0);
}
