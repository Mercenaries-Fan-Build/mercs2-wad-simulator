//! The job d3d_rows_1's functions in `mercs2_formats` against the exe's own bytes: each test reads the vectors file
//! that `mercs2_probe fn-vectors` wrote for the function's spec (`tests/fn_vectors/<va>.yaml` -> `<va>.vec`), feeds the
//! same inputs to the port's item, and compares what the exe captured bit for bit.

mod support {
    use mercs2_formats::fn_vectors::{End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    /// Parse a vectors file, check it is for `function` and the image above, and that all `cases` returned.
    pub fn load(text: &str, function: &str, cases: usize) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        assert_eq!(v.cases.len(), cases, "case count");
        assert!(v.cases.iter().all(|c| c.end == End::Returned), "a case did not return");
        v
    }

    pub fn word(b: &[u8], at: usize) -> u32 {
        u32::from_le_bytes(b[at..at + 4].try_into().expect("four bytes"))
    }

    pub fn half(b: &[u8], at: usize) -> u16 {
        u16::from_le_bytes(b[at..at + 2].try_into().expect("two bytes"))
    }
}

use mercs2_formats::texture::{mip_chain_bytes, mip_drop, texture_sampler};
use support::{half, load, word};

#[test]
fn fn_00750970_mip_chain_bytes() {
    let v = load(include_str!("fn_vectors/00750970.vec"), "0x00750970", 62);
    for c in &v.cases {
        let (format, levels) = (c.input_u32(0), c.input_u32(1) as i32);
        let (height, width) = (c.input_u32(2), c.input_u32(3));
        assert_eq!(mip_chain_bytes(format, width, height, levels), c.output_u32(0), "case {}", c.index);
    }
}

/// The object's new size, its chain byte size and level count, the bytes it keeps, and the two calls'
/// arguments: the texture acquire's `(width, height, levels, format)` and the level copy's offset.
#[test]
fn fn_00750ee0_mip_drop() {
    let v = load(include_str!("fn_vectors/00750ee0.vec"), "0x00750ee0", 14);
    for c in &v.cases {
        let rung = c.input_u32(0) as usize;
        assert!(rung < 4, "case {}: rung", c.index);
        let before = &c.inputs[1];
        let (full_w, full_h) = (half(before, 0x04), half(before, 0x06));
        let levels = half(before, 0x0A) as i16;
        let format = word(before, 0x24);
        let (w, h, kept) = mip_drop(full_w, full_h, levels, half(before, 0x2E + 2 * rung));

        let mut after = before.clone();
        after[0x0C..0x0E].copy_from_slice(&(kept as u16).to_le_bytes());
        after[0x10..0x14].copy_from_slice(&0x1122_3344u32.to_le_bytes());
        after[0x14..0x18].copy_from_slice(&before[0x10..0x14]);
        after[0x18..0x1C].copy_from_slice(&mip_chain_bytes(format, w, h, kept).to_le_bytes());
        after[0x1C..0x20].copy_from_slice(&before[0x18..0x1C]);
        assert_eq!(c.outputs[0], after, "case {}: object", c.index);

        let calls = &c.outputs[1];
        assert_eq!(word(calls, 0), 2, "case {}: calls", c.index);
        // count; acquire: stub, return address, four words; copy: stub, return address, three words
        assert_eq!(word(calls, 4), 0, "case {}", c.index);
        let acquire = [word(calls, 12), word(calls, 16), word(calls, 20), word(calls, 24)];
        assert_eq!(acquire, [w, h, kept as u32, format], "case {}: acquire", c.index);
        assert_eq!(word(calls, 28), 1, "case {}", c.index);
        let old_count = i32::from(half(before, 0x0C) as i16);
        assert_eq!(word(calls, 36), old_count.wrapping_sub(kept) as u32, "case {}: copy offset", c.index);
        assert_eq!(word(calls, 44), 0, "case {}: copy's last word", c.index);
    }
}

/// The seven `SetSamplerState` calls in order, and the cache they fill.
#[test]
fn fn_00751030_texture_sampler() {
    let v = load(include_str!("fn_vectors/00751030.vec"), "0x00751030", 12);
    for c in &v.cases {
        let tex = &c.inputs[0];
        let stage = c.input_u32(1);
        assert!(stage < 4, "case {}: stage", c.index);
        let s = texture_sampler(half(tex, 0x28), f32::from_bits(word(tex, 0x20)));
        // D3DSAMPLERSTATETYPE and value, in the exe's call order
        let states = [
            (5, s.mag_filter),
            (6, s.min_filter),
            (7, s.mip_filter),
            (1, s.address_u),
            (2, s.address_v),
            (3, s.address_w),
            (8, s.mip_lod_bias.to_bits()),
        ];
        let calls = &c.outputs[0];
        assert_eq!(word(calls, 0) as usize, states.len(), "case {}: calls", c.index);
        for (i, (kind, value)) in states.iter().enumerate() {
            // stub, return address, device, sampler, type, value
            let at = 4 + 24 * i;
            let got = (word(calls, at + 12), word(calls, at + 16), word(calls, at + 20));
            assert_eq!(got, (stage, *kind, *value), "case {}: call {i}", c.index);
        }
        let mut cache = c.inputs[6].clone();
        for (kind, value) in states {
            let at = (stage as usize * 16 + kind as usize) * 4;
            cache[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
        assert_eq!(c.outputs[1], cache, "case {}: cache", c.index);
    }
}
