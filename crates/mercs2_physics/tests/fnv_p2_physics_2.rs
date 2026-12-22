//! The lane p2_physics_2's exe functions against the exe's own bytes. Each test reads the vectors file that
//! `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`: the exe's machine
//! code run in the emulator on the spec's cases), feeds the same inputs to the port's own item that does the function's
//! work, and compares every captured output bit for bit.
//!
//! Regenerate a file with
//! `mercs2_probe fn-vectors tests/fn_vectors/<va>.yaml --image <mercs2_unpacked.exe> --out tests/fn_vectors/<va>.vec`.
//! Functions whose port item is private are tested in their own source file (`mod fn_vectors` at the end of it).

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

use mercs2_physics::hkp::raycast::{
    layer_mask_collidable, CdBody, ClosestRayHit, RayOutput, WorldRayCastInput, WorldRayCastOutput, WorldRayHitCollector,
};
use support::{load, returned, word};

/// `0x00724ED0`, stdcall (RET 0xC): `[out] = layer_mask_collidable(input, collidable)`, one byte. The exe's `[esp+4]` is
/// the out byte, `[esp+8]` the input (filterInfo at `+0x24`), `[esp+0xC]` the collidable (collisionFilterInfo at `+0x1C`).
/// The port's item is `layer_mask_collidable`; its bool is the byte the exe writes (1 or 0). The exe's EAX at return is
/// the out pointer it reloads (a harness address, not a result), so it is not compared. The other three bytes of the
/// out dword are not written by the exe: they keep the harness's fill, 0xCD in every row, and are checked as that.
/// Branches covered: layer 0 (the JZ), layer set in the input (the JNZ), layer clear (fall-through). Each is counted below.
#[test]
fn fn_00724ed0_layer_mask_collidable() {
    let v = load(include_str!("fn_vectors/00724ed0.vec"), "0x00724ed0");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (59, 0), "every row of the vectors file returned");
    let (mut layer_zero, mut bit_set, mut bit_clear) = (0usize, 0usize, 0usize);
    for c in &ok {
        let filter_info = word(&c.inputs[1], 0x24);
        let collidable_info = word(&c.inputs[2], 0x1C);
        let input = WorldRayCastInput { from: [0.0; 4], to: [0.0; 4], enable_shape_collection_filter: false, filter_info };
        let pass = layer_mask_collidable(&input, collidable_info);
        if collidable_info & 31 == 0 {
            layer_zero += 1;
        } else if filter_info & (1 << (collidable_info & 31)) != 0 {
            bit_set += 1;
        } else {
            bit_clear += 1;
        }
        assert_eq!(c.outputs[1][0], u8::from(pass), "case {}: exe and port differ (filterInfo {filter_info:#x}, info {collidable_info:#x})", c.index);
        assert_eq!(&c.outputs[1][1..], &[0xCDu8, 0xCD, 0xCD], "case {}: the exe writes one byte", c.index);
    }
    assert!(layer_zero > 0 && bit_set > 0 && bit_clear > 0, "every branch is reached: {layer_zero} {bit_set} {bit_clear}");
}

