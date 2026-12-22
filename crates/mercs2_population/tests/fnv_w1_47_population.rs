//! The lane w1_47_population's exe functions against the exe's own bytes. Each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for one function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's
//! machine code run in the emulator on the spec's cases), feeds the same inputs to the port's own public item and
//! compares every captured output bit for bit.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.

mod support {
    //! The loader this lane's tests share (the same reader as `mercs2_core`'s `fn_vectors_support`, kept in this file
    //! so no other lane's file is needed), and the two NaN rules the lane's notes set.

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

    /// The little-endian word at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// A float NaN: exponent all ones, mantissa not zero.
    pub fn is_nan_bits(bits: u32) -> bool {
        (bits & 0x7F80_0000) == 0x7F80_0000 && (bits & 0x007F_FFFF) != 0
    }

    /// A signalling NaN: a NaN whose top mantissa bit is clear.
    pub fn is_signalling_nan_bits(bits: u32) -> bool {
        is_nan_bits(bits) && (bits & 0x0040_0000) == 0
    }

    /// A signalling-NaN row: any float input is a signalling NaN. The harness's emulator keeps such a NaN's bits through
    /// `fld` / `fld m32` where a real x87 with the invalid exception masked (as the game runs) quiets it at the load
    /// (Intel's manual: INFERRED here, nobody has run it on hardware). The port follows the processor, so on such a row
    /// only, the top mantissa bit of every NaN output is set on both sides before comparing.
    pub fn signalling_row(input_float_bits: &[u32]) -> bool {
        input_float_bits.iter().any(|&b| is_signalling_nan_bits(b))
    }

    /// One float output, bit for bit. The invalid-operation NaN is the one pair that may differ by host: the exe (x86)
    /// gives `0xFFC00000`, an arm64 host's Rust gives `0x7FC00000`. Nothing else is loosened: any other payload, or the
    /// pair the other way round, is a difference.
    pub fn same_float(rust: f32, exe_bits: u32, signalling: bool, what: &str) {
        let mut r = rust.to_bits();
        let mut e = exe_bits;
        if signalling && is_nan_bits(r) && is_nan_bits(e) {
            r |= 0x0040_0000;
            e |= 0x0040_0000;
        }
        let host_default_nan = e == 0xFFC0_0000 && r == 0x7FC0_0000;
        assert!(r == e || host_default_nan, "{what}: rust {r:#010x} exe {e:#010x}");
    }
}

use mercs2_core::random::Lcg;
use mercs2_population::anchors::flat_forward;
use mercs2_population::density::MAX_PLAYERS;
use mercs2_population::roads::PathSpline;
use mercs2_formats::fn_vectors::Case;
use mercs2_population::spawn::{nearest_eye, nearest_eye_rise, turn_about_y, SpawnInputs};
use support::{load, returned, same_float, signalling_row, word};

/// The float at `off` of a captured or input buffer.
fn f32_at(b: &[u8], off: usize) -> f32 {
    f32::from_bits(word(b, off))
}

/// The fill the harness writes into a captured buffer the exe never stores to (`cdcdcdcd`).
const FILL: u32 = 0xCDCD_CDCD;

/// `0x0045D910`, the game LCG's integer draw (cdecl, `ret` pops 0): the exe steps `[0xDFCBAC]` twice, takes the
/// high-half joined word `(x & 0xFFFF0000) | (u >> 16)` and divides it unsigned by the argument, returning the
/// remainder. The port's step is `mercs2_core::random::Lcg::next_draw`; the divide is the one the port's callers
/// take on it (`placer.rs`, `lists.rs`, `density.rs`). The argument is never 0 in these rows: the exe faults on it.
#[test]
fn fn_0045d910_draw() {
    let v = load(include_str!("fn_vectors/0045d910.vec"), "0x0045d910");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (71, 0));
    for c in ok {
        let n = word(&c.inputs[0], 0);
        let mut rng = Lcg::new(word(&c.inputs[1], 0));
        let got = rng.next_draw() % n;
        assert_eq!(got, word(&c.outputs[0], 0), "case {} eax", c.index);
        assert_eq!(&rng.state.to_le_bytes()[..], &c.outputs[1][..], "case {} [0xDFCBAC]", c.index);
    }
}

