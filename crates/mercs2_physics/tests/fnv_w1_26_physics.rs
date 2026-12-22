//! The lane w1_26_physics's exe functions against the exe's own bytes. Each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's machine
//! code run in the emulator on the spec's cases), feeds the same inputs to the port's own item that does the function's
//! work, and compares every captured output bit for bit.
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

    /// The little-endian dword at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The little-endian word at `off` of a captured buffer.
    pub fn half(b: &[u8], off: usize) -> u16 {
        u16::from_le_bytes([b[off], b[off + 1]])
    }

    /// Whether a f32 bit pattern is a signalling NaN (exponent all ones, mantissa not zero, top mantissa bit clear).
    pub fn is_snan32(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
    }

    /// The float output's bits as compared on a row whose float inputs hold a signalling NaN (`snan_row`): the NaN
    /// outputs get the top mantissa bit set on both sides. The reason is the processor, not the port: the harness
    /// emulator keeps a signalling NaN's bits through `fld`/`fst`, while the x87 the game runs (invalid exception
    /// masked) quiets it at the load (Intel's manual; INFERRED here, nobody ran it on hardware). Other rows compare bit
    /// for bit.
    pub fn quiet_on_snan_row(snan_row: bool, bits: u32) -> u32 {
        if snan_row && f32::from_bits(bits).is_nan() {
            bits | 0x0040_0000
        } else {
            bits
        }
    }

    /// Assert the exe's float output equals the port's. The one allowed difference is the invalid operation's NaN:
    /// the exe's x86 gives `0xFFC00000` (f64 `0xFFF8000000000000`) and this arm64 test machine's Rust gives
    /// `0x7FC00000` (f64 `0x7FF8000000000000`) for the same operation, so that exact pair compares equal. Nothing wider:
    /// any other NaN payload, or the pair the other way round, is a difference.
    pub fn assert_f32_bits(what: &str, exe: u32, port: u32, snan_row: bool) {
        let (e, p) = (quiet_on_snan_row(snan_row, exe), quiet_on_snan_row(snan_row, port));
        let invalid_pair = e == 0xFFC0_0000 && p == 0x7FC0_0000;
        assert!(e == p || invalid_pair, "{what}: exe {exe:#010x} port {port:#010x} (signalling-NaN row: {snan_row})");
    }
}

use mercs2_physics::hkp::entity::stamp_select_flags;
use mercs2_physics::hkp::epa::dot_rows;
use mercs2_physics::hkp::motion::Motion;
use mercs2_physics::hkp::entity::EntityProperty;
use mercs2_physics::hkp::solver::QueryIn;
use mercs2_physics::hkp::world::{Step, StepInfo};
use mercs2_physics::hkp::{Deactivator, Material, RigidBody, World};
use support::{assert_f32_bits, half, is_snan32, load, returned, word};

/// `0x8F4590`, the body of `QueryIn::new` (`solver.rs`): ecx = the QueryIn object, the SolverInfo `si` and the StepInfo
/// `step` on the stack. Writes twelve floats of the object (`+0x00`..`+0x24` and `+0x40`, `+0x44`), each a single product
/// or copy, and nothing else; the exe's copy of `si`'s substep fields is the step's substep fields in the port. The port's
/// `QueryIn::new` takes the same values: `step.substep_*` = `si+0x10C`/`+0x110` (the fields stepBegin writes there) and
/// `step.info` = `step+0x8`/`+0xC`. The port's SolverInfo and Step fields this function does not read are the port's
/// `World::default()` and zero: they are not inputs of the function. Branches: none (every case takes the one path).
#[test]
fn fn_008f4590_query_in_new() {
    let v = load(include_str!("fn_vectors/008f4590.vec"), "0x008f4590");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (457, 0));
    let f = |b: &[u8], off: usize| f32::from_bits(word(b, off));
    let mut snan_rows = 0;
    for c in ok {
        let (this_in, si_in, step_in, out) = (&c.inputs[0], &c.inputs[1], &c.inputs[2], &c.outputs[0]);
        let mut si = World::default().solver_info;
        si.tau = f(si_in, 0x04);
        si.damping = f(si_in, 0x08);
        si.tau_div_damp = f(si_in, 0x54);
        si.friction_tau_div_damp = f(si_in, 0x5C);
        si.inv_num_micro_steps = f(si_in, 0x11C);
        si.inv_num_steps = f(si_in, 0x120);
        let step = Step {
            info: StepInfo { start_time: 0.0, end_time: 0.0, delta_time: f(step_in, 0x8), inv_delta_time: f(step_in, 0xC) },
            global_accel_per_step: [0.0; 4],
            global_accel_per_substep: [0.0; 4],
            substep_delta_time: f(si_in, 0x10C),
            substep_inv_delta_time: f(si_in, 0x110),
            time_reset: None,
        };
        let snan_row = [0x04, 0x08, 0x54, 0x5C, 0x10C, 0x110, 0x11C, 0x120]
            .iter()
            .map(|&o| word(si_in, o))
            .chain([0x8, 0xC].iter().map(|&o| word(step_in, o)))
            .any(is_snan32);
        snan_rows += usize::from(snan_row);
        let q = QueryIn::new(&si, &step);
        let fields = [
            (0x00, q.sub_delta_time),
            (0x04, q.micro_sub_delta_time),
            (0x08, q.sub_inv_delta_time),
            (0x0C, q.frame_delta_time),
            (0x10, q.frame_inv_delta_time),
            (0x14, q.inv_num_steps),
            (0x18, q.friction_max_factor),
            (0x1C, q.rhs_factor),
            (0x20, q.virt_mass_factor),
            (0x24, q.friction_rhs_factor),
            (0x40, q.tau),
            (0x44, q.damping),
        ];
        for (off, port) in fields {
            assert_f32_bits(&format!("case {} QueryIn +{off:#x}", c.index), word(out, off), port.to_bits(), snan_row);
        }
        // The bytes the exe does not write come back as they went in (the object is filled 0x5A).
        assert_eq!(out[0x28..0x40], this_in[0x28..0x40], "case {} bytes +0x28..+0x40", c.index);
    }
    assert!(snan_rows > 0, "the cases include signalling-NaN rows ({snan_rows})");
}

