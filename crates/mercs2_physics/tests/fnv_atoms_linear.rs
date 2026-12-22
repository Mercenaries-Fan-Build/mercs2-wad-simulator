//! The job atoms_linear's exe functions against the exe's own bytes. Each test reads the vectors file `mercs2_probe fn-vectors`
//! wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's machine code run in the emulator on
//! the spec's cases), feeds the same inputs to the port's own item that does the function's work, and compares every
//! captured output bit for bit.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.
//! Control word `0x027F` in every spec: the physics step runs on the main thread (`READ_PHYSICS_THREAD.md` points 1-2).

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    use mercs2_physics::hkp::solver::{Accumulator, AccumulatorKind, QueryIn};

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

    /// The little-endian dword at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    pub fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    /// A signalling single: exponent all ones, fraction not zero, top fraction bit clear.
    fn is_snan(w: u32) -> bool {
        (w & 0x7F80_0000) == 0x7F80_0000 && (w & 0x007F_FFFF) != 0 && (w & 0x0040_0000) == 0
    }

    /// Whether any word of a row's inputs is a signalling NaN.
    pub fn snan_row(inputs: &[Vec<u8>]) -> bool {
        inputs.iter().any(|bytes| bytes.as_chunks::<4>().0.iter().any(|w| is_snan(u32::from_le_bytes(*w))))
    }

    /// The signalling-NaN rule (brief, "Signalling NaNs"): the harness keeps a signalling NaN's bits through `fld m32`, and
    /// the x87 quiets it at the load, as the port's `ld` does. On a row with a signalling-NaN input the top fraction bit of
    /// every NaN word is set on both sides before comparing; every other row compares bit for bit.
    pub fn quieted(w: u32) -> u32 {
        if (w & 0x7F80_0000) == 0x7F80_0000 && (w & 0x007F_FFFF) != 0 {
            w | 0x0040_0000
        } else {
            w
        }
    }

    /// The invalid-operation NaN (brief, "The NaN an invalid operation gives"): the exe's `0xFFC00000` and the arm64
    /// port's `0x7FC00000` for the same invalid operation compare equal; nothing else is loosened.
    pub fn same_word(port: u32, exe: u32) -> bool {
        port == exe || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
    }

    /// An accumulator from the 0x80-byte block the spec gives the exe (`+1` matrixIsIdentity, `+0x30` inverse inertia and
    /// mass, `+0x40` centre of mass, `+0x50`, `+0x60`, `+0x70` the rotation's columns).
    pub fn accumulator(b: &[u8]) -> Accumulator {
        let quad = |at: usize| [float(b, at), float(b, at + 4), float(b, at + 8), float(b, at + 12)];
        Accumulator {
            kind: AccumulatorKind::Dynamic { deactivation_class: 0 },
            matrix_is_identity: b[1] != 0,
            linear_velocity: [0.0; 4],
            angular_velocity: [0.0; 4],
            inv_inertia_and_mass: quad(0x30),
            sum_linear_velocity: quad(0x40),
            rotation: [quad(0x50), quad(0x60), quad(0x70)],
        }
    }

    /// The query's fields the linear writers read, from the spec's 0x40-byte block: `+4` micro-step delta time, `+8` the
    /// substep's inverse delta time, `+0x1C` rhsFactor, `+0x20` virtMassFactor.
    pub fn query(b: &[u8]) -> QueryIn {
        QueryIn {
            sub_delta_time: 0.0,
            micro_sub_delta_time: float(b, 4),
            sub_inv_delta_time: float(b, 8),
            frame_delta_time: 0.0,
            frame_inv_delta_time: 0.0,
            inv_num_steps: 0.0,
            friction_max_factor: 0.0,
            rhs_factor: float(b, 0x1C),
            virt_mass_factor: float(b, 0x20),
            friction_rhs_factor: 0.0,
            tau: 0.0,
            damping: 0.0,
        }
    }

    pub fn vec3(b: &[u8], at: usize) -> [f32; 3] {
        [float(b, at), float(b, at + 4), float(b, at + 8)]
    }

    /// Compare the floats the exe wrote at the start of `exe` with the port's `row`, every word, after the NaN rules.
    pub fn compare_row(case: u32, snan: bool, exe: &[u8], row: &[f32]) {
        let norm = |w: u32| if snan { quieted(w) } else { w };
        for (j, x) in row.iter().enumerate() {
            let (port, exe_w) = (norm(x.to_bits()), norm(word(exe, 4 * j)));
            assert!(same_word(port, exe_w), "case {case}: word {j} (+{:#x}): port {port:#010x}, exe {exe_w:#010x}", 4 * j);
        }
    }

    /// The words of `exe_out` from word `from` up to `to` that the function does not write: each equals the word it was given.
    pub fn compare_untouched(case: u32, input: &[u8], exe_out: &[u8], from: usize, to: usize) {
        for j in from..to {
            assert_eq!(word(exe_out, 4 * j), word(input, 4 * j), "case {case}: word {j} is not written");
        }
    }

    /// The cursor the exe advanced: its output word less its input word is `bytes`.
    pub fn cursor_moved(case: u32, input: &[u8], output: &[u8], bytes: u32) {
        assert_eq!(word(output, 0).wrapping_sub(word(input, 0)), bytes, "case {case}: the cursor moves by the row's size");
    }
}

