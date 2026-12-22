//! Job `ap_facefx_graph`: the FaceFX anim objects' exe constructors checked against their own bytes. Each
//! `fn_vectors/<va>.yaml` is run by `mercs2_probe fn-vectors` on `mercs2_unpacked.exe`; the `.vec` file it wrote is
//! read here and fed to the port's own items, and every captured output is compared bit for bit.

mod support {
    use mercs2_formats::fn_vectors::{Case, End, Vectors};

    /// `mercs2_unpacked.exe`, the PC v1.0 image the vectors were run on.
    pub const IMAGE_SHA256: &str = "8c179a99d7fad88bab288826db19a579b53512801d8e0d1c1a761bbc30ebc7ba";

    pub fn load(text: &str, function: &str) -> Vectors {
        let v = Vectors::parse(text).expect("vectors file parses");
        assert_eq!(v.header("function"), Some(function), "vectors file is for another function");
        assert_eq!(v.header("image_sha256"), Some(IMAGE_SHA256), "vectors file was made on another image");
        v
    }

    pub fn word(b: &[u8], off: usize) -> u32 {
        u32::from_le_bytes([b[off], b[off + 1], b[off + 2], b[off + 3]])
    }

    /// The recorded calls of a `calls` capture whose stubs each take `words` argument words and no pointed-to bytes:
    /// `u32 count`, then per call `u32 stub index, u32 return address` and the argument words. Returns `(stub, args)`.
    pub fn calls(b: &[u8], words: usize) -> Vec<(u32, Vec<u32>)> {
        let n = word(b, 0) as usize;
        let step = 8 + 4 * words;
        (0..n)
            .map(|i| {
                let at = 4 + i * step;
                (word(b, at), (0..words).map(|k| word(b, at + 8 + 4 * k)).collect())
            })
            .collect()
    }

    pub fn all_returned(cases: &[Case]) {
        for c in cases {
            assert_eq!(c.end, End::Returned, "case {} ended {:?}", c.index, c.end);
        }
    }
}

use mercs2_anim::facefx_graph::{new_anim_group, FxAnimObject};
use mercs2_formats::facefx::{Anim, Curve, Key};
use support::{all_returned, calls, load, word};

const FN_72AD90: &str = include_str!("fn_vectors/0072ad90.vec");
const FN_72AE50: &str = include_str!("fn_vectors/0072ae50.vec");
const FN_72AC90: &str = include_str!("fn_vectors/0072ac90.vec");

/// The vtable words the exe writes: base class `0xBD2674`, then the class's own (the port has no vtables).
const ANIM_VTABLE: u32 = 0x00BD_24FC;
const GROUP_VTABLE: u32 = 0x00BD_250C;

