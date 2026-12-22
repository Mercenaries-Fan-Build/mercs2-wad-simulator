//! Job `ap_bc_controllers`: the exe functions of the four bone controller classes `LocalTranslation`, `LookAt`,
//! `RotationCopy` and `Jostle` checked against their own bytes. Each `fn_vectors/<va>.yaml` is run by
//! `mercs2_probe fn-vectors` on `mercs2_unpacked.exe`; the `.vec` file it wrote is read here and fed to the port's own
//! items, and every captured output is compared bit for bit.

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

    /// Every row must have returned: a `fault`, `left`, `limit` or `badstack` row would mean the spec is wrong.
    pub fn all_returned(cases: &[Case]) {
        for c in cases {
            assert_eq!(c.end, End::Returned, "case {} ended {:?}", c.index, c.end);
        }
    }

    /// The little-endian dword at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// Writes the dword `v` at `off`.
    pub fn put_word(b: &mut [u8], off: usize, v: u32) {
        b[off..off + 4].copy_from_slice(&v.to_le_bytes());
    }

    /// The float at `off`.
    pub fn float(b: &[u8], off: usize) -> f32 {
        f32::from_bits(word(b, off))
    }

    fn is_nan(bits: u32) -> bool {
        bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0
    }

    /// A row is a signalling-NaN row when a float input is a signalling NaN (exponent all ones, mantissa not zero, quiet
    /// bit clear): the harness's emulator keeps those bits through a load and the processor quiets them (lane brief, the
    /// signalling-NaN section).
    pub fn signalling_nan_row(c: &Case) -> bool {
        c.inputs.iter().any(|b| (0..b.len() / 4 * 4).step_by(4).any(|off| is_nan(word(b, off)) && word(b, off) & 0x0040_0000 == 0))
    }

    /// The exe's and the port's dword agree: bit for bit, or on a signalling-NaN row both NaNs with the quiet bit set, or
    /// the exe's invalid-operation NaN `0xFFC00000` against the arm64 `0x7FC00000` (lane brief, the section on this
    /// machine not being an x86). Nothing else is loosened.
    fn same_float(exe: u32, port: u32, snan_row: bool) -> bool {
        if exe == port {
            return true;
        }
        let quiet = |x: u32| if snan_row && is_nan(x) { x | 0x0040_0000 } else { x };
        if quiet(exe) == quiet(port) {
            return true;
        }
        exe == 0xFFC0_0000 && port == 0x7FC0_0000
    }

    /// Every dword of the captured buffer `exe` agrees with `port`, as [`same_float`] says.
    pub fn assert_agree(what: &str, exe: &[u8], port: &[u8], snan_row: bool) {
        assert_eq!(exe.len(), port.len(), "{what}: length");
        for off in (0..exe.len() / 4 * 4).step_by(4) {
            let (e, p) = (word(exe, off), word(port, off));
            assert!(same_float(e, p, snan_row), "{what}: dword at {off:#x}: exe {e:#010x}, port {p:#010x}");
        }
        assert_eq!(&exe[exe.len() / 4 * 4..], &port[exe.len() / 4 * 4..], "{what}: tail bytes");
    }
}

use mercs2_anim::bone_controllers::{
    matrix_local_record, EntityTransform, JostleController, JostleRecord, LocalTranslationController, LocalTranslationRecord, LookAtController, LookAtRecord,
    RotationCopyController, RotationCopyRecord,
};
use mercs2_anim::graph::{BonePose, BoneTable};
use mercs2_anim::pose::HkaPose;
use support::{all_returned, assert_agree, float, load, put_word, signalling_nan_row, word};

const FN_67EEF0: &str = include_str!("fn_vectors/0067eef0.vec");
const FN_67EBD0: &str = include_str!("fn_vectors/0067ebd0.vec");
const FN_67EC80: &str = include_str!("fn_vectors/0067ec80.vec");
const FN_471E30: &str = include_str!("fn_vectors/00471e30.vec");
const FN_67EF20: &str = include_str!("fn_vectors/0067ef20.vec");
const FN_67F370: &str = include_str!("fn_vectors/0067f370.vec");
const FN_68D310: &str = include_str!("fn_vectors/0068d310.vec");
const FN_68E2C0: &str = include_str!("fn_vectors/0068e2c0.vec");
const FN_68D510: &str = include_str!("fn_vectors/0068d510.vec");

