//! The second set of water functions of `mercs2_engine`, against the exe's own bytes: the vectors files
//! `mercs2_probe fn-vectors` wrote for the specs in `tests/fn_vectors/`, each captured value compared with what the
//! port's item computes or names. The callees the specs stub are Direct3D and resource-pool calls.
//!
//! Regenerate a file with, from the project root,
//! `mercs2_probe fn-vectors <spec> --image <mercs2_unpacked.exe> --dump <mid-mission dump> --out <vectors>`.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// The scratch pool entries the lookup stubs answer, `0x100` apart.
    pub const ENTRIES: u32 = 0x0170_0000;

    /// Parse a vectors file and check it is for `function` and for the image above.
    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    /// Every case, after checking that all of the `count` cases returned.
    pub fn all_returned(v: &Vectors, count: usize) -> &[Case] {
        assert_eq!(v.cases.len(), count);
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "a case did not return");
        &v.cases
    }

    pub fn word(bytes: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(bytes[at..at + 4].try_into().expect("four bytes"))
    }

    pub fn put(bytes: &mut [u8], at: usize, value: u32) {
        bytes[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    /// One recorded call of a stub: each argument's word, and the bytes behind it where the spec records them.
    pub struct Call {
        pub stub: u32,
        pub args: Vec<(u32, Vec<u8>)>,
    }

    /// The `calls` capture: a count, then per call the stub's index, the return address and the arguments.
    /// `layouts[stub]` gives each argument's recorded byte count (0 for a plain word).
    pub fn calls(mut b: &[u8], layouts: &[&[usize]]) -> Vec<Call> {
        fn take(b: &mut &[u8]) -> u32 {
            let v = word(b, 0);
            *b = &b[4..];
            v
        }
        let count = take(&mut b);
        assert!(count <= 64, "{count} calls");
        let out = (0..count)
            .map(|_| {
                let stub = take(&mut b);
                take(&mut b);
                let args = layouts[stub as usize]
                    .iter()
                    .map(|&n| {
                        let v = take(&mut b);
                        let bytes = b[..n].to_vec();
                        b = &b[n..];
                        (v, bytes)
                    })
                    .collect();
                Call { stub, args }
            })
            .collect();
        assert!(b.is_empty(), "bytes left after the calls");
        out
    }
}

use mercs2_engine::water::{
    reflection_target_size, wake_indices, wake_profile, water_materials, write_water_gradient, WaterTexture,
    WAKE_OBJECT_TEXTURES, WAKE_PROFILE_TEXTURE, WATER_GRADIENT_TEXELS, WATER_OBJECT_TEXTURES, WATER_SEAFOAM_HASH,
};
use mercs2_formats::hash::pandemic_hash_m2;
use support::{all_returned, calls, load, put, word, ENTRIES};

/// `0x482590`: the 512 bytes the exe writes into the locked texture against [`wake_profile`]; the name it looks up and
/// binds, the size and format of the texture it creates, and the words it leaves in the object. Both rows (with and
/// without an old texture to release) returned.
#[test]
fn fn_00482590_wake_profile() {
    let v = load(include_str!("fn_vectors/00482590.vec"), "0x00482590");
    let layouts: &[&[usize]] = &[&[0, 8], &[0, 0, 0], &[0; 9], &[0; 5], &[0; 2], &[0]];
    let hash = pandemic_hash_m2(WAKE_PROFILE_TEXTURE.name);
    let profile = wake_profile();
    let want: Vec<u8> = profile.iter().flatten().flat_map(|h| h.to_le_bytes()).collect();
    for c in all_returned(&v, 2) {
        assert_eq!(c.outputs[0], want, "case {} texels", c.index);
        let mut object = c.inputs[0].clone();
        put(&mut object, WAKE_PROFILE_TEXTURE.entry_at, ENTRIES);
        put(&mut object, WAKE_PROFILE_TEXTURE.hash_at, hash);
        assert_eq!(c.outputs[2], object, "case {} object", c.index);
        let made = calls(&c.outputs[3], layouts);
        assert_eq!(word(&made[0].args[1].1, 0), hash, "case {} lookup", c.index);
        let create = made.iter().find(|call| call.stub == 2).expect("the texture is created");
        // width, height, levels, usage, format (G16R16F), pool
        let shape: Vec<u32> = create.args[1..7].iter().map(|a| a.0).collect();
        assert_eq!(shape, [profile.len() as u32, 1, 1, 0, 0x70, 1]);
        let bind = made.last().expect("the texture is bound");
        assert_eq!((bind.stub, bind.args[0].0, bind.args[2].0), (1, hash, 0), "case {} bind", c.index);
    }
}

/// `0x4820F0`: the index buffer against [`wake_indices`], the 16 bytes past it untouched; both rows (the buffer
/// present or to be created) returned.
#[test]
fn fn_004820f0_wake_indices() {
    let v = load(include_str!("fn_vectors/004820f0.vec"), "0x004820f0");
    let indices = wake_indices();
    let mut want: Vec<u8> = indices.iter().flat_map(|i| i.to_le_bytes()).collect();
    want.extend([0xCD; 16]);
    let mut created = 0;
    for c in all_returned(&v, 2) {
        assert_eq!(c.outputs[0], want, "case {} index buffer", c.index);
        let made = calls(&c.outputs[2], &[&[0, 0, 0], &[0, 0], &[0], &[0, 24]]);
        for call in made.iter().filter(|call| call.stub == 0) {
            assert_eq!(call.args[0].0 as usize, indices.len());
            created += 1;
        }
    }
    assert_eq!(created, 1, "one row creates the buffer");
}

/// `0x485B90`: the target size against [`reflection_target_size`] over the whole view inputs (NaN, infinity, negative
/// and largest sides among them), and the three textures [`WATER_OBJECT_TEXTURES`] names. All 89 rows returned.
#[test]
fn fn_00485b90_reflection_target() {
    let v = load(include_str!("fn_vectors/00485b90.vec"), "0x00485b90");
    let layouts: &[&[usize]] = &[&[0, 8], &[0; 4], &[0; 3], &[0], &[]];
    for c in all_returned(&v, 89) {
        let view = &c.inputs[1];
        let size = reflection_target_size(word(view, 0) as i32, word(view, 4) as i32, f32::from_bits(word(view, 0x3C)));
        let out = &c.outputs[0];
        assert_eq!(size, (word(out, 0x14) as i32, word(out, 0x18) as i32), "case {} size", c.index);
        for (i, t) in WATER_OBJECT_TEXTURES.iter().enumerate() {
            assert_eq!(word(out, t.hash_at), pandemic_hash_m2(t.name), "case {} {}", c.index, t.name);
            assert_eq!(word(out, t.entry_at), ENTRIES + 0x100 * i as u32, "case {} {} entry", c.index, t.name);
        }
        let made = calls(&c.outputs[2], layouts);
        let levels = made.iter().find(|call| call.stub == 1).expect("the gradient's level call");
        let shape: Vec<u32> = levels.args.iter().map(|a| a.0).collect();
        assert_eq!(shape, [WATER_GRADIENT_TEXELS as u32, 1, 1, 0x15]);
    }
}

/// `0x486240`: the gradient texture against [`write_water_gradient`]; the rows reach the clear and the set byte. All
/// 10 rows returned.
#[test]
fn fn_00486240_gradient_texels() {
    let v = load(include_str!("fn_vectors/00486240.vec"), "0x00486240");
    let (mut written, mut skipped) = (0, 0);
    for c in all_returned(&v, 10) {
        let settings = &c.inputs[1];
        let table: [[u8; 4]; WATER_GRADIENT_TEXELS] = bytemuck::pod_read_unaligned(&settings[0x208..0x608]);
        // The locked memory before the call, as the spec pokes it: 0xCD in the first and last 16 bytes, else zero.
        let mut before = [0_u8; 0x400];
        before[..16].fill(0xCD);
        before[0x3F0..].fill(0xCD);
        let mut texels: [[u8; 4]; WATER_GRADIENT_TEXELS] = bytemuck::cast(before);
        write_water_gradient(settings[0x608], &table, &mut texels);
        let mut want = bytemuck::cast_slice::<_, u8>(&texels).to_vec();
        want.extend([0xCD; 16]);
        assert_eq!(c.outputs[0], want, "case {} texels", c.index);
        if settings[0x608] == 0 {
            skipped += 1;
        } else {
            written += 1;
        }
    }
    assert!(written > 0 && skipped > 0, "{written} written, {skipped} skipped");
}

/// `0x482350` (with `0x482510` run inside it): the whole wake object against [`WAKE_OBJECT_TEXTURES`] (each name's
/// hash and pool entry at its offsets, every other byte untouched), and the lookups in the table's order.
#[test]
fn fn_00482350_wake_textures() {
    let v = load(include_str!("fn_vectors/00482350.vec"), "0x00482350");
    for c in all_returned(&v, 1) {
        let mut object = c.inputs[0].clone();
        for (i, t) in WAKE_OBJECT_TEXTURES.iter().enumerate() {
            put(&mut object, t.hash_at, pandemic_hash_m2(t.name));
            put(&mut object, t.entry_at, ENTRIES + 0x100 * i as u32);
        }
        assert_eq!(c.outputs[0], object, "case {} object", c.index);
        let made = calls(&c.outputs[1], &[&[0, 8], &[0, 8, 0], &[0]]);
        let looked: Vec<u32> = made.iter().filter(|call| call.stub == 0).map(|call| word(&call.args[1].1, 0)).collect();
        let want: Vec<u32> = WAKE_OBJECT_TEXTURES.iter().map(|t| pandemic_hash_m2(t.name)).collect();
        assert_eq!(looked, want);
    }
}

/// `0x482510`: the foam mask, the last row of [`WAKE_OBJECT_TEXTURES`]; the rest of the object untouched.
#[test]
fn fn_00482510_foam_mask() {
    let v = load(include_str!("fn_vectors/00482510.vec"), "0x00482510");
    let foam = WAKE_OBJECT_TEXTURES[3];
    for c in all_returned(&v, 1) {
        let mut object = c.inputs[0].clone();
        put(&mut object, foam.hash_at, pandemic_hash_m2(foam.name));
        put(&mut object, foam.entry_at, ENTRIES);
        assert_eq!(c.outputs[0], object, "case {} object", c.index);
    }
}

/// `0x484840`, its material blocks: every constant of [`water_materials`] against the words the constructor leaves in
/// the object, and every texture binding (block, slot, texture) against the recorded `0x84EAB0` calls. The object's
/// other state is not compared.
#[test]
fn fn_00484840_water_materials() {
    let v = load(include_str!("fn_vectors/00484840.vec"), "0x00484840");
    let layouts: &[&[usize]] = &[&[0, 8], &[0; 4], &[0; 3], &[0], &[], &[0], &[0], &[0; 3]];
    assert_eq!(WATER_SEAFOAM_HASH, pandemic_hash_m2("global_seafoam01"));
    // What the spec put where each texture's word comes from.
    let word_of = |t: WaterTexture| match t {
        WaterTexture::Reflection => pandemic_hash_m2(WATER_OBJECT_TEXTURES[0].name),
        WaterTexture::Seafoam => WATER_SEAFOAM_HASH,
        WaterTexture::DepthCopy => pandemic_hash_m2(WATER_OBJECT_TEXTURES[1].name),
        WaterTexture::Gradient => pandemic_hash_m2(WATER_OBJECT_TEXTURES[2].name),
        WaterTexture::View => 0x0C0C_2CF0,
        WaterTexture::Normal => 0x0A44_0A44,
        WaterTexture::FoamMask => 0x0A50_0A50,
    };
    for c in all_returned(&v, 1) {
        let base = c.output_u32(0);
        let object = &c.outputs[1];
        let binds: Vec<(u32, u32, u32)> = calls(&c.outputs[2], layouts)
            .iter()
            .filter(|call| call.stub == 7)
            .map(|call| (call.args[1].0.wrapping_sub(base), call.args[2].0, call.args[0].0))
            .collect();
        let mut bound = 0;
        for m in water_materials() {
            let block = &object[m.block..m.block + 0xA4];
            let floats = |at: usize, values: &[f32]| {
                for (i, value) in values.iter().enumerate() {
                    assert_eq!(word(block, at + 4 * i), value.to_bits(), "block {:#x} +{:#x}", m.block, at + 4 * i);
                }
            };
            floats(0x00, &m.constant_00);
            floats(0x10, &m.constant_10);
            floats(0x20, &m.constant_20);
            floats(0x2C, &[m.reflectance]);
            floats(0x30, &m.constant_30);
            floats(0x50, &[m.constant_50, m.constant_54, m.constant_58, m.constant_5c]);
            assert_eq!(word(block, 0x60), m.word_60, "block {:#x} +0x60", m.block);
            // +0xA0 is the flags word, +0xA2 the number of textures.
            assert_eq!(word(block, 0xA0), u32::from(m.flags) | (m.textures.len() as u32) << 16, "block {:#x} +0xA0", m.block);
            let got: Vec<(u32, u32)> = binds.iter().filter(|b| b.0 == m.block as u32).map(|b| (b.1, b.2)).collect();
            let want: Vec<(u32, u32)> = m.textures.iter().enumerate().map(|(slot, &t)| (slot as u32, word_of(t))).collect();
            assert_eq!(got, want, "block {:#x} textures", m.block);
            bound += want.len();
        }
        assert_eq!(binds.len(), bound, "no binding outside the five blocks");
    }
}
