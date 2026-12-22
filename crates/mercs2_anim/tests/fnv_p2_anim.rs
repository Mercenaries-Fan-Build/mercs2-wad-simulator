//! Job `p2_anim`: the exe functions of the pass-2 list checked against their own bytes. Each `fn_vectors/<va>.yaml` is
//! run by `mercs2_probe fn-vectors` on `mercs2_unpacked.exe`; the `.vec` file it wrote is read here, the port's own item
//! is called with the same inputs, and every captured output is compared bit for bit.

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

    /// The little-endian word at `off` of a buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// Every row must have returned: a `fault`, `left`, `limit` or `badstack` row would mean the spec is wrong.
    pub fn all_returned(cases: &[Case]) {
        for c in cases {
            assert_eq!(c.end, End::Returned, "case {} ended {:?}", c.index, c.end);
        }
    }

    /// A buffer of little-endian floats, bit for bit.
    pub fn floats(b: &[u8]) -> Vec<u32> {
        b.as_chunks::<4>().0.iter().map(|w| u32::from_le_bytes(*w)).collect()
    }

    /// A signalling NaN: exponent all ones, mantissa not zero, top mantissa bit clear.
    fn is_snan(bits: u32) -> bool {
        (bits & 0x7F80_0000) == 0x7F80_0000 && (bits & 0x007F_FFFF) != 0 && (bits & 0x0040_0000) == 0
    }

    /// Signalling-NaN rows (main, 2026-12-21): the harness's emulator keeps a signalling NaN's bits through `fld`, and a
    /// real x87 quiets it at the load (Intel's manual, INFERRED: nobody has run it on hardware). The port follows the
    /// processor, so the port is never changed to match such a row. A row is one where a float input is one.
    pub fn snan_row(float_inputs: &[u32]) -> bool {
        float_inputs.iter().any(|&b| is_snan(b))
    }

    /// The bits of a float with its top mantissa bit set when it is a NaN (the quieting a real x87 does at a load).
    fn quieted(bits: u32) -> u32 {
        if f32::from_bits(bits).is_nan() {
            bits | 0x0040_0000
        } else {
            bits
        }
    }

    /// Compare one float output bit for bit. On a signalling-NaN row both NaN sides are quieted first. The invalid-
    /// operation NaN (main, 2026-12-22): the exe's `0xFFC00000` against the arm64 port's `0x7FC00000`, in that order,
    /// compares equal; nothing else is loosened.
    pub fn same_f32(what: &str, exe: u32, rust: u32, snan: bool) {
        if exe == 0xFFC0_0000 && rust == 0x7FC0_0000 {
            return;
        }
        if snan {
            assert_eq!(quieted(exe), quieted(rust), "{what} (a signalling-NaN row: both NaN sides quieted)");
        } else {
            assert_eq!(exe, rust, "{what}");
        }
    }
}

use mercs2_anim::graph::{BoneTable, BonePose, Track};
use mercs2_anim::foot_placement::{EntityTransform, FootPlacement};
use mercs2_anim::pose::{quat_axis_angle, quat_from_rotation, rigid_inverse, HkaPose};
use support::{all_returned, floats, load, same_f32, snan_row, word};

const FN_8781C0: &str = include_str!("fn_vectors/008781c0.vec");
const FN_88D400: &str = include_str!("fn_vectors/0088d400.vec");
const FN_824A00: &str = include_str!("fn_vectors/00824a00.vec");
const FN_738290: &str = include_str!("fn_vectors/00738290.vec");
const FN_744FD0: &str = include_str!("fn_vectors/00744fd0.vec");
const FN_88D4F0: &str = include_str!("fn_vectors/0088d4f0.vec");