/// `0x41BC80`, the three SSE dot products (`epa.rs` `dot_rows`, the distance test of `Ctx::expand`): ecx = out (four f32),
/// the matrix's three rows (x, y, z of each, the fourth lane unread) and the vector v on the stack, `ret 8`. Writes
/// out[k] = (m_k.z·v.z + m_k.y·v.y) + m_k.x·v.x for k = 0..2 and out[3] = +0.0, each operation one f32 SSE operation.
/// The function has 36 callers; the port's one caller is `Ctx::expand`. Branches: none.
#[test]
fn fn_0041bc80_dot_rows() {
    let v = load(include_str!("fn_vectors/0041bc80.vec"), "0x0041bc80");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (485, 0));
    let f = |b: &[u8], off: usize| f32::from_bits(word(b, off));
    let mut snan_rows = 0;
    for c in ok {
        let (m_in, v_in, out) = (&c.inputs[1], &c.inputs[2], &c.outputs[0]);
        let m_offsets = [0x00, 0x04, 0x08, 0x10, 0x14, 0x18, 0x20, 0x24, 0x28];
        let snan_row = m_offsets.iter().map(|&o| word(m_in, o)).chain((0..3).map(|k| word(v_in, 4 * k))).any(is_snan32);
        snan_rows += usize::from(snan_row);
        let m = [0x00, 0x10, 0x20].map(|row| [f(m_in, row), f(m_in, row + 4), f(m_in, row + 8), 0.0]);
        let vec = [f(v_in, 0), f(v_in, 4), f(v_in, 8)];
        let got = dot_rows(&m, &vec);
        for (k, port) in got.iter().enumerate() {
            assert_f32_bits(&format!("case {} out[{k}]", c.index), word(out, 4 * k), port.to_bits(), snan_row);
        }
    }
    assert!(snan_rows > 0, "the cases include signalling-NaN rows ({snan_rows})");
}

/// The entity `0x8D52D0` reads and writes, rebuilt as the port's body: the motion's counter at `+0xD9` and its two
/// inactive-frame words at `+0xDA` and `+0xDC` (the motion sits at entity `+0xD0`), the uid byte at `+0xC0`.
fn body_of(inp: &[u8]) -> RigidBody {
    let mut motion = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
    motion.deactivation_integrate_counter = inp[0xD9];
    motion.deactivation_num_inactive_frames = [half(inp, 0xDA), half(inp, 0xDC)];
    RigidBody::new(motion, Material { response_type: 1, friction: 0.3, restitution: 0.0 }, u32::from(inp[0xC0]), 0)
}

/// The exe's entity after the call against the port's body: the counter and the two words are the port's, and every
/// other byte of the entity is the exe's unchanged input (the exe writes no other byte of it).
fn assert_entity(case: usize, body: &RigidBody, inp: &[u8], out: &[u8]) {
    assert_eq!(out[0xD9], body.motion.deactivation_integrate_counter, "case {case} the counter at +0xD9");
    assert_eq!(out[0xDA..0xDC], body.motion.deactivation_num_inactive_frames[0].to_le_bytes(), "case {case} the word at +0xDA");
    assert_eq!(out[0xDC..0xDE], body.motion.deactivation_num_inactive_frames[1].to_le_bytes(), "case {case} the word at +0xDC");
    assert_eq!(out[..0xD9], inp[..0xD9], "case {case} the bytes before the counter");
    assert_eq!(out[0xDE..], inp[0xDE..], "case {case} the bytes after the second word");
}