/// The `n` 0x30-byte records `{t[4], q[4], s[4]}` at the start of `b`.
fn bone_poses(b: &[u8], n: usize) -> Vec<BonePose> {
    let lanes = |off: usize| -> [f32; 4] { core::array::from_fn(|k| float(b, off + 4 * k)) };
    (0..n).map(|i| BonePose { translation: lanes(0x30 * i), rotation: lanes(0x30 * i + 0x10), scale: lanes(0x30 * i + 0x20) }).collect()
}

/// `b` with the `n` records of `poses` written at the start.
fn put_bone_poses(b: &[u8], poses: &[BonePose]) -> Vec<u8> {
    let mut o = b.to_vec();
    for (i, p) in poses.iter().enumerate() {
        for (k, lane) in p.translation.iter().chain(&p.rotation).chain(&p.scale).enumerate() {
            put_word(&mut o, 0x30 * i + 4 * k, lane.to_bits());
        }
    }
    o
}

/// The skeleton table the poses read, from the exe's `ctx` block (`+0x14` slot count, `+0x1C` values, `+0x20` keys,
/// `+0x24` miss value) and the key and value buffers its pointers name.
fn table_of(ctx: &[u8], values: &[u8], keys: &[u8]) -> BoneTable {
    let slots = word(ctx, 0x14) as usize;
    let hashes: Vec<u32> = (0..slots).map(|i| word(keys, 4 * i)).collect();
    let vals: Vec<u32> = (0..slots).map(|i| word(values, 4 * i)).collect();
    BoneTable::new(hashes, vals, word(ctx, 0x24)).expect("the table's two arrays have the slot count")
}

/// The pose object the exe's `pose` block, parents, local, model and flags buffers make: `n` bones.
fn hka_pose_of(pose: &[u8], parents: &[u8], local: &[u8], model: &[u8], flags: &[u8], n: usize) -> HkaPose {
    HkaPose {
        parents: (0..n).map(|i| i16::from_le_bytes([parents[2 * i], parents[2 * i + 1]])).collect(),
        local: bone_poses(local, n),
        model: bone_poses(model, n),
        flags: (0..n).map(|i| word(flags, 4 * i)).collect(),
        model_in_sync: pose[0x28] != 0,
        local_in_sync: pose[0x29] != 0,
    }
}

/// The two sync bytes of the exe's `pose` block from `p`: a byte whose truth `p` did not change stays as it was (the exe
/// writes 0 and tests against 0).
fn pose_block_into(p: &HkaPose, pose: &[u8]) -> Vec<u8> {
    let mut o = pose.to_vec();
    for (off, now) in [(0x28usize, p.model_in_sync), (0x29, p.local_in_sync)] {
        if (pose[off] != 0) != now {
            o[off] = u8::from(now);
        }
    }
    o
}

/// The flags words of `p` as the exe's flags buffer.
fn flags_into(p: &HkaPose, flags: &[u8]) -> Vec<u8> {
    let mut o = flags.to_vec();
    for (i, f) in p.flags.iter().enumerate() {
        put_word(&mut o, 4 * i, *f);
    }
    o
}

/// A `LocalTranslation` controller whose fields are the 0x48-byte block `b`, at the exe's offsets.
fn local_translation_of(b: &[u8]) -> LocalTranslationController {
    let rec = LocalTranslationRecord {
        name: word(b, 0x18),
        bone: word(b, 0x1C),
        vector: [float(b, 0x20), float(b, 0x24), float(b, 0x28)],
        time_out: float(b, 0x30),
        time_back: float(b, 0x34),
        distance: float(b, 0x2C),
        repeats: u32::from(b[0x38]),
        priority: word(b, 0x3C),
    };
    let mut c = LocalTranslationController::new(word(b, 0x14), &rec);
    c.out = b[0x40] != 0;
    c.amount = float(b, 0x44);
    c
}