/// `0x738290` (the track's bone-mask fill: the first `bones` words of the mask take the float argument, the count word
/// and the mask pointer are kept on this path) against the port's `Track::set_bone_mask`, which is the caller `0x7381D0`
/// with fill 0.0. Tested-part: the four rows whose fill is `+0.0` are compared (the mask's sixteen words, bit for bit,
/// and the track's count word and pointer, which the exe leaves alone); the two rows with fill `1.0` and `-0.5` are not:
/// the port has no item that fills with another value (the exe's caller `0x738320` pushes 1.0, pass-1). The allocation
/// path (bones above the count word) is not in the vectors: the harness cannot capture a block its allocator returns.
#[test]
fn fn_00738290_fill_mask() {
    let v = load(FN_738290, "0x00738290");
    assert_eq!(v.cases.len(), 6, "the spec's six cases");
    all_returned(&v.cases);
    let (mut compared, mut not_compared) = (0, 0);
    for c in &v.cases {
        // Inputs: edi (32 bytes: mask pointer at +0x18, count word at +0x1C), s0 (16), fill (4), skel (32: bone count at
        // +0x10), maskbuf (64). Outputs: edi, maskbuf.
        let count_word = u16::from_le_bytes([c.inputs[0][28], c.inputs[0][29]]) as usize;
        let bones = word(&c.inputs[3], 16) as usize;
        assert!(bones <= count_word, "case {}: a bone count above the count word takes the allocation path", c.index);
        let fill = word(&c.inputs[2], 0);
        // The exe leaves the count word and the mask pointer on this path.
        assert_eq!(&c.outputs[0][24..30], &c.inputs[0][24..30], "case {}: the count word and mask pointer kept", c.index);
        if fill != 0 {
            not_compared += 1;
            continue;
        }
        let mut track = Track::free();
        track.mask = Some(floats(&c.inputs[4]).iter().map(|&b| f32::from_bits(b)).collect());
        let table = BoneTable::new(Vec::new(), Vec::new(), BoneTable::SKELETON_MISSING).expect("an empty table");
        track.set_bone_mask(bones, &[], &table).expect("the mask is in place");
        let mask = track.mask.expect("the mask stays");
        let exe = floats(&c.outputs[1]);
        assert_eq!(mask.len(), 16, "case {}: the mask keeps its sixteen words", c.index);
        for (i, f) in mask.iter().enumerate() {
            same_f32(&format!("case {} mask word {i}", c.index), exe[i], f.to_bits(), false);
        }
        compared += 1;
    }
    assert_eq!((compared, not_compared), (4, 2), "the +0.0 fills compared, the other fills not");
}

/// `0x744FD0` (`FootPlacement::update`) against the exe under the mid-mission dump: `tests/fn_vectors/00744fd0.yaml`.
/// Tested-part. Compared on every row: the offset, `clamp(target*dt*4 + offset, -0.5, 0.5)` (the image's constants), bit
/// for bit; the stamp rule (`cmp [+0x50], [esp+0x1c]; jbe`: the larger of the object's stamp and the entity's, plus one);
/// and where the entity's position (`+0x44..+0x4F`) and orientation (`+0x54..+0x63`) land in the object. For the last two
/// the exe's own stored values are fed back to the port as the entity's: `0x665AF0` is not on this list, so the entity's
/// values are not an independent input, and the comparison pins the layout and the copy, not what `0x665AF0` answers (the
/// spec's entity key is 0, so the words are the stack's). The entity's stamp is not stored by the exe; it is recovered from
/// the stored stamp (`out != in + 1` gives `out - 1`; otherwise it was at most `in`, and both `in` and `0` are tried).
/// Not compared: the branch where the entity's stamp is the larger (needs a key with a transform), and the enabled byte. The port takes it as the argument `selected`, which the exe computes from the handle
/// table (`0x64A090`, table `[0x17C012C]`, record flags `& 4`); no port item does that selection, so feeding the exe's
/// byte in and reading it back (done below) proves only that `update` stores its argument.
#[test]
fn fn_00744fd0_offset() {
    let v = load(FN_744FD0, "0x00744fd0");
    assert_eq!(v.cases.len(), 127, "the spec's cases");
    all_returned(&v.cases);
    let (mut compared, mut stamp_above, mut stamp_not_above) = (0, 0, 0);
    for c in &v.cases {
        // Inputs: the object (+0x3C offset, +0x40 target, +0x50 stamp), the stack float dt. Output: the object.
        let (offset_in, target) = (word(&c.inputs[0], 60), word(&c.inputs[0], 64));
        let dt = word(&c.inputs[2], 0);
        let snan = snan_row(&[offset_in, target, dt]);
        let out = &c.outputs[0];
        let exe_enabled = out[0x65] != 0;
        // The exe writes the offset (+0x3C), the position, stamp and orientation (+0x44..+0x63) and the enabled byte (+0x65)
        // and nothing else of the object: every other byte is the input's.
        for (i, (&o, &x)) in out.iter().zip(c.inputs[0].iter()).enumerate() {
            if !((0x3C..0x64).contains(&i) || i == 0x65) {
                assert_eq!(o, x, "case {}: byte 0x{i:X} is not written by the exe", c.index);
            }
        }
        let in_stamp = word(&c.inputs[0], 0x50);
        let out_stamp = word(out, 0x50);
        let entity_stamps: Vec<u32> = if out_stamp != in_stamp.wrapping_add(1) {
            vec![out_stamp.wrapping_sub(1)]
        } else if in_stamp == 0 {
            vec![0]
        } else {
            vec![in_stamp, 0]
        };
        if entity_stamps.iter().any(|&e| e > in_stamp) {
            stamp_above += 1;
        } else {
            stamp_not_above += 1;
        }
        let float3 = |at: usize| [0, 1, 2].map(|i| f32::from_bits(word(out, at + 4 * i)));
        let orientation = [0, 1, 2, 3].map(|i| f32::from_bits(word(out, 0x54 + 4 * i)));
        for &entity_stamp in &entity_stamps {
            let mut f = FootPlacement::constructed();
            f.offset = f32::from_bits(offset_in);
            f.target = f32::from_bits(target);
            f.stamp = in_stamp;
            let entity = EntityTransform { position: float3(0x44), stamp: entity_stamp, orientation };
            f.update(f32::from_bits(dt), exe_enabled, &entity);
            same_f32(&format!("case {} offset", c.index), word(out, 60), f.offset.to_bits(), snan);
            assert_eq!(f.stamp, out_stamp, "case {}: the stamp after the update (entity stamp {entity_stamp})", c.index);
            for (i, p) in f.position.iter().enumerate() {
                assert_eq!(p.to_bits(), word(out, 0x44 + 4 * i), "case {}: position {i}", c.index);
            }
            for (i, o) in f.orientation.iter().enumerate() {
                assert_eq!(o.to_bits(), word(out, 0x54 + 4 * i), "case {}: orientation {i}", c.index);
            }
            assert_eq!(f.enabled, exe_enabled, "case {}: update stores its argument (circular: the exe's byte was the input)", c.index);
        }
        compared += 1;
    }
    assert_eq!(compared, 127);
    // The entity's stamp is the stack's word (the key 0 has no transform), never above the object's: the branch that takes
    // the entity's stamp plus one when it is the larger is reached only with a key that has a transform, which the spec
    // does not give (so that branch is not compared against the exe).
    assert_eq!((stamp_above, stamp_not_above), (0, 127));
}