use mercs2_physics::hkp::joint::{linear_axis_row, linear_axis_row_with_rhs, linear_row_op6, linear_row_op7, linear_row_op8, linear_row_op9_tail, linear_row_plain};
use support::{accumulator, compare_row, compare_untouched, cursor_moved, float, load, query, returned, snan_row, vec3};

/// The bodies' two identity branches each reached: `(idle_a, idle_b, full)` counts.
fn branches(a: &mercs2_physics::hkp::solver::Accumulator, b: &mercs2_physics::hkp::solver::Accumulator, n: &mut (usize, usize, usize)) {
    n.0 += usize::from(a.matrix_is_identity);
    n.1 += usize::from(b.matrix_is_identity);
    n.2 += usize::from(!a.matrix_is_identity && !b.matrix_is_identity);
}

/// `0x00A22A90`, cdecl `(P, query, &cursor)`: the opcode-5 row for P's axis at P's point, rhs the gap to P's target along
/// the axis times rhsFactor. The port's item is `joint::linear_axis_row`. Every returned row compares the 0x30 bytes the exe
/// wrote and the cursor's move; both bodies' identity branches are reached.
#[test]
fn fn_00a22a90_linear_axis_row() {
    let v = load(include_str!("fn_vectors/00a22a90.vec"), "0x00a22a90");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0), "every row returns");
    let mut n = (0, 0, 0);
    for c in &ok {
        assert_eq!((c.inputs.len(), c.outputs.len()), (6, 2), "case {}: p, q, cursor, rows, acc_a, acc_b in; cursor, rows out", c.index);
        let (p, q) = (&c.inputs[0], query(&c.inputs[1]));
        let (a, b) = (accumulator(&c.inputs[4]), accumulator(&c.inputs[5]));
        branches(&a, &b, &mut n);
        let row = linear_axis_row(&a, &b, vec3(p, 0), vec3(p, 0x10), vec3(p, 0x20), &q);
        compare_row(c.index, snan_row(&c.inputs), &c.outputs[1], &row);
        compare_untouched(c.index, &c.inputs[3], &c.outputs[1], 12, 16);
        cursor_moved(c.index, &c.inputs[2], &c.outputs[0], 0x30);
    }
    assert!(n.0 > 0 && n.1 > 0 && n.2 > 0, "both identity branches of both bodies are reached {n:?}");
}