/// `0x6AF2D0`, the motion's select stamp (`entity.rs`, `stamp_select_flags`): with c the counter byte at `+9`, the
/// first inactive-frame word takes `(w & 0x3FFF) | (e0 << 14)` with e0 = `~sel0` when `(frame & 3) < (c & 3)` else
/// `sel0`, and the second takes `e1 = ~sel1` when `frame < c` as signed dwords else `sel1`. Nothing else of the motion
/// is written. The cases cover both branches of each choice (checked below).
#[test]
fn fn_006af2d0_stamp_select_flags() {
    let v = load(include_str!("fn_vectors/006af2d0.vec"), "0x006af2d0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (437, 0));
    let (mut low_branch, mut high_branch, mut signed_less, mut signed_not_less) = (0, 0, 0, 0);
    for c in ok {
        let (inp, out) = (&c.inputs[0], &c.outputs[0]);
        let (sel0, sel1, frame) = (word(&c.inputs[1], 0), word(&c.inputs[2], 0), word(&c.inputs[3], 0));
        let counter = inp[9];
        let mut m = Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2);
        m.deactivation_integrate_counter = counter;
        m.deactivation_num_inactive_frames = [half(inp, 0xA), half(inp, 0xC)];
        stamp_select_flags(&mut m, sel0, sel1, frame);
        // the exe writes the counter byte back unchanged and the two words; nothing else of the object
        assert_eq!(out[9], inp[9], "case {} the counter byte", c.index);
        assert_eq!(out[..9], inp[..9], "case {} bytes before the counter", c.index);
        assert_eq!(out[0xE..], inp[0xE..], "case {} bytes after the second word", c.index);
        assert_eq!(out[0xA..0xC], m.deactivation_num_inactive_frames[0].to_le_bytes(), "case {} the first inactive-frame word", c.index);
        assert_eq!(out[0xC..0xE], m.deactivation_num_inactive_frames[1].to_le_bytes(), "case {} the second inactive-frame word", c.index);
        assert_eq!(m.deactivation_integrate_counter, counter, "case {} the port leaves the counter alone", c.index);
        if (frame & 3) < (u32::from(counter) & 3) {
            low_branch += 1;
        } else {
            high_branch += 1;
        }
        if (frame as i32) < i32::from(counter) {
            signed_less += 1;
        } else {
            signed_not_less += 1;
        }
    }
    assert!(low_branch > 0 && high_branch > 0, "the cases reach both branches of count 0 ({low_branch}, {high_branch})");
    assert!(signed_less > 0 && signed_not_less > 0, "the cases reach both branches of count 1 ({signed_less}, {signed_not_less})");
}