/// `0x88D4F0` (`hkQuaternion::set(const hkRotation&)`) against the exe under the mid-mission dump: `tests/fn_vectors/0088d4f0.yaml`.
/// Every row is compared bit for bit: the rotation's three 16-byte columns (ESI) in, the quaternion (x, y, z, w) out. The
/// exe's `_CIsqrt` runs for real from the dump on both branches (the port's `sqrt` is the same single-precision root).
#[test]
fn fn_0088d4f0_quat_from_rotation() {
    let v = load(FN_88D4F0, "0x0088d4f0");
    assert_eq!(v.cases.len(), 225, "the spec's cases");
    all_returned(&v.cases);
    let mut compared = 0;
    for c in &v.cases {
        // Element (row i, column c) is at 16*c + 4*i: the port's r[c][i].
        let m = floats(&c.inputs[0]);
        let mut r = [[0.0f32; 4]; 3];
        for (col, column) in r.iter_mut().enumerate() {
            for (row, e) in column.iter_mut().enumerate() {
                *e = f32::from_bits(m[4 * col + row]);
            }
        }
        let snan = snan_row(&m);
        let got = quat_from_rotation(&r);
        let exe = floats(&c.outputs[0]);
        for (k, g) in got.iter().enumerate() {
            same_f32(&format!("case {} quat lane {k}", c.index), exe[k], g.to_bits(), snan);
        }
        compared += 1;
    }
    assert_eq!(compared, 225);
}

