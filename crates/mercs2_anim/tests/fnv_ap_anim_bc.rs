//! Job `ap_anim_bc`: the exe functions of this job checked against their own bytes. Each `fn_vectors/<va>.yaml` is
//! run by `mercs2_probe fn-vectors` on `mercs2_unpacked.exe`; the `.vec` file it wrote is read here and fed to the
//! port's own items, and every captured output is compared bit for bit.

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
}

use mercs2_anim::bone_controllers::LocalRotationController;
use mercs2_formats::bone_controllers::LocalRotationRecord;
use support::{all_returned, load, word};

const FN_67EB90: &str = include_str!("fn_vectors/0067eb90.vec");

/// `0x67EB90` (`LocalRotationController::message`, thiscall, one stack argument): the whole `self` block (72 bytes) is
/// compared after the call, so every byte the function could touch is checked, not only the flag byte. The rows reach
/// every branch: not ramping, entity differs, name differs, kind differs, sub 1 (on), sub 2 (off), other sub.
#[test]
fn fn_67eb90_local_rotation_message() {
    let v = load(FN_67EB90, "0x0067eb90");
    all_returned(&v.cases);
    let (mut on, mut off, mut other, mut not_ramping, mut miss) = (0, 0, 0, 0, 0);
    for case in &v.cases {
        let what = format!("case {}", case.index);
        let msg = &case.inputs[0];
        let selfb = &case.inputs[1];
        let rec = LocalRotationRecord { name: 0, bone: 0, axis: [0.0; 3], speed: 0.0, acceleration: 0.0, deceleration: 0.0, priority: 0 };
        let mut c = LocalRotationController::new(word(selfb, 20), &rec);
        c.name = word(selfb, 24);
        c.ramps = selfb[68] & 1 != 0;
        c.on = selfb[68] & 2 != 0;
        let (kind, sub, entity, name) = (word(msg, 0), word(msg, 4), word(msg, 8), word(msg, 12));
        c.message(kind, sub, entity, name);
        let mut expect = selfb.clone();
        expect[68] = selfb[68] & !3 | u8::from(c.ramps) | (u8::from(c.on) << 1);
        assert_eq!(case.outputs[0], expect, "{what}: self after the call (kind {kind} sub {sub} entity {entity} name {name})");
        if selfb[68] & 1 == 0 {
            not_ramping += 1;
        } else if entity != word(selfb, 20) || name != word(selfb, 24) || kind != 1 {
            miss += 1;
        } else {
            match sub {
                1 => on += 1,
                2 => off += 1,
                _ => other += 1,
            }
        }
    }
    assert!(on > 0 && off > 0 && other > 0 && not_ramping > 0 && miss > 0, "branches: on {on} off {off} other {other} not_ramping {not_ramping} miss {miss}");
}