/// The block `b` with the two fields the controller changes (`+0x40` byte, `+0x44` float) taken from `c`. The exe's
/// byte is a flag the code only tests against 0 and writes as 0 or 1: a byte whose truth `c` did not change stays.
fn local_translation_into(c: &LocalTranslationController, b: &[u8]) -> Vec<u8> {
    let mut o = b.to_vec();
    if (b[0x40] != 0) != c.out {
        o[0x40] = u8::from(c.out);
    }
    put_word(&mut o, 0x44, c.amount.to_bits());
    o
}

/// `0x67EEF0` (`LocalTranslationController::message`, thiscall, one stack argument): the whole 72-byte controller is
/// compared after the call. The rows reach every branch: entity differs, name differs, kind differs, sub differs, and all
/// four equal (the out byte becomes 1).
#[test]
fn fn_67eef0_local_translation_message() {
    let v = load(FN_67EEF0, "0x0067eef0");
    all_returned(&v.cases);
    let (mut armed, mut entity_miss, mut name_miss, mut kind_miss, mut sub_miss) = (0, 0, 0, 0, 0);
    for case in &v.cases {
        let what = format!("case {}", case.index);
        let (msg, selfb) = (&case.inputs[0], &case.inputs[1]);
        let mut c = local_translation_of(selfb);
        let (kind, sub, entity, name) = (word(msg, 0), word(msg, 4), word(msg, 8), word(msg, 12));
        c.message(kind, sub, entity, name);
        assert_agree(&what, &case.outputs[0], &local_translation_into(&c, selfb), false);
        if entity != word(selfb, 0x14) {
            entity_miss += 1;
        } else if name != word(selfb, 0x18) {
            name_miss += 1;
        } else if kind != 0 {
            kind_miss += 1;
        } else if sub != 0 {
            sub_miss += 1;
        } else {
            armed += 1;
            assert_eq!(case.outputs[0][0x40], 1, "{what}: armed");
        }
    }
    assert!(armed > 0 && entity_miss > 0 && name_miss > 0 && kind_miss > 0 && sub_miss > 0, "branches: armed {armed} entity {entity_miss} name {name_miss} kind {kind_miss} sub {sub_miss}");
}

/// `0x67EBD0` (`LocalTranslationController::update`, thiscall, `dt` on the stack, `ret 8`): the whole 72-byte controller
/// is compared after the call. The rows reach every branch of both phases (counted below).
#[test]
fn fn_67ebd0_local_translation_update() {
    let v = load(FN_67EBD0, "0x0067ebd0");
    all_returned(&v.cases);
    // [out ramps, out instant, out still going, out done, back ramps, back instant, back still positive, back done, back done and re-armed]
    let mut seen = [0usize; 9];
    for case in &v.cases {
        let what = format!("case {}", case.index);
        let selfb = &case.inputs[0];
        let dt = case.input_f32(1);
        let mut c = local_translation_of(selfb);
        c.update(dt);
        let snan = signalling_nan_row(case);
        assert_agree(&what, &case.outputs[0], &local_translation_into(&c, selfb), snan);
        let (t_out, t_back) = (float(selfb, 0x30), float(selfb, 0x34));
        if selfb[0x40] != 0 {
            seen[if t_out > 0.0 { 0 } else { 1 }] += 1;
            seen[if case.outputs[0][0x40] != 0 { 2 } else { 3 }] += 1;
        } else {
            seen[if t_back > 0.0 { 4 } else { 5 }] += 1;
            if word(&case.outputs[0], 0x44) == 0 {
                seen[7] += 1;
                if case.outputs[0][0x40] != 0 {
                    seen[8] += 1;
                }
            } else {
                seen[6] += 1;
            }
        }
    }
    assert!(seen.iter().all(|&n| n > 0), "branches: {seen:?}");
}