/// `0x008BF450` addRayHit of `hkpClosestRayHitCollector` (vtable `0xBA8B2C`, slot 0), thiscall, `ret 8`. Spec
/// `tests/fn_vectors/008bf450.yaml`. Inputs: `[0]` the collector (0x64 bytes: earlyOut `+4`, normal `+0x10`, hitFraction
/// `+0x20`, extraInfo `+0x24`, pad words `+0x28`/`+0x2C`, shapeKeys `+0x30..+0x50`, root `+0x60`); `[1]` the hit's cdBody
/// (key `+4`, parent `+0xC`); `[2]` the output (normal `+0`, hitFraction `+0x10`, extraInfo `+0x14`, pad words `+0x18`/`+0x1C`);
/// `[3]` the cdBody's parent (its parent `+0xC` is the top); `[4]` the top (the chain's root, no parent).
/// The port's item is `ClosestRayHit::add_ray_hit`. Compared: earlyOut, normal, hitFraction, extraInfo, shapeKeys[0..8] and
/// root. The chain's root the exe stores at `+0x60` is the top of the chain; the port takes it as the root handle its caller
/// passes, so the test passes the top's address, which is what the exe walks to. Not compared: the pad words (`+0x28`/`+0x2C`
/// on a hit, the exe's copy of the output's `+0x18`/`+0x1C`), which the port's struct does not hold.
/// Branches: a hit (out.hitFraction strictly below the held one) and a refusal (equal or greater); both are counted below.
#[test]
fn fn_008bf450_add_ray_hit() {
    let v = load(include_str!("fn_vectors/008bf450.vec"), "0x008bf450");
    let (ok, other) = returned(&v);
    assert_eq!((ok.len(), other), (303, 0), "every row of the vectors file returned");
    let (mut hit_rows, mut refused_rows) = (0usize, 0usize);
    for c in &ok {
        let inp = &c.inputs[0];
        let f = |b: &[u8], off: usize| f32::from_bits(word(b, off));
        let no_motion = [0.0f32; 16];
        let top = CdBody { key: word(&c.inputs[4], 4), motion: no_motion, parent: None };
        let mid = CdBody { key: word(&c.inputs[3], 4), motion: no_motion, parent: Some(&top) };
        let body = CdBody { key: word(&c.inputs[1], 4), motion: no_motion, parent: Some(&mid) };
        let root_address = word(&c.inputs[3], 12);
        let mut shape_keys = [0u32; 8];
        for (i, k) in shape_keys.iter_mut().enumerate() {
            *k = word(inp, 0x30 + 4 * i);
        }
        let mut col: ClosestRayHit<u32> = ClosestRayHit {
            early_out: f(inp, 4),
            hit: WorldRayCastOutput {
                normal: [f(inp, 0x10), f(inp, 0x14), f(inp, 0x18), f(inp, 0x1C)],
                hit_fraction: f(inp, 0x20),
                extra_info: word(inp, 0x24),
                shape_keys,
                root: match word(inp, 0x60) {
                    0 => None,
                    r => Some(r),
                },
            },
        };
        let out_in = &c.inputs[2];
        let out = RayOutput {
            normal: [f(out_in, 0), f(out_in, 4), f(out_in, 8), f(out_in, 12)],
            hit_fraction: f(out_in, 0x10),
            extra_info: word(out_in, 0x14),
            shape_keys: [0; 8],
            shape_key_index: 0,
        };
        let hits = out.hit_fraction < col.hit.hit_fraction;
        if hits {
            hit_rows += 1;
        } else {
            refused_rows += 1;
        }
        col.add_ray_hit(root_address, &body, &out).unwrap_or_else(|e| panic!("case {}: the port refused a 2-level chain: {e}", c.index));
        let o = &c.outputs[0];
        // the words the exe leaves alone: the vtable (+0) and the two words the function never touches (+8, +0xC)
        for off in [0usize, 8, 0xC] {
            assert_eq!(word(o, off), word(inp, off), "case {}: the exe leaves +{off:#x} as it was", c.index);
        }
        assert_eq!(col.early_out.to_bits(), word(o, 4), "case {}: earlyOut differs", c.index);
        for i in 0..4 {
            assert_eq!(col.hit.normal[i].to_bits(), word(o, 0x10 + 4 * i), "case {}: normal[{i}] differs", c.index);
        }
        assert_eq!(col.hit.hit_fraction.to_bits(), word(o, 0x20), "case {}: hitFraction differs", c.index);
        assert_eq!(col.hit.extra_info, word(o, 0x24), "case {}: extraInfo differs", c.index);
        for i in 0..8 {
            assert_eq!(col.hit.shape_keys[i], word(o, 0x30 + 4 * i), "case {}: shapeKeys[{i}] differs", c.index);
        }
        assert_eq!(col.hit.root.unwrap_or(0), word(o, 0x60), "case {}: root differs (hit {hits})", c.index);
    }
    assert!(hit_rows > 0 && refused_rows > 0, "both branches are reached: {hit_rows} hits, {refused_rows} refusals");
}