// OPEN 0x88D400: four rows (cases 60, 61, 72, 73 of `fn_vectors/0088d400.vec`) give the port a different cosine than the
// exe. Inputs: the angle `+f32::MAX` (0x7F7FFFFF) with a zero axis (case 60), `-f32::MAX` with a zero axis (61), and the
// angle `+-f32::MAX` with every axis component `+-f32::MAX` (72, 73). The half angle is >= 2^63, where the exe's msvcr80
// `_CIsin` / `_CIcos` (run from the dump) reduce it with the 66-bit pi of `fldpi` and answer cos = 0xBE0DF6C0 (-0.138637),
// sin = 0.9904 (case 72: x = y = z = 0x7F7D8723); the port's f64 `sin` / `cos` reduce exactly and give cos = 0xBF7669F3
// (-0.962554, the true value of cos(1.70141e38), checked with mpmath) and sin = 0.2711 (case 72: x = y = z = 0x7E8ACC3B).
// The port is the mathematically correct value; the exe's is its x87 reduction. Not changed here (port code is main's).
// Can shipped data reach it? The port's callers (graph.rs:742/743 yaw and lean, ik.rs:112 knee angle, pose.rs:374/392,
// soldier.rs:297) pass angles of a few radians; an angle of 2^64 or more is not a pose angle (INFERRED, not traced to every
// one of the exe's 30 callers). Whether the harness's x87 `fprem1` is the processor's is INFERRED.
const OPEN_HUGE_CASES: [u32; 4] = [60, 61, 72, 73];

/// `0x88D400` (the quaternion of an angle about an axis, `(axis.xyz * sin(h), cos(h))`, `h = angle / 2`) against the
/// port's `quat_axis_angle`. Every one of the 278 rows returned. 274 are compared bit for bit (the four output words; a
/// signalling-NaN row by the rule above), including the infinite and NaN angles (the spec gives the C runtime's error
/// path its thread block). The four rows of [`OPEN_HUGE_CASES`] differ (OPEN, above): for them the test pins the exe's
/// own answer from the vectors and that the port's cosine is the correctly reduced one, so the difference stays visible.
#[test]
fn fn_0088d400_quat_axis_angle() {
    let v = load(FN_88D400, "0x0088d400");
    assert_eq!(v.cases.len(), 278, "the spec's cases");
    all_returned(&v.cases);
    let (mut compared, mut open) = (0, 0);
    for c in &v.cases {
        // Inputs: out (empty: an output), axis (16 bytes: x, y, z, w; the w word is read by the exe and never reaches
        // the output), angle (4 bytes).
        let axis_words = floats(&c.inputs[1]);
        let angle_bits = word(&c.inputs[2], 0);
        let snan = snan_row(&[axis_words[0], axis_words[1], axis_words[2], axis_words[3], angle_bits]);
        let axis = [0, 1, 2, 3].map(|i| f32::from_bits(axis_words[i]));
        let rust = quat_axis_angle(axis, f32::from_bits(angle_bits));
        let exe = floats(&c.outputs[0]);
        if OPEN_HUGE_CASES.contains(&c.index) {
            assert_eq!(f32::from_bits(angle_bits).abs(), f32::MAX, "case {}", c.index);
            assert_eq!(exe[3], 0xBE0D_F6C0, "case {}: the exe's cosine of the huge half angle", c.index);
            assert_eq!(rust[3].to_bits(), 0xBF76_69F3, "case {}: the port's cosine of the huge half angle", c.index);
            open += 1;
            continue;
        }
        for i in 0..4 {
            same_f32(&format!("case {} lane {i} (angle {angle_bits:#010X})", c.index), exe[i], rust[i].to_bits(), snan);
        }
        compared += 1;
    }
    assert_eq!((compared, open), (274, 4));
}

/// The twelve floats of a bone record, bit for bit, in the order the exe lays them out (`+0x00`, `+0x10`, `+0x20`).
fn bone_bits(p: &BonePose) -> Vec<u32> {
    p.translation.iter().chain(p.rotation.iter()).chain(p.scale.iter()).map(|f| f.to_bits()).collect()
}

