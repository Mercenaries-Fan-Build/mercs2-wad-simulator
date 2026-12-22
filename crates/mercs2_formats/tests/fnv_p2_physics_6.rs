//! Harness vectors for the functions of lane `p2_physics_6` that the port keeps in `mercs2_formats`. Each `.vec` beside
//! `fn_vectors/` is the exe's output for one function, written by `mercs2_probe fn-vectors` from the spec beside it. A test
//! runs the port's own item on the same inputs and compares bit for bit.

use mercs2_formats::havok::{MeshShape, MeshSubpart, MeshTriangle};

mod support {
    use mercs2_formats::fn_vectors::Case;

    /// The image the vectors were recorded from (`game-files/canonical/dumps/mercs2_unpacked.exe`).
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// The harness's buffer placement (mercs2_probe `fn_vectors.rs`): each argument buffer takes the next address,
    /// starting at `HARNESS_POOL + 0x100`, and `next = (next + size + 0x100 + 0xF) & !0xF`. A row's pointer fields hold
    /// these addresses, and the test checks each one against this table.
    const HARNESS_POOL: u32 = 0x0E00_0000;

    pub fn harness_addresses(sizes: &[u32]) -> Vec<u32> {
        let mut next = HARNESS_POOL + 0x100;
        sizes
            .iter()
            .map(|&size| {
                let at = next;
                next = (next + size + 0x100 + 0xF) & !0xF;
                at
            })
            .collect()
    }

    /// The little-endian u32 at byte `at` of a captured buffer.
    pub fn u32_at(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"))
    }

    /// The vectors file of `text`, checked to be a run of `function` on the recorded image.
    pub fn load(text: &str, function: &str) -> mercs2_formats::fn_vectors::Vectors {
        let v = mercs2_formats::fn_vectors::Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// The returned rows of a vectors file; a row that ends otherwise is not compared (the caller names why).
    pub fn returned(v: &mercs2_formats::fn_vectors::Vectors) -> Vec<&Case> {
        v.cases.iter().filter(|c| c.end == mercs2_formats::fn_vectors::End::Returned).collect()
    }
}

use support::{harness_addresses, load, returned, u32_at};

/// `0x725590` (`getNumChildShapes`, the mesh container's): the sum of the triangle counts of the first `n` subparts, where
/// `n` is `this+0x10` and the subpart array is at `this+0x0C` (its entries 0x30 bytes, triangle count at `+0x24`). The
/// port's `MeshShape::num_triangles` sums the subparts' triangle lists; each list is built with the exe's count. Every
/// returned row is compared on EAX.
#[test]
fn fn_00725590_num_triangles() {
    let v = load(include_str!("fn_vectors/00725590.vec"), "0x00725590");
    let ok = returned(&v);
    assert_eq!((ok.len(), v.cases.len()), (230, 230), "every row returns");
    let addrs = harness_addresses(&[0x14, 0x180]);
    for c in ok {
        let this = &c.inputs[0];
        let heap = &c.inputs[1];
        assert_eq!(u32_at(this, 0x0C), addrs[1], "case {}: this+0x0C is the subpart array", c.index);
        let n = u32_at(this, 0x10) as usize;
        assert!(n <= 4096, "case {}: {n} subparts would size the list", c.index);
        let subparts: Vec<MeshSubpart> = (0..n)
            .map(|k| {
                let count = u32_at(heap, 0x30 * k + 0x24) as usize;
                assert!(count <= 65536, "case {}: {count} triangles would size the list", c.index);
                MeshSubpart {
                    origin: [0.0; 4],
                    scale: [0.0; 4],
                    triangles: vec![MeshTriangle { indices: [0; 3], extrusion: 0 }; count],
                    aabb_vertices: Vec::new(),
                }
            })
            .collect();
        let mesh = MeshShape { disable_welding: 0, radius: 0.0, subparts, pool: Vec::new() };
        let exe = u32_at(&c.outputs[0], 0);
        assert_eq!(mesh.num_triangles() as u32, exe, "case {}: the triangle count of the first {n} subparts", c.index);
    }
}