/// `0x8D52D0`, hkpEntity::setDeactivator (`RigidBody::set_deactivator`): type 1 (Never) sets the counter to 0xFF and both
/// inactive-frame words to 0; type 2 (Spatial) with a world sets the counter to uid & 0xF and runs the select stamp with
/// the world's bytes `+0x2C5`, `+0x2C6`, `+0x2C7`. Any other type writes nothing (the exe's `RET 4`; the port's
/// [`Deactivator`] has no such value, so those rows are checked against the exe alone).
#[test]
fn fn_008d52d0_set_deactivator() {
    let v = load(include_str!("fn_vectors/008d52d0.vec"), "0x008d52d0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (342, 0));
    let (mut never, mut spatial, mut no_write) = (0, 0, 0);
    for c in ok {
        let (inp, out) = (&c.inputs[0], &c.outputs[0]);
        let w = &c.inputs[2];
        match word(&c.inputs[1], 0) {
            1 => {
                never += 1;
                let mut body = body_of(inp);
                body.set_deactivator(Deactivator::Never, None);
                assert_entity(c.index as usize, &body, inp, out);
            }
            2 => {
                spatial += 1;
                let mut body = body_of(inp);
                let mut world = World::default();
                world.solver_info.deactivation_select_flags = [w[0x2C5], w[0x2C6]];
                world.solver_info.deactivation_integrate_counter = w[0x2C7];
                body.set_deactivator(Deactivator::Spatial, Some(&world.solver_info));
                assert_entity(c.index as usize, &body, inp, out);
            }
            _ => {
                no_write += 1;
                assert_eq!(out, inp, "case {} writes nothing for a type other than 1 and 2", c.index);
            }
        }
    }
    assert!(never > 0 && spatial > 0 && no_write > 0, "the cases reach every branch ({never}, {spatial}, {no_write})");
}

/// `0x8DC800`, hkpWorldObject::removeProperty (`RigidBody::remove_property`): the first entry of the key is taken out of the
/// array and its value answered (low dword, then high dword), the entries after it move down one, and the count goes down.
/// Not found: nothing moves and the answer is 0. The exe's shift also moves each entry's +4 dword (`0x8DC87B`/`0x8DC87E`),
/// which addProperty never writes and the port's [`EntityProperty`] does not hold: this test covers the key, the value, the
/// count and the untouched rest of the object, NOT the +4 dwords, so 0x8DC800 stays open for them.
#[test]
fn fn_008dc800_remove_property_key_value_count_not_plus4() {
    let v = load(include_str!("fn_vectors/008dc800.vec"), "0x008dc800");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (306, 0));
    let (mut absent, mut last, mut moved) = (0, 0, 0);
    // an entry of the array at index `i`: its key (dword at +0) and value (dword at +8 and +0xC)
    let entry = |arr: &[u8], i: usize| (word(arr, 16 * i), u64::from(word(arr, 16 * i + 8)) | (u64::from(word(arr, 16 * i + 0xC)) << 32));
    for c in ok {
        let (obj_in, key, arr_in) = (&c.inputs[0], word(&c.inputs[2], 0), &c.inputs[3]);
        let cnt = word(obj_in, 0x78) as usize;
        let mut body = RigidBody::new(
            Motion::new([0.0; 4], [0.0, 0.0, 0.0, 1.0], 0x79, 0x51, 2),
            Material { response_type: 1, friction: 0.3, restitution: 0.0 },
            0,
            0,
        );
        body.properties = (0..cnt).map(|i| {
            let (key, value) = entry(arr_in, i);
            EntityProperty { key, value }
        }).collect();
        // which entry the exe takes, read from its input bytes: the first one of the key
        match (0..cnt).find(|&i| word(arr_in, 16 * i) == key) {
            None => absent += 1,
            Some(i) if i + 1 == cnt => last += 1,
            Some(_) => moved += 1,
        }
        let got = body.remove_property(key);
        let (obj_out, arr_out, out) = (&c.outputs[0], &c.outputs[1], &c.outputs[2]);
        assert_eq!(got, word(out, 0) as u64 | ((word(out, 4) as u64) << 32), "case {} the answer", c.index);
        assert_eq!(word(obj_out, 0x78) as usize, body.properties.len(), "case {} the count", c.index);
        for (i, p) in body.properties.iter().enumerate() {
            assert_eq!(entry(arr_out, i), (p.key, p.value), "case {} entry {i}", c.index);
        }
        // the exe writes the count and the array only: the rest of the object is unchanged
        assert_eq!(obj_out[..0x78], obj_in[..0x78], "case {} the object before the count", c.index);
        assert_eq!(obj_out[0x7C..], obj_in[0x7C..], "case {} the object after the count", c.index);
    }
    assert!(absent > 0 && last > 0 && moved > 0, "the cases reach every branch ({absent}, {last}, {moved})");
}

/// `0x8D52D0` with a NULL world (`008d52d0_b.yaml`): the Spatial type takes `0x8D531D` (the counter is uid & 0xF and the
/// stamp runs on zeros), the type 1 path is as in [`fn_008d52d0_set_deactivator`].
#[test]
fn fn_008d52d0_set_deactivator_null_world() {
    let v = load(include_str!("fn_vectors/008d52d0_b.vec"), "0x008d52d0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (154, 0));
    let (mut never, mut spatial, mut no_write) = (0, 0, 0);
    for c in ok {
        let (inp, out) = (&c.inputs[0], &c.outputs[0]);
        match word(&c.inputs[1], 0) {
            1 => {
                never += 1;
                let mut body = body_of(inp);
                body.set_deactivator(Deactivator::Never, None);
                assert_entity(c.index as usize, &body, inp, out);
            }
            2 => {
                spatial += 1;
                let mut body = body_of(inp);
                body.set_deactivator(Deactivator::Spatial, None);
                assert_entity(c.index as usize, &body, inp, out);
            }
            _ => {
                no_write += 1;
                assert_eq!(out, inp, "case {} writes nothing for a type other than 1 and 2", c.index);
            }
        }
    }
    assert!(never > 0 && spatial > 0 && no_write > 0, "the cases reach every branch ({never}, {spatial}, {no_write})");
}