/// `0x00A230D0`, cdecl `(P, query, &cursor, rhs)`: the opcode-5 row for P's axis at P's point with the rhs given. The port's
/// item is `joint::linear_axis_row_with_rhs`. Every returned row compares the 0x30 bytes the exe wrote and the cursor's move.
#[test]
fn fn_00a230d0_linear_axis_row_with_rhs() {
    let v = load(include_str!("fn_vectors/00a230d0.vec"), "0x00a230d0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0), "every row returns");
    let mut n = (0, 0, 0);
    for c in &ok {
        assert_eq!((c.inputs.len(), c.outputs.len()), (7, 2), "case {}: p, q, cursor, rhs, rows, acc_a, acc_b in; cursor, rows out", c.index);
        let (p, q) = (&c.inputs[0], query(&c.inputs[1]));
        let (a, b) = (accumulator(&c.inputs[5]), accumulator(&c.inputs[6]));
        branches(&a, &b, &mut n);
        let row = linear_axis_row_with_rhs(&a, &b, vec3(p, 0), vec3(p, 0x20), float(&c.inputs[3], 0), &q);
        compare_row(c.index, snan_row(&c.inputs), &c.outputs[1], &row);
        compare_untouched(c.index, &c.inputs[4], &c.outputs[1], 12, 16);
        cursor_moved(c.index, &c.inputs[2], &c.outputs[0], 0x30);
    }
    assert!(n.0 > 0 && n.1 > 0 && n.2 > 0, "both identity branches of both bodies are reached {n:?}");
}

/// `0x00A23690`, cdecl `(P, query, &cursor)`: the opcode-6 row, 0x40 bytes. The port's item is `joint::linear_row_op6`. Every
/// returned row compares the 0x40 bytes the exe wrote and the cursor's move.
#[test]
fn fn_00a23690_linear_row_op6() {
    let v = load(include_str!("fn_vectors/00a23690.vec"), "0x00a23690");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0), "every row returns");
    let mut n = (0, 0, 0);
    for c in &ok {
        assert_eq!((c.inputs.len(), c.outputs.len()), (6, 2), "case {}: p, q, cursor, rows, acc_a, acc_b in; cursor, rows out", c.index);
        let (p, q) = (&c.inputs[0], query(&c.inputs[1]));
        let (a, b) = (accumulator(&c.inputs[4]), accumulator(&c.inputs[5]));
        branches(&a, &b, &mut n);
        let row = linear_row_op6(&a, &b, vec3(p, 0), vec3(p, 0x10), vec3(p, 0x20), [float(p, 0x30), float(p, 0x34)], &q);
        compare_row(c.index, snan_row(&c.inputs), &c.outputs[1], &row);
        compare_untouched(c.index, &c.inputs[3], &c.outputs[1], 14, 16);
        cursor_moved(c.index, &c.inputs[2], &c.outputs[0], 0x40);
    }
    assert!(n.0 > 0 && n.1 > 0 && n.2 > 0, "both identity branches of both bodies are reached {n:?}");
}