// OPEN 0x00505D20 (and 0x00505B80 the same way): two different quiet NaNs in one operation. Case: count 1, eye0 =
// (0x7FC00001, 0, 0x7FC00002), point (0, 0). The exe's `addss xmm0, xmm2` (0x505D61) adds dx*dx (payload 1, in the
// destination) and dz*dz (payload 2). The harness gives 0x7FC00002; the port's `sse::add` (mercs2_physics hkp/sse.rs:26)
// gives 0x7FC00001, the first operand, which is what Intel's manual says an SSE add returns for two QNaNs. The harness
// runs the exe in Unicorn (QEMU), whose x86 NaN pick prefers the larger significand as the x87 does: INFERRED, not
// run on hardware. The row is left out of both specs: the emulator cannot give the processor's answer, so main
// decides (a fix to the harness's SSE NaN pick, or the row stays out). It also means no row can tell whether the
// port adds the two squares in the exe's order when both are NaN.

/// `0x00505D20`, cdecl (`eax` = `&point`, the point's x at +0 and z at +8; `ret` pops 0): the smallest squared ground
/// distance from the point to an eye, over `[0x01175D80]` eyes, in xmm0; 0 with none. The port's item is
/// `mercs2_population::spawn::nearest_eye`. The rows are counts <= `MAX_PLAYERS` (a count of 0 or below is the port's
/// no eyes): the port's `SpawnInputs` holds that many eyes, and the caller clamps to it. Counts 4 and up (the exe's tail
/// loop for 4 and its unrolled loop for 5 and up) are not covered, so the test's name says so.
#[test]
fn fn_00505d20_nearest_eye_counts_up_to_3() {
    let v = load(include_str!("fn_vectors/00505d20.vec"), "0x00505d20");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (28, 0));
    for c in ok {
        let (inp, p, words) = spawn_inputs(c);
        let got = nearest_eye(&inp, p);
        let sig = signalling_row(&words);
        same_float(got, word(&c.outputs[0], 0), sig, &format!("case {} xmm0", c.index));
    }
}

/// The spawn's inputs from one nearest-eye case: the eyes and the count from the eye and count blocks, and the point
/// from the `eax` block (x at +0, y at +4, z at +8). The words are the input floats the signalling rule looks at. The
/// count is the first block after the point, then one block per eye.
fn spawn_inputs(c: &Case) -> (SpawnInputs, [f32; 3], Vec<u32>) {
    assert!(c.inputs.len() >= 2 + MAX_PLAYERS, "case {} has a point, a count and the eyes", c.index);
    let pt = &c.inputs[0];
    // The exe's count is signed (`test edx,edx; jg`): a count of 0 or below finds no eye, as the port's 0 does.
    let views = (word(&c.inputs[1], 0) as i32).max(0) as usize;
    assert!(views <= MAX_PLAYERS, "case {} count {views} is past the port's eyes", c.index);
    let mut eyes = [[0.0f32; 3]; MAX_PLAYERS];
    let mut words = vec![word(pt, 0), word(pt, 4), word(pt, 8)];
    for (n, eye) in eyes.iter_mut().enumerate() {
        let b = &c.inputs[2 + n];
        *eye = [f32_at(b, 0), f32_at(b, 4), f32_at(b, 8)];
        words.extend([word(b, 0), word(b, 4), word(b, 8)]);
    }
    let inp = SpawnInputs {
        views,
        eyes,
        look_ahead: [[0.0; 3]; MAX_PLAYERS],
        turned: [0; MAX_PLAYERS],
        view_angle: [0.0; MAX_PLAYERS],
        flag: 0,
        camera_test: false,
        camera: [0.0; 3],
        grid: false,
        alternate_create: false,
    };
    (inp, [f32_at(pt, 0), f32_at(pt, 4), f32_at(pt, 8)], words)
}

/// `0x00505B80`, cdecl (`eax` = `&point`, the point's x, y and z at +0, +4 and +8; `edi` = `&rise`; `ret` pops 0): the
/// smallest squared ground distance from the point to an eye in xmm0, and the point's y less that eye's y at `[edi]`;
/// both 0 with no eyes. The port's item is `mercs2_population::spawn::nearest_eye_rise`. The rows are counts
/// <= `MAX_PLAYERS`, as for `0x00505D20`; counts 4 and up are not covered.
#[test]
fn fn_00505b80_nearest_eye_rise_counts_up_to_3() {
    let v = load(include_str!("fn_vectors/00505b80.vec"), "0x00505b80");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (34, 0));
    for c in ok {
        let (inp, p, words) = spawn_inputs(c);
        let (dist, rise) = nearest_eye_rise(&inp, p);
        let sig = signalling_row(&words);
        same_float(dist, word(&c.outputs[0], 0), sig, &format!("case {} xmm0", c.index));
        same_float(rise, word(&c.outputs[1], 0), sig, &format!("case {} [edi]", c.index));
    }
}