/// `0x67EC80` (`LocalTranslationController::pose`, thiscall, `ret 8`): the pose object (local and model records, flags
/// words, sync bytes) and the controller are compared whole after the call, on 3-bone poses. The rows reach: a negative
/// node index (nothing written), an amount at or below 0 and above 0, a later bone that follows the node with a stale
/// local record (rebuilt, with its parent's model record fresh and stale), and one that does not follow.
#[test]
fn fn_67ec80_local_translation_pose() {
    let v = load(FN_67EC80, "0x0067ec80");
    all_returned(&v.cases);
    let (mut negative, mut moved, mut flat, mut rebuilt, mut skipped) = (0, 0, 0, 0, 0);
    for case in &v.cases {
        let what = format!("case {}", case.index);
        let (selfb, ctx, pose, values, keys, parents, refs, local, model, flags) =
            (&case.inputs[0], &case.inputs[1], &case.inputs[2], &case.inputs[4], &case.inputs[5], &case.inputs[7], &case.inputs[8], &case.inputs[9], &case.inputs[10], &case.inputs[11]);
        let c = local_translation_of(selfb);
        let table = table_of(ctx, values, keys);
        let reference = bone_poses(refs, 3);
        let mut hp = hka_pose_of(pose, parents, local, model, flags, 3);
        c.pose(&table, &reference, &mut hp).unwrap_or_else(|e| panic!("{what}: {e}"));
        let snan = signalling_nan_row(case);
        assert_agree(&format!("{what}: self"), &case.outputs[0], selfb, snan);
        assert_agree(&format!("{what}: pose block"), &case.outputs[1], &pose_block_into(&hp, pose), snan);
        assert_agree(&format!("{what}: local"), &case.outputs[2], &put_bone_poses(local, &hp.local), snan);
        assert_agree(&format!("{what}: model"), &case.outputs[3], &put_bone_poses(model, &hp.model), snan);
        assert_agree(&format!("{what}: flags"), &case.outputs[4], &flags_into(&hp, flags), snan);
        if (table.lookup(c.bone) as i32) < 0 {
            negative += 1;
            continue;
        }
        if c.amount > 0.0 {
            moved += 1;
        } else {
            flat += 1;
        }
        for k in 1..3 {
            if case.outputs[2][0x30 * k..0x30 * k + 0x30] != local[0x30 * k..0x30 * k + 0x30] {
                rebuilt += 1;
            } else {
                skipped += 1;
            }
        }
    }
    assert!(negative > 0 && moved > 0 && flat > 0 && rebuilt > 0 && skipped > 0, "branches: negative {negative} moved {moved} flat {flat} rebuilt {rebuilt} skipped {skipped}");
}

/// `0x471E30` (`matrix_local_record`, cdecl, one stack argument, `esi` = out): the 48-byte record is compared whole. The
/// rows include the four branches of `0x8231D0` (trace above 0, largest diagonal 0, 1, 2).
/// Partial, so the function stays open: six rows are NOT compared, the cases that put a signalling NaN into one of the
/// matrix floats m4, m5, m6, m8, m9 or m10 (cases 74, 88, 102, 130, 144, 158). On them the exe's lanes 4..7 are
/// `0x7FE00000` (the signalling NaN quieted, payload kept) and the port's are `0x7FC00000`; the vectors file marks every one
/// of those rows `sse-two-nans` (the harness's emulator is not known to pick the processor's operand when an SSE op meets
/// two NaNs, here the payload NaN and an invalid-operation NaN). Every other row, NaN input or not, is compared with the
/// two NaN allowances of the lane brief only.
#[test]
fn fn_471e30_matrix_local_record_except_two_nan_rows() {
    let v = load(FN_471E30, "0x00471e30");
    all_returned(&v.cases);
    const TWO_NAN_ROWS: [u32; 6] = [74, 88, 102, 130, 144, 158];
    let mut nan_rows = 0usize;
    for case in &v.cases {
        if TWO_NAN_ROWS.contains(&case.index) {
            let marked = FN_471E30.lines().any(|l| {
                l.starts_with("# nan:") && l.contains("sse-two-nans") && l.trim_start_matches("# nan:").split('|').next().is_some_and(|list| list.split(',').any(|n| n.trim() == case.index.to_string()))
            });
            assert!(marked, "case {} is not marked sse-two-nans", case.index);
            nan_rows += 1;
            continue;
        }
        let m: [f32; 16] = core::array::from_fn(|k| float(&case.inputs[1], 4 * k));
        let r = matrix_local_record(&m);
        let mut port = vec![0u8; 48];
        for (k, w) in r.iter().enumerate() {
            put_word(&mut port, 4 * k, w.to_bits());
        }
        assert_agree(&format!("case {}", case.index), &case.outputs[0], &port, signalling_nan_row(case));
    }
    assert!(nan_rows >= 1, "the vectors keep the NaN-input rows of the open block above: {nan_rows}");
}