/// 0x72AD90 against the exe: all 0x58 bytes of the object. The name handle at `+4` is the global the case gave; the
/// port holds the null name as the empty string, so the word itself has no counterpart and the test checks that
/// the exe stored the case's handle and that the port's name is empty. The count the exe raises on the handle's node
/// has no counterpart either; the test checks the exe raised it exactly when the handle is non-null.
#[test]
fn fn_0072ad90_anim_constructor() {
    let v = load(FN_72AD90, "0x0072ad90");
    all_returned(&v.cases);
    for c in &v.cases {
        let (handle_in, node_in) = (&c.inputs[1], &c.inputs[2]);
        let (exe, node_out) = (&c.outputs[0], &c.outputs[1]);
        let o = FxAnimObject::new();
        assert_eq!(word(exe, 0), ANIM_VTABLE, "case {}: vtable", c.index);
        assert_eq!(word(exe, 4), word(handle_in, 0), "case {}: +4 is the null name's handle", c.index);
        assert!(o.anim.name.is_empty(), "case {}: name", c.index);
        assert_eq!(word(node_out, 4), word(node_in, 4) + u32::from(word(handle_in, 0) != 0), "case {}: handle count", c.index);
        assert_eq!(word(exe, 8), o.word8, "case {}: +8", c.index);
        assert_eq!([word(exe, 0xc), word(exe, 0x10), word(exe, 0x14)], [0, 0, o.anim.curves.len() as u32], "case {}: curves", c.index);
        assert_eq!(word(exe, 0x18), o.start.to_bits(), "case {}: start", c.index);
        assert_eq!(word(exe, 0x1c), o.end.to_bits(), "case {}: end", c.index);
        assert_eq!(word(exe, 0x20), o.anim.f20.to_bits(), "case {}: +0x20", c.index);
        assert_eq!(word(exe, 0x24), o.anim.f24.to_bits(), "case {}: +0x24", c.index);
        assert_eq!([word(exe, 0x28), word(exe, 0x2c), word(exe, 0x30)], [0, 0, o.anim.bone_weights.len() as u32], "case {}: weights", c.index);
        assert_eq!(exe[0x34] != 0, o.linked, "case {}: link flag", c.index);
        assert_eq!(&exe[0x35..0x38], &[0xCD; 3], "case {}: bytes after the flag untouched", c.index);
        assert_eq!([word(exe, 0x38), word(exe, 0x3c), word(exe, 0x40)], [0, 0, o.anim.s38.len() as u32], "case {}: +0x38 string", c.index);
        assert_eq!([word(exe, 0x44), word(exe, 0x48), word(exe, 0x4c)], [0, 0, o.anim.s44.len() as u32], "case {}: +0x44 string", c.index);
        assert_eq!(word(exe, 0x50), o.anim.u50.unwrap_or(u32::MAX), "case {}: +0x50", c.index);
        assert_eq!(word(exe, 0x54), o.word54, "case {}: +0x54", c.index);
        assert_eq!(exe.len(), 0x58);
    }
}

/// 0x72AC90 against the exe, run through the FaceFX allocator entry (`0x72DF00`, size in `edx`) as a bump allocator: the
/// 0x14 bytes of the block it returns (vtable, null name handle, empty anim array) and the count it raises on the
/// handle's node. The exe's result for a failed allocation (0) cannot occur with the bump heap and has no port counterpart.
#[test]
fn fn_0072ac90_anim_group_new() {
    let v = load(FN_72AC90, "0x0072ac90");
    all_returned(&v.cases);
    for c in &v.cases {
        let (handle_in, node_in) = (&c.inputs[0], &c.inputs[1]);
        let (block, node_out) = (&c.outputs[1], &c.outputs[2]);
        let g = new_anim_group();
        assert_ne!(c.output_u32(0), 0, "case {}: a block", c.index);
        assert_eq!(word(block, 0), GROUP_VTABLE, "case {}: vtable", c.index);
        assert_eq!(word(block, 4), word(handle_in, 0), "case {}: +4 is the null name's handle", c.index);
        assert!(g.name.is_empty(), "case {}: name", c.index);
        assert_eq!(word(node_out, 4), word(node_in, 4) + u32::from(word(handle_in, 0) != 0), "case {}: handle count", c.index);
        assert_eq!([word(block, 8), word(block, 12), word(block, 16)], [0, 0, g.anims.len() as u32], "case {}: anim array", c.index);
        assert_eq!(block.len(), 20);
    }
}