/// `0x00461470`, stdcall (`edx` = the path, its point count at +0x1C and its segment shares at +0x34; `edi` = `&segment`;
/// `xmm0` = `t`; the stack's word = `&u`; `ret 4`): the segment `t` falls in and where in it. The port's item is
/// `mercs2_population::roads::PathSpline::locate`; the path is built from the count and the shares, the only inputs
/// `locate` reads. The rows are counts 0..=16, and a NaN `t` passes unclamped on both sides.
#[test]
fn fn_00461470_locate() {
    let v = load(include_str!("fn_vectors/00461470.vec"), "0x00461470");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (68, 0));
    for c in ok {
        // The exe's count is signed (`jle`): a count of 0 or below takes the no-segment tail, as the port's no points.
        let n = (word(&c.inputs[0], 28) as i32).max(0) as usize;
        assert!(n <= 16, "case {} count {n} is past the rows", c.index);
        let shares = &c.inputs[4];
        let fractions: Vec<f32> = (0..n.saturating_sub(1)).map(|i| f32_at(shares, 4 * i)).collect();
        let mut words = vec![word(&c.inputs[2], 0)];
        words.extend((0..n.saturating_sub(1)).map(|i| word(shares, 4 * i)));
        let path = PathSpline {
            points: vec![[0.0; 3]; n],
            chords: Vec::new(),
            arcs: Vec::new(),
            tangents: Vec::new(),
            fractions,
            length: 0.0,
        };
        let (seg, u) = path.locate(f32_at(&c.inputs[2], 0));
        let sig = signalling_row(&words);
        assert_eq!(seg as u32, word(&c.outputs[0], 0), "case {} edi", c.index);
        same_float(u, word(&c.outputs[1], 0), sig, &format!("case {} u", c.index));
    }
}

/// `0x0040DE80`, thiscall (`ecx` = `&v`, `eax` = `&out`, `[esp+4]` = the angle; `ret` pops 0): `v` turned about Y
/// through the sine table. The port's item is `mercs2_population::spawn::turn_about_y`. Only `out`'s three floats are
/// written; its fourth word keeps the harness fill.
#[test]
fn fn_0040de80_turn_about_y() {
    let v = load(include_str!("fn_vectors/0040de80.vec"), "0x0040de80");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (124, 0));
    for c in ok {
        let inp = &c.inputs[0];
        let vec3 = [f32::from_bits(word(inp, 0)), f32::from_bits(word(inp, 4)), f32::from_bits(word(inp, 8))];
        let angle = f32::from_bits(word(&c.inputs[2], 0));
        let got = turn_about_y(vec3, angle);
        let out = &c.outputs[0];
        let sig = signalling_row(&[word(inp, 0), word(inp, 4), word(inp, 8), word(&c.inputs[2], 0)]);
        for (k, g) in got.iter().enumerate() {
            same_float(*g, word(out, 4 * k), sig, &format!("case {} out word {k}", c.index));
        }
        assert_eq!(word(out, 12), FILL, "case {} the exe writes nothing past out.z", c.index);
    }
}

/// `0x0040DFD0`, cdecl (`esi` = the result, `edi` = the row; `ret` pops 0): the row's X and Z over the root of
/// `x·x + z·z`, Y zero; all zero when that root is 0. The port's item is `mercs2_population::anchors::flat_forward`.
/// Only the result's three floats are written; its fourth word keeps the harness fill.
#[test]
fn fn_0040dfd0_flat_forward() {
    let v = load(include_str!("fn_vectors/0040dfd0.vec"), "0x0040dfd0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (99, 0));
    for c in ok {
        let row = &c.inputs[1];
        let vec3 = [f32::from_bits(word(row, 0)), f32::from_bits(word(row, 4)), f32::from_bits(word(row, 8))];
        let got = flat_forward(vec3);
        let out = &c.outputs[0];
        let sig = signalling_row(&[word(row, 0), word(row, 4), word(row, 8)]);
        for (k, g) in got.iter().enumerate() {
            same_float(*g, word(out, 4 * k), sig, &format!("case {} out word {k}", c.index));
        }
        assert_eq!(word(out, 12), FILL, "case {} the exe writes nothing past out.z", c.index);
    }
}