/// The three floats at `off` of `b`.
fn vec3_at(b: &[u8], off: usize) -> [f32; 3] {
    [float(b, off), float(b, off + 4), float(b, off + 8)]
}

/// Writes the three floats `v` at `off` of `b`.
fn put_vec3(b: &mut [u8], off: usize, v: [f32; 3]) {
    for (k, x) in v.iter().enumerate() {
        put_word(b, off + 4 * k, x.to_bits());
    }
}

/// The matrix the 16 floats at `off` of `b` hold.
fn matrix_at(b: &[u8], off: usize) -> [f32; 16] {
    core::array::from_fn(|k| float(b, off + 4 * k))
}

/// The answer of `GetTransform` the vectors' `xf` global holds (translation at `+0`, rotation at `+0x10`, found byte at `+0x20`).
fn entity_transform_of(xf: &[u8]) -> Option<EntityTransform> {
    (xf[0x20] != 0).then(|| EntityTransform { translation: vec3_at(xf, 0), rotation: core::array::from_fn(|k| float(xf, 0x10 + 4 * k)) })
}

/// A `JostleController` from the exe's 0xC0-byte block and the record buffers its pointers name.
fn jostle_of(b: &[u8], recs: [&[u8]; 3]) -> JostleController {
    let mut c = JostleController::new(word(b, 0x14), word(b, 0x18));
    c.suspended = word(b, 0x1C);
    let count = word(b, 0x2C) as usize;
    c.records = recs[..count]
        .iter()
        .map(|r| JostleRecord {
            curve: vec3_at(r, 0),
            low: float(r, 0x0C),
            high: float(r, 0x10),
            k14: float(r, 0x14),
            k18: float(r, 0x18),
            k1c: float(r, 0x1C),
            k20: float(r, 0x20),
            k24: float(r, 0x24),
            k28: float(r, 0x28),
            axis: r[0x2C],
            slot: r[0x2D],
            rotates: r[0x2E],
        })
        .collect();
    c.position_t = vec3_at(b, 0x30);
    c.position_r = vec3_at(b, 0x3C);
    c.velocity_t = vec3_at(b, 0x48);
    c.velocity_r = vec3_at(b, 0x54);
    c.last_position = vec3_at(b, 0x60);
    c.matrix = matrix_at(b, 0x70);
    c.last_velocity = vec3_at(b, 0xB0);
    c.primed = b[0xBC] != 0;
    c.byte_bd = b[0xBD] != 0;
    c
}

/// `b` with the fields of `c` the update writes taken from `c` (states, last position, matrix, last velocity, primed byte).
fn jostle_into(c: &JostleController, b: &[u8]) -> Vec<u8> {
    let mut o = b.to_vec();
    put_vec3(&mut o, 0x30, c.position_t);
    put_vec3(&mut o, 0x3C, c.position_r);
    put_vec3(&mut o, 0x48, c.velocity_t);
    put_vec3(&mut o, 0x54, c.velocity_r);
    put_vec3(&mut o, 0x60, c.last_position);
    for (k, x) in c.matrix.iter().enumerate() {
        put_word(&mut o, 0x70 + 4 * k, x.to_bits());
    }
    put_vec3(&mut o, 0xB0, c.last_velocity);
    if (b[0xBC] != 0) != c.primed {
        o[0xBC] = u8::from(c.primed);
    }
    o
}

