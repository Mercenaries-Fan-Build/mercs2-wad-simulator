//! The lane render_texture's functions in `mercs2_formats` against the exe's own bytes: each test reads the vectors file
//! that `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the
//! same inputs to the port's item, and compares what the exe captured bit for bit.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};
    use mercs2_formats::texture::{PoolNode, ResourcePool, POOL_HEADS};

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

    /// Where the specs put the pool's node arena in the exe's image (a stand-in for the allocator's blocks).
    pub const NODES_AT: u32 = 0x0117_7000;
    pub const NODE_BYTES: usize = 0x18;
    pub const NODE_COUNT: usize = 6;

    fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().expect("four bytes"))
    }

    fn index_of(p: u32) -> Option<usize> {
        if p == 0 {
            return None;
        }
        let off = p.checked_sub(NODES_AT).expect("a node pointer lies in the arena") as usize;
        assert_eq!(off % NODE_BYTES, 0, "node pointer {p:#x} is on a node boundary");
        assert!(off / NODE_BYTES < NODE_COUNT, "node pointer {p:#x} is inside the arena");
        Some(off / NODE_BYTES)
    }

    fn pointer_of(i: Option<usize>) -> u32 {
        i.map_or(0, |i| NODES_AT + (i * NODE_BYTES) as u32)
    }

    /// The port's pool built from the exe's memory: the node arena and the used and free head tables.
    pub fn pool_from(nodes: &[u8], used: &[u8], free: &[u8]) -> ResourcePool {
        let mut pool = ResourcePool::new();
        for i in 0..NODE_COUNT {
            let b = i * NODE_BYTES;
            pool.nodes.push(PoolNode {
                flags: word(nodes, b),
                key1: word(nodes, b + 4),
                resource: word(nodes, b + 8),
                tag: word(nodes, b + 0xC),
                next: index_of(word(nodes, b + 0x10)),
                prev: index_of(word(nodes, b + 0x14)),
            });
        }
        for h in 0..POOL_HEADS {
            pool.used[h] = index_of(word(used, 4 * h));
            pool.free[h] = index_of(word(free, 4 * h));
        }
        pool
    }

    /// The pool as the exe's memory would hold it: the arena and the two head tables.
    pub fn bytes_of(pool: &ResourcePool) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
        let mut nodes = Vec::new();
        for n in &pool.nodes {
            for w in [n.flags, n.key1, n.resource, n.tag, pointer_of(n.next), pointer_of(n.prev)] {
                nodes.extend_from_slice(&w.to_le_bytes());
            }
        }
        let table = |heads: &[Option<usize>]| heads.iter().flat_map(|h| pointer_of(*h).to_le_bytes()).collect::<Vec<u8>>();
        (nodes, table(&pool.used), table(&pool.free))
    }
}

use mercs2_formats::texture::{material_uv_transform, pool_bucket};
use support::{bytes_of, load, pool_from, returned};

/// The exe's sine table `0xCF2900` (the same 32768 bytes `mercs2_core::sine` embeds).
static SINE_TABLE: &[u8; 8192 * 4] = include_bytes!("../../mercs2_core/data/sine_table_cf2900.bin");

fn table_sine(i: u32) -> f32 {
    let at = 4 * (i as usize);
    f32::from_le_bytes(SINE_TABLE[at..at + 4].try_into().expect("four bytes"))
}

/// Whether `bits` is a signalling NaN (exponent all ones, mantissa non-zero, top mantissa bit clear).
fn is_signalling(bits: u32) -> bool {
    bits & 0x7F80_0000 == 0x7F80_0000 && bits & 0x007F_FFFF != 0 && bits & 0x0040_0000 == 0
}

/// The two NaN allowances of BRIEF_LANE.md, as one comparison of an exe word with the port's. On a row with a
/// signalling-NaN float input (`snan_row`) the exe's x87 and the emulator disagree on the quieting, so the top mantissa
/// bit of any NaN is set on both sides first. The machine the tests run on is arm64, whose invalid operations give
/// `0x7FC00000` where an x86 processor gives `0xFFC00000`: those two compare equal. Nothing else is loosened.
fn same_word(exe: u32, port: u32, snan_row: bool) -> bool {
    let quiet = |w: u32| if snan_row && f32::from_bits(w).is_nan() { w | 0x0040_0000 } else { w };
    let (exe, port) = (quiet(exe), quiet(port));
    exe == port || (exe == 0xFFC0_0000 && port == 0x7FC0_0000)
}

