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

use mercs2_formats::fn_vectors::Case;
use mercs2_physics::hkp::joint::{
    distance_row, linear_atom_row, linear_atom_row_op6, linear_atom_row_op7, linear_axis_row, linear_axis_row_with_rhs, linear_motor_row, linear_row_op6, linear_row_op7, linear_row_op8,
    linear_row_op9_tail, linear_row_plain, LinearMotorAtom, LinearMotorRuntime, PositionMotor,
};
use mercs2_physics::hkp::solver::{joint_header_words, modifier_velocity_record, SchemaRecord};
use support::{accumulator, compare_row, compare_untouched, cursor_moved, float, load, query, quieted, returned, same_word, snan_row, vec3, word};

/// The exe's words at the start of `exe` against the port's, after the NaN rules.
fn compare_words(c: &Case, exe: &[u8], port: &[u32]) {
    let row: Vec<f32> = port.iter().map(|&w| f32::from_bits(w)).collect();
    compare_row(c.index, snan_row(&c.inputs), exe, &row);
}

/// The columns and the origin of a 0x40-byte transform block.
fn frame(b: &[u8]) -> ([[f32; 3]; 3], [f32; 3]) {
    ([vec3(b, 0), vec3(b, 0x10), vec3(b, 0x20)], vec3(b, 0x30))
}

/// The wrappers of an atom's row, `(tfa, tfb, atom, query, cursor, rows, acc_a, acc_b)`: `port` builds the row from the
/// port's inputs, the exe's row is `len` floats of a `size`-byte record.
fn atom_rows(text: &str, va: &str, len: usize, size: u32, port: impl Fn(&Case) -> Vec<f32>) {
    let v = load(text, va);
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0), "every row returns");
    let mut axes = [0usize; 3];
    for c in &ok {
        assert_eq!((c.inputs.len(), c.outputs.len()), (8, 2), "case {}: the arguments in, cursor and rows out", c.index);
        let row = port(c);
        assert_eq!(row.len(), len);
        compare_row(c.index, snan_row(&c.inputs), &c.outputs[1], &row);
        compare_untouched(c.index, &c.inputs[5], &c.outputs[1], len, 16);
        cursor_moved(c.index, &c.inputs[4], &c.outputs[0], size);
        let axis = c.inputs[2][2];
        if axis < 3 {
            axes[usize::from(axis)] += 1;
        }
    }
    if va != "0x00a17860" {
        assert!(axes.iter().all(|&n| n > 0), "each axis of the frame is read {axes:?}");
    }
}

fn bodies(c: &Case, at: usize) -> (mercs2_physics::hkp::solver::Accumulator, mercs2_physics::hkp::solver::Accumulator) {
    (accumulator(&c.inputs[at]), accumulator(&c.inputs[at + 1]))
}

/// `0x00A179D0`: the port's item is `joint::linear_atom_row`.
#[test]
fn fn_00a179d0_linear_atom_row() {
    atom_rows(include_str!("fn_vectors/00a179d0.vec"), "0x00a179d0", 12, 0x30, |c| {
        let ((_, pa), (fb, pb), (a, b)) = (frame(&c.inputs[0]), frame(&c.inputs[1]), bodies(c, 6));
        linear_atom_row(&a, &b, pa, &fb, pb, c.inputs[2][2], &query(&c.inputs[3])).to_vec()
    });
}

/// `0x00A19A20`: the port's item is `joint::linear_atom_row_op6`.
#[test]
fn fn_00a19a20_linear_atom_row_op6() {
    atom_rows(include_str!("fn_vectors/00a19a20.vec"), "0x00a19a20", 14, 0x40, |c| {
        let ((_, pa), (fb, pb), (a, b), atom) = (frame(&c.inputs[0]), frame(&c.inputs[1]), bodies(c, 6), &c.inputs[2]);
        linear_atom_row_op6(&a, &b, [pa, pb], &fb, atom[2],[float(atom, 4), float(atom, 8)], &query(&c.inputs[3])).to_vec()
    });
}