/// `0x68D310` (`JostleController::new`, `eax` = the object, `edx` = the entity, one stack argument): the whole 0xC0-byte object
/// is compared after the call. The vtable word (`+0x00` = `0xBCDB28`) and the padding the port has no field for are the
/// vectors' own; the records' pointers (`+0x20..+0x28`) stay as they were.
#[test]
fn fn_68d310_jostle_ctor() {
    let v = load(FN_68D310, "0x0068d310");
    all_returned(&v.cases);
    for case in &v.cases {
        let what = format!("case {}", case.index);
        let selfb = &case.inputs[0];
        let c = JostleController::new(case.input_u32(1), case.input_u32(2));
        let mut port = jostle_into(&c, selfb);
        put_word(&mut port, 0x00, 0x00BC_DB28);
        for off in [0x04, 0x08, 0x0C, 0x1C, 0x2C] {
            put_word(&mut port, off, 0);
        }
        put_word(&mut port, 0x14, c.entity);
        put_word(&mut port, 0x18, c.param);
        port[0xBC] = u8::from(c.primed);
        port[0xBD] = u8::from(c.byte_bd);
        assert_eq!(c.suspended, 0, "{what}: +0x1C");
        assert!(c.records.is_empty(), "{what}: count");
        assert_agree(&what, &case.outputs[0], &port, false);
    }
}

/// `0x68E2C0` (`JostleController::entity_matrix`, `eax` = the object, one stack argument = the output matrix): the 64-byte
/// matrix is compared, and the object must be unchanged. `GetTransform` is the vectors' test double (see the spec); both
/// of its answers (found, not found) are reached.
#[test]
fn fn_68e2c0_jostle_entity_matrix() {
    let v = load(FN_68E2C0, "0x0068e2c0");
    all_returned(&v.cases);
    let (mut found, mut missing) = (0, 0);
    for case in &v.cases {
        let what = format!("case {}", case.index);
        let (selfb, xf) = (&case.inputs[0], &case.inputs[2]);
        let c = jostle_of(selfb, [&[0; 0x30], &[0; 0x30], &[0; 0x30]]);
        let transform = entity_transform_of(xf);
        let m = c.entity_matrix(transform);
        let mut port = vec![0u8; 64];
        for (k, x) in m.iter().enumerate() {
            put_word(&mut port, 4 * k, x.to_bits());
        }
        let snan = signalling_nan_row(case);
        assert_agree(&format!("{what}: matrix"), &case.outputs[0], &port, snan);
        assert_agree(&format!("{what}: object"), &case.outputs[1], selfb, snan);
        if transform.is_some() {
            found += 1;
        } else {
            missing += 1;
        }
    }
    assert!(found > 0 && missing > 0, "branches: found {found} missing {missing}");
}

/// `0x68D510` (`JostleController::update`, thiscall, `dt` on the stack, `ret 8`): the whole 0xC0-byte object is compared after
/// the call. The rows reach the first call (primed byte 0) and later ones, `dt` above 0 and not, both answers of
/// `GetTransform`, every record count 0..3 and both record kinds.
#[test]
fn fn_68d510_jostle_update() {
    let v = load(FN_68D510, "0x0068d510");
    all_returned(&v.cases);
    let (mut first, mut later, mut forward, mut stopped, mut found, mut missing, mut translation, mut rotation) = (0, 0, 0, 0, 0, 0, 0, 0);
    let mut counts = [0usize; 4];
    for case in &v.cases {
        let what = format!("case {}", case.index);
        let (selfb, dt, xf) = (&case.inputs[0], case.input_f32(1), &case.inputs[6]);
        let mut c = jostle_of(selfb, [&case.inputs[3], &case.inputs[4], &case.inputs[5]]);
        let transform = entity_transform_of(xf);
        if c.primed {
            later += 1;
        } else {
            first += 1;
        }
        if dt > 0.0 {
            forward += 1;
        } else {
            stopped += 1;
        }
        if transform.is_some() {
            found += 1;
        } else {
            missing += 1;
        }
        counts[c.records.len()] += 1;
        translation += c.records.iter().filter(|r| r.rotates == 0).count();
        rotation += c.records.iter().filter(|r| r.rotates != 0).count();
        c.update(dt, transform);
        assert_agree(&what, &case.outputs[0], &jostle_into(&c, selfb), signalling_nan_row(case));
    }
    assert!(
        first > 0 && later > 0 && forward > 0 && stopped > 0 && found > 0 && missing > 0 && translation > 0 && rotation > 0 && counts.iter().all(|&n| n > 0),
        "branches: first {first} later {later} forward {forward} stopped {stopped} found {found} missing {missing} translation {translation} rotation {rotation} counts {counts:?}"
    );
}

