//! The lane w1_16_physics's exe functions against the exe's own bytes. Each test reads the vectors file that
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
}

use mercs2_physics::hkp::aabb::EntityAabb;
use support::{load, returned, word};

/// `0x008EF4F0`, cdecl: `for i in 0..n { r = arr[i]; [r+0x30] = 1; [r+0x40] = 0 }` (the spec's comment has the listing).
/// The port's item is `EntityAabb::invalidate` on the record's eight words `+0x30`..`+0x4F`. The test runs it on each of
/// the first n records of the case's array and compares all 0x50 bytes of every record with the exe's: the two written
/// dwords, and the other bytes as the exe leaves them.
///
/// PART ONLY: the exe's count loop is not a port item. The port's `remove_entity` invalidates the one record of the entity
/// it removes (`havok_world.rs:1566-1568`); this test covers the per-record write, not the loop over n. Branches covered:
/// n = 0 (no record written) and n = 1, 2, 4 with the generated counts (`edges: false`: n is limited to the four pointers
/// of the array; see the spec's comment).
#[test]
fn fn_008ef4f0_invalidates_each_record_the_count_names() {
    let v = load(include_str!("fn_vectors/008ef4f0.vec"), "0x008ef4f0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (46, 0));
    let mut written_records = 0usize;
    let mut negative_counts = 0usize;
    for c in ok {
        // The exe's count is signed (`test edx,edx; jle`): a negative n writes no record.
        let n = word(&c.inputs[1], 0) as i32;
        negative_counts += usize::from(n < 0);
        assert!(n <= 4, "the spec limits n to the four pointers of the array");
        for i in 0..4 {
            let before = &c.inputs[2 + i];
            let mut port = before.clone();
            if (i as i32) < n {
                written_records += 1;
                let words: [u32; 8] = core::array::from_fn(|k| word(before, 0x30 + 4 * k));
                let mut record = EntityAabb::from_words(words);
                record.invalidate();
                for (k, w) in record.words().iter().enumerate() {
                    port[0x30 + 4 * k..0x34 + 4 * k].copy_from_slice(&w.to_le_bytes());
                }
            }
            assert_eq!(port, c.outputs[i], "record {i} of a case with n = {n}: exe and port differ");
        }
    }
    assert!(written_records > 0, "some case invalidates a record");
    assert_eq!(negative_counts, 2, "the two explicit negative counts leave at once");
}