/// `0x00A19AB0`: the port's item is `joint::linear_atom_row_op7`. One word of case 2 is the emulator's, not the
/// processor's: the atom's float `+4` there is a signalling NaN, which the harness keeps through the wrapper's
/// `fld`/`fstp` (`0xA19AFF`), so `FMUL` in `0xA239D0` meets a signalling and a quiet NaN and keeps the quiet one. An x87
/// quiets it at that load, and of the two quiet NaNs keeps the larger significand, as the port does. Both values are
/// asserted; every other word of the row, and every other case, compares. Case 4 gives the exe case 2's inputs with that
/// float already quiet, and its word 12 is the port's.
#[test]
fn fn_00a19ab0_linear_atom_row_op7() {
    atom_rows(include_str!("fn_vectors/00a19ab0.vec"), "0x00a19ab0", 14, 0x40, |c| {
        let ((_, pa), (fb, pb), (a, b), atom) = (frame(&c.inputs[0]), frame(&c.inputs[1]), bodies(c, 6), &c.inputs[2]);
        let mut row = linear_atom_row_op7(&a, &b, [pa, pb], &fb, atom[2],[float(atom, 4), float(atom, 8)], &query(&c.inputs[3])).to_vec();
        if c.index == 2 {
            assert_eq!(word(atom, 4), 0x7FA0_0000, "case 2 is the signalling-NaN case");
            assert_eq!((row[12].to_bits(), word(&c.outputs[1], 0x30)), (0x7FE0_0000, 0xFFC0_0008), "case 2: the two sides' word 12");
            row[12] = f32::from_bits(word(&c.outputs[1], 0x30));
        }
        if c.index == 4 {
            assert_eq!((word(atom, 4), word(&c.outputs[1], 0x30)), (0x7FE0_0000, 0x7FE0_0000), "case 4 is case 2 with the float quiet");
        }
        row
    });
}

/// `0x00A17860`: the port's item is `joint::distance_row`. Its compare is reached above 0, at 0 and unordered.
#[test]
fn fn_00a17860_distance_row() {
    let n = std::cell::Cell::new((0, 0, 0));
    atom_rows(include_str!("fn_vectors/00a17860.vec"), "0x00a17860", 12, 0x30, |c| {
        let ((_, pa), (_, pb), (a, b)) = (frame(&c.inputs[0]), frame(&c.inputs[1]), bodies(c, 6));
        let (above, zero, unordered) = n.get();
        n.set(if (0..3).any(|k| (pa[k] - pb[k]).is_nan()) {
            (above, zero, unordered + 1)
        } else if pa == pb {
            (above, zero + 1, unordered)
        } else {
            (above + 1, zero, unordered)
        });
        distance_row(&a, &b, pa, pb, float(&c.inputs[2], 4), &query(&c.inputs[3])).to_vec()
    });
    let (above, zero, unordered) = n.get();
    assert!(above > 0 && zero > 0 && unordered > 0, "distances above 0, at 0 and unordered: {:?}", n.get());
}