/// `0x67F370` (`RotationCopyController::pose`, thiscall, `ret 8`): the pose object (local and model records, flags words,
/// sync bytes) is compared whole after the call, on 3-bone poses. The rows reach a negative source or node (nothing
/// written), the three twist signs the source's rotation gives, a stale model record of the source or the node
/// (`0x8783B0`) and the walk's rebuilt and skipped later bones. The controller's axes are the unit axes the builder makes
/// of the record's selectors (the vectors' `self` block holds them as floats).
#[test]
fn fn_67f370_rotation_copy_pose() {
    let v = load(FN_67F370, "0x0067f370");
    all_returned(&v.cases);
    let (mut negative, mut stale, mut rebuilt, mut skipped) = (0, 0, 0, 0);
    for case in &v.cases {
        let what = format!("case {}", case.index);
        let (selfb, ctx, pose, values, keys, parents, local, model, flags) =
            (&case.inputs[0], &case.inputs[1], &case.inputs[2], &case.inputs[3], &case.inputs[4], &case.inputs[6], &case.inputs[7], &case.inputs[8], &case.inputs[9]);
        let axis_of = |at: usize| -> u32 {
            match (float(selfb, at), float(selfb, at + 4), float(selfb, at + 8)) {
                (x, y, z) if x == 1.0 && y == 0.0 && z == 0.0 => 0,
                (x, y, z) if x == 0.0 && y == 1.0 && z == 0.0 => 1,
                (x, y, z) if x == 0.0 && y == 0.0 && z == 1.0 => 2,
                other => panic!("{what}: the vectors' axis {other:?} is not a unit axis the builder makes"),
            }
        };
        let rec = RotationCopyRecord {
            node: word(selfb, 0x14),
            source: word(selfb, 0x18),
            node_axis: axis_of(0x1C),
            source_axis: axis_of(0x28),
            weight: float(selfb, 0x34),
            priority: word(selfb, 0x38),
        };
        let c = RotationCopyController::new(&rec);
        let table = table_of(ctx, values, keys);
        let mut hp = hka_pose_of(pose, parents, local, model, flags, 3);
        let before = hp.clone();
        c.pose(&table, &mut hp).unwrap_or_else(|e| panic!("{what}: {e}"));
        let snan = signalling_nan_row(case);
        assert_agree(&format!("{what}: self"), &case.outputs[0], selfb, snan);
        assert_agree(&format!("{what}: pose block"), &case.outputs[1], &pose_block_into(&hp, pose), snan);
        assert_agree(&format!("{what}: local"), &case.outputs[2], &put_bone_poses(local, &hp.local), snan);
        assert_agree(&format!("{what}: model"), &case.outputs[3], &put_bone_poses(model, &hp.model), snan);
        assert_agree(&format!("{what}: flags"), &case.outputs[4], &flags_into(&hp, flags), snan);
        let (s, d) = (table.lookup(c.source) as i32, table.lookup(c.node) as i32);
        if s < 0 || d < 0 {
            negative += 1;
            continue;
        }
        if before.flags[s as usize] & HkaPose::MODEL_DIRTY != 0 || before.flags[d as usize] & HkaPose::MODEL_DIRTY != 0 {
            stale += 1;
        }
        for k in 1..3 {
            if case.outputs[2][0x30 * k..0x30 * k + 0x30] != local[0x30 * k..0x30 * k + 0x30] {
                rebuilt += 1;
            } else {
                skipped += 1;
            }
        }
    }
    assert!(negative > 0 && stale > 0 && rebuilt > 0 && skipped > 0, "branches: negative {negative} stale {stale} rebuilt {rebuilt} skipped {skipped}");
}