/// `0x0084EB50`, the material's texture-coordinate transform, against `material_uv_transform` with the exe's table.
/// All rows returned; the function has no branch. Compared: the six floats the exe writes at `+0x80`, `+0x84`, `+0x8C`,
/// `+0x90`, `+0x94`, `+0x9C`, bit for bit apart from the two NaN allowances above (named in the handover).
#[test]
fn fn_0084eb50_material_uv_transform() {
    let v = load(include_str!("fn_vectors/0084eb50.vec"), "0x0084eb50");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (485, 0));
    for c in ok {
        let m = &c.inputs[0];
        let f = |at: usize| u32::from_le_bytes(m[at..at + 4].try_into().expect("four bytes"));
        let (a, b, d, e, g) = (f(0x68), f(0x6C), f(0x70), f(0x74), f(0x78));
        let snan = [a, b, d, e, g].iter().any(|&w| is_signalling(w));
        let got = material_uv_transform(
            f32::from_bits(a),
            f32::from_bits(b),
            f32::from_bits(d),
            f32::from_bits(e),
            f32::from_bits(g),
            table_sine,
        );
        let out = &c.outputs[0];
        assert_eq!(out[..0x80], m[..0x80], "case {}: the exe writes nothing below +0x80", c.index);
        let w = |at: usize| u32::from_le_bytes(out[at..at + 4].try_into().expect("four bytes"));
        for (name, at, port) in [
            ("+0x80", 0x80, got.m80),
            ("+0x84", 0x84, got.m84),
            ("+0x8c", 0x8C, got.m8c),
            ("+0x90", 0x90, got.m90),
            ("+0x94", 0x94, got.m94),
            ("+0x9c", 0x9C, got.m9c),
        ] {
            assert!(
                same_word(w(at), port.to_bits(), snan),
                "case {} {name}: exe {:#010x} port {:#010x} (inputs {a:#x} {b:#x} {d:#x} {e:#x} {g:#x})",
                c.index,
                w(at),
                port.to_bits()
            );
        }
    }
}

/// `0x0085D090`, the index-buffer pool release, and `0x0085CFC0`, the vertex-buffer pool release (the same code on the
/// other pair of chain tables), against `ResourcePool::release` on the bucket of `GetDesc`'s Size. Compared: the node
/// arena (all six nodes, every word) and both head tables, whole. Not compared: the `GetDesc` call itself, which is
/// Direct3D (the spec's 15-byte stand-in writes the case's Size; the port takes it as the input), and the exe's
/// registers on return.
fn check_release(file: &str, text: &str, function: &str, cases: usize) {
    let v = load(text, function);
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (cases, 0), "{file}");
    for c in ok {
        // inputs: res, resobj, vtab, sizeg, usedtab, freetab, usedheads, freeheads, nodes
        let (resource, size) = (c.input_u32(0), c.input_u32(3));
        let mut pool = pool_from(&c.inputs[8], &c.inputs[6], &c.inputs[7]);
        pool.release(pool_bucket(size), resource);
        let (nodes, used, free) = bytes_of(&pool);
        assert_eq!(nodes, c.outputs[0], "{file} case {}: node arena", c.index);
        assert_eq!(used, c.outputs[1], "{file} case {}: used chains", c.index);
        assert_eq!(free, c.outputs[2], "{file} case {}: free chains", c.index);
    }
}

#[test]
fn fn_0085d090_index_buffer_pool_release() {
    check_release("0085d090", include_str!("fn_vectors/0085d090.vec"), "0x0085d090", 18);
}

#[test]
fn fn_0085cfc0_vertex_buffer_pool_release() {
    check_release("0085cfc0", include_str!("fn_vectors/0085cfc0.vec"), "0x0085cfc0", 18);
}

/// `0x0085CA50` (vertex-buffer pool) and `0x0085CB10` (index-buffer pool), the take, against `ResourcePool::take`.
/// Compared: the returned resource (eax), the node arena, and both head tables, whole.
fn check_take(file: &str, text: &str, function: &str, cases: usize) {
    let v = load(text, function);
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (cases, 0), "{file}");
    for c in ok {
        // inputs: key, key0, key1, tag, usedtab, freetab, usedheads, freeheads, nodes; outputs: eax, nodes, used, free
        let mut pool = pool_from(&c.inputs[8], &c.inputs[6], &c.inputs[7]);
        let got = pool.take(pool_bucket(c.input_u32(0)), c.input_u32(1), c.input_u32(2), c.input_u32(3));
        assert_eq!(got, c.output_u32(0), "{file} case {}: returned resource", c.index);
        let (nodes, used, free) = bytes_of(&pool);
        assert_eq!(nodes, c.outputs[1], "{file} case {}: node arena", c.index);
        assert_eq!(used, c.outputs[2], "{file} case {}: used chains", c.index);
        assert_eq!(free, c.outputs[3], "{file} case {}: free chains", c.index);
    }
}

#[test]
fn fn_0085ca50_vertex_buffer_pool_take() {
    check_take("0085ca50", include_str!("fn_vectors/0085ca50.vec"), "0x0085ca50", 17);
}

#[test]
fn fn_0085cb10_index_buffer_pool_take() {
    check_take("0085cb10", include_str!("fn_vectors/0085cb10.vec"), "0x0085cb10", 17);
}
