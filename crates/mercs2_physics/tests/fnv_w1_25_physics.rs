//! Lane `w1_25_physics`: the exe's own bytes (`mercs2_probe fn-vectors`, specs in `tests/fn_vectors/`, vectors beside
//! them) against the port's items, bit for bit. One `#[test]` per exe function, named `fn_<va>_<what>`.

use mercs2_physics::hkp::joint::{JointData, LimitedHinge, Ragdoll, RagdollLimits};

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

    /// The little-endian word at `off` of a captured buffer.
    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }
}

/// 0x8DFB90 (`hkpLimitedHingeConstraintData` getRuntimeInfo): out = (size, solver results). The object is not read.
#[test]
fn fn_008dfb90_runtime_info_hinge() {
    let v = support::load(include_str!("fn_vectors/008dfb90.vec"), "0x008dfb90");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case returns");
    assert!(!ok.is_empty());
    let hinge = JointData::LimitedHinge(LimitedHinge::new());
    for c in ok {
        assert_eq!(support::word(&c.outputs[0], 0) as usize, hinge.runtime_bytes());
        assert_eq!(support::word(&c.outputs[0], 4) as usize, hinge.info().solver_results);
    }
}

/// 0x8E1F70 (`hkpRagdollConstraintData` getRuntimeInfo): out = (size, solver results). The object is not read.
#[test]
fn fn_008e1f70_runtime_info_ragdoll() {
    let v = support::load(include_str!("fn_vectors/008e1f70.vec"), "0x008e1f70");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case returns");
    assert!(!ok.is_empty());
    let ragdoll = JointData::Ragdoll(Ragdoll::new());
    for c in ok {
        assert_eq!(support::word(&c.outputs[0], 0) as usize, ragdoll.runtime_bytes());
        assert_eq!(support::word(&c.outputs[0], 4) as usize, ragdoll.info().solver_results);
    }
}

/// 0x8E9750 (`hkpRagdollLimitsData` getRuntimeInfo): out = (size, solver results). The object is not read.
#[test]
fn fn_008e9750_runtime_info_ragdoll_limits() {
    let v = support::load(include_str!("fn_vectors/008e9750.vec"), "0x008e9750");
    let (ok, other) = support::returned(&v);
    assert_eq!(other, 0, "every case returns");
    assert!(!ok.is_empty());
    let limits = JointData::RagdollLimits(RagdollLimits::new());
    for c in ok {
        assert_eq!(support::word(&c.outputs[0], 0) as usize, limits.runtime_bytes());
        assert_eq!(support::word(&c.outputs[0], 4) as usize, limits.info().solver_results);
    }
}