/// `0x67EF20` (`LookAtController::pose`, thiscall, `ret 8`): the pose object (local and model records, flags words, sync
/// bytes) is compared whole after the call, on 3-bone poses. The rows reach a negative node or target (nothing written), the
/// three directions (up (0, 1, 0); up (0, 0, 1); the identity rotation), a stale model record of the node or the target
/// (`0x8783B0`) and the walk's rebuilt and skipped later bones.
#[test]
fn fn_67ef20_look_at_pose() {
    let v = load(FN_67EF20, "0x0067ef20");
    all_returned(&v.cases);
    let (mut negative, mut up_y, mut up_z, mut identity, mut stale, mut rebuilt, mut skipped) = (0, 0, 0, 0, 0, 0, 0);
    for case in &v.cases {
        let what = format!("case {}", case.index);
        let (selfb, ctx, pose, values, keys, parents, local, model, flags) =
            (&case.inputs[0], &case.inputs[1], &case.inputs[2], &case.inputs[3], &case.inputs[4], &case.inputs[6], &case.inputs[7], &case.inputs[8], &case.inputs[9]);
        let c = LookAtController::new(&LookAtRecord { node: word(selfb, 0x14), target: word(selfb, 0x18), priority: word(selfb, 0x1C) });
        let table = table_of(ctx, values, keys);
        let mut hp = hka_pose_of(pose, parents, local, model, flags, 3);
        let before = hp.clone();
        c.pose(&table, &mut hp).unwrap_or_else(|e| panic!("{what}: {e}"));
        let snan = signalling_nan_row(case);
        assert_agree(&format!("{what}: self"), &case.outputs[0], selfb, snan);
        assert_agree(&format!("{what}: pose block"), &case.outputs[1], &pose_block_into(&hp, pose), snan);
        assert_agree(&format!("{what}: local"), &case.outputs[2], &put_bone_poses(local, &hp.local), snan);
        assert_agree(&format!("{what}: model"), &case.outputs[3], &put_bone_poses(model, &hp.model), snan);
        assert_agree(&format!("{what}: flags"), &case.outputs[4], &flags_into(&hp, flags), snan);
        let (a, b) = (table.lookup(c.node) as i32, table.lookup(c.target) as i32);
        if a < 0 || b < 0 {
            negative += 1;
            continue;
        }
        let (a, b) = (a as usize, b as usize);
        if before.flags[a] & HkaPose::MODEL_DIRTY != 0 || before.flags[b] & HkaPose::MODEL_DIRTY != 0 {
            stale += 1;
        }
        let mut settled = before.clone();
        settled.bone_model(a).unwrap();
        settled.bone_model(b).unwrap();
        let (ta, tb) = (settled.model[a].translation, settled.model[b].translation);
        let big = |x: f32| x.abs() > f32::from_bits(0x38D1_B717);
        if big(tb[0] - ta[0]) || big(tb[2] - ta[2]) {
            up_y += 1;
        } else if big(tb[1] - ta[1]) {
            up_z += 1;
        } else {
            identity += 1;
        }
        for k in 1..3 {
            if case.outputs[2][0x30 * k..0x30 * k + 0x30] != local[0x30 * k..0x30 * k + 0x30] {
                rebuilt += 1;
            } else {
                skipped += 1;
            }
        }
    }
    assert!(
        negative > 0 && up_y > 0 && up_z > 0 && identity > 0 && stale > 0 && rebuilt > 0 && skipped > 0,
        "branches: negative {negative} up_y {up_y} up_z {up_z} identity {identity} stale {stale} rebuilt {rebuilt} skipped {skipped}"
    );
}