/// 0x72AE50 against the exe: every word the constructor writes itself (`+0`, `+8`, `+0x18`..`+0x24`, `+0x34`, `+0x50`, `+0x54`)
/// against [`FxAnimObject::duplicate`] of an object built from the case's source words, and the five callee calls in the
/// exe's order with the operands `dst + offset` and `src + offset` of the fields the port's copy covers (name `+4`, curves
/// `+0xC`, weights `+0x28`, the two strings `+0x38`, `+0x44`). The callees are stubs (`stub_args` lines say their `ret`
/// matches), so their own writes are not in the vectors; the port copies those fields with `Vec` and `String` clones.
/// The vectors hold no signalling-NaN float, so the x87 quieting at `0x72AEA9..0x72AEC2` is not exercised.
#[test]
fn fn_0072ae50_anim_copy_constructor() {
    let v = load(FN_72AE50, "0x0072ae50");
    all_returned(&v.cases);
    for c in &v.cases {
        let src = &c.inputs[1];
        let (dst, node_out, ret) = (&c.outputs[0], &c.outputs[1], c.output_u32(2));
        let source = FxAnimObject {
            anim: Anim {
                name: "name".into(),
                curves: vec![Curve { name: "c".into(), interpolation: 1, keys: vec![Key([0.0, 1.0, 2.0, 3.0])] }],
                f20: f32::from_bits(word(src, 0x20)),
                f24: f32::from_bits(word(src, 0x24)),
                bone_weights: vec![("b".into(), 0.5)],
                s38: "s38".into(),
                s44: "s44".into(),
                u50: Some(word(src, 0x50)),
            },
            start: f32::from_bits(word(src, 0x18)),
            end: f32::from_bits(word(src, 0x1c)),
            linked: src[0x34] != 0,
            word8: word(src, 8),
            word54: word(src, 0x54),
        };
        let copy = source.duplicate();
        assert_eq!(
            (&copy.anim.name, &copy.anim.curves, &copy.anim.bone_weights, &copy.anim.s38, &copy.anim.s44),
            (&source.anim.name, &source.anim.curves, &source.anim.bone_weights, &source.anim.s38, &source.anim.s44),
            "case {}: the arrays and strings the callees copy",
            c.index
        );
        assert_eq!(word(dst, 0), 0x00BD_24FC, "case {}: vtable", c.index);
        assert_eq!(word(dst, 8), copy.word8, "case {}: +8", c.index);
        assert_eq!(word(dst, 0x18), copy.start.to_bits(), "case {}: +0x18", c.index);
        assert_eq!(word(dst, 0x1c), copy.end.to_bits(), "case {}: +0x1C", c.index);
        assert_eq!(word(dst, 0x20), copy.anim.f20.to_bits(), "case {}: +0x20", c.index);
        assert_eq!(word(dst, 0x24), copy.anim.f24.to_bits(), "case {}: +0x24", c.index);
        assert_eq!(dst[0x34] != 0, copy.linked, "case {}: +0x34", c.index);
        assert_eq!(dst[0x34], src[0x34], "case {}: the whole flag byte", c.index);
        assert_eq!(&dst[0x35..0x38], &[0xCD; 3], "case {}: bytes after the flag untouched", c.index);
        assert_eq!(word(dst, 0x50), copy.anim.u50.unwrap_or(u32::MAX), "case {}: +0x50", c.index);
        assert_eq!(word(dst, 0x54), copy.word54, "case {}: +0x54", c.index);
        assert_eq!(word(node_out, 4), word(&c.inputs[3], 4) + u32::from(word(&c.inputs[2], 0) != 0), "case {}: handle count", c.index);
        let rec = calls(&c.outputs[3], 2);
        let expect = [(0, 0x04), (1, 0x0c), (2, 0x28), (3, 0x38), (3, 0x44)];
        assert_eq!(rec.len(), expect.len(), "case {}: call count", c.index);
        for (got, (stub, off)) in rec.iter().zip(expect) {
            assert_eq!(got.0, stub, "case {}: stub at +{off:#x}", c.index);
            assert_eq!(got.1[0], ret + off, "case {}: destination operand +{off:#x}", c.index);
            assert_eq!(got.1[1], got.1[0] - ret + word_src_base(&rec), "case {}: source operand +{off:#x}", c.index);
        }
    }
}

/// The emulator's address of the source object: the first call's second operand is `src + 4`.
fn word_src_base(rec: &[(u32, Vec<u32>)]) -> u32 {
    rec[0].1[1] - 4
}