/// `0x00A239D0`, cdecl `(P, query, &cursor)`: the opcode-7 row, 0x40 bytes. The port's item is `joint::linear_row_op7`. Every
/// returned row compares the 0x40 bytes the exe wrote and the cursor's move.
#[test]
fn fn_00a239d0_linear_row_op7() {
    let v = load(include_str!("fn_vectors/00a239d0.vec"), "0x00a239d0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0), "every row returns");
    let mut n = (0, 0, 0);
    for c in &ok {
        assert_eq!((c.inputs.len(), c.outputs.len()), (6, 2), "case {}: p, q, cursor, rows, acc_a, acc_b in; cursor, rows out", c.index);
        let (p, q) = (&c.inputs[0], query(&c.inputs[1]));
        let (a, b) = (accumulator(&c.inputs[4]), accumulator(&c.inputs[5]));
        branches(&a, &b, &mut n);
        let row = linear_row_op7(&a, &b, vec3(p, 0), vec3(p, 0x10), vec3(p, 0x20), [float(p, 0x30), float(p, 0x34)], &q);
        compare_row(c.index, snan_row(&c.inputs), &c.outputs[1], &row);
        compare_untouched(c.index, &c.inputs[3], &c.outputs[1], 14, 16);
        cursor_moved(c.index, &c.inputs[2], &c.outputs[0], 0x40);
    }
    assert!(n.0 > 0 && n.1 > 0 && n.2 > 0, "both identity branches of both bodies are reached {n:?}");
}

/// `0x00A227A0`, cdecl `(P, query, &cursor)`: the opcode-8 row, 0x40 bytes of which the first 0xD words are written. The port's
/// item is `joint::linear_row_op8`. Every returned row compares those words, that the other three are as given, and the
/// cursor's move.
#[test]
fn fn_00a227a0_linear_row_op8() {
    let v = load(include_str!("fn_vectors/00a227a0.vec"), "0x00a227a0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0), "every row returns");
    let mut n = (0, 0, 0);
    for c in &ok {
        assert_eq!((c.inputs.len(), c.outputs.len()), (7, 2), "case {}: p, q, cursor, rows, lim, acc_a, acc_b in; cursor, rows out", c.index);
        let (p, q) = (&c.inputs[0], query(&c.inputs[1]));
        let (a, b) = (accumulator(&c.inputs[5]), accumulator(&c.inputs[6]));
        branches(&a, &b, &mut n);
        let row = linear_row_op8(&a, &b, vec3(p, 0), vec3(p, 0x10), float(&c.inputs[4], 4), float(p, 0x20), &q);
        compare_row(c.index, snan_row(&c.inputs), &c.outputs[1], &row);
        compare_untouched(c.index, &c.inputs[3], &c.outputs[1], 13, 16);
        cursor_moved(c.index, &c.inputs[2], &c.outputs[0], 0x40);
    }
    assert!(n.0 > 0 && n.1 > 0 && n.2 > 0, "both identity branches of both bodies are reached {n:?}");
}

/// `0x00A24650`, cdecl `(axis, point, query, &row, &inv_k)`: the 0x30-byte row without an opcode and its 1/K. The port's item
/// is `joint::linear_row_plain`. Every returned row compares the row's 12 words and the float at `inv_k`.
#[test]
fn fn_00a24650_linear_row_plain() {
    let v = load(include_str!("fn_vectors/00a24650.vec"), "0x00a24650");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0), "every row returns");
    let mut n = (0, 0, 0);
    for c in &ok {
        assert_eq!((c.inputs.len(), c.outputs.len()), (7, 2), "case {}: axis, point, q, row, inv_k, acc_a, acc_b in; row, inv_k out", c.index);
        let axis = &c.inputs[0];
        let (a, b) = (accumulator(&c.inputs[5]), accumulator(&c.inputs[6]));
        branches(&a, &b, &mut n);
        let row = linear_row_plain(&a, &b, [float(axis, 0), float(axis, 4), float(axis, 8), float(axis, 12)], vec3(&c.inputs[1], 0));
        let snan = snan_row(&c.inputs);
        compare_row(c.index, snan, &c.outputs[0], &row);
        compare_row(c.index, snan, &c.outputs[1], &[row[7]]);
    }
    assert!(n.0 > 0 && n.1 > 0 && n.2 > 0, "both identity branches of both bodies are reached {n:?}");
}

/// `0x00A24920`, cdecl `(P, query, &rhs, &cursor)`: the opcode-9 tail of a 0x50-byte record. The port's item is
/// `joint::linear_row_op9_tail`. Every returned row compares the float written at `rhs + 0xC`, that the other words of that
/// block are as given, the record's 0x14 words and the cursor's move of 0x50.
#[test]
fn fn_00a24920_linear_row_op9_tail() {
    let v = load(include_str!("fn_vectors/00a24920.vec"), "0x00a24920");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0), "every row returns");
    for c in &ok {
        assert_eq!((c.inputs.len(), c.outputs.len()), (5, 3), "case {}: p, q, rhs, cursor, record in; rhs, cursor, record out", c.index);
        let (p, q) = (&c.inputs[0], query(&c.inputs[1]));
        let mut record: [f32; 17] = std::array::from_fn(|j| float(&c.inputs[4], 4 * j));
        let mut rhs = 0.0;
        linear_row_op9_tail(&mut record, &mut rhs, [float(p, 0), float(p, 4), float(p, 8), float(p, 12), float(p, 16), float(p, 20)], &q);
        let snan = snan_row(&c.inputs);
        compare_row(c.index, snan, &c.outputs[2], &record);
        compare_untouched(c.index, &c.inputs[4], &c.outputs[2], 17, 20);
        assert!(c.outputs[0][..0xC].iter().all(|&byte| byte == 0), "case {}: the block's other words stay zero", c.index);
        compare_row(c.index, snan, &c.outputs[0][0xC..], &[rhs]);
        cursor_moved(c.index, &c.inputs[3], &c.outputs[1], 0x50);
    }
}