/// `0x00A1C7E0`, `(q, A, B, &cursor)` with the atom in `esi`: the port's item is `joint::linear_motor_row`. A row compares
/// the 0x44 bytes written and the runtime block; where the port answers `None` the exe writes the opcode-3 record that
/// passes one result (`SchemaRecord::Skip { results: 1 }`) and no runtime value.
#[test]
fn fn_00a1c7e0_linear_motor_row() {
    let v = load(include_str!("fn_vectors/00a1c7e0.vec"), "0x00a1c7e0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0), "every row returns");
    let (mut off, mut kept, mut stored, mut first) = (0, 0, 0, 0);
    for c in &ok {
        assert_eq!((c.inputs.len(), c.outputs.len()), (10, 3), "case {}: atom, q, A, B, cursor, rows, motor, rt, acc_a, acc_b in", c.index);
        let [atom, q_bytes, tfa, tfb, cursor, rows, motor, rt, _, _] = std::array::from_fn(|k| c.inputs[k].as_slice());
        assert_eq!((word(atom, 4), motor[8]), (0x000C_0008, 1), "case {}: the runtime offsets and the motor's type", c.index);
        let mut q = query(q_bytes);
        (q.frame_delta_time, q.frame_inv_delta_time) = (float(q_bytes, 0xC), float(q_bytes, 0x10));
        let motor_object = PositionMotor::new(float(motor, 0xC), float(motor, 0x10), float(motor, 0x14), float(motor, 0x18), float(motor, 0x1C), float(motor, 0x20));
        let port_atom = LinearMotorAtom { enabled: atom[2] != 0, axis: atom[3], target: float(atom, 8) };
        let columns = [0, 16, 32].map(|at| [float(tfb, at), float(tfb, at + 4), float(tfb, at + 8), float(tfb, at + 12)]);
        let mut runtime = LinearMotorRuntime { initialised: rt[8], last_target: float(rt, 12), memory: float(rt, 4) };
        let has_motor = word(atom, 12) != 0;
        let (a, b) = bodies(c, 8);
        let answer = linear_motor_row((&a, &b),&port_atom, has_motor.then_some(&motor_object), &columns, [vec3(tfa, 0x30), vec3(tfb, 0x30)], &mut runtime, &q);
        let snan = snan_row(&c.inputs);
        let norm = |w: u32| if snan { quieted(w) } else { w };
        let (out_rows, out_rt) = (&c.outputs[1], &c.outputs[2]);
        for at in [8, 12] {
            let port = if at == 8 { u32::from(runtime.initialised) | (word(rt, 8) & !0xFF) } else { runtime.last_target.to_bits() };
            assert!(same_word(norm(port), norm(word(out_rt, at))), "case {}: runtime +{at}: port {port:#010x}, exe {:#010x}", c.index, word(out_rt, at));
        }
        assert_eq!((&out_rt[..8], &out_rt[16..]), (&rt[..8], &rt[16..]), "case {}: the runtime's other bytes", c.index);
        match answer {
            None => {
                off += 1;
                assert_eq!((out_rows[0], out_rows[4]), (3, 1), "case {}: opcode 3 passing one result", c.index);
                compare_untouched(c.index, rows, out_rows, 2, 20);
                cursor_moved(c.index, cursor, &c.outputs[0], 0x10);
            }
            Some(record) => {
                first += usize::from(rt[8] == 0);
                kept += usize::from(rt[8] != 0 && float(atom, 8) == float(rt, 12));
                stored += usize::from(rt[8] != 0 && float(atom, 8) != float(rt, 12));
                compare_row(c.index, snan, out_rows, &record);
                compare_untouched(c.index, rows, out_rows, 17, 20);
                cursor_moved(c.index, cursor, &c.outputs[0], 0x50);
            }
        }
    }
    assert!(off >= 2 && first > 0 && kept > 0 && stored > 0, "off {off}, first {first}, kept {kept}, stored {stored}");
}

/// `0x00A22260`: the port's item is `solver::modifier_velocity_record`.
#[test]
fn fn_00a22260_modifier_velocity_record() {
    let v = load(include_str!("fn_vectors/00a22260.vec"), "0x00a22260");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0), "every row returns");
    for c in &ok {
        assert_eq!((c.inputs.len(), c.outputs.len()), (4, 2), "case {}: v, word, cursor, rows in", c.index);
        let velocity = std::array::from_fn(|k| float(&c.inputs[0], 4 * k));
        compare_words(c, &c.outputs[1], &modifier_velocity_record(velocity, word(&c.inputs[1], 0)));
        compare_untouched(c.index, &c.inputs[3], &c.outputs[1], 5, 8);
        cursor_moved(c.index, &c.inputs[2], &c.outputs[0], 0x20);
    }
}

/// `0x00A1C790`: the port's record is `SchemaRecord::JointHeader`, in the exe's bytes by `solver::joint_header_words`.
#[test]
fn fn_00a1c790_joint_header_words() {
    let v = load(include_str!("fn_vectors/00a1c790.vec"), "0x00a1c790");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (v.cases.len(), 0), "every row returns");
    for c in &ok {
        assert_eq!((c.inputs.len(), c.outputs.len()), (5, 2), "case {}: q, cursor, runtime, stride, rows in", c.index);
        let q = &c.inputs[0];
        let record = SchemaRecord::JointHeader { acc_a: word(q, 0x50) as usize, acc_b: word(q, 0x54) as usize, joint: word(q, 0x48) as usize };
        let words = joint_header_words(&record, float(&c.inputs[4], 0), c.inputs[3][0], word(&c.inputs[2], 0)).expect("a joint header");
        compare_words(c, &c.outputs[1], &words);
        compare_untouched(c.index, &c.inputs[4], &c.outputs[1], 4, 8);
        cursor_moved(c.index, &c.inputs[1], &c.outputs[0], 0x10);
    }
}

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