/// `0x8781C0` (the local-space copy of a reference pose, `HkaPose::from_local`'s body): for every case, the port's
/// `HkaPose::from_local` on the same reference records and bone count gives the local records the exe's `memcpy`
/// wrote (bit for bit), every flags word the exe set to 2 (`MODEL_DIRTY`) and the untouched flags beyond the count, and
/// the two sync bytes (`+0x28` model in sync, `+0x29` local in sync). The exe's `eax` and `ecx` are zero on return; the
/// port's item returns no value, so they are not compared. The exe's model array is not written here and the port's is
/// zero records: not compared.
#[test]
fn fn_008781c0_from_local() {
    let v = load(FN_8781C0, "0x008781c0");
    assert_eq!(v.cases.len(), 139, "the spec's cases");
    all_returned(&v.cases);
    let (mut zero_bones, mut some_bones) = (0, 0);
    for c in &v.cases {
        // Inputs: self (48 bytes), src (4), skel (32; the bone count is its word at +0x10), dst (768), flags (64),
        // refpose (768). Outputs: eax, ecx, dst, flags, self.
        let count = word(&c.inputs[2], 16) as usize;
        assert!(count <= 16, "case {}: count {count} is past the spec's bounds", c.index);
        if count == 0 {
            zero_bones += 1;
        } else {
            some_bones += 1;
        }
        let refpose = &c.inputs[5];
        let local: Vec<BonePose> = (0..count)
            .map(|b| {
                let f = floats(&refpose[b * 48..b * 48 + 48]);
                let g = |i: usize| f32::from_bits(f[i]);
                BonePose {
                    translation: [g(0), g(1), g(2), g(3)],
                    rotation: [g(4), g(5), g(6), g(7)],
                    scale: [g(8), g(9), g(10), g(11)],
                }
            })
            .collect();
        let parents = vec![-1i16; count];
        let pose = HkaPose::from_local(parents, &local).expect("a valid parent list");

        // The local records: the exe's memcpy of count*0x30 bytes into [this+4].
        let exe_dst = floats(&c.outputs[2][..count * 48]);
        let rust_dst: Vec<u32> = pose.local.iter().flat_map(bone_bits).collect();
        assert_eq!(rust_dst, exe_dst, "case {}: the local records after the copy", c.index);

        // The flags: 2 for each bone; the words past the count are the exe's input words, unchanged.
        let exe_flags = floats(&c.outputs[3]);
        assert_eq!(pose.flags, vec![HkaPose::MODEL_DIRTY; count], "case {}: the flags words", c.index);
        assert_eq!(&exe_flags[..count], &vec![2u32; count][..], "case {}: the exe's flags words", c.index);
        assert_eq!(&exe_flags[count..], &floats(&c.inputs[4])[count..], "case {}: the flags past the count", c.index);

        // The two sync bytes of the pose record.
        let this = &c.outputs[4];
        assert_eq!(this[40], 0, "case {}: the exe clears +0x28", c.index);
        assert_eq!(this[41], 1, "case {}: the exe sets +0x29", c.index);
        assert_eq!(pose.model_in_sync as u8, this[40], "case {}: model_in_sync", c.index);
        assert_eq!(pose.local_in_sync as u8, this[41], "case {}: local_in_sync", c.index);
    }
    assert!(zero_bones > 0 && some_bones > 0, "both the no-bone case (the loop not run) and the bone cases are reached");
}

/// `0x824A00` (the inverse of a rigid transform, `pose::rigid_inverse`) against the exe under the mid-mission dump
/// (`tests/fn_vectors/00824a00.yaml`; the SecuROM head slot and the three D3DX calls run from the dump). The output block
/// (ESI, 32 bytes): translation words 0..2, the counter word `max(in, 1) + 1`, the conjugate quaternion words 4..7. The
/// conjugate and the negated translation are `SUBSS` from `-0.0`, which keeps a NaN input's sign (0x824A5F..0x824A75 and
/// 0x824AE9..0x824AF7). A row the harness marks is not evidence (`Vectors::is_evidence`) and is skipped by that rule only.
#[test]
fn fn_00824a00_rigid_inverse() {
    let v = load(FN_824A00, "0x00824a00");
    assert_eq!(v.cases.len(), 315, "the spec's cases");
    all_returned(&v.cases);
    let mut compared = 0;
    for c in &v.cases {
        if !v.is_evidence(c.index) {
            continue;
        }
        let src = floats(&c.inputs[0]);
        let t = [f32::from_bits(src[0]), f32::from_bits(src[1]), f32::from_bits(src[2])];
        let q = [f32::from_bits(src[4]), f32::from_bits(src[5]), f32::from_bits(src[6]), f32::from_bits(src[7])];
        let snan = snan_row(&src);
        let (gt, gq) = rigid_inverse(t, q);
        let exe = floats(&c.outputs[0]);
        for (k, g) in gt.iter().enumerate() {
            same_f32(&format!("case {} translation {k}", c.index), exe[k], g.to_bits(), snan);
        }
        assert_eq!(exe[3], src[3].max(1) + 1, "case {}: the exe's counter word", c.index);
        for (k, g) in gq.iter().enumerate() {
            same_f32(&format!("case {} quaternion {k}", c.index), exe[4 + k], g.to_bits(), snan);
        }
        compared += 1;
    }
    assert!(compared >= 300, "{compared} rows compared");
}
