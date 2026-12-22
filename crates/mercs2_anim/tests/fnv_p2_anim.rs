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
        b.chunks_exact(4).map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]])).collect()
    }
}

use mercs2_anim::graph::BonePose;
use mercs2_anim::pose::HkaPose;
use support::{all_returned, floats, load, word};

const FN_8781C0: &str = include_str!("fn_vectors/008781c0.vec");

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
